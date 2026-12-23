//! Turns a folder into JSON that the driver can compare.
//!
//! Three of the normalisations listed in `../README.md` live here, because they are about file
//! formats: `sqlite`, `gzip` and `png`. Everything else is reported exactly: bytes that can't be
//! shown as text appear as hex or as a hash, never as a lossy text that other bytes share. Words of
//! this program never stand where a text of the project could say the same: they are keys of an object,
//! or in a path, where two slashes in a row can't come from a file name.

use std::fs;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use flate2::Crc;
use flate2::bufread::GzDecoder;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Row};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::ops::{bad, ok, text};
use crate::{Answer, Args, Fail};

type Checked<T> = Result<T, String>;

/// Lists everything below `dir`, sorted by path. Times, owners and inode numbers are left out, and
/// so is what is inside the folder `closed`.
pub fn inspect(a: &Args) -> Answer {
    let mut out = Vec::new();
    let (dir, closed) = (Path::new(text(a, "dir")?), text(a, "closed")?);
    let paths = list(dir).map_err(|e| Fail::BadRequest(format!("{}: {e}", dir.display())))?;
    walk(paths, "", closed, &mut out).map_err(Fail::BadRequest)?;
    ok(out)
}

fn list(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths: Vec<PathBuf> = fs::read_dir(folder)?
        .map(|entry| Ok(entry?.path()))
        .collect::<io::Result<_>>()?;
    paths.sort();
    Ok(paths)
}

/// Something that can't be read is a result too: only one side may have it.
fn walk(paths: Vec<PathBuf>, below: &str, closed: &str, out: &mut Vec<Value>) -> Checked<()> {
    for path in paths {
        let name = path.file_name().unwrap_or_default();
        let name = match name.to_str() {
            Some(text) => text.to_string(),
            None => format!("/not UTF-8/{}", hex(name.as_bytes())),
        };
        let rel = format!("{below}{name}");
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("{rel}: {e}"))?;
        let mode = format!("{:o}", meta.permissions().mode() & 0o7777);
        if meta.is_symlink() {
            let target = fs::read_link(&path).map_err(|e| format!("{rel}: {e}"))?;
            let target = exact(target.as_os_str().as_bytes());
            out.push(json!({ "path": rel, "type": "symlink", "target": target }));
        } else if meta.is_dir() {
            match list(&path) {
                Ok(paths) => {
                    out.push(json!({ "path": rel, "type": "folder", "mode": mode }));
                    if rel != closed {
                        walk(paths, &format!("{rel}/"), closed, out)?;
                    }
                }
                Err(e) => out.push(json!({
                    "path": rel, "type": "unreadable folder", "mode": mode, "error": e.to_string(),
                })),
            }
        } else if meta.is_file() {
            out.push(match fs::read(&path) {
                Ok(bytes) => {
                    let (kind, content) = content(&path, &bytes);
                    json!({ "path": rel, "type": kind, "mode": mode, "content": content })
                }
                Err(e) => json!({
                    "path": rel, "type": "unreadable file", "mode": mode, "error": e.to_string(),
                    "bytes": meta.len(),
                }),
            });
        } else {
            out.push(json!({ "path": rel, "type": "special", "mode": mode }));
        }
    }
    Ok(())
}

/// A file that claims a format but can't be read as one is itself a result worth comparing, by its
/// exact bytes.
fn content(path: &Path, bytes: &[u8]) -> (&'static str, Value) {
    let unreadable = |e| json!({ "unreadable": e, "bytes": bytes.len(), "sha256": sha256(bytes) });
    if bytes.starts_with(b"SQLite format 3\0") {
        ("sqlite", sqlite(path, bytes).unwrap_or_else(unreadable))
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        (
            "png",
            png(bytes).map_or_else(unreadable, |png| png.describe()),
        )
    } else {
        match std::str::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => ("text", json!(text)),
            _ => (
                "binary",
                json!({ "bytes": bytes.len(), "sha256": sha256(bytes) }),
            ),
        }
    }
}

/// Normalisation `sqlite`: schema, settings and rows instead of file bytes, so page size, free
/// pages and row order in the file don't count.
fn sqlite(path: &Path, bytes: &[u8]) -> Checked<Value> {
    (|| {
        let db = open(path)?;
        let schema = rows(
            &db,
            "SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY 1, 2",
        )?;
        let mut tables = Map::new();
        for table in schema.iter().filter(|row| row["type"] == "table") {
            let name = table["name"].as_str().unwrap_or_default();
            let mut content = rows(
                &db,
                &format!("SELECT * FROM \"{}\"", name.replace('"', "\"\"")),
            )?;
            content.sort_by_key(Value::to_string);
            tables.insert(name.to_string(), json!(content));
        }
        let pragma = |name: &str| rows(&db, &format!("PRAGMA {name}"));
        Ok(json!({
            // 1 is a rollback journal and 2 is WAL; the engine promises `journal_mode = DELETE`.
            "journal_format": [bytes.get(18), bytes.get(19)],
            "user_version": pragma("user_version")?,
            "application_id": pragma("application_id")?,
            "encoding": pragma("encoding")?,
            "integrity_check": pragma("integrity_check")?,
            "foreign_key_check": pragma("foreign_key_check")?,
            "schema": schema,
            "tables": tables,
        }))
    })()
    .map_err(|e: rusqlite::Error| e.to_string())
}

/// `immutable` reads the file as it is: no lock, no recovery and no new files beside it.
fn open(path: &Path) -> rusqlite::Result<Connection> {
    // In a URI these three would end the path or start an escape.
    let path = path.to_string_lossy();
    let path = path
        .replace('%', "%25")
        .replace('?', "%3f")
        .replace('#', "%23");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    Connection::open_with_flags(format!("file:{path}?immutable=1"), flags)
}

/// The true size of every snapshot in the project `dir`, so that the driver can check the sizes a
/// side reports: `[{"id":"snap-000001","bytes":273}]`. No database means no snapshots.
pub fn snapshots(a: &Args) -> Answer {
    let path = Path::new(text(a, "dir")?).join(".zonda/history.db");
    let query = "SELECT snapshot_id AS id, length(payload_compressed) AS bytes FROM snapshots";
    // A database that can't be read has no true sizes. `inspect` reports what is wrong with it.
    ok(open(&path)
        .and_then(|db| rows(&db, query))
        .unwrap_or_default())
}

fn rows(db: &Connection, sql: &str) -> rusqlite::Result<Vec<Value>> {
    let mut statement = db.prepare(sql)?;
    let names: Vec<String> = statement.column_names().map(String::from).collect();
    statement.query_map([], |row| cells(row, &names))?.collect()
}

fn cells(row: &Row, names: &[String]) -> rusqlite::Result<Value> {
    let mut out = Map::new();
    for (i, name) in names.iter().enumerate() {
        let cell = match row.get_ref(i)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) => json!(n),
            ValueRef::Real(x) => json!({ "real": x.to_string() }),
            ValueRef::Text(t) => exact(t),
            ValueRef::Blob(b) => blob(b),
        };
        out.insert(name.clone(), cell);
    }
    // Second half of `gzip`: the stored size depends on the compressor, but it has to be true.
    if let Ok(ValueRef::Blob(payload)) = row.get_ref("payload_compressed")
        && out.get("compressed_bytes") == Some(&json!(payload.len()))
    {
        out.insert(
            "compressed_bytes".to_string(),
            json!({ "size_of": "payload_compressed" }),
        );
    }
    Ok(Value::Object(out))
}

/// Text when it is text, and hex when it isn't.
fn exact(bytes: &[u8]) -> Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => json!(text),
        Err(_) => json!({ "hex": hex(bytes) }),
    }
}

/// Normalisation `gzip`: a gzip blob is compared by what it unpacks to, by its header (except for
/// the two bytes that name the compressor's level and system) and by what follows it.
fn blob(bytes: &[u8]) -> Value {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return json!({ "blob": hex(bytes) });
    }
    let mut decoder = GzDecoder::new(bytes);
    let mut unpacked = Vec::new();
    match decoder.read_to_end(&mut unpacked) {
        Ok(_) => {
            let header = decoder.header().map(|h| {
                json!({
                    // Which fields follow, and whether the writer calls the content text.
                    "flags": bytes[3],
                    "mtime": h.mtime(),
                    "name": h.filename().map(hex),
                    "comment": h.comment().map(hex),
                    "extra": h.extra().map(hex),
                })
            });
            json!({
                "gunzip": exact(&unpacked),
                "header": header,
                "after_gzip": hex(decoder.into_inner()),
            })
        }
        Err(e) => json!({ "broken_gzip": e.to_string(), "blob": hex(bytes) }),
    }
}

struct Png {
    width: u32,
    height: u32,
    format: String,
    chunks: Vec<String>,
    bits_per_pixel: usize,
    pixels: Vec<u8>,
}

impl Png {
    fn describe(&self) -> Value {
        json!({
            "size": [self.width, self.height],
            "format": self.format,
            "chunks": self.chunks,
            "pixels_sha256": sha256(&self.pixels),
        })
    }
}

/// Normalisation `png`: decoded pixels instead of the compressed `IDAT` data. Every other chunk is
/// compared exactly.
fn png(bytes: &[u8]) -> Checked<Png> {
    let mut chunks = Vec::new();
    let mut rest = &bytes[8..];
    while let Some((head, tail)) = rest.split_first_chunk::<8>() {
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let (data, after) = tail.split_at_checked(length).ok_or("truncated chunk")?;
        let (checksum, after) = after.split_first_chunk::<4>().ok_or("truncated checksum")?;
        let name = head[4..].escape_ascii().to_string();
        let mut crc = Crc::new();
        crc.update(&head[4..]);
        crc.update(data);
        if crc.sum() != u32::from_be_bytes(*checksum) {
            // Decoders skip such a chunk, or refuse the file.
            chunks.push(format!("wrong checksum {}", hex(checksum)));
        }
        if name != "IDAT" {
            chunks.push(format!("{name} {}", hex(data)).trim_end().to_string());
        } else if chunks.last().is_none_or(|last| last != "IDAT") {
            chunks.push(name);
        }
        rest = after;
    }
    if !rest.is_empty() {
        chunks.push(format!("trailing bytes {}", hex(rest)));
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut pixels = vec![0; reader.output_buffer_size().ok_or("image too large")?];
    let frame = reader.next_frame(&mut pixels).map_err(|e| e.to_string())?;
    pixels.truncate(frame.buffer_size());
    reader.finish().map_err(|e| e.to_string())?;
    Ok(Png {
        width: frame.width,
        height: frame.height,
        format: format!("{:?} {:?}", frame.color_type, frame.bit_depth),
        chunks,
        bits_per_pixel: frame.color_type.samples() * frame.bit_depth as usize,
        pixels,
    })
}

/// Says where two images of the same shape differ, for the report of a mismatch.
pub fn png_diff(a: &Args) -> Answer {
    let load = |key| {
        let path = text(a, key)?;
        let bytes = fs::read(path).map_err(|e| Fail::BadRequest(format!("{path}: {e}")))?;
        png(&bytes).map_err(Fail::BadRequest)
    };
    let (left, right) = (load("a")?, load("b")?);
    if left.pixels.len() != right.pixels.len() || left.format != right.format {
        return bad("the images have different shapes".to_string());
    }
    // Pixels narrower than a byte are compared, and placed, by the byte that holds them.
    let step = (left.bits_per_pixel / 8).max(1);
    let row = left.pixels.len() / left.height as usize;
    let (left_pixels, right_pixels) = (left.pixels.chunks(step), right.pixels.chunks(step));
    let differing: Vec<_> = left_pixels
        .zip(right_pixels)
        .enumerate()
        .filter(|(_, (l, r))| l != r)
        .collect();
    let largest = left
        .pixels
        .iter()
        .zip(&right.pixels)
        .map(|(x, y)| x.abs_diff(*y))
        .max();
    ok(json!({
        "differing_pixels": differing.len(),
        "largest_byte_difference": largest,
        "first": differing.first().map(|(i, (l, r))| json!({
            "x": i * step % row * 8 / left.bits_per_pixel,
            "y": i * step / row,
            "a": l,
            "b": r,
        })),
    }))
}

fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

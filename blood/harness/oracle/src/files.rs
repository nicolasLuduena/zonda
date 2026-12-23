//! Turns a folder into JSON that the driver can compare.
//!
//! Three of the normalisations listed in `../README.md` live here, because they are about file
//! formats: `sqlite`, `gzip` and `png`. Everything else is reported exactly.

use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use flate2::bufread::GzDecoder;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Row};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::ops::{bad, ok, text};
use crate::{Answer, Args, Fail};

type Checked<T> = Result<T, String>;

/// Lists everything below `dir`, sorted by path. Times, owners and inode numbers are left out.
pub fn inspect(a: &Args) -> Answer {
    let mut out = Vec::new();
    walk(Path::new(text(a, "dir")?), "", &mut out).map_err(Fail::BadRequest)?;
    ok(out)
}

fn walk(root: &Path, below: &str, out: &mut Vec<Value>) -> Checked<()> {
    let mut names: Vec<String> = fs::read_dir(root.join(below))
        .and_then(|entries| {
            entries
                .map(|e| Ok(e?.file_name().to_string_lossy().into_owned()))
                .collect()
        })
        .map_err(|e| format!("{}: {e}", root.join(below).display()))?;
    names.sort();
    for name in names {
        let rel = if below.is_empty() {
            name
        } else {
            format!("{below}/{name}")
        };
        let path = root.join(&rel);
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("{rel}: {e}"))?;
        let mode = format!("{:o}", meta.permissions().mode() & 0o7777);
        if meta.is_symlink() {
            let target = fs::read_link(&path).map_err(|e| format!("{rel}: {e}"))?;
            out.push(json!({ "path": rel, "type": "symlink", "target": target }));
        } else if meta.is_dir() {
            out.push(json!({ "path": rel, "type": "folder", "mode": mode }));
            walk(root, &rel, out)?;
        } else if meta.is_file() {
            let bytes = fs::read(&path).map_err(|e| format!("{rel}: {e}"))?;
            let (kind, content) = content(&path, &bytes);
            out.push(json!({ "path": rel, "type": kind, "mode": mode, "content": content }));
        } else {
            out.push(json!({ "path": rel, "type": "special", "mode": mode }));
        }
    }
    Ok(())
}

/// A file that claims a format but can't be read as one is itself a result worth comparing.
fn content(path: &Path, bytes: &[u8]) -> (&'static str, Value) {
    if bytes.starts_with(b"SQLite format 3\0") {
        (
            "sqlite",
            sqlite(path, bytes).unwrap_or_else(|e| json!({ "unreadable": e })),
        )
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        (
            "png",
            png(bytes).map_or_else(|e| json!({ "unreadable": e }), |png| png.describe()),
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
    // `immutable` reads the file as it is: no lock, no recovery and no new files beside it.
    let uri = format!("file:{}?immutable=1", path.display());
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    (|| {
        let db = Connection::open_with_flags(uri, flags)?;
        let schema = rows(
            &db,
            "SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY 1, 2",
        )?;
        let mut tables = Map::new();
        for table in schema.iter().filter(|row| row["type"] == "table") {
            let name = table["name"].as_str().unwrap_or_default();
            let mut content = rows(&db, &format!("SELECT * FROM \"{name}\""))?;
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
            ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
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
            json!("size of payload_compressed"),
        );
    }
    Ok(Value::Object(out))
}

/// Normalisation `gzip`: a gzip blob is compared by what it unpacks to.
fn blob(bytes: &[u8]) -> Value {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return json!({ "blob": hex(bytes) });
    }
    let mut decoder = GzDecoder::new(bytes);
    let mut unpacked = Vec::new();
    match decoder.read_to_end(&mut unpacked) {
        Ok(_) => json!({
            "gunzip": String::from_utf8_lossy(&unpacked),
            "bytes_after_gzip": decoder.into_inner().len(),
        }),
        Err(e) => json!({ "broken_gzip": e.to_string() }),
    }
}

struct Png {
    width: u32,
    height: u32,
    format: String,
    chunks: Vec<String>,
    channels: usize,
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
        let name = String::from_utf8_lossy(&head[4..]).into_owned();
        if name != "IDAT" {
            chunks.push(format!("{name} {}", hex(data)).trim_end().to_string());
        } else if chunks.last().is_none_or(|last| last != "IDAT") {
            chunks.push(name);
        }
        rest = after.get(4..).ok_or("truncated checksum")?;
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
        channels: frame.color_type.samples(),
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
    let pixels = |png: &Png| -> Vec<Vec<u8>> {
        png.pixels
            .chunks(png.channels)
            .map(<[u8]>::to_vec)
            .collect()
    };
    let (left_pixels, right_pixels) = (pixels(&left), pixels(&right));
    let differing: Vec<usize> = (0..left_pixels.len())
        .filter(|&i| left_pixels[i] != right_pixels[i])
        .collect();
    let largest = left
        .pixels
        .iter()
        .zip(&right.pixels)
        .map(|(x, y)| x.abs_diff(*y))
        .max();
    ok(json!({
        "differing_pixels": differing.len(),
        "largest_channel_difference": largest,
        "first": differing.first().map(|&i| json!({
            "x": i % left.width as usize,
            "y": i / left.width as usize,
            "a": left_pixels[i],
            "b": right_pixels[i],
        })),
    }))
}

fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

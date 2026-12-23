//! Damages a project folder on purpose, so that `../run --selftest` can check that the driver notices.
//! `equal_*` rewrites a file into a different but equally correct one, which must not be reported.
//! [`samples`] writes files that are hard to tell apart; `sample_*` replaces one of them.

use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use rusqlite::{Connection, params};

use crate::ops::{ok, text};
use crate::{Answer, Args, Fail};

type Done = Result<(), Box<dyn std::error::Error>>;

pub fn tamper(a: &Args) -> Answer {
    let (dir, kind) = (Path::new(text(a, "dir")?), text(a, "kind")?);
    damage(dir, kind).map_err(|e| Fail::BadRequest(format!("tamper {kind}: {e}")))?;
    ok(())
}

/// Files that differ from their twin in one way that is easy to miss.
const SAMPLES: &[&str] = &[
    "gzip_binary.db",
    "gzip_header.db",
    "gzip_text_flag.db",
    "gzip_tail.db",
    "gzip_broken.db",
    "text_not_utf8.db",
    "size_of_nothing.db",
    "size_forged.db",
    "path#hash.db",
    "path?question.db",
    "path%41percent.db",
    "broken.db",
    "broken.png",
    "checksum.png",
    "name_not_utf8",
];

/// Writes the first of the two versions of every sample into `dir`.
pub fn samples(a: &Args) -> Answer {
    let dir = Path::new(text(a, "dir")?);
    for name in SAMPLES {
        sample(dir, name, 0).map_err(|e| Fail::BadRequest(format!("{name}: {e}")))?;
    }
    ok(())
}

fn sample(dir: &Path, name: &str, version: u8) -> Done {
    fs::create_dir_all(dir)?;
    let path = dir.join(name);
    let blob = match name {
        "gzip_binary.db" => gzip(GzBuilder::new(), &[0xff - version, 1])?,
        "gzip_header.db" => gzip(GzBuilder::new().mtime(1 + u32::from(version)), b"hello")?,
        "gzip_text_flag.db" => {
            let mut packed = gzip(GzBuilder::new(), b"hello")?;
            packed[3] |= version;
            packed
        }
        "gzip_tail.db" => [gzip(GzBuilder::new(), b"hello")?, vec![version]].concat(),
        "gzip_broken.db" => vec![0x1f, 0x8b, 0, version],
        "broken.db" => {
            return Ok(fs::write(
                path,
                [b"SQLite format 3\0", &[version; 99][..]].concat(),
            )?);
        }
        "broken.png" => {
            return Ok(fs::write(
                path,
                [b"\x89PNG\r\n\x1a\n", &[0; 98][..], &[version]].concat(),
            )?);
        }
        "checksum.png" => {
            let mut bytes = one_pixel()?;
            // The last byte of a `tEXt` chunk is part of its checksum; only the first version's holds.
            let next = bytes
                .windows(4)
                .position(|w| w == b"IDAT")
                .ok_or("no IDAT")?;
            bytes[next - 5] ^= version;
            return Ok(fs::write(path, bytes)?);
        }
        "name_not_utf8" => {
            // A folder with one file, whose name is a byte or what a careless report makes of it.
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path)?;
            let names = [OsStr::from_bytes(b"\xff"), OsStr::new("(not UTF-8) ff")];
            return Ok(fs::write(path.join(names[usize::from(version)]), "")?);
        }
        "size_forged.db" => {
            let _ = fs::remove_file(&path);
            let size = ["1", "'size of payload_compressed'"][usize::from(version)];
            return Ok(Connection::open(&path)?.execute_batch(&format!(
                "CREATE TABLE t (compressed_bytes, payload_compressed);
                 INSERT INTO t VALUES ({size}, X'00')"
            ))?);
        }
        _ => vec![version],
    };
    // Replacing the file keeps SQLite from working on the version that is there.
    let _ = fs::remove_file(&path);
    // Not as a URI, so any name works.
    let db = Connection::open(&path)?;
    let insert = match name {
        "text_not_utf8.db" => format!(
            "INSERT INTO t VALUES (CAST(X'{:x}' AS TEXT))",
            0xff - version
        ),
        "size_of_nothing.db" => format!("INSERT INTO t VALUES ({version})"),
        _ => "INSERT INTO t VALUES (?1)".to_string(),
    };
    db.execute_batch("CREATE TABLE t (compressed_bytes)")?;
    let mut insert = db.prepare(&insert)?;
    if insert.parameter_count() == 1 {
        insert.execute([blob])?;
    } else {
        insert.execute([])?;
    }
    Ok(())
}

fn gzip(builder: GzBuilder, bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = builder.write(Vec::new(), Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}

fn one_pixel() -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 1, 1);
    encoder.add_text_chunk("Software".to_string(), "sample".to_string())?;
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[0])?;
    writer.finish()?;
    Ok(out)
}

fn damage(dir: &Path, kind: &str) -> Done {
    if let Some(name) = kind.strip_prefix("sample_") {
        return sample(dir, name, 1);
    }
    let project = dir.join("zonda.json");
    let undo = dir.join(".zonda/undo_history.json");
    let db = dir.join(".zonda/history.db");
    match kind {
        "json_value" => replace(&project, "\"x\": ", "\"x\": 1"),
        "json_key_order" => {
            let text = fs::read_to_string(&project)?;
            let mut lines: Vec<&str> = text.split('\n').collect();
            // `created_at` and `updated_at`: two neighbours that both end in a comma.
            let at = lines
                .iter()
                .position(|l| l.contains("\"created_at\""))
                .ok_or("no key")?;
            lines.swap(at, at + 1);
            Ok(fs::write(&project, lines.join("\n"))?)
        }
        "json_last_newline" => {
            let text = fs::read_to_string(&project)?;
            Ok(fs::write(
                &project,
                text.strip_suffix('\n').ok_or("no newline")?,
            )?)
        }
        "undo_history" => replace(
            &undo,
            "\"next_updated_at\": \"2",
            "\"next_updated_at\": \"3",
        ),
        "db_label" => sql(&db, "UPDATE snapshots SET label = label || '!'"),
        "db_row_missing" => sql(
            &db,
            "DELETE FROM snapshots WHERE seq = (SELECT MIN(seq) FROM snapshots)",
        ),
        "db_schema" => sql(&db, "CREATE INDEX extra ON snapshots(label)"),
        "db_wrong_size" => sql(
            &db,
            "UPDATE snapshots SET compressed_bytes = compressed_bytes + 1",
        ),
        "db_wal" => {
            sql(&db, "PRAGMA journal_mode = WAL")?;
            for sidecar in ["history.db-wal", "history.db-shm"] {
                let _ = fs::remove_file(dir.join(".zonda").join(sidecar));
            }
            Ok(())
        }
        "db_payload" => repack(&db, Compression::default(), |doc| {
            doc.replacen("\"title\": \"", "\"title\": \"X", 1)
        }),
        "png_pixel" => png(
            dir,
            |pixels| {
                let middle = pixels.len() / 2;
                pixels[middle] ^= 1;
            },
            png::Compression::Balanced,
            false,
        ),
        "png_chunk" => png(dir, |_| {}, png::Compression::Balanced, true),
        "file_extra" => Ok(fs::write(dir.join("assets/extra.txt"), "")?),
        "file_missing" => Ok(fs::remove_file(newest_png(dir)?)?),
        // Beside the project, where a program can leave things too.
        "root_file" => Ok(fs::write(dir.with_file_name("stray.txt"), "")?),
        "root_folder" => Ok(fs::create_dir(dir.with_file_name("project.tmp"))?),
        "empty_folder_missing" => Ok(fs::remove_dir(dir.with_file_name("projects"))?),
        "file_unreadable" => Ok(fs::set_permissions(
            &project,
            fs::Permissions::from_mode(0o000),
        )?),
        "folder_unreadable" => Ok(fs::set_permissions(
            dir.with_file_name("projects"),
            fs::Permissions::from_mode(0o000),
        )?),
        "file_mode" => Ok(fs::set_permissions(
            &project,
            fs::Permissions::from_mode(0o600),
        )?),
        "equal_db" => {
            repack(&db, Compression::fast(), str::to_string)?;
            sql(&db, "PRAGMA page_size = 8192; VACUUM")
        }
        // Whichever of the two the exporter used, the other one packs the same pixels differently.
        "equal_png" => png(dir, |_| {}, png::Compression::High, false)
            .or_else(|_| png(dir, |_| {}, png::Compression::NoCompression, false)),
        other => Err(format!("unknown kind {other}").into()),
    }
}

fn replace(path: &Path, from: &str, to: &str) -> Done {
    let text = fs::read_to_string(path)?;
    if !text.contains(from) {
        return Err(format!("{} has no {from}", path.display()).into());
    }
    Ok(fs::write(path, text.replacen(from, to, 1))?)
}

fn sql(db: &Path, sql: &str) -> Done {
    Ok(Connection::open(db)?.execute_batch(sql)?)
}

fn repack(db: &Path, level: Compression, edit: impl Fn(&str) -> String) -> Done {
    let db = Connection::open(db)?;
    let mut statement = db.prepare("SELECT seq, payload_compressed FROM snapshots")?;
    let rows: Vec<(i64, Vec<u8>)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (seq, packed) in rows {
        let mut doc = String::new();
        GzDecoder::new(packed.as_slice()).read_to_string(&mut doc)?;
        let mut encoder = GzEncoder::new(Vec::new(), level);
        encoder.write_all(edit(&doc).as_bytes())?;
        let repacked = encoder.finish()?;
        if repacked == packed {
            return Err("nothing changed".into());
        }
        db.execute(
            "UPDATE snapshots SET payload_compressed = ?1, compressed_bytes = ?2 WHERE seq = ?3",
            params![repacked, repacked.len() as i64, seq],
        )?;
    }
    Ok(())
}

/// The last PNG by name in `exports/`, or in `assets/` when nothing was exported.
fn newest_png(dir: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let mut found = Vec::new();
    for folder in ["assets", "exports"] {
        for entry in fs::read_dir(dir.join(folder)).into_iter().flatten() {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "png") {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found.pop().ok_or("no PNG")?)
}

fn png(dir: &Path, edit: impl Fn(&mut [u8]), level: png::Compression, chunk: bool) -> Done {
    let path = newest_png(dir)?;
    let old = fs::read(&path)?;
    let mut reader = png::Decoder::new(std::io::Cursor::new(&old)).read_info()?;
    let mut pixels = vec![0; reader.output_buffer_size().ok_or("too large")?];
    let frame = reader.next_frame(&mut pixels)?;
    edit(&mut pixels);
    let mut new = Vec::new();
    let mut encoder = png::Encoder::new(&mut new, frame.width, frame.height);
    encoder.set_color(frame.color_type);
    encoder.set_depth(frame.bit_depth);
    encoder.set_compression(level);
    let mut writer = encoder.write_header()?;
    if chunk {
        writer.write_text_chunk(&png::text_metadata::TEXtChunk::new("Software", "tampered"))?;
    }
    writer.write_image_data(&pixels)?;
    writer.finish()?;
    if new == old {
        return Err("nothing changed".into());
    }
    Ok(fs::write(path, new)?)
}

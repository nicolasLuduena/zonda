//! Damages a project folder on purpose, so that `../run selftest` can check that the driver notices.
//! `equal_*` rewrites a file into a different but equally correct one, which must not be reported.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use rusqlite::{Connection, params};

use crate::ops::{ok, text};
use crate::{Answer, Args, Fail};

type Done = Result<(), Box<dyn std::error::Error>>;

pub fn tamper(a: &Args) -> Answer {
    let (dir, kind) = (Path::new(text(a, "dir")?), text(a, "kind")?);
    damage(dir, kind).map_err(|e| Fail::BadRequest(format!("tamper {kind}: {e}")))?;
    ok(())
}

fn damage(dir: &Path, kind: &str) -> Done {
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

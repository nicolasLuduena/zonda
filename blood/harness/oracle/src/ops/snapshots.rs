//! `zonda.snapshots`: turn-diff, snapshot-id, and SQLite Time Travel Snapshot storage operations
//! (`zonda-proto::turn_diff` + `zonda-engine::ProjectEngine` snapshot store).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::Compression;
use flate2::write::GzEncoder;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zonda_doc::{DEFAULT_MAX_JSON_BYTES, DEFAULT_MAX_JSON_DEPTH, ParseLimits, Project};
use zonda_engine::{EngineError, MAX_SNAPSHOTS, ProjectEngine, SnapshotKind, SnapshotMetadata};
use zonda_proto::{TurnSnapshotLink, compute_turn_diff_summary, validate_snapshot_id};

use super::{Table, answer, bad, domain, int, missing, ok, part, text};
use crate::{Answer, Args, Fail};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub const OPS: Table = &[
    ("snapshots.validate_id", |a| {
        answer(validate_snapshot_id(text(a, "id")?))
    }),
    ("snapshots.turn_link", turn_link),
    ("snapshots.turn_diff", turn_diff),
    ("snapshots.create", snapshots_create),
    ("snapshots.list", snapshots_list),
    ("snapshots.load", snapshots_load),
    ("snapshots.restore", snapshots_restore),
];

struct TempProject {
    base: PathBuf,
    project: PathBuf,
}

impl TempProject {
    fn new() -> Result<Self, Fail> {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!("zonda-snap-oracle-{}-{id}", std::process::id()));
        let project = base.join("project");
        fs::create_dir_all(project.join(".zonda"))
            .map_err(|e| Fail::BadRequest(format!("temp project dir failed: {e}")))?;
        let canonical_project = fs::canonicalize(&project)
            .map_err(|e| Fail::BadRequest(format!("canonicalize temp dir failed: {e}")))?;
        let canonical_base = canonical_project
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or(base);
        Ok(Self {
            base: canonical_base,
            project: canonical_project,
        })
    }
}

impl Drop for TempProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn rewrite_temp_fail(err: Fail, temp_project: &Path) -> Fail {
    let prefix = temp_project.to_string_lossy();
    match err {
        Fail::Domain(s) => Fail::Domain(s.replace(prefix.as_ref(), "<project>")),
        other => other,
    }
}

fn turn_link(a: &Args) -> Answer {
    let pre_rev = u64::try_from(int(a, "pre_revision")?)
        .map_err(|_| Fail::BadRequest("negative pre_revision".to_string()))?;
    let post_rev = u64::try_from(int(a, "post_revision")?)
        .map_err(|_| Fail::BadRequest("negative post_revision".to_string()))?;
    let link = TurnSnapshotLink {
        pre_snapshot_id: text(a, "pre_snapshot_id")?.to_string(),
        post_snapshot_id: text(a, "post_snapshot_id")?.to_string(),
        pre_revision: pre_rev,
        post_revision: post_rev,
    };
    domain(link.validate())?;
    ok(link)
}

fn json_text_arg(a: &Args, key: &str) -> Result<String, Fail> {
    let val = part(a, key)?;
    Ok(match val.as_str() {
        Some(s) => s.to_string(),
        None => val.to_string(),
    })
}

fn opt_str_arg<'a>(a: &'a Args, key: &str) -> Result<Option<&'a str>, Fail> {
    match a.get(key) {
        None => Ok(None),
        Some(v) => v.as_str().map(Some).ok_or_else(|| missing(key)),
    }
}

fn opt_u64_arg(a: &Args, key: &str) -> Result<Option<u64>, Fail> {
    match a.get(key) {
        None => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| missing(key)),
    }
}

fn limits_from_args(a: &Args) -> Result<ParseLimits, Fail> {
    let max_bytes = match opt_u64_arg(a, "max_bytes")? {
        Some(v) => usize::try_from(v).unwrap_or(usize::MAX),
        None => DEFAULT_MAX_JSON_BYTES,
    };
    let max_depth = match opt_u64_arg(a, "max_depth")? {
        Some(v) => usize::try_from(v).unwrap_or(usize::MAX),
        None => DEFAULT_MAX_JSON_DEPTH,
    };
    Ok(ParseLimits { max_bytes, max_depth })
}

fn copy_docs_map(a: &Args, key: &str) -> Result<BTreeMap<String, String>, Fail> {
    let Some(obj) = part(a, key)?.as_object() else {
        return bad(format!("`{key}` must be an object"));
    };
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let Some(s) = v.as_str() else {
            return bad(format!("`{key}.{k}` must be a string"));
        };
        out.insert(k.clone(), s.to_string());
    }
    Ok(out)
}

fn opt_string_map(a: &Args, key: &str) -> Result<BTreeMap<String, String>, Fail> {
    if !a.contains_key(key) {
        return Ok(BTreeMap::new());
    }
    copy_docs_map(a, key)
}

fn turn_diff(a: &Args) -> Answer {
    let before = domain(Project::from_json_str(&json_text_arg(a, "before_project")?))?;
    let after = domain(Project::from_json_str(&json_text_arg(a, "after_project")?))?;
    let before_docs = copy_docs_map(a, "before_copy_docs")?;
    let after_docs = copy_docs_map(a, "after_copy_docs")?;
    let summary = compute_turn_diff_summary(&before, &before_docs, &after, &after_docs);
    ok(summary)
}

fn default_project_json() -> String {
    r#"{
  "schema_version": 1,
  "title": "Snap Harness",
  "created_at": "2026-01-01T00:00:00Z",
  "updated_at": "2026-01-01T00:00:00Z",
  "compositions": {
    "c1": {
      "id": "c1",
      "name": "Static",
      "body": {
        "kind": "static",
        "pages": [
          {
            "id": "p1",
            "name": "Page 1",
            "width": 320,
            "height": 240,
            "background": { "r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0 },
            "layers": []
          }
        ]
      }
    }
  },
  "deliverables": {
    "d1": {
      "id": "d1",
      "name": "Poster",
      "composition_id": "c1",
      "format": "png",
      "width": 320,
      "height": 240
    }
  },
  "ext": {}
}
"#
    .to_string()
}

fn project_with_copy_doc_json() -> String {
    r#"{
  "schema_version": 1,
  "title": "Snap CopyDoc",
  "created_at": "2026-01-01T00:00:00Z",
  "updated_at": "2026-01-01T00:00:00Z",
  "compositions": {
    "c1": {
      "id": "c1",
      "name": "Static",
      "body": {
        "kind": "static",
        "pages": [
          {
            "id": "p1",
            "name": "Page 1",
            "width": 320,
            "height": 240,
            "background": { "r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0 },
            "layers": []
          }
        ]
      }
    }
  },
  "deliverables": {
    "d1": {
      "id": "d1",
      "name": "Poster",
      "composition_id": "c1",
      "format": "png",
      "width": 320,
      "height": 240,
      "copy_docs": [
        { "id": "cd1", "title": "Brief", "path": "docs/brief.md", "language": "es" }
      ]
    }
  },
  "ext": {}
}
"#
    .to_string()
}

fn valid_transcript_json() -> String {
    "{\n  \"schema_version\": 1,\n  \"id\": \"tr-1\",\n  \"language\": \"es-419\",\n  \"words\": [\n    {\n      \"index\": 0,\n      \"text\": \"Hola\",\n      \"start\": 0,\n      \"end\": 500000\n    }\n  ]\n}\n".to_string()
}

fn project_with_transcript_json() -> String {
    let tr = valid_transcript_json();
    let sha = sha256_hex(tr.as_bytes());
    format!(
        r#"{{
  "schema_version": 1,
  "title": "Snap Transcript",
  "created_at": "2026-01-01T00:00:00Z",
  "updated_at": "2026-01-01T00:00:00Z",
  "transcripts": {{
    "tr-1": {{
      "id": "tr-1",
      "language": "es-419",
      "asset_path": "assets/transcripts/tr-1.json",
      "sha256": "{sha}",
      "size_bytes": {},
      "word_count": 1,
      "duration": 500000
    }}
  }},
  "ext": {{}}
}}
"#,
        tr.len()
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn compress_gzip(raw: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    let _ = enc.write_all(raw);
    enc.finish().unwrap_or_default()
}

fn write_project_files(
    dir: &Path,
    project_json: &str,
    copy_docs: &BTreeMap<String, String>,
    transcript_docs: &BTreeMap<String, String>,
    revision: Option<u64>,
) -> Result<(), Fail> {
    fs::create_dir_all(dir.join(".zonda"))
        .map_err(|e| Fail::BadRequest(format!("create_dir_all failed: {e}")))?;
    fs::write(dir.join("zonda.json"), project_json.as_bytes())
        .map_err(|e| Fail::BadRequest(format!("write zonda.json failed: {e}")))?;
    for (rel, body) in copy_docs {
        let full = dir.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| Fail::BadRequest(format!("create copy_doc parent failed: {e}")))?;
        }
        fs::write(&full, body.as_bytes())
            .map_err(|e| Fail::BadRequest(format!("write copy_doc failed: {e}")))?;
    }
    for (tid, body) in transcript_docs {
        let tdir = dir.join("assets").join("transcripts");
        fs::create_dir_all(&tdir)
            .map_err(|e| Fail::BadRequest(format!("create transcripts dir failed: {e}")))?;
        fs::write(tdir.join(format!("{tid}.json")), body.as_bytes())
            .map_err(|e| Fail::BadRequest(format!("write transcript failed: {e}")))?;
    }
    if let Some(rev) = revision {
        let hist = format!(
            "{{\n  \"schema_version\": 1,\n  \"revision\": {rev},\n  \"undo_stack\": [],\n  \"redo_stack\": []\n}}\n"
        );
        fs::write(dir.join(".zonda").join("undo_history.json"), hist.as_bytes())
            .map_err(|e| Fail::BadRequest(format!("write undo_history failed: {e}")))?;
    }
    Ok(())
}

fn plant_payload(db_path: &Path, snap_id: &str, raw: &[u8]) -> Result<(), Fail> {
    let gz = compress_gzip(raw);
    let sha = sha256_hex(raw);
    let conn = Connection::open(db_path)
        .map_err(|e| Fail::BadRequest(format!("open tamper db: {e}")))?;
    conn.execute(
        "UPDATE snapshots SET payload_compressed = ?1, compressed_bytes = ?2, uncompressed_bytes = ?3, payload_sha256 = ?4 WHERE snapshot_id = ?5",
        params![gz.as_slice(), gz.len() as i64, raw.len() as i64, sha, snap_id],
    )
    .map_err(|e| Fail::BadRequest(format!("update tamper db: {e}")))?;
    Ok(())
}

fn plant_bad_transcript(db_path: &Path, snap_id: &str, raw: &[u8]) -> Result<(), Fail> {
    let gz = compress_gzip(raw);
    let sha = sha256_hex(raw);
    let conn = Connection::open(db_path)
        .map_err(|e| Fail::BadRequest(format!("open tamper db: {e}")))?;
    conn.execute("DELETE FROM snapshot_transcript_docs", [])
        .map_err(|e| Fail::BadRequest(format!("clear transcripts: {e}")))?;
    conn.execute(
        "INSERT INTO snapshot_transcript_docs (snapshot_id, transcript_id, uncompressed_bytes, compressed_bytes, payload_sha256, payload_compressed) VALUES (?1, 'tr-1', ?2, ?3, ?4, ?5)",
        params![snap_id, raw.len() as i64, gz.len() as i64, sha, gz.as_slice()],
    )
    .map_err(|e| Fail::BadRequest(format!("insert bad transcript: {e}")))?;
    Ok(())
}

fn apply_post_open_tamper(base: &Path, project_dir: &Path, setup: &str) -> Result<(), Fail> {
    let zonda_dir = project_dir.join(".zonda");
    let db_path = zonda_dir.join("history.db");
    match setup {
        "" | "empty" | "valid" | "two_snaps" | "valid_with_copy_docs" | "valid_with_transcripts"
        | "revision_max" | "missing_copy_doc" | "missing" => Ok(()),
        "no_zonda" => {
            let _ = fs::remove_dir_all(&zonda_dir);
            Ok(())
        }
        "file_zonda" => {
            let _ = fs::remove_dir_all(&zonda_dir);
            fs::write(&zonda_dir, b"not a dir").map_err(|e| Fail::BadRequest(e.to_string()))
        }
        "dir_db" => {
            let _ = fs::remove_file(&db_path);
            fs::create_dir_all(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))
        }
        "dir_sidecar" => {
            fs::create_dir_all(zonda_dir.join("history.db-journal"))
                .map_err(|e| Fail::BadRequest(e.to_string()))
        }
        "symlink_db" => {
            let outside = base.join("outside.db");
            fs::write(&outside, b"outside").map_err(|e| Fail::BadRequest(e.to_string()))?;
            let _ = fs::remove_file(&db_path);
            symlink(&outside, &db_path).map_err(|e| Fail::BadRequest(e.to_string()))
        }
        "symlink_sidecar" => {
            let outside = base.join("outside.wal");
            fs::write(&outside, b"evil").map_err(|e| Fail::BadRequest(e.to_string()))?;
            symlink(&outside, zonda_dir.join("history.db-wal"))
                .map_err(|e| Fail::BadRequest(e.to_string()))
        }
        "dangling_sidecar" => {
            symlink(zonda_dir.join("nonexistent-target"), zonda_dir.join("history.db-shm"))
                .map_err(|e| Fail::BadRequest(e.to_string()))
        }
        "junk_db" => fs::write(&db_path, b"this is not a sqlite database at all")
            .map_err(|e| Fail::BadRequest(e.to_string())),
        "alien_db" => {
            let _ = fs::remove_file(&db_path);
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            conn.execute("CREATE TABLE alien (id INTEGER PRIMARY KEY)", [])
                .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        "partial_db" => {
            let _ = fs::remove_file(&db_path);
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            conn.execute(
                "CREATE TABLE history_meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL) STRICT",
                [],
            )
            .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        "db_v99" => {
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            conn.execute("UPDATE history_meta SET value = '99' WHERE key = 'schema_version'", [])
                .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        "tamper_label_nbsp" => {
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            conn.execute("UPDATE snapshots SET label = ?1", ["\u{A0}"])
                .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        "tamper_ts_ideographic" => {
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            conn.execute("UPDATE snapshots SET created_at = ?1", ["\u{3000}"])
                .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        "too_many_rows" => {
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            conn.execute_batch("BEGIN IMMEDIATE;").map_err(|e| Fail::BadRequest(e.to_string()))?;
            let sha = "a".repeat(64);
            for seq in 2..=(MAX_SNAPSHOTS as i64 + 5) {
                let sid = format!("snap-{seq:06}");
                conn.execute(
                    "INSERT INTO snapshots (seq, snapshot_id, label, kind, created_at, revision, compression, uncompressed_bytes, compressed_bytes, payload_sha256, payload_compressed) VALUES (?1, ?2, 'Flood', 'auto', '2026-01-01T00:00:00Z', 0, 'gzip', 10, 4, ?3, X'1F8B0800')",
                    params![seq, sid, sha],
                )
                .map_err(|e| Fail::BadRequest(e.to_string()))?;
            }
            conn.execute_batch("COMMIT;").map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        "corrupt_gzip" => {
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            let bad = b"not valid gzip bytes";
            conn.execute(
                "UPDATE snapshots SET payload_compressed = ?1, compressed_bytes = ?2 WHERE snapshot_id = 'snap-000001'",
                params![bad.as_slice(), bad.len() as i64],
            )
            .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        "bad_sha256" => {
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            conn.execute(
                "UPDATE snapshots SET payload_sha256 = ?1 WHERE snapshot_id = 'snap-000001'",
                ["0".repeat(64)],
            )
            .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        "bad_comp_len" => {
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            conn.execute(
                "UPDATE snapshots SET compressed_bytes = compressed_bytes + 1 WHERE snapshot_id = 'snap-000001'",
                [],
            )
            .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        "gzip_bomb" => {
            let raw = vec![b' '; 524_288];
            plant_payload(&db_path, "snap-000001", &raw)
        }
        "lying_gzip_bomb" => {
            let raw = vec![b'a'; 262_144];
            let gz = compress_gzip(&raw);
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            conn.execute(
                "UPDATE snapshots SET payload_compressed = ?1, compressed_bytes = ?2, uncompressed_bytes = 64 WHERE snapshot_id = 'snap-000001'",
                params![gz.as_slice(), gz.len() as i64],
            )
            .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        "bad_utf8" => plant_payload(&db_path, "snap-000001", b"{\"title\":\"\xff\"}"),
        "bad_json_syntax" => plant_payload(&db_path, "snap-000001", b"{not valid json"),
        "bad_json_unknown_field" => plant_payload(
            &db_path,
            "snap-000001",
            br#"{"schema_version":1,"title":"Bad","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","unknown_field":true}"#,
        ),
        "bad_json_dup_key" => plant_payload(
            &db_path,
            "snap-000001",
            br#"{"schema_version":1,"title":"A","title":"B","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","ext":{}}"#,
        ),
        "bad_json_surrogate" => plant_payload(
            &db_path,
            "snap-000001",
            br#"{"schema_version":1,"title":"\ud800","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","ext":{}}"#,
        ),
        "bad_schema_v99" => plant_payload(
            &db_path,
            "snap-000001",
            br#"{"schema_version":99,"title":"Future","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","ext":{}}"#,
        ),
        "bad_deep_json" => {
            let deep = format!(
                "{{\"schema_version\":1,\"title\":\"D\",\"created_at\":\"2026-01-01T00:00:00Z\",\"updated_at\":\"2026-01-01T00:00:00Z\",\"ext\":{{\"a\":{}1{}}}}}",
                "[".repeat(70),
                "]".repeat(70)
            );
            plant_payload(&db_path, "snap-000001", deep.as_bytes())
        }
        "bad_compositions" => plant_payload(
            &db_path,
            "snap-000001",
            br#"{"schema_version":1,"title":"A","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","compositions":[1],"ext":{}}"#,
        ),
        "bad_asset_path" => {
            let sha = "a".repeat(64);
            let p = format!(
                r#"{{"schema_version":1,"title":"A","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","media":{{"m1":{{"id":"m1","kind":"image","storage":"copied_asset","asset_path":"assets/../escape.png","sha256":"{sha}","size_bytes":10,"width":16,"height":16}}}},"ext":{{}}}}"#
            );
            plant_payload(&db_path, "snap-000001", p.as_bytes())
        }
        "dangling_deliv" => plant_payload(
            &db_path,
            "snap-000001",
            br#"{"schema_version":1,"title":"A","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","deliverables":{"d1":{"id":"d1","name":"D","composition_id":"missing-comp","format":"png","width":100,"height":100}},"ext":{}}"#,
        ),
        "bad_variables" => plant_payload(
            &db_path,
            "snap-000001",
            br#"{"schema_version":1,"title":"A","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","variables":{"v1":1},"ext":{}}"#,
        ),
        "bad_transcripts" => plant_payload(
            &db_path,
            "snap-000001",
            br#"{"schema_version":1,"title":"A","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","transcripts":{"t1":1},"ext":{}}"#,
        ),
        "bad_tr_lang" => plant_bad_transcript(
            &db_path,
            "snap-000001",
            br#"{"schema_version":1,"id":"tr-1","language":"!!","words":[{"index":0,"text":"Hi","start":0,"end":100}]}"#,
        ),
        "bad_tr_word_key" => plant_bad_transcript(
            &db_path,
            "snap-000001",
            br#"{"schema_version":1,"id":"tr-1","language":"en","words":[{"index":0,"text":"Hi","start":0,"end":100,"extra":1}]}"#,
        ),
        "legacy_bundle_ok" => {
            let bundle = format!(
                "{{\"bundle_version\":1,\"project\":{},\"copy_docs\":{{\"docs/legacy.md\":\"# Legacy\\n\"}}}}",
                default_project_json()
            );
            plant_payload(&db_path, "snap-000001", bundle.as_bytes())
        }
        "legacy_bundle_traversal" => {
            let bundle = format!(
                "{{\"bundle_version\":1,\"project\":{},\"copy_docs\":{{\"../outside.md\":\"TAMPERED\"}}}}",
                default_project_json()
            );
            plant_payload(&db_path, "snap-000001", bundle.as_bytes())
        }
        "legacy_bundle_v9" => {
            let bundle = format!(
                "{{\"bundle_version\":9,\"project\":{}}}",
                default_project_json()
            );
            plant_payload(&db_path, "snap-000001", bundle.as_bytes())
        }
        "missing_copy_doc_row" => {
            let proj = project_with_copy_doc_json();
            plant_payload(&db_path, "snap-000001", proj.as_bytes())
        }
        "tamper_copy_doc_nbsp" => {
            let gz = compress_gzip(b"hi");
            let sha = sha256_hex(b"hi");
            let conn = Connection::open(&db_path).map_err(|e| Fail::BadRequest(e.to_string()))?;
            conn.execute(
                "INSERT INTO snapshot_copy_docs (snapshot_id, rel_path, uncompressed_bytes, compressed_bytes, payload_sha256, payload_compressed) VALUES ('snap-000001', ?1, 2, ?2, ?3, ?4)",
                params!["docs/\u{A0}.md", gz.len() as i64, sha, gz.as_slice()],
            )
            .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(())
        }
        other => bad(format!("unknown setup `{other}`")),
    }
}

fn meta_json(m: &SnapshotMetadata, include_compressed_bytes: bool) -> Value {
    if include_compressed_bytes {
        json!({
            "snapshot_id": m.snapshot_id,
            "label": m.label,
            "kind": m.kind.as_str(),
            "created_at": m.created_at,
            "revision": m.revision,
            "uncompressed_bytes": m.uncompressed_bytes,
            "compressed_bytes": m.compressed_bytes,
            "payload_sha256": m.payload_sha256,
        })
    } else {
        json!({
            "snapshot_id": m.snapshot_id,
            "label": m.label,
            "kind": m.kind.as_str(),
            "created_at": m.created_at,
            "revision": m.revision,
            "uncompressed_bytes": m.uncompressed_bytes,
            "compressed_ok": m.compressed_bytes > 0,
            "payload_sha256": m.payload_sha256,
        })
    }
}

fn parse_kind(raw: &str) -> Result<SnapshotKind, Fail> {
    match raw {
        "named" => Ok(SnapshotKind::Named),
        "auto" => Ok(SnapshotKind::Auto),
        other => bad(format!("unknown snapshot kind `{other}`")),
    }
}

fn snapshots_create(a: &Args) -> Answer {
    let label = text(a, "label")?;
    let kind = parse_kind(text(a, "kind")?)?;
    let at = text(a, "at")?;
    let limits = limits_from_args(a)?;
    let setup = opt_str_arg(a, "setup")?.unwrap_or("");

    if let Some(dir_str) = opt_str_arg(a, "dir")? {
        let dir = Path::new(dir_str);
        if a.contains_key("project") {
            let raw_proj = json_text_arg(a, "project")?;
            let proj = Project::from_json_str(&raw_proj)
                .and_then(|p| p.to_json_pretty())
                .unwrap_or(raw_proj);
            let copy_docs = opt_string_map(a, "copy_docs")?;
            let tr_docs = opt_string_map(a, "transcript_docs")?;
            write_project_files(dir, &proj, &copy_docs, &tr_docs, None)?;
        }
        let mut engine = domain(ProjectEngine::open_with_limits(dir, limits))?;
        let meta = domain(engine.create_snapshot(label, kind, at))?;
        return ok(meta_json(&meta, true));
    }

    let tmp = TempProject::new()?;
    let proj = if a.contains_key("project") {
        json_text_arg(a, "project")?
    } else if setup == "missing_copy_doc" {
        project_with_copy_doc_json()
    } else {
        default_project_json()
    };
    let copy_docs = opt_string_map(a, "copy_docs")?;
    let tr_docs = opt_string_map(a, "transcript_docs")?;
    let rev = if setup == "revision_max" { Some(u64::MAX) } else { opt_u64_arg(a, "revision")? };
    write_project_files(&tmp.project, &proj, &copy_docs, &tr_docs, rev)?;

    let res = (|| -> Answer {
        let mut engine = domain(ProjectEngine::open_with_limits(&tmp.project, limits))?;
        if setup == "db_v99" {
            let _ = domain(engine.create_snapshot("Seed", SnapshotKind::Named, "2026-01-01T00:00:01Z"))?;
        }
        apply_post_open_tamper(&tmp.base, &tmp.project, setup)?;
        let meta = domain(engine.create_snapshot(label, kind, at))?;
        ok(meta_json(&meta, false))
    })();
    res.map_err(|e| rewrite_temp_fail(e, &tmp.project))
}

fn snapshots_list(a: &Args) -> Answer {
    let setup = opt_str_arg(a, "setup")?.unwrap_or("");
    if let Some(dir_str) = opt_str_arg(a, "dir")? {
        let engine = domain(ProjectEngine::open(Path::new(dir_str)))?;
        let metas = domain(engine.list_snapshots())?;
        let items: Vec<Value> = metas.iter().map(|m| meta_json(m, true)).collect();
        return ok(items);
    }

    let tmp = TempProject::new()?;
    write_project_files(&tmp.project, &default_project_json(), &BTreeMap::new(), &BTreeMap::new(), None)?;
    let res = (|| -> Answer {
        let mut engine = domain(ProjectEngine::open(&tmp.project))?;
        match setup {
            "two_snaps" => {
                let _ = domain(engine.create_snapshot("First", SnapshotKind::Named, "2026-01-01T00:01:00Z"))?;
                let _ = domain(engine.create_snapshot("Second", SnapshotKind::Auto, "2026-01-01T00:02:00Z"))?;
            }
            "db_v99" | "tamper_label_nbsp" | "tamper_ts_ideographic" | "too_many_rows" => {
                let _ = domain(engine.create_snapshot("Seed", SnapshotKind::Named, "2026-01-01T00:01:00Z"))?;
            }
            _ => {}
        }
        apply_post_open_tamper(&tmp.base, &tmp.project, setup)?;
        let metas = domain(engine.list_snapshots())?;
        let items: Vec<Value> = metas.iter().map(|m| meta_json(m, false)).collect();
        ok(items)
    })();
    res.map_err(|e| rewrite_temp_fail(e, &tmp.project))
}

fn snapshots_load(a: &Args) -> Answer {
    let id = text(a, "id")?;
    let limits = limits_from_args(a)?;
    let setup = opt_str_arg(a, "setup")?.unwrap_or("valid");

    if let Some(dir_str) = opt_str_arg(a, "dir")? {
        let engine = domain(ProjectEngine::open_with_limits(Path::new(dir_str), limits))?;
        let loaded = domain(engine.load_snapshot(id))?;
        let proj = domain(loaded.project.to_json_pretty().map_err(EngineError::Doc))?;
        let mut tr_map = BTreeMap::new();
        for (k, v) in &loaded.transcript_docs {
            tr_map.insert(k.clone(), domain(v.to_json_pretty().map_err(EngineError::Doc))?);
        }
        return ok(json!({
            "metadata": meta_json(&loaded.metadata, true),
            "project": proj,
            "copy_docs": loaded.copy_docs,
            "transcript_docs": tr_map,
        }));
    }

    let tmp = TempProject::new()?;
    let (proj, cdocs, tdocs) = if setup == "valid_with_copy_docs" {
        let mut cd = BTreeMap::new();
        cd.insert("docs/brief.md".to_string(), "# Brief\n¡Hola!\n".to_string());
        (project_with_copy_doc_json(), cd, BTreeMap::new())
    } else if setup == "valid_with_transcripts" {
        let mut td = BTreeMap::new();
        td.insert("tr-1".to_string(), valid_transcript_json());
        (project_with_transcript_json(), BTreeMap::new(), td)
    } else {
        (default_project_json(), BTreeMap::new(), BTreeMap::new())
    };
    write_project_files(&tmp.project, &proj, &cdocs, &tdocs, None)?;

    let res = (|| -> Answer {
        let mut seed_engine = domain(ProjectEngine::open(&tmp.project))?;
        if setup != "empty" && setup != "no_zonda" && setup != "file_zonda" && setup != "dir_db" && setup != "symlink_db" && setup != "junk_db" && setup != "alien_db" && setup != "partial_db" {
            let _ = domain(seed_engine.create_snapshot("Seed", SnapshotKind::Named, "2026-01-01T00:01:00Z"))?;
        }
        drop(seed_engine);
        let engine = domain(ProjectEngine::open_with_limits(&tmp.project, limits))?;
        apply_post_open_tamper(&tmp.base, &tmp.project, setup)?;
        let loaded = domain(engine.load_snapshot(id))?;
        let proj_str = domain(loaded.project.to_json_pretty().map_err(EngineError::Doc))?;
        let mut tr_map = BTreeMap::new();
        for (k, v) in &loaded.transcript_docs {
            tr_map.insert(k.clone(), domain(v.to_json_pretty().map_err(EngineError::Doc))?);
        }
        ok(json!({
            "metadata": meta_json(&loaded.metadata, false),
            "project": proj_str,
            "copy_docs": loaded.copy_docs,
            "transcript_docs": tr_map,
        }))
    })();
    res.map_err(|e| rewrite_temp_fail(e, &tmp.project))
}

fn snapshots_restore(a: &Args) -> Answer {
    let id = text(a, "id")?;
    let limits = limits_from_args(a)?;
    let setup = opt_str_arg(a, "setup")?.unwrap_or("valid_with_copy_docs");

    if let Some(dir_str) = opt_str_arg(a, "dir")? {
        let mut engine = domain(ProjectEngine::open_with_limits(Path::new(dir_str), limits))?;
        let diff = domain(engine.restore_snapshot(id))?;
        let rendered = domain(diff.to_json_pretty().map_err(EngineError::Proto))?;
        return ok(rendered);
    }

    let tmp = TempProject::new()?;
    let (proj, cdocs, tdocs) = if setup == "valid_with_copy_docs" {
        let mut cd = BTreeMap::new();
        cd.insert("docs/brief.md".to_string(), "# Original Brief\n".to_string());
        (project_with_copy_doc_json(), cd, BTreeMap::new())
    } else if setup == "valid_with_transcripts" {
        let mut td = BTreeMap::new();
        td.insert("tr-1".to_string(), valid_transcript_json());
        (project_with_transcript_json(), BTreeMap::new(), td)
    } else {
        (default_project_json(), BTreeMap::new(), BTreeMap::new())
    };
    write_project_files(&tmp.project, &proj, &cdocs, &tdocs, None)?;

    let res = (|| -> Answer {
        let mut seed_engine = domain(ProjectEngine::open(&tmp.project))?;
        if setup != "missing" && setup != "symlink_db" && setup != "junk_db" {
            let _ = domain(seed_engine.create_snapshot("Checkpoint", SnapshotKind::Named, "2026-01-01T00:01:00Z"))?;
        }
        drop(seed_engine);
        if setup == "valid_with_copy_docs" {
            // Mutate live project & Copy Docs so restore performs a real diff.
            let mut mutated_docs = BTreeMap::new();
            mutated_docs.insert("docs/brief.md".to_string(), "# Mutated Draft\n".to_string());
            mutated_docs.insert("docs/extra.md".to_string(), "# Extra\n".to_string());
            let mutated_proj = project_with_copy_doc_json().replace("Snap CopyDoc", "Mutated Title");
            write_project_files(&tmp.project, &mutated_proj, &mutated_docs, &BTreeMap::new(), None)?;
        } else if setup == "valid_with_transcripts" {
            // Drop transcript in live project so restore brings it back.
            write_project_files(&tmp.project, &default_project_json(), &BTreeMap::new(), &BTreeMap::new(), None)?;
            let _ = fs::remove_file(tmp.project.join("assets").join("transcripts").join("tr-1.json"));
        }
        let mut engine = domain(ProjectEngine::open_with_limits(&tmp.project, limits))?;
        apply_post_open_tamper(&tmp.base, &tmp.project, setup)?;
        let diff = domain(engine.restore_snapshot(id))?;
        let rendered = domain(diff.to_json_pretty().map_err(EngineError::Proto))?;
        ok(rendered)
    })();
    res.map_err(|e| rewrite_temp_fail(e, &tmp.project))
}

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use rusqlite::limits::Limit;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, MAX_COPY_DOC_BYTES, MAX_COPY_DOCS_PER_PROJECT, MAX_TRANSCRIPT_BYTES, ParseLimits,
    Project, TranscriptDocument, sha256_bytes, validate_copy_doc_content, validate_copy_doc_path,
    validate_copy_doc_rel_path, validate_identifier, validate_json_depth, validate_label,
    verify_existing_child_within_root,
};

use crate::bus::{validate_copy_docs_consistency, validate_transcript_docs_consistency};
use crate::error::EngineError;
use crate::history::verified_internals_dir;

/// SQLite Time Travel Snapshots database filename inside gitignored `<project>/.zonda/`.
pub const HISTORY_DB_FILE_NAME: &str = "history.db";

/// Current schema version stored in `.zonda/history.db` (`history_meta.schema_version`).
pub const SNAPSHOT_DB_SCHEMA_VERSION: u32 = 1;

/// Maximum UTF-8 byte length accepted for a Time Travel Snapshot label.
pub const MAX_SNAPSHOT_LABEL_BYTES: usize = 256;

/// Maximum number of retained snapshots in `.zonda/history.db` (evicts oldest auto snapshots first).
pub const MAX_SNAPSHOTS: usize = 1024;

const SNAPSHOT_COMPRESSION_GZIP: &str = "gzip";
const SNAPSHOT_BUNDLE_VERSION: u32 = 1;
const META_KEY_SCHEMA_VERSION: &str = "schema_version";
const META_KEY_LAST_SEQ: &str = "last_snapshot_seq";
const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const INITIAL_DECOMPRESS_CAP_BYTES: usize = 64 * 1024;
const MAX_METADATA_SQLITE_LENGTH_BYTES: i32 = 64 * 1024;
const MAX_SNAPSHOT_TRANSCRIPTS_PER_PROJECT: usize = 256;

const SQLITE_SIDECAR_NAMES: [&str; 3] = [
    "history.db-journal",
    "history.db-wal",
    "history.db-shm",
];

/// Origin classification of a Time Travel Snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotKind {
    Named,
    Auto,
}

impl SnapshotKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Named => "named",
            Self::Auto => "auto",
        }
    }

    fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw {
            "named" => Ok(Self::Named),
            "auto" => Ok(Self::Auto),
            _ => Err(EngineError::CorruptSnapshot {
                reason: "unrecognized snapshot kind in history.db",
            }),
        }
    }
}

/// Persisted metadata describing one compressed Time Travel Snapshot in `.zonda/history.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotMetadata {
    pub snapshot_id: String,
    pub label: String,
    pub kind: SnapshotKind,
    pub created_at: String,
    pub revision: u64,
    pub uncompressed_bytes: u64,
    pub compressed_bytes: u64,
    pub payload_sha256: String,
}

/// Immutable, validated payload read from `.zonda/history.db` without mutating live project state.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedSnapshot {
    pub metadata: SnapshotMetadata,
    pub project: Project,
    pub copy_docs: BTreeMap<String, String>,
    pub transcript_docs: BTreeMap<String, TranscriptDocument>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotBundle {
    bundle_version: u32,
    project: Project,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    copy_docs: BTreeMap<String, String>,
}

/// SQLite-backed Time Travel Snapshot store operating strictly within `<project>/.zonda/history.db`.
pub struct SnapshotStore;

impl SnapshotStore {
    /// Captures and stores a compressed snapshot of `project`, its `copy_docs`, and its loaded
    /// `transcript_docs` in `<project>/.zonda/history.db`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_snapshot(
        canonical_project_dir: &Path,
        project: &Project,
        copy_docs: &BTreeMap<String, String>,
        transcript_docs: &BTreeMap<String, TranscriptDocument>,
        revision: u64,
        label: &str,
        kind: SnapshotKind,
        created_at: &str,
        limits: ParseLimits,
    ) -> Result<SnapshotMetadata, EngineError> {
        validate_snapshot_label(label)?;
        validate_snapshot_timestamp(created_at)?;
        project.validate()?;
        validate_copy_docs_consistency(project, copy_docs)?;
        validate_transcript_docs_consistency(project, transcript_docs)?;
        if transcript_docs.len() > MAX_SNAPSHOT_TRANSCRIPTS_PER_PROJECT {
            return Err(EngineError::CorruptSnapshot {
                reason: "snapshot transcript count exceeds maximum allowed entries",
            });
        }

        let mut encoded_docs: Vec<(&str, i64, i64, String, Vec<u8>)> =
            Vec::with_capacity(copy_docs.len());
        for (rel_path, content) in copy_docs {
            let doc_bytes = content.as_bytes();
            let doc_sha = sha256_bytes(doc_bytes);
            let doc_compressed = compress_gzip(doc_bytes)?;
            if doc_compressed.is_empty() {
                return Err(EngineError::CorruptSnapshot {
                    reason: "compressed Copy Doc payload cannot be empty",
                });
            }
            if doc_compressed.len() > MAX_COPY_DOC_BYTES.saturating_add(1024) {
                return Err(EngineError::Doc(DocError::FileTooLarge {
                    actual: doc_compressed.len() as u64,
                    max: MAX_COPY_DOC_BYTES,
                }));
            }
            let doc_uncomp_i64 = i64::try_from(doc_bytes.len()).map_err(|_| {
                EngineError::CorruptSnapshot {
                    reason: "Copy Doc uncompressed size exceeds SQLite integer range",
                }
            })?;
            let doc_comp_i64 = i64::try_from(doc_compressed.len()).map_err(|_| {
                EngineError::CorruptSnapshot {
                    reason: "Copy Doc compressed size exceeds SQLite integer range",
                }
            })?;
            encoded_docs.push((
                rel_path.as_str(),
                doc_uncomp_i64,
                doc_comp_i64,
                doc_sha,
                doc_compressed,
            ));
        }

        let mut encoded_transcripts: Vec<(&str, i64, i64, String, Vec<u8>)> =
            Vec::with_capacity(transcript_docs.len());
        for (transcript_id, tr_doc) in transcript_docs {
            if !project.transcripts.contains_key(transcript_id) {
                continue;
            }
            let rendered = tr_doc.to_json_pretty()?;
            let tr_bytes = rendered.as_bytes();
            if tr_bytes.len() > MAX_TRANSCRIPT_BYTES {
                return Err(EngineError::Doc(DocError::FileTooLarge {
                    actual: tr_bytes.len() as u64,
                    max: MAX_TRANSCRIPT_BYTES,
                }));
            }
            let tr_sha = sha256_bytes(tr_bytes);
            let tr_compressed = compress_gzip(tr_bytes)?;
            if tr_compressed.is_empty() {
                return Err(EngineError::CorruptSnapshot {
                    reason: "compressed transcript payload cannot be empty",
                });
            }
            if tr_compressed.len() > MAX_TRANSCRIPT_BYTES.saturating_add(1024) {
                return Err(EngineError::Doc(DocError::FileTooLarge {
                    actual: tr_compressed.len() as u64,
                    max: MAX_TRANSCRIPT_BYTES,
                }));
            }
            let tr_uncomp_i64 = i64::try_from(tr_bytes.len()).map_err(|_| {
                EngineError::CorruptSnapshot {
                    reason: "transcript uncompressed size exceeds SQLite integer range",
                }
            })?;
            let tr_comp_i64 = i64::try_from(tr_compressed.len()).map_err(|_| {
                EngineError::CorruptSnapshot {
                    reason: "transcript compressed size exceeds SQLite integer range",
                }
            })?;
            encoded_transcripts.push((
                transcript_id.as_str(),
                tr_uncomp_i64,
                tr_comp_i64,
                tr_sha,
                tr_compressed,
            ));
        }

        let canonical_json = project.to_json_pretty()?;
        let raw_bytes = canonical_json.as_bytes();
        if raw_bytes.len() > limits.max_bytes {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: raw_bytes.len() as u64,
                max: limits.max_bytes,
            }));
        }
        validate_json_depth(raw_bytes, limits.max_depth)?;

        let payload_sha256 = sha256_bytes(raw_bytes);
        let compressed = compress_gzip(raw_bytes)?;
        if compressed.is_empty() {
            return Err(EngineError::CorruptSnapshot {
                reason: "compressed snapshot payload cannot be empty",
            });
        }
        if compressed.len() > limits.max_bytes {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: compressed.len() as u64,
                max: limits.max_bytes,
            }));
        }

        let revision_i64 = i64::try_from(revision).map_err(|_| EngineError::RevisionOverflow)?;
        let uncompressed_len = raw_bytes.len() as u64;
        let compressed_len = compressed.len() as u64;
        let uncompressed_i64 =
            i64::try_from(uncompressed_len).map_err(|_| EngineError::CorruptSnapshot {
                reason: "uncompressed snapshot size exceeds SQLite integer range",
            })?;
        let compressed_i64 =
            i64::try_from(compressed_len).map_err(|_| EngineError::CorruptSnapshot {
                reason: "compressed snapshot size exceeds SQLite integer range",
            })?;

        let mut conn = open_or_init(canonical_project_dir)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|source| EngineError::SnapshotDb { source })?;

        let meta_last_seq = read_last_seq(&tx)?;
        let table_max_seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM snapshots",
                [],
                |row| row.get(0),
            )
            .map_err(|source| EngineError::SnapshotDb { source })?;
        if table_max_seq < 0 {
            return Err(EngineError::CorruptSnapshot {
                reason: "negative snapshot sequence in history.db",
            });
        }

        let next_seq = meta_last_seq
            .max(table_max_seq)
            .checked_add(1)
            .ok_or(EngineError::CorruptSnapshot {
                reason: "snapshot sequence counter overflowed",
            })?;
        let snapshot_id = format!("snap-{next_seq:06}");

        let _ = tx
            .execute(
                "INSERT INTO snapshots (
                    seq,
                    snapshot_id,
                    label,
                    kind,
                    created_at,
                    revision,
                    compression,
                    uncompressed_bytes,
                    compressed_bytes,
                    payload_sha256,
                    payload_compressed
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    next_seq,
                    &snapshot_id,
                    label,
                    kind.as_str(),
                    created_at,
                    revision_i64,
                    SNAPSHOT_COMPRESSION_GZIP,
                    uncompressed_i64,
                    compressed_i64,
                    &payload_sha256,
                    compressed.as_slice(),
                ],
            )
            .map_err(|source| EngineError::SnapshotDb { source })?;

        for (rel_path, doc_uncomp_i64, doc_comp_i64, doc_sha, doc_compressed) in &encoded_docs {
            let _ = tx
                .execute(
                    "INSERT INTO snapshot_copy_docs (
                        snapshot_id,
                        rel_path,
                        uncompressed_bytes,
                        compressed_bytes,
                        payload_sha256,
                        payload_compressed
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        &snapshot_id,
                        rel_path,
                        doc_uncomp_i64,
                        doc_comp_i64,
                        doc_sha,
                        doc_compressed.as_slice(),
                    ],
                )
                .map_err(|source| EngineError::SnapshotDb { source })?;
        }

        for (transcript_id, tr_uncomp_i64, tr_comp_i64, tr_sha, tr_compressed) in
            &encoded_transcripts
        {
            let _ = tx
                .execute(
                    "INSERT INTO snapshot_transcript_docs (
                        snapshot_id,
                        transcript_id,
                        uncompressed_bytes,
                        compressed_bytes,
                        payload_sha256,
                        payload_compressed
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        &snapshot_id,
                        transcript_id,
                        tr_uncomp_i64,
                        tr_comp_i64,
                        tr_sha,
                        tr_compressed.as_slice(),
                    ],
                )
                .map_err(|source| EngineError::SnapshotDb { source })?;
        }

        let _ = tx
            .execute(
                "INSERT INTO history_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![META_KEY_LAST_SEQ, next_seq.to_string()],
            )
            .map_err(|source| EngineError::SnapshotDb { source })?;

        enforce_retention_cap(&tx, MAX_SNAPSHOTS)?;

        tx.commit()
            .map_err(|source| EngineError::SnapshotDb { source })?;

        Ok(SnapshotMetadata {
            snapshot_id,
            label: label.to_string(),
            kind,
            created_at: created_at.to_string(),
            revision,
            uncompressed_bytes: uncompressed_len,
            compressed_bytes: compressed_len,
            payload_sha256,
        })
    }

    /// Lists persisted snapshots in `.zonda/history.db`, ordered newest first.
    /// Returns an empty vector if `.zonda/history.db` does not yet exist.
    pub(crate) fn list_snapshots(
        canonical_project_dir: &Path,
    ) -> Result<Vec<SnapshotMetadata>, EngineError> {
        let Some(conn) =
            open_readonly_if_exists(canonical_project_dir, MAX_METADATA_SQLITE_LENGTH_BYTES)?
        else {
            return Ok(Vec::new());
        };

        let total_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM snapshots", [], |row| row.get(0))
            .map_err(|source| EngineError::SnapshotDb { source })?;
        if total_count < 0 || total_count > i64::try_from(MAX_SNAPSHOTS).unwrap_or(i64::MAX) {
            return Err(EngineError::CorruptSnapshot {
                reason: "snapshot count in history.db exceeds maximum allowed entries",
            });
        }

        let mut stmt = conn
            .prepare(
                "SELECT
                    snapshot_id,
                    label,
                    kind,
                    created_at,
                    revision,
                    uncompressed_bytes,
                    compressed_bytes,
                    payload_sha256
                 FROM snapshots
                 ORDER BY seq DESC",
            )
            .map_err(|source| EngineError::SnapshotDb { source })?;

        let mut rows = stmt
            .query([])
            .map_err(|source| EngineError::SnapshotDb { source })?;
        let mut results = Vec::with_capacity(usize::try_from(total_count).unwrap_or(0));
        while let Some(row) = rows
            .next()
            .map_err(|source| EngineError::SnapshotDb { source })?
        {
            results.push(parse_metadata_row(row)?);
        }

        Ok(results)
    }

    /// Fetches metadata for a single snapshot ID without decompressing its document payload.
    pub(crate) fn get_snapshot(
        canonical_project_dir: &Path,
        snapshot_id: &str,
    ) -> Result<SnapshotMetadata, EngineError> {
        validate_identifier(snapshot_id, "snapshot_id")?;

        let Some(conn) =
            open_readonly_if_exists(canonical_project_dir, MAX_METADATA_SQLITE_LENGTH_BYTES)?
        else {
            return Err(EngineError::SnapshotNotFound {
                snapshot_id: snapshot_id.to_string(),
            });
        };

        let mut stmt = conn
            .prepare(
                "SELECT
                    snapshot_id,
                    label,
                    kind,
                    created_at,
                    revision,
                    uncompressed_bytes,
                    compressed_bytes,
                    payload_sha256
                 FROM snapshots
                 WHERE snapshot_id = ?1",
            )
            .map_err(|source| EngineError::SnapshotDb { source })?;

        let maybe_meta = stmt
            .query_row([snapshot_id], |row| Ok(parse_metadata_row(row)))
            .optional()
            .map_err(|source| EngineError::SnapshotDb { source })?;

        match maybe_meta {
            Some(Ok(meta)) => Ok(meta),
            Some(Err(err)) => Err(err),
            None => Err(EngineError::SnapshotNotFound {
                snapshot_id: snapshot_id.to_string(),
            }),
        }
    }

    /// Loads, verifies, decompresses (with pre-decode size/depth bounds), and validates a snapshot
    /// along with all captured `docs/*.md` Copy Docs and `assets/transcripts/*.json` transcripts.
    #[allow(clippy::type_complexity)]
    pub(crate) fn load_snapshot(
        canonical_project_dir: &Path,
        snapshot_id: &str,
        limits: ParseLimits,
    ) -> Result<
        (
            SnapshotMetadata,
            Project,
            BTreeMap<String, String>,
            BTreeMap<String, TranscriptDocument>,
        ),
        EngineError,
    > {
        validate_identifier(snapshot_id, "snapshot_id")?;

        let sqlite_len_limit = i32::try_from(
            limits
                .max_bytes
                .max(MAX_COPY_DOC_BYTES.saturating_add(1024))
                .max(MAX_TRANSCRIPT_BYTES.saturating_add(1024)),
        )
        .unwrap_or(i32::MAX)
        .max(MAX_METADATA_SQLITE_LENGTH_BYTES);
        let Some(conn) = open_readonly_if_exists(canonical_project_dir, sqlite_len_limit)? else {
            return Err(EngineError::SnapshotNotFound {
                snapshot_id: snapshot_id.to_string(),
            });
        };

        // Pre-verify metadata and SQLite BLOB byte length before loading the BLOB into Rust memory.
        let mut header_stmt = conn
            .prepare(
                "SELECT
                    snapshot_id,
                    label,
                    kind,
                    created_at,
                    revision,
                    uncompressed_bytes,
                    compressed_bytes,
                    payload_sha256,
                    compression,
                    LENGTH(payload_compressed)
                 FROM snapshots
                 WHERE snapshot_id = ?1",
            )
            .map_err(|source| EngineError::SnapshotDb { source })?;

        let maybe_header = header_stmt
            .query_row([snapshot_id], |row| {
                let meta_res = parse_metadata_row(row);
                let compression: String = row.get(8)?;
                let blob_len_i64: i64 = row.get(9)?;
                Ok((meta_res, compression, blob_len_i64))
            })
            .optional()
            .map_err(|source| EngineError::SnapshotDb { source })?;

        let Some((meta_res, compression, blob_len_i64)) = maybe_header else {
            return Err(EngineError::SnapshotNotFound {
                snapshot_id: snapshot_id.to_string(),
            });
        };

        let meta = meta_res?;
        if compression != SNAPSHOT_COMPRESSION_GZIP {
            return Err(EngineError::CorruptSnapshot {
                reason: "unsupported snapshot compression codec",
            });
        }
        let blob_len = u64::try_from(blob_len_i64).map_err(|_| EngineError::CorruptSnapshot {
            reason: "negative compressed blob length in history.db",
        })?;
        if blob_len > limits.max_bytes as u64 {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: blob_len,
                max: limits.max_bytes,
            }));
        }
        if blob_len != meta.compressed_bytes {
            return Err(EngineError::CorruptSnapshot {
                reason: "compressed snapshot blob length does not match metadata",
            });
        }
        if meta.uncompressed_bytes == 0 {
            return Err(EngineError::CorruptSnapshot {
                reason: "snapshot uncompressed_bytes must be greater than zero",
            });
        }
        if meta.uncompressed_bytes > limits.max_bytes as u64 {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: meta.uncompressed_bytes,
                max: limits.max_bytes,
            }));
        }

        let payload_compressed: Vec<u8> = conn
            .query_row(
                "SELECT payload_compressed FROM snapshots WHERE snapshot_id = ?1",
                [snapshot_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|source| EngineError::SnapshotDb { source })?
            .ok_or_else(|| EngineError::SnapshotNotFound {
                snapshot_id: snapshot_id.to_string(),
            })?;

        if payload_compressed.len() > limits.max_bytes {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: payload_compressed.len() as u64,
                max: limits.max_bytes,
            }));
        }
        if payload_compressed.len() as u64 != meta.compressed_bytes {
            return Err(EngineError::CorruptSnapshot {
                reason: "compressed snapshot blob length does not match metadata",
            });
        }

        let decompressed = decompress_gzip_bounded(
            &payload_compressed,
            meta.uncompressed_bytes,
            limits.max_bytes,
        )?;
        if decompressed.len() as u64 != meta.uncompressed_bytes {
            return Err(EngineError::CorruptSnapshot {
                reason: "decompressed snapshot length does not match metadata",
            });
        }
        if sha256_bytes(&decompressed) != meta.payload_sha256 {
            return Err(EngineError::CorruptSnapshot {
                reason: "snapshot payload sha256 checksum mismatch",
            });
        }

        let (project, copy_docs, transcript_docs) =
            decode_snapshot_payload(&conn, snapshot_id, &decompressed, limits)?;
        Ok((meta, project, copy_docs, transcript_docs))
    }
}

#[allow(clippy::type_complexity)]
fn decode_snapshot_payload(
    conn: &Connection,
    snapshot_id: &str,
    decompressed: &[u8],
    limits: ParseLimits,
) -> Result<
    (
        Project,
        BTreeMap<String, String>,
        BTreeMap<String, TranscriptDocument>,
    ),
    EngineError,
> {
    if decompressed.len() > limits.max_bytes {
        return Err(EngineError::Doc(DocError::FileTooLarge {
            actual: decompressed.len() as u64,
            max: limits.max_bytes,
        }));
    }
    validate_json_depth(decompressed, limits.max_depth.saturating_add(1))?;

    let text = std::str::from_utf8(decompressed)
        .map_err(|source| EngineError::Doc(DocError::InvalidUtf8 { source }))?;

    if let Ok(bundle) = serde_json::from_str::<SnapshotBundle>(text) {
        let SnapshotBundle {
            bundle_version,
            project,
            copy_docs,
        } = bundle;
        if bundle_version != SNAPSHOT_BUNDLE_VERSION {
            return Err(EngineError::CorruptSnapshot {
                reason: "unsupported snapshot bundle version in history.db",
            });
        }
        project.validate()?;
        for (path, content) in &copy_docs {
            let _ = validate_copy_doc_rel_path(path)?;
            validate_copy_doc_content(content)?;
        }
        validate_copy_docs_consistency(&project, &copy_docs).map_err(|err| match err {
            EngineError::Doc(doc_err) => EngineError::Doc(doc_err),
            _ => EngineError::CorruptSnapshot {
                reason: "snapshot bundle copy_docs do not match attached project copy_docs",
            },
        })?;
        let transcript_docs = load_snapshot_transcript_docs(conn, snapshot_id, limits)?;
        validate_transcript_docs_consistency(&project, &transcript_docs).map_err(|err| match err {
            EngineError::Doc(doc_err) => EngineError::Doc(doc_err),
            _ => EngineError::CorruptSnapshot {
                reason: "snapshot transcript_docs do not match project transcripts",
            },
        })?;
        return Ok((project, copy_docs, transcript_docs));
    }

    // Legacy A4 / AI2 snapshot row containing a raw `Project` JSON payload plus optional
    // `snapshot_copy_docs` and `snapshot_transcript_docs` rows.
    let project = Project::from_json_bytes_with_limits(decompressed, limits)?;
    let copy_docs = load_snapshot_copy_docs(conn, snapshot_id)?;
    validate_copy_docs_consistency(&project, &copy_docs).map_err(|err| match err {
        EngineError::Doc(doc_err) => EngineError::Doc(doc_err),
        _ => EngineError::CorruptSnapshot {
            reason: "legacy snapshot references attached copy docs without captured content",
        },
    })?;
    let transcript_docs = load_snapshot_transcript_docs(conn, snapshot_id, limits)?;
    validate_transcript_docs_consistency(&project, &transcript_docs).map_err(|err| match err {
        EngineError::Doc(doc_err) => EngineError::Doc(doc_err),
        _ => EngineError::CorruptSnapshot {
            reason: "snapshot transcript_docs do not match project transcripts",
        },
    })?;
    Ok((project, copy_docs, transcript_docs))
}

fn load_snapshot_copy_docs(
    conn: &Connection,
    snapshot_id: &str,
) -> Result<BTreeMap<String, String>, EngineError> {
    if !table_exists(conn, "snapshot_copy_docs")? {
        return Ok(BTreeMap::new());
    }
    let max_doc_bytes = MAX_COPY_DOC_BYTES;

    let doc_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM snapshot_copy_docs WHERE snapshot_id = ?1",
            [snapshot_id],
            |row| row.get(0),
        )
        .map_err(|source| EngineError::SnapshotDb { source })?;
    if doc_count < 0
        || doc_count > i64::try_from(MAX_COPY_DOCS_PER_PROJECT).unwrap_or(i64::MAX)
    {
        return Err(EngineError::CorruptSnapshot {
            reason: "snapshot Copy Doc count exceeds maximum allowed entries",
        });
    }

    let mut header_stmt = conn
        .prepare(
            "SELECT
                rel_path,
                uncompressed_bytes,
                compressed_bytes,
                payload_sha256,
                LENGTH(payload_compressed)
             FROM snapshot_copy_docs
             WHERE snapshot_id = ?1
             ORDER BY rel_path ASC",
        )
        .map_err(|source| EngineError::SnapshotDb { source })?;

    let mut headers: Vec<(String, u64, u64, String)> =
        Vec::with_capacity(usize::try_from(doc_count).unwrap_or(0));
    let mut rows = header_stmt
        .query([snapshot_id])
        .map_err(|source| EngineError::SnapshotDb { source })?;
    while let Some(row) = rows
        .next()
        .map_err(|source| EngineError::SnapshotDb { source })?
    {
        let rel_path: String = row
            .get(0)
            .map_err(|source| EngineError::SnapshotDb { source })?;
        let uncomp_i64: i64 = row
            .get(1)
            .map_err(|source| EngineError::SnapshotDb { source })?;
        let comp_i64: i64 = row
            .get(2)
            .map_err(|source| EngineError::SnapshotDb { source })?;
        let sha: String = row
            .get(3)
            .map_err(|source| EngineError::SnapshotDb { source })?;
        let blob_len_i64: i64 = row
            .get(4)
            .map_err(|source| EngineError::SnapshotDb { source })?;

        let normalized = validate_copy_doc_path(&rel_path)?;
        if normalized != rel_path {
            return Err(EngineError::CorruptSnapshot {
                reason: "non-canonical Copy Doc path in history.db",
            });
        }
        let uncomp = u64::try_from(uncomp_i64).map_err(|_| EngineError::CorruptSnapshot {
            reason: "negative Copy Doc uncompressed_bytes in history.db",
        })?;
        let comp = u64::try_from(comp_i64).map_err(|_| EngineError::CorruptSnapshot {
            reason: "negative Copy Doc compressed_bytes in history.db",
        })?;
        let blob_len = u64::try_from(blob_len_i64).map_err(|_| EngineError::CorruptSnapshot {
            reason: "negative Copy Doc blob length in history.db",
        })?;
        if comp == 0 || blob_len != comp {
            return Err(EngineError::CorruptSnapshot {
                reason: "Copy Doc compressed blob length mismatch in history.db",
            });
        }
        if uncomp > max_doc_bytes as u64
            || blob_len > (max_doc_bytes as u64).saturating_add(1024)
        {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: uncomp.max(blob_len),
                max: max_doc_bytes,
            }));
        }
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(EngineError::CorruptSnapshot {
                reason: "invalid Copy Doc sha256 checksum in history.db",
            });
        }
        headers.push((rel_path, uncomp, comp, sha));
    }
    drop(rows);
    drop(header_stmt);

    let mut copy_docs = BTreeMap::new();
    let mut blob_stmt = conn
        .prepare(
            "SELECT payload_compressed
             FROM snapshot_copy_docs
             WHERE snapshot_id = ?1 AND rel_path = ?2",
        )
        .map_err(|source| EngineError::SnapshotDb { source })?;

    for (rel_path, uncomp, comp, expected_sha) in headers {
        let compressed: Vec<u8> = blob_stmt
            .query_row(params![snapshot_id, &rel_path], |row| row.get(0))
            .map_err(|source| EngineError::SnapshotDb { source })?;
        if compressed.len() as u64 != comp {
            return Err(EngineError::CorruptSnapshot {
                reason: "Copy Doc compressed blob length does not match metadata",
            });
        }
        let decompressed = decompress_gzip_bounded(&compressed, uncomp, max_doc_bytes)?;
        if decompressed.len() as u64 != uncomp {
            return Err(EngineError::CorruptSnapshot {
                reason: "Copy Doc decompressed length does not match metadata",
            });
        }
        if sha256_bytes(&decompressed) != expected_sha {
            return Err(EngineError::CorruptSnapshot {
                reason: "Copy Doc payload sha256 checksum mismatch",
            });
        }
        let text = std::str::from_utf8(&decompressed)
            .map_err(|source| EngineError::Doc(DocError::InvalidUtf8 { source }))?;
        validate_copy_doc_content(text)?;
        copy_docs.insert(rel_path, text.to_string());
    }

    Ok(copy_docs)
}

fn load_snapshot_transcript_docs(
    conn: &Connection,
    snapshot_id: &str,
    limits: ParseLimits,
) -> Result<BTreeMap<String, TranscriptDocument>, EngineError> {
    if !table_exists(conn, "snapshot_transcript_docs")? {
        return Ok(BTreeMap::new());
    }
    let tr_limits = ParseLimits {
        max_bytes: limits.max_bytes.min(MAX_TRANSCRIPT_BYTES),
        max_depth: limits.max_depth,
    };

    let row_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM snapshot_transcript_docs WHERE snapshot_id = ?1",
            [snapshot_id],
            |row| row.get(0),
        )
        .map_err(|source| EngineError::SnapshotDb { source })?;
    if row_count < 0
        || row_count > i64::try_from(MAX_SNAPSHOT_TRANSCRIPTS_PER_PROJECT).unwrap_or(i64::MAX)
    {
        return Err(EngineError::CorruptSnapshot {
            reason: "snapshot transcript count exceeds maximum allowed entries",
        });
    }

    let mut header_stmt = conn
        .prepare(
            "SELECT
                transcript_id,
                uncompressed_bytes,
                compressed_bytes,
                payload_sha256,
                LENGTH(payload_compressed)
             FROM snapshot_transcript_docs
             WHERE snapshot_id = ?1
             ORDER BY transcript_id ASC",
        )
        .map_err(|source| EngineError::SnapshotDb { source })?;

    let mut headers: Vec<(String, u64, u64, String)> =
        Vec::with_capacity(usize::try_from(row_count).unwrap_or(0));
    let mut rows = header_stmt
        .query([snapshot_id])
        .map_err(|source| EngineError::SnapshotDb { source })?;
    while let Some(row) = rows
        .next()
        .map_err(|source| EngineError::SnapshotDb { source })?
    {
        let transcript_id: String = row
            .get(0)
            .map_err(|source| EngineError::SnapshotDb { source })?;
        let uncomp_i64: i64 = row
            .get(1)
            .map_err(|source| EngineError::SnapshotDb { source })?;
        let comp_i64: i64 = row
            .get(2)
            .map_err(|source| EngineError::SnapshotDb { source })?;
        let sha: String = row
            .get(3)
            .map_err(|source| EngineError::SnapshotDb { source })?;
        let blob_len_i64: i64 = row
            .get(4)
            .map_err(|source| EngineError::SnapshotDb { source })?;

        validate_identifier(&transcript_id, "snapshot.transcript_id")?;
        let uncomp = u64::try_from(uncomp_i64).map_err(|_| EngineError::CorruptSnapshot {
            reason: "negative transcript uncompressed_bytes in history.db",
        })?;
        let comp = u64::try_from(comp_i64).map_err(|_| EngineError::CorruptSnapshot {
            reason: "negative transcript compressed_bytes in history.db",
        })?;
        let blob_len = u64::try_from(blob_len_i64).map_err(|_| EngineError::CorruptSnapshot {
            reason: "negative transcript blob length in history.db",
        })?;
        if uncomp == 0 || comp == 0 || blob_len != comp {
            return Err(EngineError::CorruptSnapshot {
                reason: "transcript compressed blob length mismatch in history.db",
            });
        }
        if uncomp > tr_limits.max_bytes as u64
            || blob_len > (tr_limits.max_bytes as u64).saturating_add(1024)
        {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: uncomp.max(blob_len),
                max: tr_limits.max_bytes,
            }));
        }
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(EngineError::CorruptSnapshot {
                reason: "invalid transcript sha256 checksum in history.db",
            });
        }
        headers.push((transcript_id, uncomp, comp, sha));
    }
    drop(rows);
    drop(header_stmt);

    let mut transcript_docs = BTreeMap::new();
    let mut blob_stmt = conn
        .prepare(
            "SELECT payload_compressed
             FROM snapshot_transcript_docs
             WHERE snapshot_id = ?1 AND transcript_id = ?2",
        )
        .map_err(|source| EngineError::SnapshotDb { source })?;

    for (transcript_id, uncomp, comp, expected_sha) in headers {
        let compressed: Vec<u8> = blob_stmt
            .query_row(params![snapshot_id, &transcript_id], |row| row.get(0))
            .map_err(|source| EngineError::SnapshotDb { source })?;
        if compressed.len() as u64 != comp {
            return Err(EngineError::CorruptSnapshot {
                reason: "transcript compressed blob length does not match metadata",
            });
        }
        let decompressed = decompress_gzip_bounded(&compressed, uncomp, tr_limits.max_bytes)?;
        if decompressed.len() as u64 != uncomp {
            return Err(EngineError::CorruptSnapshot {
                reason: "transcript decompressed length does not match metadata",
            });
        }
        if sha256_bytes(&decompressed) != expected_sha {
            return Err(EngineError::CorruptSnapshot {
                reason: "transcript payload sha256 checksum mismatch",
            });
        }
        let doc = TranscriptDocument::from_json_bytes_with_limits(&decompressed, tr_limits)?;
        if doc.id != transcript_id {
            return Err(EngineError::CorruptSnapshot {
                reason: "snapshot transcript document id does not match row key",
            });
        }
        transcript_docs.insert(transcript_id, doc);
    }

    Ok(transcript_docs)
}

fn validate_snapshot_label(label: &str) -> Result<(), EngineError> {
    validate_label(label, "snapshot.label")?;
    if label.len() > MAX_SNAPSHOT_LABEL_BYTES {
        return Err(EngineError::Doc(DocError::InvalidField {
            field: "snapshot.label",
            reason: "snapshot label exceeds maximum allowed length (256 bytes)",
        }));
    }
    if label.chars().any(char::is_control) {
        return Err(EngineError::Doc(DocError::InvalidField {
            field: "snapshot.label",
            reason: "snapshot label cannot contain control characters",
        }));
    }
    Ok(())
}

fn validate_snapshot_timestamp(timestamp: &str) -> Result<(), EngineError> {
    if timestamp.trim().is_empty()
        || timestamp.contains('\0')
        || timestamp.chars().any(char::is_control)
    {
        return Err(EngineError::Doc(DocError::InvalidField {
            field: "snapshot.created_at",
            reason: "snapshot timestamp cannot be empty or contain control characters",
        }));
    }
    Ok(())
}

fn compress_gzip(raw: &[u8]) -> Result<Vec<u8>, EngineError> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder
        .write_all(raw)
        .map_err(|_| EngineError::CorruptSnapshot {
            reason: "failed to compress snapshot payload",
        })?;
    encoder.finish().map_err(|_| EngineError::CorruptSnapshot {
        reason: "failed to finalize compressed snapshot payload",
    })
}

fn decompress_gzip_bounded(
    compressed: &[u8],
    expected_uncompressed: u64,
    max_bytes: usize,
) -> Result<Vec<u8>, EngineError> {
    let initial_cap = usize::try_from(expected_uncompressed)
        .unwrap_or(0)
        .min(max_bytes)
        .min(INITIAL_DECOMPRESS_CAP_BYTES);
    let mut buf = Vec::with_capacity(initial_cap);
    let read_limit = (max_bytes as u64).saturating_add(1);
    let mut decoder = GzDecoder::new(compressed).take(read_limit);
    decoder
        .read_to_end(&mut buf)
        .map_err(|_| EngineError::CorruptSnapshot {
            reason: "failed to decompress gzip snapshot payload",
        })?;
    if buf.len() > max_bytes {
        return Err(EngineError::Doc(DocError::FileTooLarge {
            actual: buf.len() as u64,
            max: max_bytes,
        }));
    }
    Ok(buf)
}

fn verified_db_path(
    canonical_project_dir: &Path,
    must_exist: bool,
) -> Result<Option<PathBuf>, EngineError> {
    let internals_dir = verified_internals_dir(canonical_project_dir)?;

    for sidecar in SQLITE_SIDECAR_NAMES {
        if let Some(existing) = verify_existing_child_within_root(&internals_dir, sidecar)?
            && !existing.is_file()
        {
            return Err(EngineError::CorruptSnapshot {
                reason: "history.db SQLite sidecar is not a regular file",
            });
        }
    }

    match verify_existing_child_within_root(&internals_dir, HISTORY_DB_FILE_NAME)? {
        Some(existing) => {
            if !existing.is_file() {
                return Err(EngineError::CorruptSnapshot {
                    reason: "history.db is not a regular file",
                });
            }
            Ok(Some(existing))
        }
        None => {
            if must_exist {
                Ok(None)
            } else {
                Ok(Some(internals_dir.join(HISTORY_DB_FILE_NAME)))
            }
        }
    }
}

fn open_readonly_if_exists(
    canonical_project_dir: &Path,
    sqlite_length_limit: i32,
) -> Result<Option<Connection>, EngineError> {
    let Some(db_path) = verified_db_path(canonical_project_dir, true)? else {
        return Ok(None);
    };

    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|source| EngineError::SnapshotDb { source })?;
    conn.busy_timeout(SQLITE_BUSY_TIMEOUT)
        .map_err(|source| EngineError::SnapshotDb { source })?;
    let _ = conn
        .set_limit(Limit::SQLITE_LIMIT_LENGTH, sqlite_length_limit)
        .map_err(|source| EngineError::SnapshotDb { source })?;

    validate_existing_schema(&conn)?;
    Ok(Some(conn))
}

fn open_or_init(canonical_project_dir: &Path) -> Result<Connection, EngineError> {
    let db_path = verified_db_path(canonical_project_dir, false)?.ok_or(
        EngineError::CorruptSnapshot {
            reason: "unable to resolve history.db target path",
        },
    )?;

    let mut conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|source| EngineError::SnapshotDb { source })?;
    conn.busy_timeout(SQLITE_BUSY_TIMEOUT)
        .map_err(|source| EngineError::SnapshotDb { source })?;
    conn.pragma_update(None, "journal_mode", "DELETE")
        .map_err(|source| EngineError::SnapshotDb { source })?;
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(|source| EngineError::SnapshotDb { source })?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|source| EngineError::SnapshotDb { source })?;

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|source| EngineError::SnapshotDb { source })?;

    let meta_exists = table_exists(&tx, "history_meta")?;
    let snapshots_exists = table_exists(&tx, "snapshots")?;

    match (meta_exists, snapshots_exists) {
        (false, false) => {
            let user_table_count: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|source| EngineError::SnapshotDb { source })?;
            if user_table_count > 0 {
                return Err(EngineError::CorruptSnapshot {
                    reason: "history.db contains unrecognized tables without snapshot schema",
                });
            }

            tx.execute_batch(
                "CREATE TABLE history_meta (
                    key TEXT PRIMARY KEY NOT NULL,
                    value TEXT NOT NULL
                ) STRICT;

                CREATE TABLE snapshots (
                    seq INTEGER PRIMARY KEY NOT NULL,
                    snapshot_id TEXT NOT NULL UNIQUE,
                    label TEXT NOT NULL,
                    kind TEXT NOT NULL CHECK (kind IN ('named', 'auto')),
                    created_at TEXT NOT NULL,
                    revision INTEGER NOT NULL CHECK (revision >= 0),
                    compression TEXT NOT NULL CHECK (compression = 'gzip'),
                    uncompressed_bytes INTEGER NOT NULL CHECK (uncompressed_bytes > 0),
                    compressed_bytes INTEGER NOT NULL CHECK (compressed_bytes > 0),
                    payload_sha256 TEXT NOT NULL,
                    payload_compressed BLOB NOT NULL
                ) STRICT;

                CREATE TABLE snapshot_copy_docs (
                    snapshot_id TEXT NOT NULL REFERENCES snapshots(snapshot_id) ON DELETE CASCADE,
                    rel_path TEXT NOT NULL,
                    uncompressed_bytes INTEGER NOT NULL CHECK (uncompressed_bytes >= 0),
                    compressed_bytes INTEGER NOT NULL CHECK (compressed_bytes > 0),
                    payload_sha256 TEXT NOT NULL,
                    payload_compressed BLOB NOT NULL,
                    PRIMARY KEY (snapshot_id, rel_path)
                ) STRICT;

                CREATE TABLE snapshot_transcript_docs (
                    snapshot_id TEXT NOT NULL REFERENCES snapshots(snapshot_id) ON DELETE CASCADE,
                    transcript_id TEXT NOT NULL,
                    uncompressed_bytes INTEGER NOT NULL CHECK (uncompressed_bytes > 0),
                    compressed_bytes INTEGER NOT NULL CHECK (compressed_bytes > 0),
                    payload_sha256 TEXT NOT NULL,
                    payload_compressed BLOB NOT NULL,
                    PRIMARY KEY (snapshot_id, transcript_id)
                ) STRICT;",
            )
            .map_err(|source| EngineError::SnapshotDb { source })?;

            let _ = tx
                .execute(
                    "INSERT INTO history_meta (key, value) VALUES (?1, ?2)",
                    params![
                        META_KEY_SCHEMA_VERSION,
                        SNAPSHOT_DB_SCHEMA_VERSION.to_string(),
                    ],
                )
                .map_err(|source| EngineError::SnapshotDb { source })?;
            let _ = tx
                .execute(
                    "INSERT INTO history_meta (key, value) VALUES (?1, ?2)",
                    params![META_KEY_LAST_SEQ, "0"],
                )
                .map_err(|source| EngineError::SnapshotDb { source })?;
        }
        (true, true) => {
            validate_schema_version(&tx)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS snapshot_copy_docs (
                    snapshot_id TEXT NOT NULL REFERENCES snapshots(snapshot_id) ON DELETE CASCADE,
                    rel_path TEXT NOT NULL,
                    uncompressed_bytes INTEGER NOT NULL CHECK (uncompressed_bytes >= 0),
                    compressed_bytes INTEGER NOT NULL CHECK (compressed_bytes > 0),
                    payload_sha256 TEXT NOT NULL,
                    payload_compressed BLOB NOT NULL,
                    PRIMARY KEY (snapshot_id, rel_path)
                ) STRICT;

                CREATE TABLE IF NOT EXISTS snapshot_transcript_docs (
                    snapshot_id TEXT NOT NULL REFERENCES snapshots(snapshot_id) ON DELETE CASCADE,
                    transcript_id TEXT NOT NULL,
                    uncompressed_bytes INTEGER NOT NULL CHECK (uncompressed_bytes > 0),
                    compressed_bytes INTEGER NOT NULL CHECK (compressed_bytes > 0),
                    payload_sha256 TEXT NOT NULL,
                    payload_compressed BLOB NOT NULL,
                    PRIMARY KEY (snapshot_id, transcript_id)
                ) STRICT;",
            )
            .map_err(|source| EngineError::SnapshotDb { source })?;
        }
        _ => {
            return Err(EngineError::CorruptSnapshot {
                reason: "incomplete snapshot schema in history.db",
            });
        }
    }

    tx.commit()
        .map_err(|source| EngineError::SnapshotDb { source })?;
    Ok(conn)
}

fn table_exists(conn: &Connection, table_name: &str) -> Result<bool, EngineError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table_name],
            |row| row.get(0),
        )
        .map_err(|source| EngineError::SnapshotDb { source })?;
    Ok(count == 1)
}

fn validate_existing_schema(conn: &Connection) -> Result<(), EngineError> {
    if !table_exists(conn, "history_meta")? || !table_exists(conn, "snapshots")? {
        return Err(EngineError::CorruptSnapshot {
            reason: "history.db is missing required snapshot tables",
        });
    }
    validate_schema_version(conn)
}

fn validate_schema_version(conn: &Connection) -> Result<(), EngineError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM history_meta WHERE key = ?1",
            [META_KEY_SCHEMA_VERSION],
            |row| row.get(0),
        )
        .optional()
        .map_err(|source| EngineError::SnapshotDb { source })?;

    let Some(version_str) = raw else {
        return Err(EngineError::CorruptSnapshot {
            reason: "history.db is missing schema_version metadata",
        });
    };
    let found: u32 = version_str
        .parse()
        .map_err(|_| EngineError::CorruptSnapshot {
            reason: "history.db schema_version metadata is not a valid integer",
        })?;
    if found != SNAPSHOT_DB_SCHEMA_VERSION {
        return Err(EngineError::UnsupportedSnapshotDbVersion {
            found,
            expected: SNAPSHOT_DB_SCHEMA_VERSION,
        });
    }
    Ok(())
}

fn read_last_seq(conn: &Connection) -> Result<i64, EngineError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM history_meta WHERE key = ?1",
            [META_KEY_LAST_SEQ],
            |row| row.get(0),
        )
        .optional()
        .map_err(|source| EngineError::SnapshotDb { source })?;
    match raw {
        Some(text) => {
            let parsed: i64 = text.parse().map_err(|_| EngineError::CorruptSnapshot {
                reason: "history.db last_snapshot_seq metadata is not a valid integer",
            })?;
            if parsed < 0 {
                return Err(EngineError::CorruptSnapshot {
                    reason: "history.db last_snapshot_seq cannot be negative",
                });
            }
            Ok(parsed)
        }
        None => Ok(0),
    }
}

fn enforce_retention_cap(conn: &Connection, max_snapshots: usize) -> Result<(), EngineError> {
    let max_i64 = i64::try_from(max_snapshots).unwrap_or(i64::MAX);
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM snapshots", [], |row| row.get(0))
        .map_err(|source| EngineError::SnapshotDb { source })?;
    if total <= max_i64 {
        return Ok(());
    }

    let overflow = total.saturating_sub(max_i64);
    let deleted_auto = conn
        .execute(
            "DELETE FROM snapshots WHERE seq IN (
                SELECT seq FROM snapshots WHERE kind = 'auto' ORDER BY seq ASC LIMIT ?1
            )",
            [overflow],
        )
        .map_err(|source| EngineError::SnapshotDb { source })?;

    let remaining_overflow = overflow.saturating_sub(i64::try_from(deleted_auto).unwrap_or(i64::MAX));
    if remaining_overflow > 0 {
        let _ = conn
            .execute(
                "DELETE FROM snapshots WHERE seq IN (
                    SELECT seq FROM snapshots ORDER BY seq ASC LIMIT ?1
                )",
                [remaining_overflow],
            )
            .map_err(|source| EngineError::SnapshotDb { source })?;
    }

    Ok(())
}

fn parse_metadata_row(row: &rusqlite::Row<'_>) -> Result<SnapshotMetadata, EngineError> {
    let snapshot_id: String = row
        .get(0)
        .map_err(|source| EngineError::SnapshotDb { source })?;
    let label: String = row
        .get(1)
        .map_err(|source| EngineError::SnapshotDb { source })?;
    let kind_raw: String = row
        .get(2)
        .map_err(|source| EngineError::SnapshotDb { source })?;
    let created_at: String = row
        .get(3)
        .map_err(|source| EngineError::SnapshotDb { source })?;
    let revision_i64: i64 = row
        .get(4)
        .map_err(|source| EngineError::SnapshotDb { source })?;
    let uncompressed_i64: i64 = row
        .get(5)
        .map_err(|source| EngineError::SnapshotDb { source })?;
    let compressed_i64: i64 = row
        .get(6)
        .map_err(|source| EngineError::SnapshotDb { source })?;
    let payload_sha256: String = row
        .get(7)
        .map_err(|source| EngineError::SnapshotDb { source })?;

    validate_identifier(&snapshot_id, "snapshot.snapshot_id")?;
    validate_snapshot_label(&label)?;
    let kind = SnapshotKind::parse(&kind_raw)?;
    validate_snapshot_timestamp(&created_at)?;

    let revision = u64::try_from(revision_i64).map_err(|_| EngineError::CorruptSnapshot {
        reason: "negative snapshot revision in history.db",
    })?;
    let uncompressed_bytes =
        u64::try_from(uncompressed_i64).map_err(|_| EngineError::CorruptSnapshot {
            reason: "negative uncompressed_bytes in history.db",
        })?;
    let compressed_bytes =
        u64::try_from(compressed_i64).map_err(|_| EngineError::CorruptSnapshot {
            reason: "negative compressed_bytes in history.db",
        })?;
    if uncompressed_bytes == 0 || compressed_bytes == 0 {
        return Err(EngineError::CorruptSnapshot {
            reason: "snapshot byte sizes in history.db must be greater than zero",
        });
    }
    if payload_sha256.len() != 64 || !payload_sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(EngineError::CorruptSnapshot {
            reason: "invalid payload_sha256 checksum in history.db",
        });
    }

    Ok(SnapshotMetadata {
        snapshot_id,
        label,
        kind,
        created_at,
        revision,
        uncompressed_bytes,
        compressed_bytes,
        payload_sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use zonda_doc::init_project_in_dir;

    #[test]
    fn retention_cap_evicts_oldest_auto_snapshots_first_and_never_reuses_ids() {
        let tmp = TempDir::new().expect("tempdir");
        let (canonical_dir, project) =
            init_project_in_dir(&tmp.path().join("cap"), "Cap Studio", "2026-12-15T10:00:00Z")
                .expect("init");
        let limits = ParseLimits::default();

        let empty_docs = BTreeMap::new();
        let empty_transcripts = BTreeMap::new();
        let s1 = SnapshotStore::create_snapshot(
            &canonical_dir,
            &project,
            &empty_docs,
            &empty_transcripts,
            0,
            "Auto 1",
            SnapshotKind::Auto,
            "2026-12-15T10:01:00Z",
            limits,
        )
        .expect("s1");
        let s2 = SnapshotStore::create_snapshot(
            &canonical_dir,
            &project,
            &empty_docs,
            &empty_transcripts,
            1,
            "Named 1",
            SnapshotKind::Named,
            "2026-12-15T10:02:00Z",
            limits,
        )
        .expect("s2");
        let s3 = SnapshotStore::create_snapshot(
            &canonical_dir,
            &project,
            &empty_docs,
            &empty_transcripts,
            2,
            "Auto 2",
            SnapshotKind::Auto,
            "2026-12-15T10:03:00Z",
            limits,
        )
        .expect("s3");
        let s4 = SnapshotStore::create_snapshot(
            &canonical_dir,
            &project,
            &empty_docs,
            &empty_transcripts,
            3,
            "Named 2",
            SnapshotKind::Named,
            "2026-12-15T10:04:00Z",
            limits,
        )
        .expect("s4");

        // Enforce a small cap of 3: should evict Auto 1 (s1), preserving both Named snapshots and Auto 2.
        {
            let conn = open_or_init(&canonical_dir).expect("open db");
            enforce_retention_cap(&conn, 3).expect("enforce cap 3");
        }
        let listed = SnapshotStore::list_snapshots(&canonical_dir).expect("list");
        let ids: Vec<&str> = listed.iter().map(|m| m.snapshot_id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                s4.snapshot_id.as_str(),
                s3.snapshot_id.as_str(),
                s2.snapshot_id.as_str(),
            ]
        );

        // Enforce cap of 1: evicts Auto 2 (s3) and oldest Named (s2), keeping only s4.
        {
            let conn = open_or_init(&canonical_dir).expect("open db");
            enforce_retention_cap(&conn, 1).expect("enforce cap 1");
        }
        let listed_one = SnapshotStore::list_snapshots(&canonical_dir).expect("list one");
        assert_eq!(listed_one.len(), 1);
        assert_eq!(listed_one[0].snapshot_id, s4.snapshot_id);

        // Next snapshot still advances strictly to snap-000005 (never reuses deleted IDs).
        let s5 = SnapshotStore::create_snapshot(
            &canonical_dir,
            &project,
            &empty_docs,
            &empty_transcripts,
            4,
            "After Eviction",
            SnapshotKind::Named,
            "2026-12-15T10:05:00Z",
            limits,
        )
        .expect("s5");
        assert_eq!(s5.snapshot_id, "snap-000005");
        assert_ne!(s5.snapshot_id, s1.snapshot_id);
    }
}

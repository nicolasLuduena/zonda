use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_time::Ticks;

use crate::bounds::{DEFAULT_MAX_JSON_DEPTH, ParseLimits, read_bounded_file, validate_json_depth};
use crate::document::{
    SmartMedia, validate_bcp47_language_tag, validate_identifier, validate_label,
};
use crate::error::DocError;
use crate::media::{
    ASSETS_DIR_NAME, resolve_project_asset_path, sha256_bytes, validate_asset_file_name,
};
use crate::paths::{validate_no_traversal, verify_existing_child_within_root};
use crate::project::write_atomic;

/// Project subdirectory under `assets/` holding persisted transcript JSON files (`assets/transcripts/`).
pub const TRANSCRIPTS_DIR_NAME: &str = "transcripts";

/// Current schema version for persisted transcript JSON documents.
pub const TRANSCRIPT_SCHEMA_VERSION: u32 = 1;

/// Maximum byte size accepted when reading or writing a persisted transcript JSON asset (4 MiB).
pub const MAX_TRANSCRIPT_BYTES: usize = 4 * 1024 * 1024;

/// Maximum number of timed words accepted inside a single [`TranscriptDocument`].
pub const MAX_TRANSCRIPT_WORDS: usize = 100_000;

/// Maximum UTF-8 byte length accepted for a single [`TranscriptWord::text`].
pub const MAX_TRANSCRIPT_WORD_BYTES: usize = 256;

/// Single word/token timing entry inside a [`TranscriptDocument`] expressed in exact `zonda-time` ticks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptWord {
    /// Deterministic 0-based sequential word index within the transcript.
    pub index: u32,
    /// UTF-8 word text (supports any script/diacritics such as `áéíóúñ¿¡`).
    pub text: String,
    /// Exact start timestamp in `zonda-time` ticks (`>= 0`, `start < end`).
    pub start: Ticks,
    /// Exact end timestamp in `zonda-time` ticks (`end > start`).
    pub end: Ticks,
    /// Optional recognition confidence in basis points (`0..=10_000`), avoiding floating-point drift.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_bps: Option<u16>,
}

impl TranscriptWord {
    pub fn validate(&self, expected_index: u32) -> Result<(), DocError> {
        let Self {
            index,
            text,
            start,
            end,
            confidence_bps,
        } = self;

        if *index != expected_index {
            return Err(DocError::InvalidField {
                field: "transcript.words.index",
                reason: "word indices must be dense and zero-based",
            });
        }
        validate_label(text, "transcript.words.text")?;
        if text.len() > MAX_TRANSCRIPT_WORD_BYTES {
            return Err(DocError::InvalidField {
                field: "transcript.words.text",
                reason: "word text exceeds maximum byte length",
            });
        }
        if *start < Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "transcript.words.start",
                reason: "word start tick cannot be negative",
            });
        }
        if *end <= *start {
            return Err(DocError::InvalidField {
                field: "transcript.words.end",
                reason: "word end tick must be strictly greater than start tick",
            });
        }
        let _ = end.checked_sub(*start)?;
        if let Some(conf) = confidence_bps
            && *conf > 10_000
        {
            return Err(DocError::InvalidField {
                field: "transcript.words.confidence_bps",
                reason: "confidence_bps must be within 0..=10000",
            });
        }
        Ok(())
    }
}

/// Canonical transcript JSON document persisted atomically under `<project>/assets/transcripts/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptDocument {
    pub schema_version: u32,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_media_id: Option<String>,
    /// Generic BCP-47/ISO language tag (for example `"en"`, `"es"`, `"es-419"`, `"fr-CA"`).
    pub language: String,
    /// Ordered, non-overlapping word timings in exact `zonda-time` ticks.
    pub words: Vec<TranscriptWord>,
}

impl TranscriptDocument {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            schema_version,
            id,
            source_media_id,
            language,
            words,
        } = self;

        if *schema_version != TRANSCRIPT_SCHEMA_VERSION {
            return Err(DocError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: TRANSCRIPT_SCHEMA_VERSION,
            });
        }
        validate_identifier(id, "transcript.id")?;
        if let Some(media_id) = source_media_id {
            validate_identifier(media_id, "transcript.source_media_id")?;
        }
        validate_bcp47_language_tag(language)?;
        if words.is_empty() {
            return Err(DocError::InvalidField {
                field: "transcript.words",
                reason: "transcript must contain at least one timed word",
            });
        }
        if words.len() > MAX_TRANSCRIPT_WORDS {
            return Err(DocError::InvalidField {
                field: "transcript.words",
                reason: "transcript exceeds maximum allowed word count",
            });
        }

        let mut prev_end: Option<Ticks> = None;
        for (idx, word) in words.iter().enumerate() {
            let expected_idx = u32::try_from(idx).map_err(|_| DocError::InvalidField {
                field: "transcript.words",
                reason: "transcript word index overflow",
            })?;
            word.validate(expected_idx)?;
            if let Some(prev) = prev_end
                && word.start < prev
            {
                return Err(DocError::InvalidField {
                    field: "transcript.words",
                    reason: "transcript words must be monotonic and non-overlapping",
                });
            }
            prev_end = Some(word.end);
        }

        Ok(())
    }

    /// Returns the total transcript duration (the `end` tick of the final word).
    pub fn duration(&self) -> Ticks {
        self.words.last().map_or(Ticks::ZERO, |word| word.end)
    }

    /// Serializes this [`TranscriptDocument`] deterministically with pretty-printing and a trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, DocError> {
        self.validate()?;
        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| DocError::MalformedJson { source })?;
        rendered.push('\n');
        Ok(rendered)
    }

    /// Parses and validates a [`TranscriptDocument`] from untrusted bytes with explicit pre-decode bounds.
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ParseLimits,
    ) -> Result<Self, DocError> {
        if bytes.len() > limits.max_bytes {
            return Err(DocError::FileTooLarge {
                actual: bytes.len() as u64,
                max: limits.max_bytes,
            });
        }
        validate_json_depth(bytes, limits.max_depth)?;
        let text = std::str::from_utf8(bytes).map_err(|source| DocError::InvalidUtf8 { source })?;
        let doc: Self =
            serde_json::from_str(text).map_err(|source| DocError::MalformedJson { source })?;
        doc.validate()?;
        Ok(doc)
    }
}

/// Reference record stored in `zonda.json` pointing to a persisted transcript JSON file under
/// `<project>/assets/transcripts/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptAsset {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_media_id: Option<String>,
    /// Generic BCP-47/ISO language tag (zero hardcoded language enum).
    pub language: String,
    /// Project-relative POSIX path strictly inside `assets/transcripts/` ending in `.json`.
    pub asset_path: String,
    /// Lowercase 64-character SHA-256 hex digest of the persisted transcript JSON bytes.
    pub sha256: String,
    pub size_bytes: u64,
    pub word_count: u32,
    pub duration: Ticks,
}

impl TranscriptAsset {
    pub fn validate_structure(&self) -> Result<(), DocError> {
        let Self {
            id,
            source_media_id,
            language,
            asset_path,
            sha256,
            size_bytes,
            word_count,
            duration,
        } = self;

        validate_identifier(id, "transcript.id")?;
        if let Some(media_id) = source_media_id {
            validate_identifier(media_id, "transcript.source_media_id")?;
        }
        validate_bcp47_language_tag(language)?;
        let _ = validate_relative_transcript_asset_path(asset_path)?;
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(DocError::InvalidField {
                field: "transcript.sha256",
                reason: "sha256 must be a 64-character lowercase hex digest",
            });
        }
        if *size_bytes == 0 || *size_bytes > MAX_TRANSCRIPT_BYTES as u64 {
            return Err(DocError::InvalidField {
                field: "transcript.size_bytes",
                reason: "transcript size_bytes must be within 1..=MAX_TRANSCRIPT_BYTES",
            });
        }
        if *word_count == 0 || (*word_count as usize) > MAX_TRANSCRIPT_WORDS {
            return Err(DocError::InvalidField {
                field: "transcript.word_count",
                reason: "transcript word_count must be within 1..=MAX_TRANSCRIPT_WORDS",
            });
        }
        if *duration <= Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "transcript.duration",
                reason: "transcript duration must be strictly positive",
            });
        }
        Ok(())
    }

    pub fn validate(&self, media: &BTreeMap<String, SmartMedia>) -> Result<(), DocError> {
        self.validate_structure()?;
        if let Some(media_id) = &self.source_media_id
            && !media.contains_key(media_id)
        {
            return Err(DocError::MissingReference {
                kind: "smart_media",
                id: media_id.clone(),
            });
        }
        Ok(())
    }
}

/// Validates a project-relative POSIX transcript asset path strictly inside `assets/transcripts/`
/// ending in `.json` (rejecting traversal, backslashes, NUL bytes, hidden dotfiles, or escapes).
pub fn validate_relative_transcript_asset_path(asset_rel_path: &str) -> Result<PathBuf, DocError> {
    if asset_rel_path.is_empty()
        || asset_rel_path.contains('\0')
        || asset_rel_path.contains('\\')
    {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(asset_rel_path),
        });
    }

    let path = Path::new(asset_rel_path);
    if path.is_absolute() {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    let mut segments: Vec<&str> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => {
                let seg_str = seg.to_str().ok_or_else(|| DocError::PathTraversal {
                    path: path.to_path_buf(),
                })?;
                if seg_str.trim().is_empty() {
                    return Err(DocError::PathTraversal {
                        path: path.to_path_buf(),
                    });
                }
                segments.push(seg_str);
            }
            Component::ParentDir
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(DocError::PathTraversal {
                    path: path.to_path_buf(),
                });
            }
        }
    }

    if segments.len() != 3
        || segments.first().copied() != Some(ASSETS_DIR_NAME)
        || segments.get(1).copied() != Some(TRANSCRIPTS_DIR_NAME)
    {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    let Some(file_name) = segments.get(2).copied() else {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    };
    let validated_name = validate_asset_file_name(file_name)?;
    if validated_name.starts_with('.') || !validated_name.to_ascii_lowercase().ends_with(".json") {
        return Err(DocError::InvalidField {
            field: "transcript.asset_path",
            reason: "transcript asset file name must end with .json and not be hidden",
        });
    }

    let mut normalized = PathBuf::new();
    normalized.push(ASSETS_DIR_NAME);
    normalized.push(TRANSCRIPTS_DIR_NAME);
    normalized.push(validated_name);
    Ok(normalized)
}

/// Atomically persists a validated [`TranscriptDocument`] under `<project>/assets/transcripts/`
/// with bounded JSON size and canonical symlink-escape guards, returning its [`TranscriptAsset`].
pub fn save_transcript_asset(
    project_dir: &Path,
    transcript: &TranscriptDocument,
    file_name: Option<&str>,
) -> Result<TranscriptAsset, DocError> {
    validate_no_traversal(project_dir)?;
    transcript.validate()?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }

    let raw_name = match file_name {
        Some(explicit) => {
            let valid = validate_asset_file_name(explicit)?;
            if valid.to_ascii_lowercase().ends_with(".json") {
                valid
            } else {
                format!("{valid}.json")
            }
        }
        None => format!("{}.json", validate_asset_file_name(&transcript.id)?),
    };
    let asset_rel_path = format!("{ASSETS_DIR_NAME}/{TRANSCRIPTS_DIR_NAME}/{raw_name}");
    let _ = validate_relative_transcript_asset_path(&asset_rel_path)?;

    let rendered = transcript.to_json_pretty()?;
    let bytes = rendered.as_bytes();
    if bytes.len() > MAX_TRANSCRIPT_BYTES {
        return Err(DocError::FileTooLarge {
            actual: bytes.len() as u64,
            max: MAX_TRANSCRIPT_BYTES,
        });
    }

    // Ensure `<project>/assets` exists and does not escape via symlink.
    let canonical_assets = match verify_existing_child_within_root(
        &canonical_project,
        ASSETS_DIR_NAME,
    )? {
        Some(existing) => {
            if !existing.is_dir() {
                return Err(DocError::NotADirectory { path: existing });
            }
            existing
        }
        None => {
            let assets_dir = canonical_project.join(ASSETS_DIR_NAME);
            fs::create_dir(&assets_dir).map_err(|source| DocError::Io {
                path: assets_dir.clone(),
                source,
            })?;
            fs::canonicalize(&assets_dir).map_err(|source| DocError::Io {
                path: assets_dir,
                source,
            })?
        }
    };

    // Ensure `<project>/assets/transcripts` exists and does not escape via symlink.
    let canonical_transcripts = match verify_existing_child_within_root(
        &canonical_assets,
        TRANSCRIPTS_DIR_NAME,
    )? {
        Some(existing) => {
            if !existing.is_dir() {
                return Err(DocError::NotADirectory { path: existing });
            }
            if !existing.starts_with(&canonical_assets) {
                return Err(DocError::PathTraversal { path: existing });
            }
            existing
        }
        None => {
            let transcripts_dir = canonical_assets.join(TRANSCRIPTS_DIR_NAME);
            fs::create_dir(&transcripts_dir).map_err(|source| DocError::Io {
                path: transcripts_dir.clone(),
                source,
            })?;
            fs::canonicalize(&transcripts_dir).map_err(|source| DocError::Io {
                path: transcripts_dir,
                source,
            })?
        }
    };

    // Guard against pre-existing symlink or directory at target filename.
    if let Some(existing_target) =
        verify_existing_child_within_root(&canonical_transcripts, &raw_name)?
        && !existing_target.is_file()
    {
        return Err(DocError::InvalidField {
            field: "transcript.asset_path",
            reason: "existing transcript target is not a regular file",
        });
    }

    let _ = write_atomic(&canonical_transcripts, &raw_name, bytes)?;

    let word_count = u32::try_from(transcript.words.len()).map_err(|_| DocError::InvalidField {
        field: "transcript.words",
        reason: "transcript word count overflow",
    })?;
    let asset = TranscriptAsset {
        id: transcript.id.clone(),
        source_media_id: transcript.source_media_id.clone(),
        language: transcript.language.clone(),
        asset_path: asset_rel_path,
        sha256: sha256_bytes(bytes),
        size_bytes: bytes.len() as u64,
        word_count,
        duration: transcript.duration(),
    };
    asset.validate_structure()?;
    Ok(asset)
}

/// Loads and validates a persisted [`TranscriptDocument`] from `<project>/assets/transcripts/`
/// using default transcript size and JSON nesting depth limits.
pub fn load_transcript_asset(
    project_dir: &Path,
    asset_rel_path: &str,
) -> Result<TranscriptDocument, DocError> {
    let limits = ParseLimits {
        max_bytes: MAX_TRANSCRIPT_BYTES,
        max_depth: DEFAULT_MAX_JSON_DEPTH,
    };
    load_transcript_asset_with_limits(project_dir, asset_rel_path, limits)
}

/// Loads and validates a persisted [`TranscriptDocument`] from `<project>/assets/transcripts/`
/// with explicit pre-decode [`ParseLimits`].
pub fn load_transcript_asset_with_limits(
    project_dir: &Path,
    asset_rel_path: &str,
    limits: ParseLimits,
) -> Result<TranscriptDocument, DocError> {
    let _ = validate_relative_transcript_asset_path(asset_rel_path)?;
    let resolved = resolve_project_asset_path(project_dir, asset_rel_path)?;
    if !resolved.is_file() {
        return Err(DocError::InvalidField {
            field: "transcript.asset_path",
            reason: "transcript asset path must be a regular file",
        });
    }
    let bytes = read_bounded_file(&resolved, limits)?;
    TranscriptDocument::from_json_bytes_with_limits(&bytes, limits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::init_project_in_dir;
    use tempfile::TempDir;

    fn sample_doc(id: &str, lang: &str) -> TranscriptDocument {
        TranscriptDocument {
            schema_version: TRANSCRIPT_SCHEMA_VERSION,
            id: id.to_string(),
            source_media_id: None,
            language: lang.to_string(),
            words: vec![
                TranscriptWord {
                    index: 0,
                    text: "¡Hola".to_string(),
                    start: Ticks::ZERO,
                    end: Ticks::from_millis(300).expect("300ms"),
                    confidence_bps: Some(9800),
                },
                TranscriptWord {
                    index: 1,
                    text: "niño!".to_string(),
                    start: Ticks::from_millis(300).expect("300ms"),
                    end: Ticks::from_millis(700).expect("700ms"),
                    confidence_bps: None,
                },
            ],
        }
    }

    #[test]
    fn saves_and_loads_transcript_atomically_under_assets_transcripts() {
        let tmp = TempDir::new().expect("tempdir");
        let (project_dir, _) =
            init_project_in_dir(&tmp.path().join("proj"), "TR", "2026-12-15T00:00:00Z")
                .expect("init project");
        let doc = sample_doc("tr-es-1", "es-419");
        let asset = save_transcript_asset(&project_dir, &doc, None).expect("save transcript");
        assert_eq!(asset.asset_path, "assets/transcripts/tr-es-1.json");
        assert_eq!(asset.word_count, 2);
        assert_eq!(asset.duration, Ticks::from_millis(700).expect("700ms"));

        let loaded = load_transcript_asset(&project_dir, &asset.asset_path).expect("load");
        assert_eq!(loaded, doc);
    }

    #[test]
    fn rejects_traversal_and_invalid_word_timings() {
        for bad in [
            "assets/foo.json",
            "assets/transcripts/../secret.json",
            "assets/transcripts/sub/a.json",
            "assets/transcripts/.hidden.json",
            "assets/transcripts/not_json.txt",
            "/etc/passwd",
        ] {
            assert!(
                validate_relative_transcript_asset_path(bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }

        let mut inverted = sample_doc("tr-inv", "en");
        inverted.words[0].start = Ticks::from_millis(400).expect("400ms");
        assert!(inverted.validate().is_err());

        let mut overlapping = sample_doc("tr-ov", "en");
        overlapping.words[1].start = Ticks::from_millis(200).expect("200ms");
        assert!(overlapping.validate().is_err());
    }
}

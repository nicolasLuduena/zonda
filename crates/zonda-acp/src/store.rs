use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zonda_proto::{TurnDiffSummary, TurnSnapshotLink};

use crate::attachment::ChatAttachmentRecord;
use crate::bounds::{
    ChatParseLimits, DEFAULT_MAX_THREAD_ID_BYTES, random_hex, read_bounded_file,
    validate_json_depth, validate_no_traversal, verify_existing_child_within_root, write_atomic,
};
use crate::error::AcpError;
use crate::profile::AgentProfileKind;
use crate::protocol::{StopReason, ToolCallStatus, TurnStatus};
use crate::session_config::FallbackPermissionPolicy;

/// Subdirectory name under `<project>/.zonda/` storing persisted ACP chat threads.
pub const CHATS_DIR_NAME: &str = "chats";

/// Internals directory name inside a Zonda Project root.
const INTERNALS_DIR_NAME: &str = ".zonda";

/// Schema version for persisted `.zonda/chats/<thread-id>.json` files.
pub const CHAT_SCHEMA_VERSION: u32 = 1;

const MAX_UNREADABLE_REASON_CHARS: usize = 300;

/// How many unreadable chats [`ChatStore::scan_threads`] describes. It only counts the others.
const MAX_UNREADABLE_CHATS: usize = 100;

/// Persisted record of a tool-call step within a [`ChatTurn`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallRecord {
    pub tool_call_id: String,
    pub title: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub status: ToolCallStatus,
    #[serde(default)]
    pub raw_input: Option<Value>,
    #[serde(default)]
    pub raw_output: Option<Value>,
    /// How many bytes of the turn's `assistant_text` came before this step was first reported.
    /// `None` in threads saved by v0.3.0 and earlier, which did not record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_offset: Option<u64>,
}

/// Persisted record of one prompt/response turn inside a [`ChatThread`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatTurn {
    pub turn_id: String,
    pub turn_index: u64,
    pub prompt: String,
    pub assistant_text: String,
    #[serde(default)]
    pub thought_text: Option<String>,
    #[serde(default)]
    pub steps: Vec<ToolCallRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ChatAttachmentRecord>,
    pub status: TurnStatus,
    #[serde(default)]
    pub stop_reason: Option<StopReason>,
    #[serde(default)]
    pub error: Option<String>,
    pub started_at: String,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_link: Option<TurnSnapshotLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_summary: Option<TurnDiffSummary>,
}

/// Persisted per-thread composer preferences for model, effort, mode, and fallback permissions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatThreadPreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    #[serde(default)]
    pub fallback_permission_policy: FallbackPermissionPolicy,
}

impl ChatThreadPreferences {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Persisted project-scoped ACP chat thread stored at `<project>/.zonda/chats/<id>.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatThread {
    pub schema_version: u32,
    pub id: String,
    pub project_dir: String,
    pub profile: AgentProfileKind,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "ChatThreadPreferences::is_default")]
    pub preferences: ChatThreadPreferences,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub turns: Vec<ChatTurn>,
}

impl ChatThread {
    /// Creates a new validated empty [`ChatThread`].
    pub fn new(
        id: String,
        project_dir: String,
        profile: AgentProfileKind,
        title: Option<String>,
        now_rfc3339: String,
    ) -> Result<Self, AcpError> {
        validate_thread_id(&id)?;
        Ok(Self {
            schema_version: CHAT_SCHEMA_VERSION,
            id,
            project_dir,
            profile,
            title,
            preferences: ChatThreadPreferences::default(),
            created_at: now_rfc3339.clone(),
            updated_at: now_rfc3339,
            turns: Vec::new(),
        })
    }

    pub fn summary(&self) -> ChatThreadSummary {
        ChatThreadSummary {
            id: self.id.clone(),
            profile: self.profile,
            title: self.title.clone(),
            turn_count: self.turns.len(),
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
        }
    }
}

/// Lightweight summary returned when listing persisted threads under `.zonda/chats/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatThreadSummary {
    pub id: String,
    pub profile: AgentProfileKind,
    #[serde(default)]
    pub title: Option<String>,
    pub turn_count: usize,
    pub created_at: String,
    pub updated_at: String,
}

/// A chat file under `.zonda/chats/` that exists but could not be read as a [`ChatThread`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnreadableChat {
    /// The file's name without `.json`.
    pub id: String,
    pub reason: String,
}

/// Everything [`ChatStore::scan_threads`] found under `.zonda/chats/`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatThreadScan {
    pub threads: Vec<ChatThreadSummary>,
    pub unreadable: Vec<UnreadableChat>,
    /// How many unreadable chats there are besides those in `unreadable`.
    pub more_unreadable: usize,
}

/// Validates a chat thread identifier so it can never contain path separators, relative segments,
/// leading dots/dashes, NUL bytes, or unsafe characters.
pub fn validate_thread_id(thread_id: &str) -> Result<&str, AcpError> {
    if thread_id.is_empty() {
        return Err(AcpError::InvalidThreadId {
            thread_id: thread_id.to_string(),
            reason: "thread ID cannot be empty",
        });
    }
    if thread_id.len() > DEFAULT_MAX_THREAD_ID_BYTES {
        return Err(AcpError::InvalidThreadId {
            thread_id: thread_id.to_string(),
            reason: "thread ID exceeds maximum allowed length (64 bytes)",
        });
    }
    if thread_id.contains('\0') {
        return Err(AcpError::InvalidThreadId {
            thread_id: thread_id.to_string(),
            reason: "thread ID cannot contain NUL bytes",
        });
    }
    if thread_id.contains('/') || thread_id.contains('\\') || thread_id.contains("..") {
        return Err(AcpError::InvalidThreadId {
            thread_id: thread_id.to_string(),
            reason: "thread ID cannot contain path separators or traversal segments",
        });
    }

    let mut chars = thread_id.chars();
    let Some(first) = chars.next() else {
        return Err(AcpError::InvalidThreadId {
            thread_id: thread_id.to_string(),
            reason: "thread ID cannot be empty",
        });
    };
    if !first.is_ascii_alphanumeric() {
        return Err(AcpError::InvalidThreadId {
            thread_id: thread_id.to_string(),
            reason: "thread ID must start with an ASCII letter or digit",
        });
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        return Err(AcpError::InvalidThreadId {
            thread_id: thread_id.to_string(),
            reason: "thread ID may contain only ASCII letters, digits, '-' and '_'",
        });
    }

    Ok(thread_id)
}

/// Generates a random, path-safe thread identifier (`chat-<16 hex chars>`).
pub fn generate_thread_id() -> Result<String, AcpError> {
    let hex = random_hex(8)?;
    Ok(format!("chat-{hex}"))
}

/// Canonical, traversal-hardened, bounded JSON store for `<project>/.zonda/chats/`.
#[derive(Debug, Clone)]
pub struct ChatStore {
    canonical_project_dir: PathBuf,
    limits: ChatParseLimits,
}

impl ChatStore {
    /// Opens a [`ChatStore`] for `project_dir` using default resource limits.
    pub fn new(project_dir: &Path) -> Result<Self, AcpError> {
        Self::with_limits(project_dir, ChatParseLimits::default())
    }

    /// Opens a [`ChatStore`] for `project_dir` with explicit pre-decode resource limits.
    pub fn with_limits(project_dir: &Path, limits: ChatParseLimits) -> Result<Self, AcpError> {
        validate_no_traversal(project_dir)?;
        let canonical = fs::canonicalize(project_dir).map_err(|source| AcpError::Io {
            path: project_dir.to_path_buf(),
            source,
        })?;
        if !canonical.is_dir() {
            return Err(AcpError::NotADirectory { path: canonical });
        }
        Ok(Self {
            canonical_project_dir: canonical,
            limits,
        })
    }

    /// Returns `<canonical_project_dir>/.zonda/chats`.
    pub fn chats_dir(&self) -> PathBuf {
        self.canonical_project_dir
            .join(INTERNALS_DIR_NAME)
            .join(CHATS_DIR_NAME)
    }

    /// Validates `thread_id` and returns its canonical target file path under `.zonda/chats/`,
    /// verifying that neither `.zonda`, `.zonda/chats`, nor the thread file escapes the project root
    /// via symlinks.
    pub fn thread_path(&self, thread_id: &str) -> Result<PathBuf, AcpError> {
        validate_thread_id(thread_id)?;
        let file_name = format!("{thread_id}.json");

        if let Some(internals) =
            verify_existing_child_within_root(&self.canonical_project_dir, INTERNALS_DIR_NAME)?
        {
            if !internals.is_dir() {
                return Err(AcpError::NotADirectory { path: internals });
            }
            if let Some(chats_dir) =
                verify_existing_child_within_root(&internals, CHATS_DIR_NAME)?
            {
                if !chats_dir.is_dir() {
                    return Err(AcpError::NotADirectory { path: chats_dir });
                }
                if let Some(existing_file) =
                    verify_existing_child_within_root(&chats_dir, &file_name)?
                {
                    if !existing_file.is_file() {
                        return Err(AcpError::NotAFile {
                            path: existing_file,
                        });
                    }
                    return Ok(existing_file);
                }
                return Ok(chats_dir.join(file_name));
            }
        }

        Ok(self.chats_dir().join(file_name))
    }

    /// Atomically persists `thread` to `<project>/.zonda/chats/<thread.id>.json`, validating the
    /// thread ID, schema version, turn count, byte limit, and canonical symlink boundaries.
    pub fn save_thread(&self, thread: &ChatThread) -> Result<PathBuf, AcpError> {
        validate_thread_id(&thread.id)?;
        if thread.schema_version != CHAT_SCHEMA_VERSION {
            return Err(AcpError::UnsupportedSchemaVersion {
                found: thread.schema_version,
                expected: CHAT_SCHEMA_VERSION,
            });
        }
        if thread.turns.len() > self.limits.max_turns {
            return Err(AcpError::TooManyTurns {
                actual: thread.turns.len(),
                max: self.limits.max_turns,
            });
        }
        validate_thread_snapshot_links(thread)?;

        let chats_dir = self.ensure_chats_dir_canonical()?;
        let file_name = format!("{}.json", thread.id);

        if let Some(existing) = verify_existing_child_within_root(&chats_dir, &file_name)?
            && !existing.is_file()
        {
            return Err(AcpError::NotAFile { path: existing });
        }

        let mut json = serde_json::to_string_pretty(thread)
            .map_err(|source| AcpError::MalformedJson { source })?;
        json.push('\n');
        let bytes = json.as_bytes();
        if bytes.len() > self.limits.max_bytes {
            return Err(AcpError::FileTooLarge {
                actual: bytes.len() as u64,
                max: self.limits.max_bytes,
            });
        }

        let target = chats_dir.join(file_name);
        write_atomic(&target, bytes)?;
        Ok(target)
    }

    /// Loads and validates `<project>/.zonda/chats/<thread_id>.json` with pre-decode byte-size,
    /// nesting-depth, and canonical symlink checks.
    pub fn load_thread(&self, thread_id: &str) -> Result<ChatThread, AcpError> {
        validate_thread_id(thread_id)?;
        let path = self.thread_path(thread_id)?;
        match fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(AcpError::ThreadNotFound {
                    thread_id: thread_id.to_string(),
                });
            }
            Err(source) => return Err(AcpError::Io { path, source }),
        }

        let bytes = read_bounded_file(&path, self.limits.max_bytes)?;
        validate_json_depth(&bytes, self.limits.max_depth)?;
        let text =
            std::str::from_utf8(&bytes).map_err(|source| AcpError::InvalidUtf8 { source })?;
        let thread: ChatThread =
            serde_json::from_str(text).map_err(|source| AcpError::MalformedJson { source })?;

        if thread.schema_version != CHAT_SCHEMA_VERSION {
            return Err(AcpError::UnsupportedSchemaVersion {
                found: thread.schema_version,
                expected: CHAT_SCHEMA_VERSION,
            });
        }
        if thread.id != thread_id {
            return Err(AcpError::ThreadIdMismatch {
                expected: thread_id.to_string(),
                found: thread.id,
            });
        }
        if thread.turns.len() > self.limits.max_turns {
            return Err(AcpError::TooManyTurns {
                actual: thread.turns.len(),
                max: self.limits.max_turns,
            });
        }
        validate_thread_snapshot_links(&thread)?;

        Ok(thread)
    }

    /// Lists the persisted chat threads under `.zonda/chats/` that can be read, sorted
    /// deterministically by `updated_at` descending then `id` ascending.
    pub fn list_threads(&self) -> Result<Vec<ChatThreadSummary>, AcpError> {
        Ok(self.scan_threads()?.threads)
    }

    /// Like [`Self::list_threads`], also naming the chat files that could not be read. One bad
    /// file never hides the other chats, and is left on disk as it is.
    pub fn scan_threads(&self) -> Result<ChatThreadScan, AcpError> {
        let Some(internals) =
            verify_existing_child_within_root(&self.canonical_project_dir, INTERNALS_DIR_NAME)?
        else {
            return Ok(ChatThreadScan::default());
        };
        if !internals.is_dir() {
            return Err(AcpError::NotADirectory { path: internals });
        }
        let Some(chats_dir) = verify_existing_child_within_root(&internals, CHATS_DIR_NAME)? else {
            return Ok(ChatThreadScan::default());
        };
        if !chats_dir.is_dir() {
            return Err(AcpError::NotADirectory { path: chats_dir });
        }

        let mut scan = ChatThreadScan::default();
        let entries = fs::read_dir(&chats_dir).map_err(|source| AcpError::Io {
            path: chats_dir.clone(),
            source,
        })?;
        for entry in entries {
            let entry = entry.map_err(|source| AcpError::Io {
                path: chats_dir.clone(),
                source,
            })?;
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            // Skip sibling atomic-write temp files (leading '.') and non-JSON entries.
            if name_str.starts_with('.') {
                continue;
            }
            let Some(stem) = name_str.strip_suffix(".json") else {
                continue;
            };
            if validate_thread_id(stem).is_err() {
                continue;
            }
            match self.load_thread(stem) {
                Ok(thread) => scan.threads.push(thread.summary()),
                // Deleted since the folder was read.
                Err(AcpError::ThreadNotFound { .. }) => {}
                // The error can quote the file, so it can be as long as that.
                Err(err) => scan.unreadable.push(UnreadableChat {
                    id: stem.to_string(),
                    reason: err.to_string().chars().take(MAX_UNREADABLE_REASON_CHARS).collect(),
                }),
            }
        }

        scan.threads.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        scan.unreadable.sort_by(|a, b| a.id.cmp(&b.id));
        scan.more_unreadable = scan.unreadable.len().saturating_sub(MAX_UNREADABLE_CHATS);
        scan.unreadable.truncate(MAX_UNREADABLE_CHATS);
        Ok(scan)
    }

    /// Deletes a persisted chat thread file inside `.zonda/chats/`. Returns `Ok(true)` if removed,
    /// `Ok(false)` if not found.
    pub fn delete_thread(&self, thread_id: &str) -> Result<bool, AcpError> {
        validate_thread_id(thread_id)?;
        let path = self.thread_path(thread_id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
            Err(source) => Err(AcpError::Io { path, source }),
        }
    }

    fn ensure_chats_dir_canonical(&self) -> Result<PathBuf, AcpError> {
        let internals = match verify_existing_child_within_root(
            &self.canonical_project_dir,
            INTERNALS_DIR_NAME,
        )? {
            Some(dir) => {
                if !dir.is_dir() {
                    return Err(AcpError::NotADirectory { path: dir });
                }
                dir
            }
            None => {
                let target = self.canonical_project_dir.join(INTERNALS_DIR_NAME);
                fs::create_dir(&target).map_err(|source| AcpError::Io {
                    path: target.clone(),
                    source,
                })?;
                verify_existing_child_within_root(&self.canonical_project_dir, INTERNALS_DIR_NAME)?
                    .ok_or(AcpError::PathTraversal { path: target })?
            }
        };

        let chats = match verify_existing_child_within_root(&internals, CHATS_DIR_NAME)? {
            Some(dir) => {
                if !dir.is_dir() {
                    return Err(AcpError::NotADirectory { path: dir });
                }
                dir
            }
            None => {
                let target = internals.join(CHATS_DIR_NAME);
                fs::create_dir(&target).map_err(|source| AcpError::Io {
                    path: target.clone(),
                    source,
                })?;
                verify_existing_child_within_root(&internals, CHATS_DIR_NAME)?
                    .ok_or(AcpError::PathTraversal { path: target })?
            }
        };

        Ok(chats)
    }
}

fn validate_thread_snapshot_links(thread: &ChatThread) -> Result<(), AcpError> {
    for turn in &thread.turns {
        if let Some(link) = turn.snapshot_link.as_ref()
            && let Err(err) = link.validate()
        {
            return Err(AcpError::HostRejected {
                reason: format!("invalid snapshot_link on chat turn `{}`: {err}", turn.turn_id),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_id_validator_and_generator_agree() {
        let generated = generate_thread_id().expect("generate thread id");
        assert!(generated.starts_with("chat-"));
        assert!(validate_thread_id(&generated).is_ok());

        assert!(validate_thread_id("abc_123-XYZ").is_ok());
        assert!(validate_thread_id("../evil").is_err());
        assert!(validate_thread_id(".hidden").is_err());
        assert!(validate_thread_id("-bad").is_err());
    }

    #[test]
    fn chat_store_rejects_invalid_snapshot_link_on_save_and_load() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let store = ChatStore::new(tmp.path()).expect("store");
        let mut thread = ChatThread::new(
            "thread-link-check".to_string(),
            tmp.path().to_string_lossy().into_owned(),
            AgentProfileKind::Mock,
            Some("Link Check".to_string()),
            "2026-12-20T00:00:00Z".to_string(),
        )
        .expect("new thread");
        thread.turns.push(ChatTurn {
            turn_id: "turn-1".to_string(),
            turn_index: 1,
            prompt: "edit".to_string(),
            attachments: Vec::new(),
            status: TurnStatus::Completed,
            stop_reason: Some(StopReason::EndTurn),
            assistant_text: "done".to_string(),
            thought_text: None,
            steps: Vec::new(),
            error: None,
            snapshot_link: Some(TurnSnapshotLink {
                pre_snapshot_id: "../escape".to_string(),
                post_snapshot_id: "snap-000002".to_string(),
                pre_revision: 1,
                post_revision: 2,
            }),
            diff_summary: None,
            started_at: "2026-12-20T00:00:00Z".to_string(),
            completed_at: Some("2026-12-20T00:00:01Z".to_string()),
        });

        assert!(
            store.save_thread(&thread).is_err(),
            "save_thread must reject traversal snapshot_link"
        );

        // Save a valid thread, then tamper with the on-disk JSON to inject invalid snapshot links.
        thread.turns[0].snapshot_link = Some(TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        });
        let path = store.save_thread(&thread).expect("save valid thread");
        assert!(store.load_thread("thread-link-check").is_ok());

        for bad_link in [
            TurnSnapshotLink {
                pre_snapshot_id: "../escape".to_string(),
                post_snapshot_id: "snap-000002".to_string(),
                pre_revision: 1,
                post_revision: 2,
            },
            TurnSnapshotLink {
                pre_snapshot_id: "snap-000002".to_string(),
                post_snapshot_id: "snap-000001".to_string(),
                pre_revision: 5,
                post_revision: 3,
            },
        ] {
            let mut tampered = thread.clone();
            tampered.turns[0].snapshot_link = Some(bad_link);
            let raw = serde_json::to_string_pretty(&tampered).expect("serialize tampered");
            fs::write(&path, raw).expect("write tampered json");
            assert!(
                store.load_thread("thread-link-check").is_err(),
                "load_thread must reject tampered snapshot_link"
            );
        }
    }
}

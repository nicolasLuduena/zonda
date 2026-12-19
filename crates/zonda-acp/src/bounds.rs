use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

use zonda_proto::{DEFAULT_MAX_PROTO_JSON_BYTES, DEFAULT_MAX_PROTO_JSON_DEPTH};

use crate::error::AcpError;

/// Default maximum byte size allowed for a single ACP stdio JSON-RPC message (1 MiB).
pub const DEFAULT_MAX_ACP_MESSAGE_BYTES: usize = DEFAULT_MAX_PROTO_JSON_BYTES;

/// Default maximum byte size allowed for an outbound ACP `session/prompt` request (16 MiB).
pub const DEFAULT_MAX_OUTBOUND_PROMPT_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of non-text attachment blocks accepted in one outbound prompt.
pub const MAX_ATTACHMENTS_PER_PROMPT: usize = 12;

/// Maximum inline byte size for an image attachment embedded as base64 (4 MiB).
pub const MAX_IMAGE_ATTACHMENT_BYTES: usize = 4 * 1024 * 1024;

/// Maximum inline byte size for an audio attachment embedded as base64 (4 MiB).
pub const MAX_AUDIO_ATTACHMENT_BYTES: usize = 4 * 1024 * 1024;

/// Maximum inline byte size for a text/resource attachment (128 KiB).
pub const MAX_TEXT_ATTACHMENT_BYTES: usize = 128 * 1024;

/// Maximum number of session config options retained from an agent response.
pub const MAX_CONFIG_OPTIONS: usize = 32;

/// Maximum number of choices retained per session config option.
pub const MAX_CONFIG_CHOICES: usize = 128;

/// Maximum byte length of a session config option ID or choice value.
pub const MAX_CONFIG_ID_BYTES: usize = 128;

/// Maximum byte length of a session config option/choice label or group name.
pub const MAX_CONFIG_LABEL_BYTES: usize = 160;

/// Maximum byte length of a session config option/choice description.
pub const MAX_CONFIG_DESC_BYTES: usize = 320;

/// Default maximum JSON container (`{` / `[`) nesting depth allowed for ACP messages.
pub const DEFAULT_MAX_ACP_JSON_DEPTH: usize = DEFAULT_MAX_PROTO_JSON_DEPTH;

/// Default maximum byte size allowed when loading a persisted `.zonda/chats/<id>.json` file (4 MiB).
pub const DEFAULT_MAX_CHAT_FILE_BYTES: usize = 4 * 1024 * 1024;

/// Default maximum JSON container nesting depth allowed when loading a persisted chat thread.
pub const DEFAULT_MAX_CHAT_JSON_DEPTH: usize = DEFAULT_MAX_PROTO_JSON_DEPTH;

/// Maximum byte length allowed for a validated chat thread identifier.
pub const DEFAULT_MAX_THREAD_ID_BYTES: usize = 64;

/// Maximum number of turns allowed inside a single persisted chat thread.
pub const DEFAULT_MAX_TURNS_PER_THREAD: usize = 1024;

/// Default graceful teardown wait window (milliseconds) before terminating a child ACP process.
pub const DEFAULT_SHUTDOWN_GRACE_MS: u64 = 2_000;

/// Resource limits enforced on ACP stdio transport messages and child shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpLimits {
    pub max_message_bytes: usize,
    pub max_outbound_prompt_bytes: usize,
    pub max_json_depth: usize,
    pub shutdown_grace_ms: u64,
}

impl Default for AcpLimits {
    fn default() -> Self {
        Self {
            max_message_bytes: DEFAULT_MAX_ACP_MESSAGE_BYTES,
            max_outbound_prompt_bytes: DEFAULT_MAX_OUTBOUND_PROMPT_BYTES,
            max_json_depth: DEFAULT_MAX_ACP_JSON_DEPTH,
            shutdown_grace_ms: DEFAULT_SHUTDOWN_GRACE_MS,
        }
    }
}

/// Pre-decode resource limits enforced when reading persisted `.zonda/chats/<id>.json` files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatParseLimits {
    pub max_bytes: usize,
    pub max_depth: usize,
    pub max_turns: usize,
}

impl Default for ChatParseLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_CHAT_FILE_BYTES,
            max_depth: DEFAULT_MAX_CHAT_JSON_DEPTH,
            max_turns: DEFAULT_MAX_TURNS_PER_THREAD,
        }
    }
}

/// Validates JSON container (`{` / `[`) nesting depth in a single non-recursive linear pass
/// before deserializing with `serde_json`, ignoring braces inside string literals.
pub fn validate_json_depth(bytes: &[u8], max_depth: usize) -> Result<(), AcpError> {
    let mut in_string = false;
    let mut escaped = false;
    let mut depth: usize = 0;

    for &byte in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }

        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth = depth.saturating_add(1);
                if depth > max_depth {
                    return Err(AcpError::NestingTooDeep { max_depth });
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }

    Ok(())
}

/// Rejects empty paths, NUL bytes, and any `..` parent-directory traversal component.
pub fn validate_no_traversal(path: &Path) -> Result<(), AcpError> {
    if path.as_os_str().is_empty() {
        return Err(AcpError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(AcpError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    for component in path.components() {
        match component {
            Component::ParentDir => {
                return Err(AcpError::PathTraversal {
                    path: path.to_path_buf(),
                });
            }
            Component::Normal(_)
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => {}
        }
    }

    Ok(())
}

/// Verifies that an existing child entry inside `root_canonical` does not escape `root_canonical`
/// via symlinks. Returns `Ok(None)` when the child does not yet exist.
pub fn verify_existing_child_within_root(
    root_canonical: &Path,
    child_name: &str,
) -> Result<Option<PathBuf>, AcpError> {
    let candidate = root_canonical.join(child_name);
    match fs::symlink_metadata(&candidate) {
        Ok(_) => {
            let canonical = fs::canonicalize(&candidate).map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    AcpError::PathTraversal {
                        path: candidate.clone(),
                    }
                } else {
                    AcpError::Io {
                        path: candidate.clone(),
                        source: err,
                    }
                }
            })?;
            if !canonical.starts_with(root_canonical) {
                return Err(AcpError::PathTraversal { path: candidate });
            }
            Ok(Some(canonical))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(source) => Err(AcpError::Io {
            path: candidate,
            source,
        }),
    }
}

/// Reads a file from disk while enforcing `max_bytes` prior to full allocation.
pub fn read_bounded_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, AcpError> {
    let file = File::open(path).map_err(|source| AcpError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let metadata = file.metadata().map_err(|source| AcpError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !metadata.is_file() {
        return Err(AcpError::NotAFile {
            path: path.to_path_buf(),
        });
    }

    let max_u64 = max_bytes as u64;
    if metadata.len() > max_u64 {
        return Err(AcpError::FileTooLarge {
            actual: metadata.len(),
            max: max_bytes,
        });
    }

    let initial_cap = usize::try_from(metadata.len())
        .unwrap_or(max_bytes)
        .min(max_bytes);
    let mut buf = Vec::with_capacity(initial_cap);
    let read_cap = max_u64.saturating_add(1);
    file.take(read_cap)
        .read_to_end(&mut buf)
        .map_err(|source| AcpError::Io {
            path: path.to_path_buf(),
            source,
        })?;

    if buf.len() > max_bytes {
        return Err(AcpError::FileTooLarge {
            actual: buf.len() as u64,
            max: max_bytes,
        });
    }

    Ok(buf)
}

/// Generates a cryptographically random lowercase hexadecimal string of `num_bytes * 2` characters.
pub fn random_hex(num_bytes: usize) -> Result<String, AcpError> {
    let mut raw = vec![0u8; num_bytes];
    getrandom::fill(&mut raw).map_err(|err| AcpError::RandomFailure {
        reason: err.to_string(),
    })?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(num_bytes.saturating_mul(2));
    for byte in raw {
        let hi = usize::from(byte >> 4);
        let lo = usize::from(byte & 0x0f);
        if let (Some(&c1), Some(&c2)) = (HEX.get(hi), HEX.get(lo)) {
            out.push(char::from(c1));
            out.push(char::from(c2));
        }
    }
    Ok(out)
}

/// Atomically writes `bytes` to `target` via a sibling temporary file + `sync_all` + rename.
pub fn write_atomic(target: &Path, bytes: &[u8]) -> Result<(), AcpError> {
    let parent = target.parent().ok_or_else(|| AcpError::Io {
        path: target.to_path_buf(),
        source: std::io::Error::new(ErrorKind::InvalidInput, "target path has no parent directory"),
    })?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("chat");
    let suffix = random_hex(8)?;
    let tmp_path = parent.join(format!(".{file_name}.{suffix}.tmp"));

    let write_res = (|| -> Result<(), std::io::Error> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(AcpError::Io {
            path: tmp_path,
            source,
        });
    }

    if let Err(source) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AcpError::Io {
            path: target.to_path_buf(),
            source,
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_depth_respects_strings_and_escapes() {
        let ok = br#"{"a":"{{{[[[","b":{"c":"\\"}}"#;
        assert!(validate_json_depth(ok, 2).is_ok());
        assert!(matches!(
            validate_json_depth(ok, 1),
            Err(AcpError::NestingTooDeep { max_depth: 1 })
        ));
    }

    #[test]
    fn traversal_check_rejects_parent_dir_and_empty() {
        assert!(validate_no_traversal(Path::new("/tmp/safe")).is_ok());
        assert!(matches!(
            validate_no_traversal(Path::new("")),
            Err(AcpError::PathTraversal { .. })
        ));
        assert!(matches!(
            validate_no_traversal(Path::new("/tmp/a/../b")),
            Err(AcpError::PathTraversal { .. })
        ));
    }
}

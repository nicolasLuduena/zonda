use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use zonda_doc::{
    DocError, INTERNALS_DIR_NAME, validate_no_traversal, verify_existing_child_within_root,
};
use zonda_plugin::MediaToolManifest;

use crate::error::DaemonError;

const CACHE_DIR_NAME: &str = "cache";
const AUDIO_CACHE_DIR_NAME: &str = "audio";
const MAX_STDERR_CAPTURE_BYTES: usize = 16 * 1024;
const STDOUT_READ_CHUNK_BYTES: usize = 8 * 1024;
const MAX_STEM_CHARS: usize = 80;

static CACHE_WAV_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII cleanup guard for a temporary extracted WAV file under `<project>/.zonda/cache/audio/`.
pub(crate) struct TempWavGuard {
    path: PathBuf,
}

impl TempWavGuard {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWavGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Allocates a validated, symlink-checked temporary WAV destination under
/// `<project>/.zonda/cache/audio/` without mutating source media.
///
/// Preserves literal non-separator filename characters (such as spaces or shell metacharacters)
/// in a bounded stem so direct OS argv execution never depends on shell escaping while rejecting
/// path separators, `..`, and NUL bytes.
pub(crate) fn allocate_temp_audio_wav_path(
    canonical_project_dir: &Path,
    source_path: &Path,
) -> Result<TempWavGuard, DaemonError> {
    let internals = ensure_checked_subdir(canonical_project_dir, INTERNALS_DIR_NAME)?;
    let cache_dir = ensure_checked_subdir(&internals, CACHE_DIR_NAME)?;
    let audio_dir = ensure_checked_subdir(&cache_dir, AUDIO_CACHE_DIR_NAME)?;

    let raw_stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("audio");
    let safe_stem = sanitize_single_segment_stem(raw_stem);

    let pid = std::process::id();
    let seq = CACHE_WAV_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut rand_bytes = [0u8; 4];
    let _ = getrandom::fill(&mut rand_bytes);
    let suffix = u32::from_le_bytes(rand_bytes);

    let file_name = format!("extract-{pid}-{seq}-{suffix:08x}-{safe_stem}.wav");
    let full_path = audio_dir.join(&file_name);
    validate_no_traversal(&full_path)?;

    Ok(TempWavGuard { path: full_path })
}

fn ensure_checked_subdir(canonical_parent: &Path, child_name: &str) -> Result<PathBuf, DaemonError> {
    match verify_existing_child_within_root(canonical_parent, child_name)? {
        Some(existing) => {
            if !existing.is_dir() {
                return Err(DaemonError::Doc(DocError::NotADirectory { path: existing }));
            }
            if !existing.starts_with(canonical_parent) {
                return Err(DaemonError::Doc(DocError::PathTraversal { path: existing }));
            }
            Ok(existing)
        }
        None => {
            let dir = canonical_parent.join(child_name);
            fs::create_dir(&dir).map_err(|source| DaemonError::Io {
                path: dir.clone(),
                source,
            })?;
            let canonical = fs::canonicalize(&dir).map_err(|source| DaemonError::Io {
                path: dir,
                source,
            })?;
            if !canonical.starts_with(canonical_parent) {
                return Err(DaemonError::Doc(DocError::PathTraversal { path: canonical }));
            }
            Ok(canonical)
        }
    }
}

fn sanitize_single_segment_stem(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if out.chars().count() >= MAX_STEM_CHARS {
            break;
        }
        if ch == '/' || ch == '\\' || ch == '\0' || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let replaced = out.replace("..", "__");
    if replaced.trim().is_empty() || replaced == "." {
        "audio".to_string()
    } else {
        replaced
    }
}

/// Executes an external-process Media Tool directly via OS argv (`Command::new(bin).args(...)`,
/// NEVER via a shell) enforcing bounded execution timeout and bounded stdout byte limits (ADR-0003).
pub async fn run_media_tool_subprocess(
    tool: &MediaToolManifest,
    audio_wav_path: &Path,
    language: &str,
    model_path: Option<&Path>,
) -> Result<Vec<u8>, DaemonError> {
    let argv = tool.render_argv(audio_wav_path, language, model_path)?;
    let tool_id = tool.id.clone();
    let timeout_ms = tool.timeout_ms;
    let max_output_bytes = tool.max_output_bytes;

    let mut child = Command::new(&tool.binary)
        .args(&argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|source| DaemonError::Io {
            path: PathBuf::from(&tool.binary),
            source,
        })?;

    let mut stdout_pipe = child.stdout.take().ok_or_else(|| DaemonError::Transport {
        reason: format!("media tool `{tool_id}` stdout pipe unavailable"),
    })?;
    let mut stderr_pipe = child.stderr.take().ok_or_else(|| DaemonError::Transport {
        reason: format!("media tool `{tool_id}` stderr pipe unavailable"),
    })?;

    let stderr_task = tokio::spawn(async move {
        let mut captured = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match stderr_pipe.read(&mut chunk).await {
                Ok(0) => break,
                Ok(n) => {
                    let remaining = MAX_STDERR_CAPTURE_BYTES.saturating_sub(captured.len());
                    if remaining > 0
                        && let Some(slice) = chunk.get(..n.min(remaining))
                    {
                        captured.extend_from_slice(slice);
                    }
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&captured).trim().to_string()
    });

    let read_stdout_fut = async {
        let mut stdout_buf = Vec::new();
        let mut chunk = [0u8; STDOUT_READ_CHUNK_BYTES];
        loop {
            let n = stdout_pipe
                .read(&mut chunk)
                .await
                .map_err(|source| DaemonError::Io {
                    path: PathBuf::from(&tool.binary),
                    source,
                })?;
            if n == 0 {
                break;
            }
            let next_len = stdout_buf.len().saturating_add(n);
            if next_len > max_output_bytes {
                return Err(DaemonError::MediaToolOutputTooLarge {
                    tool_id: tool_id.clone(),
                    max_bytes: max_output_bytes,
                });
            }
            if let Some(slice) = chunk.get(..n) {
                stdout_buf.extend_from_slice(slice);
            }
        }
        Ok(stdout_buf)
    };

    let timed_outcome = tokio::time::timeout(Duration::from_millis(timeout_ms), async {
        let stdout_result = read_stdout_fut.await;
        match stdout_result {
            Ok(stdout_bytes) => {
                let status = child.wait().await.map_err(|source| DaemonError::Io {
                    path: PathBuf::from(&tool.binary),
                    source,
                })?;
                Ok((stdout_bytes, status))
            }
            Err(err) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                Err(err)
            }
        }
    })
    .await;

    let (stdout_bytes, status) = match timed_outcome {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => {
            stderr_task.abort();
            return Err(err);
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stderr_task.abort();
            return Err(DaemonError::MediaToolTimeout {
                tool_id,
                timeout_ms,
            });
        }
    };

    let stderr_text = stderr_task.await.unwrap_or_default();
    if !status.success() {
        return Err(DaemonError::MediaToolFailed {
            tool_id,
            exit_code: status.code(),
            stderr: stderr_text,
        });
    }

    Ok(stdout_bytes)
}

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use zonda_doc::{
    DocError, INTERNALS_DIR_NAME, validate_no_traversal, verify_existing_child_within_root,
};
use zonda_plugin::{MediaToolBackend, MediaToolManifest};

use crate::error::DaemonError;
use crate::secrets::{UserSecretStore, redact_secrets_in_text};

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
        // Defensively remove any `<input>.wav.json` sidecar if a custom manifest passed `-ojf`
        // without `-of`.
        let mut sidecar = self.path.as_os_str().to_os_string();
        sidecar.push(".json");
        let _ = fs::remove_file(PathBuf::from(sidecar));
    }
}

struct TempOutputFileGuard {
    json_path: PathBuf,
}

impl Drop for TempOutputFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.json_path);
    }
}

fn allocate_temp_output_prefix(audio_wav_path: &Path) -> Result<(PathBuf, TempOutputFileGuard), DaemonError> {
    let parent_dir = audio_wav_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let seq = CACHE_WAV_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut rand_bytes = [0u8; 4];
    let _ = getrandom::fill(&mut rand_bytes);
    let suffix = u32::from_le_bytes(rand_bytes);

    let prefix = parent_dir.join(format!("out-{pid}-{seq}-{suffix:08x}"));
    let mut json_os = prefix.as_os_str().to_os_string();
    json_os.push(".json");
    let json_path = PathBuf::from(json_os);
    validate_no_traversal(&prefix)?;
    validate_no_traversal(&json_path)?;
    Ok((prefix, TempOutputFileGuard { json_path }))
}

fn read_bounded_output_file(
    path: &Path,
    tool_id: &str,
    max_output_bytes: usize,
) -> Result<Vec<u8>, DaemonError> {
    let sym_meta = fs::symlink_metadata(path).map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if sym_meta.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: path.to_path_buf(),
        }));
    }
    if !sym_meta.is_file() {
        return Err(DaemonError::NotAFile {
            path: path.to_path_buf(),
        });
    }
    if sym_meta.len() > max_output_bytes as u64 {
        return Err(DaemonError::MediaToolOutputTooLarge {
            tool_id: tool_id.to_string(),
            max_bytes: max_output_bytes,
        });
    }

    let file = File::open(path).map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let cap = usize::try_from(sym_meta.len())
        .unwrap_or(0)
        .min(max_output_bytes);
    let mut buf = Vec::with_capacity(cap);
    let limit_plus_one = (max_output_bytes as u64).saturating_add(1);
    file.take(limit_plus_one)
        .read_to_end(&mut buf)
        .map_err(|source| DaemonError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if buf.len() > max_output_bytes {
        return Err(DaemonError::MediaToolOutputTooLarge {
            tool_id: tool_id.to_string(),
            max_bytes: max_output_bytes,
        });
    }
    Ok(buf)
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

pub(crate) fn ensure_checked_subdir(canonical_parent: &Path, child_name: &str) -> Result<PathBuf, DaemonError> {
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
/// NEVER via a shell) enforcing bounded execution timeout and bounded output byte limits (ADR-0003).
///
/// When `tool.uses_output_file()` is `true` (e.g., built-in `whisper-cli -of {output_prefix} -ojf`
/// or custom `{output_path}`), drains stdout safely (preventing pipe deadlock on console logs),
/// reads the bounded `<output_prefix>.json` file up to `tool.max_output_bytes`, and removes the
/// temporary output file on drop. Otherwise, streams and bounds stdout directly.
pub async fn run_media_tool_subprocess(
    tool: &MediaToolManifest,
    audio_wav_path: &Path,
    language: &str,
    model_path: Option<&Path>,
) -> Result<Vec<u8>, DaemonError> {
    run_media_tool_subprocess_with_secrets(tool, audio_wav_path, language, model_path, None).await
}

pub(crate) async fn run_media_tool_subprocess_with_secrets(
    tool: &MediaToolManifest,
    audio_wav_path: &Path,
    language: &str,
    model_path: Option<&Path>,
    secret_store: Option<&UserSecretStore>,
) -> Result<Vec<u8>, DaemonError> {
    let sub_cfg = match tool.effective_backend() {
        MediaToolBackend::Subprocess(cfg) => cfg,
        MediaToolBackend::HttpAsync(_) => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "synchronous transcription requires a Subprocess Media Tool; use start_media_job for HttpAsync backends",
            });
        }
    };

    let uses_file = tool.uses_output_file();
    let output_allocation = if uses_file {
        Some(allocate_temp_output_prefix(audio_wav_path)?)
    } else {
        None
    };
    let output_prefix_ref = output_allocation.as_ref().map(|(prefix, _)| prefix.as_path());

    let argv = tool.render_argv_with_output(audio_wav_path, language, model_path, output_prefix_ref)?;
    let tool_id = tool.id.clone();
    let timeout_ms = sub_cfg.timeout_ms;
    let max_output_bytes = sub_cfg.max_output_bytes;

    let mut resolved_env: Vec<(String, String)> = Vec::with_capacity(sub_cfg.env.len());
    let mut redactions: Vec<String> = Vec::new();
    if !sub_cfg.env.is_empty() {
        let empty_store = UserSecretStore::new();
        let store = secret_store.unwrap_or(&empty_store);
        let mut env_lookup = |name: &str| std::env::var(name).ok();
        for (k, raw_val) in &sub_cfg.env {
            let (resolved, secrets) = store.resolve_template_tracking(raw_val, &mut env_lookup)?;
            for secret in secrets {
                if !redactions.contains(&secret) {
                    redactions.push(secret);
                }
            }
            resolved_env.push((k.clone(), resolved));
        }
    }

    let mut cmd = Command::new(&sub_cfg.binary);
    cmd.args(&argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in &resolved_env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|source| DaemonError::Io {
        path: PathBuf::from(&sub_cfg.binary),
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
                    path: PathBuf::from(&sub_cfg.binary),
                    source,
                })?;
            if n == 0 {
                break;
            }
            if uses_file {
                // Drain console logs without buffering unbounded memory; JSON is read from file.
                continue;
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
                    path: PathBuf::from(&sub_cfg.binary),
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
        let redacted_stderr = redact_secrets_in_text(&stderr_text, &redactions);
        return Err(DaemonError::MediaToolFailed {
            tool_id,
            exit_code: status.code(),
            stderr: redacted_stderr,
        });
    }

    if let Some((_, guard)) = output_allocation {
        let json_path = guard.json_path.clone();
        let file_bytes = tokio::task::spawn_blocking(move || {
            read_bounded_output_file(&json_path, &tool_id, max_output_bytes)
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("media tool output read task failed: {err}"),
        })??;
        drop(guard);
        return Ok(file_bytes);
    }

    Ok(stdout_bytes)
}

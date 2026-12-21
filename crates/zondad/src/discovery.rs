use std::env;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, ParseLimits, read_bounded_file, validate_json_depth, validate_no_traversal,
    verify_existing_child_within_root,
};

use crate::error::DaemonError;

pub const DAEMON_PROTOCOL_VERSION: u32 = 1;
pub const DISCOVERY_FILE_NAME: &str = "daemon.json";
pub const LOCK_FILE_NAME: &str = "daemon.lock";
const DISCOVERY_MAX_BYTES: usize = 16 * 1024;
const DISCOVERY_MAX_DEPTH: usize = 16;
const MIN_TOKEN_HEX_CHARS: usize = 64;

/// Runtime connection metadata published atomically with mode `0600` to `daemon.json` (ADR-0002).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryInfo {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub protocol_version: u32,
}

impl fmt::Debug for DiscoveryInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscoveryInfo")
            .field("pid", &self.pid)
            .field("port", &self.port)
            .field("token", &"[REDACTED]")
            .field("protocol_version", &self.protocol_version)
            .finish()
    }
}

impl DiscoveryInfo {
    pub fn validate(&self) -> Result<(), DaemonError> {
        let Self {
            pid,
            port,
            token,
            protocol_version,
        } = self;

        if *protocol_version != DAEMON_PROTOCOL_VERSION {
            return Err(DaemonError::UnsupportedProtocolVersion {
                found: *protocol_version,
                expected: DAEMON_PROTOCOL_VERSION,
            });
        }
        if *pid == 0 {
            return Err(DaemonError::InvalidDiscovery {
                field: "pid",
                reason: "pid must be non-zero",
            });
        }
        if *port == 0 {
            return Err(DaemonError::InvalidDiscovery {
                field: "port",
                reason: "port must be non-zero",
            });
        }
        if token.len() < MIN_TOKEN_HEX_CHARS || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(DaemonError::InvalidDiscovery {
                field: "token",
                reason: "token must encode at least 256 bits of hex entropy",
            });
        }
        Ok(())
    }

    /// Reads and validates `<runtime_dir>/daemon.json` with path-traversal, symlink, and size bounds.
    pub fn read_from_dir(runtime_dir: &Path) -> Result<Self, DaemonError> {
        validate_no_traversal(runtime_dir)?;
        let canonical_rt = fs::canonicalize(runtime_dir).map_err(|source| DaemonError::Io {
            path: runtime_dir.to_path_buf(),
            source,
        })?;
        if !canonical_rt.is_dir() {
            return Err(DaemonError::Doc(DocError::NotADirectory {
                path: canonical_rt,
            }));
        }

        let discovery_path =
            verify_existing_child_within_root(&canonical_rt, DISCOVERY_FILE_NAME)?.ok_or_else(
                || DaemonError::Io {
                    path: canonical_rt.join(DISCOVERY_FILE_NAME),
                    source: std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "daemon.json not found",
                    ),
                },
            )?;
        if !discovery_path.is_file() {
            return Err(DaemonError::NotAFile {
                path: discovery_path,
            });
        }

        let limits = ParseLimits {
            max_bytes: DISCOVERY_MAX_BYTES,
            max_depth: DISCOVERY_MAX_DEPTH,
        };
        let bytes = read_bounded_file(&discovery_path, limits)?;
        validate_json_depth(&bytes, limits.max_depth)?;
        let text =
            std::str::from_utf8(&bytes).map_err(|source| DaemonError::InvalidUtf8 { source })?;
        let info: Self =
            serde_json::from_str(text).map_err(|source| DaemonError::MalformedJson { source })?;
        info.validate()?;
        Ok(info)
    }
}

/// Exclusive per-user file lock held by the single live `zondad` instance.
pub struct InstanceLock {
    _file: File,
    lock_path: PathBuf,
}

impl fmt::Debug for InstanceLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstanceLock")
            .field("lock_path", &self.lock_path)
            .finish()
    }
}

impl InstanceLock {
    /// Attempts to acquire an exclusive, non-blocking OS lock on `<canonical_runtime_dir>/daemon.lock`.
    pub fn try_acquire(canonical_runtime_dir: &Path) -> Result<Self, DaemonError> {
        if let Some(existing) =
            verify_existing_child_within_root(canonical_runtime_dir, LOCK_FILE_NAME)?
            && !existing.is_file()
        {
            return Err(DaemonError::NotAFile { path: existing });
        }

        let lock_path = canonical_runtime_dir.join(LOCK_FILE_NAME);
        let mut opts = OpenOptions::new();
        opts.create(true).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let file = opts.open(&lock_path).map_err(|source| DaemonError::Io {
            path: lock_path.clone(),
            source,
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = fs::Permissions::from_mode(0o600);
            file.set_permissions(perms)
                .map_err(|source| DaemonError::Io {
                    path: lock_path.clone(),
                    source,
                })?;
        }

        match file.try_lock() {
            Ok(()) => Ok(Self {
                _file: file,
                lock_path,
            }),
            Err(TryLockError::WouldBlock) => Err(DaemonError::AlreadyRunning { lock_path }),
            Err(TryLockError::Error(source)) => Err(DaemonError::Io {
                path: lock_path,
                source,
            }),
        }
    }
}

/// Generates a fresh 256-bit cryptographically random bearer secret encoded as 64 lowercase hex chars.
pub fn generate_bearer_token() -> Result<String, DaemonError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| DaemonError::RandomFailure {
        reason: err.to_string(),
    })?;
    Ok(encode_hex_lower(&bytes))
}

pub(crate) fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        let hi = usize::from(b >> 4);
        let lo = usize::from(b & 0x0f);
        if let (Some(&c1), Some(&c2)) = (HEX.get(hi), HEX.get(lo)) {
            out.push(char::from(c1));
            out.push(char::from(c2));
        }
    }
    out
}

/// Ensures `runtime_dir` exists with strict mode `0700` on Unix and returns its canonical path.
pub fn ensure_runtime_dir_0700(runtime_dir: &Path) -> Result<PathBuf, DaemonError> {
    let canonical = ensure_dir_preserving_mode(runtime_dir)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&canonical, fs::Permissions::from_mode(0o700)).map_err(|source| {
            DaemonError::Io {
                path: canonical.clone(),
                source,
            }
        })?;
    }

    Ok(canonical)
}

/// Ensures `dir` exists and returns its canonical path. Missing directories are created `0700` on
/// Unix; a directory that already exists keeps its mode, because Zonda does not own it.
pub(crate) fn ensure_dir_preserving_mode(dir: &Path) -> Result<PathBuf, DaemonError> {
    validate_no_traversal(dir)?;

    if let Ok(meta) = fs::symlink_metadata(dir)
        && meta.file_type().is_symlink()
    {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: dir.to_path_buf(),
        }));
    }

    if !dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(dir).map_err(|source| DaemonError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
        }
        #[cfg(not(unix))]
        {
            fs::create_dir_all(dir).map_err(|source| DaemonError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
        }
    }

    let canonical = fs::canonicalize(dir).map_err(|source| DaemonError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    if !canonical.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory { path: canonical }));
    }

    Ok(canonical)
}

/// Atomically writes `daemon.json` with mode `0600` (temp file created `0600` + `sync_all` + rename).
pub fn write_discovery_atomic(
    canonical_runtime_dir: &Path,
    info: &DiscoveryInfo,
) -> Result<PathBuf, DaemonError> {
    info.validate()?;
    if let Some(existing) =
        verify_existing_child_within_root(canonical_runtime_dir, DISCOVERY_FILE_NAME)?
        && !existing.is_file()
    {
        return Err(DaemonError::NotAFile { path: existing });
    }

    let mut rendered =
        serde_json::to_string_pretty(info).map_err(|source| DaemonError::MalformedJson { source })?;
    rendered.push('\n');

    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|err| DaemonError::RandomFailure {
        reason: err.to_string(),
    })?;
    let tmp_name = format!(
        ".{DISCOVERY_FILE_NAME}.{}.{}.tmp",
        std::process::id(),
        encode_hex_lower(&nonce)
    );
    let tmp_path = canonical_runtime_dir.join(tmp_name);
    let final_path = canonical_runtime_dir.join(DISCOVERY_FILE_NAME);

    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut tmp_file = opts.open(&tmp_path).map_err(|source| DaemonError::Io {
        path: tmp_path.clone(),
        source,
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp_file
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|source| DaemonError::Io {
                path: tmp_path.clone(),
                source,
            })?;
    }

    let write_res = tmp_file
        .write_all(rendered.as_bytes())
        .and_then(|()| tmp_file.sync_all());
    drop(tmp_file);
    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(DaemonError::Io {
            path: tmp_path,
            source,
        });
    }

    if let Err(source) = fs::rename(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DaemonError::Io {
            path: final_path,
            source,
        });
    }

    Ok(final_path)
}

/// Removes `<canonical_runtime_dir>/daemon.json` only if it still points to `pid` and `token`.
pub fn remove_discovery_if_owned(canonical_runtime_dir: &Path, pid: u32, token: &str) {
    if let Ok(current) = DiscoveryInfo::read_from_dir(canonical_runtime_dir)
        && current.pid == pid
        && current.token == token
    {
        let _ = fs::remove_file(canonical_runtime_dir.join(DISCOVERY_FILE_NAME));
    }
}

/// Resolves the runtime discovery directory per ADR-0002:
/// 1. Explicit `runtime_dir` override / `ZONDA_RUNTIME_DIR`
/// 2. `$XDG_RUNTIME_DIR/zonda` when `$XDG_RUNTIME_DIR` is set and non-empty
/// 3. Fallback to `resolve_config_dir(config_dir)` (`~/.config/zonda`)
pub fn resolve_runtime_dir(
    runtime_dir: Option<PathBuf>,
    config_dir: Option<PathBuf>,
) -> Result<PathBuf, DaemonError> {
    if let Some(dir) = runtime_dir {
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }

    if let Some(env_rt) = env::var_os("ZONDA_RUNTIME_DIR")
        && !env_rt.is_empty()
    {
        let dir = PathBuf::from(env_rt);
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }

    if let Some(xdg_rt) = env::var_os("XDG_RUNTIME_DIR")
        && !xdg_rt.is_empty()
    {
        let dir = PathBuf::from(xdg_rt).join("zonda");
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }

    resolve_config_dir(config_dir)
}

/// Resolves the Zonda config directory (`--config-dir` / `ZONDA_CONFIG_DIR` -> `$XDG_CONFIG_HOME/zonda` -> `~/.config/zonda`).
pub fn resolve_config_dir(override_dir: Option<PathBuf>) -> Result<PathBuf, DaemonError> {
    if let Some(dir) = override_dir {
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }

    if let Some(env_cfg) = env::var_os("ZONDA_CONFIG_DIR")
        && !env_cfg.is_empty()
    {
        let dir = PathBuf::from(env_cfg);
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }

    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        let dir = PathBuf::from(xdg).join("zonda");
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }

    Ok(home_dir()?.join(".config").join("zonda"))
}

/// Resolves the folder Zonda installs agents into. An explicit config directory
/// (`--config-dir` / `ZONDA_CONFIG_DIR`) keeps everything under it as `<config>/agents`;
/// otherwise `$XDG_DATA_HOME/zonda/agents` -> `~/.local/share/zonda/agents`, since installed
/// programs are data, not configuration.
pub fn resolve_agents_dir(config_override: Option<PathBuf>) -> Result<PathBuf, DaemonError> {
    let explicit_config = config_override.is_some()
        || env::var_os("ZONDA_CONFIG_DIR").is_some_and(|value| !value.is_empty());
    if explicit_config {
        return Ok(resolve_config_dir(config_override)?.join("agents"));
    }

    if let Some(xdg) = env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        let dir = PathBuf::from(xdg).join("zonda").join("agents");
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }

    Ok(home_dir()?
        .join(".local")
        .join("share")
        .join("zonda")
        .join("agents"))
}

/// Resolves the default projects root directory (`--projects-dir` / `ZONDA_PROJECTS_DIR` -> `~/ZondaProjects`).
pub fn resolve_projects_dir(override_dir: Option<PathBuf>) -> Result<PathBuf, DaemonError> {
    if let Some(dir) = override_dir {
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }

    if let Some(env_proj) = env::var_os("ZONDA_PROJECTS_DIR")
        && !env_proj.is_empty()
    {
        let dir = PathBuf::from(env_proj);
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }

    Ok(home_dir()?.join("ZondaProjects"))
}

fn home_dir() -> Result<PathBuf, DaemonError> {
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return Ok(PathBuf::from(home));
    }

    if let Some(profile) = env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return Ok(PathBuf::from(profile));
    }

    Err(DaemonError::MissingHomeDir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn generated_tokens_are_256_bit_hex_and_unique() {
        let t1 = generate_bearer_token().expect("token 1");
        let t2 = generate_bearer_token().expect("token 2");
        assert_eq!(t1.len(), 64);
        assert_eq!(t2.len(), 64);
        assert!(t1.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(t1, t2);
    }

    #[test]
    fn discovery_debug_redacts_token_and_roundtrips_atomically() {
        let tmp = TempDir::new().expect("tempdir");
        let rt = ensure_runtime_dir_0700(&tmp.path().join("rt")).expect("mkdir 0700");
        let token = generate_bearer_token().expect("token");
        let info = DiscoveryInfo {
            pid: 4242,
            port: 12345,
            token: token.clone(),
            protocol_version: DAEMON_PROTOCOL_VERSION,
        };
        let dbg = format!("{info:?}");
        assert!(!dbg.contains(&token));
        assert!(dbg.contains("[REDACTED]"));

        let saved = write_discovery_atomic(&rt, &info).expect("write discovery");
        let raw = fs::read_to_string(&saved).expect("read");
        assert!(raw.ends_with('\n'));

        let loaded = DiscoveryInfo::read_from_dir(&rt).expect("load discovery");
        assert_eq!(loaded, info);
    }
}

//! Agents Zonda installs for itself.
//!
//! Claude Code and Codex are reached through an ACP adapter program, while Gemini CLI and
//! OpenCode speak ACP natively. Rather than ask the person to install these, Zonda can fetch a
//! pinned release of each from npm into a folder of its own and launch it from there. The pinned
//! releases match the public ACP registry; bump them here.
//!
//! Layout: `<agents_dir>/<kind>/<version>/node_modules/.bin/<bin>` (or, for `@opencode/cli`, the
//! platform binary unpacked under `node_modules/@opencode/cli-<platform>/bin/<bin>` so Zonda never
//! needs to run npm `postinstall` scripts). An install is prepared in a staging folder beside the
//! final one and moved into place only when npm succeeded, so a half-finished download is never
//! launched.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::client::summarize_stderr_tail;
use crate::profile::{AgentProfileKind, find_program_on_path};

/// How long npm may take before the install is abandoned.
pub const AGENT_INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

/// How much of npm's output is kept to explain a failure.
const NPM_OUTPUT_TAIL_BYTES: usize = 4096;

/// The manifest written into the staging folder so npm installs there instead of walking up
/// to a parent project.
const STAGING_MANIFEST: &str = "{\"name\":\"zonda-managed-agent\",\"private\":true}\n";

/// The npm release Zonda installs to reach an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedAgentPackage {
    pub npm_package: &'static str,
    pub version: &'static str,
    /// The executable the package provides (under `node_modules/.bin`, or for `@opencode/cli`
    /// under `node_modules/@opencode/cli-<platform>/bin`).
    pub bin: &'static str,
    /// Arguments that make the executable speak ACP.
    pub args: &'static [&'static str],
}

impl ManagedAgentPackage {
    /// `name@version`, as npm takes it.
    pub fn spec(&self) -> String {
        format!("{}@{}", self.npm_package, self.version)
    }
}

/// The package Zonda installs for `kind`; `None` for the mock agent, which ships with Zonda.
pub fn managed_agent_package(kind: AgentProfileKind) -> Option<ManagedAgentPackage> {
    match kind {
        AgentProfileKind::ClaudeCode => Some(ManagedAgentPackage {
            npm_package: "@agentclientprotocol/claude-agent-acp",
            version: "0.118.1",
            bin: "claude-agent-acp",
            args: &[],
        }),
        AgentProfileKind::GeminiCli => Some(ManagedAgentPackage {
            npm_package: "@google/gemini-cli",
            version: "0.74.0",
            bin: "gemini",
            args: &["--acp"],
        }),
        AgentProfileKind::Codex => Some(ManagedAgentPackage {
            npm_package: "@agentclientprotocol/codex-acp",
            version: "2.16.1",
            bin: "codex-acp",
            args: &[],
        }),
        AgentProfileKind::OpenCode => Some(ManagedAgentPackage {
            npm_package: "@opencode/cli",
            version: "2.6.4",
            bin: "opencode",
            args: &["acp"],
        }),
        AgentProfileKind::Mock => None,
    }
}

fn bin_path_for(install_root: &Path, bin: &str, is_windows: bool) -> PathBuf {
    let file = if is_windows {
        format!("{bin}.cmd")
    } else {
        bin.to_string()
    };
    install_root.join("node_modules").join(".bin").join(file)
}

#[cfg(all(
    target_arch = "x86_64",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
fn cpu_supports_avx2() -> bool {
    std::arch::is_x86_feature_detected!("avx2")
}

#[cfg(not(all(
    target_arch = "x86_64",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
)))]
fn cpu_supports_avx2() -> bool {
    false
}

#[cfg(target_os = "linux")]
fn is_musl_linux() -> bool {
    if cfg!(target_env = "musl") || Path::new("/etc/alpine-release").exists() {
        return true;
    }
    fs::read_dir("/lib")
        .ok()
        .map(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name();
                let Some(s) = name.to_str() else {
                    return false;
                };
                s.starts_with("ld-musl-") && s.ends_with(".so.1")
            })
        })
        .unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
fn is_musl_linux() -> bool {
    false
}

/// Scoped `@opencode/<pkg>` optional-dependency package names shipped by `@opencode/cli`, ordered
/// most suitable first. Under `--ignore-scripts`, `@opencode/cli`'s `node_modules/.bin/opencode`
/// points at a stub asking for `postinstall.mjs` to be run, while npm already unpacked the real
/// native executable under `node_modules/@opencode/<pkg>/bin/opencode[.exe]`.
///
/// On non-AVX2 `x86_64` CPUs, AVX2-only packages are excluded so Zonda never promotes a binary
/// that would fail with `SIGILL`. On ARM64 Windows and macOS, `x64` packages are included as
/// fallbacks for users running x64 Node/npm under emulation or Rosetta 2.
fn opencode_platform_packages_for(
    os: &str,
    arch: &str,
    musl: bool,
    avx2: bool,
) -> &'static [&'static str] {
    match (os, arch) {
        ("linux", "x86_64") => match (musl, avx2) {
            (false, true) => &[
                "cli-linux-x64",
                "cli-linux-x64-baseline",
                "cli-linux-x64-musl",
                "cli-linux-x64-baseline-musl",
            ],
            (false, false) => &["cli-linux-x64-baseline", "cli-linux-x64-baseline-musl"],
            (true, true) => &[
                "cli-linux-x64-musl",
                "cli-linux-x64-baseline-musl",
                "cli-linux-x64",
                "cli-linux-x64-baseline",
            ],
            (true, false) => &["cli-linux-x64-baseline-musl", "cli-linux-x64-baseline"],
        },
        ("linux", "aarch64") => {
            if musl {
                &["cli-linux-arm64-musl", "cli-linux-arm64"]
            } else {
                &["cli-linux-arm64", "cli-linux-arm64-musl"]
            }
        }
        ("macos", "aarch64") => &[
            "cli-darwin-arm64",
            "cli-darwin-x64-baseline",
            "cli-darwin-x64",
        ],
        ("macos", "x86_64") => {
            if avx2 {
                &["cli-darwin-x64", "cli-darwin-x64-baseline"]
            } else {
                &["cli-darwin-x64-baseline"]
            }
        }
        ("windows", "x86_64") => {
            if avx2 {
                &["cli-windows-x64", "cli-windows-x64-baseline"]
            } else {
                &["cli-windows-x64-baseline"]
            }
        }
        ("windows", "aarch64") => &[
            "cli-windows-arm64",
            "cli-windows-x64-baseline",
            "cli-windows-x64",
        ],
        _ => &[],
    }
}

/// Verifies that `candidate` resolves inside `install_root_canonical`, is a regular file, and
/// (on Unix) carries execute permission bits.
fn is_contained_executable(install_root_canonical: &Path, candidate: &Path) -> bool {
    let Ok(canonical) = fs::canonicalize(candidate) else {
        return false;
    };
    if !canonical.starts_with(install_root_canonical) {
        return false;
    }
    let Ok(metadata) = fs::metadata(&canonical) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    true
}

/// Resolves the runnable executable inside `install_root` for `kind` under explicit target
/// parameters (used directly by cross-platform unit tests).
fn resolve_bin_path_for(
    install_root: &Path,
    kind: AgentProfileKind,
    package: &ManagedAgentPackage,
    os: &str,
    arch: &str,
    musl: bool,
    avx2: bool,
) -> Option<PathBuf> {
    let install_root_canonical = fs::canonicalize(install_root).ok()?;
    let is_windows = os == "windows";
    if kind == AgentProfileKind::OpenCode {
        let exe_name = if is_windows {
            format!("{}.exe", package.bin)
        } else {
            package.bin.to_string()
        };
        let scope_dir = install_root.join("node_modules").join("@opencode");
        return opencode_platform_packages_for(os, arch, musl, avx2)
            .iter()
            .map(|pkg| scope_dir.join(pkg).join("bin").join(&exe_name))
            .find(|candidate| is_contained_executable(&install_root_canonical, candidate));
    }
    let path = bin_path_for(install_root, package.bin, is_windows);
    is_contained_executable(&install_root_canonical, &path).then_some(path)
}

/// Resolves the runnable executable inside `install_root` for `kind` on the current host.
fn resolve_bin_path(
    install_root: &Path,
    kind: AgentProfileKind,
    package: &ManagedAgentPackage,
) -> Option<PathBuf> {
    resolve_bin_path_for(
        install_root,
        kind,
        package,
        std::env::consts::OS,
        std::env::consts::ARCH,
        is_musl_linux(),
        cpu_supports_avx2(),
    )
}

/// The executable Zonda installed for `kind` at its pinned release, if it is there.
pub fn managed_agent_program(agents_dir: &Path, kind: AgentProfileKind) -> Option<PathBuf> {
    let package = managed_agent_package(kind)?;
    let install_root = agents_dir.join(kind.as_str()).join(package.version);
    resolve_bin_path(&install_root, kind, &package)
}

/// Why an agent could not be installed.
#[derive(Debug, thiserror::Error)]
pub enum AgentInstallError {
    #[error("this agent is not one Zonda installs")]
    NotInstallable,
    #[error("npm was not found on this machine")]
    NpmNotFound,
    #[error("could not prepare `{}`: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("npm did not finish within {seconds} seconds")]
    TimedOut { seconds: u64 },
    #[error("npm could not install {package}: {detail}")]
    NpmFailed { package: String, detail: String },
    #[error("{package} was installed but does not provide `{bin}`")]
    BinMissing { package: String, bin: &'static str },
}

/// Installs the pinned release for `kind` under `agents_dir` and returns its executable.
///
/// Already installed is success. `npm_program` overrides the `npm` found on `PATH`. Install
/// scripts are disabled: the packages work without them, and it keeps install-time code
/// execution to what the person asked for, the agent itself.
pub async fn install_managed_agent(
    agents_dir: &Path,
    kind: AgentProfileKind,
    npm_program: Option<&Path>,
    timeout: Duration,
) -> Result<PathBuf, AgentInstallError> {
    let package = managed_agent_package(kind).ok_or(AgentInstallError::NotInstallable)?;
    if let Some(existing) = managed_agent_program(agents_dir, kind) {
        return Ok(existing);
    }
    let npm = match npm_program {
        Some(explicit) => explicit.to_path_buf(),
        None => find_program_on_path("npm").ok_or(AgentInstallError::NpmNotFound)?,
    };

    let kind_dir = agents_dir.join(kind.as_str());
    let final_dir = kind_dir.join(package.version);
    let staging = kind_dir.join(format!(
        ".staging-{}-{}",
        package.version,
        std::process::id()
    ));

    let staging_for_prepare = staging.clone();
    run_blocking(move || prepare_staging(&staging_for_prepare)).await?;

    let installed = run_npm_install(&npm, &staging, &package, timeout).await;
    let outcome = match installed {
        Ok(()) if resolve_bin_path(&staging, kind, &package).is_some() => Ok(()),
        Ok(()) => Err(AgentInstallError::BinMissing {
            package: package.spec(),
            bin: package.bin,
        }),
        Err(err) => Err(err),
    };
    if let Err(err) = outcome {
        let _ = run_blocking(move || remove_dir_if_present(&staging)).await;
        return Err(err);
    }

    let keep = final_dir.clone();
    run_blocking(move || promote_staging(&staging, &keep, &kind_dir)).await?;
    managed_agent_program(agents_dir, kind).ok_or_else(|| AgentInstallError::BinMissing {
        package: package.spec(),
        bin: package.bin,
    })
}

async fn run_blocking<F>(work: F) -> Result<(), AgentInstallError>
where
    F: FnOnce() -> Result<(), AgentInstallError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(join_err) => Err(AgentInstallError::Io {
            path: PathBuf::new(),
            source: std::io::Error::other(join_err),
        }),
    }
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> AgentInstallError + '_ {
    move |source| AgentInstallError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn remove_dir_if_present(dir: &Path) -> Result<(), AgentInstallError> {
    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_error(dir)(err)),
    }
}

fn prepare_staging(staging: &Path) -> Result<(), AgentInstallError> {
    remove_dir_if_present(staging)?;
    fs::create_dir_all(staging).map_err(io_error(staging))?;
    let manifest = staging.join("package.json");
    fs::write(&manifest, STAGING_MANIFEST).map_err(io_error(&manifest))
}

/// Moves a finished staging folder to `final_dir`, then drops every other entry of `kind_dir`
/// (older pinned releases and abandoned staging folders) on a best-effort basis.
fn promote_staging(
    staging: &Path,
    final_dir: &Path,
    kind_dir: &Path,
) -> Result<(), AgentInstallError> {
    remove_dir_if_present(final_dir)?;
    fs::rename(staging, final_dir).map_err(io_error(final_dir))?;
    if let Ok(entries) = fs::read_dir(kind_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path != final_dir {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
    Ok(())
}

async fn run_npm_install(
    npm: &Path,
    staging: &Path,
    package: &ManagedAgentPackage,
    timeout: Duration,
) -> Result<(), AgentInstallError> {
    let mut child = Command::new(npm)
        .arg("install")
        .arg(package.spec())
        .args([
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--loglevel=error",
        ])
        .current_dir(staging)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => AgentInstallError::NpmNotFound,
            _ => AgentInstallError::Io {
                path: npm.to_path_buf(),
                source,
            },
        })?;

    let stdout = child.stdout.take().map(|out| tokio::spawn(read_tail(out)));
    let stderr = child.stderr.take().map(|err| tokio::spawn(read_tail(err)));

    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(source)) => {
            return Err(AgentInstallError::Io {
                path: npm.to_path_buf(),
                source,
            });
        }
        Err(_) => {
            let _ = child.kill().await;
            return Err(AgentInstallError::TimedOut {
                seconds: timeout.as_secs(),
            });
        }
    };
    if status.success() {
        return Ok(());
    }

    let mut output = Vec::new();
    for task in [stdout, stderr].into_iter().flatten() {
        if let Ok(tail) = task.await {
            output.extend_from_slice(&tail);
        }
    }
    let summary = summarize_stderr_tail(&output);
    let detail = if summary.is_empty() {
        format!("npm exited with {status}")
    } else {
        summary
    };
    Err(AgentInstallError::NpmFailed {
        package: package.spec(),
        detail,
    })
}

/// Reads a pipe to its end, keeping only the last [`NPM_OUTPUT_TAIL_BYTES`].
async fn read_tail<R: AsyncRead + Unpin>(mut pipe: R) -> Vec<u8> {
    let mut tail = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = match pipe.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let Some(bytes) = chunk.get(..read) else {
            break;
        };
        tail.extend_from_slice(bytes);
        let excess = tail.len().saturating_sub(NPM_OUTPUT_TAIL_BYTES);
        if excess > 0 {
            tail.drain(..excess);
        }
    }
    tail
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_exec(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, b"#!/bin/sh\nexit 0\n").expect("write exec");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
        }
    }

    #[test]
    fn opencode_platform_matrix_covers_avx2_baseline_musl_and_arm64_fallbacks() {
        assert_eq!(
            opencode_platform_packages_for("linux", "x86_64", false, true),
            [
                "cli-linux-x64",
                "cli-linux-x64-baseline",
                "cli-linux-x64-musl",
                "cli-linux-x64-baseline-musl",
            ]
        );
        // Non-AVX2 CPUs must never fall back to AVX2 binaries (would crash with SIGILL).
        assert_eq!(
            opencode_platform_packages_for("linux", "x86_64", false, false),
            ["cli-linux-x64-baseline", "cli-linux-x64-baseline-musl"]
        );
        assert_eq!(
            opencode_platform_packages_for("linux", "x86_64", true, false),
            ["cli-linux-x64-baseline-musl", "cli-linux-x64-baseline"]
        );
        assert_eq!(
            opencode_platform_packages_for("macos", "x86_64", false, false),
            ["cli-darwin-x64-baseline"]
        );
        assert_eq!(
            opencode_platform_packages_for("windows", "x86_64", false, false),
            ["cli-windows-x64-baseline"]
        );
        // ARM64 Windows and macOS fall back to x64 packages under x64 npm emulation / Rosetta 2.
        assert_eq!(
            opencode_platform_packages_for("windows", "aarch64", false, false),
            [
                "cli-windows-arm64",
                "cli-windows-x64-baseline",
                "cli-windows-x64"
            ]
        );
        assert_eq!(
            opencode_platform_packages_for("macos", "aarch64", false, false),
            [
                "cli-darwin-arm64",
                "cli-darwin-x64-baseline",
                "cli-darwin-x64"
            ]
        );
        assert!(opencode_platform_packages_for("freebsd", "x86_64", false, true).is_empty());
    }

    #[test]
    fn opencode_resolution_prefers_avx2_over_baseline_and_rejects_avx2_only_without_avx2() {
        let tmp = TempDir::new().expect("tempdir");
        let root = tmp.path().join("install");
        let pkg = managed_agent_package(AgentProfileKind::OpenCode).expect("opencode package");

        let avx2_bin = root.join("node_modules/@opencode/cli-linux-x64/bin/opencode");
        let base_bin = root.join("node_modules/@opencode/cli-linux-x64-baseline/bin/opencode");
        write_exec(&avx2_bin);
        write_exec(&base_bin);

        assert_eq!(
            resolve_bin_path_for(
                &root,
                AgentProfileKind::OpenCode,
                &pkg,
                "linux",
                "x86_64",
                false,
                true
            ),
            Some(avx2_bin.clone())
        );
        assert_eq!(
            resolve_bin_path_for(
                &root,
                AgentProfileKind::OpenCode,
                &pkg,
                "linux",
                "x86_64",
                false,
                false
            ),
            Some(base_bin.clone())
        );

        // Remove baseline: non-AVX2 host must NOT promote the AVX2 binary.
        fs::remove_file(&base_bin).expect("remove baseline");
        assert_eq!(
            resolve_bin_path_for(
                &root,
                AgentProfileKind::OpenCode,
                &pkg,
                "linux",
                "x86_64",
                false,
                false
            ),
            None
        );
    }

    #[test]
    fn opencode_windows_exe_resolution_and_arm64_x64_fallback() {
        let tmp = TempDir::new().expect("tempdir");
        let root = tmp.path().join("install");
        let pkg = managed_agent_package(AgentProfileKind::OpenCode).expect("opencode package");

        let win_x64_base =
            root.join("node_modules/@opencode/cli-windows-x64-baseline/bin/opencode.exe");
        write_exec(&win_x64_base);

        // Windows ARM64 with x64 npm emulation resolves the x64 baseline fallback `.exe`.
        assert_eq!(
            resolve_bin_path_for(
                &root,
                AgentProfileKind::OpenCode,
                &pkg,
                "windows",
                "aarch64",
                false,
                false
            ),
            Some(win_x64_base.clone())
        );

        // Once native ARM64 is present, it takes precedence over the x64 fallback.
        let win_arm64 = root.join("node_modules/@opencode/cli-windows-arm64/bin/opencode.exe");
        write_exec(&win_arm64);
        assert_eq!(
            resolve_bin_path_for(
                &root,
                AgentProfileKind::OpenCode,
                &pkg,
                "windows",
                "aarch64",
                false,
                false
            ),
            Some(win_arm64)
        );
    }

    #[test]
    fn resolve_bin_path_rejects_directories_non_executables_and_escaping_symlinks() {
        let tmp = TempDir::new().expect("tempdir");
        let root = tmp.path().join("install");
        let pkg = managed_agent_package(AgentProfileKind::OpenCode).expect("opencode package");

        // Directory in place of binary must be rejected.
        let dir_bin = root.join("node_modules/@opencode/cli-linux-x64/bin/opencode");
        fs::create_dir_all(&dir_bin).expect("create dir in place of bin");
        assert_eq!(
            resolve_bin_path_for(
                &root,
                AgentProfileKind::OpenCode,
                &pkg,
                "linux",
                "x86_64",
                false,
                true
            ),
            None
        );
        fs::remove_dir_all(&dir_bin).expect("cleanup dir");

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};

            // Non-executable regular file must be rejected on Unix.
            fs::create_dir_all(dir_bin.parent().expect("parent")).expect("parent");
            fs::write(&dir_bin, b"not executable").expect("write 0644");
            fs::set_permissions(&dir_bin, fs::Permissions::from_mode(0o644)).expect("chmod 0644");
            assert_eq!(
                resolve_bin_path_for(
                    &root,
                    AgentProfileKind::OpenCode,
                    &pkg,
                    "linux",
                    "x86_64",
                    false,
                    true
                ),
                None
            );
            fs::remove_file(&dir_bin).expect("remove 0644");

            // Symlink escaping install_root must be rejected.
            let outside = tmp.path().join("outside-bin");
            write_exec(&outside);
            symlink(&outside, &dir_bin).expect("create escaping symlink");
            assert_eq!(
                resolve_bin_path_for(
                    &root,
                    AgentProfileKind::OpenCode,
                    &pkg,
                    "linux",
                    "x86_64",
                    false,
                    true
                ),
                None
            );

            // A relative symlink contained inside install_root (as npm creates in
            // `node_modules/.bin` for Claude/Gemini/Codex) must be accepted.
            let claude_pkg =
                managed_agent_package(AgentProfileKind::ClaudeCode).expect("claude package");
            let target =
                root.join("node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js");
            write_exec(&target);
            let dot_bin = root.join("node_modules/.bin");
            fs::create_dir_all(&dot_bin).expect("create .bin");
            let bin_link = dot_bin.join("claude-agent-acp");
            symlink(
                "../@agentclientprotocol/claude-agent-acp/dist/index.js",
                &bin_link,
            )
            .expect("create contained symlink");
            assert_eq!(
                resolve_bin_path_for(
                    &root,
                    AgentProfileKind::ClaudeCode,
                    &claude_pkg,
                    "linux",
                    "x86_64",
                    false,
                    true
                ),
                Some(bin_link)
            );
        }
    }
}

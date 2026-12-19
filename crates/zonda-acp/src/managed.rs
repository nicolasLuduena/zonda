//! Agents Zonda installs for itself.
//!
//! Claude Code and Codex are reached through an ACP adapter program, and Gemini CLI is its own
//! program. Rather than ask the person to install these, Zonda can fetch a pinned release of
//! each from npm into a folder of its own and launch it from there. The pinned releases are the
//! ones the public ACP registry lists; bump them here.
//!
//! Layout: `<agents_dir>/<kind>/<version>/node_modules/.bin/<bin>`. An install is prepared in a
//! staging folder beside the final one and moved into place only when npm succeeded, so a
//! half-finished download is never launched.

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
    /// The executable the package provides under `node_modules/.bin`.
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
        AgentProfileKind::Mock => None,
    }
}

/// Where the installed executable for `package` lives under `agents_dir`.
fn managed_program_path(
    agents_dir: &Path,
    kind: AgentProfileKind,
    package: &ManagedAgentPackage,
) -> PathBuf {
    bin_path(
        &agents_dir.join(kind.as_str()).join(package.version),
        package.bin,
    )
}

fn bin_path(install_root: &Path, bin: &str) -> PathBuf {
    let file = if cfg!(windows) {
        format!("{bin}.cmd")
    } else {
        bin.to_string()
    };
    install_root.join("node_modules").join(".bin").join(file)
}

/// The executable Zonda installed for `kind` at its pinned release, if it is there.
pub fn managed_agent_program(agents_dir: &Path, kind: AgentProfileKind) -> Option<PathBuf> {
    let package = managed_agent_package(kind)?;
    let program = managed_program_path(agents_dir, kind, &package);
    program.is_file().then_some(program)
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
    let staged_bin = bin_path(&staging, package.bin);
    let outcome = match installed {
        Ok(()) if staged_bin.is_file() => Ok(()),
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
    Ok(managed_program_path(agents_dir, kind, &package))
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
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_error(dir)(err)),
    }
}

fn prepare_staging(staging: &Path) -> Result<(), AgentInstallError> {
    remove_dir_if_present(staging)?;
    std::fs::create_dir_all(staging).map_err(io_error(staging))?;
    let manifest = staging.join("package.json");
    std::fs::write(&manifest, STAGING_MANIFEST).map_err(io_error(&manifest))
}

/// Moves a finished staging folder to `final_dir`, then drops every other entry of `kind_dir`
/// (older pinned releases and abandoned staging folders) on a best-effort basis.
fn promote_staging(
    staging: &Path,
    final_dir: &Path,
    kind_dir: &Path,
) -> Result<(), AgentInstallError> {
    remove_dir_if_present(final_dir)?;
    std::fs::rename(staging, final_dir).map_err(io_error(final_dir))?;
    if let Ok(entries) = std::fs::read_dir(kind_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path != final_dir {
                let _ = std::fs::remove_dir_all(&path);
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

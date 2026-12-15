#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use zondad::{DaemonConfig, StartOutcome, resolve_runtime_dir, start_or_converge};

#[derive(Debug, Parser)]
#[command(
    name = "zondad",
    version,
    about = "Zonda local loopback control-plane daemon"
)]
struct DaemonCli {
    /// Loopback bind address (must be 127.0.0.1 or [::1]; port 0 picks an ephemeral port).
    #[arg(long, default_value = "127.0.0.1:0", env = "ZONDA_DAEMON_BIND")]
    bind: SocketAddr,

    /// Override runtime discovery directory (defaults to $XDG_RUNTIME_DIR/zonda or ~/.config/zonda).
    #[arg(long, env = "ZONDA_RUNTIME_DIR")]
    runtime_dir: Option<PathBuf>,

    /// Override config directory (defaults to $XDG_CONFIG_HOME/zonda or ~/.config/zonda).
    #[arg(long, env = "ZONDA_CONFIG_DIR")]
    config_dir: Option<PathBuf>,

    /// Override default projects root directory (defaults to ~/ZondaProjects).
    #[arg(long, env = "ZONDA_PROJECTS_DIR")]
    projects_dir: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = DaemonCli::parse();
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("zondad error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: DaemonCli) -> Result<(), zondad::DaemonError> {
    let runtime_dir = resolve_runtime_dir(args.runtime_dir, args.config_dir.clone())?;
    let config = DaemonConfig {
        bind_addr: args.bind,
        runtime_dir,
        config_dir: args.config_dir,
        projects_dir: args.projects_dir,
    };

    match start_or_converge(config).await? {
        StartOutcome::Converged(_) => Ok(()),
        StartOutcome::Started(running) => {
            let shutdown_tx = running.shutdown_handle();
            let signal_task = tokio::spawn(async move {
                wait_for_termination_signal().await;
                let _ = shutdown_tx.send(true);
            });
            let res = running.wait_until_shutdown().await;
            signal_task.abort();
            res
        }
    }
}

async fn wait_for_termination_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        match &mut sigterm {
            Some(term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            None => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

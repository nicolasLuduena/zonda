//! Replay shim crate named `zondad`.
//!
//! Re-exports the frozen `zondad` public API from `zondad_real`, while overriding `start_daemon`
//! and `start_daemon_with_http_policy` so every daemon test spawns the external program named in
//! `$ZT_DAEMON` instead of running the in-process Rust server.
//!
//! Startup validation (loopback bind checks, symlink `runtime_dir` rejection, instance locking)
//! is intentionally left to `$ZT_DAEMON` so the tests exercise the program under test rather than
//! short-circuiting in the shim.

pub use zondad_real::*;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use zonda_plugin::HttpEndpointPolicy;

pub struct RunningDaemon {
    discovery: DiscoveryInfo,
    addr: SocketAddr,
    child: Arc<Mutex<Child>>,
    tx: watch::Sender<bool>,
}

impl std::fmt::Debug for RunningDaemon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RunningDaemon")
    }
}

fn stop(child: &Arc<Mutex<Child>>) {
    let mut c = child.lock().unwrap_or_else(|e| e.into_inner());
    if c.try_wait().ok().flatten().is_none() {
        #[cfg(unix)]
        unsafe {
            libc::kill(c.id() as libc::pid_t, libc::SIGTERM);
        }
        let end = Instant::now() + Duration::from_secs(20);
        while c.try_wait().ok().flatten().is_none() {
            if Instant::now() > end {
                let _ = c.kill();
                let _ = c.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl RunningDaemon {
    pub fn discovery(&self) -> &DiscoveryInfo {
        &self.discovery
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn shutdown_handle(&self) -> watch::Sender<bool> {
        self.tx.clone()
    }

    pub async fn shutdown(self) -> Result<(), DaemonError> {
        let c = self.child.clone();
        let _ = tokio::task::spawn_blocking(move || stop(&c)).await;
        Ok(())
    }

    pub async fn wait_until_shutdown(self) -> Result<(), DaemonError> {
        let c = self.child.clone();
        let _ = tokio::task::spawn_blocking(move || {
            while c
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_wait()
                .ok()
                .flatten()
                .is_none()
            {
                std::thread::sleep(Duration::from_millis(5));
            }
        })
        .await;
        Ok(())
    }
}

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        stop(&self.child);
    }
}

pub async fn start_daemon(config: DaemonConfig) -> Result<RunningDaemon, DaemonError> {
    start_daemon_with_http_policy(config, HttpEndpointPolicy::strict()).await
}

pub async fn start_daemon_with_http_policy(
    config: DaemonConfig,
    policy: HttpEndpointPolicy,
) -> Result<RunningDaemon, DaemonError> {
    let bin = std::env::var_os("ZT_DAEMON").expect("ZT_DAEMON must name the daemon under test");
    let mut cmd = Command::new(&bin);
    cmd.arg("--bind")
        .arg(config.bind_addr.to_string())
        .arg("--runtime-dir")
        .arg(&config.runtime_dir);
    if let Some(d) = &config.config_dir {
        cmd.arg("--config-dir").arg(d);
    }
    if let Some(d) = &config.projects_dir {
        cmd.arg("--projects-dir").arg(d);
    }
    if policy.allows_loopback_for_tests() {
        cmd.env("ZT_LOOPBACK", "1");
    } else {
        cmd.env_remove("ZT_LOOPBACK");
    }

    let child = cmd
        .stdin(Stdio::null())
        .spawn()
        .map_err(|source| DaemonError::Io {
            path: config.runtime_dir.clone(),
            source,
        })?;
    let pid = child.id();
    let child = Arc::new(Mutex::new(child));
    let discovery_path = config.runtime_dir.join(DISCOVERY_FILE_NAME);
    let connect_ip = if config.bind_addr.ip().is_unspecified() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        config.bind_addr.ip()
    };

    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(text) = std::fs::read_to_string(&discovery_path)
            && let Ok(d) = serde_json::from_str::<DiscoveryInfo>(&text)
            && d.pid == pid
        {
            let addr = SocketAddr::new(connect_ip, d.port);
            if std::net::TcpStream::connect(addr).is_ok() {
                let (tx, mut rx) = watch::channel(false);
                let c = child.clone();
                std::thread::spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .build()
                        .expect("build shutdown watcher runtime");
                    rt.block_on(async {
                        while rx.changed().await.is_ok() {
                            if *rx.borrow() {
                                stop(&c);
                                break;
                            }
                        }
                    });
                });
                return Ok(RunningDaemon {
                    discovery: d,
                    addr,
                    child,
                    tx,
                });
            }
        }
        if let Some(status) = child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
            .ok()
            .flatten()
        {
            return Err(DaemonError::Transport {
                reason: format!("daemon under test exited before becoming ready ({status})"),
            });
        }
        if Instant::now() > end {
            stop(&child);
            return Err(DaemonError::Transport {
                reason: "daemon under test timed out before becoming ready".into(),
            });
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The 40 MCP tool names that remain when the left-out features (#209-#214) are absent
/// (used by `replay-adapt.patch` when running with `--left-out`).
pub fn kept_tool_names() -> Vec<&'static str> {
    zonda_acp::ZONDA_MCP_TOOL_NAMES
        .into_iter()
        .filter(|n| {
            !matches!(
                *n,
                "apply_brand_kit"
                    | "create_brand_kit"
                    | "instantiate_copy_template"
                    | "evaluate_copy_guide"
            )
        })
        .collect()
}

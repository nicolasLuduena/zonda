//! `rune-update` integration for Zonda desktop: product identity, Ed25519 trust policy,
//! pre-GUI startup dispatch (`--version`, `--apply-update`, Windows `--uninstall`), graceful
//! `zondad` shutdown hooks, and `UpdaterService` wiring.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rune::Waker;
use rune_update::apply::{ApplyHostConfig, run_if_asked_with};
use rune_update::config::UpdaterConfig;
use rune_update::feed::{Feed, GitHubReleasesFeed, StaticJsonFeed};
use rune_update::hooks::{HandoffKind, UpdateHooks};
use rune_update::model::BuildChannel;
use rune_update::platform::Platform;
use rune_update::policy::{StartInputs, decide, opt_in_active};
use rune_update::service::{MakePlatform, QuitRequester, UpdaterService};
use rune_update::store::{FileUpdateStore, UpdateStore};
use rune_update::transport::{Transport, UreqTransport};
use rune_update::trust::{SignatureMode, TrustPolicy};

use crate::daemon::{DaemonConnection, DaemonPaths};

pub use crate::updater_identity::{
    APP_ARTIFACT, APP_HOMEPAGE, APP_NAME, APP_PUBLISHER, APP_SCHEME, APP_SLUG, BUNDLE_ID,
    DEFAULT_GITHUB_OWNER, DEFAULT_GITHUB_REPO, HELPER_PREFIX, UNIX_EXE_NAME,
    UPDATER_STORE_FILENAME, WINDOWS_EXE_NAME, build_channel, build_version, format_version_banner,
    github_release_repo, parse_build_channel, parse_ed25519_public_keys, stop_daemon_via_cli,
    version_banner, zonda_product_spec, zonda_product_spec_for_exe,
};

const DAEMON_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Builds Zonda's fail-closed [`TrustPolicy`] from verifying keys.
///
/// Production builds require at least one compiled-in Ed25519 verifying key (`SignatureMode::Required`)
/// and enforce monotonic release sequences. Only debug/test overrides explicitly opting into
/// unsigned loopback feeds (`allow_unsigned_in_debug == true`) downgrade to `WhenPresent`.
pub fn build_trust_policy(
    keys: Vec<[u8; 32]>,
    allow_unsigned_in_debug: bool,
) -> Option<TrustPolicy> {
    if !keys.is_empty() {
        return Some(TrustPolicy {
            ed25519_public_keys: keys,
            signature_mode: SignatureMode::Required,
            enforce_monotonic_sequence: true,
            ..TrustPolicy::default()
        });
    }
    if allow_unsigned_in_debug {
        return Some(TrustPolicy {
            ed25519_public_keys: Vec::new(),
            signature_mode: SignatureMode::WhenPresent,
            enforce_monotonic_sequence: false,
            ..TrustPolicy::default()
        });
    }
    None
}

/// Builds Zonda's [`UpdaterConfig`] with sibling daemon exclusions and non-intrusive defaults.
pub fn build_updater_config(
    version: &str,
    channel: BuildChannel,
    trust: TrustPolicy,
    updates_dir: Option<PathBuf>,
) -> UpdaterConfig {
    let mut cfg = UpdaterConfig::new(APP_NAME, version)
        .with_channels(channel, channel.default_feed_channel())
        .with_helper_prefix(HELPER_PREFIX)
        .with_trust(trust);
    cfg.app_slug = APP_SLUG.to_owned();
    cfg.bundle_id = BUNDLE_ID.to_owned();
    cfg.gui_exe_names = vec![
        WINDOWS_EXE_NAME.to_owned(),
        "zonda-ui.exe".to_owned(),
        UNIX_EXE_NAME.to_owned(),
    ];
    cfg.excluded_sibling_binaries = vec![
        "zondad.exe".to_owned(),
        "zonda-cli.exe".to_owned(),
        "zondad".to_owned(),
        "zonda".to_owned(),
    ];
    #[cfg(target_os = "linux")]
    {
        cfg.extra_warm_binaries = vec!["bin/zondad".to_owned(), "bin/zonda".to_owned()];
    }
    cfg.auto_check = true;
    cfg.auto_install_on_ready = false;
    cfg.install_on_quit = true;
    if let Some(dir) = updates_dir {
        cfg = cfg.with_updates_dir(dir);
    }
    cfg
}

/// Returns `true` when `ZONDA_DISABLE_AUTOUPDATE` explicitly disables the updater (`1` or `true`).
pub fn is_autoupdate_disabled_env(raw: Option<&str>) -> bool {
    raw.map(str::trim).is_some_and(|v| {
        v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
    })
}

/// Resolves the compiled-in (or debug-override) Ed25519 public keys for Zonda manifest signing.
pub fn configured_public_keys() -> Result<Vec<[u8; 32]>, String> {
    #[cfg(debug_assertions)]
    if let Ok(env_keys) = std::env::var("ZONDA_UPDATE_PUBLIC_KEYS")
        && !env_keys.trim().is_empty()
    {
        return parse_ed25519_public_keys(&env_keys);
    }
    match option_env!("ZONDA_UPDATE_PUBLIC_KEYS") {
        Some(raw) if !raw.trim().is_empty() => parse_ed25519_public_keys(raw),
        _ => Ok(Vec::new()),
    }
}

/// Host callbacks connecting `rune-update` to Zonda's local `zondad` control-plane daemon.
pub struct ZondaUpdateHooks {
    runtime_dir: Option<PathBuf>,
    exe_dir: Option<PathBuf>,
}

impl ZondaUpdateHooks {
    pub fn new(runtime_dir: Option<PathBuf>, exe_dir: Option<PathBuf>) -> Self {
        Self {
            runtime_dir,
            exe_dir,
        }
    }
}

impl UpdateHooks for ZondaUpdateHooks {
    fn on_before_handoff(&self, _kind: HandoffKind) {
        stop_local_daemon(self.runtime_dir.as_deref(), self.exe_dir.as_deref());
    }
}

/// Gracefully stops the local `zondad` daemon so running executables and FFmpeg DLLs release
/// OS file locks before an update swap or uninstall.
pub fn stop_local_daemon(runtime_dir: Option<&Path>, exe_dir: Option<&Path>) {
    // 1. Authenticated loopback HTTP shutdown (`POST /v1/shutdown`) with bounded timeout.
    if let Ok(paths) = DaemonPaths::resolve(runtime_dir.map(Path::to_path_buf), None, None)
        && let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
    {
        let dir = paths.runtime_dir;
        rt.block_on(async move {
            let fut = async {
                if let Ok(client) = DaemonConnection::connect_existing(&dir).await {
                    let _ = client.shutdown().await;
                }
            };
            let _ = tokio::time::timeout(DAEMON_SHUTDOWN_TIMEOUT, fut).await;
        });
    }

    // 2. Fallback: invoke sibling `zonda-cli.exe` / `zonda` `daemon stop` if present beside the UI binary.
    stop_daemon_via_cli(runtime_dir, exe_dir);
}

/// Pre-GUI startup dispatch called at the very top of `zonda-ui`'s `main()` while single-threaded:
///
/// 1. `--version` / `-V`: prints `zonda <version> (<channel>)` (and runs Linux stage-warm if asked).
/// 2. Windows `--uninstall [--quiet]`: stops `zondad`, unregisters shortcuts/registry, and cleans up.
/// 3. `--apply-update` (and Linux `--install-linux`/`--uninstall-linux`): runs `rune-update`'s
///    out-of-process supervisor.
/// 4. `rune::handoff::Handoff`: strips Windows PCA shims, moves CWD out of the install folder,
///    and initializes `$RUNE_READY_DIR` readiness signaling.
pub fn early_startup_dispatch() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let banner = version_banner();

    if let Some(first) = args.first().map(String::as_str) {
        if first == "--version" || first == "-V" {
            #[cfg(target_os = "linux")]
            rune::handoff::stage_warm_linux_on_version_if_asked(&banner);
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "{banner}");
            let _ = stdout.flush();
            std::process::exit(0);
        }

        #[cfg(windows)]
        if first == "--uninstall" {
            let quiet = args
                .iter()
                .skip(1)
                .any(|a| a == "--quiet" || a == "--silent" || a == "/S");
            let code = run_windows_uninstall(quiet);
            std::process::exit(code);
        }
    }

    let host_cfg = build_apply_host_config();
    run_if_asked_with(host_cfg);

    rune::handoff::Handoff::new()
        .stage_warm_banner(&banner)
        .init();
}

fn build_apply_host_config() -> ApplyHostConfig<fn() -> Option<PathBuf>> {
    let cfg = ApplyHostConfig::new(default_zonda_data_dir as fn() -> Option<PathBuf>);
    #[cfg(windows)]
    let cfg = cfg.with_windows(|| {
        let mut sup = rune_update::windows::supervisor::SupervisorConfig::default();
        sup.product = Some(zonda_product_spec(build_version(), build_channel()));
        sup
    });
    #[cfg(target_os = "linux")]
    let cfg = cfg.with_linux(|| {
        let trust = build_trust_policy(configured_public_keys().unwrap_or_default(), true)
            .unwrap_or_default();
        let ucfg = build_updater_config(build_version(), build_channel(), trust, None);
        build_linux_update_config(&ucfg)
    });
    cfg
}

/// Builds Zonda's Linux [`rune_update::linux::LinuxUpdateConfig`] aligned with the multi-binary
/// bundle layout (`bin/zonda-ui` GUI, `bin/zondad` daemon, `bin/zonda` CLI) so `package_name`
/// matches the GUI binary without colliding with `zonda` in `excluded_sibling_binaries`.
#[cfg(target_os = "linux")]
pub fn build_linux_update_config(ucfg: &UpdaterConfig) -> rune_update::linux::LinuxUpdateConfig {
    rune_update::linux::LinuxUpdateConfig::from_updater(ucfg)
        .with_package_name(UNIX_EXE_NAME)
        .with_appimage_inner_bin(Some(UNIX_EXE_NAME.to_owned()))
        .with_version_banner_prefix(APP_SLUG)
        .with_url_scheme(APP_SCHEME)
        .with_stage_root_prefix(APP_SLUG)
}

fn default_zonda_data_dir() -> Option<PathBuf> {
    DaemonPaths::resolve(None, None, None)
        .ok()
        .map(|p| p.config_dir)
}

/// Starts the background [`UpdaterService`] when permitted by `rune-update`'s policy, environment
/// toggles, and cryptographic trust configuration.
///
/// Always returns `None` in headless mode (`rune::is_headless()`), when `ZONDA_DISABLE_AUTOUPDATE`
/// is set, or when a release build lacks compiled-in Ed25519 verifying keys.
pub fn start_updater_service(
    headless: bool,
    runtime_dir: Option<PathBuf>,
    config_dir: Option<PathBuf>,
    quit_requester: Option<QuitRequester>,
    waker: Option<Waker>,
) -> Option<UpdaterService> {
    let disable_env = std::env::var("ZONDA_DISABLE_AUTOUPDATE").ok();
    if is_autoupdate_disabled_env(disable_env.as_deref()) {
        return None;
    }

    let feed_override = std::env::var("ZONDA_UPDATE_FEED_URL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let allow_harness = std::env::var("ZONDA_ALLOW_HARNESS_UPDATES").ok();
    let rooted = std::env::var_os("RUNE_DIRS_ROOT").is_some();
    let harness_writes = std::env::args().any(|a| a == "--harness-writes");
    let opt_in = opt_in_active(
        cfg!(debug_assertions),
        false,
        feed_override.as_deref(),
        None,
        allow_harness.as_deref(),
    );
    let decision = decide(StartInputs {
        headless,
        rooted,
        harness_writes,
        opt_in,
    });
    if !decision.allowed() {
        return None;
    }

    let keys = configured_public_keys().ok()?;
    let debug_feed_opt_in = cfg!(debug_assertions) && feed_override.is_some();
    let trust = build_trust_policy(keys, debug_feed_opt_in)?;

    let version = build_version().to_owned();
    let channel = build_channel();
    let resolved_config_dir = config_dir
        .or_else(default_zonda_data_dir)
        .unwrap_or_else(|| std::env::temp_dir().join("zonda-updater"));
    let updates_dir = resolved_config_dir.join("updates");
    let store_path = resolved_config_dir.join(UPDATER_STORE_FILENAME);
    let store: Arc<dyn UpdateStore> = Arc::new(FileUpdateStore::new(store_path));

    let updater_cfg = build_updater_config(&version, channel, trust, Some(updates_dir));
    if updater_cfg.validate().is_err() {
        return None;
    }

    let exe_path = std::env::current_exe().ok()?;
    let exe_dir = exe_path.parent().map(Path::to_path_buf);
    let hooks: Arc<dyn UpdateHooks> = Arc::new(ZondaUpdateHooks::new(runtime_dir, exe_dir));

    let feed: Arc<dyn Feed> = if let Some(url) = feed_override.filter(|_| cfg!(debug_assertions)) {
        Arc::new(StaticJsonFeed::new(url))
    } else {
        let (owner, repo) = github_release_repo();
        Arc::new(GitHubReleasesFeed::latest_download(owner, repo))
    };
    let transport: Arc<dyn Transport> = Arc::new(UreqTransport::new());

    let make_platform = build_make_platform(
        exe_path,
        updater_cfg.clone(),
        feed,
        transport,
        Arc::clone(&store),
        Arc::clone(&hooks),
        debug_feed_opt_in,
    );

    Some(UpdaterService::start(
        &updater_cfg,
        make_platform,
        Some(store),
        Some(hooks),
        quit_requester,
        waker,
    ))
}

fn build_make_platform(
    exe_path: PathBuf,
    config: UpdaterConfig,
    feed: Arc<dyn Feed>,
    transport: Arc<dyn Transport>,
    store: Arc<dyn UpdateStore>,
    hooks: Arc<dyn UpdateHooks>,
    allow_local_override: bool,
) -> MakePlatform {
    Box::new(move || -> Option<Arc<dyn Platform>> {
        #[cfg(windows)]
        {
            let mut opts = rune_update::windows::WindowsOptions::default();
            opts.product = Some(zonda_product_spec(
                &config.current_version,
                config.build_channel,
            ));
            opts.force_owned = allow_local_override;
            rune_update::windows::WindowsPlatform::build(
                &exe_path,
                config,
                feed,
                transport,
                Some(store),
                Some(hooks),
                opts,
            )
            .map(|p| p as Arc<dyn Platform>)
        }

        #[cfg(target_os = "linux")]
        {
            let engine = Arc::new(rune_update::engine::UpdateEngine::new(
                config.clone(),
                feed,
                transport,
                store,
            ));
            let mut linux_cfg = build_linux_update_config(&config);
            linux_cfg.allow_local_channel = allow_local_override;
            rune_update::linux::Linux::with_engine(&exe_path, linux_cfg, engine, hooks)
                .map(|p| Arc::new(p) as Arc<dyn Platform>)
        }

        #[cfg(target_os = "macos")]
        {
            let _ = allow_local_override;
            let engine = Arc::new(rune_update::engine::UpdateEngine::new(
                config.clone(),
                feed,
                transport,
                Arc::clone(&store),
            ));
            rune_update::macos::MacPlatform::from_bundle(
                &exe_path,
                config,
                rune_update::macos::MacUpdateConfig::default(),
                Some(engine),
                store,
                hooks,
            )
            .map(|p| Arc::new(p) as Arc<dyn Platform>)
        }

        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            let _ = (
                exe_path,
                config,
                feed,
                transport,
                store,
                hooks,
                allow_local_override,
            );
            None
        }
    })
}

/// Runs per-user Windows uninstallation registered under `HKCU\...\Uninstall\com.zonda.studio`.
#[cfg(windows)]
fn run_windows_uninstall(quiet: bool) -> i32 {
    use rune_update::win_install;

    let Ok(exe) = std::env::current_exe() else {
        return 1;
    };
    let Some(root) = exe.parent().map(Path::to_path_buf) else {
        return 1;
    };
    let spec = zonda_product_spec(build_version(), build_channel());

    // Refuse to delete arbitrary directories that are neither registered nor have an install receipt.
    let is_registered = win_install::installed_by_setup(&spec, &root);
    let has_receipt = win_install::has_receipt(&spec, &root);
    if !is_registered && !has_receipt {
        if !quiet {
            eprintln!(
                "Refusing to uninstall `{}`: directory is not a registered Zonda installation.",
                root.display()
            );
        }
        return 1;
    }

    // Move CWD out of the install directory so Windows can delete it cleanly.
    rune::handoff::leave_install_folder();

    // Stop `zondad` first so FFmpeg DLLs and daemon executables unlock gracefully.
    stop_local_daemon(None, Some(&root));

    // Close any other running Zonda processes under `root`.
    let _ = win_install::close_for_install(&root, None, Duration::from_secs(5), true);

    // Unregister Start Menu/Desktop shortcuts, Apps & features entry, URL scheme, notifications.
    let _ = win_install::unregister(&spec, &root);

    // Spawn a detached PowerShell cleanup command after this process exits so `Zonda.exe` unlocks
    // before removing the install folder.
    let pid = std::process::id();
    let root_str = root.to_string_lossy().replace('\'', "''");
    let script = format!(
        "for ($i = 0; $i -lt 80; $i++) {{ \
           if (-not (Get-Process -Id {pid} -ErrorAction SilentlyContinue)) {{ break }}; \
           Start-Sleep -Milliseconds 100 \
         }}; \
         Remove-Item -LiteralPath '{root_str}' -Recurse -Force -ErrorAction SilentlyContinue"
    );
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    let _ = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &script,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn();

    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_public_keys_accepts_hex_and_base64_and_deduplicates() {
        let raw_bytes = [0xABu8; 32];
        let hex = "ab".repeat(32);
        // 32 bytes of 0xAB in standard base64 = "q6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6s="
        let b64 = "q6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6s=";
        let parsed = parse_ed25519_public_keys(&format!("{hex}, {b64}")).expect("parse keys");
        assert_eq!(parsed, vec![raw_bytes]);
    }

    #[test]
    fn parse_public_keys_rejects_malformed_inputs() {
        assert!(parse_ed25519_public_keys("not-a-valid-key").is_err());
        assert!(parse_ed25519_public_keys("abcd").is_err());
    }

    #[test]
    fn trust_policy_fails_closed_without_keys_in_release_mode() {
        assert!(build_trust_policy(Vec::new(), false).is_none());
        let debug_policy = build_trust_policy(Vec::new(), true).expect("debug override");
        assert_eq!(debug_policy.signature_mode, SignatureMode::WhenPresent);

        let prod_policy = build_trust_policy(vec![[7u8; 32]], false).expect("prod policy");
        assert_eq!(prod_policy.signature_mode, SignatureMode::Required);
        assert!(prod_policy.enforce_monotonic_sequence);
        assert_eq!(prod_policy.ed25519_public_keys, vec![[7u8; 32]]);
    }

    #[test]
    fn version_banner_and_product_spec_match_rune_update_contract() {
        assert_eq!(
            format_version_banner("0.2.0", BuildChannel::Stable),
            "zonda 0.2.0 (stable)"
        );
        let spec = zonda_product_spec_for_exe("0.2.0", BuildChannel::Stable, WINDOWS_EXE_NAME);
        assert_eq!(spec.name, "Zonda");
        assert_eq!(spec.app_id, "com.zonda.studio");
        assert_eq!(spec.exe, "Zonda.exe");
        assert_eq!(spec.app, "zonda");
        assert_eq!(spec.artifact, "desktop");
        assert!(spec.allowed_existing_exes.contains(&"zondad.exe".to_owned()));
        assert!(spec.allowed_existing_exes.contains(&"zonda-cli.exe".to_owned()));
    }

    #[test]
    fn updater_config_validates_and_excludes_daemon_and_cli_siblings() {
        let trust = build_trust_policy(vec![[3u8; 32]], false).expect("trust");
        let cfg = build_updater_config("0.1.0", BuildChannel::Stable, trust, None);
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.bundle_id, "com.zonda.studio");
        assert!(cfg.excluded_sibling_binaries.iter().any(|s| s == "zondad.exe"));
        assert!(cfg.excluded_sibling_binaries.iter().any(|s| s == "zonda-cli.exe"));
        assert!(!cfg.auto_install_on_ready);
        assert!(cfg.install_on_quit);
    }

    #[test]
    fn autoupdate_disable_env_parsing_is_strict() {
        assert!(is_autoupdate_disabled_env(Some("1")));
        assert!(is_autoupdate_disabled_env(Some("true")));
        assert!(is_autoupdate_disabled_env(Some("YES")));
        assert!(!is_autoupdate_disabled_env(Some("0")));
        assert!(!is_autoupdate_disabled_env(Some("false")));
        assert!(!is_autoupdate_disabled_env(None));
    }

    #[test]
    fn start_updater_service_is_suppressed_in_headless_mode() {
        let svc = start_updater_service(true, None, None, None, None);
        assert!(svc.is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_update_config_matches_zonda_ui_bundle_and_excludes_cli_and_daemon() {
        use rune_update::linux::detect::is_positive_gui_exe;

        let trust = build_trust_policy(vec![[5u8; 32]], false).expect("trust");
        let ucfg = build_updater_config("0.2.0", BuildChannel::Stable, trust, None);
        let lcfg = build_linux_update_config(&ucfg);

        assert_eq!(lcfg.package_name, "zonda-ui");
        assert_eq!(lcfg.appimage_inner_bin.as_deref(), Some("zonda-ui"));
        assert_eq!(lcfg.version_banner_prefix, "zonda");
        assert_eq!(lcfg.wm_class, "com.zonda.studio");
        assert_eq!(lcfg.url_scheme, "zonda");
        assert_eq!(lcfg.stage_root_prefix, "zonda");
        assert!(ucfg.extra_warm_binaries.iter().any(|s| s == "bin/zondad"));
        assert!(ucfg.extra_warm_binaries.iter().any(|s| s == "bin/zonda"));

        let unpacked_gui = Path::new("/home/user/.local/lib/zonda-ui/bin/zonda-ui");
        let unpacked_cli = Path::new("/home/user/.local/lib/zonda-ui/bin/zonda");
        let unpacked_daemon = Path::new("/home/user/.local/lib/zonda-ui/bin/zondad");
        let appimage_gui = Path::new("/tmp/.mount_ZondaXXXXXX/usr/bin/zonda-ui");

        assert!(is_positive_gui_exe(unpacked_gui, Some(unpacked_gui), &lcfg));
        assert!(is_positive_gui_exe(appimage_gui, None, &lcfg));
        assert!(!is_positive_gui_exe(unpacked_cli, Some(unpacked_gui), &lcfg));
        assert!(!is_positive_gui_exe(
            unpacked_daemon,
            Some(unpacked_gui),
            &lcfg
        ));
    }
}

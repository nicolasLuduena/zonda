use std::fs;
use std::path::PathBuf;
use std::process::Command;

use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::updater::{build_channel, build_version, format_version_banner};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

#[test]
fn zonda_ui_version_flag_prints_rune_update_banner_and_exits_cleanly() {
    let bin = env!("CARGO_BIN_EXE_zonda-ui");
    let out = Command::new(bin)
        .arg("--version")
        .output()
        .expect("run zonda-ui --version");
    assert!(
        out.status.success(),
        "zonda-ui --version failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let expected = format_version_banner(build_version(), build_channel());
    assert_eq!(stdout.trim(), expected);
}

#[test]
fn zonda_setup_version_and_help_flags_succeed() {
    let bin = env!("CARGO_BIN_EXE_zonda-setup");
    let out = Command::new(bin)
        .arg("--version")
        .output()
        .expect("run zonda-setup --version");
    assert!(
        out.status.success(),
        "zonda-setup --version failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.trim().starts_with("zonda-setup "),
        "unexpected zonda-setup --version output: {stdout}"
    );

    let help = Command::new(bin)
        .arg("--help")
        .output()
        .expect("run zonda-setup --help");
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--payload"));
    assert!(help_text.contains("--dir"));
}

#[test]
fn updater_fluent_keys_resolve_in_all_bundled_locales() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled locales");
    let simple_keys = [
        "updater-installing-label",
        "updater-error-button",
        "updater-export-in-progress",
    ];
    let version_keys = [
        "updater-ready-button",
        "updater-ready-tooltip",
        "updater-downloading-label",
        "updater-download-required-button",
        "updater-download-required-tooltip",
        "updater-installed-label",
    ];

    for locale in ["en", "es"] {
        catalog.set_locale(locale).expect("switch locale");
        for key in simple_keys {
            let text = catalog.lookup(key);
            assert!(
                !text.is_empty() && text != key,
                "missing Fluent key `{key}` in locale `{locale}`"
            );
        }
        let mut ver_args = FluentArgs::new();
        ver_args.set("version", "0.2.0");
        for key in version_keys {
            let text = catalog.lookup_args(key, &ver_args);
            assert!(
                text.contains("0.2.0") && text != key,
                "key `{key}` in `{locale}` did not format version: `{text}`"
            );
        }

        let mut prog_args = FluentArgs::new();
        prog_args.set("version", "0.2.0");
        prog_args.set("percent", 42);
        let prog = catalog.lookup_args("updater-downloading-progress", &prog_args);
        assert!(prog.contains("0.2.0") && prog.contains("42"));

        let mut err_args = FluentArgs::new();
        err_args.set("reason", "network timeout");
        let err = catalog.lookup_args("updater-error-tooltip", &err_args);
        assert!(err.contains("network timeout"));
    }
}

#[test]
fn release_bundle_workflow_builds_windows_and_linux_targets_with_icons() {
    let root = repo_root();
    assert!(
        !root.join("packaging/windows/zonda.iss").exists(),
        "legacy Inno Setup script must be removed after migrating to rune-update installer"
    );
    assert!(
        !root.join(".github/workflows/windows-bundle.yml").exists(),
        "legacy windows-bundle.yml must be replaced by unified release-bundle.yml"
    );

    let workflow = fs::read_to_string(root.join(".github/workflows/release-bundle.yml"))
        .expect("read release-bundle.yml");
    for forbidden in ["ISCC.exe", "innosetup", "zonda.iss"] {
        assert!(
            !workflow.contains(forbidden),
            "release-bundle.yml must not reference legacy Inno Setup token `{forbidden}`"
        );
    }
    for required in [
        "zonda-pack",
        "zonda-setup",
        "ZONDA_SETUP_PAYLOAD",
        "latest.json",
        "windows-x64-zst",
        "windows-x64-setup",
        "linux-x64-zst",
        "linux-x64-appimage",
        "install-linux.sh",
        "build-appimage.sh",
        "stage-bundle.sh",
        "ZONDA_UPDATE_PUBLIC_KEYS",
        "ZONDA_UPDATE_SIGNING_KEY",
    ] {
        assert!(
            workflow.contains(required),
            "release-bundle.yml must include rune-update token `{required}`"
        );
    }

    // Verify Linux packaging assets and all FreeDesktop hicolor icon sizes are committed.
    assert!(root.join("packaging/icons/zonda.svg").is_file());
    assert!(root.join("packaging/linux/com.zonda.studio.desktop").is_file());
    assert!(root.join("packaging/linux/stage-bundle.sh").is_file());
    assert!(root.join("packaging/linux/build-appimage.sh").is_file());
    assert!(root.join("packaging/linux/install.sh").is_file());
    for size in [16, 22, 24, 32, 48, 64, 128, 256, 512] {
        let icon = root.join(format!(
            "packaging/icons/hicolor/{size}x{size}/apps/zonda-ui.png"
        ));
        assert!(
            icon.is_file(),
            "missing Linux hicolor app icon: {}",
            icon.display()
        );
    }
}

#[cfg(feature = "packaging")]
#[test]
fn zonda_pack_and_zonda_setup_roundtrip_pack_sign_delta_and_unpack() {
    use rune_update::delta::apply_patch;
    use rune_update::engine::UpdateEngine;
    use rune_update::feed::{Feed, FeedOutcome, StaticJsonFeed};
    use rune_update::model::{BuildChannel, InstallKind, TargetArch, TargetOs, TargetPlatform};
    use rune_update::store::MemoryUpdateStore;
    use rune_update::transport::{HttpRequest, HttpResponse, Transport, TransportError};
    use std::collections::HashMap;
    use std::io::Cursor;
    use std::sync::Arc;
    use zonda_ui::updater::{
        build_trust_policy, build_updater_config, parse_ed25519_public_keys,
    };

    struct StaticTransport {
        responses: HashMap<String, Vec<u8>>,
    }

    impl Transport for StaticTransport {
        fn get(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
            let body = self
                .responses
                .get(&req.url)
                .ok_or_else(|| TransportError::Network(format!("404: {}", req.url)))?;
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: Box::new(Cursor::new(body.clone())),
            })
        }
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let v1_dir = tmp.path().join("v1");
    let v2_dir = tmp.path().join("v2");
    fs::create_dir_all(&v1_dir).expect("mkdir v1");
    fs::create_dir_all(&v2_dir).expect("mkdir v2");

    // Shared unchanged pseudo-random payload simulating an incompressible FFmpeg DLL + changed binary.
    let mut shared_dll = vec![0u8; 64 * 1024];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    for byte in &mut shared_dll {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *byte = (state >> 56) as u8;
    }
    fs::write(v1_dir.join("avcodec-63.dll"), &shared_dll).expect("write v1 dll");
    fs::write(v2_dir.join("avcodec-63.dll"), &shared_dll).expect("write v2 dll");
    fs::write(v1_dir.join("Zonda.exe"), b"zonda-binary-v0.1.0").expect("write v1 exe");
    fs::write(v2_dir.join("Zonda.exe"), b"zonda-binary-v0.2.0-updated").expect("write v2 exe");

    let pack_bin = env!("CARGO_BIN_EXE_zonda-pack");
    let setup_bin = env!("CARGO_BIN_EXE_zonda-setup");

    // 1. Keygen
    let seed_file = tmp.path().join("signing.seed");
    let keygen = Command::new(pack_bin)
        .args(["keygen", "--out"])
        .arg(&seed_file)
        .output()
        .expect("run zonda-pack keygen");
    assert!(
        keygen.status.success(),
        "keygen failed: {}",
        String::from_utf8_lossy(&keygen.stderr)
    );
    let keygen_out = String::from_utf8_lossy(&keygen.stdout);
    let pub_hex = keygen_out
        .lines()
        .find_map(|l| l.strip_prefix("public_key_hex: "))
        .expect("public_key_hex line")
        .trim()
        .to_owned();
    let pub_keys = parse_ed25519_public_keys(&pub_hex).expect("parse generated public key");

    // 2. Pack v1 and v2 into deterministic .tar.zst bundles
    let v1_zst = tmp.path().join("zonda-0.1.0-windows-x64.tar.zst");
    let v2_zst = tmp.path().join("zonda-0.2.0-windows-x64.tar.zst");
    let pack1 = Command::new(pack_bin)
        .args(["pack-dir"])
        .arg(&v1_dir)
        .arg(&v1_zst)
        .args(["--level", "3"])
        .output()
        .expect("pack v1");
    assert!(pack1.status.success());
    let pack2 = Command::new(pack_bin)
        .args(["pack-dir"])
        .arg(&v2_dir)
        .arg(&v2_zst)
        .args(["--level", "3"])
        .output()
        .expect("pack v2");
    assert!(pack2.status.success());

    let v1_sha = String::from_utf8_lossy(&pack1.stdout)
        .split("sha256=")
        .nth(1)
        .expect("v1 sha256")
        .trim()
        .to_owned();

    // 3. Generate and verify an rnpatch-v1 delta patch from v1 -> v2
    let patch_file = tmp.path().join("v1-to-v2.rnpatch");
    let delta_out = Command::new(pack_bin)
        .args(["delta"])
        .arg(&v1_dir)
        .arg(&v2_dir)
        .arg(&patch_file)
        .args(["--level", "3"])
        .output()
        .expect("run zonda-pack delta");
    assert!(
        delta_out.status.success(),
        "delta failed: {}",
        String::from_utf8_lossy(&delta_out.stderr)
    );
    let patched_dir = tmp.path().join("patched");
    let apply_stats =
        apply_patch(&v1_dir, &patch_file, &patched_dir, None, None, None).expect("apply patch");
    assert_eq!(apply_stats.copied_files, 1, "unchanged DLL should be copied");
    assert_eq!(
        fs::read(patched_dir.join("Zonda.exe")).expect("read patched exe"),
        b"zonda-binary-v0.2.0-updated"
    );

    // 4. Build Ed25519-signed multi-platform latest.json manifest (Windows + Linux targets)
    //    and verify all targets through rune-update's StaticJsonFeed.
    let fake_appimage = tmp.path().join("Zonda-0.2.0-x86_64.AppImage");
    fs::write(&fake_appimage, b"\x7fELFappimage-test-payload").expect("write fake appimage");
    let manifest_path = tmp.path().join("latest.json");
    let target_arg = format!(
        "windows-x64-zst={}@zonda-0.2.0-windows-x64.tar.zst",
        v2_zst.display()
    );
    let linux_zst_arg = format!(
        "linux-x64-zst={}@zonda-0.2.0-linux-x64.tar.zst",
        v2_zst.display()
    );
    let linux_appimage_arg = format!(
        "linux-x64-appimage={}@Zonda-0.2.0-x86_64.AppImage",
        fake_appimage.display()
    );
    let patch_arg = format!(
        "windows-x64-zst:{v1_sha}={}@v1-to-v2.rnpatch",
        patch_file.display()
    );
    let manifest_out = Command::new(pack_bin)
        .args([
            "manifest",
            "--version",
            "0.2.0",
            "--channel",
            "stable",
            "--sequence",
            "42",
            "--target",
            &target_arg,
            "--target",
            &linux_zst_arg,
            "--target",
            &linux_appimage_arg,
            "--patch",
            &patch_arg,
            "--key-file",
        ])
        .arg(&seed_file)
        .args(["-o"])
        .arg(&manifest_path)
        .output()
        .expect("run zonda-pack manifest");
    assert!(
        manifest_out.status.success(),
        "manifest failed: {}",
        String::from_utf8_lossy(&manifest_out.stderr)
    );

    let manifest_bytes = fs::read(&manifest_path).expect("read manifest");
    let manifest_url = "https://releases.zonda.test/latest.json";
    let mut responses = HashMap::new();
    responses.insert(manifest_url.to_owned(), manifest_bytes);
    let transport: Arc<dyn Transport> = Arc::new(StaticTransport { responses });
    let feed: Arc<dyn Feed> = Arc::new(StaticJsonFeed::new(manifest_url));
    let trust = build_trust_policy(pub_keys.clone(), false).expect("trust policy");
    let updater_cfg = build_updater_config("0.1.0", BuildChannel::Stable, trust, None);
    let store = Arc::new(MemoryUpdateStore::default());
    let engine = UpdateEngine::new(
        updater_cfg,
        Arc::clone(&feed),
        Arc::clone(&transport),
        store,
    );
    let platform = TargetPlatform {
        os: TargetOs::Windows,
        arch: TargetArch::X86_64,
        install: InstallKind::WindowsBundle,
    };
    let outcome = engine
        .check_feed(platform, &["windows-x64-zst"])
        .expect("verify signed manifest via UpdateEngine");
    match outcome {
        FeedOutcome::Available(cand) => {
            assert_eq!(cand.offer.version, "0.2.0");
            assert_eq!(cand.offer.sequence, Some(42));
            assert_eq!(
                cand.offer.payload.as_ref().expect("payload").deltas.len(),
                1
            );
        }
        other => panic!("expected verified FeedOutcome::Available, got {other:?}"),
    }

    let linux_unpacked_engine = UpdateEngine::new(
        build_updater_config(
            "0.1.0",
            BuildChannel::Stable,
            build_trust_policy(pub_keys.clone(), false).expect("trust policy"),
            None,
        ),
        Arc::clone(&feed),
        Arc::clone(&transport),
        Arc::new(MemoryUpdateStore::default()),
    );
    let linux_unpacked = TargetPlatform {
        os: TargetOs::Linux,
        arch: TargetArch::X86_64,
        install: InstallKind::Linux(rune_update::model::LinuxPkgKind::Unpacked),
    };
    match linux_unpacked_engine
        .check_feed(linux_unpacked, &["linux-x64-zst"])
        .expect("verify signed linux-x64-zst target")
    {
        FeedOutcome::Available(cand) => {
            assert_eq!(cand.offer.version, "0.2.0");
            assert_eq!(
                cand.offer.payload.as_ref().expect("linux zst").format,
                rune_update::model::PayloadFormat::TarZst
            );
        }
        other => panic!("expected linux-x64-zst FeedOutcome::Available, got {other:?}"),
    }

    let linux_appimage_engine = UpdateEngine::new(
        build_updater_config(
            "0.1.0",
            BuildChannel::Stable,
            build_trust_policy(pub_keys, false).expect("trust policy"),
            None,
        ),
        Arc::clone(&feed),
        Arc::clone(&transport),
        Arc::new(MemoryUpdateStore::default()),
    );
    let linux_appimage = TargetPlatform {
        os: TargetOs::Linux,
        arch: TargetArch::X86_64,
        install: InstallKind::Linux(rune_update::model::LinuxPkgKind::AppImage),
    };
    match linux_appimage_engine
        .check_feed(linux_appimage, &["linux-x64-appimage"])
        .expect("verify signed linux-x64-appimage target")
    {
        FeedOutcome::Available(cand) => {
            assert_eq!(cand.offer.version, "0.2.0");
            assert_eq!(
                cand.offer.payload.as_ref().expect("linux appimage").format,
                rune_update::model::PayloadFormat::AppImage
            );
        }
        other => panic!("expected linux-x64-appimage FeedOutcome::Available, got {other:?}"),
    }

    // 5. Verify zonda-setup unpacks the .tar.zst payload cleanly
    let install_dest = tmp.path().join("installed");
    let setup_out = Command::new(setup_bin)
        .args(["--payload"])
        .arg(&v2_zst)
        .args(["--dir"])
        .arg(&install_dest)
        .args(["--no-launch", "--quiet"])
        .output()
        .expect("run zonda-setup");
    assert!(
        setup_out.status.success(),
        "zonda-setup failed: {}",
        String::from_utf8_lossy(&setup_out.stderr)
    );
    assert_eq!(
        fs::read(install_dest.join("Zonda.exe")).expect("read installed exe"),
        b"zonda-binary-v0.2.0-updated"
    );
    assert_eq!(
        fs::read(install_dest.join("avcodec-63.dll")).expect("read installed dll"),
        shared_dll
    );
}

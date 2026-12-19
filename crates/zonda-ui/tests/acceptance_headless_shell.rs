use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{PROJECT_FILE_NAME, init_project_in_dir};
use zonda_ui::daemon::DaemonConnection;

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_bin(package: &str, bin_name: &str) -> PathBuf {
    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_string()
    };
    let current = std::env::current_exe().expect("current_exe");
    let target_profile = current
        .parent()
        .and_then(|p| {
            if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                p.parent()
            } else {
                Some(p)
            }
        })
        .expect("target profile dir");
    let candidate = target_profile.join(&exe_name);
    if candidate.is_file() {
        return candidate;
    }

    let root = repo_root();
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(&root);
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build workspace binary");
    assert!(
        out.status.success(),
        "building {bin_name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        candidate.is_file(),
        "expected built binary at {}",
        candidate.display()
    );
    candidate
}

fn collect_tree_keys(node: &Value, keys: &mut Vec<String>) {
    if let Some(k) = node.get("key").and_then(Value::as_str) {
        keys.push(k.to_string());
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            collect_tree_keys(child, keys);
        }
    }
    if let Some(elements) = node.get("elements").and_then(Value::as_array) {
        for el in elements {
            collect_tree_keys(el, keys);
        }
    }
    if let Some(root) = node.get("root") {
        collect_tree_keys(root, keys);
    }
    if let Some(tree) = node.get("tree") {
        collect_tree_keys(tree, keys);
    }
}

fn collect_tree_strings(node: &Value, texts: &mut Vec<String>) {
    match node {
        Value::String(s) => texts.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                collect_tree_strings(item, texts);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(k.as_str(), "text" | "label" | "value" | "name")
                    && let Some(s) = v.as_str()
                {
                    texts.push(s.to_string());
                } else {
                    collect_tree_strings(v, texts);
                }
            }
        }
        _ => {}
    }
}

fn image_contains_rgb_near(img: &image::DynamicImage, target: [u8; 3], tol: u8) -> bool {
    let rgba = img.to_rgba8();
    rgba.pixels().any(|px| {
        px[3] > 200
            && px[0].abs_diff(target[0]) <= tol
            && px[1].abs_diff(target[1]) <= tol
            && px[2].abs_diff(target[2]) <= tol
    })
}

fn compute_psnr_and_max_delta(a: &image::DynamicImage, b: &image::DynamicImage) -> (f64, u8) {
    assert_eq!(
        a.dimensions(),
        b.dimensions(),
        "snapshot dimensions must match golden"
    );
    let a_rgba = a.to_rgba8();
    let b_rgba = b.to_rgba8();
    let mut max_delta: u8 = 0;
    let mut sum_sq: f64 = 0.0;
    let total_channels = (a_rgba.width() as f64) * (a_rgba.height() as f64) * 4.0;

    for (pa, pb) in a_rgba.pixels().zip(b_rgba.pixels()) {
        for c in 0..4 {
            let d = pa[c].abs_diff(pb[c]);
            if d > max_delta {
                max_delta = d;
            }
            sum_sq += f64::from(d) * f64::from(d);
        }
    }

    if sum_sq == 0.0 {
        return (f64::INFINITY, 0);
    }
    let mse = sum_sq / total_channels;
    let psnr = 10.0 * ((255.0_f64 * 255.0_f64) / mse).log10();
    (psnr, max_delta)
}

fn parse_over_budget_frames(stderr: &str) -> Option<(usize, usize)> {
    for line in stderr.lines() {
        if let Some(rest) = line.split("over budget ").nth(1) {
            let mut parts = rest.split_whitespace();
            let over: usize = parts.next()?.parse().ok()?;
            let _of = parts.next()?;
            let total: usize = parts.next()?.parse().ok()?;
            return Some((over, total));
        }
    }
    None
}

fn should_enforce_120hz_frame_budget() -> bool {
    let skip_gate = std::env::var("ZONDA_SKIP_FRAME_BUDGET_GATE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let is_ci_tier = std::env::var("ZONDA_UI_HEADLESS_TIER")
        .map(|v| v.eq_ignore_ascii_case("ci"))
        .unwrap_or(false);
    // Only gate on 0 frames > 8.33 ms in optimized/local hardware tier (not debug builds or ci/lavapipe).
    !skip_gate && !is_ci_tier && !cfg!(debug_assertions)
}

fn shutdown_test_daemon(runtime_dir: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for cleanup");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

#[test]
fn headless_rune_shell_en_es_goldens_auto_spawn_and_switcher_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let external_dir = tmp.path().join("external").join("ClientSpot");
    init_project_in_dir(&external_dir, "Client Spot", "2026-12-15T00:00:00Z")
        .expect("init external project");

    // --- Step 1: Launch headless `en` with NO pre-started daemon (tests auto-spawn + Direction C + golden) ---
    let en_snap = tmp.path().join("shell_en.png");
    let en_tree_path = tmp.path().join("shell_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            en_snap.to_str().expect("en snap str"),
            "--tree",
            en_tree_path.to_str().expect("en tree str"),
            "--fps",
            "120",
            "--at",
            "0.2",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui headless en");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui headless en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    // Verify zondad was auto-spawned with 0600 discovery file
    let discovery_path = runtime_dir.join("daemon.json");
    assert!(
        discovery_path.is_file(),
        "zonda-ui launch must auto-spawn zondad and publish daemon.json"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&discovery_path)
            .expect("stat daemon.json")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "auto-spawned daemon.json must be 0600");
    }

    // Verify `warnings == []` and expected element keys + English copy
    let en_tree: Value =
        serde_json::from_str(&fs::read_to_string(&en_tree_path).expect("read en tree"))
            .expect("parse en tree json");
    assert_eq!(
        en_tree["warnings"],
        Value::Array(vec![]),
        "headless en tree must have zero warnings, got: {}",
        en_tree["warnings"]
    );
    let mut en_keys = Vec::new();
    collect_tree_keys(&en_tree, &mut en_keys);
    for expected_key in [
        "projects-switcher-trigger",
        "locale-switcher",
        "locale-btn-en",
        "locale-btn-es",
        "daemon-status-chip",
        "projects-switcher-panel",
        "btn-new-project",
        "btn-open-folder",
        "recent-projects-list",
    ] {
        assert!(
            en_keys.iter().any(|k| k == expected_key),
            "expected key `{expected_key}` in en tree, found keys: {en_keys:?}"
        );
    }

    let mut en_texts = Vec::new();
    collect_tree_strings(&en_tree, &mut en_texts);
    assert!(
        en_texts.iter().any(|t| t.contains("New Project")),
        "en tree must render localized English New Project button, got: {en_texts:?}"
    );
    assert!(
        en_texts.iter().any(|t| t.contains("Open Folder")),
        "en tree must render localized English Open Folder button"
    );
    assert!(
        en_texts.iter().any(|t| t.contains("Connected")),
        "en tree must render Connected daemon status chip"
    );

    // Verify Direction C palette pixels (#131112, #1B1819, #E7A43B)
    let en_img = image::open(&en_snap).expect("open en snap png");
    assert!(
        image_contains_rgb_near(&en_img, [0x13, 0x11, 0x12], 4),
        "rendered shell must include warm ink canvas #131112"
    );
    assert!(
        image_contains_rgb_near(&en_img, [0x1B, 0x18, 0x19], 4),
        "rendered shell must include warm ink surface #1B1819"
    );
    assert!(
        image_contains_rgb_near(&en_img, [0xE7, 0xA4, 0x3B], 6),
        "rendered shell must include amber accent #E7A43B"
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&en_stderr)
            .expect("expected Rune frame-budget summary in stderr");
        assert!(total > 0, "expected rendered steady frames");
        assert_eq!(
            over, 0,
            "local reference hardware tier must have 0 frames over 8.33 ms at 120fps:\n{en_stderr}"
        );
    }

    // --- Step 2: Live en -> es locale switch via `--script` ---
    let switch_es_script = tmp.path().join("switch_es.json");
    fs::write(
        &switch_es_script,
        r#"[{"t": 0.06, "type": "tap", "key": "locale-btn-es"}]"#,
    )
    .expect("write switch_es script");

    let es_snap = tmp.path().join("shell_es.png");
    let es_tree_path = tmp.path().join("shell_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            switch_es_script.to_str().expect("script str"),
            "--snap",
            es_snap.to_str().expect("es snap str"),
            "--tree",
            es_tree_path.to_str().expect("es tree str"),
            "--fps",
            "120",
            "--at",
            "0.25",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui headless es switch");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui headless es switch failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree: Value =
        serde_json::from_str(&fs::read_to_string(&es_tree_path).expect("read es tree"))
            .expect("parse es tree json");
    assert_eq!(
        es_tree["warnings"],
        Value::Array(vec![]),
        "headless es tree must have zero warnings, got: {}",
        es_tree["warnings"]
    );
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    assert!(
        es_texts.iter().any(|t| t.contains("Nuevo proyecto")),
        "live locale switch to es must update New Project label, got: {es_texts:?}"
    );
    assert!(
        es_texts.iter().any(|t| t.contains("Abrir carpeta")),
        "live locale switch to es must update Open Folder label"
    );
    assert!(
        es_texts.iter().any(|t| t.contains("Conectado")),
        "live locale switch to es must update status chip label"
    );

    let es_img = image::open(&es_snap).expect("open es snap png");
    let (_en_es_psnr, en_es_delta) = compute_psnr_and_max_delta(&en_img, &es_img);
    assert!(
        en_es_delta > 0,
        "en and es snapshots must visually differ after live locale switch"
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&es_stderr)
            .expect("expected Rune frame-budget summary in es stderr");
        assert!(total > 0, "expected rendered steady frames");
        assert_eq!(
            over, 0,
            "local reference hardware tier must have 0 frames over 8.33 ms on es switch:\n{es_stderr}"
        );
    }

    // Verify snapshot goldens exist and match within verification.md cross-adapter tolerance
    let update_goldens = std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let en_golden_path = root
        .join("tests")
        .join("snapshots")
        .join("u2a_chat_first_en_golden.png");
    let es_golden_path = root
        .join("tests")
        .join("snapshots")
        .join("u2a_chat_first_es_golden.png");
    if update_goldens {
        fs::copy(&en_snap, &en_golden_path).expect("write en golden");
        fs::copy(&es_snap, &es_golden_path).expect("write es golden");
    }
    assert!(
        en_golden_path.is_file(),
        "missing English snapshot golden at {}",
        en_golden_path.display()
    );
    assert!(
        es_golden_path.is_file(),
        "missing Spanish snapshot golden at {}",
        es_golden_path.display()
    );

    let en_golden = image::open(&en_golden_path).expect("open en golden");
    let (en_psnr, en_max_delta) = compute_psnr_and_max_delta(&en_img, &en_golden);
    assert!(
        en_max_delta <= 2 || en_psnr >= 45.0,
        "en snapshot drifted from golden: max_delta={en_max_delta}, psnr={en_psnr:.2} dB"
    );

    let es_golden = image::open(&es_golden_path).expect("open es golden");
    let (es_psnr, es_max_delta) = compute_psnr_and_max_delta(&es_img, &es_golden);
    assert!(
        es_max_delta <= 2 || es_psnr >= 45.0,
        "es snapshot drifted from golden: max_delta={es_max_delta}, psnr={es_psnr:.2} dB"
    );

    // --- Step 3: Scripted Projects Switcher E2E (New Project -> Open Folder -> Switch Recent) ---
    let switcher_script = tmp.path().join("switcher_e2e.json");
    fs::write(
        &switcher_script,
        r#"[
            {"t": 0.05, "type": "tap", "key": "btn-new-project"},
            {"t": 0.14, "type": "tap", "key": "btn-open-folder"},
            {"t": 0.24, "type": "tap", "key": "recent-project-1"}
        ]"#,
    )
    .expect("write switcher script");

    let switcher_tree_path = tmp.path().join("switcher_tree.json");
    let sw_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            switcher_script.to_str().expect("switcher script str"),
            "--tree",
            switcher_tree_path.to_str().expect("switcher tree str"),
            "--fps",
            "120",
            "--at",
            "0.4",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--locale",
            "en",
            "--new-project-name",
            "Alpha Cut",
            "--open-folder-path",
            external_dir.to_str().expect("external dir str"),
        ])
        .output()
        .expect("run zonda-ui switcher e2e");
    assert!(
        sw_out.status.success(),
        "zonda-ui switcher e2e failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&sw_out.stdout),
        String::from_utf8_lossy(&sw_out.stderr)
    );

    let sw_tree: Value =
        serde_json::from_str(&fs::read_to_string(&switcher_tree_path).expect("read sw tree"))
            .expect("parse sw tree json");
    assert_eq!(
        sw_tree["warnings"],
        Value::Array(vec![]),
        "switcher e2e tree must have zero warnings, got: {}",
        sw_tree["warnings"]
    );
    let mut sw_texts = Vec::new();
    collect_tree_strings(&sw_tree, &mut sw_texts);
    assert!(
        sw_texts.iter().any(|t| t.contains("Alpha Cut")),
        "switcher e2e must create and switch back to Alpha Cut, got: {sw_texts:?}"
    );
    assert!(
        sw_texts.iter().any(|t| t.contains("Client Spot")),
        "switcher e2e must list opened external folder Client Spot in recents, got: {sw_texts:?}"
    );

    // Verify Alpha Cut was persisted on disk under projects_dir
    let created_on_disk = fs::read_dir(&projects_dir)
        .expect("read projects_dir")
        .filter_map(Result::ok)
        .any(|e| e.path().join(PROJECT_FILE_NAME).is_file());
    assert!(
        created_on_disk,
        "1-click New Project must persist zonda.json under projects_dir"
    );

    shutdown_test_daemon(&runtime_dir);
}

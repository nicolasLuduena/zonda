use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::load_project_dir;
use zonda_proto::{Command as DocCommand, Transaction};
use zonda_ui::daemon::{DaemonConnection, DaemonPaths};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_bin(package: &str, bin_name: &str) -> PathBuf {
    if bin_name == "zondad"
        && let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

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

    let is_ci_prebuilt = std::env::var("ZONDA_UI_HEADLESS_TIER")
        .map(|v| v.eq_ignore_ascii_case("ci"))
        .unwrap_or(false)
        && candidate.is_file();
    if is_ci_prebuilt {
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
    !skip_gate && !is_ci_tier && !cfg!(debug_assertions)
}

/// Helper that spawns `zondad` and commits one undoable `RenameProject` transaction via the CLI
/// binary so `zonda-ui` boots on a real Project with `can_undo = true` (Rev 1, `"Edited Cut"`).
fn prepare_undoable_project(
    zondad_bin: &Path,
    zonda_cli_bin: &Path,
    runtime_dir: &Path,
    config_dir: &Path,
    projects_dir: &Path,
) -> PathBuf {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");

    let project_dir = rt.block_on(async {
        let paths = DaemonPaths {
            runtime_dir: runtime_dir.to_path_buf(),
            config_dir: config_dir.to_path_buf(),
            projects_dir: projects_dir.to_path_buf(),
            daemon_bin_override: Some(zondad_bin.to_path_buf()),
        };
        let conn = DaemonConnection::connect_or_spawn(&paths)
            .await
            .expect("spawn zondad");
        let created = conn
            .new_project("Initial Cut", None, Some(config_dir), Some(projects_dir))
            .await
            .expect("create initial project");
        PathBuf::from(created.project_dir)
    });

    // Apply a RestoreDocument transaction through `zonda tx apply` changing the Project title
    // from "Initial Cut" to "Edited Cut" so Undo is enabled in zondad and observable in the UI.
    let (_, mut edited_doc) = load_project_dir(&project_dir).expect("load initial project");
    edited_doc.title = "Edited Cut".to_string();
    let tx = Transaction::new(
        "rename-to-edited",
        vec![DocCommand::RestoreDocument {
            document: Box::new(edited_doc),
            copy_docs: std::collections::BTreeMap::new(),
        }],
    )
    .expect("construct valid tx");
    let tx_json = serde_json::to_string(&tx).expect("serialize tx");
    let tx_file = runtime_dir.join("rename_tx.json");
    fs::write(&tx_file, tx_json).expect("write tx file");

    let out = Command::new(zonda_cli_bin)
        .env("ZONDA_DAEMON_BIN", zondad_bin)
        .env("ZONDA_RUNTIME_DIR", runtime_dir)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .args([
            "tx",
            "apply",
            "--project",
            project_dir.to_str().expect("proj str"),
            "--file",
            tx_file.to_str().expect("tx file str"),
        ])
        .output()
        .expect("run zonda tx apply");
    assert!(
        out.status.success(),
        "zonda tx apply failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    project_dir
}

fn shutdown_test_daemon(runtime_dir: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

#[test]
fn headless_command_palette_open_filter_undo_locale_escape_and_goldens() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let zonda_cli_bin = ensure_bin("zonda", "zonda");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    fs::create_dir_all(&runtime_dir).expect("mkdir runtime");

    // --- Step 1: Open Command Palette (en) via Ctrl+Shift+P / Cmd+Shift+P and check golden + tree ---
    let open_script = tmp.path().join("open_palette.json");
    fs::write(
        &open_script,
        r#"[{"t": 0.05, "type": "key", "name": "p", "cmd": true, "shift": true}]"#,
    )
    .expect("write open script");

    let en_snap = tmp.path().join("palette_open_en.png");
    let en_tree_path = tmp.path().join("palette_open_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_script.to_str().expect("open script str"),
            "--snap",
            en_snap.to_str().expect("en snap str"),
            "--tree",
            en_tree_path.to_str().expect("en tree str"),
            "--fps",
            "120",
            "--at",
            "0.22",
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
        .expect("run zonda-ui open palette en");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui open palette en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    let en_tree: Value =
        serde_json::from_str(&fs::read_to_string(&en_tree_path).expect("read en tree"))
            .expect("parse en tree");
    assert_eq!(
        en_tree["warnings"],
        Value::Array(vec![]),
        "palette open en tree must have zero warnings, got: {}",
        en_tree["warnings"]
    );
    let mut en_keys = Vec::new();
    collect_tree_keys(&en_tree, &mut en_keys);
    for expected_key in [
        "command-palette-backdrop",
        "command-palette-dialog",
        "command-palette-input",
        "command-palette-results",
        "command-palette-footer",
        "palette-item-0",
    ] {
        assert!(
            en_keys.iter().any(|k| k == expected_key),
            "expected key `{expected_key}` in open palette tree, found: {en_keys:?}"
        );
    }

    let en_img = image::open(&en_snap).expect("open palette en snap");
    let update_goldens = std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let en_golden_path = root
        .join("tests")
        .join("snapshots")
        .join("u2b_palette_open_en_golden.png");
    if update_goldens {
        fs::copy(&en_snap, &en_golden_path).expect("write palette en golden");
    }
    assert!(
        en_golden_path.is_file(),
        "missing Command Palette en snapshot golden at {}",
        en_golden_path.display()
    );
    let en_golden = image::open(&en_golden_path).expect("open en golden");
    let (en_psnr, en_max_delta) = compute_psnr_and_max_delta(&en_img, &en_golden);
    assert!(
        en_max_delta <= 2 || en_psnr >= 45.0,
        "palette en snapshot drifted from golden: max_delta={en_max_delta}, psnr={en_psnr:.2} dB"
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) =
            parse_over_budget_frames(&en_stderr).expect("expected Rune frame-budget summary");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "local tier must have 0 frames over 8.33 ms opening palette (en):\n{en_stderr}"
        );
    }

    // --- Step 2: Open palette in Spanish via Ctrl+Shift+P + fuzzy filter + Enter locale switch, then reopen ---
    let locale_script = tmp.path().join("locale_via_palette.json");
    fs::write(
        &locale_script,
        r#"[
            {"t": 0.05, "type": "key", "name": "p", "cmd": true, "shift": true},
            {"t": 0.12, "type": "type", "text": "espa", "every": 0.015},
            {"t": 0.24, "type": "key", "name": "Enter"},
            {"t": 0.30, "type": "key", "name": "p", "cmd": true, "shift": true}
        ]"#,
    )
    .expect("write locale script");

    let es_snap = tmp.path().join("palette_open_es.png");
    let es_tree_path = tmp.path().join("palette_open_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            locale_script.to_str().expect("locale script str"),
            "--snap",
            es_snap.to_str().expect("es snap str"),
            "--tree",
            es_tree_path.to_str().expect("es tree str"),
            "--fps",
            "120",
            "--at",
            "0.42",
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
        .expect("run zonda-ui locale switch via palette");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui locale switch via palette failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree: Value =
        serde_json::from_str(&fs::read_to_string(&es_tree_path).expect("read es tree"))
            .expect("parse es tree");
    assert_eq!(
        es_tree["warnings"],
        Value::Array(vec![]),
        "palette open es tree must have zero warnings, got: {}",
        es_tree["warnings"]
    );
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    assert!(
        es_texts.iter().any(|t| t.contains("Nuevo proyecto")),
        "executing Spanish locale command in palette must switch shell to es, got: {es_texts:?}"
    );
    assert!(
        es_texts.iter().any(|t| t.contains("Deshacer")),
        "reopened palette in es must localize Undo command to Deshacer, got: {es_texts:?}"
    );

    let es_img = image::open(&es_snap).expect("open palette es snap");
    let es_golden_path = root
        .join("tests")
        .join("snapshots")
        .join("u2b_palette_open_es_golden.png");
    if update_goldens {
        fs::copy(&es_snap, &es_golden_path).expect("write palette es golden");
    }
    assert!(
        es_golden_path.is_file(),
        "missing Command Palette es snapshot golden at {}",
        es_golden_path.display()
    );
    let es_golden = image::open(&es_golden_path).expect("open es golden");
    let (es_psnr, es_max_delta) = compute_psnr_and_max_delta(&es_img, &es_golden);
    assert!(
        es_max_delta <= 2 || es_psnr >= 45.0,
        "palette es snapshot drifted from golden: max_delta={es_max_delta}, psnr={es_psnr:.2} dB"
    );

    // --- Step 3: Execute real Undo via zondad through Command Palette, then test Escape dismissal ---
    let project_dir = prepare_undoable_project(
        &zondad_bin,
        &zonda_cli_bin,
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );

    // Step 3a: Execute Undo via Command Palette, then reopen and filter "redo" BEFORE pressing Escape
    // so we prove the palette actually reopened before testing Escape dismissal.
    let undo_and_reopen_script = tmp.path().join("undo_and_reopen.json");
    fs::write(
        &undo_and_reopen_script,
        r#"[
            {"t": 0.05, "type": "key", "name": "p", "cmd": true, "shift": true},
            {"t": 0.12, "type": "type", "text": "undo", "every": 0.015},
            {"t": 0.24, "type": "key", "name": "Enter"},
            {"t": 0.34, "type": "key", "name": "p", "cmd": true, "shift": true},
            {"t": 0.40, "type": "type", "text": "redo", "every": 0.015}
        ]"#,
    )
    .expect("write undo_and_reopen script");

    let reopen_tree_path = tmp.path().join("after_undo_before_escape.json");
    let reopen_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            undo_and_reopen_script.to_str().expect("reopen script str"),
            "--tree",
            reopen_tree_path.to_str().expect("reopen tree str"),
            "--settle",
            "--fps",
            "120",
            "--at",
            "0.52",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--project",
            project_dir.to_str().expect("project dir str"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui undo + reopen script");
    let reopen_stderr = String::from_utf8_lossy(&reopen_out.stderr);
    assert!(
        reopen_out.status.success(),
        "zonda-ui undo + reopen failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&reopen_out.stdout),
        reopen_stderr
    );

    let reopen_tree: Value =
        serde_json::from_str(&fs::read_to_string(&reopen_tree_path).expect("read reopen tree"))
            .expect("parse reopen tree");
    assert_eq!(
        reopen_tree["warnings"],
        Value::Array(vec![]),
        "reopened palette tree before Escape must have zero warnings, got: {}",
        reopen_tree["warnings"]
    );
    let mut reopen_keys = Vec::new();
    collect_tree_keys(&reopen_tree, &mut reopen_keys);
    assert!(
        reopen_keys.iter().any(|k| k == "command-palette-dialog"),
        "palette must be open after second Ctrl+Shift+P and `redo` query before testing Escape, found keys: {reopen_keys:?}"
    );

    // Step 3b: On the same Rev 2 project (where Redo is enabled), open palette, type "redo", and press Escape
    let esc_script = tmp.path().join("redo_then_escape.json");
    fs::write(
        &esc_script,
        r#"[
            {"t": 0.05, "type": "key", "name": "p", "cmd": true, "shift": true},
            {"t": 0.12, "type": "type", "text": "redo", "every": 0.015},
            {"t": 0.24, "type": "key", "name": "Escape"}
        ]"#,
    )
    .expect("write redo_then_escape script");

    let undo_tree_path = tmp.path().join("after_undo_and_escape.json");
    let undo_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            esc_script.to_str().expect("script str"),
            "--tree",
            undo_tree_path.to_str().expect("tree str"),
            "--fps",
            "120",
            "--at",
            "0.36",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--project",
            project_dir.to_str().expect("project dir str"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui escape script");
    let undo_stderr = String::from_utf8_lossy(&undo_out.stderr);
    assert!(
        undo_out.status.success(),
        "zonda-ui undo + escape failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&undo_out.stdout),
        undo_stderr
    );

    let undo_tree: Value =
        serde_json::from_str(&fs::read_to_string(&undo_tree_path).expect("read undo tree"))
            .expect("parse undo tree");
    assert_eq!(
        undo_tree["warnings"],
        Value::Array(vec![]),
        "post-undo tree must have zero warnings, got: {}",
        undo_tree["warnings"]
    );

    let mut undo_keys = Vec::new();
    collect_tree_keys(&undo_tree, &mut undo_keys);
    assert!(
        !undo_keys.iter().any(|k| k == "command-palette-dialog"),
        "Escape must dismiss Command Palette dialog cleanly"
    );

    let mut undo_texts = Vec::new();
    collect_tree_strings(&undo_tree, &mut undo_texts);
    assert!(
        undo_texts.iter().any(|t| t == "Initial Cut"),
        "Undo via Command Palette must revert title to `Initial Cut` (and Escape must not execute Redo), got: {undo_texts:?}"
    );
    assert!(
        undo_texts.iter().any(|t| t == "Rev 2"),
        "Undo via Command Palette must advance revision badge to `Rev 2`, got: {undo_texts:?}"
    );

    // Verify zonda.json on disk also reflects the undone state (not redone!)
    let (_, persisted) = load_project_dir(&project_dir).expect("load persisted zonda.json");
    assert_eq!(
        persisted.title, "Initial Cut",
        "Undo via Command Palette must persist through zondad and Escape must not trigger Redo"
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) =
            parse_over_budget_frames(&undo_stderr).expect("expected Rune frame-budget summary");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "local tier must have 0 frames over 8.33 ms during undo+escape script:\n{undo_stderr}"
        );
    }

    shutdown_test_daemon(&runtime_dir);
}

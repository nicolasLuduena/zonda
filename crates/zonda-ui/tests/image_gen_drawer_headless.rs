//! Headless Rune verification for the Generate Image (`image_gen`) drawer:
//! - Unconfigured project: opens via Mod+Shift+G with `warnings == []`, renders localized setup
//!   hint + `btn-image-gen-open-providers`, and tapping that CTA opens `providers-drawer` cleanly.
//! - Configured project with two long-named `image_gen` tools: opens via Mod+Shift+G with
//!   `warnings == []` (proving stacked full-width tool selector never overflows the 440px drawer)
//!   and renders `image-gen-tools-row` + `btn-image-gen-submit`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Page, init_project_in_dir,
    save_project_dir,
};
use zonda_ui::daemon::DaemonConnection;
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::palette::{PALETTE_CMD_GENERATE_IMAGE_ID, build_palette_items_for_workspace};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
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
    if candidate.is_file() {
        return candidate;
    }

    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(repo_root());
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build workspace binary");
    assert!(
        out.status.success(),
        "building {bin_name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    candidate
}

fn ensure_zondad_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_bin("zondad", "zondad")).clone()
}

fn ensure_mock_media_tool_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_bin("zonda-plugin", "zonda-mock-media-tool"))
        .clone()
}

fn seed_project(project_path: &Path, tools: &[(&str, &str, &Path)]) -> PathBuf {
    let (canonical, mut project) =
        init_project_in_dir(project_path, "Drawer Headless Studio", "2026-12-20T00:00:00Z")
            .expect("init project");
    project.compositions.insert(
        "comp-hero".to_string(),
        Composition {
            id: "comp-hero".to_string(),
            name: "Hero Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 640,
                    height: 480,
                    background: ColorRgba::from_u8(19, 17, 18, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-hero".to_string(),
        Deliverable {
            id: "deliv-hero".to_string(),
            name: "Hero Poster".to_string(),
            composition_id: "comp-hero".to_string(),
            format: ExportFormat::Png,
            width: 640,
            height: 480,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical, &project).expect("save project");

    for (idx, (id, name, bin)) in tools.iter().enumerate() {
        let manifest_path = canonical
            .join("plugins")
            .join(format!("image-gen-{idx}"))
            .join("tool.json");
        fs::create_dir_all(manifest_path.parent().expect("parent")).expect("mkdir plugin dir");
        let manifest = json!({
            "schema_version": 1,
            "id": id,
            "name": name,
            "version": "0.1.0",
            "description": "Deterministic hermetic UI ImageGen tool",
            "kind": "image_gen",
            "binary": "",
            "args_template": [],
            "timeout_ms": 15000,
            "max_output_bytes": 1048576,
            "output_format": "binary_artifact",
            "default_model_path": null,
            "backend": {
                "type": "subprocess",
                "binary": bin.to_string_lossy(),
                "args_template": [
                    "--prompt", "{prompt}",
                    "--negative-prompt", "{negative_prompt}",
                    "--aspect-ratio", "{aspect_ratio}",
                    "--fixture", fixture_quad_png().to_string_lossy(),
                    "--out", "{output_path}"
                ],
                "env": {},
                "timeout_ms": 15000,
                "max_output_bytes": 1048576,
                "output_extension": "png"
            }
        });
        fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");
    }

    canonical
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
fn palette_subtitle_switches_between_setup_and_ready_states() {
    let catalog = I18nCatalog::bundled().expect("bundled catalog");
    let setup_items = build_palette_items_for_workspace(&catalog, None, &[], None, &[], false);
    let ready_items = build_palette_items_for_workspace(&catalog, None, &[], None, &[], true);

    let setup_gen = setup_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_GENERATE_IMAGE_ID)
        .expect("setup palette item");
    let ready_gen = ready_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_GENERATE_IMAGE_ID)
        .expect("ready palette item");

    assert_eq!(
        setup_gen.subtitle.as_deref(),
        Some(catalog.lookup("image-gen-palette-subtitle-setup").as_str())
    );
    assert_eq!(
        ready_gen.subtitle.as_deref(),
        Some(catalog.lookup("image-gen-palette-subtitle-ready").as_str())
    );
    assert_ne!(setup_gen.subtitle, ready_gen.subtitle);
}

#[test]
fn headless_image_gen_drawer_unconfigured_cta_and_multi_tool_configured_zero_warnings() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_zondad_binary();
    let mock_tool_bin = ensure_mock_media_tool_binary();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    // 1. Unconfigured project: Mod+Shift+G opens setup hint; tapping CTA opens Providers & Keys.
    let unconfigured_proj = seed_project(&projects_dir.join("unconfigured-drawer"), &[]);
    let open_script = tmp.path().join("open_image_gen.json");
    fs::write(
        &open_script,
        r#"[{"t": 0.15, "type": "key", "name": "g", "cmd": true, "shift": true}]"#,
    )
    .expect("write open script");

    let unconf_snap = tmp.path().join("unconf_drawer.png");
    let unconf_tree_path = tmp.path().join("unconf_drawer.json");
    let out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_script.to_str().expect("script str"),
            "--snap",
            unconf_snap.to_str().expect("snap str"),
            "--tree",
            unconf_tree_path.to_str().expect("tree str"),
            "--fps",
            "120",
            "--settle",
            "--at",
            "0.40",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            unconfigured_proj.to_str().expect("unconf proj"),
            "--deliverable",
            "deliv-hero",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run unconfigured drawer headless");
    assert!(
        out.status.success(),
        "unconfigured drawer headless failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let unconf_tree: Value =
        serde_json::from_str(&fs::read_to_string(&unconf_tree_path).expect("read unconf tree"))
            .expect("parse unconf tree");
    assert_eq!(
        unconf_tree["warnings"],
        Value::Array(vec![]),
        "unconfigured image-gen drawer must have zero warnings, got: {}",
        unconf_tree["warnings"]
    );
    let mut unconf_keys = Vec::new();
    collect_tree_keys(&unconf_tree, &mut unconf_keys);
    for expected in [
        "image-gen-drawer",
        "image-gen-setup-hint",
        "btn-image-gen-open-providers",
    ] {
        assert!(
            unconf_keys.iter().any(|k| k == expected),
            "expected key `{expected}` in unconfigured drawer tree, found: {unconf_keys:?}"
        );
    }

    // Tapping `btn-image-gen-open-providers` transitions to `providers-drawer` with zero warnings.
    let cta_script = tmp.path().join("open_providers_from_image_gen.json");
    fs::write(
        &cta_script,
        r#"[
            {"t": 0.15, "type": "key", "name": "g", "cmd": true, "shift": true},
            {"t": 0.25, "type": "tap", "key": "btn-image-gen-open-providers", "hold": 0.02}
        ]"#,
    )
    .expect("write cta script");
    let cta_snap = tmp.path().join("cta_providers.png");
    let cta_tree_path = tmp.path().join("cta_providers.json");
    let cta_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            cta_script.to_str().expect("cta script str"),
            "--snap",
            cta_snap.to_str().expect("cta snap str"),
            "--tree",
            cta_tree_path.to_str().expect("cta tree str"),
            "--fps",
            "120",
            "--settle",
            "--at",
            "0.45",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            unconfigured_proj.to_str().expect("unconf proj"),
            "--deliverable",
            "deliv-hero",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run cta headless");
    assert!(cta_out.status.success(), "cta headless failed");
    let cta_tree: Value =
        serde_json::from_str(&fs::read_to_string(&cta_tree_path).expect("read cta tree"))
            .expect("parse cta tree");
    assert_eq!(
        cta_tree["warnings"],
        Value::Array(vec![]),
        "providers drawer opened from image-gen CTA must have zero warnings, got: {}",
        cta_tree["warnings"]
    );
    let mut cta_keys = Vec::new();
    collect_tree_keys(&cta_tree, &mut cta_keys);
    assert!(
        cta_keys.iter().any(|k| k == "providers-drawer"),
        "tapping btn-image-gen-open-providers must open providers-drawer, found: {cta_keys:?}"
    );

    // 2. Configured project with TWO long-named image_gen tools: Mod+Shift+G renders form cleanly
    // with zero horizontal overflow warnings.
    let configured_proj = seed_project(
        &projects_dir.join("configured-multi-tool-drawer"),
        &[
            (
                "user.image.byok-long",
                "BYOK HTTPS Image Generator (Starter Template)",
                &mock_tool_bin,
            ),
            (
                "user.image.local-long",
                "Local CLI Open-Weight Image Generator (Template)",
                &mock_tool_bin,
            ),
        ],
    );
    let conf_snap = tmp.path().join("conf_drawer.png");
    let conf_tree_path = tmp.path().join("conf_drawer.json");
    let conf_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_script.to_str().expect("script str"),
            "--snap",
            conf_snap.to_str().expect("conf snap str"),
            "--tree",
            conf_tree_path.to_str().expect("conf tree str"),
            "--fps",
            "120",
            "--settle",
            "--at",
            "0.45",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            configured_proj.to_str().expect("conf proj"),
            "--deliverable",
            "deliv-hero",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run configured drawer headless");
    assert!(
        conf_out.status.success(),
        "configured drawer headless failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&conf_out.stdout),
        String::from_utf8_lossy(&conf_out.stderr)
    );
    let conf_tree: Value =
        serde_json::from_str(&fs::read_to_string(&conf_tree_path).expect("read conf tree"))
            .expect("parse conf tree");
    assert_eq!(
        conf_tree["warnings"],
        Value::Array(vec![]),
        "configured multi-tool image-gen drawer must have zero overflow warnings, got: {}",
        conf_tree["warnings"]
    );
    let mut conf_keys = Vec::new();
    collect_tree_keys(&conf_tree, &mut conf_keys);
    for expected in [
        "image-gen-drawer",
        "image-gen-tools-row",
        "image-gen-tool-user.image.byok-long",
        "image-gen-tool-user.image.local-long",
        "btn-image-gen-submit",
    ] {
        assert!(
            conf_keys.iter().any(|k| k == expected),
            "expected key `{expected}` in configured drawer tree, found: {conf_keys:?}"
        );
    }

    shutdown_test_daemon(&runtime_dir);
}

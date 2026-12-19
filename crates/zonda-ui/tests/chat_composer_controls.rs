//! Frozen acceptance tests for Issue #111 (`zonda-ui`):
//! - ADR-0001 isolation & `rune-kit-core` adoption guardrails (no OpenCode deps, no `rune` in
//!   non-UI crates or UI model files, custom studio modules preserved)
//! - `zonda_kit(&DirectionCTheme::default())` Direction C invariants (square corners, flat
//!   buttons, opaque Japan palette, square progress metrics)
//! - EN & ES Fluent localization for composer/attachment/picker keys (no bidi isolates, `en != es`,
//!   no protocol jargon)
//! - Headless Rune `--script`/`--tree`/`--snap` E2E tests in `--config-mode full` and
//!   `--config-mode none` (model -> effort dynamic refresh/hide, effort & mode pickers, cautious
//!   fallback `Ask`/`Auto-approve`, file-dialog browse, drag-and-drop onto `slot-chat-composer`,
//!   project SmartMedia/CopyDoc picker, attachment removal, send & turn attachment rendering,
//!   `warnings == []`)

use std::fs;
use std::path::{Path, PathBuf};

use zonda_ui::i18n::I18nCatalog;
use zonda_ui::kit::zonda_kit;
use zonda_ui::theme::DirectionCTheme;

const EXPECTED_RUNE_REV: &str = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7";

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
}

#[test]
fn adr0001_rune_kit_core_dependency_and_ui_model_firewall() {
    let root = repo_root();

    // 1. Root Cargo.toml pins `rune-kit-core` at locked rev, enables `native-file-dialog`,
    //    and has zero OpenCode crates.
    let root_cargo = fs::read_to_string(root.join("Cargo.toml")).expect("read root Cargo.toml");
    assert!(
        root_cargo.contains("rune-kit-core"),
        "root Cargo.toml must declare rune-kit-core workspace dependency"
    );
    assert!(
        root_cargo.contains(EXPECTED_RUNE_REV),
        "root Cargo.toml must pin rune/rune-kit-core at {EXPECTED_RUNE_REV}"
    );
    assert!(
        root_cargo.contains("native-file-dialog"),
        "rune dependency must enable native-file-dialog feature"
    );
    for forbidden_dep in ["opencode-rune", "rune-theme-opencode"] {
        assert!(
            !root_cargo.contains(forbidden_dep),
            "root Cargo.toml must never depend on `{forbidden_dep}`"
        );
    }

    // 2. `crates/zonda-ui/Cargo.toml` depends on `rune-kit-core` and obeys ADR-0001.
    let ui_cargo =
        fs::read_to_string(root.join("crates/zonda-ui/Cargo.toml")).expect("read zonda-ui Cargo");
    let dep_lines: Vec<&str> = ui_cargo
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("[dependencies]"))
        .take_while(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with('[') || trimmed.starts_with("[dependencies]")
        })
        .collect();
    assert!(
        dep_lines
            .iter()
            .any(|line| line.trim_start().starts_with("rune-kit-core")),
        "crates/zonda-ui/Cargo.toml must depend on rune-kit-core"
    );
    for forbidden in [
        "opencode-rune",
        "rune-theme-opencode",
        "zonda-engine",
        "zondad",
        "zonda-acp",
    ] {
        assert!(
            !ui_cargo.contains(forbidden),
            "crates/zonda-ui/Cargo.toml must never reference `{forbidden}`"
        );
    }

    // 3. No non-UI crate imports `rune` or `rune-kit-core`.
    let non_ui_crates = [
        "zonda-time",
        "zonda-doc",
        "zonda-proto",
        "zonda-plugin",
        "zonda-engine",
        "zonda-render",
        "zonda-media",
        "zonda-acp",
        "zondad",
        "zonda",
    ];
    for crate_name in non_ui_crates {
        let crate_dir = root.join("crates").join(crate_name);
        let cargo_toml = fs::read_to_string(crate_dir.join("Cargo.toml"))
            .unwrap_or_else(|e| panic!("read {crate_name}/Cargo.toml: {e}"));
        for forbidden in ["rune-kit-core", "rune =", "rune."] {
            assert!(
                !cargo_toml.contains(forbidden),
                "non-UI crate `{crate_name}` Cargo.toml must never reference `{forbidden}` (ADR-0001)"
            );
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&crate_dir.join("src"), &mut rs_files);
        for rs in rs_files {
            let src = fs::read_to_string(&rs).expect("read crate source");
            for forbidden in ["use rune", "rune::", "use rune_kit_core", "rune_kit_core::"] {
                assert!(
                    !src.contains(forbidden),
                    "{} must never import `{forbidden}` (ADR-0001)",
                    rs.display()
                );
            }
        }
    }

    // 4. UI model files stay strictly rune-free and rune-kit-core-free.
    let ui_src = root.join("crates/zonda-ui/src");
    let model_files = [
        "chat.rs",
        "layers.rs",
        "deliverables.rs",
        "media.rs",
        "skills.rs",
        "time_travel.rs",
        "timeline.rs",
        "transcript.rs",
        "palette.rs",
        "daemon.rs",
        "i18n.rs",
        "layout.rs",
    ];
    for file in model_files {
        let path = ui_src.join(file);
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        for forbidden in ["use rune", "rune::", "use rune_kit_core", "rune_kit_core::"] {
            assert!(
                !src.contains(forbidden),
                "UI model file {} must stay rune-free (found `{forbidden}`)",
                path.display()
            );
        }
    }

    // 5. Custom studio modules remain custom (never replaced with rune-kit-core timeline/zoom_pan).
    for custom in [
        "viewport.rs",
        "canvas_transform.rs",
        "playback.rs",
        "timeline.rs",
        "timeline_cache.rs",
    ] {
        let path = ui_src.join(custom);
        assert!(
            path.is_file(),
            "custom studio module {} must remain present",
            path.display()
        );
        let src = fs::read_to_string(&path).expect("read custom module");
        for forbidden in ["rune_kit_core::timeline", "rune_kit_core::zoom_pan"] {
            assert!(
                !src.contains(forbidden),
                "{} must stay custom and not import `{forbidden}`",
                path.display()
            );
        }
    }
}

#[test]
fn zonda_kit_enforces_square_flat_opaque_japan_palette() {
    let theme = DirectionCTheme::default();
    let kit = zonda_kit(&theme);

    assert!(kit.dark, "Direction C studio theme is dark");
    assert_eq!(
        kit.radius,
        rune_kit_core::Radius::square(),
        "Zonda UI must use square corners (radius = 0.0)"
    );
    assert!(
        kit.elevation.button_neutral.is_empty(),
        "Zonda neutral buttons must have zero elevation/border shadows"
    );
    assert!(
        kit.elevation.button_contrast.is_empty(),
        "Zonda primary/contrast buttons must have zero elevation/border shadows"
    );

    // Core Japan palette bindings & strict opacity (a == 1.0).
    assert_eq!(kit.c.page, theme.bg_canvas);
    assert_eq!(kit.c.bg_base, theme.bg_surface);
    assert_eq!(kit.c.bg_accent, theme.accent_amber);
    assert_eq!(kit.c.text_base, theme.text_primary);

    let opaque_colors = [
        ("page", kit.c.page),
        ("bg_base", kit.c.bg_base),
        ("bg_deep", kit.c.bg_deep),
        ("layer_01", kit.c.layer_01),
        ("layer_02", kit.c.layer_02),
        ("bg_button_neutral", kit.c.bg_button_neutral),
        ("bg_accent", kit.c.bg_accent),
        ("text_base", kit.c.text_base),
        ("text_muted", kit.c.text_muted),
        ("text_faint", kit.c.text_faint),
        ("text_accent", kit.c.text_accent),
        ("border_muted", kit.c.border_muted),
        ("border_base", kit.c.border_base),
        ("border_strong", kit.c.border_strong),
        ("success.bg", kit.c.success.bg),
        ("success.fg", kit.c.success.fg),
        ("warning.bg", kit.c.warning.bg),
        ("warning.fg", kit.c.warning.fg),
        ("danger.bg", kit.c.danger.bg),
        ("danger.fg", kit.c.danger.fg),
    ];
    for (name, color) in opaque_colors {
        assert!(
            (color.a - 1.0).abs() < 1e-6,
            "zonda_kit palette token `{name}` must be opaque (a == 1.0), got a={}",
            color.a
        );
    }

    let progress = kit
        .metrics
        .progress
        .expect("zonda_kit must configure square ProgressMetrics");
    assert_eq!(progress.track_radius, 0.0);
    assert_eq!(progress.fill_radius, 0.0);
}

#[test]
fn fluent_chat_composer_keys_localized_in_en_and_es_without_jargon() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled catalogs");

    let composer_keys = [
        "chat-attach-button",
        "chat-attach-tooltip",
        "chat-attach-browse",
        "chat-attach-project-media",
        "chat-attach-project-docs",
        "chat-attach-empty-project",
        "chat-attach-remove-tooltip",
        "chat-attach-drop-hint",
        "chat-model-label",
        "chat-model-tooltip",
        "chat-effort-label",
        "chat-effort-tooltip",
        "chat-mode-label",
        "chat-mode-tooltip",
        "chat-mode-fallback-ask",
        "chat-mode-fallback-auto-approve",
    ];
    let forbidden_jargon = ["ACP", "zondad", "transaction", "transacción"];

    let mut en_vals = Vec::with_capacity(composer_keys.len());
    for key in composer_keys {
        let val = catalog.lookup(key);
        assert!(!val.is_empty() && val != key, "missing EN key `{key}`");
        assert!(
            !val.contains('\u{2068}') && !val.contains('\u{2069}'),
            "EN key `{key}` leaked bidi isolates: {val:?}"
        );
        for jargon in forbidden_jargon {
            assert!(
                !val.to_lowercase().contains(&jargon.to_lowercase()),
                "EN key `{key}` must not contain protocol jargon `{jargon}`: {val:?}"
            );
        }
        en_vals.push((key, val));
    }

    catalog.set_locale("es").expect("switch to es");
    for (key, en_val) in en_vals {
        let es_val = catalog.lookup(key);
        assert!(
            !es_val.is_empty() && es_val != key,
            "missing ES key `{key}`"
        );
        assert!(
            !es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'),
            "ES key `{key}` leaked bidi isolates: {es_val:?}"
        );
        assert_ne!(
            en_val, es_val,
            "key `{key}` must localize between EN and ES (both were `{en_val}`)"
        );
        for jargon in forbidden_jargon {
            assert!(
                !es_val.to_lowercase().contains(&jargon.to_lowercase()),
                "ES key `{key}` must not contain protocol jargon `{jargon}`: {es_val:?}"
            );
        }
    }

    assert_eq!(catalog.set_locale("es-AR").expect("es-AR"), "es");
    assert_eq!(catalog.set_locale("ja-JP").expect("ja-JP"), "en");
}

#[cfg(unix)]
mod headless_composer_e2e {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use serde_json::{Value, json};
    use tempfile::TempDir;
    use zonda_doc::{
        ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Layer,
        LayerKind, Page, Transform2D, import_image_copy, init_project_in_dir, save_project_dir,
    };
    use zonda_render::{RgbaImageBuffer, encode_png_bytes};
    use zonda_ui::daemon::DaemonConnection;

    use super::repo_root;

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
        if bin_name == "zonda-mock-acp"
            && let Ok(explicit) = std::env::var("ZONDA_MOCK_ACP_BIN")
            && !explicit.is_empty()
        {
            let p = PathBuf::from(explicit);
            if p.is_file() {
                return p;
            }
        }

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
        let candidate = target_profile.join(bin_name);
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

    fn make_png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let color: [u8; 4] = if (x / 8 + y / 8) % 2 == 0 {
                    [231, 164, 59, 255]
                } else {
                    [140, 184, 197, 255]
                };
                let idx = ((y * width + x) * 4) as usize;
                pixels[idx..idx + 4].copy_from_slice(&color);
            }
        }
        let buf = RgbaImageBuffer::new(width, height, pixels).expect("rgba buffer");
        encode_png_bytes(&buf).expect("encode png")
    }

    fn create_composer_test_project(project_dir: &Path, scratch_dir: &Path) -> PathBuf {
        let (canonical_dir, mut project) =
            init_project_in_dir(project_dir, "Composer Studio", "2026-12-19T00:00:00Z")
                .expect("init composer project");

        let badge_src = scratch_dir.join("hero_badge.png");
        fs::write(&badge_src, make_png_bytes(48, 32)).expect("write hero badge");
        let media = import_image_copy(&canonical_dir, &badge_src, "media-hero", None)
            .expect("import media-hero");
        project.media.insert(media.id.clone(), media);

        let docs_dir = canonical_dir.join("docs");
        fs::create_dir_all(&docs_dir).expect("mkdir docs");
        fs::write(
            docs_dir.join("brief.md"),
            "# Campaign Brief\n\nKeep corners square and contrast crisp.\n",
        )
        .expect("write docs/brief.md");

        project.compositions.insert(
            "comp-poster".to_string(),
            Composition {
                id: "comp-poster".to_string(),
                name: "Poster".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Cover".to_string(),
                        width: 320,
                        height: 240,
                        background: ColorRgba::from_u8(19, 17, 18, 255),
                        layers: vec![Layer {
                            id: "layer-hero".to_string(),
                            name: "Hero".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 160.0,
                                y: 120.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-hero".to_string(),
                            },
                        }],
                    }],
                },
            },
        );

        project.deliverables.insert(
            "deliv-poster".to_string(),
            Deliverable {
                id: "deliv-poster".to_string(),
                name: "Poster Master".to_string(),
                composition_id: "comp-poster".to_string(),
                format: ExportFormat::Png,
                width: 320,
                height: 240,
                copy_docs: vec![CopyDoc {
                    id: "copy-brief".to_string(),
                    title: "Campaign Brief".to_string(),
                    path: "docs/brief.md".to_string(),
                    language: Some("en".to_string()),
                }],
            },
        );

        save_project_dir(&canonical_dir, &project).expect("save composer project");
        canonical_dir
    }

    fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
        tree.get("elements")
            .and_then(Value::as_array)?
            .iter()
            .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
    }

    fn collect_tree_keys(tree: &Value) -> Vec<String> {
        tree.get("elements")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|el| el.get("key").and_then(Value::as_str).map(ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn read_tree_no_warnings(path: &Path) -> Value {
        let raw = fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("failed to read tree {}: {err}", path.display()));
        let v: Value = serde_json::from_str(&raw).expect("parse tree json");
        assert_eq!(
            v["warnings"],
            Value::Array(vec![]),
            "tree {} must have zero warnings, got: {}",
            path.display(),
            v["warnings"]
        );
        v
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

    fn write_mock_config_wrapper(dir: &Path, mock_bin: &Path, config_mode: &str) -> PathBuf {
        let wrapper = dir.join(format!("zonda-mock-acp-{config_mode}.sh"));
        let escaped = mock_bin.to_string_lossy().replace('\'', "'\\''");
        let script = format!("#!/bin/sh\nexec '{escaped}' --config-mode {config_mode} \"$@\"\n");
        fs::write(&wrapper, script).expect("write mock wrapper script");
        let mut perms = fs::metadata(&wrapper).expect("stat wrapper").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&wrapper, perms).expect("chmod +x wrapper");
        wrapper
    }

    #[test]
    fn headless_composer_model_effort_mode_and_attachments_full_mode_e2e() {
        let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
        let zondad_bin = ensure_bin("zondad", "zondad");
        let mock_acp_bin = ensure_bin("zonda-acp", "zonda-mock-acp");

        let tmp = TempDir::new().expect("tempdir");
        let runtime_dir = tmp.path().join("runtime-full");
        let config_dir = tmp.path().join("config-full");
        let projects_dir = tmp.path().join("ZondaProjects");
        let project_dir = projects_dir.join("ComposerFull");
        let scratch_dir = tmp.path().join("scratch");
        fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

        let canonical_proj = create_composer_test_project(&project_dir, &scratch_dir);
        let wrapper = write_mock_config_wrapper(tmp.path(), &mock_acp_bin, "full");

        let browse_note = scratch_dir.join("browse_note.txt");
        let browse_note_bytes = b"Attached via native file dialog.\n".to_vec();
        fs::write(&browse_note, &browse_note_bytes).expect("write browse_note.txt");

        let dropped_img = scratch_dir.join("dropped_ref.png");
        let dropped_img_bytes = make_png_bytes(32, 32);
        fs::write(&dropped_img, &dropped_img_bytes).expect("write dropped_ref.png");

        let script_path = tmp.path().join("composer_full_script.json");
        let script_json = json!([
            // 1. Wait for initial full-mode config controls (`sonnet-4` with effort + mode visible).
            {"t": 0.04, "type": "move", "key": "chat-model-picker-btn", "wait_s": 15.0},
            // --tree-at 0.06 captures initial state (sonnet-4 + effort visible)

            // 2. Switch model to `flash-lite` -> effort picker hides.
            {"t": 0.08, "type": "tap", "key": "chat-model-picker-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.12, "type": "tap", "key": "chat-model-option-flash-lite", "hold": 0.02, "wait_s": 5.0},
            // --tree-at 0.24 captures flash-lite state (effort picker hidden)

            // 3. Switch model to `opus-4` -> effort picker reappears with opus choices.
            {"t": 0.26, "type": "tap", "key": "chat-model-picker-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.30, "type": "tap", "key": "chat-model-option-opus-4", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.36, "type": "move", "key": "chat-effort-picker-btn", "wait_s": 10.0},

            // 4. Switch effort (`max`) and mode (`plan`).
            {"t": 0.40, "type": "tap", "key": "chat-effort-picker-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.44, "type": "tap", "key": "chat-effort-option-max", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.48, "type": "tap", "key": "chat-mode-picker-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.52, "type": "tap", "key": "chat-mode-option-plan", "hold": 0.02, "wait_s": 5.0},

            // 5. Attach local file via file-dialog browse.
            {"t": 0.56, "type": "tap", "key": "chat-attach-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.60, "type": "tap", "key": "chat-attach-browse-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.64, "type": "file-dialog", "paths": [browse_note.to_string_lossy()]},

            // 6. Attach local PNG via drag-and-drop onto `slot-chat-composer`.
            {"t": 0.68, "wait_s": 5.0, "drop_files": {
                "paths": [dropped_img.to_string_lossy()],
                "key": "slot-chat-composer"
            }},

            // 7. Attach project SmartMedia (`media-hero`) and CopyDoc (`copy-brief`).
            {"t": 0.72, "type": "tap", "key": "chat-attach-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.76, "type": "move", "key": "chat-attach-asset-picker", "wait_s": 5.0},
            {"t": 0.78, "type": "tap", "key": "chat-attach-smart-media-media-hero", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.82, "type": "tap", "key": "chat-attach-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.86, "type": "tap", "key": "chat-attach-copy-doc-copy-brief", "hold": 0.02, "wait_s": 5.0},
            // --tree-at 0.90 captures 4 staged attachment chips before removing chip 0

            // 8. Remove first attachment chip (`browse_note.txt`), then send prompt with 3 attachments.
            {"t": 0.92, "type": "tap", "key": "chat-attachment-remove-0", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.96, "type": "tap", "key": "chat-send-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 1.02, "type": "move", "key": "chat-turn-attachments-0", "wait_s": 15.0},
            {"t": 1.06, "type": "move", "key": "chat-turn-status-completed-0", "wait_s": 15.0}
        ]);
        fs::write(
            &script_path,
            serde_json::to_string_pretty(&script_json).expect("serialize full script"),
        )
        .expect("write full script");

        let snap_path = tmp.path().join("composer_full.png");
        let tree_base = tmp.path().join("composer_full.json");
        let out = Command::new(&ui_bin)
            .env("ZONDA_DAEMON_BIN", &zondad_bin)
            .env("ZONDA_MOCK_ACP_BIN", &wrapper)
            .args([
                "--script",
                script_path.to_str().expect("script path"),
                "--snap",
                snap_path.to_str().expect("snap path"),
                "--tree",
                tree_base.to_str().expect("tree path"),
                "--tree-at",
                "0.06,0.24,0.90",
                "--fps",
                "120",
                "--at",
                "1.12",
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
                canonical_proj.to_str().expect("project"),
                "--layout",
                "chat-first",
                "--locale",
                "en",
                "--check-agents",
                "--chat-profile",
                "mock",
                "--chat-thread",
                "thread-composer",
                "--chat-prompt",
                "[acp-echo-config]",
            ])
            .output()
            .expect("run zonda-ui full composer test");
        assert!(
            out.status.success(),
            "zonda-ui full composer run failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let t0_initial = read_tree_no_warnings(&tmp.path().join("composer_full.0.json"));
        let t1_flash_lite = read_tree_no_warnings(&tmp.path().join("composer_full.1.json"));
        let t2_staged = read_tree_no_warnings(&tmp.path().join("composer_full.2.json"));
        let t3_sent = read_tree_no_warnings(&tree_base);

        // Initial state: composer controls & pickers visible for `sonnet-4`.
        for key in [
            "slot-chat-composer",
            "chat-composer-input",
            "chat-composer-controls",
            "chat-attach-btn",
            "chat-model-picker-btn",
            "chat-effort-picker-btn",
            "chat-mode-picker-btn",
            "chat-send-btn",
        ] {
            assert!(
                find_element(&t0_initial, key).is_some(),
                "initial full-mode tree missing `{key}`; keys: {:?}",
                collect_tree_keys(&t0_initial)
            );
        }

        // After switching to `flash-lite`: effort picker hides dynamically.
        assert!(
            find_element(&t1_flash_lite, "chat-model-picker-btn").is_some(),
            "model picker must remain visible after switching to flash-lite"
        );
        assert!(
            find_element(&t1_flash_lite, "chat-effort-picker-btn").is_none(),
            "effort picker must hide when flash-lite is selected"
        );

        // Before removal: all 4 staged attachments rendered in `chat-attachment-strip`.
        for key in [
            "chat-attachment-strip",
            "chat-attachment-chip-0",
            "chat-attachment-chip-1",
            "chat-attachment-chip-2",
            "chat-attachment-chip-3",
            "chat-attachment-remove-0",
        ] {
            assert!(
                find_element(&t2_staged, key).is_some(),
                "staged attachments tree missing `{key}`; keys: {:?}",
                collect_tree_keys(&t2_staged)
            );
        }

        // After send: turn attachments rendered, composer attachment strip cleared, effort restored for opus-4.
        assert!(find_element(&t3_sent, "chat-effort-picker-btn").is_some());
        assert!(find_element(&t3_sent, "chat-turn-attachments-0").is_some());
        assert!(find_element(&t3_sent, "chat-turn-status-completed-0").is_some());
        assert!(
            find_element(&t3_sent, "chat-attachment-chip-0").is_none(),
            "staged composer attachment chips must clear after sending"
        );
        assert!(snap_path.is_file(), "headless snapshot must be written");

        // Verify persisted thread on disk has opus-4/max/plan preferences + 3 attachments, no base64.
        let thread_file = canonical_proj
            .join(".zonda")
            .join("chats")
            .join("thread-composer.json");
        let raw_thread = fs::read_to_string(&thread_file).expect("read thread-composer.json");
        assert!(
            !raw_thread.contains("data_base64"),
            "persisted chat thread must never store base64 data"
        );
        let parsed_thread: Value = serde_json::from_str(&raw_thread).expect("parse thread json");
        assert_eq!(parsed_thread["preferences"]["model_id"], "opus-4");
        assert_eq!(parsed_thread["preferences"]["effort_id"], "max");
        assert_eq!(parsed_thread["preferences"]["mode_id"], "plan");
        let turns = parsed_thread["turns"].as_array().expect("turns array");
        assert_eq!(turns.len(), 1);
        let saved_attachments = turns[0]["attachments"]
            .as_array()
            .expect("turn attachments array");
        assert_eq!(saved_attachments.len(), 3);

        // Non-destructive media check.
        assert_eq!(
            fs::read(&browse_note).expect("read note"),
            browse_note_bytes
        );
        assert_eq!(fs::read(&dropped_img).expect("read png"), dropped_img_bytes);

        shutdown_test_daemon(&runtime_dir);
    }

    #[test]
    fn headless_composer_cautious_fallback_mode_picker_none_mode_e2e() {
        let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
        let zondad_bin = ensure_bin("zondad", "zondad");
        let mock_acp_bin = ensure_bin("zonda-acp", "zonda-mock-acp");

        let tmp = TempDir::new().expect("tempdir");
        let runtime_dir = tmp.path().join("runtime-none");
        let config_dir = tmp.path().join("config-none");
        let projects_dir = tmp.path().join("ZondaProjects");
        let project_dir = projects_dir.join("ComposerNone");
        let scratch_dir = tmp.path().join("scratch");
        fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

        let canonical_proj = create_composer_test_project(&project_dir, &scratch_dir);
        let wrapper = write_mock_config_wrapper(tmp.path(), &mock_acp_bin, "none");

        let script_path = tmp.path().join("composer_none_script.json");
        let script_json = json!([
            {"t": 0.04, "type": "move", "key": "chat-mode-picker-btn", "wait_s": 15.0},
            // --tree-at 0.06 captures none-mode controls (no model/effort pickers, fallback mode visible)
            {"t": 0.08, "type": "tap", "key": "chat-mode-picker-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.12, "type": "tap", "key": "chat-mode-option-auto_approve", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.20, "type": "tap", "key": "chat-send-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.26, "type": "move", "key": "chat-turn-status-completed-0", "wait_s": 15.0}
        ]);
        fs::write(
            &script_path,
            serde_json::to_string_pretty(&script_json).expect("serialize none script"),
        )
        .expect("write none script");

        let snap_path = tmp.path().join("composer_none.png");
        let tree_base = tmp.path().join("composer_none.json");
        let out = Command::new(&ui_bin)
            .env("ZONDA_DAEMON_BIN", &zondad_bin)
            .env("ZONDA_MOCK_ACP_BIN", &wrapper)
            .args([
                "--script",
                script_path.to_str().expect("script path"),
                "--snap",
                snap_path.to_str().expect("snap path"),
                "--tree",
                tree_base.to_str().expect("tree path"),
                "--tree-at",
                "0.06",
                "--fps",
                "120",
                "--at",
                "0.34",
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
                canonical_proj.to_str().expect("project"),
                "--layout",
                "chat-first",
                "--locale",
                "en",
                "--check-agents",
                "--chat-profile",
                "mock",
                "--chat-thread",
                "thread-fallback",
                "--chat-prompt",
                "[permission] safe write",
            ])
            .output()
            .expect("run zonda-ui none-mode fallback test");
        assert!(
            out.status.success(),
            "zonda-ui none-mode run failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let t0_none = read_tree_no_warnings(&tmp.path().join("composer_none.0.json"));
        let t1_done = read_tree_no_warnings(&tree_base);

        // In `none` mode, model & effort pickers are omitted, while fallback mode picker is shown.
        assert!(
            find_element(&t0_none, "chat-model-picker-btn").is_none(),
            "model picker must be hidden when agent advertises no model option"
        );
        assert!(
            find_element(&t0_none, "chat-effort-picker-btn").is_none(),
            "effort picker must be hidden when agent advertises no effort option"
        );
        assert!(
            find_element(&t0_none, "chat-mode-picker-btn").is_some(),
            "fallback permission mode picker must be shown when agent advertises no ACP modes"
        );

        // Normal `[permission]` prompt completed under cautious Auto-approve without prompting.
        assert!(
            find_element(&t1_done, "chat-permission-prompt").is_none(),
            "normal permission request must auto-approve without showing permission prompt"
        );
        assert!(find_element(&t1_done, "chat-turn-status-completed-0").is_some());
        assert!(snap_path.is_file(), "headless snapshot must be written");

        let thread_file = canonical_proj
            .join(".zonda")
            .join("chats")
            .join("thread-fallback.json");
        let parsed_thread: Value = serde_json::from_str(
            &fs::read_to_string(&thread_file).expect("read thread-fallback.json"),
        )
        .expect("parse thread-fallback.json");
        assert_eq!(
            parsed_thread["preferences"]["fallback_permission_policy"],
            "auto_approve"
        );
        let reply = parsed_thread["turns"][0]["assistant_text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            reply.contains("Permission granted"),
            "expected auto-approved reply, got: {reply:?}"
        );

        shutdown_test_daemon(&runtime_dir);
    }
}

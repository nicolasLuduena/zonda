//! Frozen acceptance tests for Issue #138 (`zonda-ui` Remove Background Layer Inspector state,
//! Command Palette `PaletteAction::RemoveBackground` with setup hint when no `matte_segment` tool
//! is configured, Fluent BCP-47 `en`/`es` i18n, `DaemonConnection`/`DaemonBridge` execution, and
//! strict crate firewall enforcement).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use image::{Rgba, RgbaImage};
use serde_json::json;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Layer, LayerKind, Page, TextAlignment, TextStyle,
    Transform2D, init_project_in_dir, load_project_dir, resolve_smart_media_path, save_project_dir,
    sha256_file,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_proto::MatteApplyMode;
use zonda_ui::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, CommandDescriptor, CommandRegistryResponse,
    DaemonBridge, DaemonConnection, DaemonPaths, MediaJobState,
};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::inspector_view::{
    RemoveBackgroundDisabledReason, build_inspector_matte_segment_request,
    evaluate_remove_background_action,
};
use zonda_ui::palette::{
    PALETTE_CMD_REMOVE_BACKGROUND_ID, PaletteAction, build_palette_items, filter_palette_items,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_workspace_binary(package: &str, bin_name: &str, env_override: Option<&str>) -> PathBuf {
    if let Some(env_var) = env_override
        && let Ok(explicit) = std::env::var(env_var)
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

fn ensure_zondad_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_workspace_binary("zondad", "zondad", Some("ZONDA_DAEMON_BIN")))
        .clone()
}

fn ensure_mock_media_tool_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        ensure_workspace_binary(
            "zonda-plugin",
            "zonda-mock-media-tool",
            Some("ZONDA_MOCK_MEDIA_TOOL_BIN"),
        )
    })
    .clone()
}

fn sample_image_layer(locked: bool) -> Layer {
    Layer {
        id: "layer-subject".to_string(),
        name: "Subject".to_string(),
        visible: true,
        locked,
        opacity: 0.95,
        transform: Transform2D {
            x: 42.0,
            y: -18.5,
            scale_x: 1.25,
            scale_y: 0.9,
            rotation_deg: 15.0,
        },
        content: LayerKind::Image {
            media_id: "media-src".to_string(),
        },
    }
}

fn sample_text_layer() -> Layer {
    Layer {
        id: "layer-title".to_string(),
        name: "Headline".to_string(),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: Transform2D::identity(),
        content: LayerKind::Text {
            text: "Zonda Studio".to_string(),
            language: "en".to_string(),
            style: TextStyle {
                font_family: "sans-serif".to_string(),
                font_size: 40.0,
                font_weight: 700,
                color: ColorRgba {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
                alignment: TextAlignment::Left,
                max_width: None,
            },
        },
    }
}

fn write_test_rgba_png(path: &Path) {
    let mut img = RgbaImage::new(16, 16);
    for (x, y, pixel) in img.enumerate_pixels_mut() {
        if (4..12).contains(&x) && (4..12).contains(&y) {
            *pixel = Rgba([230, 80, 50, 255]);
        } else {
            *pixel = Rgba([0, 0, 0, 0]);
        }
    }
    img.save(path).expect("save RGBA PNG");
}

#[test]
fn fluent_i18n_localizes_all_matte_segment_copy_in_en_and_es() {
    let catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    let required_keys = [
        "cmd-category-layer",
        "cmd-layer-remove-background-title",
        "inspector-remove-background-button",
        "matte-segment-setup-hint",
        "matte-segment-running-hint",
        "matte-segment-replace-layer-label",
        "matte-segment-add-layer-above-label",
        "matte-segment-import-only-label",
    ];

    for key in required_keys {
        let en = catalog
            .lookup_exact_locale("en", key)
            .unwrap_or_else(|| panic!("en catalog missing Fluent key `{key}`"));
        let es = catalog
            .lookup_exact_locale("es", key)
            .unwrap_or_else(|| panic!("es catalog missing Fluent key `{key}`"));
        assert!(!en.trim().is_empty() && en != key);
        assert!(!es.trim().is_empty() && es != key);
        assert!(
            !en.contains('\u{2068}') && !en.contains('\u{2069}'),
            "en key `{key}` leaked bidi isolates: {en:?}"
        );
        assert!(
            !es.contains('\u{2068}') && !es.contains('\u{2069}'),
            "es key `{key}` leaked bidi isolates: {es:?}"
        );
        assert_ne!(
            en, es,
            "Fluent key `{key}` must have distinct translations in en (`{en}`) and es (`{es}`)"
        );
    }
}

#[test]
fn inspector_remove_background_state_and_request_builder_contracts() {
    let unlocked_img = sample_image_layer(false);
    let locked_img = sample_image_layer(true);
    let text_layer = sample_text_layer();

    // 1. Unlocked Image layer with matte_segment tool configured & idle -> visible + enabled.
    let ready = evaluate_remove_background_action(&unlocked_img, true, false);
    assert!(ready.visible);
    assert!(ready.enabled);
    assert_eq!(ready.disabled_reason, None);
    assert_eq!(ready.hint_key(), None);

    // 2. Unlocked Image layer with NO matte_segment tool configured -> visible, disabled + setup hint.
    let no_tool = evaluate_remove_background_action(&unlocked_img, false, false);
    assert!(no_tool.visible);
    assert!(!no_tool.enabled);
    assert_eq!(
        no_tool.disabled_reason,
        Some(RemoveBackgroundDisabledReason::NoToolConfigured)
    );
    assert_eq!(no_tool.hint_key(), Some("matte-segment-setup-hint"));

    // 3. Locked Image layer -> visible, disabled + locked hint.
    let locked = evaluate_remove_background_action(&locked_img, true, false);
    assert!(locked.visible);
    assert!(!locked.enabled);
    assert_eq!(
        locked.disabled_reason,
        Some(RemoveBackgroundDisabledReason::LayerLocked)
    );
    assert_eq!(locked.hint_key(), Some("inspector-layer-locked-hint"));

    // 4. Active matte job in progress -> visible, disabled + running hint.
    let busy = evaluate_remove_background_action(&unlocked_img, true, true);
    assert!(busy.visible);
    assert!(!busy.enabled);
    assert_eq!(
        busy.disabled_reason,
        Some(RemoveBackgroundDisabledReason::JobInProgress)
    );
    assert_eq!(busy.hint_key(), Some("matte-segment-running-hint"));

    // 5. Text layer -> not shown in Layer Inspector Remove Background controls.
    let text_state = evaluate_remove_background_action(&text_layer, true, false);
    assert!(!text_state.visible);
    assert!(!text_state.enabled);
    assert_eq!(
        text_state.disabled_reason,
        Some(RemoveBackgroundDisabledReason::NotImageLayer)
    );
    assert_eq!(text_state.hint_key(), None);

    // 6. Request builder produces validated MatteSegmentRequest for unlocked Image layers.
    let req_replace = build_inspector_matte_segment_request(
        "comp-main",
        "page-1",
        &unlocked_img,
        MatteApplyMode::ReplaceLayerAsset,
        Some("proj.matte.local".to_string()),
    )
    .expect("unlocked image layer builds ReplaceLayerAsset request");
    req_replace.validate().expect("built request validates");
    assert_eq!(req_replace.asset_id.as_deref(), Some("media-src"));
    assert_eq!(req_replace.composition_id.as_deref(), Some("comp-main"));
    assert_eq!(req_replace.page_id.as_deref(), Some("page-1"));
    assert_eq!(req_replace.layer_id.as_deref(), Some("layer-subject"));
    assert_eq!(req_replace.tool_id.as_deref(), Some("proj.matte.local"));
    assert_eq!(req_replace.apply_mode, MatteApplyMode::ReplaceLayerAsset);

    let req_above = build_inspector_matte_segment_request(
        "comp-main",
        "page-1",
        &unlocked_img,
        MatteApplyMode::AddLayerAbove,
        None,
    )
    .expect("unlocked image layer builds AddLayerAbove request");
    assert_eq!(req_above.apply_mode, MatteApplyMode::AddLayerAbove);

    // Locked layer refuses ReplaceLayerAsset; text layer refuses all modes.
    assert!(
        build_inspector_matte_segment_request(
            "comp-main",
            "page-1",
            &locked_img,
            MatteApplyMode::ReplaceLayerAsset,
            None,
        )
        .is_none(),
        "locked image layer must not build ReplaceLayerAsset request"
    );
    assert!(
        build_inspector_matte_segment_request(
            "comp-main",
            "page-1",
            &text_layer,
            MatteApplyMode::ReplaceLayerAsset,
            None,
        )
        .is_none(),
        "text layer must not build matte_segment request"
    );
}

#[test]
fn command_palette_remove_background_enables_disables_and_shows_setup_hint_in_en_and_es() {
    assert_eq!(PALETTE_CMD_REMOVE_BACKGROUND_ID, "layer.remove_background");

    let mut catalog = I18nCatalog::bundled().expect("bundled locales");

    let make_registry = |enabled: bool| CommandRegistryResponse {
        schema_version: 1,
        active_project: Some("/tmp/demo".to_string()),
        commands: vec![CommandDescriptor {
            id: PALETTE_CMD_REMOVE_BACKGROUND_ID.to_string(),
            title_key: "cmd-layer-remove-background-title".to_string(),
            category_key: "cmd-category-layer".to_string(),
            keywords: vec![
                "remove".to_string(),
                "background".to_string(),
                "cutout".to_string(),
                "matte".to_string(),
                "quitar".to_string(),
                "fondo".to_string(),
                "recorte".to_string(),
            ],
            shortcut: None,
            enabled,
            requires_project: true,
            args: Vec::new(),
        }],
        projects: Vec::new(),
    };

    // 1. Disabled when no matte_segment tool configured -> shows localized setup hint subtitle.
    let disabled_reg = make_registry(false);
    let en_disabled_items =
        build_palette_items(&catalog, Some(&disabled_reg), &[], Some(Path::new("/tmp/demo")));
    let en_disabled = en_disabled_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_REMOVE_BACKGROUND_ID)
        .expect("layer.remove_background in English palette");
    assert_eq!(en_disabled.action, PaletteAction::RemoveBackground);
    assert!(!en_disabled.enabled);
    assert_eq!(
        en_disabled.title,
        catalog.lookup("cmd-layer-remove-background-title")
    );
    assert_eq!(en_disabled.category, catalog.lookup("cmd-category-layer"));
    assert_eq!(
        en_disabled.subtitle.as_deref(),
        Some(catalog.lookup("matte-segment-setup-hint").as_str())
    );

    let en_matches = filter_palette_items(&en_disabled_items, "remove background");
    assert!(
        en_matches
            .iter()
            .any(|m| m.item.id == PALETTE_CMD_REMOVE_BACKGROUND_ID),
        "Command Palette search must find Remove Background"
    );

    // 2. Enabled when matte_segment tool configured -> enabled=true and no setup hint subtitle.
    let enabled_reg = make_registry(true);
    let en_enabled_items =
        build_palette_items(&catalog, Some(&enabled_reg), &[], Some(Path::new("/tmp/demo")));
    let en_enabled = en_enabled_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_REMOVE_BACKGROUND_ID)
        .expect("enabled layer.remove_background");
    assert_eq!(en_enabled.action, PaletteAction::RemoveBackground);
    assert!(en_enabled.enabled);
    assert_eq!(en_enabled.subtitle, None);

    // 3. Offline fallback (`registry: None`) disables Remove Background with setup hint.
    let offline_items = build_palette_items(&catalog, None, &[], None);
    let offline = offline_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_REMOVE_BACKGROUND_ID)
        .expect("offline palette includes disabled Remove Background");
    assert_eq!(offline.action, PaletteAction::RemoveBackground);
    assert!(!offline.enabled);
    assert_eq!(
        offline.subtitle.as_deref(),
        Some(catalog.lookup("matte-segment-setup-hint").as_str())
    );

    // 4. Spanish locale renders distinct title, category, and setup hint.
    catalog.set_locale("es").expect("switch to es");
    let es_items =
        build_palette_items(&catalog, Some(&disabled_reg), &[], Some(Path::new("/tmp/demo")));
    let es_disabled = es_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_REMOVE_BACKGROUND_ID)
        .expect("layer.remove_background in Spanish palette");
    assert_eq!(es_disabled.action, PaletteAction::RemoveBackground);
    assert!(!es_disabled.enabled);
    assert_ne!(es_disabled.title, en_disabled.title);
    assert_ne!(es_disabled.category, en_disabled.category);
    assert_ne!(es_disabled.subtitle, en_disabled.subtitle);
    assert_eq!(
        es_disabled.subtitle.as_deref(),
        Some(catalog.lookup("matte-segment-setup-hint").as_str())
    );

    let es_matches = filter_palette_items(&es_items, "quitar fondo");
    assert!(
        es_matches
            .iter()
            .any(|m| m.item.id == PALETTE_CMD_REMOVE_BACKGROUND_ID),
        "Spanish Command Palette search must find `quitar fondo`"
    );
}

#[tokio::test]
async fn daemon_connection_and_bridge_matte_segment_end_to_end() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let proj_dir = projects_dir.join("matte-ui-demo");
    let fixtures_dir = tmp.path().join("fixtures");
    fs::create_dir_all(&runtime_dir).expect("rt");
    fs::create_dir_all(&config_dir).expect("cfg");
    fs::create_dir_all(&fixtures_dir).expect("fixtures");

    let src_png = fixtures_dir.join("source.png");
    let cutout_png = fixtures_dir.join("cutout.png");
    write_test_rgba_png(&src_png);
    write_test_rgba_png(&cutout_png);

    // Initialize project with an Image layer referencing `media-src`.
    let (_, mut project) =
        init_project_in_dir(&proj_dir, "Matte UI Demo", "2026-12-21T00:00:00Z")
            .expect("init project");
    let imported = smart_media_import(
        &proj_dir,
        &src_png,
        "media-src",
        ImportOptions::default(),
    )
    .expect("import source PNG");
    let src_disk = resolve_smart_media_path(&proj_dir, &imported).expect("resolve source path");
    let src_sha_before = sha256_file(&src_disk).expect("sha256 source");
    project.media.insert(imported.id.clone(), imported);

    let layer = sample_image_layer(false);
    let expected_transform = layer.transform;
    let page = Page {
        id: "page-1".to_string(),
        name: "Slide 1".to_string(),
        width: 1080,
        height: 1080,
        background: ColorRgba {
            r: 0.05,
            g: 0.05,
            b: 0.08,
            a: 1.0,
        },
        layers: vec![layer.clone()],
    };
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static { pages: vec![page] },
        },
    );
    save_project_dir(&proj_dir, &project).expect("save project");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(ensure_zondad_binary()),
    };

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");
    conn.open_project(&proj_dir, Some(&config_dir))
        .await
        .expect("open project");

    // 1. Before configuring a matte_segment tool, `layer.remove_background` is disabled and start fails cleanly.
    let reg_before = conn
        .list_commands(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("list_commands before tool");
    let cmd_before = reg_before
        .commands
        .iter()
        .find(|c| c.id == PALETTE_CMD_REMOVE_BACKGROUND_ID)
        .expect("layer.remove_background advertised");
    assert!(!cmd_before.enabled);

    let req = build_inspector_matte_segment_request(
        "comp-main",
        "page-1",
        &layer,
        MatteApplyMode::ReplaceLayerAsset,
        None,
    )
    .expect("build matte request");

    assert!(
        conn.start_matte_segment_job(&proj_dir, &req, Some(&config_dir))
            .await
            .is_err(),
        "start_matte_segment_job without configured tool must return error"
    );

    // Path traversal guard on DaemonConnection::start_matte_segment_job.
    assert!(
        conn.start_matte_segment_job(Path::new("../escape"), &req, Some(&config_dir))
            .await
            .is_err()
    );

    // 2. Install project-local mock matte_segment tool & reload plugins -> enabled!
    let mock_bin = ensure_mock_media_tool_binary();
    let tool_dir = proj_dir.join("plugins").join("local-matte");
    fs::create_dir_all(&tool_dir).expect("create plugin dir");
    let tool_manifest = json!({
        "schema_version": 1,
        "id": "proj.matte.ui-mock",
        "name": "UI Mock Matte",
        "version": "1.0.0",
        "kind": "matte_segment",
        "output_format": "binary_artifact",
        "backend": {
            "type": "subprocess",
            "binary": mock_bin.to_string_lossy(),
            "args_template": [
                "--input-image", "{input_image_path}",
                "--out", "{output_path}",
                "--fixture", cutout_png.to_string_lossy()
            ],
            "env": {},
            "timeout_ms": 30000,
            "max_output_bytes": 4194304,
            "output_extension": "png"
        }
    });
    fs::write(
        tool_dir.join("tool.json"),
        serde_json::to_vec_pretty(&tool_manifest).expect("serialize tool.json"),
    )
    .expect("write tool.json");

    conn.reload_plugins(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("reload plugins");
    let reg_after = conn
        .list_commands(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("list_commands after tool");
    let cmd_after = reg_after
        .commands
        .iter()
        .find(|c| c.id == PALETTE_CMD_REMOVE_BACKGROUND_ID)
        .expect("layer.remove_background advertised");
    assert!(cmd_after.enabled);

    // 3. Dispatch `BridgeCommand::StartMatteSegmentJob` through `DaemonBridge` and observe Succeeded.
    let (bridge, initial) =
        DaemonBridge::start(paths, Some(proj_dir.clone()), Duration::from_secs(5));
    assert!(matches!(
        initial,
        Some(BridgeEvent::Connected { ws_live: true, .. })
    ));

    // Verify invalid request via BridgeCommand produces ActionError(MediaJob).
    let bad_req = zonda_proto::MatteSegmentRequest {
        asset_id: None,
        composition_id: None,
        page_id: None,
        layer_id: None,
        tool_id: None,
        foreground_hint: None,
        apply_mode: MatteApplyMode::ImportOnly,
    };
    let bad_ev = bridge.send_blocking(
        BridgeCommand::StartMatteSegmentJob {
            project_dir: proj_dir.canonicalize().expect("canonical project"),
            request: bad_req,
        },
        Duration::from_secs(3),
    );
    assert!(
        matches!(
            bad_ev,
            Some(BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::MediaJob,
                ..
            })
        ),
        "invalid matte request must emit ActionError(MediaJob), got {bad_ev:?}"
    );

    let started_ev = bridge.send_blocking(
        BridgeCommand::StartMatteSegmentJob {
            project_dir: proj_dir.canonicalize().expect("canonical project"),
            request: req,
        },
        Duration::from_secs(5),
    );
    let job_id = match started_ev {
        Some(BridgeEvent::MediaJobUpdated { job }) => job.job_id,
        other => panic!("expected BridgeEvent::MediaJobUpdated, got {other:?}"),
    };

    let mut succeeded_asset_id: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && succeeded_asset_id.is_none() {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MediaJobUpdated { job } = ev
                && job.job_id == job_id
            {
                match job.state {
                    MediaJobState::Succeeded { asset_id, .. } => {
                        succeeded_asset_id = Some(asset_id);
                        break;
                    }
                    MediaJobState::Failed { reason } => {
                        panic!("matte_segment job unexpectedly failed: {reason}");
                    }
                    _ => {}
                }
            }
        }
        if succeeded_asset_id.is_none() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    let cutout_asset_id = succeeded_asset_id.expect("expected MediaJobState::Succeeded via bridge");
    assert_ne!(cutout_asset_id, "media-src");

    // Verify updated layer on disk preserves Transform2D and source SHA-256 is unchanged.
    let (_, updated) = load_project_dir(&proj_dir).expect("reload updated project");
    let updated_layer = &updated.compositions["comp-main"].pages()[0].layers[0];
    assert_eq!(
        updated_layer.content,
        LayerKind::Image {
            media_id: cutout_asset_id
        }
    );
    assert_eq!(updated_layer.transform, expected_transform);
    assert_eq!(sha256_file(&src_disk).expect("re-hash source"), src_sha_before);

    conn.shutdown().await.expect("shutdown zondad");
}

#[test]
fn zonda_ui_layer_firewall_has_zero_forbidden_crate_imports() {
    let ui_root = repo_root().join("crates").join("zonda-ui");
    let cargo_toml =
        fs::read_to_string(ui_root.join("Cargo.toml")).expect("read zonda-ui Cargo.toml");

    for forbidden in ["zondad", "zonda-plugin", "zonda-acp", "zonda-engine"] {
        assert!(
            !cargo_toml.contains(forbidden),
            "layer firewall violation: crates/zonda-ui/Cargo.toml must not depend on `{forbidden}`"
        );
    }

    fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    collect_rs(&p, out);
                } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
                    out.push(p);
                }
            }
        }
    }

    let mut src_files = Vec::new();
    collect_rs(&ui_root.join("src"), &mut src_files);
    assert!(!src_files.is_empty());

    for file in src_files {
        let content = fs::read_to_string(&file).expect("read zonda-ui src file");
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            for forbidden in [
                "zondad::",
                "use zondad",
                "zonda_plugin::",
                "use zonda_plugin",
                "zonda_acp::",
                "use zonda_acp",
                "zonda_engine::",
                "use zonda_engine",
            ] {
                assert!(
                    !trimmed.contains(forbidden),
                    "layer firewall violation in {}: found `{forbidden}` in `{trimmed}`",
                    file.display()
                );
            }
        }
    }
}

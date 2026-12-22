//! Frozen acceptance tests for Issue #137 (`zonda-ui` Generate Image drawer state, Fluent BCP-47
//! `en`/`es` copy, Command Palette entry, `DaemonBridge` / `DaemonConnection` tool discovery and
//! generation dispatch, and headless UI verification with `warnings == []` and zero golden drift).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use image::GenericImageView;
use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, LayerKind,
    Page, init_project_in_dir, load_project_dir, save_project_dir,
};
use zonda_proto::{ImageGenPlacement, ImageGenRequest, MAX_IMAGE_GEN_PROMPT_BYTES};
use zonda_ui::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, CommandDescriptor, CommandRegistryResponse,
    DaemonBridge, DaemonConnection, DaemonPaths, MediaJobState, MediaToolSummary,
    SearchableProject,
};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::image_gen::{IMAGE_GEN_ASPECT_RATIOS, ImageGenDrawerState};
use zonda_ui::palette::{
    PALETTE_CMD_GENERATE_IMAGE_ID, PaletteAction, build_palette_items, filter_palette_items,
};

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
    assert!(
        candidate.is_file(),
        "expected built binary at {}",
        candidate.display()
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

fn seed_ui_project(project_path: &Path, mock_tool_bin: Option<&Path>) -> PathBuf {
    let (canonical, mut project) =
        init_project_in_dir(project_path, "UI ImageGen Studio", "2026-12-20T00:00:00Z")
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

    if let Some(bin) = mock_tool_bin {
        let manifest_path = canonical
            .join("plugins")
            .join("mock-ui-image")
            .join("tool.json");
        fs::create_dir_all(manifest_path.parent().expect("parent")).expect("mkdir plugin dir");
        let manifest = json!({
            "schema_version": 1,
            "id": "mock.ui.image",
            "name": "Mock UI ImageGen",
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
    assert_eq!(a.dimensions(), b.dimensions());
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
fn fluent_i18n_localizes_all_image_gen_copy_in_en_and_es() {
    let catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    let required_keys = [
        "image-gen-open-button",
        "image-gen-drawer-title",
        "image-gen-drawer-close",
        "image-gen-tool-label",
        "image-gen-prompt-label",
        "image-gen-prompt-placeholder",
        "image-gen-negative-prompt-label",
        "image-gen-aspect-ratio-label",
        "image-gen-place-on-page-label",
        "image-gen-submit-button",
        "image-gen-setup-hint-title",
        "image-gen-setup-hint-body",
        "image-gen-open-providers-button",
        "image-gen-started-notice",
        "image-gen-err-empty-prompt",
        "image-gen-err-prompt-too-long",
        "image-gen-err-no-tool",
        "image-gen-palette-subtitle-ready",
        "image-gen-palette-subtitle-setup",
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
            "Fluent key `{key}` must be localized differently in en (`{en}`) and es (`{es}`)"
        );
    }
}

#[test]
fn image_gen_drawer_state_and_command_palette_entry_enforce_validation_and_setup_hint() {
    assert_eq!(IMAGE_GEN_ASPECT_RATIOS, ["1:1", "4:5", "9:16", "16:9"]);
    assert_eq!(PALETTE_CMD_GENERATE_IMAGE_ID, "media.generate_image");

    // 1. Drawer starts closed with no tools configured so existing desktop goldens are untouched.
    let mut drawer = ImageGenDrawerState::new();
    assert!(!drawer.is_open());
    assert!(drawer.tools().is_empty());
    assert!(!drawer.has_configured_tools());
    assert_eq!(drawer.selected_tool_id(), None);
    assert!(drawer.prompt_input().is_empty());
    assert!(drawer.negative_prompt_input().is_empty());
    assert!(IMAGE_GEN_ASPECT_RATIOS.contains(&drawer.aspect_ratio()));

    drawer.open();
    assert!(drawer.is_open());
    drawer.close();
    assert!(!drawer.is_open());
    assert!(drawer.toggle());
    assert!(drawer.is_open());

    // 2. Without configured tools, build_request returns Fluent error key `image-gen-err-no-tool`.
    drawer.set_prompt_input("editorial poster".to_string());
    assert_eq!(drawer.build_request(None), Err("image-gen-err-no-tool"));

    // 3. `set_tools` filters strictly to `kind == "image_gen"` and auto-selects first tool.
    drawer.set_tools(vec![
        MediaToolSummary {
            id: "zonda.tool.whisper".to_string(),
            name: "Whisper".to_string(),
            kind: "transcribe".to_string(),
            backend_kind: "subprocess".to_string(),
        },
        MediaToolSummary {
            id: "user.image.byok".to_string(),
            name: "Cloud ImageGen".to_string(),
            kind: "image_gen".to_string(),
            backend_kind: "http_async".to_string(),
        },
        MediaToolSummary {
            id: "user.image.local".to_string(),
            name: "Local ImageGen".to_string(),
            kind: "image_gen".to_string(),
            backend_kind: "subprocess".to_string(),
        },
    ]);
    assert!(drawer.has_configured_tools());
    assert_eq!(drawer.tools().len(), 2);
    assert_eq!(drawer.selected_tool_id(), Some("user.image.byok"));

    drawer.select_tool("user.image.local".to_string());
    assert_eq!(drawer.selected_tool_id(), Some("user.image.local"));

    // 4. Empty & oversized prompts rejected with Fluent error keys.
    drawer.set_prompt_input("   ".to_string());
    assert_eq!(drawer.build_request(None), Err("image-gen-err-empty-prompt"));

    drawer.set_prompt_input("a".repeat(MAX_IMAGE_GEN_PROMPT_BYTES + 1));
    assert_eq!(
        drawer.build_request(None),
        Err("image-gen-err-prompt-too-long")
    );

    // 5. Valid request honors aspect_ratio, negative_prompt, and place_on_active_page toggle.
    drawer.set_prompt_input("warm architectural poster".to_string());
    drawer.set_negative_prompt_input("watermark".to_string());
    drawer.set_aspect_ratio("4:5".to_string());
    drawer.set_place_on_active_page(true);
    assert!(drawer.place_on_active_page());

    let placement = ImageGenPlacement {
        deliverable_id: "deliv-hero".to_string(),
        page_index: 0,
        layer_name: Some("Generated Image".to_string()),
    };
    let placed_req = drawer
        .build_request(Some(placement.clone()))
        .expect("valid placed ImageGenRequest");
    placed_req
        .validate()
        .expect("built request must pass zonda-proto validation");
    assert_eq!(placed_req.tool_id.as_deref(), Some("user.image.local"));
    assert_eq!(placed_req.prompt, "warm architectural poster");
    assert_eq!(placed_req.negative_prompt.as_deref(), Some("watermark"));
    assert_eq!(placed_req.aspect_ratio.as_deref(), Some("4:5"));
    assert_eq!(placed_req.placement, Some(placement.clone()));

    drawer.set_place_on_active_page(false);
    assert!(!drawer.place_on_active_page());
    let unplaced_req = drawer
        .build_request(Some(placement))
        .expect("valid unplaced ImageGenRequest");
    assert_eq!(unplaced_req.placement, None);

    drawer.set_status_message(Some("Started".to_string()));
    assert_eq!(drawer.status_message(), Some("Started"));
    drawer.set_error_message(Some("Error".to_string()));
    assert_eq!(drawer.error_message(), Some("Error"));

    // 6. Command Palette exposes localized `PaletteAction::OpenImageGen` in `en` and `es`.
    let mut catalog = I18nCatalog::bundled().expect("bundled catalog");
    let reg = CommandRegistryResponse {
        schema_version: 1,
        active_project: Some("/tmp/projects/alpha".to_string()),
        commands: vec![CommandDescriptor {
            id: "project.create".to_string(),
            title_key: "cmd-project-create-title".to_string(),
            category_key: "cmd-category-project".to_string(),
            keywords: vec!["new".to_string()],
            shortcut: None,
            enabled: true,
            requires_project: false,
            args: vec![],
        }],
        projects: vec![SearchableProject {
            path: "/tmp/projects/alpha".to_string(),
            title: "Alpha".to_string(),
            last_opened: "2026-12-20T00:00:00Z".to_string(),
            is_active: true,
        }],
    };
    let en_items = build_palette_items(
        &catalog,
        Some(&reg),
        &[],
        Some(Path::new("/tmp/projects/alpha")),
    );
    let en_gen = en_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_GENERATE_IMAGE_ID)
        .expect("palette must include Generate Image item for active project");
    assert_eq!(en_gen.action, PaletteAction::OpenImageGen);
    assert!(en_gen.enabled);
    assert!(
        filter_palette_items(&en_items, "generate")
            .iter()
            .any(|m| m.item.action == PaletteAction::OpenImageGen),
        "fuzzy search `generate` must match OpenImageGen"
    );

    catalog.set_locale("es").expect("switch to es");
    let es_items = build_palette_items(
        &catalog,
        Some(&reg),
        &[],
        Some(Path::new("/tmp/projects/alpha")),
    );
    let es_gen = es_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_GENERATE_IMAGE_ID)
        .expect("es palette must include Generate Image item");
    assert_eq!(es_gen.action, PaletteAction::OpenImageGen);
    assert_ne!(
        en_gen.title, es_gen.title,
        "Generate Image palette title must localize between en and es"
    );
}

#[tokio::test]
async fn daemon_bridge_lists_image_gen_tools_starts_generation_and_rejects_traversal() {
    let zondad_bin = ensure_zondad_binary();
    let mock_tool_bin = ensure_mock_media_tool_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let proj_dir = seed_ui_project(&projects_dir.join("ui-image-gen-bridge"), Some(&mock_tool_bin));
    let paths = DaemonPaths {
        runtime_dir,
        config_dir: config_dir.clone(),
        projects_dir,
        daemon_bin_override: Some(zondad_bin),
    };

    // 1. Direct DaemonConnection traversal rejection + tool listing.
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");
    assert!(
        conn.list_media_tools(Some(Path::new("../escape")), None)
            .await
            .is_err(),
        "list_media_tools must reject traversal project_dir"
    );
    assert!(
        conn.start_image_gen(
            Path::new("../escape"),
            &ImageGenRequest {
                tool_id: Some("mock.ui.image".to_string()),
                prompt: "traversal".to_string(),
                negative_prompt: None,
                width: None,
                height: None,
                aspect_ratio: Some("1:1".to_string()),
                seed: None,
                reference_asset_ids: Vec::new(),
                placement: None,
            },
            None,
        )
        .await
        .is_err(),
        "start_image_gen must reject traversal project_dir"
    );

    let tools = conn
        .list_media_tools(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("list_media_tools");
    assert!(
        tools
            .iter()
            .any(|t| t.id == "mock.ui.image" && t.kind == "image_gen" && t.backend_kind == "subprocess"),
        "expected mock.ui.image in list_media_tools, got: {tools:?}"
    );

    // 2. DaemonBridge roundtrip for ListMediaTools + StartImageGen + invalid request error.
    let (bridge, initial) = DaemonBridge::start(paths, Some(proj_dir.clone()), Duration::from_secs(5));
    assert!(matches!(
        initial,
        Some(BridgeEvent::Connected { ws_live: true, .. })
    ));

    let loaded_ev = bridge.send_blocking(BridgeCommand::ListMediaTools, Duration::from_secs(3));
    match loaded_ev {
        Some(BridgeEvent::MediaToolsLoaded { tools }) => {
            assert!(
                tools
                    .iter()
                    .any(|t| t.id == "mock.ui.image" && t.kind == "image_gen"),
                "MediaToolsLoaded must contain mock.ui.image: {tools:?}"
            );
        }
        other => panic!("expected MediaToolsLoaded, got {other:?}"),
    }

    let bad_ev = bridge.send_blocking(
        BridgeCommand::StartImageGen {
            project_dir: proj_dir.clone(),
            request: ImageGenRequest {
                tool_id: Some("mock.ui.image".to_string()),
                prompt: "".to_string(),
                negative_prompt: None,
                width: None,
                height: None,
                aspect_ratio: None,
                seed: None,
                reference_asset_ids: Vec::new(),
                placement: None,
            },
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
        "empty prompt must return ActionError(MediaJob), got {bad_ev:?}"
    );

    let started_ev = bridge.send_blocking(
        BridgeCommand::StartImageGen {
            project_dir: proj_dir.clone(),
            request: ImageGenRequest {
                tool_id: Some("mock.ui.image".to_string()),
                prompt: "studio hero via UI bridge".to_string(),
                negative_prompt: None,
                width: None,
                height: None,
                aspect_ratio: Some("1:1".to_string()),
                seed: Some(137),
                reference_asset_ids: Vec::new(),
                placement: Some(ImageGenPlacement {
                    deliverable_id: "deliv-hero".to_string(),
                    page_index: 0,
                    layer_name: Some("UI Generated Hero".to_string()),
                }),
            },
        },
        Duration::from_secs(5),
    );
    let job_id = match started_ev {
        Some(BridgeEvent::ImageGenStarted { job }) => {
            assert_eq!(job.tool_id, "mock.ui.image");
            assert_eq!(job.tool_kind, "image_gen");
            job.job_id
        }
        other => panic!("expected ImageGenStarted, got {other:?}"),
    };

    // Wait for completion via daemon list_media_jobs and confirm Smart Media + Layer persisted.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut final_asset = None;
    while Instant::now() < deadline {
        let jobs = conn
            .list_media_jobs(&proj_dir)
            .await
            .expect("list_media_jobs");
        if let Some(found) = jobs.into_iter().find(|j| j.job_id == job_id) {
            match found.state {
                MediaJobState::Succeeded {
                    asset_id,
                    relative_path,
                } => {
                    final_asset = Some((asset_id, relative_path));
                    break;
                }
                MediaJobState::Failed { reason } => {
                    panic!("UI bridge image_gen job failed: {reason}");
                }
                _ => {}
            }
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let (asset_id, rel_path) = final_asset.expect("UI bridge image_gen job must succeed");
    assert!(rel_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    assert!(proj_dir.join(&rel_path).is_file());

    let (_, proj) = load_project_dir(&proj_dir).expect("load persisted project");
    assert!(proj.media.contains_key(&asset_id));
    let pages = match &proj.compositions["comp-hero"].body {
        CompositionKind::Static { pages } => pages,
        CompositionKind::Timed { .. } => panic!("expected static"),
    };
    assert!(
        pages[0].layers.iter().any(|l| {
            l.name == "UI Generated Hero"
                && l.content
                    == LayerKind::Image {
                        media_id: asset_id.clone(),
                    }
        }),
        "UI bridge image_gen must place undoable Image Layer on active Page"
    );

    conn.shutdown().await.expect("shutdown zondad");
}

#[test]
fn headless_zonda_ui_runs_cleanly_with_zero_warnings_and_preserves_existing_desktop_goldens() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_zondad_binary();
    let mock_tool_bin = ensure_mock_media_tool_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let catalog = I18nCatalog::bundled().expect("bundled catalog");
    let configured_proj =
        seed_ui_project(&projects_dir.join("configured-headless"), Some(&mock_tool_bin));

    // Script opens Smart Media sidebar tab on the project with a configured image_gen tool.
    let open_media_script = tmp.path().join("open_media.json");
    fs::write(
        &open_media_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-media", "hold": 0.02}
        ]"#,
    )
    .expect("write script");

    for locale in ["en", "es"] {
        let snap = tmp.path().join(format!("image_gen_media_{locale}.png"));
        let tree_path = tmp.path().join(format!("image_gen_media_{locale}.json"));
        let out = Command::new(&ui_bin)
            .env("ZONDA_DAEMON_BIN", &zondad_bin)
            .args([
                "--script",
                open_media_script.to_str().expect("script str"),
                "--snap",
                snap.to_str().expect("snap str"),
                "--tree",
                tree_path.to_str().expect("tree str"),
                "--fps",
                "120",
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
                configured_proj.to_str().expect("configured proj"),
                "--deliverable",
                "deliv-hero",
                "--layout",
                "chat-first",
                "--locale",
                locale,
            ])
            .output()
            .expect("run zonda-ui headless");
        assert!(
            out.status.success(),
            "zonda-ui headless ({locale}) failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let tree: Value =
            serde_json::from_str(&fs::read_to_string(&tree_path).expect("read tree"))
                .expect("parse tree");
        assert_eq!(
            tree["warnings"],
            Value::Array(vec![]),
            "headless zonda-ui ({locale}) must have warnings == [], got: {}",
            tree["warnings"]
        );

        let expected_btn = catalog
            .lookup_exact_locale(locale, "image-gen-open-button")
            .expect("localized image-gen-open-button");
        let mut texts = Vec::new();
        collect_tree_strings(&tree, &mut texts);
        assert!(
            texts.iter().any(|t| t.contains(&expected_btn)),
            "Smart Media sidebar ({locale}) must show localized Generate Image trigger `{expected_btn}` when an image_gen tool is configured"
        );
    }

    // Verify empty-workspace shell still has zero warnings and zero drift from protected desktop golden.
    let empty_rt = tmp.path().join("empty-rt");
    let empty_cfg = tmp.path().join("empty-cfg");
    let empty_proj = tmp.path().join("empty-projects");
    let empty_snap = tmp.path().join("shell_en_check.png");
    let empty_tree_path = tmp.path().join("shell_en_check.json");
    let empty_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            empty_snap.to_str().expect("empty snap"),
            "--tree",
            empty_tree_path.to_str().expect("empty tree"),
            "--fps",
            "120",
            "--at",
            "0.2",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            empty_rt.to_str().expect("empty rt"),
            "--config-dir",
            empty_cfg.to_str().expect("empty cfg"),
            "--projects-dir",
            empty_proj.to_str().expect("empty proj"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run empty shell headless");
    assert!(empty_out.status.success(), "empty shell headless failed");
    let empty_tree: Value =
        serde_json::from_str(&fs::read_to_string(&empty_tree_path).expect("read empty tree"))
            .expect("parse empty tree");
    assert_eq!(empty_tree["warnings"], Value::Array(vec![]));

    let golden_path = repo_root()
        .join("tests")
        .join("snapshots")
        .join("u2a_chat_first_en_golden.png");
    let rendered = image::open(&empty_snap).expect("open empty snap");
    let golden = image::open(&golden_path).expect("open desktop golden");
    let (psnr, max_delta) = compute_psnr_and_max_delta(&rendered, &golden);
    assert!(
        max_delta <= 2 || psnr >= 45.0,
        "desktop shell drifted from golden: max_delta={max_delta}, psnr={psnr:.2} dB"
    );

    shutdown_test_daemon(&runtime_dir);
    shutdown_test_daemon(&empty_rt);
}

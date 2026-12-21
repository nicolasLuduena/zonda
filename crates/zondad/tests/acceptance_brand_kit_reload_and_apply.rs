use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use tempfile::TempDir;
use tokio::net::TcpStream;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat, Layer,
    LayerKind, LayerProperty, PROJECT_FILE_NAME, Page, Project, TextAlignment, TextStyle,
    Transform2D, Variable, VariableId, VariableValue, eval_deliverable, init_project_in_dir,
    save_project_dir,
};
use zonda_plugin::{
    BRAND_KIT_EXT_NAMESPACE, BRAND_KIT_LOGO_VARIABLE_ID, BRAND_KIT_MANIFEST_FILE_NAME,
    BRAND_KIT_VOICE_NOTES_VARIABLE_ID, BUILTIN_BRAND_KIT_COBALT_ID, BUILTIN_BRAND_KIT_STUDIO_ID,
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginSource, PluginWarningCode,
    brand_kit_color_variable_id, brand_kit_font_size_variable_id, brand_kit_font_variable_id,
    builtin_brand_kit_manifests, read_applied_brand_kit,
};
use zonda_proto::{Command, Transaction};
use zonda_render::{
    OffscreenGpu, RgbaImageBuffer, SceneRenderer, ViewportDrawParams, decode_png_bytes,
    encode_png_bytes,
};
use zondad::{
    DaemonClient, DaemonConfig, DocumentMirror, MirrorSyncOutcome, RunningDaemon, start_daemon,
};

async fn spawn_test_daemon(tmp: &Path) -> (RunningDaemon, PathBuf, PathBuf) {
    let runtime_dir = tmp.join("runtime");
    let config_dir = tmp.join("config");
    let projects_dir = tmp.join("projects");
    fs::create_dir_all(&config_dir).expect("create config dir");
    fs::create_dir_all(&projects_dir).expect("create projects dir");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start zondad");

    (daemon, config_dir, projects_dir)
}

fn seed_project_with_text_card(dir: &Path) -> PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(dir, "Brand Kit Card Project", "2026-12-15T00:00:00Z")
            .expect("init project");

    project.compositions.insert(
        "comp-card".to_string(),
        Composition {
            id: "comp-card".to_string(),
            name: "Brand Card".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Card".to_string(),
                    width: 320,
                    height: 160,
                    background: ColorRgba::from_u8(12, 14, 18, 255),
                    layers: vec![Layer {
                        id: "headline".to_string(),
                        name: "Headline".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 160.0,
                            y: 80.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "ZONDA".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 56.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(300.0),
                            },
                        },
                    }],
                }],
            },
        },
    );

    project.deliverables.insert(
        "deliv-card".to_string(),
        Deliverable {
            id: "deliv-card".to_string(),
            name: "Card PNG".to_string(),
            composition_id: "comp-card".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 160,
            copy_docs: Vec::new(),
        },
    );

    let _ = save_project_dir(&canonical_dir, &project).expect("save seeded project");
    canonical_dir
}

fn export_deliverable_png(
    gpu: &OffscreenGpu,
    renderer: &mut SceneRenderer,
    project_dir: &Path,
    project: &Project,
    filename: &str,
) -> RgbaImageBuffer {
    let scene = eval_deliverable(project, "deliv-card").expect("eval deliverable");
    let params = ViewportDrawParams::full_target(
        scene.canvas_width,
        scene.canvas_height,
        wgpu::TextureFormat::Bgra8Unorm,
        true,
    );
    let rendered = gpu
        .render_scene_offscreen(renderer, project_dir, &scene, &params)
        .expect("render offscreen");
    let png_bytes = encode_png_bytes(&rendered).expect("encode png");
    let exports_dir = project_dir.join(EXPORTS_DIR_NAME);
    fs::create_dir_all(&exports_dir).expect("create exports dir");
    let out_path = exports_dir.join(filename);
    fs::write(&out_path, &png_bytes).expect("write exported png");
    decode_png_bytes(&fs::read(&out_path).expect("read exported png")).expect("decode exported png")
}

fn count_dominant_channel_pixels(img: &RgbaImageBuffer, channel: usize) -> usize {
    let mut count = 0usize;
    for px in img.pixels.as_chunks::<4>().0 {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        let is_match = match channel {
            0 => r >= 180 && g <= 90 && b <= 90,
            1 => g >= 180 && r <= 90 && b <= 90,
            2 => b >= 180 && r <= 90 && g <= 90,
            _ => false,
        };
        if is_match {
            count += 1;
        }
    }
    count
}

fn write_json(path: &Path, json: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, json).expect("write json");
}

async fn send_raw_http(
    port: u16,
    method: Method,
    path: &str,
    host: &str,
    auth: Option<&str>,
    origin: Option<&str>,
    body: &str,
) -> (StatusCode, String) {
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect loopback");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .expect("http handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, host)
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = auth {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(orig) = origin {
        builder = builder.header(ORIGIN, orig);
    }
    let req = builder
        .body(Full::new(Bytes::from(body.to_string())))
        .expect("build request");
    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn brand_kit_startup_discovery_manual_reload_and_project_override_in_zondad() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("config");
    let global_plugins = config_dir.join(PLUGINS_DIR_NAME);

    // Seed global Brand Kit BEFORE starting zondad to verify startup loading.
    write_json(
        &global_plugins.join("global-brand.json"),
        &format!(
            r##"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "{BUILTIN_BRAND_KIT_STUDIO_ID}",
                "name": "Global Ember Brand",
                "version": "1.1.0",
                "palette": {{
                    "primary": "#20DD40"
                }},
                "typography": {{
                    "heading": "Montserrat"
                }},
                "voice_notes": "Global brand voice."
            }}"##
        ),
    );

    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = seed_project_with_text_card(&projects_dir.join("brand-reload"));

    // 1. Initial discovery sees built-ins + global override.
    let initial = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list plugins");
    assert!(initial.warnings.is_empty());
    let g_kit = initial
        .brand_kits
        .iter()
        .find(|k| k.brand_kit.id == BUILTIN_BRAND_KIT_STUDIO_ID)
        .expect("studio kit present");
    assert_eq!(g_kit.source, PluginSource::Global);
    assert_eq!(g_kit.brand_kit.name, "Global Ember Brand");

    // 2. Write a project-local Brand Kit override; cached view stays unchanged until manual Reload.
    write_json(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join("local-brand")
            .join(BRAND_KIT_MANIFEST_FILE_NAME),
        &format!(
            r##"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "{BUILTIN_BRAND_KIT_STUDIO_ID}",
                "name": "Project Campaign Brand",
                "version": "2.0.0",
                "palette": {{
                    "primary": "#F02080"
                }},
                "typography": {{
                    "heading": "Fraunces"
                }},
                "logo_path": "assets/campaign-logo.png",
                "voice_notes": "Project-specific campaign tone."
            }}"##
        ),
    );

    let before_reload = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list before reload");
    let before_kit = before_reload
        .brand_kits
        .iter()
        .find(|k| k.brand_kit.id == BUILTIN_BRAND_KIT_STUDIO_ID)
        .expect("studio kit before reload");
    assert_eq!(before_kit.source, PluginSource::Global);

    // 3. Manual Reload refreshes Brand Kits and gives project-local highest precedence.
    let reloaded = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("manual reload");
    assert!(reloaded.warnings.is_empty());
    let after_kit = reloaded
        .brand_kits
        .iter()
        .find(|k| k.brand_kit.id == BUILTIN_BRAND_KIT_STUDIO_ID)
        .expect("studio kit after reload");
    assert_eq!(after_kit.source, PluginSource::ProjectLocal);
    assert_eq!(after_kit.brand_kit.name, "Project Campaign Brand");

    // Applying the reloaded Brand Kit binds the project-local tokens atomically.
    let tx_resp = client
        .apply_brand_kit(&project_dir, BUILTIN_BRAND_KIT_STUDIO_ID, Some(&config_dir))
        .await
        .expect("apply reloaded project-local brand kit");
    assert_eq!(tx_resp.revision, 1);

    let snap = client.snapshot(&project_dir).await.expect("snapshot");
    let applied = read_applied_brand_kit(&snap.project)
        .expect("read applied brand kit")
        .expect("applied metadata present");
    assert_eq!(applied.name, "Project Campaign Brand");
    assert_eq!(
        applied.voice_notes.as_deref(),
        Some("Project-specific campaign tone.")
    );
    assert_eq!(
        snap.project.variable("font.heading").map(|v| &v.value),
        Some(&VariableValue::Font("Fraunces".to_string()))
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn switching_brand_kits_updates_exported_png_and_single_undo_and_snapshot_restore_revert_all_tokens()
{
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = seed_project_with_text_card(&projects_dir.join("brand-switch"));

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _hello = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("hello timeout")
        .expect("ws open")
        .expect("hello valid");

    let mut mirror = DocumentMirror::baseline(&client, &project_dir)
        .await
        .expect("baseline mirror");
    assert_eq!(mirror.revision(), 0);

    // 1. Activate Brand Kit A (`zonda.brand.studio-ember`, red-dominant primary).
    let apply_a = client
        .apply_brand_kit(&project_dir, BUILTIN_BRAND_KIT_STUDIO_ID, Some(&config_dir))
        .await
        .expect("apply studio-ember");
    assert_eq!(apply_a.revision, 1);

    let ws_a = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("ws diff a")
        .expect("ws open")
        .expect("diff a");
    let sync_a = mirror
        .apply_ws_message(&client, &ws_a)
        .await
        .expect("mirror sync a")
        .expect("matching project");
    assert_eq!(sync_a, MirrorSyncOutcome::Applied { revision: 1 });

    // 2. Bind headline layer properties onto the Brand Kit's Core Variables.
    let primary_id = brand_kit_color_variable_id("primary").expect("color.primary");
    let heading_font_id = brand_kit_font_variable_id("heading").expect("font.heading");
    let heading_size_id = brand_kit_font_size_variable_id("heading").expect("font_size.heading");
    let bind_tx = Transaction::new(
        "Bind headline to Brand Kit tokens",
        vec![
            Command::BindLayerVariable {
                composition_id: "comp-card".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "headline".to_string(),
                property: LayerProperty::TextColor,
                variable_id: Some(primary_id.clone()),
            },
            Command::BindLayerVariable {
                composition_id: "comp-card".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "headline".to_string(),
                property: LayerProperty::TextFontFamily,
                variable_id: Some(heading_font_id.clone()),
            },
            Command::BindLayerVariable {
                composition_id: "comp-card".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "headline".to_string(),
                property: LayerProperty::TextFontSize,
                variable_id: Some(heading_size_id.clone()),
            },
        ],
    )
    .expect("bind tx");
    let bind_resp = client
        .dispatch_tx(&project_dir, bind_tx)
        .await
        .expect("dispatch bind tx");
    assert_eq!(bind_resp.revision, 2);

    let ws_bind = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("ws diff bind")
        .expect("ws open")
        .expect("diff bind");
    let _ = mirror
        .apply_ws_message(&client, &ws_bind)
        .await
        .expect("mirror sync bind");

    let snap_ember = client.snapshot(&project_dir).await.expect("snapshot ember");
    assert_eq!(mirror.project().variables, snap_ember.project.variables);
    assert_eq!(mirror.project().ext, snap_ember.project.ext);

    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let png_ember = export_deliverable_png(
        &gpu,
        &mut renderer,
        &project_dir,
        &snap_ember.project,
        "brand_ember.png",
    );
    let ember_red = count_dominant_channel_pixels(&png_ember, 0);
    let ember_blue = count_dominant_channel_pixels(&png_ember, 2);
    assert!(
        ember_red > 100,
        "expected red-dominant headline pixels for studio-ember, got {ember_red}"
    );
    assert_eq!(
        ember_blue, 0,
        "expected zero blue-dominant pixels for studio-ember, got {ember_blue}"
    );

    // Save a Time Travel Snapshot while studio-ember is active.
    let ember_tt = client
        .create_time_travel_snapshot(&project_dir, "Studio Ember Active")
        .await
        .expect("create ember snapshot");

    // 3. Switch to Brand Kit B (`zonda.brand.cobalt-signal`, blue-dominant primary) in ONE atomic Transaction.
    let apply_b = client
        .apply_brand_kit(&project_dir, BUILTIN_BRAND_KIT_COBALT_ID, Some(&config_dir))
        .await
        .expect("apply cobalt-signal");
    assert_eq!(apply_b.revision, 3);

    let ws_b = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("ws diff b")
        .expect("ws open")
        .expect("diff b");
    let sync_b = mirror
        .apply_ws_message(&client, &ws_b)
        .await
        .expect("mirror sync b")
        .expect("matching project");
    assert_eq!(sync_b, MirrorSyncOutcome::Applied { revision: 3 });

    let snap_cobalt = client.snapshot(&project_dir).await.expect("snapshot cobalt");
    assert_eq!(mirror.project().variables, snap_cobalt.project.variables);
    assert_eq!(mirror.project().ext, snap_cobalt.project.ext);

    let cobalt_meta = read_applied_brand_kit(&snap_cobalt.project)
        .expect("read cobalt ext")
        .expect("cobalt ext present");
    assert_eq!(cobalt_meta.brand_kit_id, BUILTIN_BRAND_KIT_COBALT_ID);
    // Issue #169 lets the built-in kit change families so they resolve, so follow its manifest.
    let cobalt_heading = builtin_brand_kit_manifests()
        .into_iter()
        .find(|kit| kit.id == BUILTIN_BRAND_KIT_COBALT_ID)
        .and_then(|kit| kit.typography.get("heading").cloned())
        .expect("cobalt-signal heading font");
    assert_eq!(
        snap_cobalt.project.variable("font.heading").map(|v| &v.value),
        Some(&VariableValue::Font(cobalt_heading))
    );
    assert_eq!(
        snap_cobalt
            .project
            .variable(BRAND_KIT_LOGO_VARIABLE_ID)
            .map(|v| &v.value),
        Some(&VariableValue::String(
            "assets/brand-cobalt-logo.png".to_string()
        ))
    );
    assert!(
        snap_cobalt
            .project
            .variable(BRAND_KIT_VOICE_NOTES_VARIABLE_ID)
            .is_some()
    );

    let png_cobalt = export_deliverable_png(
        &gpu,
        &mut renderer,
        &project_dir,
        &snap_cobalt.project,
        "brand_cobalt.png",
    );
    let cobalt_red = count_dominant_channel_pixels(&png_cobalt, 0);
    let cobalt_blue = count_dominant_channel_pixels(&png_cobalt, 2);
    assert_eq!(
        cobalt_red, 0,
        "expected zero red-dominant pixels after switching to cobalt-signal, got {cobalt_red}"
    );
    assert!(
        cobalt_blue > 100,
        "expected blue-dominant headline pixels after switching to cobalt-signal, got {cobalt_blue}"
    );
    assert_ne!(png_ember.pixels, png_cobalt.pixels);

    // 4. A SINGLE `Undo` reverts ALL bound tokens and `Project.ext` back to `studio-ember`!
    let undo_resp = client.undo(&project_dir).await.expect("single undo");
    assert_eq!(undo_resp.revision, 4);

    let ws_undo = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("ws diff undo")
        .expect("ws open")
        .expect("diff undo");
    let _ = mirror
        .apply_ws_message(&client, &ws_undo)
        .await
        .expect("mirror sync undo");

    let snap_after_undo = client
        .snapshot(&project_dir)
        .await
        .expect("snapshot after single undo");
    assert_eq!(
        snap_after_undo.project.variables, snap_ember.project.variables,
        "single Undo must revert EVERY bound Brand Kit token back to studio-ember"
    );
    assert_eq!(
        snap_after_undo.project.ext, snap_ember.project.ext,
        "single Undo must revert Project.ext back to studio-ember"
    );
    assert_eq!(
        mirror.project().variables,
        snap_after_undo.project.variables
    );

    let png_after_undo = export_deliverable_png(
        &gpu,
        &mut renderer,
        &project_dir,
        &snap_after_undo.project,
        "brand_after_undo.png",
    );
    assert_eq!(
        png_after_undo.pixels, png_ember.pixels,
        "exported PNG after single Undo must match studio-ember pixel-for-pixel"
    );

    // 5. `Redo` restores `cobalt-signal` pixel-for-pixel.
    let redo_resp = client.redo(&project_dir).await.expect("redo");
    assert_eq!(redo_resp.revision, 5);
    let snap_after_redo = client
        .snapshot(&project_dir)
        .await
        .expect("snapshot after redo");
    assert_eq!(
        snap_after_redo.project.variables,
        snap_cobalt.project.variables
    );
    let png_after_redo = export_deliverable_png(
        &gpu,
        &mut renderer,
        &project_dir,
        &snap_after_redo.project,
        "brand_after_redo.png",
    );
    assert_eq!(
        png_after_redo.pixels, png_cobalt.pixels,
        "exported PNG after Redo must match cobalt-signal pixel-for-pixel"
    );

    // 6. Time Travel Snapshot restore also reverts all bound tokens & PNG pixel-for-pixel back to `studio-ember`!
    let restore_resp = client
        .restore_time_travel_snapshot(&project_dir, &ember_tt.snapshot.snapshot_id)
        .await
        .expect("restore ember snapshot");
    assert_eq!(restore_resp.revision, 6);
    let snap_restored = client
        .snapshot(&project_dir)
        .await
        .expect("snapshot after time travel restore");
    assert_eq!(snap_restored.project.variables, snap_ember.project.variables);
    assert_eq!(snap_restored.project.ext, snap_ember.project.ext);

    let png_restored = export_deliverable_png(
        &gpu,
        &mut renderer,
        &project_dir,
        &snap_restored.project,
        "brand_after_snapshot_restore.png",
    );
    assert_eq!(
        png_restored.pixels, png_ember.pixels,
        "exported PNG after Time Travel restore must match studio-ember pixel-for-pixel"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn switching_between_disjoint_brand_kits_detaches_stale_tokens_and_single_undo_restores_them()
{
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = seed_project_with_text_card(&projects_dir.join("disjoint-brand-kits"));
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);

    // Kit A defines extra tokens (`highlight` color, `display` font, `caption` font_size, logo, voice).
    write_json(
        &plugins_dir.join("kit-a.json"),
        &format!(
            r##"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "custom.kit-a",
                "name": "Kit A Extended",
                "version": "1.0.0",
                "palette": {{
                    "primary": "#E02020",
                    "highlight": "#FFD000"
                }},
                "typography": {{
                    "heading": "Inter",
                    "display": "Playfair Display"
                }},
                "font_sizes": {{
                    "caption": 14.0
                }},
                "logo_path": "assets/kit-a-logo.png",
                "voice_notes": "Kit A voice."
            }}"##
        ),
    );
    // Kit B defines only `primary` and `accent`, omitting Kit A's extra tokens.
    write_json(
        &plugins_dir.join("kit-b.json"),
        &format!(
            r##"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "custom.kit-b",
                "name": "Kit B Minimal",
                "version": "1.0.0",
                "palette": {{
                    "primary": "#2050F0",
                    "accent": "#10B981"
                }}
            }}"##
        ),
    );

    let reloaded = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload disjoint kits");
    assert!(reloaded.warnings.is_empty());

    // Apply Kit A.
    let _ = client
        .apply_brand_kit(&project_dir, "custom.kit-a", Some(&config_dir))
        .await
        .expect("apply kit-a");
    let snap_a = client.snapshot(&project_dir).await.expect("snap kit-a");
    assert_eq!(
        snap_a
            .project
            .variable("color.highlight")
            .and_then(|v| v.ext.get(BRAND_KIT_EXT_NAMESPACE))
            .and_then(|v| v.get("brand_kit_id"))
            .and_then(|v| v.as_str()),
        Some("custom.kit-a")
    );
    assert_eq!(
        snap_a
            .project
            .variable("font_size.caption")
            .and_then(|v| v.ext.get(BRAND_KIT_EXT_NAMESPACE))
            .and_then(|v| v.get("brand_kit_id"))
            .and_then(|v| v.as_str()),
        Some("custom.kit-a")
    );

    // Switch to Kit B: omitted tokens from Kit A lose stale `zonda.brand_kit` tags,
    // `asset.logo` and `voice.notes` clear & detach, and Kit B's tokens are tagged with `custom.kit-b`.
    let _ = client
        .apply_brand_kit(&project_dir, "custom.kit-b", Some(&config_dir))
        .await
        .expect("apply kit-b");
    let snap_b = client.snapshot(&project_dir).await.expect("snap kit-b");
    let meta_b = read_applied_brand_kit(&snap_b.project)
        .expect("read ext b")
        .expect("meta b");
    assert_eq!(meta_b.brand_kit_id, "custom.kit-b");
    assert!(
        !snap_b
            .project
            .variable("color.highlight")
            .expect("highlight still valid")
            .ext
            .contains_key(BRAND_KIT_EXT_NAMESPACE),
        "omitted color.highlight must not keep stale kit-a tag"
    );
    assert!(
        !snap_b
            .project
            .variable("font.display")
            .expect("display still valid")
            .ext
            .contains_key(BRAND_KIT_EXT_NAMESPACE),
        "omitted font.display must not keep stale kit-a tag"
    );
    assert!(
        !snap_b
            .project
            .variable("font_size.caption")
            .expect("caption still valid")
            .ext
            .contains_key(BRAND_KIT_EXT_NAMESPACE),
        "omitted font_size.caption must not keep stale kit-a tag"
    );
    assert_eq!(
        snap_b
            .project
            .variable(BRAND_KIT_LOGO_VARIABLE_ID)
            .map(|v| (&v.value, v.ext.contains_key(BRAND_KIT_EXT_NAMESPACE))),
        Some((&VariableValue::String(String::new()), false))
    );
    assert_eq!(
        snap_b
            .project
            .variable(BRAND_KIT_VOICE_NOTES_VARIABLE_ID)
            .map(|v| (&v.value, v.ext.contains_key(BRAND_KIT_EXT_NAMESPACE))),
        Some((&VariableValue::String(String::new()), false))
    );
    assert_eq!(
        snap_b
            .project
            .variable("color.accent")
            .and_then(|v| v.ext.get(BRAND_KIT_EXT_NAMESPACE))
            .and_then(|v| v.get("brand_kit_id"))
            .and_then(|v| v.as_str()),
        Some("custom.kit-b")
    );

    // Single Undo atomically restores ALL Kit A tokens, values, and `zonda.brand_kit` tags!
    let _ = client.undo(&project_dir).await.expect("undo kit-b");
    let snap_after_undo = client.snapshot(&project_dir).await.expect("snap undo");
    assert_eq!(snap_after_undo.project.variables, snap_a.project.variables);
    assert_eq!(snap_after_undo.project.ext, snap_a.project.ext);

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_invalid_and_traversing_brand_kit_manifests_and_endpoint_security() {
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let info = daemon.discovery().clone();
    let client = DaemonClient::from_discovery(info.clone());
    let project_dir = seed_project_with_text_card(&projects_dir.join("hostile-brand"));
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);
    fs::create_dir_all(&plugins_dir).expect("create plugins dir");

    // 1. Hostile Brand Kit manifests in `<project>/plugins/`.
    write_json(
        &plugins_dir
            .join("oversized")
            .join(BRAND_KIT_MANIFEST_FILE_NAME),
        &format!(
            r##"{{"schema_version":1,"id":"big.brand","name":"Big","version":"1.0.0","palette":{{"primary":"#FF0000"}},"voice_notes":"{}"}}"##,
            "x".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_BYTES + 2048)
        ),
    );
    let deep = DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 10;
    write_json(
        &plugins_dir
            .join("deep")
            .join(BRAND_KIT_MANIFEST_FILE_NAME),
        &format!("{}{}", "{".repeat(deep), "}".repeat(deep)),
    );
    write_json(
        &plugins_dir
            .join("malformed")
            .join(BRAND_KIT_MANIFEST_FILE_NAME),
        "{broken",
    );
    write_json(
        &plugins_dir.join("traversal-logo.json"),
        r##"{
            "schema_version": 1,
            "id": "bad.traversal",
            "name": "Bad Traversal",
            "version": "1.0.0",
            "palette": { "primary": "#FF0000" },
            "logo_path": "../../etc/passwd"
        }"##,
    );

    #[cfg(unix)]
    {
        let outside_logo = tmp.path().join("outside-secret-logo.png");
        fs::write(&outside_logo, b"secret").expect("write outside");
        let sym_pack = plugins_dir.join("symlink-logo-pack");
        fs::create_dir_all(&sym_pack).expect("create sym pack");
        std::os::unix::fs::symlink(&outside_logo, sym_pack.join("logo.png"))
            .expect("create symlink escape");
        write_json(
            &sym_pack.join(BRAND_KIT_MANIFEST_FILE_NAME),
            r##"{
                "schema_version": 1,
                "id": "bad.symlink",
                "name": "Bad Symlink",
                "version": "1.0.0",
                "palette": { "primary": "#FF0000" },
                "logo_path": "logo.png"
            }"##,
        );
    }

    // Reload returns structured warnings without crashing zondad, and built-ins remain available.
    let reloaded = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload must succeed with warnings");
    let codes: Vec<PluginWarningCode> = reloaded.warnings.iter().map(|w| w.code).collect();
    assert!(codes.contains(&PluginWarningCode::ManifestTooLarge));
    assert!(codes.contains(&PluginWarningCode::NestingTooDeep));
    assert!(codes.contains(&PluginWarningCode::MalformedManifest));
    assert!(codes.contains(&PluginWarningCode::PathTraversal));
    assert!(
        reloaded
            .brand_kits
            .iter()
            .any(|k| k.brand_kit.id == BUILTIN_BRAND_KIT_STUDIO_ID)
    );
    assert!(
        !reloaded
            .brand_kits
            .iter()
            .any(|k| k.brand_kit.id == "bad.traversal" || k.brand_kit.id == "bad.symlink")
    );
    assert_eq!(client.health().await.expect("health").status, "ok");

    // 2. Unknown brand_kit_id returns 404 Not Found with zero mutation to zonda.json.
    let before_json = fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("read zonda.json");
    let host = format!("127.0.0.1:{}", info.port);
    let body_unknown = serde_json::json!({
        "project_dir": project_dir.to_string_lossy(),
        "brand_kit_id": "does.not.exist",
        "config_dir": config_dir.to_string_lossy(),
    })
    .to_string();
    let (not_found_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/plugins/brand-kits/apply",
        &host,
        Some(&info.token),
        None,
        &body_unknown,
    )
    .await;
    assert_eq!(not_found_status, StatusCode::NOT_FOUND);
    assert_eq!(
        fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("read after 404"),
        before_json
    );

    // 3. Variable type mismatch (existing `color.primary` defined as String) fails atomically with 400.
    let bad_var_tx = Transaction::single(
        "Define string at color.primary",
        Command::DefineVariable {
            variable: Variable {
                id: VariableId::new("color.primary").expect("id"),
                name: Some("Wrong Type".to_string()),
                value: VariableValue::String("not-a-color".to_string()),
                ext: BTreeMap::new(),
            },
        },
    )
    .expect("bad var tx");
    let _ = client
        .dispatch_tx(&project_dir, bad_var_tx)
        .await
        .expect("commit string variable");
    let before_mismatch =
        fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("read before mismatch");
    let body_valid_kit = serde_json::json!({
        "project_dir": project_dir.to_string_lossy(),
        "brand_kit_id": BUILTIN_BRAND_KIT_STUDIO_ID,
        "config_dir": config_dir.to_string_lossy(),
    })
    .to_string();
    let (mismatch_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/plugins/brand-kits/apply",
        &host,
        Some(&info.token),
        None,
        &body_valid_kit,
    )
    .await;
    assert_eq!(mismatch_status, StatusCode::BAD_REQUEST);
    assert_eq!(
        fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("read after mismatch"),
        before_mismatch,
        "failed brand kit apply must leave zonda.json byte-identical"
    );

    // 4. Path traversal in project_dir and localhost security middleware checks.
    let (trav_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/plugins/brand-kits/apply",
        &host,
        Some(&info.token),
        None,
        r#"{"project_dir":"../escape","brand_kit_id":"zonda.brand.studio-ember"}"#,
    )
    .await;
    assert_eq!(trav_status, StatusCode::BAD_REQUEST);

    let (unauth_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/plugins/brand-kits/apply",
        &host,
        None,
        None,
        &body_valid_kit,
    )
    .await;
    assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);

    let (origin_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/plugins/brand-kits/apply",
        &host,
        Some(&info.token),
        Some("https://evil.example"),
        &body_valid_kit,
    )
    .await;
    assert_eq!(origin_status, StatusCode::FORBIDDEN);

    let (host_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/plugins/brand-kits/apply",
        &format!("rebind.evil.example:{}", info.port),
        Some(&info.token),
        None,
        &body_valid_kit,
    )
    .await;
    assert_eq!(host_status, StatusCode::FORBIDDEN);

    daemon.shutdown().await.expect("shutdown daemon");
}

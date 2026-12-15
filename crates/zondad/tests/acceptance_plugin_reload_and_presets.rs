use std::fs;
use std::path::Path;
use std::time::Duration;

use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use tempfile::TempDir;
use tokio::net::TcpStream;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, ExportFormat, Page, eval_static_composition,
    init_project_in_dir, save_project_dir,
};
use zonda_plugin::{
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH, ExportDefaults,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PRESET_ID_1_1, PRESET_ID_4_5,
    PRESET_ID_9_16, PRESET_ID_16_9, PlatformPreset, PluginManifest, PluginSource,
    PluginWarningCode, SafeZoneGuides, read_applied_platform_preset,
};
use zonda_render::{
    GuideOverlayConfig, OffscreenGpu, SceneRenderer, ViewportDrawParams, compare_rgba_images,
};
use zonda_time::FrameRate;
use zondad::{
    DaemonClient, DaemonConfig, DocumentMirror, MirrorSyncOutcome, RunningDaemon, start_daemon,
};

async fn spawn_test_daemon(tmp: &Path) -> (RunningDaemon, std::path::PathBuf, std::path::PathBuf) {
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

fn seed_project_with_static_comp(dir: &Path, comp_id: &str) -> std::path::PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(dir, "Plugin Preset Project", "2026-12-15T00:00:00Z")
            .expect("init project");
    project.compositions.insert(
        comp_id.to_string(),
        Composition {
            id: comp_id.to_string(),
            name: "Main Canvas".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page_1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 800,
                    height: 600,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    let _ = save_project_dir(&canonical_dir, &project).expect("save seeded project");
    canonical_dir
}

fn write_manifest(path: &Path, manifest: &PluginManifest) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(
        path,
        serde_json::to_string_pretty(manifest).expect("serialize manifest"),
    )
    .expect("write manifest");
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
async fn startup_discovery_manual_reload_and_precedence_in_zondad() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("config");
    let global_plugins = config_dir.join(PLUGINS_DIR_NAME);

    // Seed a global manifest BEFORE starting zondad to verify startup loading.
    write_manifest(
        &global_plugins.join("global-override.json"),
        &PluginManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "global.social.pack".to_string(),
            name: "Global Social Pack".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            platform_presets: vec![PlatformPreset {
                id: PRESET_ID_9_16.to_string(),
                name: "Global Vertical 720p".to_string(),
                aspect_ratio: "9:16".to_string(),
                width: 720,
                height: 1280,
                platforms: vec!["TikTok".to_string()],
                export_defaults: ExportDefaults {
                    format: ExportFormat::Png,
                    frame_rate: FrameRate::FPS_30,
                },
                safe_zones: SafeZoneGuides::standard_90_80(),
            }],
        },
    );

    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = seed_project_with_static_comp(&projects_dir.join("demo"), "comp_1");

    // 1. Startup discovery already has builtin + global override.
    let initial = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list plugins");
    assert!(initial.warnings.is_empty());
    let p916 = initial
        .platform_presets
        .iter()
        .find(|p| p.preset.id == PRESET_ID_9_16)
        .expect("9:16 preset present");
    assert_eq!(p916.source, PluginSource::Global);
    assert_eq!(p916.preset.width, 720);

    // 2. Write a project-local override on disk; without explicit Reload, cached state stays unchanged
    //    (file-watcher hot-reload is explicitly out of scope for v0.1).
    let project_plugins = project_dir.join(PLUGINS_DIR_NAME);
    write_manifest(
        &project_plugins.join("project-override.json"),
        &PluginManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "project.social.pack".to_string(),
            name: "Project Social Pack".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            platform_presets: vec![PlatformPreset {
                id: PRESET_ID_9_16.to_string(),
                name: "Project Vertical 1440p".to_string(),
                aspect_ratio: "9:16".to_string(),
                width: 1440,
                height: 2560,
                platforms: vec!["TikTok".to_string(), "YouTube Shorts".to_string()],
                export_defaults: ExportDefaults {
                    format: ExportFormat::Png,
                    frame_rate: FrameRate::FPS_60,
                },
                safe_zones: SafeZoneGuides::standard_90_80(),
            }],
        },
    );

    let before_reload = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list before reload");
    let before_916 = before_reload
        .platform_presets
        .iter()
        .find(|p| p.preset.id == PRESET_ID_9_16)
        .expect("9:16 preset");
    assert_eq!(
        before_916.source,
        PluginSource::Global,
        "without explicit Reload, cached startup/open registry must not auto-watch disk"
    );

    // 3. Explicit POST /v1/plugins/reload refreshes and gives project-local precedence!
    let reloaded = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("explicit reload");
    assert!(reloaded.warnings.is_empty());
    let after_916 = reloaded
        .platform_presets
        .iter()
        .find(|p| p.preset.id == PRESET_ID_9_16)
        .expect("9:16 preset after reload");
    assert_eq!(after_916.source, PluginSource::ProjectLocal);
    assert_eq!(after_916.preset.width, 1440);
    assert_eq!(after_916.preset.height, 2560);

    // Subsequent GET /v1/plugins reflects reloaded snapshot.
    let listed = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list after reload");
    let listed_916 = listed
        .platform_presets
        .iter()
        .find(|p| p.preset.id == PRESET_ID_9_16)
        .expect("9:16 listed");
    assert_eq!(listed_916.source, PluginSource::ProjectLocal);
    assert_eq!(listed_916.preset.width, 1440);

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn applying_all_four_builtin_presets_via_zondad_is_atomic_undoable_and_renders_guides() {
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = seed_project_with_static_comp(&projects_dir.join("campaign"), "comp_main");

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

    for (expected_rev, (preset_id, exp_w, exp_h)) in [
        (PRESET_ID_9_16, 1080u32, 1920u32),
        (PRESET_ID_4_5, 1080u32, 1350u32),
        (PRESET_ID_1_1, 1080u32, 1080u32),
        (PRESET_ID_16_9, 1920u32, 1080u32),
    ]
    .into_iter()
    .enumerate()
    {
        let expected_rev = (expected_rev as u64) + 1;
        let tx_resp = client
            .apply_platform_preset(&project_dir, "comp_main", preset_id, Some(&config_dir))
            .await
            .unwrap_or_else(|err| panic!("apply preset {preset_id}: {err}"));
        assert_eq!(tx_resp.revision, expected_rev);

        // Mirror receives monotonic WebSocket diff and stays in exact lockstep.
        let ws_msg = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
            .await
            .expect("ws diff timeout")
            .expect("ws open")
            .expect("ws diff valid");
        let outcome = mirror
            .apply_ws_message(&client, &ws_msg)
            .await
            .expect("apply ws diff")
            .expect("matching project diff");
        assert_eq!(outcome, MirrorSyncOutcome::Applied { revision: expected_rev });

        let snap = client.snapshot(&project_dir).await.expect("snapshot");
        assert_eq!(snap.revision, expected_rev);
        let page = snap
            .project
            .compositions
            .get("comp_main")
            .expect("comp_main")
            .page("page_1")
            .expect("page_1");
        assert_eq!((page.width, page.height), (exp_w, exp_h));
        assert_eq!(mirror.project().compositions, snap.project.compositions);
        assert_eq!(mirror.project().deliverables, snap.project.deliverables);
        assert_eq!(mirror.project().media, snap.project.media);
        assert_eq!(mirror.project().ext, snap.project.ext);

        let meta = read_applied_platform_preset(&snap.project, "comp_main")
            .expect("read preset ext")
            .expect("preset ext present");
        assert_eq!(meta.preset_id, preset_id);
        assert_eq!((meta.width, meta.height), (exp_w, exp_h));
        assert_eq!(meta.safe_zones, SafeZoneGuides::standard_90_80());
    }

    // Verify rendering with safe zones read directly from the persisted Project.ext metadata.
    let snap_16_9 = client.snapshot(&project_dir).await.expect("snapshot 16:9");
    let meta = read_applied_platform_preset(&snap_16_9.project, "comp_main")
        .expect("read ext")
        .expect("metadata");
    let scene = eval_static_composition(&snap_16_9.project, "comp_main").expect("eval comp");
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let params = ViewportDrawParams::full_target(320, 180, wgpu::TextureFormat::Bgra8Unorm, true);
    let clean = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &params)
        .expect("render clean");
    let guided = gpu
        .render_scene_offscreen_with_guides(
            &mut renderer,
            &project_dir,
            &scene,
            &params,
            Some(&GuideOverlayConfig::safe_zones(
                meta.safe_zones.action_safe.as_array(),
                meta.safe_zones.title_safe.as_array(),
            )),
        )
        .expect("render guided");
    assert!(
        compare_rgba_images(&clean, &guided)
            .expect("compare")
            .max_channel_delta
            > 0,
        "safe-zone guides must visibly render over the preset composition"
    );

    // Undo all 4 preset applications back to original 800x600 with zero preset ext metadata.
    for _ in 0..4 {
        let _ = client.undo(&project_dir).await.expect("undo preset");
    }
    let reverted = client.snapshot(&project_dir).await.expect("snapshot after undo");
    let orig_page = reverted
        .project
        .compositions
        .get("comp_main")
        .expect("comp_main")
        .page("page_1")
        .expect("page_1");
    assert_eq!((orig_page.width, orig_page.height), (800, 600));
    assert_eq!(
        read_applied_platform_preset(&reverted.project, "comp_main").expect("read ext"),
        None,
        "undoing preset application must restore clean Project.ext"
    );

    // Redo restores 9:16 (1080x1920) and its ext metadata.
    let _ = client.redo(&project_dir).await.expect("redo 9:16");
    let redone = client.snapshot(&project_dir).await.expect("snapshot after redo");
    let redone_page = redone
        .project
        .compositions
        .get("comp_main")
        .expect("comp_main")
        .page("page_1")
        .expect("page_1");
    assert_eq!((redone_page.width, redone_page.height), (1080, 1920));
    let redone_meta = read_applied_platform_preset(&redone.project, "comp_main")
        .expect("read ext")
        .expect("9:16 metadata restored");
    assert_eq!(redone_meta.preset_id, PRESET_ID_9_16);

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_untrusted_project_plugins_and_security_on_plugin_endpoints() {
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let info = daemon.discovery().clone();
    let client = DaemonClient::from_discovery(info.clone());
    let project_dir = seed_project_with_static_comp(&projects_dir.join("hostile"), "comp_1");
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);
    fs::create_dir_all(&plugins_dir).expect("create plugins dir");

    // Plant oversized, deeply nested, malformed, and symlink-escaping manifests in project/plugins/.
    fs::write(
        plugins_dir.join("oversized.json"),
        format!(
            "{{\"schema_version\":1,\"id\":\"big\",\"name\":\"{}\",\"version\":\"1.0.0\"}}",
            "x".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_BYTES + 2048)
        ),
    )
    .expect("write oversized");
    let deep = DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 10;
    fs::write(
        plugins_dir.join("deep.json"),
        format!("{}{}", "{".repeat(deep), "}".repeat(deep)),
    )
    .expect("write deep");
    fs::write(plugins_dir.join("malformed.json"), b"{\"broken\": ").expect("write malformed");

    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside.json");
        fs::write(&outside, r#"{"schema_version":1,"id":"out","name":"Out","version":"1.0.0"}"#)
            .expect("write outside");
        std::os::unix::fs::symlink(&outside, plugins_dir.join("escape.json"))
            .expect("symlink escape");
    }

    // Reload returns structured warnings without crashing zondad, and builtins remain intact.
    let reloaded = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload must succeed with structured warnings");
    let codes: Vec<PluginWarningCode> = reloaded.warnings.iter().map(|w| w.code).collect();
    assert!(codes.contains(&PluginWarningCode::ManifestTooLarge));
    assert!(codes.contains(&PluginWarningCode::NestingTooDeep));
    assert!(codes.contains(&PluginWarningCode::MalformedManifest));
    #[cfg(unix)]
    assert!(codes.contains(&PluginWarningCode::PathTraversal));
    assert!(
        reloaded
            .platform_presets
            .iter()
            .any(|p| p.preset.id == PRESET_ID_9_16),
        "builtin presets must remain available despite hostile project plugins"
    );

    // Daemon remains healthy after processing untrusted manifests.
    let health = client.health().await.expect("health after hostile reload");
    assert_eq!(health.status, "ok");

    // Path traversal in reload request body is rejected.
    let host = format!("127.0.0.1:{}", info.port);
    let (trav_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/plugins/reload",
        &host,
        Some(&info.token),
        None,
        r#"{"project_dir":"../escape"}"#,
    )
    .await;
    assert_eq!(trav_status, StatusCode::BAD_REQUEST);

    // Security middleware enforces auth, Host, and Origin on /v1/plugins/reload.
    let (unauth_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/plugins/reload",
        &host,
        None,
        None,
        "{}",
    )
    .await;
    assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);

    let (origin_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/plugins/reload",
        &host,
        Some(&info.token),
        Some("https://evil.example"),
        "{}",
    )
    .await;
    assert_eq!(origin_status, StatusCode::FORBIDDEN);

    let (host_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/plugins/reload",
        &format!("rebind.evil.example:{}", info.port),
        Some(&info.token),
        None,
        "{}",
    )
    .await;
    assert_eq!(host_status, StatusCode::FORBIDDEN);

    daemon.shutdown().await.expect("shutdown daemon");
}

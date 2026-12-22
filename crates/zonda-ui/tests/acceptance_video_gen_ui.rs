//! Frozen acceptance tests for Issue #140 (`zonda-ui` Generate Video Command Palette entry,
//! Fluent BCP-47 `en`/`es` localization, `VideoGenDrawerState` form validation & request
//! builder, and live `DaemonBridge` / `DaemonConnection` `video_gen` start + progress + cancel
//! roundtrip).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::json;
use tempfile::TempDir;
use zonda_doc::init_project_in_dir;
use zonda_proto::{
    MAX_VIDEO_GEN_DURATION_SECS, MAX_VIDEO_GEN_PROMPT_BYTES, MIN_VIDEO_GEN_DURATION_SECS,
    VideoGenRequest,
};
use zonda_time::Ticks;
use zonda_ui::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, CommandDescriptor, CommandRegistryResponse,
    DaemonBridge, DaemonConnection, DaemonPaths, MediaJobRecord, MediaJobState,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::palette::{
    PALETTE_CMD_GENERATE_VIDEO_ID, PaletteAction, build_palette_items, filter_palette_items,
};
use zonda_ui::video_gen::VideoGenDrawerState;

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_workspace_binary(package: &str, bin_name: &str) -> PathBuf {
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
        "expected built {bin_name} binary at {}",
        candidate.display()
    );
    candidate
}

fn ensure_zondad_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_workspace_binary("zondad", "zondad"))
        .clone()
}

fn ensure_mock_media_tool_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_workspace_binary("zonda-plugin", "zonda-mock-media-tool"))
        .clone()
}

fn empty_workspace_registry() -> CommandRegistryResponse {
    CommandRegistryResponse {
        schema_version: 1,
        active_project: None,
        commands: vec![
            CommandDescriptor {
                id: "project.create".to_string(),
                title_key: "cmd-project-create-title".to_string(),
                category_key: "cmd-category-project".to_string(),
                keywords: vec!["new".to_string(), "create".to_string()],
                shortcut: None,
                enabled: true,
                requires_project: false,
                args: vec![],
            },
            CommandDescriptor {
                id: "edit.undo".to_string(),
                title_key: "cmd-edit-undo-title".to_string(),
                category_key: "cmd-category-edit".to_string(),
                keywords: vec!["undo".to_string()],
                shortcut: Some("Mod+Z".to_string()),
                enabled: false,
                requires_project: true,
                args: vec![],
            },
            CommandDescriptor {
                id: "edit.redo".to_string(),
                title_key: "cmd-edit-redo-title".to_string(),
                category_key: "cmd-category-edit".to_string(),
                keywords: vec!["redo".to_string()],
                shortcut: Some("Mod+Shift+Z".to_string()),
                enabled: false,
                requires_project: true,
                args: vec![],
            },
        ],
        projects: vec![],
    }
}

#[test]
fn fluent_i18n_localizes_all_video_gen_keys_in_en_and_es() {
    let catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    let required_keys = [
        "cmd-media-generate-video-title",
        "cmd-category-media",
        "video-gen-trigger-button",
        "video-gen-drawer-title",
        "video-gen-drawer-close",
        "video-gen-prompt-label",
        "video-gen-prompt-placeholder",
        "video-gen-aspect-ratio-label",
        "video-gen-duration-label",
        "video-gen-seed-label",
        "video-gen-place-on-timeline-label",
        "video-gen-submit-button",
        "video-gen-jobs-heading",
        "video-gen-jobs-empty",
        "video-gen-err-empty-prompt",
        "video-gen-err-prompt-too-long",
        "video-gen-err-invalid-aspect-ratio",
        "video-gen-err-invalid-duration",
        "video-gen-err-invalid-seed",
        "video-gen-err-negative-start-ticks",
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

    // Parameterized `video-gen-started-notice` with `{ $jobId }` interpolates cleanly in en & es.
    let mut args = FluentArgs::new();
    args.set("jobId", "mjob-video-42");
    let en_started = catalog.lookup_for("en", "video-gen-started-notice", Some(&args));
    let es_started = catalog.lookup_for("es", "video-gen-started-notice", Some(&args));
    assert!(en_started.contains("mjob-video-42"));
    assert!(es_started.contains("mjob-video-42"));
    assert!(
        !en_started.contains('\u{2068}') && !en_started.contains('\u{2069}'),
        "en video-gen-started-notice leaked bidi isolates: {en_started:?}"
    );
    assert!(
        !es_started.contains('\u{2068}') && !es_started.contains('\u{2069}'),
        "es video-gen-started-notice leaked bidi isolates: {es_started:?}"
    );
    assert_ne!(en_started, es_started);
}

#[test]
fn command_palette_exposes_generate_video_when_project_open_and_omits_when_empty() {
    assert_eq!(PALETTE_CMD_GENERATE_VIDEO_ID, "media.generate_video");

    let mut catalog = I18nCatalog::bundled().expect("bundled en/es catalog");
    let empty_reg = empty_workspace_registry();

    // 1. Connected with NO active project: Generate Video MUST be omitted so empty-workspace
    //    palette stays at exact 5 baseline items (3 daemon commands + 2 bundled locales).
    let empty_items = build_palette_items(&catalog, Some(&empty_reg), &[], None);
    assert_eq!(
        empty_items.len(),
        5,
        "empty-workspace connected palette must preserve exact 5 baseline items, got: {empty_items:?}"
    );
    assert!(
        !empty_items
            .iter()
            .any(|i| i.id == PALETTE_CMD_GENERATE_VIDEO_ID || i.action == PaletteAction::GenerateVideo),
        "empty-workspace connected palette must omit Generate Video"
    );

    // 2. Open Project (en): Generate Video is present, enabled, localized, and fuzzy-searchable.
    let active_dir = Path::new("/tmp/zonda-video-demo");
    let en_items = build_palette_items(&catalog, Some(&empty_reg), &[], Some(active_dir));
    let en_item = en_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_GENERATE_VIDEO_ID)
        .expect("open-project palette must expose Generate Video");
    assert_eq!(en_item.action, PaletteAction::GenerateVideo);
    assert!(en_item.enabled);
    assert!(!en_item.title.starts_with("cmd-"));
    assert!(!en_item.category.starts_with("cmd-"));

    let en_matches = filter_palette_items(&en_items, "generate video");
    assert!(
        en_matches
            .iter()
            .any(|m| m.item.action == PaletteAction::GenerateVideo),
        "fuzzy search `generate video` must find GenerateVideo in en, got: {en_matches:?}"
    );

    // 3. Open Project (es): localized differently and fuzzy-searchable in Spanish.
    catalog.set_locale("es").expect("switch to es");
    let es_items = build_palette_items(&catalog, Some(&empty_reg), &[], Some(active_dir));
    let es_item = es_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_GENERATE_VIDEO_ID)
        .expect("open-project Spanish palette must expose Generate Video");
    assert_eq!(es_item.action, PaletteAction::GenerateVideo);
    assert!(es_item.enabled);
    assert_ne!(
        en_item.title, es_item.title,
        "Generate Video title must differ between en and es"
    );
    assert_ne!(
        en_item.category, es_item.category,
        "Media category must differ between en and es"
    );

    let es_matches = filter_palette_items(&es_items, &es_item.title);
    assert!(
        es_matches
            .iter()
            .any(|m| m.item.action == PaletteAction::GenerateVideo),
        "fuzzy search for Spanish Generate Video title must match GenerateVideo"
    );
}

#[test]
fn video_gen_drawer_state_manages_form_validation_and_request_building() {
    let mut drawer = VideoGenDrawerState::new();
    assert!(!drawer.is_open());
    assert!(drawer.prompt().is_empty());
    assert_eq!(drawer.tool_id(), None);
    assert_eq!(drawer.reference_image_asset_id(), None);
    assert_eq!(drawer.end_frame_asset_id(), None);
    assert_eq!(drawer.timeline_start_ticks(), Ticks::ZERO);
    assert_eq!(drawer.status_message(), None);
    assert_eq!(drawer.error_message(), None);

    // Open / close / toggle lifecycle.
    drawer.open();
    assert!(drawer.is_open());
    drawer.close();
    assert!(!drawer.is_open());
    assert!(drawer.toggle());
    assert!(drawer.is_open());
    assert!(!drawer.toggle());
    assert!(!drawer.is_open());
    drawer.open();

    // Status and error messages.
    drawer.set_status_message(Some("Job queued".to_string()));
    assert_eq!(drawer.status_message(), Some("Job queued"));
    drawer.set_error_message(Some("Provider unreachable".to_string()));
    assert_eq!(drawer.error_message(), Some("Provider unreachable"));
    drawer.set_status_message(None);
    drawer.set_error_message(None);

    // 1. Validation errors return exact Fluent .ftl keys.
    drawer.set_prompt("   ".to_string());
    assert_eq!(drawer.build_request(), Err("video-gen-err-empty-prompt"));

    drawer.set_prompt("a".repeat(MAX_VIDEO_GEN_PROMPT_BYTES + 1));
    assert_eq!(drawer.build_request(), Err("video-gen-err-prompt-too-long"));

    drawer.set_prompt("slow dolly over sunlit botanical studio".to_string());
    drawer.set_aspect_ratio("invalid-ratio".to_string());
    assert_eq!(
        drawer.build_request(),
        Err("video-gen-err-invalid-aspect-ratio")
    );
    drawer.set_aspect_ratio("0:16".to_string());
    assert_eq!(
        drawer.build_request(),
        Err("video-gen-err-invalid-aspect-ratio")
    );

    drawer.set_aspect_ratio("16:9".to_string());
    for bad_dur in [
        "0",
        "-3",
        &format!("{}", MAX_VIDEO_GEN_DURATION_SECS + 1),
        "five",
    ] {
        drawer.set_duration_secs_input(bad_dur.to_string());
        assert_eq!(
            drawer.build_request(),
            Err("video-gen-err-invalid-duration"),
            "duration `{bad_dur}` must return video-gen-err-invalid-duration"
        );
    }

    drawer.set_duration_secs_input(format!("{MIN_VIDEO_GEN_DURATION_SECS}"));
    for bad_seed in ["-1", "not-a-number", "999999999999999999999999999"] {
        drawer.set_seed_input(bad_seed.to_string());
        assert_eq!(
            drawer.build_request(),
            Err("video-gen-err-invalid-seed"),
            "seed `{bad_seed}` must return video-gen-err-invalid-seed"
        );
    }

    drawer.set_seed_input("42".to_string());
    drawer.set_place_on_timeline(true);
    drawer.set_deliverable_id(Some("deliv-video".to_string()));
    drawer.set_track_id(Some("track-v1".to_string()));
    drawer.set_timeline_start_ticks(Ticks::new(-10));
    assert_eq!(
        drawer.build_request(),
        Err("video-gen-err-negative-start-ticks")
    );

    // 2. Valid request with timeline placement enabled.
    let start_ticks = Ticks::from_seconds(2).expect("2s");
    drawer.set_tool_id(Some("zonda.tool.video-gen-byok".to_string()));
    drawer.set_reference_image_asset_id(Some("ref-start".to_string()));
    drawer.set_end_frame_asset_id(Some("ref-end".to_string()));
    drawer.set_aspect_ratio("9:16".to_string());
    drawer.set_duration_secs_input("5".to_string());
    drawer.set_seed_input("12345".to_string());
    drawer.set_place_on_timeline(true);
    drawer.set_deliverable_id(Some("deliv-video".to_string()));
    drawer.set_track_id(Some("track-v1".to_string()));
    drawer.set_timeline_start_ticks(start_ticks);

    assert_eq!(drawer.tool_id(), Some("zonda.tool.video-gen-byok"));
    assert_eq!(drawer.reference_image_asset_id(), Some("ref-start"));
    assert_eq!(drawer.end_frame_asset_id(), Some("ref-end"));
    assert_eq!(drawer.aspect_ratio(), "9:16");
    assert_eq!(drawer.duration_secs_input(), "5");
    assert_eq!(drawer.seed_input(), "12345");
    assert!(drawer.place_on_timeline());
    assert_eq!(drawer.deliverable_id(), Some("deliv-video"));
    assert_eq!(drawer.track_id(), Some("track-v1"));
    assert_eq!(drawer.timeline_start_ticks(), start_ticks);

    let placed_req = drawer
        .build_request()
        .expect("valid placed VideoGenRequest");
    placed_req
        .validate()
        .expect("built VideoGenRequest must pass proto validation");
    assert_eq!(
        placed_req,
        VideoGenRequest {
            tool_id: Some("zonda.tool.video-gen-byok".to_string()),
            prompt: "slow dolly over sunlit botanical studio".to_string(),
            reference_image_asset_id: Some("ref-start".to_string()),
            end_frame_asset_id: Some("ref-end".to_string()),
            aspect_ratio: Some("9:16".to_string()),
            duration_secs: Some(5),
            seed: Some(12345),
            deliverable_id: Some("deliv-video".to_string()),
            track_id: Some("track-v1".to_string()),
            timeline_start_ticks: Some(start_ticks),
        }
    );

    // 3. With `place_on_timeline == false`, timeline placement fields are omitted from the request.
    drawer.set_place_on_timeline(false);
    drawer.set_seed_input(String::new());
    drawer.set_duration_secs_input(String::new());
    drawer.set_aspect_ratio(String::new());
    let unplaced_req = drawer
        .build_request()
        .expect("valid unplaced VideoGenRequest");
    unplaced_req.validate().expect("unplaced validates");
    assert_eq!(unplaced_req.deliverable_id, None);
    assert_eq!(unplaced_req.track_id, None);
    assert_eq!(unplaced_req.timeline_start_ticks, None);
    assert_eq!(unplaced_req.seed, None);
    assert_eq!(unplaced_req.duration_secs, None);
    assert_eq!(unplaced_req.aspect_ratio, None);
}

#[tokio::test]
async fn daemon_bridge_and_connection_roundtrip_start_and_cancel_video_gen_jobs() {
    let zondad_bin = ensure_zondad_binary();
    let mock_media_bin = ensure_mock_media_tool_binary();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let (proj_dir, _) = init_project_in_dir(
        &projects_dir.join("ui-video-gen-proj"),
        "UI Video Gen Test",
        "2026-12-21T00:00:00Z",
    )
    .expect("init project");

    // Register two project-local Subprocess VideoGen manifests (fast + slow for cancellation)
    // using plain JSON so zonda-ui never imports zonda-plugin.
    let write_manifest = |pack_name: &str, id: &str, sleep_ms: u64| {
        let dir = proj_dir.join("plugins").join(pack_name);
        fs::create_dir_all(&dir).expect("mkdir plugin pack");
        let manifest = json!({
            "schema_version": 1,
            "id": id,
            "name": id,
            "version": "0.1.0",
            "kind": "video_gen",
            "output_format": "binary_artifact",
            "backend": {
                "type": "subprocess",
                "binary": mock_media_bin.to_string_lossy(),
                "args_template": [
                    "--generate-mp4-video-only",
                    "--prompt", "{prompt}",
                    "--out", "{output_path}",
                    "--progress",
                    "--sleep-ms", sleep_ms.to_string()
                ],
                "env": {},
                "timeout_ms": 30000,
                "max_output_bytes": 2097152,
                "output_extension": "mp4"
            }
        });
        fs::write(
            dir.join("tool.json"),
            serde_json::to_string_pretty(&manifest).expect("serialize tool.json"),
        )
        .expect("write tool.json");
    };

    write_manifest("mock-ui-video-fast", "mock.ui.video-fast", 60);
    write_manifest("mock-ui-video-slow", "mock.ui.video-slow", 15_000);

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    // 1. Direct DaemonConnection rejects path traversal client-side before sending.
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");
    let sample_req = VideoGenRequest {
        tool_id: Some("mock.ui.video-fast".to_string()),
        prompt: "studio product turntable".to_string(),
        reference_image_asset_id: None,
        end_frame_asset_id: None,
        aspect_ratio: Some("16:9".to_string()),
        duration_secs: Some(2),
        seed: Some(7),
        deliverable_id: None,
        track_id: None,
        timeline_start_ticks: None,
    };
    assert!(
        conn.start_video_gen(Path::new("../escape"), &sample_req, Some(&config_dir))
            .await
            .is_err(),
        "DaemonConnection::start_video_gen must reject project_dir traversal"
    );
    assert!(
        conn.start_video_gen(&proj_dir, &sample_req, Some(Path::new("../escape")))
            .await
            .is_err(),
        "DaemonConnection::start_video_gen must reject config_dir traversal"
    );

    // 2. Start DaemonBridge connected to the project with live WS.
    let (bridge, initial) = DaemonBridge::start(paths, Some(proj_dir.clone()), Duration::from_secs(5));
    assert!(
        matches!(initial, Some(BridgeEvent::Connected { ws_live: true, .. })),
        "expected Connected bridge with live WS, got {initial:?}"
    );

    let reloaded = bridge.send_blocking(BridgeCommand::ReloadPlugins, Duration::from_secs(5));
    assert!(
        matches!(reloaded, Some(BridgeEvent::PluginsLoaded { .. })),
        "expected PluginsLoaded, got {reloaded:?}"
    );

    // 3. Start fast video_gen job via BridgeCommand::StartVideoGen -> BridgeEvent::VideoGenStarted.
    let started_ev = bridge.send_blocking(
        BridgeCommand::StartVideoGen {
            project_dir: proj_dir.clone(),
            request: sample_req.clone(),
        },
        Duration::from_secs(5),
    );
    let fast_job: MediaJobRecord = match started_ev {
        Some(BridgeEvent::VideoGenStarted { job }) => job,
        other => panic!("expected BridgeEvent::VideoGenStarted, got {other:?}"),
    };
    assert_eq!(fast_job.tool_id, "mock.ui.video-fast");
    assert_eq!(fast_job.tool_kind, "video_gen");

    // Wait for terminal Succeeded via bridge WS MediaJobUpdated events.
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut fast_succeeded = None;
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MediaJobUpdated { job } = ev
                && job.job_id == fast_job.job_id
                && matches!(job.state, MediaJobState::Succeeded { .. })
            {
                fast_succeeded = Some(job);
                break;
            }
        }
        if fast_succeeded.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let fast_done = fast_succeeded.expect("fast video_gen job must reach Succeeded via bridge WS");
    match fast_done.state {
        MediaJobState::Succeeded {
            asset_id,
            relative_path,
        } => {
            assert!(!asset_id.is_empty());
            assert!(relative_path.starts_with("assets/"));
        }
        other => panic!("expected Succeeded, got {other:?}"),
    }

    // 4. Start slow video_gen job via BridgeCommand::StartVideoGen, then cancel via BridgeCommand::CancelMediaJob.
    let slow_req = VideoGenRequest {
        tool_id: Some("mock.ui.video-slow".to_string()),
        prompt: "slow clouds to cancel".to_string(),
        ..sample_req.clone()
    };
    let slow_started_ev = bridge.send_blocking(
        BridgeCommand::StartVideoGen {
            project_dir: proj_dir.clone(),
            request: slow_req,
        },
        Duration::from_secs(5),
    );
    let slow_job = match slow_started_ev {
        Some(BridgeEvent::VideoGenStarted { job }) => job,
        other => panic!("expected VideoGenStarted for slow job, got {other:?}"),
    };

    tokio::time::sleep(Duration::from_millis(60)).await;
    let cancel_ev = bridge.send_blocking(
        BridgeCommand::CancelMediaJob {
            project_dir: proj_dir.clone(),
            job_id: slow_job.job_id.clone(),
        },
        Duration::from_secs(5),
    );
    let mut saw_cancelled = matches!(
        cancel_ev,
        Some(BridgeEvent::MediaJobUpdated { ref job })
            if job.job_id == slow_job.job_id && job.state == MediaJobState::Cancelled
    );
    let cancel_deadline = Instant::now() + Duration::from_secs(5);
    while !saw_cancelled && Instant::now() < cancel_deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MediaJobUpdated { job } = ev
                && job.job_id == slow_job.job_id
                && job.state == MediaJobState::Cancelled
            {
                saw_cancelled = true;
                break;
            }
        }
        if !saw_cancelled {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    assert!(
        saw_cancelled,
        "cancelling slow video_gen job via BridgeCommand::CancelMediaJob must reach Cancelled"
    );

    // 5. Invalid VideoGenRequest via BridgeCommand returns structured ActionError(MediaJob).
    let invalid_ev = bridge.send_blocking(
        BridgeCommand::StartVideoGen {
            project_dir: proj_dir.clone(),
            request: VideoGenRequest {
                tool_id: Some("mock.ui.video-fast".to_string()),
                prompt: String::new(),
                reference_image_asset_id: None,
                end_frame_asset_id: None,
                aspect_ratio: None,
                duration_secs: None,
                seed: None,
                deliverable_id: None,
                track_id: None,
                timeline_start_ticks: None,
            },
        },
        Duration::from_secs(5),
    );
    assert!(
        matches!(
            invalid_ev,
            Some(BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::MediaJob,
                ..
            })
        ),
        "invalid StartVideoGen must emit ActionError(MediaJob), got {invalid_ev:?}"
    );

    // 6. Direct DaemonConnection::start_video_gen roundtrip returns a tracked MediaJobRecord.
    let direct_job: MediaJobRecord = conn
        .start_video_gen(&proj_dir, &sample_req, Some(&config_dir))
        .await
        .expect("direct DaemonConnection::start_video_gen");
    assert_eq!(direct_job.tool_id, "mock.ui.video-fast");
    assert_eq!(direct_job.tool_kind, "video_gen");

    conn.shutdown().await.expect("shutdown zondad");
}

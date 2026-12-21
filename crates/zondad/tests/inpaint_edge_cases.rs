use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::json;
use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat,
    INTERNALS_DIR_NAME, Layer, LayerKind, Page, Transform2D, init_project_in_dir, save_project_dir,
    sha256_file,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_plugin::{
    HttpEndpointPolicy, MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolBackend, MediaToolKind,
    MediaToolManifest, MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME,
    SubprocessBackendConfig, find_mock_media_tool_binary,
};
use zonda_proto::{
    Command as ProtoCommand, InpaintApplyMode, InpaintBrushStroke, InpaintEditRequest, InpaintMask,
    MAX_INPAINT_TOTAL_BRUSH_POINTS, NormalizedMaskPoint, NormalizedMaskRect, Transaction,
};
use zonda_render::{RgbaImageBuffer, decode_png_bytes, encode_png_bytes};
use zondad::inpaint::{
    INPAINT_MASKS_CACHE_SUBDIR, rasterize_inpaint_mask_png, rasterize_inpaint_mask_png_cancellable,
};
use zondad::media_job::MAX_CONCURRENT_CACHE_MASK_DECODES;
use zondad::{
    DaemonClient, DaemonConfig, DaemonError, InpaintMediaJobRequest, MediaJobManager,
    MediaJobStartRequest, MediaJobState, WsServerMessage, start_daemon_with_http_policy,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
}

fn make_solid_png_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for chunk in pixels.as_chunks_mut::<4>().0 {
        *chunk = rgba;
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("solid rgba buffer");
    encode_png_bytes(&buf).expect("encode solid png")
}

fn ensure_mock_media_tool_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = find_mock_media_tool_binary() {
            return found;
        }
        let exe_name = if cfg!(windows) {
            "zonda-mock-media-tool.exe"
        } else {
            "zonda-mock-media-tool"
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
        let candidate = target_profile.join(exe_name);
        if candidate.is_file() {
            return candidate;
        }
        let mut cmd = ProcessCommand::new("cargo");
        cmd.args([
            "build",
            "--package",
            "zonda-plugin",
            "--bin",
            "zonda-mock-media-tool",
        ])
        .current_dir(repo_root());
        if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
            cmd.arg("--release");
        }
        let out = cmd.output().expect("build zonda-mock-media-tool");
        assert!(out.status.success());
        candidate
    })
    .clone()
}

fn write_tool_manifest(path: &Path, manifest: &MediaToolManifest) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create tool manifest parent");
    }
    fs::write(
        path,
        serde_json::to_string_pretty(manifest).expect("serialize tool manifest"),
    )
    .expect("write tool manifest");
}

#[test]
fn total_brush_points_cap_and_png_dimension_mismatch_are_rejected_early() {
    // 5 strokes × 2000 points = 10,000 > MAX_INPAINT_TOTAL_BRUSH_POINTS (8,192).
    const { assert!(MAX_INPAINT_TOTAL_BRUSH_POINTS <= 16_384) };
    let big_stroke = InpaintBrushStroke {
        points: vec![NormalizedMaskPoint { x: 0.5, y: 0.5 }; 2_000],
        radius: 0.1,
    };
    let mask = InpaintMask::BrushStrokes {
        strokes: vec![big_stroke; 5],
    };
    assert!(
        mask.validate().is_err(),
        "total cross-stroke brush points exceeding MAX_INPAINT_TOTAL_BRUSH_POINTS must fail"
    );

    // Oversized CacheMaskPath dimensions against a 32x32 target must be rejected at header check.
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = init_project_in_dir(
        &tmp.path().join("bomb-proj"),
        "Bomb Check",
        "2026-12-21T00:00:00Z",
    )
    .expect("init project");
    let cache_dir = project_dir.join(INTERNALS_DIR_NAME).join("cache");
    fs::create_dir_all(&cache_dir).expect("mkdir cache");
    let big_png = make_solid_png_bytes(512, 512, [255, 255, 255, 255]);
    fs::write(cache_dir.join("oversized.png"), &big_png).expect("write oversized png");
    assert!(
        rasterize_inpaint_mask_png(
            &InpaintMask::CacheMaskPath {
                path: ".zonda/cache/oversized.png".to_string(),
            },
            32,
            32,
            &project_dir,
        )
        .is_err()
    );
}

#[tokio::test]
async fn inpaint_security_bypass_cache_mask_preservation_and_midflight_lock_rollback() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let orig_png = make_solid_png_bytes(48, 48, [220, 60, 60, 255]);
    let edited_png = make_solid_png_bytes(48, 48, [30, 180, 140, 255]);
    let src_file = tmp.path().join("src.png");
    let edited_file = tmp.path().join("edited.png");
    fs::write(&src_file, &orig_png).expect("write src");
    fs::write(&edited_file, &edited_png).expect("write edited");

    let (project_dir, mut project) = init_project_in_dir(
        &projects_dir.join("inpaint-edge"),
        "Inpaint Edge",
        "2026-12-21T00:00:00Z",
    )
    .expect("init project");
    let hero_media =
        smart_media_import(&project_dir, &src_file, "media-hero", ImportOptions::default())
            .expect("import hero");
    project.media.insert(hero_media.id.clone(), hero_media);
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 200,
                    height: 200,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    layers: vec![Layer {
                        id: "layer-hero".to_string(),
                        name: "Hero".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D::identity(),
                        content: LayerKind::Image {
                            media_id: "media-hero".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Main".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 200,
            height: 200,
            copy_docs: Vec::new(),
        },
    );
    let _ = save_project_dir(&project_dir, &project).expect("save project");

    let mock_bin = ensure_mock_media_tool_binary();
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);

    let fast_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.inpaint.fast".to_string(),
        name: "Fast Inpaint".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::InpaintEdit,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 2 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--input-image".to_string(),
                "{input_image_path}".to_string(),
                "--mask".to_string(),
                "{mask_path}".to_string(),
                "--mode".to_string(),
                "{mode}".to_string(),
                "--fixture".to_string(),
                edited_file.to_string_lossy().into_owned(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 15_000,
            max_output_bytes: 2 * 1024 * 1024,
            output_extension: Some("png".to_string()),
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-inpaint-fast")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &fast_tool,
    );

    let slow_tool = MediaToolManifest {
        id: "mock.inpaint.slow".to_string(),
        name: "Slow Inpaint".to_string(),
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--input-image".to_string(),
                "{input_image_path}".to_string(),
                "--mask".to_string(),
                "{mask_path}".to_string(),
                "--sleep-ms".to_string(),
                "350".to_string(),
                "--fixture".to_string(),
                edited_file.to_string_lossy().into_owned(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 15_000,
            max_output_bytes: 2 * 1024 * 1024,
            output_extension: Some("png".to_string()),
        })),
        ..fast_tool.clone()
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-inpaint-slow")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &slow_tool,
    );

    let daemon = start_daemon_with_http_policy(
        DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir,
            config_dir: Some(config_dir.clone()),
            projects_dir: Some(projects_dir),
        },
        HttpEndpointPolicy::allow_loopback_for_tests(),
    )
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_str = project_dir.to_string_lossy().into_owned();
    let config_str = config_dir.to_string_lossy().into_owned();
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    // 1. Generic `/v1/media-jobs/start` MUST reject `InpaintEdit` tools (blocks `{mask_path}` bypass).
    let mut hostile_params = BTreeMap::new();
    hostile_params.insert("mask_path".to_string(), json!("/etc/passwd"));
    assert!(
        client
            .start_media_job(&MediaJobStartRequest {
                project_dir: project_str.clone(),
                tool_id: "mock.inpaint.fast".to_string(),
                params: hostile_params,
                media_id: Some("media-hero".to_string()),
                config_dir: Some(config_str.clone()),
            })
            .await
            .is_err(),
        "generic start_media_job must reject MediaToolKind::InpaintEdit tools"
    );

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    // 2. CacheMaskPath E2E: caller's `.zonda/cache/caller_mask.png` is preserved untouched after job finishes,
    // while daemon temp copy under `.zonda/cache/inpaint_masks/` is cleaned up.
    let cache_dir = project_dir.join(INTERNALS_DIR_NAME).join("cache");
    fs::create_dir_all(&cache_dir).expect("mkdir cache");
    let caller_mask_path = cache_dir.join("caller_mask.png");
    let mask_bytes = rasterize_inpaint_mask_png(
        &InpaintMask::NormalizedRects {
            rects: vec![NormalizedMaskRect {
                x: 0.25,
                y: 0.25,
                width: 0.5,
                height: 0.5,
            }],
        },
        48,
        48,
        &project_dir,
    )
    .expect("rasterize caller mask");
    fs::write(&caller_mask_path, &mask_bytes).expect("write caller mask");
    let caller_mask_sha = sha256_file(&caller_mask_path).expect("sha caller mask");

    let cache_job = client
        .start_inpaint_job(&InpaintMediaJobRequest {
            project_dir: project_str.clone(),
            request: InpaintEditRequest {
                asset_id: Some("media-hero".to_string()),
                composition_id: None,
                page_id: None,
                layer_id: None,
                tool_id: Some("mock.inpaint.fast".to_string()),
                mask: InpaintMask::CacheMaskPath {
                    path: ".zonda/cache/caller_mask.png".to_string(),
                },
                prompt: None,
                seed: None,
                apply_mode: InpaintApplyMode::ImportOnly,
            },
            config_dir: Some(config_str.clone()),
        })
        .await
        .expect("start cache mask job");

    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
            .await
            .expect("ws timeout")
            .expect("ws open")
            .expect("ws decode");
        if let WsServerMessage::MediaJobEvent { job, .. } = msg
            && job.job_id == cache_job.job.job_id
            && job.state.is_terminal()
        {
            assert!(
                matches!(job.state, MediaJobState::Succeeded { .. }),
                "cache mask job must succeed, got {:?}",
                job.state
            );
            break;
        }
    }
    assert!(
        caller_mask_path.is_file(),
        "caller-supplied CacheMaskPath must NOT be deleted on job completion"
    );
    assert_eq!(
        sha256_file(&caller_mask_path).expect("sha caller mask after"),
        caller_mask_sha
    );
    let temp_masks_dir = cache_dir.join(INPAINT_MASKS_CACHE_SUBDIR);
    if temp_masks_dir.is_dir() {
        let rem: Vec<_> = fs::read_dir(&temp_masks_dir)
            .expect("read temp masks dir")
            .filter_map(Result::ok)
            .collect();
        assert!(rem.is_empty(), "temp mask copy must be cleaned up: {rem:?}");
    }

    // 3. Mid-flight layer lock causes clean failure and rolls back imported file from `assets/`.
    let assets_before: usize = fs::read_dir(project_dir.join(ASSETS_DIR_NAME))
        .expect("read assets")
        .filter_map(Result::ok)
        .count();

    let slow_job = client
        .start_inpaint_job(&InpaintMediaJobRequest {
            project_dir: project_str.clone(),
            request: InpaintEditRequest {
                asset_id: None,
                composition_id: Some("comp-main".to_string()),
                page_id: Some("page-1".to_string()),
                layer_id: Some("layer-hero".to_string()),
                tool_id: Some("mock.inpaint.slow".to_string()),
                mask: InpaintMask::NormalizedRects {
                    rects: vec![NormalizedMaskRect {
                        x: 0.1,
                        y: 0.1,
                        width: 0.4,
                        height: 0.4,
                    }],
                },
                prompt: None,
                seed: None,
                apply_mode: InpaintApplyMode::ReplaceLayerAsset,
            },
            config_dir: Some(config_str),
        })
        .await
        .expect("start slow inpaint job");

    // Lock `layer-hero` while the subprocess is running.
    let lock_tx = Transaction::single(
        "Lock layer mid-flight",
        ProtoCommand::SetLayerLock {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-hero".to_string(),
            locked: true,
        },
    )
    .expect("lock tx");
    let _ = client
        .dispatch_tx(&project_dir, lock_tx)
        .await
        .expect("commit lock");

    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
            .await
            .expect("ws timeout")
            .expect("ws open")
            .expect("ws decode");
        if let WsServerMessage::MediaJobEvent { job, .. } = msg
            && job.job_id == slow_job.job.job_id
            && job.state.is_terminal()
        {
            assert!(
                matches!(job.state, MediaJobState::Failed { .. }),
                "mid-flight locked layer job must fail cleanly, got {:?}",
                job.state
            );
            break;
        }
    }

    let assets_after: usize = fs::read_dir(project_dir.join(ASSETS_DIR_NAME))
        .expect("read assets after rollback")
        .filter_map(Result::ok)
        .count();
    assert_eq!(
        assets_after, assets_before,
        "failed mid-flight layer-lock commit must roll back imported file from assets/"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[test]
fn brush_rasterizer_diagonal_adversarial_completes_fast_and_cancels_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = init_project_in_dir(
        &tmp.path().join("dos-proj"),
        "DoS Check",
        "2026-12-21T00:00:00Z",
    )
    .expect("init project");

    // 1. 8,192 points alternating (0,0) and (1,1) at tiny radius on 4K canvas.
    let mut alt_strokes = Vec::with_capacity(4);
    for _ in 0..4 {
        let mut pts = Vec::with_capacity(2_048);
        for i in 0..2_048 {
            if i % 2 == 0 {
                pts.push(NormalizedMaskPoint { x: 0.0, y: 0.0 });
            } else {
                pts.push(NormalizedMaskPoint { x: 1.0, y: 1.0 });
            }
        }
        alt_strokes.push(InpaintBrushStroke {
            points: pts,
            radius: 1e-5,
        });
    }
    let alt_mask = InpaintMask::BrushStrokes {
        strokes: alt_strokes,
    };
    alt_mask.validate().expect("adversarial alt mask valid");

    let t0 = Instant::now();
    let png = rasterize_inpaint_mask_png(&alt_mask, 4096, 4096, &project_dir)
        .expect("4K alternating diagonal mask must rasterize cleanly");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(
        t0.elapsed() < Duration::from_secs(15),
        "4K 8,192-point alternating diagonal rasterization took too long: {:?}",
        t0.elapsed()
    );

    // 2. 8,192 distinct diagonal segments (defeating identical-segment dedup) on 2K canvas.
    let mut distinct_strokes = Vec::with_capacity(4);
    for s in 0..4 {
        let mut pts = Vec::with_capacity(2_048);
        for i in 0..2_048 {
            let eps = ((s * 2_048 + i) as f32) * 1e-5;
            if i % 2 == 0 {
                pts.push(NormalizedMaskPoint {
                    x: eps.min(0.25),
                    y: 0.0,
                });
            } else {
                pts.push(NormalizedMaskPoint {
                    x: 1.0,
                    y: (1.0 - eps).max(0.75),
                });
            }
        }
        distinct_strokes.push(InpaintBrushStroke {
            points: pts,
            radius: 1e-5,
        });
    }
    let distinct_mask = InpaintMask::BrushStrokes {
        strokes: distinct_strokes,
    };
    distinct_mask.validate().expect("distinct mask valid");

    let t1 = Instant::now();
    let png2 = rasterize_inpaint_mask_png(&distinct_mask, 2048, 2048, &project_dir)
        .expect("2K distinct diagonal mask must rasterize cleanly");
    assert!(png2.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(
        t1.elapsed() < Duration::from_secs(15),
        "2K 8,192-point distinct diagonal rasterization took too long: {:?}",
        t1.elapsed()
    );

    // 3. Cancellation flag aborts rasterization promptly with MediaJobCancelled.
    let cancel_flag = AtomicBool::new(true);
    let err = rasterize_inpaint_mask_png_cancellable(
        &distinct_mask,
        4096,
        4096,
        &project_dir,
        &cancel_flag,
    )
    .expect_err("pre-cancelled rasterization must abort");
    assert!(
        matches!(err, DaemonError::MediaJobCancelled),
        "expected MediaJobCancelled, got {err:?}"
    );
    cancel_flag.store(false, Ordering::SeqCst);
}

#[test]
fn cache_mask_decode_admission_is_strictly_bounded() {
    let manager = MediaJobManager::new();
    let mut held_permits = Vec::new();
    for _ in 0..MAX_CONCURRENT_CACHE_MASK_DECODES {
        held_permits.push(
            manager
                .try_acquire_cache_mask_decode_permit()
                .expect("permit within bound"),
        );
    }
    let overflow = manager.try_acquire_cache_mask_decode_permit();
    assert!(
        matches!(
            overflow,
            Err(DaemonError::CacheMaskDecodeBusy {
                limit
            }) if limit == MAX_CONCURRENT_CACHE_MASK_DECODES
        ),
        "exceeding MAX_CONCURRENT_CACHE_MASK_DECODES must fail immediately with CacheMaskDecodeBusy"
    );

    // Releasing one permit restores admission.
    drop(held_permits.pop());
    let regained = manager
        .try_acquire_cache_mask_decode_permit()
        .expect("permit available after release");
    drop(regained);
    drop(held_permits);
}

#[tokio::test]
async fn cache_mask_decode_permit_survives_task_abort_until_blocking_work_finishes() {
    let manager = Arc::new(MediaJobManager::new());
    let mut handles = Vec::new();
    let mut entered_rxs = Vec::new();
    let mut release_txs = Vec::new();
    let mut done_rxs = Vec::new();

    for _ in 0..MAX_CONCURRENT_CACHE_MASK_DECODES {
        let mgr = Arc::clone(&manager);
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        entered_rxs.push(entered_rx);
        release_txs.push(release_tx);
        done_rxs.push(done_rx);

        handles.push(tokio::spawn(async move {
            let _ = mgr
                .run_with_cache_mask_decode_permit(move || {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                    let _ = done_tx.send(());
                    Ok(())
                })
                .await;
        }));
    }

    // Wait until every blocking closure has entered and owns its decode permit.
    for rx in entered_rxs {
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("blocking decode closure start timeout")
            .expect("blocking decode closure must start");
    }

    // Simulate abrupt client disconnect: abort and drain every outer async task.
    for handle in &handles {
        handle.abort();
    }
    for handle in handles {
        let _ = handle.await;
    }

    // Because permit ownership lives inside the blocking closure, admission MUST stay saturated!
    let overflow = manager.try_acquire_cache_mask_decode_permit();
    assert!(
        matches!(
            overflow,
            Err(DaemonError::CacheMaskDecodeBusy {
                limit
            }) if limit == MAX_CONCURRENT_CACHE_MASK_DECODES
        ),
        "aborting outer async future must NOT release cache mask decode permit early"
    );

    // Unblock the blocking closures and wait for them to complete & drop their permits.
    for tx in release_txs {
        let _ = tx.send(());
    }
    for rx in done_rxs {
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("blocking closure finish timeout")
            .expect("blocking closure signaled done");
    }

    // Wait briefly for the blocking closure stack frame to drop `_permit`, then verify all
    // permits are cleanly restored.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let mut regained = Vec::new();
        for _ in 0..MAX_CONCURRENT_CACHE_MASK_DECODES {
            if let Ok(p) = manager.try_acquire_cache_mask_decode_permit() {
                regained.push(p);
            }
        }
        if regained.len() == MAX_CONCURRENT_CACHE_MASK_DECODES {
            break;
        }
        drop(regained);
        assert!(
            Instant::now() < deadline,
            "decode permits were not restored after blocking closures exited"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[test]
fn brush_rasterizer_overlapping_large_radius_jittered_segments_on_4k_is_fast_and_exact() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = init_project_in_dir(
        &tmp.path().join("overlap-4k-proj"),
        "Overlap 4K",
        "2026-12-21T00:00:00Z",
    )
    .expect("init project");

    // 4 strokes × 2,048 points (8,188 distinct jittered horizontal segments) along y = 0.25,
    // x ∈ [0.25, 0.75] at radius = 0.25, leaving bottom half y > 0.5 unpainted.
    let mut strokes = Vec::with_capacity(4);
    for s in 0..4 {
        let mut pts = Vec::with_capacity(2_048);
        for i in 0..2_048 {
            let jitter = ((s * 2_048 + i) as f32) * 1e-6;
            let x = if i % 2 == 0 {
                0.25 + jitter
            } else {
                0.75 - jitter
            };
            let y = 0.25 + ((i % 7) as f32) * 1e-6;
            pts.push(NormalizedMaskPoint { x, y });
        }
        strokes.push(InpaintBrushStroke {
            points: pts,
            radius: 0.25,
        });
    }
    let mask = InpaintMask::BrushStrokes { strokes };
    mask.validate().expect("overlapping 4K mask valid");

    let t0 = Instant::now();
    let png = rasterize_inpaint_mask_png(&mask, 4096, 4096, &project_dir)
        .expect("4K overlapping large-radius mask must rasterize cleanly");
    assert!(
        t0.elapsed() < Duration::from_secs(15),
        "4K 8,188 overlapping large-radius segments took too long: {:?}",
        t0.elapsed()
    );

    let decoded = decode_png_bytes(&png).expect("decode 4K mask PNG");
    assert_eq!((decoded.width, decoded.height), (4096, 4096));
    let px = &decoded.pixels;
    let pixel_r = |x: u32, y: u32| -> u8 {
        let idx = ((y as usize) * 4096 + (x as usize)) * 4;
        px[idx]
    };
    // Center of painted horizontal strip at y = 0.25 (1024), x = 0.5 (2048) must be white.
    assert_eq!(pixel_r(2048, 1024), 255);
    // Unpainted bottom half (y > 0.5, e.g., y = 3072 and y = 3800) must remain strictly 0.
    assert_eq!(pixel_r(2048, 3072), 0);
    assert_eq!(pixel_r(100, 3800), 0);
}

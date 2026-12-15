use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, EvaluatedLayer, Layer, LayerKind,
    MAX_WGSL_SHADER_BYTES, MediaKind, MediaStorage, Page, ShaderParamValue, SmartMedia, Timeline,
    Track, TrackKind, Transform2D, eval, eval_static_composition, init_project_in_dir,
    load_project_dir, save_project_dir,
};
use zonda_plugin::{
    PLUGINS_DIR_NAME, PluginSource, PluginWarningCode, SHADER_FILTER_COLOR_GRADE_ID,
    SHADER_PACK_MANIFEST_FILE_NAME, SHADER_TRANSITION_WIPE_HORIZONTAL_ID, ShaderFilterTarget,
};
use zonda_proto::{Command, RippleDeleteTarget, Transaction};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    ApplyClipTransitionRequest, ApplyShaderFilterRequest, DaemonClient, DaemonConfig,
    DocumentMirror, start_daemon,
};

const CUSTOM_TINT_WGSL: &str = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}
@group(0) @binding(0) var<uniform> params: EffectUniforms;
@group(1) @binding(0) var input_tex: texture_2d<f32>;
@group(1) @binding(1) var input_sampler: sampler;
@fragment fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let px = textureSample(input_tex, input_sampler, uv);
    let mix_amt = clamp(params.p0.x, 0.0, 1.0);
    let rgb = clamp(mix(px.rgb, params.p1.rgb, mix_amt), vec3<f32>(0.0), vec3<f32>(1.0));
    let a = clamp(px.a * params.control.y, 0.0, 1.0);
    return vec4<f32>(rgb * a, a);
}
"#;

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("ms")
}

fn seed_project(dir: &Path) -> std::path::PathBuf {
    let (canonical, mut project) =
        init_project_in_dir(dir, "Daemon WGSL Test", "2026-04-10T00:00:00Z").expect("init");
    for id in ["img-a", "img-b"] {
        project.media.insert(
            id.to_string(),
            SmartMedia {
                id: id.to_string(),
                kind: MediaKind::Image,
                storage: MediaStorage::CopiedAsset,
                asset_path: format!("assets/{id}.png"),
                sha256: "c".repeat(64),
                size_bytes: 128,
                width: 64,
                height: 64,
                duration: None,
            },
        );
    }
    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(10, 12, 16, 255),
                    layers: vec![Layer {
                        id: "l1".to_string(),
                        name: "Hero".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D::identity(),
                        content: LayerKind::Image {
                            media_id: "img-a".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: ms(2_000),
                    tracks: vec![
                        Track {
                            id: "t1".to_string(),
                            name: "T1".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "c1".to_string(),
                                name: "Clip 1".to_string(),
                                media_id: "img-a".to_string(),
                                timeline_in: ms(0),
                                duration: ms(1_500),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D::identity(),
                            }],
                        },
                        Track {
                            id: "t2".to_string(),
                            name: "T2".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "c2".to_string(),
                                name: "Clip 2".to_string(),
                                media_id: "img-b".to_string(),
                                timeline_in: ms(500),
                                duration: ms(1_500),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D::identity(),
                            }],
                        },
                    ],
                },
            },
        },
    );
    save_project_dir(&canonical, &project).expect("save");
    canonical
}

#[tokio::test]
async fn zondad_reloads_wgsl_shader_packs_applies_undoable_filters_and_transitions_and_syncs_mirror()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");
    let proj_dir = seed_project(&projects_dir.join("wgsl-demo"));

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // 1. Initial plugin listing exposes built-in starter shaders with zero warnings.
    let initial = client
        .list_plugins(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("list plugins");
    assert!(initial.warnings.is_empty());
    assert!(
        initial
            .shader_effects
            .iter()
            .any(|s| s.shader.id == SHADER_FILTER_COLOR_GRADE_ID)
    );
    assert!(
        initial
            .shader_effects
            .iter()
            .any(|s| s.shader.id == SHADER_TRANSITION_WIPE_HORIZONTAL_ID)
    );

    // 2. Hot-add a project-local shader pack with one valid `.wgsl` filter + one invalid & one oversized `.wgsl`.
    let pack_dir = proj_dir.join(PLUGINS_DIR_NAME).join("studio-shaders");
    fs::create_dir_all(&pack_dir).expect("mkdir pack");
    fs::write(pack_dir.join("studio_tint.wgsl"), CUSTOM_TINT_WGSL).expect("write good wgsl");
    fs::write(pack_dir.join("bad_syntax.wgsl"), "not valid wgsl @@@").expect("write bad wgsl");
    fs::write(
        pack_dir.join("too_large.wgsl"),
        "a".repeat(MAX_WGSL_SHADER_BYTES + 16),
    )
    .expect("write oversized wgsl");
    fs::write(
        pack_dir.join(SHADER_PACK_MANIFEST_FILE_NAME),
        r#"{
  "schema_version": 1,
  "id": "studio.wgsl.pack",
  "name": "Studio WGSL Pack",
  "version": "1.0.0",
  "shaders": [
    {
      "id": "studio-tint",
      "name": "Studio Tint",
      "kind": "filter",
      "wgsl_file": "studio_tint.wgsl",
      "params": [
        { "name": "amount", "slot": 0, "component": 0, "default": { "type": "float", "value": 0.4 }, "min": 0.0, "max": 1.0 },
        { "name": "color", "slot": 1, "component": 0, "default": { "type": "color", "value": { "r": 1.0, "g": 0.5, "b": 0.2, "a": 1.0 } }, "min": 0.0, "max": 1.0 }
      ]
    },
    { "id": "bad-syntax", "name": "Bad", "kind": "filter", "wgsl_file": "bad_syntax.wgsl" },
    { "id": "too-large", "name": "Huge", "kind": "filter", "wgsl_file": "too_large.wgsl" }
  ]
}"#,
    )
    .expect("write shaders.json");

    // 3. Reload plugins via zondad -> valid custom shader loads, invalid ones emit structured warnings.
    let reloaded = client
        .reload_plugins(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("reload plugins");
    let custom = reloaded
        .shader_effects
        .iter()
        .find(|s| s.shader.id == "studio-tint")
        .expect("reloaded custom shader present");
    assert_eq!(custom.source, PluginSource::ProjectLocal);
    assert!(
        !reloaded
            .shader_effects
            .iter()
            .any(|s| s.shader.id == "bad-syntax" || s.shader.id == "too-large")
    );
    let warn_codes: Vec<PluginWarningCode> = reloaded.warnings.iter().map(|w| w.code).collect();
    assert!(warn_codes.contains(&PluginWarningCode::InvalidShader));
    assert!(warn_codes.contains(&PluginWarningCode::ShaderTooLarge));

    // 4. Open project & attach mirror, then apply filter + transition via daemon endpoints.
    let opened = client
        .open_project(&proj_dir, Some(&config_dir))
        .await
        .expect("open project");
    let mut mirror = DocumentMirror::from_parts(proj_dir.clone(), opened.revision, opened.project);

    let filter_res = client
        .apply_shader_filter(&ApplyShaderFilterRequest {
            project_dir: proj_dir.to_string_lossy().into_owned(),
            shader_id: "studio-tint".to_string(),
            target: ShaderFilterTarget::PageLayer {
                composition_id: "comp-static".to_string(),
                page_id: "p1".to_string(),
                layer_id: "l1".to_string(),
            },
            binding_id: Some("fx-studio-1".to_string()),
            params: BTreeMap::from([("amount".to_string(), ShaderParamValue::Float(0.75))]),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("apply shader filter");
    mirror
        .apply_ws_diff(
            &client,
            filter_res.base_revision,
            filter_res.revision,
            &filter_res.diff,
        )
        .await
        .expect("mirror filter diff");
    let scene_filtered = eval_static_composition(mirror.project(), "comp-static").expect("eval");
    assert!(matches!(scene_filtered.layers.first(), Some(EvaluatedLayer::Filtered(_))));

    let tr_res = client
        .apply_clip_transition(&ApplyClipTransitionRequest {
            project_dir: proj_dir.to_string_lossy().into_owned(),
            shader_id: SHADER_TRANSITION_WIPE_HORIZONTAL_ID.to_string(),
            composition_id: "comp-timed".to_string(),
            from_track_id: "t1".to_string(),
            from_clip_id: "c1".to_string(),
            to_track_id: "t2".to_string(),
            to_clip_id: "c2".to_string(),
            transition_id: Some("tr-wipe-1".to_string()),
            params: BTreeMap::from([("softness".to_string(), ShaderParamValue::Float(0.05))]),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("apply clip transition");
    mirror
        .apply_ws_diff(&client, tr_res.base_revision, tr_res.revision, &tr_res.diff)
        .await
        .expect("mirror transition diff");
    let f_mid = eval(mirror.project(), "comp-timed", ms(1_000)).expect("eval transition mid");
    assert!(matches!(
        f_mid.layers.first(),
        Some(EvaluatedLayer::Transition(tr)) if tr.progress_bps == 5_000
    ));

    // 5. Undo reverts transition cleanly; second Undo reverts filter cleanly; Redo restores both!
    let undo1 = client.undo(&proj_dir).await.expect("undo transition");
    mirror
        .apply_ws_diff(&client, undo1.base_revision, undo1.revision, &undo1.diff)
        .await
        .expect("mirror undo 1");
    let f_mid_undone = eval(mirror.project(), "comp-timed", ms(1_000)).expect("eval undone");
    assert!(
        !f_mid_undone
            .layers
            .iter()
            .any(|l| matches!(l, EvaluatedLayer::Transition(_))),
        "undo must remove transition cleanly"
    );

    let undo2 = client.undo(&proj_dir).await.expect("undo filter");
    mirror
        .apply_ws_diff(&client, undo2.base_revision, undo2.revision, &undo2.diff)
        .await
        .expect("mirror undo 2");
    let scene_undone = eval_static_composition(mirror.project(), "comp-static").expect("eval");
    assert!(matches!(scene_undone.layers.first(), Some(EvaluatedLayer::Image(_))));

    let redo1 = client.redo(&proj_dir).await.expect("redo filter");
    mirror
        .apply_ws_diff(&client, redo1.base_revision, redo1.revision, &redo1.diff)
        .await
        .expect("mirror redo 1");
    let scene_redone = eval_static_composition(mirror.project(), "comp-static").expect("eval");
    assert!(matches!(scene_redone.layers.first(), Some(EvaluatedLayer::Filtered(_))));

    let redo2 = client.redo(&proj_dir).await.expect("redo transition");
    mirror
        .apply_ws_diff(&client, redo2.base_revision, redo2.revision, &redo2.diff)
        .await
        .expect("mirror redo 2");
    let f_mid_redone = eval(mirror.project(), "comp-timed", ms(1_000)).expect("eval redone");
    assert!(matches!(f_mid_redone.layers.first(), Some(EvaluatedLayer::Transition(_))));

    // 6. Apply a filter to timed clip `c1`, then run timeline edits (`TrimClip` ending the
    // transition overlap and `RippleDelete` removing the filtered clip) through `zondad` —
    // commits, reloads from disk, evals, and subsequent filter applies must all succeed.
    let clip_filter_res = client
        .apply_shader_filter(&ApplyShaderFilterRequest {
            project_dir: proj_dir.to_string_lossy().into_owned(),
            shader_id: SHADER_FILTER_COLOR_GRADE_ID.to_string(),
            target: ShaderFilterTarget::TrackClip {
                composition_id: "comp-timed".to_string(),
                track_id: "t1".to_string(),
                clip_id: "c1".to_string(),
            },
            binding_id: Some("fx-c1".to_string()),
            params: BTreeMap::new(),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("apply clip filter to c1");
    mirror
        .apply_ws_diff(
            &client,
            clip_filter_res.base_revision,
            clip_filter_res.revision,
            &clip_filter_res.diff,
        )
        .await
        .expect("mirror clip filter");

    let trim_tx = Transaction::single(
        "Trim c1 to end transition overlap",
        Command::TrimClip {
            composition_id: "comp-timed".to_string(),
            track_id: "t1".to_string(),
            clip_id: "c1".to_string(),
            timeline_in: ms(0),
            duration: ms(400),
            source_in: Ticks::ZERO,
        },
    )
    .expect("build trim tx");
    let trim_res = client
        .dispatch_tx(&proj_dir, trim_tx)
        .await
        .expect("TrimClip ending transition overlap must commit cleanly");
    mirror
        .apply_ws_diff(
            &client,
            trim_res.base_revision,
            trim_res.revision,
            &trim_res.diff,
        )
        .await
        .expect("mirror trim");
    let f_trimmed = eval(mirror.project(), "comp-timed", ms(1_000)).expect("eval after trim");
    assert!(
        matches!(f_trimmed.layers.first(), Some(EvaluatedLayer::Image(img)) if img.media_id == "img-b"),
        "non-overlapping transition must be skipped cleanly in eval"
    );

    let ripple_tx = Transaction::single(
        "Ripple delete filtered clip c1",
        Command::RippleDelete {
            composition_id: "comp-timed".to_string(),
            target: RippleDeleteTarget::Clip {
                track_id: "t1".to_string(),
                clip_id: "c1".to_string(),
            },
        },
    )
    .expect("build ripple delete tx");
    let ripple_res = client
        .dispatch_tx(&proj_dir, ripple_tx)
        .await
        .expect("RippleDelete of filtered/transitioned clip must commit cleanly");
    mirror
        .apply_ws_diff(
            &client,
            ripple_res.base_revision,
            ripple_res.revision,
            &ripple_res.diff,
        )
        .await
        .expect("mirror ripple delete");

    // Project persisted on disk with stale bindings must reload cleanly.
    let (_, reloaded_from_disk) =
        load_project_dir(&proj_dir).expect("project with stale bindings must reload from disk");
    let _ = eval(&reloaded_from_disk, "comp-timed", ms(1_000)).expect("eval reloaded");

    // Applying a new filter to remaining clip `c2` succeeds despite prior stale bindings.
    let c2_filter_res = client
        .apply_shader_filter(&ApplyShaderFilterRequest {
            project_dir: proj_dir.to_string_lossy().into_owned(),
            shader_id: SHADER_FILTER_COLOR_GRADE_ID.to_string(),
            target: ShaderFilterTarget::TrackClip {
                composition_id: "comp-timed".to_string(),
                track_id: "t2".to_string(),
                clip_id: "c2".to_string(),
            },
            binding_id: Some("fx-c2".to_string()),
            params: BTreeMap::new(),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("applying new filter after stale bindings must succeed");
    mirror
        .apply_ws_diff(
            &client,
            c2_filter_res.base_revision,
            c2_filter_res.revision,
            &c2_filter_res.diff,
        )
        .await
        .expect("mirror c2 filter");
    let f_c2 = eval(mirror.project(), "comp-timed", ms(1_000)).expect("eval filtered c2");
    assert!(matches!(f_c2.layers.first(), Some(EvaluatedLayer::Filtered(_))));

    daemon.shutdown().await.expect("shutdown zondad");
}

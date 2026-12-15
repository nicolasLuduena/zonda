use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Layer, LayerKind, MAX_WGSL_SHADER_BYTES,
    MediaKind, MediaStorage, Page, Project, ShaderKind, ShaderParamValue, SmartMedia, Timeline,
    Track, TrackKind, Transform2D, init_project_in_dir, read_shader_effects_ext, save_project_dir,
};
use zonda_plugin::{
    ApplyClipTransitionOptions, ApplyShaderFilterOptions, PLUGINS_DIR_NAME, PluginError,
    PluginRegistry, PluginSource, PluginWarningCode, SHADER_FILTER_COLOR_GRADE_ID,
    SHADER_FILTER_VIGNETTE_ID, SHADER_PACK_MANIFEST_FILE_NAME, SHADER_TRANSITION_CROSSFADE_ID,
    SHADER_TRANSITION_WIPE_HORIZONTAL_ID, ShaderFilterTarget, validate_wgsl_shader_source,
};
use zonda_time::{FrameRate, Rational, Ticks};

const CUSTOM_FILTER_WGSL: &str = r#"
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
    let boost = clamp(params.p0.x, 0.0, 2.0);
    let rgb = clamp(px.rgb * vec3<f32>(boost, 1.0, 1.0), vec3<f32>(0.0), vec3<f32>(1.0));
    let a = clamp(px.a * params.control.y, 0.0, 1.0);
    return vec4<f32>(rgb * a, a);
}
"#;

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("valid ms")
}

fn build_project(dir: &Path) -> (std::path::PathBuf, Project) {
    let (canonical, mut project) =
        init_project_in_dir(dir, "Shader Plugin Test", "2026-04-10T00:00:00Z").expect("init");
    for id in ["img-a", "img-b"] {
        project.media.insert(
            id.to_string(),
            SmartMedia {
                id: id.to_string(),
                kind: MediaKind::Image,
                storage: MediaStorage::CopiedAsset,
                asset_path: format!("assets/{id}.png"),
                sha256: "b".repeat(64),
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
                    background: ColorRgba::from_u8(0, 0, 0, 255),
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
    (canonical, project)
}

#[test]
fn discovers_builtin_and_project_wgsl_packs_and_emits_pure_commands() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let (proj_dir, project) = build_project(&tmp.path().join("proj"));

    // 1. Built-in discovery loads all 4 starter shaders with zero warnings.
    let builtin_reg = PluginRegistry::discover(Some(&cfg_dir), Some(&proj_dir)).expect("discover");
    assert!(builtin_reg.warnings().is_empty(), "{:?}", builtin_reg.warnings());
    for id in [
        SHADER_FILTER_COLOR_GRADE_ID,
        SHADER_FILTER_VIGNETTE_ID,
        SHADER_TRANSITION_CROSSFADE_ID,
        SHADER_TRANSITION_WIPE_HORIZONTAL_ID,
    ] {
        let resolved = builtin_reg.shader_effect(id).expect("builtin shader present");
        assert_eq!(resolved.source, PluginSource::BuiltIn);
        assert_eq!(resolved.sha256.len(), 64);
    }

    // 2. Add a project-local file-backed WGSL shader pack.
    let pack_dir = proj_dir.join(PLUGINS_DIR_NAME).join("custom-fx");
    fs::create_dir_all(&pack_dir).expect("mkdir pack");
    fs::write(pack_dir.join("red_boost.wgsl"), CUSTOM_FILTER_WGSL).expect("write wgsl");
    let manifest_json = r#"{
  "schema_version": 1,
  "id": "studio.custom.fx",
  "name": "Custom Studio FX",
  "version": "1.0.0",
  "shaders": [
    {
      "id": "red-boost",
      "name": "Red Boost",
      "kind": "filter",
      "wgsl_file": "red_boost.wgsl",
      "params": [
        { "name": "boost", "slot": 0, "component": 0, "default": { "type": "float", "value": 1.25 }, "min": 0.0, "max": 2.0 }
      ]
    }
  ]
}"#;
    fs::write(pack_dir.join(SHADER_PACK_MANIFEST_FILE_NAME), manifest_json).expect("write manifest");

    let reg = PluginRegistry::discover(Some(&cfg_dir), Some(&proj_dir)).expect("rediscover");
    assert!(reg.warnings().is_empty(), "warnings: {:?}", reg.warnings());
    let custom = reg.shader_effect("red-boost").expect("custom shader loaded");
    assert_eq!(custom.source, PluginSource::ProjectLocal);

    // 3. Applying filter and transition emits pure proto::Transactions without mutating `project`.
    let before = project.clone();
    let tx_filter = reg
        .build_apply_shader_filter_transaction(
            "red-boost",
            &project,
            &ApplyShaderFilterOptions {
                target: ShaderFilterTarget::PageLayer {
                    composition_id: "comp-static".to_string(),
                    page_id: "p1".to_string(),
                    layer_id: "l1".to_string(),
                },
                binding_id: None,
                params: BTreeMap::from([("boost".to_string(), ShaderParamValue::Float(1.5))]),
            },
        )
        .expect("build filter tx");
    assert_eq!(tx_filter.commands.len(), 1);
    assert_eq!(project, before, "plugin must never mutate Project directly");
    assert!(read_shader_effects_ext(&project).expect("read ext").is_none());

    let tx_transition = reg
        .build_apply_clip_transition_transaction(
            SHADER_TRANSITION_WIPE_HORIZONTAL_ID,
            &project,
            &ApplyClipTransitionOptions {
                composition_id: "comp-timed".to_string(),
                from_track_id: "t1".to_string(),
                from_clip_id: "c1".to_string(),
                to_track_id: "t2".to_string(),
                to_clip_id: "c2".to_string(),
                transition_id: None,
                params: BTreeMap::from([("softness".to_string(), ShaderParamValue::Float(0.05))]),
            },
        )
        .expect("build transition tx");
    assert_eq!(tx_transition.commands.len(), 1);
    assert_eq!(project, before);
}

#[test]
fn adversarial_untrusted_wgsl_packs_are_safely_rejected_without_breaking_valid_shaders() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let (proj_dir, _) = build_project(&tmp.path().join("proj"));

    // Direct validator checks for every adversarial class.
    let huge = " ".repeat(MAX_WGSL_SHADER_BYTES + 1);
    assert!(matches!(
        validate_wgsl_shader_source(&huge, ShaderKind::Filter, MAX_WGSL_SHADER_BYTES),
        Err(PluginError::ShaderTooLarge { .. })
    ));

    let syntax_err = "@fragment fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> { broken ??? }";
    assert!(matches!(
        validate_wgsl_shader_source(syntax_err, ShaderKind::Filter, MAX_WGSL_SHADER_BYTES),
        Err(PluginError::InvalidShader { .. })
    ));

    // Compute shader forbidden.
    let compute_wgsl = "@compute @workgroup_size(1) fn fs_filter() {}";
    assert!(matches!(
        validate_wgsl_shader_source(compute_wgsl, ShaderKind::Filter, MAX_WGSL_SHADER_BYTES),
        Err(PluginError::InvalidShader { .. })
    ));

    // Storage buffer forbidden.
    let storage_wgsl = r#"
@group(0) @binding(0) var<storage, read_write> bad: array<f32>;
@group(1) @binding(0) var input_tex: texture_2d<f32>;
@group(1) @binding(1) var input_sampler: sampler;
@fragment fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(input_tex, input_sampler, uv);
}
"#;
    assert!(matches!(
        validate_wgsl_shader_source(storage_wgsl, ShaderKind::Filter, MAX_WGSL_SHADER_BYTES),
        Err(PluginError::InvalidShader { .. })
    ));

    // Wrong entry point / kind mismatch (filter shader validated as transition).
    assert!(matches!(
        validate_wgsl_shader_source(CUSTOM_FILTER_WGSL, ShaderKind::Transition, MAX_WGSL_SHADER_BYTES),
        Err(PluginError::InvalidShader { .. })
    ));

    // Pack containing one valid shader + oversized + syntax-error + contract-mismatch + symlink escape.
    let pack_dir = proj_dir.join(PLUGINS_DIR_NAME).join("mixed-pack");
    fs::create_dir_all(&pack_dir).expect("mkdir pack");
    fs::write(pack_dir.join("good.wgsl"), CUSTOM_FILTER_WGSL).expect("write good");
    fs::write(pack_dir.join("oversized.wgsl"), "a".repeat(MAX_WGSL_SHADER_BYTES + 64))
        .expect("write oversized");
    fs::write(pack_dir.join("broken.wgsl"), "fn not_valid_wgsl(").expect("write broken");
    fs::write(pack_dir.join("wrong_ep.wgsl"), CUSTOM_FILTER_WGSL).expect("write wrong_ep");

    let outside = tmp.path().join("outside_secret.wgsl");
    fs::write(&outside, CUSTOM_FILTER_WGSL).expect("write outside");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, pack_dir.join("escape.wgsl")).expect("symlink");

    let manifest = r#"{
  "schema_version": 1,
  "id": "untrusted.mixed",
  "name": "Mixed Pack",
  "version": "1.0.0",
  "shaders": [
    { "id": "good-fx", "name": "Good", "kind": "filter", "wgsl_file": "good.wgsl" },
    { "id": "too-big", "name": "Big", "kind": "filter", "wgsl_file": "oversized.wgsl" },
    { "id": "broken-fx", "name": "Broken", "kind": "filter", "wgsl_file": "broken.wgsl" },
    { "id": "mismatch-fx", "name": "Mismatch", "kind": "transition", "wgsl_file": "wrong_ep.wgsl" },
    { "id": "escape-fx", "name": "Escape", "kind": "filter", "wgsl_file": "escape.wgsl" }
  ]
}"#;
    fs::write(pack_dir.join(SHADER_PACK_MANIFEST_FILE_NAME), manifest).expect("write manifest");

    let reg = PluginRegistry::discover(Some(&cfg_dir), Some(&proj_dir)).expect("discover");
    // Valid shader and all built-ins loaded cleanly.
    assert!(reg.shader_effect("good-fx").is_some());
    assert!(reg.shader_effect(SHADER_FILTER_COLOR_GRADE_ID).is_some());
    // Adversarial entries were NOT registered.
    for bad_id in ["too-big", "broken-fx", "mismatch-fx", "escape-fx"] {
        assert!(reg.shader_effect(bad_id).is_none(), "{bad_id} must not register");
    }
    let codes: Vec<PluginWarningCode> = reg.warnings().iter().map(|w| w.code).collect();
    assert!(codes.contains(&PluginWarningCode::ShaderTooLarge), "{codes:?}");
    assert!(codes.contains(&PluginWarningCode::InvalidShader), "{codes:?}");
    #[cfg(unix)]
    assert!(codes.contains(&PluginWarningCode::PathTraversal), "{codes:?}");
}

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{
    AppliedShaderEffectsExt, Clip, ClipTransitionBinding, ColorRgba, Composition, CompositionKind,
    DocError, EvaluatedLayer, EvaluatedVisualSource, Layer, LayerKind, MAX_WGSL_NESTING_DEPTH,
    MAX_WGSL_SHADER_BYTES, MediaKind, MediaStorage, Page, Project,
    SHADER_EFFECTS_EXT_SCHEMA_VERSION, ShaderAsset, ShaderFilterBinding, ShaderKind,
    ShaderParamSpec, ShaderParamValue, ShaderSource, SmartMedia, Timeline, Track, TrackKind,
    Transform2D, eval, eval_static_composition, init_project_in_dir, load_project_dir,
    resolve_project_shader_path, save_project_dir, sha256_bytes, write_shader_effects_ext,
};
use zonda_time::{FrameRate, Rational, Ticks};

const SAMPLE_FILTER_WGSL: &str = r#"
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
    let c = textureSample(input_tex, input_sampler, uv);
    return vec4<f32>(c.rgb * params.p0.rgb, c.a * params.control.y);
}
"#;

const SAMPLE_TRANSITION_WGSL: &str = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}
@group(0) @binding(0) var<uniform> params: EffectUniforms;
@group(1) @binding(0) var from_tex: texture_2d<f32>;
@group(1) @binding(1) var to_tex: texture_2d<f32>;
@group(1) @binding(2) var input_sampler: sampler;
@fragment fn fs_transition(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let a = textureSample(from_tex, input_sampler, uv);
    let b = textureSample(to_tex, input_sampler, uv);
    return mix(a, b, clamp(params.control.x, 0.0, 1.0));
}
"#;

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("valid ms")
}

fn seed_media(project: &mut Project, id: &str, kind: MediaKind, rel_path: &str) {
    project.media.insert(
        id.to_string(),
        SmartMedia {
            id: id.to_string(),
            kind,
            storage: MediaStorage::CopiedAsset,
            asset_path: rel_path.to_string(),
            sha256: "a".repeat(64),
            size_bytes: 256,
            width: 128,
            height: 96,
            duration: (kind == MediaKind::Video).then(|| ms(3_000)),
        },
    );
}

fn make_filter_asset(id: &str, source: ShaderSource, sha256: Option<String>) -> ShaderAsset {
    ShaderAsset {
        id: id.to_string(),
        name: "Tint Filter".to_string(),
        kind: ShaderKind::Filter,
        source,
        sha256,
        params: vec![
            ShaderParamSpec {
                name: "tint".to_string(),
                slot: 0,
                component: 0,
                default: ShaderParamValue::Color(ColorRgba::from_u8(255, 255, 255, 255)),
                min: Some(0.0),
                max: Some(1.0),
            },
            ShaderParamSpec {
                name: "intensity".to_string(),
                slot: 1,
                component: 0,
                default: ShaderParamValue::Float(0.5),
                min: Some(0.0),
                max: Some(1.0),
            },
            ShaderParamSpec {
                name: "offset".to_string(),
                slot: 1,
                component: 1,
                default: ShaderParamValue::Vec2([0.1, 0.2]),
                min: Some(-1.0),
                max: Some(1.0),
            },
        ],
    }
}

fn make_transition_asset(id: &str) -> ShaderAsset {
    ShaderAsset {
        id: id.to_string(),
        name: "Crossfade".to_string(),
        kind: ShaderKind::Transition,
        source: ShaderSource::Inline {
            wgsl: SAMPLE_TRANSITION_WGSL.to_string(),
        },
        sha256: Some(sha256_bytes(SAMPLE_TRANSITION_WGSL.as_bytes())),
        params: vec![ShaderParamSpec {
            name: "softness".to_string(),
            slot: 0,
            component: 0,
            default: ShaderParamValue::Float(0.05),
            min: Some(0.0),
            max: Some(0.5),
        }],
    }
}

fn build_timed_and_static_project(tmp: &Path) -> (std::path::PathBuf, Project) {
    let proj_dir = tmp.join("shader-proj");
    let (canonical_dir, mut project) =
        init_project_in_dir(&proj_dir, "Shader Effects Test", "2026-04-10T00:00:00Z")
            .expect("init project");
    seed_media(&mut project, "img-a", MediaKind::Image, "assets/img-a.png");
    seed_media(&mut project, "img-b", MediaKind::Image, "assets/img-b.png");
    seed_media(&mut project, "vid-a", MediaKind::Video, "assets/vid-a.mp4");
    seed_media(&mut project, "vid-b", MediaKind::Video, "assets/vid-b.mp4");

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(12, 14, 18, 255),
                    layers: vec![Layer {
                        id: "layer-hero".to_string(),
                        name: "Hero".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 64.0,
                            y: 48.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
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
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: ms(2_000),
                    tracks: vec![
                        Track {
                            id: "track-a".to_string(),
                            name: "Clip A".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-a".to_string(),
                                name: "A".to_string(),
                                media_id: "img-a".to_string(),
                                timeline_in: ms(0),
                                duration: ms(1_500),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 64.0,
                                    y: 48.0,
                                    scale_x: 1.0,
                                    scale_y: 1.0,
                                    rotation_deg: 0.0,
                                },
                            }],
                        },
                        Track {
                            id: "track-b".to_string(),
                            name: "Clip B".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-b".to_string(),
                                name: "B".to_string(),
                                media_id: "img-b".to_string(),
                                timeline_in: ms(500),
                                duration: ms(1_500),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 64.0,
                                    y: 48.0,
                                    scale_x: 1.0,
                                    scale_y: 1.0,
                                    rotation_deg: 0.0,
                                },
                            }],
                        },
                    ],
                },
            },
        },
    );

    (canonical_dir, project)
}

#[test]
fn runtime_wgsl_filters_and_transitions_roundtrip_and_evaluate_deterministically() {
    let tmp = TempDir::new().expect("tempdir");
    let (proj_dir, mut project) = build_timed_and_static_project(tmp.path());

    // Write a file-backed shader inside `<project>/assets/shaders/tint.wgsl`.
    let shader_dir = proj_dir.join("assets").join("shaders");
    fs::create_dir_all(&shader_dir).expect("mkdir shaders");
    let shader_file = shader_dir.join("tint.wgsl");
    fs::write(&shader_file, SAMPLE_FILTER_WGSL).expect("write tint.wgsl");

    let mut ext = AppliedShaderEffectsExt::default();
    ext.shaders.insert(
        "tint".to_string(),
        make_filter_asset(
            "tint",
            ShaderSource::AssetFile {
                path: "assets/shaders/tint.wgsl".to_string(),
            },
            Some(sha256_bytes(SAMPLE_FILTER_WGSL.as_bytes())),
        ),
    );
    ext.shaders
        .insert("crossfade".to_string(), make_transition_asset("crossfade"));

    let mut filter_params = BTreeMap::new();
    filter_params.insert(
        "tint".to_string(),
        ShaderParamValue::Color(ColorRgba::from_u8(255, 128, 0, 255)),
    );
    filter_params.insert("intensity".to_string(), ShaderParamValue::Float(0.8));

    ext.layer_filters
        .entry("comp-static".to_string())
        .or_default()
        .entry("page-1".to_string())
        .or_default()
        .entry("layer-hero".to_string())
        .or_default()
        .push(ShaderFilterBinding {
            id: "fx-tint-1".to_string(),
            shader_id: "tint".to_string(),
            enabled: true,
            params: filter_params.clone(),
        });

    ext.clip_filters
        .entry("comp-timed".to_string())
        .or_default()
        .entry("track-a".to_string())
        .or_default()
        .entry("clip-a".to_string())
        .or_default()
        .push(ShaderFilterBinding {
            id: "fx-clip-a".to_string(),
            shader_id: "tint".to_string(),
            enabled: true,
            params: filter_params,
        });

    let mut tr_params = BTreeMap::new();
    tr_params.insert("softness".to_string(), ShaderParamValue::Float(0.1));
    ext.transitions
        .entry("comp-timed".to_string())
        .or_default()
        .push(ClipTransitionBinding {
            id: "tr-ab".to_string(),
            from_track_id: "track-a".to_string(),
            from_clip_id: "clip-a".to_string(),
            to_track_id: "track-b".to_string(),
            to_clip_id: "clip-b".to_string(),
            shader_id: "crossfade".to_string(),
            enabled: true,
            params: tr_params,
        });

    write_shader_effects_ext(&mut project, &ext).expect("write shader effects ext");
    save_project_dir(&proj_dir, &project).expect("save project");
    let (_, reloaded) = load_project_dir(&proj_dir).expect("reload project");
    assert_eq!(project, reloaded, "zonda.json roundtrip must be lossless");

    // 1. Static composition evaluation wraps `layer-hero` in `EvaluatedLayer::Filtered` with packed uniforms.
    let static_scene = eval_static_composition(&reloaded, "comp-static").expect("eval static");
    assert_eq!(static_scene.layers.len(), 1);
    let EvaluatedLayer::Filtered(filtered) = &static_scene.layers[0] else {
        panic!("expected EvaluatedLayer::Filtered, got {:?}", static_scene.layers[0]);
    };
    assert!(matches!(filtered.source, EvaluatedVisualSource::Image(ref img) if img.layer_id == "layer-hero"));
    assert_eq!(filtered.filters.len(), 1);
    assert_eq!(filtered.filters[0].shader_id, "tint");
    assert!((filtered.filters[0].uniform_params[0][0] - 1.0).abs() < 1e-6);
    assert!((filtered.filters[0].uniform_params[1][0] - 0.8).abs() < 1e-6);
    assert!((filtered.filters[0].uniform_params[1][1] - 0.1).abs() < 1e-6);
    assert!((filtered.filters[0].uniform_params[1][2] - 0.2).abs() < 1e-6);

    // 2. Timed evaluation before overlap (`t = 250ms`) emits filtered `clip-a`.
    let f_pre = eval(&reloaded, "comp-timed", ms(250)).expect("eval pre");
    assert_eq!(f_pre.layers.len(), 1);
    assert!(matches!(&f_pre.layers[0], EvaluatedLayer::Filtered(f) if f.filters.len() == 1));

    // 3. Timed evaluation at `t = 500ms` (0% of overlap `[500ms, 1500ms)`) emits Transition with progress = 0.0.
    let f_0 = eval(&reloaded, "comp-timed", ms(500)).expect("eval 0%");
    assert_eq!(f_0.layers.len(), 1);
    let EvaluatedLayer::Transition(tr0) = &f_0.layers[0] else {
        panic!("expected Transition at 0%, got {:?}", f_0.layers[0]);
    };
    assert_eq!(tr0.overlap_start, ms(500));
    assert_eq!(tr0.overlap_duration, ms(1_000));
    assert_eq!(tr0.elapsed_ticks, Ticks::ZERO);
    assert_eq!(tr0.progress_bps, 0);
    assert_eq!(tr0.progress, 0.0);
    assert_eq!(tr0.from.filters.len(), 1, "from clip filter must be preserved");
    assert!(tr0.to.filters.is_empty());
    assert!((tr0.shader.uniform_params[0][0] - 0.1).abs() < 1e-6);

    // 4. Timed evaluation at `t = 1000ms` (50% of overlap) emits Transition with exact progress_bps = 5000.
    let f_50 = eval(&reloaded, "comp-timed", ms(1_000)).expect("eval 50%");
    let EvaluatedLayer::Transition(tr50) = &f_50.layers[0] else {
        panic!("expected Transition at 50%, got {:?}", f_50.layers[0]);
    };
    assert_eq!(tr50.elapsed_ticks, ms(500));
    assert_eq!(tr50.progress_bps, 5_000);
    assert!((tr50.progress - 0.5).abs() < 1e-6);

    // 5. Timed evaluation at `t = 1500ms` (100% — end of overlap) transitions cleanly to standalone `clip-b`.
    let f_100 = eval(&reloaded, "comp-timed", ms(1_500)).expect("eval 100%");
    assert_eq!(f_100.layers.len(), 1);
    assert!(matches!(&f_100.layers[0], EvaluatedLayer::Image(img) if img.media_id == "img-b"));

    // 6. Resolved project shader path succeeds for valid file inside assets/shaders.
    let resolved = resolve_project_shader_path(&proj_dir, "assets/shaders/tint.wgsl")
        .expect("resolve valid shader path");
    assert_eq!(resolved, fs::canonicalize(&shader_file).expect("canonical"));

    // 7. Subsequent timeline/layer edits that end a transition overlap or delete a filtered layer
    // remain valid for Project::validate, persistence/reload, and pure eval(doc, t).
    let mut edited = reloaded.clone();
    if let CompositionKind::Timed { ref mut timeline } =
        edited.compositions.get_mut("comp-timed").expect("timed").body
    {
        // Trim clip-a to [0, 400ms), ending its overlap with clip-b [500ms, 2000ms).
        timeline.tracks[0].clips[0].duration = ms(400);
    }
    if let CompositionKind::Static { ref mut pages } =
        edited.compositions.get_mut("comp-static").expect("static").body
    {
        // Remove the filtered static layer.
        pages[0].layers.clear();
    }
    edited
        .validate()
        .expect("stale transition overlap or deleted filtered layer must not fail Project::validate");
    save_project_dir(&proj_dir, &edited).expect("save edited project");
    let (_, edited_reloaded) = load_project_dir(&proj_dir).expect("reload edited project");
    let f_no_overlap = eval(&edited_reloaded, "comp-timed", ms(250)).expect("eval trimmed clip-a");
    assert!(matches!(&f_no_overlap.layers[0], EvaluatedLayer::Filtered(_)));
    let f_after_gap = eval(&edited_reloaded, "comp-timed", ms(600)).expect("eval non-overlapping clip-b");
    assert!(matches!(&f_after_gap.layers[0], EvaluatedLayer::Image(img) if img.media_id == "img-b"));
    let empty_static = eval_static_composition(&edited_reloaded, "comp-static").expect("eval empty static");
    assert!(empty_static.layers.is_empty());
}

#[test]
fn adversarial_shader_ext_validation_rejects_bounds_paths_and_contract_violations() {
    let tmp = TempDir::new().expect("tempdir");
    let (proj_dir, mut project) = build_timed_and_static_project(tmp.path());

    // 1. Oversized inline WGSL (> MAX_WGSL_SHADER_BYTES) rejected.
    let oversized = ShaderAsset {
        id: "huge".to_string(),
        name: "Huge".to_string(),
        kind: ShaderKind::Filter,
        source: ShaderSource::Inline {
            wgsl: "a".repeat(MAX_WGSL_SHADER_BYTES + 1),
        },
        sha256: None,
        params: vec![],
    };
    assert!(matches!(oversized.validate(), Err(DocError::FileTooLarge { .. })));

    // 2. Excessive nesting depth rejected pre-parse.
    let deep = format!(
        "{}{}",
        "(".repeat(MAX_WGSL_NESTING_DEPTH + 1),
        ")".repeat(MAX_WGSL_NESTING_DEPTH + 1)
    );
    let deep_asset = ShaderAsset {
        id: "deep".to_string(),
        name: "Deep".to_string(),
        kind: ShaderKind::Filter,
        source: ShaderSource::Inline { wgsl: deep },
        sha256: None,
        params: vec![],
    };
    assert!(matches!(deep_asset.validate(), Err(DocError::NestingTooDeep { .. })));

    // 3. Path traversal & symlink escape rejected.
    assert!(matches!(
        resolve_project_shader_path(&proj_dir, "assets/../../etc/passwd.wgsl"),
        Err(DocError::PathTraversal { .. })
    ));
    let outside = tmp.path().join("outside.wgsl");
    fs::write(&outside, SAMPLE_FILTER_WGSL).expect("write outside");
    let shaders_dir = proj_dir.join("assets").join("shaders");
    fs::create_dir_all(&shaders_dir).expect("mkdir shaders");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, shaders_dir.join("escape.wgsl"))
            .expect("create escape symlink");
        assert!(matches!(
            resolve_project_shader_path(&proj_dir, "assets/shaders/escape.wgsl"),
            Err(DocError::PathTraversal { .. })
        ));
    }

    // 4. Filter shader bound as transition rejected.
    let mut bad_kind_ext = AppliedShaderEffectsExt {
        schema_version: SHADER_EFFECTS_EXT_SCHEMA_VERSION,
        shaders: BTreeMap::from([(
            "only-filter".to_string(),
            make_filter_asset(
                "only-filter",
                ShaderSource::Inline {
                    wgsl: SAMPLE_FILTER_WGSL.to_string(),
                },
                None,
            ),
        )]),
        layer_filters: BTreeMap::new(),
        clip_filters: BTreeMap::new(),
        transitions: BTreeMap::from([(
            "comp-timed".to_string(),
            vec![ClipTransitionBinding {
                id: "tr-bad".to_string(),
                from_track_id: "track-a".to_string(),
                from_clip_id: "clip-a".to_string(),
                to_track_id: "track-b".to_string(),
                to_clip_id: "clip-b".to_string(),
                shader_id: "only-filter".to_string(),
                enabled: true,
                params: BTreeMap::new(),
            }],
        )]),
    };
    assert!(write_shader_effects_ext(&mut project, &bad_kind_ext).is_err());

    // 5. Out-of-range or NaN uniform parameter override rejected.
    bad_kind_ext.transitions.clear();
    let mut bad_params = BTreeMap::new();
    bad_params.insert("intensity".to_string(), ShaderParamValue::Float(f32::NAN));
    bad_kind_ext
        .layer_filters
        .entry("comp-static".to_string())
        .or_default()
        .entry("page-1".to_string())
        .or_default()
        .entry("layer-hero".to_string())
        .or_default()
        .push(ShaderFilterBinding {
            id: "fx-nan".to_string(),
            shader_id: "only-filter".to_string(),
            enabled: true,
            params: bad_params,
        });
    assert!(write_shader_effects_ext(&mut project, &bad_kind_ext).is_err());

    // 6. Non-overlapping clips in a transition rejected.
    if let CompositionKind::Timed { ref mut timeline } =
        project.compositions.get_mut("comp-timed").expect("comp").body
    {
        timeline.tracks[0].clips[0].duration = ms(500); // [0, 500ms) adjacent to [500ms, 2000ms) -> 0 overlap
    }
    let non_overlap_ext = AppliedShaderEffectsExt {
        schema_version: SHADER_EFFECTS_EXT_SCHEMA_VERSION,
        shaders: BTreeMap::from([("xfade".to_string(), make_transition_asset("xfade"))]),
        layer_filters: BTreeMap::new(),
        clip_filters: BTreeMap::new(),
        transitions: BTreeMap::from([(
            "comp-timed".to_string(),
            vec![ClipTransitionBinding {
                id: "tr-no-overlap".to_string(),
                from_track_id: "track-a".to_string(),
                from_clip_id: "clip-a".to_string(),
                to_track_id: "track-b".to_string(),
                to_clip_id: "clip-b".to_string(),
                shader_id: "xfade".to_string(),
                enabled: true,
                params: BTreeMap::new(),
            }],
        )]),
    };
    assert!(write_shader_effects_ext(&mut project, &non_overlap_ext).is_err());
}

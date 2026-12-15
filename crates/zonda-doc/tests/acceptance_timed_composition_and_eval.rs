use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, DocError, EvaluatedLayer,
    ExportFormat, Layer, LayerKind, MediaKind, MediaStorage, Page, Project, SmartMedia, Timeline,
    Track, TrackKind, Transform2D, eval, eval_deliverable_at, import_image_copy,
    init_project_in_dir, load_project_dir, resolve_smart_media_path, save_project_dir,
    validate_path_reference,
};
use zonda_time::{FrameRate, Rational, Ticks};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-doc sits two levels below repo root")
        .to_path_buf()
}

fn sample_image_fixture() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn make_video_smart_media(id: &str, storage: MediaStorage, asset_path: &str, size_bytes: u64) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Video,
        storage,
        asset_path: asset_path.to_string(),
        sha256: "a".repeat(64),
        size_bytes,
        width: 128,
        height: 96,
        duration: None,
    }
}

#[test]
fn timed_composition_roundtrip_and_pure_eval_across_timestamps_and_playback_rates() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("timed-project");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Timed Tracer", "2026-12-15T10:00:00Z")
            .expect("init project");

    let video_media = make_video_smart_media(
        "media-video",
        MediaStorage::CopiedAsset,
        "assets/v1_bt709_quads.mp4",
        5_500,
    );
    project
        .media
        .insert(video_media.id.clone(), video_media.clone());

    let one_sec = Ticks::from_seconds(1).expect("1s");
    let half_sec = Ticks::from_millis(500).expect("500ms");
    let quarter_sec = Ticks::from_millis(250).expect("250ms");
    let three_quarters_sec = Ticks::from_millis(750).expect("750ms");
    let two_secs = Ticks::from_seconds(2).expect("2s");

    // Single-track timed Composition with two non-overlapping clips separated by a gap [0.5s, 0.75s):
    // - clip-1: timeline [0.0s, 0.5s), source_in = 0.0s, rate = 1/1
    // - clip-2: timeline [0.75s, 1.25s), source_in = 0.25s, rate = 2/1
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Main Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: two_secs,
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![
                            Clip {
                                id: "clip-1".to_string(),
                                name: "Opening".to_string(),
                                media_id: "media-video".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: half_sec,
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
                            },
                            Clip {
                                id: "clip-2".to_string(),
                                name: "Sped Up".to_string(),
                                media_id: "media-video".to_string(),
                                timeline_in: three_quarters_sec,
                                duration: half_sec,
                                source_in: quarter_sec,
                                playback_rate: Rational::new(2, 1).expect("2/1"),
                                opacity: 0.9,
                                transform: Transform2D {
                                    x: 64.0,
                                    y: 48.0,
                                    scale_x: 1.0,
                                    scale_y: 1.0,
                                    rotation_deg: 0.0,
                                },
                            },
                        ],
                    }],
                },
            },
        },
    );

    project.deliverables.insert(
        "deliv-video".to_string(),
        Deliverable {
            id: "deliv-video".to_string(),
            name: "Cut Preview".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Png,
            width: 256,
            height: 192,
            copy_docs: Vec::new(),
        },
    );

    // Deterministic save -> reload -> re-save byte-identical roundtrip.
    let saved_path = save_project_dir(&canonical_dir, &project).expect("save project");
    let bytes_a = fs::read(&saved_path).expect("read first");
    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload");
    assert_eq!(reloaded, project);
    save_project_dir(&canonical_dir, &reloaded).expect("resave");
    let bytes_b = fs::read(&saved_path).expect("read second");
    assert_eq!(bytes_a, bytes_b);

    // 1. Evaluate at t = 0 -> clip-1 active with source_time = 0.
    let f0 = eval(&reloaded, "comp-timed", Ticks::ZERO).expect("eval t=0");
    let f0_again = eval(&reloaded, "comp-timed", Ticks::ZERO).expect("eval t=0 again");
    assert_eq!(f0, f0_again, "eval must be pure and deterministic");
    assert_eq!(f0.time, Ticks::ZERO);
    assert_eq!(f0.page_id, None);
    assert_eq!(f0.canvas_width, 128);
    assert_eq!(f0.canvas_height, 96);
    assert_eq!(f0.layers.len(), 1);
    match &f0.layers[0] {
        EvaluatedLayer::Video(v) => {
            assert_eq!(v.track_id, "track-v1");
            assert_eq!(v.clip_id, "clip-1");
            assert_eq!(v.media_id, "media-video");
            assert_eq!(v.source_time, Ticks::ZERO);
            assert_eq!(v.storage, MediaStorage::CopiedAsset);
        }
        other => panic!("expected Video layer, got {other:?}"),
    }

    // 2. Evaluate at t = 0.5s (exclusive end of clip-1, inside gap) -> empty layers.
    let f_gap = eval(&reloaded, "comp-timed", half_sec).expect("eval gap");
    assert!(f_gap.layers.is_empty(), "half-open end boundary is outside clip-1");

    // 3. Evaluate at t = 1.0s (0.25s into clip-2 at 2x rate, source_in = 0.25s => source_time = 0.75s).
    let f_mid2 = eval(&reloaded, "comp-timed", one_sec).expect("eval clip-2");
    assert_eq!(f_mid2.layers.len(), 1);
    match &f_mid2.layers[0] {
        EvaluatedLayer::Video(v) => {
            assert_eq!(v.clip_id, "clip-2");
            assert_eq!(v.source_time, three_quarters_sec);
            assert_eq!(v.opacity, 0.9);
        }
        other => panic!("expected Video layer, got {other:?}"),
    }

    // 4. Deliverable evaluation applies deliverable output dimensions.
    let d_frame = eval_deliverable_at(&reloaded, "deliv-video", one_sec).expect("eval deliv");
    assert_eq!(d_frame.output_width, 256);
    assert_eq!(d_frame.output_height, 192);
    assert_eq!(d_frame.canvas_width, 128);
    assert_eq!(d_frame.canvas_height, 96);
    assert_eq!(d_frame.layers, f_mid2.layers);
}

#[test]
fn pure_eval_supports_static_page_fast_path_at_t_zero() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, mut project) =
        init_project_in_dir(&tmp.path().join("static"), "Static Fast Path", "2026-12-15T10:00:00Z")
            .expect("init");
    let media = import_image_copy(&canonical_dir, &sample_image_fixture(), "media-img", None)
        .expect("import png");
    project.media.insert(media.id.clone(), media);
    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(10, 20, 30, 255),
                    layers: vec![Layer {
                        id: "l1".to_string(),
                        name: "Image".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 32.0,
                            y: 32.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-img".to_string(),
                        },
                    }],
                }],
            },
        },
    );

    let frame = eval(&project, "comp-static", Ticks::ZERO).expect("eval static");
    assert_eq!(frame.time, Ticks::ZERO);
    assert_eq!(frame.page_id.as_deref(), Some("page-1"));
    assert_eq!(frame.layers.len(), 1);
    assert!(matches!(&frame.layers[0], EvaluatedLayer::Image(img) if img.media_id == "media-img"));
}

#[test]
fn adversarial_timed_validation_and_path_reference_guards_reject_invalid_inputs() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) =
        init_project_in_dir(&tmp.path().join("adv"), "Adversarial Timed", "2026-12-15T10:00:00Z")
            .expect("init");

    // 1. Overlapping clips on the same track must be rejected.
    let mut proj = Project::new("Overlap", "2026-12-15T10:00:00Z").expect("new");
    proj.media.insert(
        "v1".to_string(),
        make_video_smart_media("v1", MediaStorage::CopiedAsset, "assets/v1.mp4", 1024),
    );
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let half_sec = Ticks::from_millis(500).expect("500ms");
    let two_secs = Ticks::from_seconds(2).expect("2s");
    proj.compositions.insert(
        "c-overlap".to_string(),
        Composition {
            id: "c-overlap".to_string(),
            name: "Overlap".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: two_secs,
                    tracks: vec![Track {
                        id: "t1".to_string(),
                        name: "V1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![
                            Clip {
                                id: "a".to_string(),
                                name: "A".to_string(),
                                media_id: "v1".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: one_sec,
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
                            },
                            Clip {
                                id: "b".to_string(),
                                name: "B".to_string(),
                                media_id: "v1".to_string(),
                                timeline_in: half_sec,
                                duration: one_sec,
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
                            },
                        ],
                    }],
                },
            },
        },
    );
    assert!(proj.validate().is_err(), "overlapping clips must fail validation");

    // 2. Negative evaluation time must fail cleanly.
    let mut valid_proj = Project::new("Valid", "2026-12-15T10:00:00Z").expect("new");
    valid_proj.media.insert(
        "v1".to_string(),
        make_video_smart_media("v1", MediaStorage::CopiedAsset, "assets/v1.mp4", 1024),
    );
    valid_proj.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "C1".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "t1".to_string(),
                        name: "V1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![],
                    }],
                },
            },
        },
    );
    assert!(
        matches!(
            eval(&valid_proj, "c1", Ticks::new(-1)),
            Err(DocError::InvalidField { .. })
        ),
        "negative tick must be rejected"
    );

    // 3. PathReference validation rejects relative paths, traversal, and NUL bytes.
    for bad_ref in [
        "",
        "relative/video.mp4",
        "/tmp/../etc/passwd",
        "/tmp/bad\0video.mp4",
    ] {
        assert!(
            validate_path_reference(bad_ref).is_err(),
            "bad path reference `{bad_ref}` must be rejected"
        );
    }

    // 4. resolve_smart_media_path handles PathReference for a real regular file and rejects symlinks.
    let ext_file = tmp.path().join("external.mp4");
    fs::write(&ext_file, b"placeholder").expect("write ext");
    let canonical_ext = fs::canonicalize(&ext_file).expect("canonical ext");
    let ref_media = make_video_smart_media(
        "v-ref",
        MediaStorage::PathReference,
        canonical_ext.to_string_lossy().as_ref(),
        30 * 1024 * 1024,
    );
    ref_media.validate().expect("PathReference > 25MB is valid");
    let resolved = resolve_smart_media_path(&canonical_dir, &ref_media).expect("resolve path ref");
    assert_eq!(resolved, canonical_ext);

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_file = tmp.path().join("symlink.mp4");
        symlink(&canonical_ext, &sym_file).expect("create symlink");
        let sym_media = make_video_smart_media(
            "v-sym",
            MediaStorage::PathReference,
            sym_file.to_string_lossy().as_ref(),
            30 * 1024 * 1024,
        );
        assert!(
            resolve_smart_media_path(&canonical_dir, &sym_media).is_err(),
            "symlink target must never be accepted as a PathReference"
        );
    }
}

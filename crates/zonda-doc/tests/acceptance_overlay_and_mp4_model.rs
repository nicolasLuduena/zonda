use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, DocError, EvaluatedLayer,
    ExportFormat, MediaKind, MediaStorage, SmartMedia, Timeline, Track, TrackKind, Transform2D,
    eval, eval_deliverable_at, import_image_copy, init_project_in_dir, load_project_dir,
    save_project_dir,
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

fn make_video_smart_media(id: &str) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Video,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.mp4"),
        sha256: "b".repeat(64),
        size_bytes: 4_096,
        width: 128,
        height: 96,
        duration: None,
    }
}

#[test]
fn timed_composition_with_video_and_overlay_image_evaluates_in_painter_order_with_exact_frame_cadence()
{
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("timed-overlay");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Timed Overlay", "2026-12-15T10:00:00Z")
            .expect("init project");

    let video_media = make_video_smart_media("media-video");
    project.media.insert(video_media.id.clone(), video_media);

    let img_media = import_image_copy(&canonical_dir, &sample_image_fixture(), "media-badge", None)
        .expect("import overlay png");
    project.media.insert(img_media.id.clone(), img_media);

    let one_sec = Ticks::from_seconds(1).expect("1s");
    let quarter_sec = Ticks::from_millis(250).expect("250ms");
    let half_sec = Ticks::from_millis(500).expect("500ms");

    let timeline = Timeline {
        width: 128,
        height: 96,
        background: ColorRgba::from_u8(10, 15, 20, 255),
        frame_rate: FrameRate::FPS_30,
        duration: one_sec,
        tracks: vec![
            Track {
                id: "track-video".to_string(),
                name: "Video Base".to_string(),
                kind: TrackKind::Video,
                visible: true,
                clips: vec![Clip {
                    id: "clip-video".to_string(),
                    name: "Main Video".to_string(),
                    media_id: "media-video".to_string(),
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
                }],
            },
            Track {
                id: "track-overlay".to_string(),
                name: "Static Badge Overlay".to_string(),
                kind: TrackKind::Overlay,
                visible: true,
                clips: vec![Clip {
                    id: "clip-badge".to_string(),
                    name: "Corner Badge".to_string(),
                    media_id: "media-badge".to_string(),
                    timeline_in: quarter_sec,
                    duration: half_sec,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    opacity: 0.95,
                    transform: Transform2D {
                        x: 96.0,
                        y: 28.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                }],
            },
        ],
    };

    assert_eq!(timeline.frame_count().expect("exact 30 frames"), 30);
    assert_eq!(timeline.frame_tick(0).expect("frame 0"), Ticks::ZERO);
    assert_eq!(
        timeline.frame_tick(15).expect("frame 15"),
        Ticks::from_millis(500).expect("500ms")
    );

    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Main Cut".to_string(),
            body: CompositionKind::Timed { timeline },
        },
    );
    project.deliverables.insert(
        "deliv-mp4".to_string(),
        Deliverable {
            id: "deliv-mp4".to_string(),
            name: "H.264 Master".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 256,
            height: 192,
            copy_docs: Vec::new(),
        },
    );

    assert_eq!(ExportFormat::Mp4.extension(), "mp4");

    // Deterministic save -> reload -> re-save roundtrip.
    let saved_path = save_project_dir(&canonical_dir, &project).expect("save");
    let bytes_a = fs::read(&saved_path).expect("read a");
    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload");
    assert_eq!(reloaded, project);
    save_project_dir(&canonical_dir, &reloaded).expect("resave");
    let bytes_b = fs::read(&saved_path).expect("read b");
    assert_eq!(bytes_a, bytes_b);

    // At t = 0: only video clip is active (overlay starts at 250ms).
    let f0 = eval(&reloaded, "comp-timed", Ticks::ZERO).expect("eval t=0");
    assert_eq!(f0.layers.len(), 1);
    assert!(matches!(&f0.layers[0], EvaluatedLayer::Video(v) if v.clip_id == "clip-video"));

    // At t = 500ms: video clip back, image overlay front (painter's order).
    let f_mid = eval_deliverable_at(&reloaded, "deliv-mp4", half_sec).expect("eval mid");
    assert_eq!(f_mid.output_width, 256);
    assert_eq!(f_mid.output_height, 192);
    assert_eq!(f_mid.layers.len(), 2);
    assert!(matches!(&f_mid.layers[0], EvaluatedLayer::Video(v) if v.clip_id == "clip-video"));
    assert!(matches!(
        &f_mid.layers[1],
        EvaluatedLayer::Image(img)
            if img.layer_id == "clip-badge"
                && img.media_id == "media-badge"
                && (img.opacity - 0.95).abs() < 1e-6
    ));

    // At t = 750ms (exclusive end of overlay): overlay is inactive again.
    let f_after = eval(&reloaded, "comp-timed", Ticks::from_millis(750).expect("750ms"))
        .expect("eval after overlay");
    assert_eq!(f_after.layers.len(), 1);
    assert!(matches!(&f_after.layers[0], EvaluatedLayer::Video(_)));
}

#[test]
fn adversarial_overlay_track_rejects_video_media_and_non_exact_duration_rounds_up_within_one_tick() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, mut project) =
        init_project_in_dir(&tmp.path().join("adv-overlay"), "Adv Overlay", "2026-12-15T10:00:00Z")
            .expect("init");

    let video_media = make_video_smart_media("media-video");
    project.media.insert(video_media.id.clone(), video_media);

    // Overlay track pointing to a Video SmartMedia must fail validation.
    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-bad".to_string(),
        Composition {
            id: "comp-bad".to_string(),
            name: "Bad Overlay".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "track-ov".to_string(),
                        name: "Bad Overlay Track".to_string(),
                        kind: TrackKind::Overlay,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-bad".to_string(),
                            name: "Video On Overlay".to_string(),
                            media_id: "media-video".to_string(),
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
                        }],
                    }],
                },
            },
        },
    );
    assert!(matches!(
        project.validate(),
        Err(DocError::InvalidField {
            field: "clip.media_id",
            ..
        })
    ));

    // Exact ceiling frame count on fractional duration (1s + 1 tick at 30fps -> 31 frames).
    let timeline = Timeline {
        width: 128,
        height: 96,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        frame_rate: FrameRate::FPS_30,
        duration: Ticks::new(one_sec.as_i64() + 1),
        tracks: vec![],
    };
    assert_eq!(timeline.frame_count().expect("ceil frame count"), 31);
    let _ = canonical_dir;
}

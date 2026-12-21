//! Frozen acceptance tests for Ticket #144 (`zonda-proto`):
//! - `SnapshotId`, `EntityDiffIds`, `TurnDiffSummary`, `TurnSnapshotLink`, `validate_snapshot_id`
//! - Deterministic `compute_turn_diff_summary` across Deliverables, Layers (including variable
//!   binding edits), timed/audio Clips, Variables, and Copy Doc paths
//! - Strict `deny_unknown_fields`, backward-compatible omission, and adversarial snapshot ID bounds

use std::collections::BTreeMap;

use serde_json::json;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, Deliverable,
    ExportFormat, Layer, LayerKind, LayerProperty, LayerVariableBinding, MediaKind, MediaStorage,
    Page, Project, SmartMedia, TextAlignment, TextStyle, Timeline, Track, TrackKind, Transform2D,
    Variable, VariableId, VariableValue,
};
use zonda_proto::{
    EntityDiffIds, ProtoError, SnapshotId, TurnDiffSummary, TurnSnapshotLink,
    compute_turn_diff_summary, validate_snapshot_id,
};
use zonda_time::{FrameRate, Rational, Ticks};

fn sample_image_media(id: &str) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Image,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.png"),
        sha256: "a".repeat(64),
        size_bytes: 1024,
        width: 128,
        height: 128,
        duration: None,
    }
}

fn sample_video_media(id: &str) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Video,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.mp4"),
        sha256: "b".repeat(64),
        size_bytes: 4096,
        width: 128,
        height: 96,
        duration: Some(Ticks::from_seconds(10).expect("10s")),
    }
}

fn sample_audio_media(id: &str) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Audio,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.wav"),
        sha256: "c".repeat(64),
        size_bytes: 2048,
        width: 0,
        height: 0,
        duration: Some(Ticks::from_seconds(10).expect("10s")),
    }
}

fn text_layer(id: &str, text: &str) -> Layer {
    Layer {
        id: id.to_string(),
        name: format!("Text {id}"),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: Transform2D::identity(),
        content: LayerKind::Text {
            text: text.to_string(),
            language: "en".to_string(),
            style: TextStyle {
                font_family: "Liberation Sans".to_string(),
                font_size: 24.0,
                font_weight: 700,
                color: ColorRgba::from_u8(255, 255, 255, 255),
                alignment: TextAlignment::Center,
                max_width: Some(240.0),
            },
        },
    }
}

fn video_clip(id: &str, media_id: &str, start_secs: i64, dur_secs: i64, opacity: f32) -> Clip {
    Clip {
        id: id.to_string(),
        name: format!("Clip {id}"),
        media_id: media_id.to_string(),
        timeline_in: Ticks::from_seconds(start_secs).expect("start ticks"),
        duration: Ticks::from_seconds(dur_secs).expect("dur ticks"),
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        opacity,
        transform: Transform2D::identity(),
    }
}

fn audio_clip(id: &str, media_id: &str, start_secs: i64, dur_secs: i64, gain: f32) -> AudioClip {
    AudioClip {
        id: id.to_string(),
        name: format!("Audio {id}"),
        media_id: media_id.to_string(),
        timeline_in: Ticks::from_seconds(start_secs).expect("start ticks"),
        duration: Ticks::from_seconds(dur_secs).expect("dur ticks"),
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        gain,
        muted: false,
    }
}

fn build_baseline_project() -> (Project, BTreeMap<String, String>) {
    let mut project = Project::new("Turn Diff Proto Studio", "2026-12-20T00:00:00Z")
        .expect("construct baseline project");

    project
        .media
        .insert("media-img".to_string(), sample_image_media("media-img"));
    project
        .media
        .insert("media-vid".to_string(), sample_video_media("media-vid"));
    project
        .media
        .insert("media-aud".to_string(), sample_audio_media("media-aud"));

    // Variables
    let accent_id = VariableId::new("color.accent").expect("var id");
    let legacy_font_id = VariableId::new("font.legacy").expect("var id");
    let stable_var_id = VariableId::new("copy.brand").expect("var id");
    project.variables.insert(
        accent_id.clone(),
        Variable {
            id: accent_id.clone(),
            name: Some("Accent".to_string()),
            value: VariableValue::Color(ColorRgba::from_u8(245, 158, 11, 255)),
            ext: BTreeMap::new(),
        },
    );
    project.variables.insert(
        legacy_font_id.clone(),
        Variable {
            id: legacy_font_id,
            name: Some("Legacy Font".to_string()),
            value: VariableValue::Font("Liberation Serif".to_string()),
            ext: BTreeMap::new(),
        },
    );
    project.variables.insert(
        stable_var_id.clone(),
        Variable {
            id: stable_var_id,
            name: Some("Brand Name".to_string()),
            value: VariableValue::String("Zonda".to_string()),
            ext: BTreeMap::new(),
        },
    );

    // Static composition with layers (including one whose binding will change without direct layer edit)
    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Carousel".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(16, 20, 32, 255),
                    layers: vec![
                        text_layer("layer-title", "Original Headline"),
                        text_layer("layer-bound", "Bound Tagline"),
                        text_layer("layer-old", "To Be Removed"),
                        text_layer("layer-untouched", "Unchanged"),
                    ],
                }],
            },
        },
    );

    project.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-static".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-bound".to_string(),
        property: LayerProperty::TextColor,
        variable_id: accent_id,
    });

    // Timed composition with video tracks + audio tracks
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(6).expect("6s"),
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![
                            video_clip("clip-main", "media-vid", 0, 2, 1.0),
                            video_clip("clip-outro", "media-vid", 2, 2, 1.0),
                            video_clip("clip-stable", "media-vid", 4, 2, 1.0),
                        ],
                    }],
                },
            },
        },
    );

    project.audio_tracks.insert(
        "comp-timed".to_string(),
        vec![AudioTrack {
            id: "track-a1".to_string(),
            name: "Music Bed".to_string(),
            gain: 1.0,
            muted: false,
            clips: vec![
                audio_clip("aclip-bed", "media-aud", 0, 3, 0.8),
                audio_clip("aclip-old", "media-aud", 3, 2, 0.5),
            ],
        }],
    );

    // Deliverables
    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Carousel PNG".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1080,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "deliv-legacy".to_string(),
        Deliverable {
            id: "deliv-legacy".to_string(),
            name: "Legacy Export".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    let mut copy_docs = BTreeMap::new();
    copy_docs.insert(
        "docs/caption.md".to_string(),
        "# Caption\n\nOriginal copy.\n".to_string(),
    );
    copy_docs.insert(
        "docs/old.md".to_string(),
        "# Old\n\nDeprecated notes.\n".to_string(),
    );
    copy_docs.insert(
        "docs/unchanged.md".to_string(),
        "# Stable\n\nKeep me.\n".to_string(),
    );

    (project, copy_docs)
}

#[test]
fn compute_turn_diff_summary_returns_empty_for_identical_snapshots() {
    let (project, copy_docs) = build_baseline_project();
    let summary = compute_turn_diff_summary(&project, &copy_docs, &project, &copy_docs);

    assert!(summary.is_empty());
    assert_eq!(summary.total_changes(), 0);
    assert_eq!(summary, TurnDiffSummary::default());
}

#[test]
fn compute_turn_diff_summary_captures_deliverables_layers_bindings_clips_variables_and_copy_docs() {
    let (before_project, before_copy_docs) = build_baseline_project();
    let mut after_project = before_project.clone();
    let mut after_copy_docs = before_copy_docs.clone();

    // 1. Deliverables: modify `deliv-static`, remove `deliv-legacy`, add `deliv-reel`.
    after_project
        .deliverables
        .get_mut("deliv-static")
        .expect("deliv-static")
        .name = "Carousel PNG v2".to_string();
    after_project.deliverables.remove("deliv-legacy");
    after_project.deliverables.insert(
        "deliv-reel".to_string(),
        Deliverable {
            id: "deliv-reel".to_string(),
            name: "Reel Master".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    // 2. Layers: modify `layer-title`, remove `layer-old`, add `layer-cta`, and alter binding on `layer-bound`.
    if let CompositionKind::Static { pages } = &mut after_project
        .compositions
        .get_mut("comp-static")
        .expect("comp-static")
        .body
    {
        let page = &mut pages[0];
        page.layers.retain(|l| l.id != "layer-old");
        let title_layer = page
            .layers
            .iter_mut()
            .find(|l| l.id == "layer-title")
            .expect("layer-title");
        if let LayerKind::Text { text, .. } = &mut title_layer.content {
            *text = "Updated Headline".to_string();
        }
        page.layers.push(text_layer("layer-cta", "Shop Now"));
    }
    // Remove binding on `layer-bound` (layer struct itself untouched -> must still report modified!).
    after_project.variable_bindings.clear();

    // 3. Clips: modify `clip-main` & `aclip-bed`, remove `clip-outro` & `aclip-old`, add `clip-intro` & `aclip-sfx`.
    if let CompositionKind::Timed { timeline } = &mut after_project
        .compositions
        .get_mut("comp-timed")
        .expect("comp-timed")
        .body
    {
        let clips = &mut timeline.tracks[0].clips;
        clips.retain(|c| c.id != "clip-outro");
        clips
            .iter_mut()
            .find(|c| c.id == "clip-main")
            .expect("clip-main")
            .opacity = 0.75;
        clips.push(video_clip("clip-intro", "media-vid", 2, 1, 1.0));
    }
    let audio_clips = &mut after_project
        .audio_tracks
        .get_mut("comp-timed")
        .expect("audio tracks")[0]
        .clips;
    audio_clips.retain(|c| c.id != "aclip-old");
    audio_clips
        .iter_mut()
        .find(|c| c.id == "aclip-bed")
        .expect("aclip-bed")
        .gain = 0.4;
    audio_clips.push(audio_clip("aclip-sfx", "media-aud", 3, 1, 1.0));

    // 4. Variables: modify `color.accent`, remove `font.legacy`, add `color.secondary`.
    let accent_id = VariableId::new("color.accent").expect("var id");
    let legacy_font_id = VariableId::new("font.legacy").expect("var id");
    let secondary_id = VariableId::new("color.secondary").expect("var id");
    after_project
        .variables
        .get_mut(&accent_id)
        .expect("color.accent")
        .value = VariableValue::Color(ColorRgba::from_u8(56, 189, 248, 255));
    after_project.variables.remove(&legacy_font_id);
    after_project.variables.insert(
        secondary_id.clone(),
        Variable {
            id: secondary_id,
            name: Some("Secondary".to_string()),
            value: VariableValue::Color(ColorRgba::from_u8(16, 185, 129, 255)),
            ext: BTreeMap::new(),
        },
    );

    // 5. Copy Docs: modify `docs/caption.md`, remove `docs/old.md`, add `docs/notes.md`.
    after_copy_docs.insert(
        "docs/caption.md".to_string(),
        "# Caption\n\nUpdated by AI turn.\n".to_string(),
    );
    after_copy_docs.remove("docs/old.md");
    after_copy_docs.insert(
        "docs/notes.md".to_string(),
        "# Notes\n\nNew turn notes.\n".to_string(),
    );

    let summary = compute_turn_diff_summary(
        &before_project,
        &before_copy_docs,
        &after_project,
        &after_copy_docs,
    );

    assert!(!summary.is_empty());

    assert_eq!(
        summary.deliverables,
        EntityDiffIds {
            added: vec!["deliv-reel".to_string()],
            modified: vec!["deliv-static".to_string()],
            removed: vec!["deliv-legacy".to_string()],
        }
    );

    assert_eq!(
        summary.layers,
        EntityDiffIds {
            added: vec!["layer-cta".to_string()],
            modified: vec!["layer-bound".to_string(), "layer-title".to_string()],
            removed: vec!["layer-old".to_string()],
        }
    );

    assert_eq!(
        summary.clips,
        EntityDiffIds {
            added: vec!["aclip-sfx".to_string(), "clip-intro".to_string()],
            modified: vec!["aclip-bed".to_string(), "clip-main".to_string()],
            removed: vec!["aclip-old".to_string(), "clip-outro".to_string()],
        }
    );

    assert_eq!(
        summary.variables,
        EntityDiffIds {
            added: vec!["color.secondary".to_string()],
            modified: vec!["color.accent".to_string()],
            removed: vec!["font.legacy".to_string()],
        }
    );

    assert_eq!(
        summary.copy_docs,
        EntityDiffIds {
            added: vec!["docs/notes.md".to_string()],
            modified: vec!["docs/caption.md".to_string()],
            removed: vec!["docs/old.md".to_string()],
        }
    );

    assert_eq!(summary.deliverables.total_count(), 3);
    assert_eq!(summary.layers.total_count(), 4);
    assert_eq!(summary.clips.total_count(), 6);
    assert_eq!(summary.variables.total_count(), 3);
    assert_eq!(summary.copy_docs.total_count(), 3);
    assert_eq!(summary.total_changes(), 19);

    // Determinism check: recomputing yields identical output.
    let summary_again = compute_turn_diff_summary(
        &before_project,
        &before_copy_docs,
        &after_project,
        &after_copy_docs,
    );
    assert_eq!(summary, summary_again);
}

#[test]
fn turn_snapshot_link_validation_serde_and_adversarial_snapshot_ids() {
    let valid_pre: SnapshotId = "snap-000001".to_string();
    let valid_post: SnapshotId = "snap-000002".to_string();
    let link = TurnSnapshotLink {
        pre_snapshot_id: valid_pre,
        post_snapshot_id: valid_post,
        pre_revision: 0,
        post_revision: 2,
    };
    assert!(link.validate().is_ok());

    let serialized = serde_json::to_string(&link).expect("serialize TurnSnapshotLink");
    let roundtrip: TurnSnapshotLink =
        serde_json::from_str(&serialized).expect("deserialize TurnSnapshotLink");
    assert_eq!(roundtrip, link);

    // Unknown fields must be rejected strictly (`deny_unknown_fields`).
    assert!(
        serde_json::from_value::<TurnSnapshotLink>(json!({
            "pre_snapshot_id": "snap-000001",
            "post_snapshot_id": "snap-000002",
            "pre_revision": 0,
            "post_revision": 1,
            "unexpected": true
        }))
        .is_err(),
        "TurnSnapshotLink must reject unknown fields"
    );
    assert!(
        serde_json::from_value::<TurnDiffSummary>(json!({
            "unexpected": []
        }))
        .is_err(),
        "TurnDiffSummary must reject unknown fields"
    );
    assert!(
        serde_json::from_value::<EntityDiffIds>(json!({
            "added": [],
            "unexpected": []
        }))
        .is_err(),
        "EntityDiffIds must reject unknown fields"
    );

    // Backward-compatible empty object deserialization & skip_serializing_if omission.
    let empty_summary: TurnDiffSummary =
        serde_json::from_str("{}").expect("empty JSON deserializes to default TurnDiffSummary");
    assert!(empty_summary.is_empty());
    assert_eq!(
        serde_json::to_string(&empty_summary).expect("serialize empty TurnDiffSummary"),
        "{}"
    );

    // Non-mutating / inverted / duplicate snapshot links must fail validation.
    for invalid_link in [
        TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 3,
            post_revision: 3,
        },
        TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 5,
            post_revision: 2,
        },
        TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000001".to_string(),
            pre_revision: 0,
            post_revision: 1,
        },
    ] {
        assert!(
            matches!(invalid_link.validate(), Err(ProtoError::InvalidField { .. })),
            "invalid TurnSnapshotLink `{invalid_link:?}` must be rejected"
        );
    }

    // Adversarial snapshot IDs must be rejected by both `validate_snapshot_id` and `TurnSnapshotLink::validate`.
    assert_eq!(validate_snapshot_id("snap-000001").ok(), Some("snap-000001"));
    assert_eq!(validate_snapshot_id("snap_ABC_09").ok(), Some("snap_ABC_09"));
    for bad_id in [
        "",
        "   ",
        ".",
        "..",
        "../escape",
        "..\\escape",
        "dir/snap-1",
        "dir\\snap-1",
        ".hidden",
        "-leading",
        "snap 1",
        "snap\n1",
        "snap\0nul",
        &"s".repeat(65),
    ] {
        assert!(
            matches!(validate_snapshot_id(bad_id), Err(ProtoError::InvalidField { .. })),
            "adversarial snapshot ID `{bad_id:?}` must be rejected"
        );
        let bad_pre = TurnSnapshotLink {
            pre_snapshot_id: bad_id.to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 0,
            post_revision: 1,
        };
        assert!(bad_pre.validate().is_err());
        let bad_post = TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: bad_id.to_string(),
            pre_revision: 0,
            post_revision: 1,
        };
        assert!(bad_post.validate().is_err());
    }
}

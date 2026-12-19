//! Frozen acceptance tests for Issue #114 (`zonda-engine`):
//! - Every new AI-native `Command` commits atomically, produces a validated serializable
//!   `DocumentDiff`, and round-trips through exact Undo/Redo project equality.
//! - Bindings are pruned on `RemoveLayer`, `RemovePage`, `RemoveComposition`, and
//!   `DeleteVariable`, and restored exactly on Undo.
//! - Locked layers, last page removal, Deliverable reference checks, clip overlap/bounds/source
//!   limits, Timeline shrinking, and audio gain/overlap/bounds are rejected with zero mutation.

use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable,
    ExportFormat, Layer, LayerKind, LayerProperty, MediaKind, MediaStorage, Page, Project,
    SmartMedia, TextAlignment, TextStyle, Timeline, Track, TrackKind, Transform2D, Variable,
    VariableId, VariableValue, init_project_in_dir, save_project_dir, write_copy_doc_atomic,
};
use zonda_engine::{CommandBus, EngineError, ProjectEngine};
use zonda_proto::{Command, DiffKind, DiffOp, DocumentDiff, Transaction};
use zonda_time::{FrameRate, Rational, Ticks};

fn one_sec() -> Ticks {
    Ticks::from_seconds(1).expect("1s")
}

fn half_sec() -> Ticks {
    Ticks::from_millis(500).expect("500ms")
}

fn transform() -> Transform2D {
    Transform2D {
        x: 32.0,
        y: 24.0,
        scale_x: 1.0,
        scale_y: 1.0,
        rotation_deg: 0.0,
    }
}

fn text_style() -> TextStyle {
    TextStyle {
        font_family: "sans-serif".to_string(),
        font_size: 32.0,
        font_weight: 700,
        color: ColorRgba::from_u8(248, 250, 252, 255),
        alignment: TextAlignment::Center,
        max_width: Some(240.0),
    }
}

fn text_layer(id: &str, text: &str) -> Layer {
    Layer {
        id: id.to_string(),
        name: format!("Layer {id}"),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: transform(),
        content: LayerKind::Text {
            text: text.to_string(),
            language: "en".to_string(),
            style: text_style(),
        },
    }
}

fn image_layer(id: &str, media_id: &str) -> Layer {
    Layer {
        id: id.to_string(),
        name: format!("Layer {id}"),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: transform(),
        content: LayerKind::Image {
            media_id: media_id.to_string(),
        },
    }
}

fn make_clip(id: &str, media_id: &str, timeline_in: Ticks, duration: Ticks) -> Clip {
    Clip {
        id: id.to_string(),
        name: format!("Clip {id}"),
        media_id: media_id.to_string(),
        timeline_in,
        duration,
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        opacity: 1.0,
        transform: transform(),
    }
}

fn make_audio_clip(id: &str, timeline_in: Ticks, duration: Ticks) -> AudioClip {
    AudioClip {
        id: id.to_string(),
        name: format!("Audio {id}"),
        media_id: "media-audio".to_string(),
        timeline_in,
        duration,
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        gain: 1.0,
        muted: false,
    }
}

fn variable_id(id: &str) -> VariableId {
    VariableId::new(id).expect("valid variable id")
}

fn seed_project(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) = init_project_in_dir(
        &project_dir,
        "AI-Native Engine Studio",
        "2026-12-19T10:00:00Z",
    )
    .expect("init project");

    project.media.insert(
        "media-image".to_string(),
        SmartMedia {
            id: "media-image".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/quad.png".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 120,
            width: 4,
            height: 4,
            duration: None,
        },
    );
    project.media.insert(
        "media-video".to_string(),
        SmartMedia {
            id: "media-video".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/clip.mp4".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 7_377,
            width: 128,
            height: 96,
            duration: Some(one_sec().checked_add(one_sec()).expect("2s")),
        },
    );
    project.media.insert(
        "media-audio".to_string(),
        SmartMedia {
            id: "media-audio".to_string(),
            kind: MediaKind::Audio,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/audio.wav".to_string(),
            sha256: "c".repeat(64),
            size_bytes: 2_048,
            width: 0,
            height: 0,
            duration: Some(one_sec().checked_add(one_sec()).expect("2s")),
        },
    );

    let color_primary = variable_id("color.primary");
    let copy_headline = variable_id("copy.headline");
    let scalar_opacity = variable_id("scalar.opacity");
    let temp_delete = variable_id("temp.delete");
    project.variables.insert(
        color_primary.clone(),
        Variable {
            id: color_primary.clone(),
            name: Some("Primary".to_string()),
            value: VariableValue::Color(ColorRgba::from_u8(230, 45, 58, 255)),
            ext: Default::default(),
        },
    );
    project.variables.insert(
        copy_headline.clone(),
        Variable {
            id: copy_headline.clone(),
            name: Some("Headline".to_string()),
            value: VariableValue::String("Bound headline".to_string()),
            ext: Default::default(),
        },
    );
    project.variables.insert(
        scalar_opacity.clone(),
        Variable {
            id: scalar_opacity.clone(),
            name: Some("Opacity".to_string()),
            value: VariableValue::Scalar(0.5),
            ext: Default::default(),
        },
    );
    project.variables.insert(
        temp_delete.clone(),
        Variable {
            id: temp_delete.clone(),
            name: Some("Temporary opacity".to_string()),
            value: VariableValue::Scalar(0.4),
            ext: Default::default(),
        },
    );

    let mut locked_layer = text_layer("layer-locked", "Locked");
    locked_layer.locked = true;

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "page-1".to_string(),
                        name: "Page 1".to_string(),
                        width: 320,
                        height: 180,
                        background: ColorRgba::from_u8(10, 12, 16, 255),
                        layers: vec![
                            text_layer("layer-title", "Headline"),
                            image_layer("layer-image", "media-image"),
                            locked_layer,
                        ],
                    },
                    Page {
                        id: "page-2".to_string(),
                        name: "Page 2".to_string(),
                        width: 320,
                        height: 180,
                        background: ColorRgba::from_u8(12, 14, 20, 255),
                        layers: vec![text_layer("layer-footer", "Footer")],
                    },
                ],
            },
        },
    );
    project.compositions.insert(
        "comp-static-extra".to_string(),
        Composition {
            id: "comp-static-extra".to_string(),
            name: "Removable Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-x".to_string(),
                    name: "Extra Page".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![text_layer("layer-x", "Extra")],
                }],
            },
        },
    );
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 320,
                    height: 180,
                    background: ColorRgba::from_u8(8, 10, 14, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(3).expect("3s"),
                    tracks: vec![
                        Track {
                            id: "track-v1".to_string(),
                            name: "Video 1".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![
                                make_clip("clip-v1", "media-video", Ticks::ZERO, one_sec()),
                                make_clip(
                                    "clip-v1b",
                                    "media-video",
                                    Ticks::from_millis(1_500).expect("1.5s"),
                                    half_sec(),
                                ),
                            ],
                        },
                        Track {
                            id: "track-v2".to_string(),
                            name: "Video 2".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: Vec::new(),
                        },
                        Track {
                            id: "track-ov".to_string(),
                            name: "Overlay".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![make_clip("clip-ov", "media-image", one_sec(), half_sec())],
                        },
                    ],
                },
            },
        },
    );
    project.compositions.insert(
        "comp-timed-extra".to_string(),
        Composition {
            id: "comp-timed-extra".to_string(),
            name: "Removable Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(2).expect("2s"),
                    tracks: Vec::new(),
                },
            },
        },
    );
    project.audio_tracks.insert(
        "comp-timed".to_string(),
        vec![AudioTrack {
            id: "audio-1".to_string(),
            name: "Audio 1".to_string(),
            gain: 1.0,
            muted: false,
            clips: vec![make_audio_clip("audio-clip-1", Ticks::ZERO, one_sec())],
        }],
    );
    project.audio_tracks.insert(
        "comp-timed-extra".to_string(),
        vec![AudioTrack {
            id: "extra-audio".to_string(),
            name: "Extra Audio".to_string(),
            gain: 1.0,
            muted: false,
            clips: vec![make_audio_clip("extra-audio-clip", Ticks::ZERO, one_sec())],
        }],
    );

    let mut deliverable = Deliverable {
        id: "deliv-main".to_string(),
        name: "Main PNG".to_string(),
        composition_id: "comp-static".to_string(),
        format: ExportFormat::Png,
        width: 320,
        height: 180,
        copy_docs: Vec::new(),
    };
    deliverable.copy_docs.push(CopyDoc {
        id: "copy-caption".to_string(),
        title: "Caption".to_string(),
        path: "docs/caption.md".to_string(),
        language: Some("en".to_string()),
    });
    project
        .deliverables
        .insert("deliv-main".to_string(), deliverable);
    project.deliverables.insert(
        "deliv-timed".to_string(),
        Deliverable {
            id: "deliv-timed".to_string(),
            name: "Timed MP4".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 320,
            height: 180,
            copy_docs: Vec::new(),
        },
    );

    // Canonical sorted bindings using existing Project helper.
    project.set_layer_binding(
        "comp-static".to_string(),
        "page-1".to_string(),
        "layer-title".to_string(),
        LayerProperty::TextColor,
        Some(color_primary.clone()),
    );
    project.set_layer_binding(
        "comp-static".to_string(),
        "page-1".to_string(),
        "layer-title".to_string(),
        LayerProperty::TextContent,
        Some(copy_headline),
    );
    project.set_layer_binding(
        "comp-static".to_string(),
        "page-1".to_string(),
        "layer-image".to_string(),
        LayerProperty::Opacity,
        Some(scalar_opacity),
    );
    project.set_layer_binding(
        "comp-static".to_string(),
        "page-2".to_string(),
        "layer-footer".to_string(),
        LayerProperty::TextColor,
        Some(color_primary.clone()),
    );
    project.set_layer_binding(
        "comp-static".to_string(),
        "page-1".to_string(),
        "layer-title".to_string(),
        LayerProperty::Opacity,
        Some(temp_delete.clone()),
    );
    project.set_layer_binding(
        "comp-static-extra".to_string(),
        "page-x".to_string(),
        "layer-x".to_string(),
        LayerProperty::TextColor,
        Some(color_primary),
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    write_copy_doc_atomic(
        &canonical_dir,
        "docs/caption.md",
        "# Caption\n\nSeed copy.\n",
    )
    .expect("write seeded copy doc");
    (canonical_dir, project)
}

fn op_tag(op: &DiffOp) -> String {
    serde_json::to_value(op)
        .ok()
        .and_then(|v| v.get("op").and_then(|s| s.as_str()).map(ToOwned::to_owned))
        .unwrap_or_default()
}

fn diff_has_op(diff: &DocumentDiff, tag: &str) -> bool {
    diff.ops.iter().any(|op| op_tag(op) == tag)
}

fn commit_roundtrip<F>(
    engine: &mut ProjectEngine,
    label: &str,
    command: Command,
    timestamp: &str,
    expected_op: Option<&str>,
    after_check: F,
) -> DocumentDiff
where
    F: FnOnce(&Project),
{
    let before = engine.project().clone();
    let tx = Transaction::single(label, command).expect("static transaction validation");
    let diff = engine
        .commit(tx, timestamp)
        .unwrap_or_else(|err| panic!("commit `{label}` failed: {err}"));
    assert_eq!(diff.kind, DiffKind::Commit);
    diff.validate().expect("commit DocumentDiff must validate");
    let json = diff.to_json_pretty().expect("serialize commit diff");
    let decoded = DocumentDiff::from_json_str(&json).expect("deserialize commit diff");
    assert_eq!(decoded, diff);
    assert_eq!(
        decoded.to_json_pretty().expect("reserialize commit diff"),
        json
    );
    if let Some(tag) = expected_op {
        assert!(
            diff_has_op(&diff, tag),
            "commit `{label}` diff missing `{tag}` op: {:?}",
            diff.ops.iter().map(op_tag).collect::<Vec<_>>()
        );
    }

    let after = engine.project().clone();
    after_check(&after);

    let undo = engine.undo().expect("undo commit");
    assert_eq!(undo.kind, DiffKind::Undo);
    undo.validate().expect("undo diff must validate");
    assert_eq!(
        engine.project(),
        &before,
        "undo of `{label}` must restore exact prior Project"
    );

    let redo = engine.redo().expect("redo commit");
    assert_eq!(redo.kind, DiffKind::Redo);
    redo.validate().expect("redo diff must validate");
    assert_eq!(
        engine.project(),
        &after,
        "redo of `{label}` must restore exact next Project"
    );
    diff
}

fn reject_without_mutation(engine: &mut ProjectEngine, label: &str, commands: Vec<Command>) {
    let before = engine.project().clone();
    let rev = engine.revision();
    let undo_len = engine.undo_len();
    let redo_len = engine.redo_len();
    match Transaction::new(label, commands) {
        Ok(tx) => {
            assert!(
                engine.commit(tx, "2026-12-19T12:59:59Z").is_err(),
                "invalid command `{label}` must be rejected"
            );
        }
        Err(_) => {
            // Static proto validation rejected the command before engine mutation.
        }
    }
    assert_eq!(
        engine.project(),
        &before,
        "`{label}` must not mutate project"
    );
    assert_eq!(
        engine.revision(),
        rev,
        "`{label}` must not advance revision"
    );
    assert_eq!(engine.undo_len(), undo_len);
    assert_eq!(engine.redo_len(), redo_len);
}

fn static_layer<'a>(
    project: &'a Project,
    comp_id: &str,
    page_id: &str,
    layer_id: &str,
) -> &'a Layer {
    let comp = project
        .compositions
        .get(comp_id)
        .unwrap_or_else(|| panic!("missing composition {comp_id}"));
    let CompositionKind::Static { pages } = &comp.body else {
        panic!("composition {comp_id} must be static");
    };
    let page = pages
        .iter()
        .find(|p| p.id == page_id)
        .unwrap_or_else(|| panic!("missing page {page_id}"));
    page.layers
        .iter()
        .find(|l| l.id == layer_id)
        .unwrap_or_else(|| panic!("missing layer {layer_id}"))
}

#[test]
fn static_layer_page_project_and_deliverable_commands_roundtrip_and_prune_bindings() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _seeded) = seed_project(&tmp, "static-settings");
    let mut engine = ProjectEngine::open(&project_dir).expect("open engine");

    // 1. UpdateLayer emits LayerUpdated and updates name/opacity/transform/content.
    let updated_content = LayerKind::Text {
        text: "Updated Headline".to_string(),
        language: "es".to_string(),
        style: text_style(),
    };
    let diff = commit_roundtrip(
        &mut engine,
        "Update title layer",
        Command::UpdateLayer {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-title".to_string(),
            name: Some("Headline Updated".to_string()),
            opacity: Some(0.65),
            transform: Some(Transform2D {
                x: 100.0,
                y: 50.0,
                scale_x: 1.5,
                scale_y: 1.25,
                rotation_deg: 15.0,
            }),
            content: Some(updated_content.clone()),
        },
        "2026-12-19T10:01:00Z",
        Some("layer_updated"),
        |project| {
            let layer = static_layer(project, "comp-static", "page-1", "layer-title");
            assert_eq!(layer.name, "Headline Updated");
            assert_eq!(layer.opacity, 0.65);
            assert_eq!(layer.transform.x, 100.0);
            assert_eq!(layer.content, updated_content);
        },
    );
    assert!(
        matches!(
            diff.ops.first(),
            Some(DiffOp::LayerUpdated {
                layer_id,
                old_layer,
                new_layer,
                ..
            }) if layer_id == "layer-title"
                && old_layer.name == "Layer layer-title"
                && new_layer.name == "Headline Updated"
        ),
        "UpdateLayer forward diff must carry old/new Layer"
    );

    // 2. Locked layers reject UpdateLayer and RemoveLayer without mutation.
    reject_without_mutation(
        &mut engine,
        "Update locked layer",
        vec![Command::UpdateLayer {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-locked".to_string(),
            name: Some("Nope".to_string()),
            opacity: None,
            transform: None,
            content: None,
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Remove locked layer",
        vec![Command::RemoveLayer {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-locked".to_string(),
        }],
    );
    assert!(
        matches!(
            engine.commit(
                Transaction::single(
                    "Locked layer direct",
                    Command::RemoveLayer {
                        composition_id: "comp-static".to_string(),
                        page_id: "page-1".to_string(),
                        layer_id: "layer-locked".to_string(),
                    },
                )
                .expect("valid static tx"),
                "2026-12-19T10:01:30Z",
            ),
            Err(EngineError::LayerLocked { ref layer_id }) if layer_id == "layer-locked"
        ),
        "engine must surface LayerLocked for locked RemoveLayer"
    );

    // 3. SetPageBackground + page removal cleanup and last-page rejection.
    commit_roundtrip(
        &mut engine,
        "Set page background",
        Command::SetPageBackground {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            background: ColorRgba::from_u8(40, 50, 60, 255),
        },
        "2026-12-19T10:02:00Z",
        Some("page_background_updated"),
        |project| {
            let CompositionKind::Static { pages } = &project.compositions["comp-static"].body
            else {
                panic!("expected static composition");
            };
            assert_eq!(pages[0].background, ColorRgba::from_u8(40, 50, 60, 255));
        },
    );

    // RemoveLayer prunes that layer's variable binding and undo restores it exactly.
    let bindings_before_remove_layer = engine.project().variable_bindings.clone();
    assert!(
        bindings_before_remove_layer
            .iter()
            .any(|b| b.layer_id == "layer-image" && b.property == LayerProperty::Opacity)
    );
    commit_roundtrip(
        &mut engine,
        "Remove image layer",
        Command::RemoveLayer {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-image".to_string(),
        },
        "2026-12-19T10:03:00Z",
        Some("layer_removed"),
        |project| {
            let CompositionKind::Static { pages } = &project.compositions["comp-static"].body
            else {
                panic!("expected static composition");
            };
            assert!(pages[0].layers.iter().all(|l| l.id != "layer-image"));
            assert!(
                project
                    .variable_bindings
                    .iter()
                    .all(|b| b.layer_id != "layer-image"),
                "RemoveLayer must prune dangling variable_bindings"
            );
        },
    );

    // RemovePage prunes layer bindings on page-2; undo restores them.
    assert!(
        engine
            .project()
            .variable_bindings
            .iter()
            .any(|b| b.page_id == "page-2")
    );
    commit_roundtrip(
        &mut engine,
        "Remove page 2",
        Command::RemovePage {
            composition_id: "comp-static".to_string(),
            page_id: "page-2".to_string(),
        },
        "2026-12-19T10:04:00Z",
        Some("page_removed"),
        |project| {
            let CompositionKind::Static { pages } = &project.compositions["comp-static"].body
            else {
                panic!("expected static composition");
            };
            assert!(pages.iter().all(|p| p.id != "page-2"));
            assert!(
                project
                    .variable_bindings
                    .iter()
                    .all(|b| b.page_id != "page-2"),
                "RemovePage must prune dangling variable_bindings"
            );
        },
    );

    // Removing the last remaining page of a static composition is rejected.
    reject_without_mutation(
        &mut engine,
        "Remove final page",
        vec![Command::RemovePage {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
        }],
    );

    // 4. SetProjectTitle validates labels and roundtrips.
    commit_roundtrip(
        &mut engine,
        "Set project title",
        Command::SetProjectTitle {
            title: "Renamed AI Studio".to_string(),
        },
        "2026-12-19T10:05:00Z",
        Some("project_title_updated"),
        |project| assert_eq!(project.title, "Renamed AI Studio"),
    );
    reject_without_mutation(
        &mut engine,
        "Blank project title",
        vec![Command::SetProjectTitle {
            title: "  \t ".to_string(),
        }],
    );

    // 5. UpdateDeliverable updates name/format/dimensions; RemoveDeliverable + composition refs.
    commit_roundtrip(
        &mut engine,
        "Update deliverable",
        Command::UpdateDeliverable {
            deliverable_id: "deliv-main".to_string(),
            name: Some("Social WebP".to_string()),
            composition_id: Some("comp-static".to_string()),
            format: Some(ExportFormat::Webp),
            width: Some(640),
            height: Some(360),
        },
        "2026-12-19T10:06:00Z",
        Some("deliverable_updated"),
        |project| {
            let deliverable = &project.deliverables["deliv-main"];
            assert_eq!(deliverable.name, "Social WebP");
            assert_eq!(deliverable.format, ExportFormat::Webp);
            assert_eq!((deliverable.width, deliverable.height), (640, 360));
        },
    );
    reject_without_mutation(
        &mut engine,
        "Update deliverable missing composition",
        vec![Command::UpdateDeliverable {
            deliverable_id: "deliv-main".to_string(),
            name: None,
            composition_id: Some("does-not-exist".to_string()),
            format: None,
            width: None,
            height: None,
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Update deliverable zero width",
        vec![Command::UpdateDeliverable {
            deliverable_id: "deliv-main".to_string(),
            name: None,
            composition_id: None,
            format: None,
            width: Some(0),
            height: None,
        }],
    );
    commit_roundtrip(
        &mut engine,
        "Remove deliverable",
        Command::RemoveDeliverable {
            deliverable_id: "deliv-timed".to_string(),
        },
        "2026-12-19T10:07:00Z",
        Some("deliverable_removed"),
        |project| {
            assert!(!project.deliverables.contains_key("deliv-timed"));
            assert!(project.deliverables.contains_key("deliv-main"));
        },
    );

    // 6. DeleteVariable removes the variable and prunes its bindings; undo restores both.
    let removed_var = variable_id("temp.delete");
    assert!(
        engine
            .project()
            .variable_bindings
            .iter()
            .any(|b| b.variable_id == removed_var)
    );
    commit_roundtrip(
        &mut engine,
        "Delete bound variable",
        Command::DeleteVariable {
            variable_id: removed_var.clone(),
        },
        "2026-12-19T10:08:00Z",
        Some("variable_removed"),
        |project| {
            assert!(!project.variables.contains_key(&removed_var));
            assert!(
                project
                    .variable_bindings
                    .iter()
                    .all(|b| b.variable_id != removed_var),
                "DeleteVariable must prune bindings referencing the deleted variable"
            );
        },
    );
}

#[test]
fn timed_clip_track_timeline_and_audio_commands_roundtrip_and_reject_invalid_edits() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _seeded) = seed_project(&tmp, "timed-audio");
    let mut engine = ProjectEngine::open(&project_dir).expect("open engine");

    // 1. AddClip succeeds on a compatible track; overlap/bounds/kind/source errors roll back.
    reject_without_mutation(
        &mut engine,
        "Add overlapping clip",
        vec![Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip: make_clip("clip-overlap", "media-video", half_sec(), one_sec()),
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Add clip beyond timeline duration",
        vec![Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v2".to_string(),
            clip: make_clip(
                "clip-too-late",
                "media-video",
                Ticks::from_seconds(2).expect("2s"),
                one_sec().checked_add(one_sec()).expect("2s"),
            ),
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Add clip source_out beyond media duration",
        vec![Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v2".to_string(),
            clip: {
                let mut c = make_clip("clip-source-over", "media-video", Ticks::ZERO, one_sec());
                c.source_in = Ticks::from_millis(1_500).expect("1.5s");
                c
            },
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Add video track clip with image media",
        vec![Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v2".to_string(),
            clip: make_clip("clip-wrong-kind", "media-image", Ticks::ZERO, half_sec()),
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Add overlay track clip with video media",
        vec![Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-ov".to_string(),
            clip: make_clip("clip-wrong-overlay", "media-video", Ticks::ZERO, half_sec()),
        }],
    );

    commit_roundtrip(
        &mut engine,
        "Add clip on video track 2",
        Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v2".to_string(),
            clip: make_clip("clip-new", "media-video", Ticks::ZERO, half_sec()),
        },
        "2026-12-19T11:01:00Z",
        Some("clip_added"),
        |project| {
            let CompositionKind::Timed { timeline } = &project.compositions["comp-timed"].body
            else {
                panic!("expected timed composition");
            };
            let track = timeline
                .tracks
                .iter()
                .find(|t| t.id == "track-v2")
                .expect("track-v2");
            assert_eq!(track.clips.len(), 1);
            assert_eq!(track.clips[0].id, "clip-new");
        },
    );

    // 2. UpdateClip updates fields, enforces overlap/bounds/source_out/positive rate.
    reject_without_mutation(
        &mut engine,
        "Update clip overlap",
        vec![Command::UpdateClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-v1".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: Some(Ticks::from_seconds(2).expect("2s")),
            source_in: None,
            playback_rate: None,
            opacity: None,
            transform: None,
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Update clip source_out beyond media",
        vec![Command::UpdateClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v2".to_string(),
            clip_id: "clip-new".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: Some(Ticks::from_seconds(2).expect("2s")),
            source_in: Some(Ticks::from_millis(500).expect("500ms")),
            playback_rate: None,
            opacity: None,
            transform: None,
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Update clip zero playback rate",
        vec![Command::UpdateClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v2".to_string(),
            clip_id: "clip-new".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: None,
            source_in: None,
            playback_rate: Some(Rational::new(0, 1).expect("zero")),
            opacity: None,
            transform: None,
        }],
    );

    let new_transform = Transform2D {
        x: 160.0,
        y: 90.0,
        scale_x: 2.0,
        scale_y: 2.0,
        rotation_deg: 10.0,
    };
    commit_roundtrip(
        &mut engine,
        "Update clip-new",
        Command::UpdateClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v2".to_string(),
            clip_id: "clip-new".to_string(),
            name: Some("Clip New Updated".to_string()),
            media_id: Some("media-video".to_string()),
            timeline_in: Some(one_sec()),
            duration: Some(half_sec()),
            source_in: Some(Ticks::from_millis(250).expect("250ms")),
            playback_rate: Some(Rational::new(2, 1).expect("2/1")),
            opacity: Some(0.72),
            transform: Some(new_transform),
        },
        "2026-12-19T11:02:00Z",
        Some("clip_updated"),
        |project| {
            let CompositionKind::Timed { timeline } = &project.compositions["comp-timed"].body
            else {
                panic!("expected timed composition");
            };
            let clip = timeline
                .tracks
                .iter()
                .find(|t| t.id == "track-v2")
                .and_then(|t| t.clips.first())
                .expect("clip-new");
            assert_eq!(clip.name, "Clip New Updated");
            assert_eq!(clip.timeline_in, one_sec());
            assert_eq!(clip.duration, half_sec());
            assert_eq!(clip.source_in, Ticks::from_millis(250).expect("250ms"));
            assert_eq!(clip.playback_rate, Rational::new(2, 1).expect("2/1"));
            assert_eq!(clip.opacity, 0.72);
            assert_eq!(clip.transform, new_transform);
        },
    );

    commit_roundtrip(
        &mut engine,
        "Remove clip-new",
        Command::RemoveClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v2".to_string(),
            clip_id: "clip-new".to_string(),
        },
        "2026-12-19T11:03:00Z",
        Some("clip_removed"),
        |project| {
            let CompositionKind::Timed { timeline } = &project.compositions["comp-timed"].body
            else {
                panic!("expected timed composition");
            };
            assert!(
                timeline
                    .tracks
                    .iter()
                    .find(|t| t.id == "track-v2")
                    .is_some_and(|t| t.clips.is_empty())
            );
        },
    );

    // 3. RemoveTrack, ReorderTrack, SetTrackVisibility roundtrip.
    commit_roundtrip(
        &mut engine,
        "Remove empty track-v2",
        Command::RemoveTrack {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v2".to_string(),
        },
        "2026-12-19T11:04:00Z",
        Some("track_removed"),
        |project| {
            let CompositionKind::Timed { timeline } = &project.compositions["comp-timed"].body
            else {
                panic!("expected timed composition");
            };
            assert!(timeline.tracks.iter().all(|t| t.id != "track-v2"));
        },
    );
    commit_roundtrip(
        &mut engine,
        "Reorder track-v1 to end",
        Command::ReorderTrack {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            to_index: 1,
        },
        "2026-12-19T11:05:00Z",
        Some("track_reordered"),
        |project| {
            let CompositionKind::Timed { timeline } = &project.compositions["comp-timed"].body
            else {
                panic!("expected timed composition");
            };
            let ids: Vec<&str> = timeline.tracks.iter().map(|t| t.id.as_str()).collect();
            assert_eq!(ids, vec!["track-ov", "track-v1"]);
        },
    );
    commit_roundtrip(
        &mut engine,
        "Hide overlay track",
        Command::SetTrackVisibility {
            composition_id: "comp-timed".to_string(),
            track_id: "track-ov".to_string(),
            visible: false,
        },
        "2026-12-19T11:06:00Z",
        Some("track_visibility_changed"),
        |project| {
            let CompositionKind::Timed { timeline } = &project.compositions["comp-timed"].body
            else {
                panic!("expected timed composition");
            };
            assert!(
                timeline
                    .tracks
                    .iter()
                    .find(|t| t.id == "track-ov")
                    .is_some_and(|t| !t.visible)
            );
        },
    );

    // 4. UpdateTimeline rejects shrink that would cut existing clips, accepts safe shrink.
    reject_without_mutation(
        &mut engine,
        "Shrink timeline below overlay clip end",
        vec![Command::UpdateTimeline {
            composition_id: "comp-timed".to_string(),
            duration: Some(one_sec()),
            frame_rate: None,
            background: None,
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Update timeline non-positive duration",
        vec![Command::UpdateTimeline {
            composition_id: "comp-timed".to_string(),
            duration: Some(Ticks::ZERO),
            frame_rate: None,
            background: None,
        }],
    );
    commit_roundtrip(
        &mut engine,
        "Update timeline duration and settings",
        Command::UpdateTimeline {
            composition_id: "comp-timed".to_string(),
            duration: Some(one_sec().checked_add(one_sec()).expect("2s")),
            frame_rate: Some(FrameRate::FPS_60),
            background: Some(ColorRgba::from_u8(24, 28, 36, 255)),
        },
        "2026-12-19T11:07:00Z",
        Some("timeline_updated"),
        |project| {
            let CompositionKind::Timed { timeline } = &project.compositions["comp-timed"].body
            else {
                panic!("expected timed composition");
            };
            assert_eq!(
                timeline.duration,
                one_sec().checked_add(one_sec()).expect("2s")
            );
            assert_eq!(timeline.frame_rate, FrameRate::FPS_60);
            assert_eq!(timeline.background, ColorRgba::from_u8(24, 28, 36, 255));
        },
    );

    // 5. Audio track/clip CRUD, gain bounds, overlap and timeline bounds.
    commit_roundtrip(
        &mut engine,
        "Add audio track at index 0",
        Command::AddAudioTrack {
            composition_id: "comp-timed".to_string(),
            track: AudioTrack {
                id: "audio-2".to_string(),
                name: "Voice".to_string(),
                gain: 1.0,
                muted: false,
                clips: Vec::new(),
            },
            index: Some(0),
        },
        "2026-12-19T11:08:00Z",
        Some("audio_track_added"),
        |project| {
            let tracks = project.audio_tracks("comp-timed");
            assert_eq!(
                tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                vec!["audio-2", "audio-1"]
            );
        },
    );
    reject_without_mutation(
        &mut engine,
        "Update audio track gain above max",
        vec![Command::UpdateAudioTrack {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-2".to_string(),
            name: None,
            gain: Some(4.5),
            muted: None,
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Update audio track negative gain",
        vec![Command::UpdateAudioTrack {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-2".to_string(),
            name: None,
            gain: Some(-0.2),
            muted: None,
        }],
    );
    commit_roundtrip(
        &mut engine,
        "Update audio track gain and mute",
        Command::UpdateAudioTrack {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-2".to_string(),
            name: Some("Voice Mix".to_string()),
            gain: Some(2.5),
            muted: Some(true),
        },
        "2026-12-19T11:09:00Z",
        Some("audio_track_updated"),
        |project| {
            let track = project
                .audio_tracks("comp-timed")
                .iter()
                .find(|t| t.id == "audio-2")
                .expect("audio-2");
            assert_eq!(track.name, "Voice Mix");
            assert_eq!(track.gain, 2.5);
            assert!(track.muted);
        },
    );

    reject_without_mutation(
        &mut engine,
        "Add overlapping audio clip",
        vec![Command::AddAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip: make_audio_clip("audio-overlap", half_sec(), one_sec()),
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Add audio clip beyond timeline",
        vec![Command::AddAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip: make_audio_clip(
                "audio-late",
                Ticks::from_millis(1_500).expect("1.5s"),
                one_sec(),
            ),
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Add audio clip with image media",
        vec![Command::AddAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip: AudioClip {
                id: "audio-image".to_string(),
                name: "Bad Media".to_string(),
                media_id: "media-image".to_string(),
                timeline_in: Ticks::ZERO,
                duration: half_sec(),
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                gain: 1.0,
                muted: false,
            },
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Add audio clip gain above max",
        vec![Command::AddAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip: {
                let mut c = make_audio_clip("audio-gain", one_sec(), half_sec());
                c.gain = 4.25;
                c
            },
        }],
    );
    commit_roundtrip(
        &mut engine,
        "Add adjacent audio clip",
        Command::AddAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip: make_audio_clip("audio-clip-2", one_sec(), half_sec()),
        },
        "2026-12-19T11:10:00Z",
        Some("audio_clip_added"),
        |project| {
            let track = project
                .audio_tracks("comp-timed")
                .iter()
                .find(|t| t.id == "audio-1")
                .expect("audio-1");
            assert_eq!(track.clips.len(), 2);
            assert_eq!(track.clips[1].id, "audio-clip-2");
        },
    );
    reject_without_mutation(
        &mut engine,
        "Update audio clip overlap",
        vec![Command::UpdateAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip_id: "audio-clip-2".to_string(),
            name: None,
            media_id: None,
            timeline_in: Some(half_sec()),
            duration: None,
            source_in: None,
            playback_rate: None,
            gain: None,
            muted: None,
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Update audio clip gain invalid",
        vec![Command::UpdateAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip_id: "audio-clip-2".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: None,
            source_in: None,
            playback_rate: None,
            gain: Some(4.5),
            muted: None,
        }],
    );
    commit_roundtrip(
        &mut engine,
        "Update audio clip properties",
        Command::UpdateAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip_id: "audio-clip-2".to_string(),
            name: Some("Music Bed".to_string()),
            media_id: Some("media-audio".to_string()),
            timeline_in: Some(one_sec()),
            duration: Some(Ticks::from_millis(750).expect("750ms")),
            source_in: Some(Ticks::from_millis(250).expect("250ms")),
            playback_rate: Some(Rational::new(1, 2).expect("1/2")),
            gain: Some(0.8),
            muted: Some(false),
        },
        "2026-12-19T11:11:00Z",
        Some("audio_clip_updated"),
        |project| {
            let clip = project
                .audio_tracks("comp-timed")
                .iter()
                .find(|t| t.id == "audio-1")
                .and_then(|t| t.clips.iter().find(|c| c.id == "audio-clip-2"))
                .expect("audio-clip-2");
            assert_eq!(clip.name, "Music Bed");
            assert_eq!(clip.gain, 0.8);
            assert_eq!(clip.playback_rate, Rational::new(1, 2).expect("1/2"));
        },
    );
    commit_roundtrip(
        &mut engine,
        "Remove audio clip",
        Command::RemoveAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip_id: "audio-clip-2".to_string(),
        },
        "2026-12-19T11:12:00Z",
        Some("audio_clip_removed"),
        |project| {
            let track = project
                .audio_tracks("comp-timed")
                .iter()
                .find(|t| t.id == "audio-1")
                .expect("audio-1");
            assert_eq!(track.clips.len(), 1);
            assert_eq!(track.clips[0].id, "audio-clip-1");
        },
    );
    commit_roundtrip(
        &mut engine,
        "Remove audio track",
        Command::RemoveAudioTrack {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-2".to_string(),
        },
        "2026-12-19T11:13:00Z",
        Some("audio_track_removed"),
        |project| {
            assert!(
                project
                    .audio_tracks("comp-timed")
                    .iter()
                    .all(|t| t.id != "audio-2")
            );
        },
    );
}

#[test]
fn remove_composition_reference_checks_cleanup_and_atomic_transaction_rollback() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, seeded_project) = seed_project(&tmp, "composition-cleanup");
    let mut engine = ProjectEngine::open(&project_dir).expect("open engine");

    // 1. RemoveComposition rejects a Composition still referenced by any Deliverable.
    reject_without_mutation(
        &mut engine,
        "Remove referenced composition",
        vec![Command::RemoveComposition {
            composition_id: "comp-static".to_string(),
        }],
    );
    reject_without_mutation(
        &mut engine,
        "Remove referenced timed composition",
        vec![Command::RemoveComposition {
            composition_id: "comp-timed".to_string(),
        }],
    );

    // 2. Removing an unreferenced static Composition prunes variable bindings; Undo restores.
    let bindings_before = engine.project().variable_bindings.clone();
    assert!(
        bindings_before
            .iter()
            .any(|b| b.composition_id == "comp-static-extra")
    );
    commit_roundtrip(
        &mut engine,
        "Remove unused static composition",
        Command::RemoveComposition {
            composition_id: "comp-static-extra".to_string(),
        },
        "2026-12-19T12:01:00Z",
        Some("composition_removed"),
        |project| {
            assert!(!project.compositions.contains_key("comp-static-extra"));
            assert!(
                project
                    .variable_bindings
                    .iter()
                    .all(|b| b.composition_id != "comp-static-extra"),
                "RemoveComposition must prune dangling variable_bindings"
            );
        },
    );

    // 3. Removing an unreferenced timed Composition prunes audio_tracks; Undo restores.
    assert!(
        engine
            .project()
            .audio_tracks
            .contains_key("comp-timed-extra")
    );
    commit_roundtrip(
        &mut engine,
        "Remove unused timed composition",
        Command::RemoveComposition {
            composition_id: "comp-timed-extra".to_string(),
        },
        "2026-12-19T12:02:00Z",
        Some("composition_removed"),
        |project| {
            assert!(!project.compositions.contains_key("comp-timed-extra"));
            assert!(
                !project.audio_tracks.contains_key("comp-timed-extra"),
                "RemoveComposition must prune composition audio_tracks"
            );
        },
    );

    // 4. Multi-command Transaction rolls back atomically when a later command fails.
    let before = engine.project().clone();
    let rev = engine.revision();
    let undo_len = engine.undo_len();
    let tx = Transaction::new(
        "Atomic rollback transaction",
        vec![
            Command::SetProjectTitle {
                title: "Should never persist".to_string(),
            },
            Command::RemoveLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-locked".to_string(),
            },
        ],
    )
    .expect("statically valid transaction");
    let err = engine
        .commit(tx, "2026-12-19T12:03:00Z")
        .expect_err("locked layer must roll back entire transaction");
    assert!(
        matches!(err, EngineError::LayerLocked { ref layer_id } if layer_id == "layer-locked"),
        "expected LayerLocked, got {err:?}"
    );
    assert_eq!(engine.project(), &before);
    assert_eq!(engine.revision(), rev);
    assert_eq!(engine.undo_len(), undo_len);

    // 5. CommandBus direct contract: new command commits + undoes to exact seeded project.
    let mut copied_docs = std::collections::BTreeMap::new();
    copied_docs.insert(
        "docs/caption.md".to_string(),
        "# Caption\n\nSeed copy.\n".to_string(),
    );
    let mut bus = CommandBus::new_with_copy_docs(seeded_project.clone(), copied_docs)
        .expect("create CommandBus");
    let bus_tx = Transaction::single(
        "CommandBus title update",
        Command::SetProjectTitle {
            title: "Bus Title".to_string(),
        },
    )
    .expect("bus tx");
    let bus_diff = bus
        .commit(bus_tx, "2026-12-19T12:04:00Z")
        .expect("bus commit");
    bus_diff.validate().expect("bus diff validates");
    assert_eq!(bus.project().title, "Bus Title");
    let bus_undo = bus.undo().expect("bus undo");
    bus_undo.validate().expect("bus undo validates");
    assert_eq!(bus.project(), &seeded_project);
    let bus_redo = bus.redo().expect("bus redo");
    bus_redo.validate().expect("bus redo validates");
    assert_eq!(bus.project().title, "Bus Title");

    // Reassert filesystem persistence wrote the updated Project through ProjectEngine.
    let persisted =
        fs::read_to_string(project_dir.join("zonda.json")).expect("read persisted zonda.json");
    assert!(
        !persisted.contains("Should never persist"),
        "rolled-back atomic transaction must never persist"
    );
}

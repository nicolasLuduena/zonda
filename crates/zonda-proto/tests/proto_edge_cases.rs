use zonda_doc::{Deliverable, ExportFormat, Layer, LayerKind, MAX_CANVAS_DIMENSION, Transform2D};
use zonda_proto::{
    Command, DEFAULT_MAX_PROTO_JSON_BYTES, DEFAULT_MAX_PROTO_JSON_DEPTH, DiffKind, DiffOp,
    DocumentDiff, ProtoError, ProtoParseLimits, Transaction,
};

#[test]
fn legacy_layer_json_without_locked_field_defaults_to_unlocked() {
    let legacy_cmd = r#"{
        "type": "add_layer",
        "composition_id": "comp-1",
        "page_id": "page-1",
        "layer": {
            "id": "layer-1",
            "name": "Legacy Layer",
            "visible": true,
            "opacity": 1.0,
            "transform": {
                "x": 10.0,
                "y": 20.0,
                "scale_x": 1.0,
                "scale_y": 1.0,
                "rotation_deg": 0.0
            },
            "content": {
                "kind": "image",
                "media_id": "media-1"
            }
        }
    }"#;

    let decoded = Command::from_json_str(legacy_cmd).expect("legacy layer JSON must decode");
    match decoded {
        Command::AddLayer { layer, index, .. } => {
            assert!(!layer.locked, "missing locked field must default to false");
            assert_eq!(index, None);
        }
        other => panic!("expected AddLayer, got {other:?}"),
    }
}

#[test]
fn static_validation_rejects_non_finite_transforms_bad_opacity_and_bad_dimensions() {
    let bad_transform = Command::TransformLayer {
        composition_id: "c1".to_string(),
        page_id: "p1".to_string(),
        layer_id: "l1".to_string(),
        transform: Transform2D {
            x: f32::NAN,
            y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
    };
    assert!(bad_transform.validate().is_err());

    let bad_opacity = Command::AddLayer {
        composition_id: "c1".to_string(),
        page_id: "p1".to_string(),
        layer: Layer {
            id: "l1".to_string(),
            name: "Bad".to_string(),
            visible: true,
            locked: false,
            opacity: 1.2,
            transform: Transform2D {
                x: 0.0,
                y: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: LayerKind::Image {
                media_id: "m1".to_string(),
            },
        },
        index: None,
    };
    assert!(bad_opacity.validate().is_err());

    let bad_deliv_zero = Command::CreateDeliverable {
        deliverable: Deliverable {
            id: "d1".to_string(),
            name: "Zero".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 0,
            height: 64,
            copy_docs: Vec::new(),
        },
    };
    assert!(bad_deliv_zero.validate().is_err());

    let bad_deliv_huge = Command::CreateDeliverable {
        deliverable: Deliverable {
            id: "d1".to_string(),
            name: "Huge".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: MAX_CANVAS_DIMENSION + 1,
            height: 64,
            copy_docs: Vec::new(),
        },
    };
    assert!(bad_deliv_huge.validate().is_err());
}

#[test]
fn document_diff_validation_enforces_exact_step_and_rejects_overflow_or_empty_ops() {
    let op = DiffOp::DeliverableRemoved {
        deliverable_id: "d1".to_string(),
    };

    let overflow_diff = DocumentDiff {
        base_revision: u64::MAX,
        revision: u64::MAX,
        kind: DiffKind::Commit,
        label: "Overflow".to_string(),
        ops: vec![op.clone()],
    };
    assert!(overflow_diff.validate().is_err());

    let skipped_rev_diff = DocumentDiff {
        base_revision: 1,
        revision: 3,
        kind: DiffKind::Commit,
        label: "Skipped".to_string(),
        ops: vec![op],
    };
    assert!(skipped_rev_diff.validate().is_err());

    let empty_ops_diff = DocumentDiff {
        base_revision: 0,
        revision: 1,
        kind: DiffKind::Undo,
        label: "Empty".to_string(),
        ops: vec![],
    };
    assert!(empty_ops_diff.validate().is_err());
}

#[test]
fn custom_max_commands_limit_is_enforced_during_json_decode() {
    let tx = Transaction::new(
        "Three commands",
        vec![
            Command::SetLayerLock {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer_id: "l1".to_string(),
                locked: true,
            },
            Command::SetLayerVisibility {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer_id: "l1".to_string(),
                visible: false,
            },
            Command::SetLayerLock {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer_id: "l1".to_string(),
                locked: false,
            },
        ],
    )
    .expect("valid under default limits");
    let raw = tx.to_json_pretty().expect("serialize");

    let strict = ProtoParseLimits {
        max_bytes: DEFAULT_MAX_PROTO_JSON_BYTES,
        max_depth: DEFAULT_MAX_PROTO_JSON_DEPTH,
        max_commands: 2,
    };
    let err = Transaction::from_json_bytes_with_limits(raw.as_bytes(), strict)
        .expect_err("must enforce custom max_commands");
    assert!(matches!(
        err,
        ProtoError::TooManyCommands { actual: 3, max: 2 }
    ));

    // DocumentDiff also enforces custom max_commands on decode and validate_with_limits.
    let diff = DocumentDiff {
        base_revision: 0,
        revision: 1,
        kind: DiffKind::Commit,
        label: "Three ops".to_string(),
        ops: vec![
            DiffOp::DeliverableRemoved {
                deliverable_id: "d1".to_string(),
            },
            DiffOp::DeliverableRemoved {
                deliverable_id: "d2".to_string(),
            },
            DiffOp::DeliverableRemoved {
                deliverable_id: "d3".to_string(),
            },
        ],
    };
    let diff_raw = diff.to_json_pretty().expect("serialize diff");
    let diff_err = DocumentDiff::from_json_bytes_with_limits(diff_raw.as_bytes(), strict)
        .expect_err("DocumentDiff must enforce custom max_commands");
    assert!(matches!(
        diff_err,
        ProtoError::TooManyCommands { actual: 3, max: 2 }
    ));
}

#[test]
fn copy_doc_commands_and_diffs_roundtrip_json_and_enforce_bounds() {
    use zonda_doc::{CopyDoc, MAX_COPY_DOC_BYTES};

    let create_cmd = Command::CreateCopyDoc {
        deliverable_id: "deliv-1".to_string(),
        copy_doc: CopyDoc {
            id: "doc-es".to_string(),
            title: "Guion ES".to_string(),
            path: "docs/es/guion.md".to_string(),
            language: Some("es-419".to_string()),
        },
        content: "# ¡Hola!\n\nTexto con áéíóúñ¿¡.\n".to_string(),
    };
    let rendered = create_cmd.to_json_pretty().expect("serialize create");
    let decoded = Command::from_json_str(&rendered).expect("decode create");
    assert_eq!(decoded, create_cmd);

    let update_cmd = Command::UpdateCopyDoc {
        deliverable_id: "deliv-1".to_string(),
        copy_doc_id: "doc-es".to_string(),
        content: "# Actualizado\n".to_string(),
    };
    let rendered_upd = update_cmd.to_json_pretty().expect("serialize update");
    assert_eq!(
        Command::from_json_str(&rendered_upd).expect("decode update"),
        update_cmd
    );

    let oversized = Command::UpdateCopyDoc {
        deliverable_id: "deliv-1".to_string(),
        copy_doc_id: "doc-es".to_string(),
        content: "x".repeat(MAX_COPY_DOC_BYTES + 1),
    };
    assert!(oversized.validate().is_err());

    let bad_diff = DocumentDiff {
        base_revision: 0,
        revision: 1,
        kind: DiffKind::Commit,
        label: "Bad path diff".to_string(),
        ops: vec![DiffOp::CopyDocRemoved {
            deliverable_id: "deliv-1".to_string(),
            copy_doc_id: "doc-es".to_string(),
            path: "../escape.md".to_string(),
        }],
    };
    assert!(bad_diff.validate().is_err());
}

#[test]
fn document_replaced_delta_copy_docs_validation_enforces_symmetry_and_attached_membership() {
    use std::collections::BTreeMap;
    use zonda_doc::{
        ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Page, Project,
    };

    let make_project = |docs: Vec<CopyDoc>| -> Project {
        let mut p = Project::new("Delta Test", "2026-12-15T21:00:00Z").expect("proj");
        p.compositions.insert(
            "c1".to_string(),
            Composition {
                id: "c1".to_string(),
                name: "C1".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "p1".to_string(),
                        name: "P1".to_string(),
                        width: 64,
                        height: 64,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        p.deliverables.insert(
            "d1".to_string(),
            Deliverable {
                id: "d1".to_string(),
                name: "D1".to_string(),
                composition_id: "c1".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 64,
                copy_docs: docs,
            },
        );
        p
    };

    let doc_a = CopyDoc {
        id: "a".to_string(),
        title: "A".to_string(),
        path: "docs/a.md".to_string(),
        language: None,
    };
    let doc_b = CopyDoc {
        id: "b".to_string(),
        title: "B".to_string(),
        path: "docs/b.md".to_string(),
        language: None,
    };

    let prev = make_project(vec![doc_a.clone(), doc_b.clone()]);
    let next = make_project(vec![doc_a.clone(), doc_b.clone()]);

    // Valid delta omitting unchanged doc_a and doc_b completely.
    let ok_empty_delta = DiffOp::DocumentReplaced {
        previous: Box::new(prev.clone()),
        next: Box::new(next.clone()),
        previous_copy_docs: BTreeMap::new(),
        next_copy_docs: BTreeMap::new(),
    };
    assert!(ok_empty_delta.validate().is_ok());

    // Invalid asymmetric delta: shared doc_a listed in previous_copy_docs but missing from next_copy_docs.
    let mut only_prev = BTreeMap::new();
    only_prev.insert("docs/a.md".to_string(), "old".to_string());
    let bad_asymmetric = DiffOp::DocumentReplaced {
        previous: Box::new(prev.clone()),
        next: Box::new(next),
        previous_copy_docs: only_prev,
        next_copy_docs: BTreeMap::new(),
    };
    assert!(bad_asymmetric.validate().is_err());

    // Invalid delta: doc_b removed in next, so previous_copy_docs MUST include docs/b.md.
    let next_without_b = make_project(vec![doc_a]);
    let bad_missing_removed = DiffOp::DocumentReplaced {
        previous: Box::new(prev),
        next: Box::new(next_without_b),
        previous_copy_docs: BTreeMap::new(),
        next_copy_docs: BTreeMap::new(),
    };
    assert!(bad_missing_removed.validate().is_err());
}

#[test]
fn create_composition_enforces_timed_track_and_clip_count_bounds() {
    use zonda_doc::{
        Clip, ColorRgba, Composition, CompositionKind, MAX_AUDIO_CLIPS_PER_TRACK, MAX_AUDIO_TRACKS,
        Timeline, Track, TrackKind, Transform2D,
    };
    use zonda_time::{FrameRate, Rational, Ticks};

    let duration = Ticks::from_seconds(10_000).expect("duration");

    // 1. Exceeding maximum track count is rejected before structural validation.
    let too_many_tracks: Vec<Track> = (0..=MAX_AUDIO_TRACKS)
        .map(|i| Track {
            id: format!("track-{i}"),
            name: format!("Track {i}"),
            kind: TrackKind::Video,
            visible: true,
            clips: Vec::new(),
        })
        .collect();
    let cmd_too_many_tracks = Command::CreateComposition {
        composition: Composition {
            id: "comp-too-many-tracks".to_string(),
            name: "Too Many Tracks".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1920,
                    height: 1080,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration,
                    tracks: too_many_tracks,
                },
            },
        },
    };
    let err = cmd_too_many_tracks
        .validate()
        .expect_err("timed composition with > MAX_AUDIO_TRACKS must be rejected");
    assert!(
        matches!(
            err,
            ProtoError::InvalidField {
                field: "timeline.tracks",
                reason: _,
            }
        ),
        "unexpected error: {err:?}"
    );

    // 2. Exceeding maximum per-track clip count is rejected before O(N^2) overlap checks.
    let too_many_clips: Vec<Clip> = (0..=MAX_AUDIO_CLIPS_PER_TRACK)
        .map(|i| Clip {
            id: format!("clip-{i}"),
            name: format!("Clip {i}"),
            media_id: "media-1".to_string(),
            timeline_in: Ticks::new(i as i64 * 1_000),
            duration: Ticks::new(500),
            source_in: Ticks::ZERO,
            playback_rate: Rational::new(1, 1).expect("1x"),
            opacity: 1.0,
            transform: Transform2D::identity(),
        })
        .collect();
    let cmd_too_many_clips = Command::CreateComposition {
        composition: Composition {
            id: "comp-too-many-clips".to_string(),
            name: "Too Many Clips".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1920,
                    height: 1080,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration,
                    tracks: vec![Track {
                        id: "track-0".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: too_many_clips,
                    }],
                },
            },
        },
    };
    let err = cmd_too_many_clips
        .validate()
        .expect_err("timed track with > MAX_AUDIO_CLIPS_PER_TRACK clips must be rejected");
    assert!(
        matches!(
            err,
            ProtoError::InvalidField {
                field: "timeline.tracks",
                reason: _,
            }
        ),
        "unexpected error: {err:?}"
    );
}

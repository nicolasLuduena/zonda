use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind,
    Page, Project, Timeline, Track, TrackKind, Transform2D,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::canvas_transform::CanvasManipulationState;
use zonda_ui::layers::{
    CompositionLayerHierarchy, LayerReorderDirection, LayerTreeActionError, LayersPanelState,
    build_active_composition_layer_tree, build_reorder_layer_to_index_transaction,
    build_reorder_layer_transaction, build_toggle_layer_lock_transaction,
    build_toggle_layer_visibility_transaction, layer_item_key, layer_lock_key, layer_move_down_key,
    layer_move_up_key, layer_visibility_key,
};

fn make_image_layer(id: &str, name: &str, visible: bool, locked: bool) -> Layer {
    Layer {
        id: id.to_string(),
        name: name.to_string(),
        visible,
        locked,
        opacity: 1.0,
        transform: Transform2D::identity(),
        content: LayerKind::Image {
            media_id: "media-1".to_string(),
        },
    }
}

#[test]
fn multipage_duplicate_layer_ids_produce_unique_keys_and_scope_selection_to_active_page() {
    let mut project = Project::new("MultiPage", "2026-12-16T00:00:00Z").expect("new project");
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Deck".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 320,
                        height: 240,
                        background: ColorRgba::from_u8(16, 20, 28, 255),
                        layers: vec![make_image_layer("shared-bg", "BG 1", true, false)],
                    },
                    Page {
                        id: "page-2".to_string(),
                        name: "Slide 2".to_string(),
                        width: 320,
                        height: 240,
                        background: ColorRgba::from_u8(16, 28, 24, 255),
                        layers: vec![make_image_layer("shared-bg", "BG 2", true, false)],
                    },
                ],
            },
        },
    );

    assert_ne!(
        layer_item_key("page-1", "shared-bg"),
        layer_item_key("page-2", "shared-bg")
    );
    assert_ne!(
        layer_visibility_key("page-1", "shared-bg"),
        layer_visibility_key("page-2", "shared-bg")
    );
    assert_ne!(
        layer_lock_key("page-1", "shared-bg"),
        layer_lock_key("page-2", "shared-bg")
    );
    assert_ne!(
        layer_move_up_key("page-1", "shared-bg"),
        layer_move_up_key("page-2", "shared-bg")
    );
    assert_ne!(
        layer_move_down_key("page-1", "shared-bg"),
        layer_move_down_key("page-2", "shared-bg")
    );

    let state = LayersPanelState::new();
    let tree = build_active_composition_layer_tree(
        &project,
        None,
        Some("comp-1"),
        Some("page-2"),
        Some("shared-bg"),
        &state,
    )
    .expect("tree");

    let CompositionLayerHierarchy::Static { pages } = tree.hierarchy else {
        panic!("expected static hierarchy");
    };
    assert!(!pages[0].is_active_page);
    assert!(!pages[0].layers[0].is_selected);
    assert!(pages[1].is_active_page);
    assert!(pages[1].layers[0].is_selected);
}

#[test]
fn empty_transaction_label_returns_protocol_error_for_all_builders() {
    let mut project = Project::new("ProtoCheck", "2026-12-16T00:00:00Z").expect("new project");
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Single".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    layers: vec![
                        make_image_layer("l1", "Bottom", true, false),
                        make_image_layer("l2", "Top", true, false),
                    ],
                }],
            },
        },
    );

    assert!(matches!(
        build_toggle_layer_visibility_transaction(&project, "comp-1", "page-1", "l1", "   ".into()),
        Err(LayerTreeActionError::Protocol { .. })
    ));
    assert!(matches!(
        build_toggle_layer_lock_transaction(&project, "comp-1", "page-1", "l1", "".into()),
        Err(LayerTreeActionError::Protocol { .. })
    ));
    assert!(matches!(
        build_reorder_layer_transaction(
            &project,
            "comp-1",
            "page-1",
            "l1",
            LayerReorderDirection::Up,
            "".into(),
        ),
        Err(LayerTreeActionError::Protocol { .. })
    ));
    assert!(matches!(
        build_reorder_layer_to_index_transaction(&project, "comp-1", "page-1", "l1", 1, "".into()),
        Err(LayerTreeActionError::Protocol { .. })
    ));
}

#[test]
fn active_composition_resolution_and_timed_reconcile_edge_cases() {
    let mut project = Project::new("Resolution", "2026-12-16T00:00:00Z").expect("new project");
    let duration = Ticks::from_seconds(2).expect("2s");

    project.compositions.insert(
        "comp-a".to_string(),
        Composition {
            id: "comp-a".to_string(),
            name: "Static A".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-a".to_string(),
                    name: "A".to_string(),
                    width: 100,
                    height: 100,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.compositions.insert(
        "comp-b".to_string(),
        Composition {
            id: "comp-b".to_string(),
            name: "Timed B".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1920,
                    height: 1080,
                    frame_rate: FrameRate::FPS_30,
                    duration,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    tracks: vec![Track {
                        id: "track-1".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-1".to_string(),
                            name: "Cut 1".to_string(),
                            media_id: "m1".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                        }],
                    }],
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-b".to_string(),
        Deliverable {
            id: "deliv-b".to_string(),
            name: "Cut B".to_string(),
            composition_id: "comp-b".to_string(),
            format: ExportFormat::Mp4,
            width: 1920,
            height: 1080,
            copy_docs: Vec::new(),
        },
    );

    let mut panel = LayersPanelState::new();
    panel.set_collapsed("track-1", true);
    panel.set_collapsed("stale-track", true);
    panel.reconcile_with_project(&project, Some("comp-b"));
    assert!(panel.is_collapsed("track-1"));
    assert!(!panel.is_collapsed("stale-track"));

    // Selected deliverable overrides selected_composition_id
    let tree = build_active_composition_layer_tree(
        &project,
        Some("deliv-b"),
        Some("comp-a"),
        None,
        None,
        &panel,
    )
    .expect("tree");
    assert_eq!(tree.composition_id, "comp-b");
    let CompositionLayerHierarchy::Timed { tracks } = tree.hierarchy else {
        panic!("expected timed");
    };
    assert!(tracks[0].is_collapsed);
}

#[test]
fn select_layer_rejects_non_finite_transform_and_clears_previous_selection() {
    let page = Page {
        id: "page-1".to_string(),
        name: "Slide".to_string(),
        width: 320,
        height: 240,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![
            make_image_layer("good", "Good", true, false),
            Layer {
                id: "bad-xf".to_string(),
                name: "Bad Transform".to_string(),
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D {
                    x: f32::NAN,
                    y: 0.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                content: LayerKind::Image {
                    media_id: "m1".to_string(),
                },
            },
        ],
    };

    let mut manip = CanvasManipulationState::new();
    assert!(manip.select_layer(&page, "good"));
    assert_eq!(manip.selected_layer_id(), Some("good"));
    assert!(!manip.select_layer(&page, "bad-xf"));
    assert_eq!(manip.selected_layer_id(), None);
}

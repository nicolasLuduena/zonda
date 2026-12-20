use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedLayer, ExportFormat,
    GradientStop, Layer, LayerKind, Page, Project, ShapeFill, ShapeGeometry, ShapeLayer,
    ShapeStroke, Transform2D, eval_static_composition_pages, init_project_in_dir, save_project_dir,
};
use zonda_proto::{Command as ProtoCommand, ShapeStrokeUpdate};
use zonda_ui::canvas_transform::{
    CanvasManipulationState, DragCommitOutcome, ScaleHandle, apply_preview_transform_to_scene,
    hit_test_layer_at_canvas_point, layer_natural_size,
};
use zonda_ui::daemon::DaemonConnection;
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::inspector_view::{
    build_inspector_shape_corner_radius_tx, build_inspector_shape_fill_tx,
    build_inspector_shape_stroke_tx,
};
use zonda_ui::layers::{
    CompositionLayerHierarchy, LayerNodeKind, LayersPanelState, QuickShapePreset,
    build_active_composition_layer_tree, build_insert_shape_layer_transaction,
};
use zonda_ui::palette::{PaletteAction, build_palette_items};
use zonda_ui::viewport::fit_canvas_rect_in_slot;

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_bin(package: &str, bin_name: &str) -> PathBuf {
    if bin_name == "zondad"
        && let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_string()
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
    let candidate = target_profile.join(&exe_name);
    if candidate.is_file() {
        return candidate;
    }

    let root = repo_root();
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(&root);
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build workspace binary");
    assert!(
        out.status.success(),
        "building {bin_name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    candidate
}

fn shutdown_test_daemon(runtime_dir: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for cleanup");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn element_rect(tree: &Value, key: &str) -> [f64; 4] {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    let arr = el
        .get("rect")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("element `{key}` missing rect array"));
    assert_eq!(arr.len(), 4);
    [
        arr[0].as_f64().expect("rect x"),
        arr[1].as_f64().expect("rect y"),
        arr[2].as_f64().expect("rect w"),
        arr[3].as_f64().expect("rect h"),
    ]
}

fn create_shape_ui_project(project_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Shapes UI Studio", "2026-12-20T14:00:00Z")
            .expect("init shape ui project");

    project.compositions.insert(
        "comp-shapes".to_string(),
        Composition {
            id: "comp-shapes".to_string(),
            name: "Shapes Stage".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(20, 24, 34, 255),
                    layers: vec![
                        Layer {
                            id: "layer-card".to_string(),
                            name: "Hero Card".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 120.0,
                                y: 110.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Shape(ShapeLayer {
                                geometry: ShapeGeometry::Rect {
                                    width: 140.0,
                                    height: 90.0,
                                    corner_radius: 18.0,
                                },
                                fill: ShapeFill::LinearGradient {
                                    angle_deg: 0.0,
                                    stops: vec![
                                        GradientStop {
                                            offset: 0.0,
                                            color: ColorRgba::from_u8(231, 164, 59, 255),
                                        },
                                        GradientStop {
                                            offset: 1.0,
                                            color: ColorRgba::from_u8(216, 100, 120, 255),
                                        },
                                    ],
                                },
                                stroke: Some(ShapeStroke {
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    width: 3.0,
                                }),
                            }),
                        },
                        Layer {
                            id: "layer-dot".to_string(),
                            name: "Badge Ellipse".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 250.0,
                                y: 90.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Shape(ShapeLayer {
                                geometry: ShapeGeometry::Ellipse {
                                    width: 64.0,
                                    height: 64.0,
                                },
                                fill: ShapeFill::Solid(ColorRgba::from_u8(140, 184, 197, 255)),
                                stroke: None,
                            }),
                        },
                        Layer {
                            id: "layer-rule".to_string(),
                            name: "Accent Line".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 160.0,
                                y: 195.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Shape(ShapeLayer {
                                geometry: ShapeGeometry::Line { x2: 180.0, y2: 0.0 },
                                fill: ShapeFill::None,
                                stroke: Some(ShapeStroke {
                                    color: ColorRgba::from_u8(250, 220, 90, 255),
                                    width: 4.0,
                                }),
                            }),
                        },
                        Layer {
                            id: "layer-locked-shape".to_string(),
                            name: "Locked Frame".to_string(),
                            visible: true,
                            locked: true,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 260.0,
                                y: 180.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Shape(ShapeLayer {
                                geometry: ShapeGeometry::Rect {
                                    width: 50.0,
                                    height: 50.0,
                                    corner_radius: 4.0,
                                },
                                fill: ShapeFill::Solid(ColorRgba::from_u8(80, 90, 110, 255)),
                                stroke: None,
                            }),
                        },
                    ],
                }],
            },
        },
    );

    project.deliverables.insert(
        "deliv-shapes".to_string(),
        Deliverable {
            id: "deliv-shapes".to_string(),
            name: "Shapes Stage".to_string(),
            composition_id: "comp-shapes".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save shape ui project");
    (canonical_dir, project)
}

#[test]
fn layers_tree_and_canvas_manipulation_support_shape_layers() {
    assert_eq!(LayerNodeKind::Shape.badge_key(), "layers-kind-shape");
    assert_eq!(LayerNodeKind::Shape.label_key(), "layers-kind-shape-label");

    let tmp = TempDir::new().expect("tempdir");
    let (_, project) = create_shape_ui_project(&tmp.path().join("shape-tree-proj"));
    let panel_state = LayersPanelState::new();

    let tree = build_active_composition_layer_tree(
        &project,
        Some("deliv-shapes"),
        None,
        Some("page-1"),
        Some("layer-card"),
        &panel_state,
    )
    .expect("active layer tree");
    assert_eq!(tree.total_layer_count, 4);

    let CompositionLayerHierarchy::Static { pages } = tree.hierarchy else {
        panic!("expected static hierarchy");
    };
    assert_eq!(pages.len(), 1);
    let entries = &pages[0].layers;
    assert_eq!(entries.len(), 4);
    for entry in entries {
        assert_eq!(
            entry.kind,
            LayerNodeKind::Shape,
            "layer `{}` must have LayerNodeKind::Shape",
            entry.layer_id
        );
    }
    let card_entry = entries
        .iter()
        .find(|e| e.layer_id == "layer-card")
        .expect("layer-card entry");
    assert!(card_entry.is_selected);

    // Canvas natural sizes, hit testing, drag-move, corner-scale, and preview scene updates.
    let page = match &project.compositions["comp-shapes"].body {
        CompositionKind::Static { pages } => &pages[0],
        CompositionKind::Timed { .. } => panic!("expected static"),
    };

    for layer in &page.layers {
        let size = layer_natural_size(&project, layer)
            .unwrap_or_else(|| panic!("expected natural size for shape `{}`", layer.id));
        assert!(size[0] > 0.0 && size[1] > 0.0);
    }

    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [120.0, 110.0]).as_deref(),
        Some("layer-card")
    );
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [250.0, 90.0]).as_deref(),
        Some("layer-dot")
    );
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [160.0, 195.0]).as_deref(),
        Some("layer-rule")
    );
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [260.0, 180.0]),
        None,
        "locked Shape layer must be skipped during canvas hit-testing"
    );

    let mut manip = CanvasManipulationState::new();
    assert_eq!(
        manip
            .pointer_down(&project, "comp-shapes", page, [120.0, 110.0])
            .as_deref(),
        Some("layer-card")
    );
    let preview = manip
        .pointer_move([150.0, 130.0])
        .expect("live move preview");
    assert!((preview.x - 150.0).abs() < 1e-3);
    assert!((preview.y - 130.0).abs() < 1e-3);

    // Verify apply_preview_transform_to_scene updates EvaluatedLayer::Shape live.
    let base_scene = eval_static_composition_pages(&project, "comp-shapes")
        .expect("eval pages")
        .remove(0);
    let scene = apply_preview_transform_to_scene(&base_scene, "layer-card", preview);
    match &scene.layers[0] {
        EvaluatedLayer::Shape(s) => {
            assert_eq!(s.layer_id, "layer-card");
            assert_eq!(s.transform, preview);
        }
        other => panic!("expected EvaluatedLayer::Shape, got {other:?}"),
    }

    let move_tx = match manip.pointer_up("Move shape".to_string()) {
        DragCommitOutcome::Commit { transaction, .. } => transaction,
        other => panic!("expected Commit from shape drag-move, got {other:?}"),
    };
    assert!(matches!(
        move_tx.commands.as_slice(),
        [ProtoCommand::TransformLayer { layer_id, .. }] if layer_id == "layer-card"
    ));

    // Corner-handle scaling on Shape layer emits a single TransformLayer Transaction.
    assert!(manip.begin_scale_handle_drag(
        &project,
        "comp-shapes",
        page,
        "layer-card",
        ScaleHandle::BottomRight,
        [190.0, 155.0],
    ));
    let scaled = manip
        .pointer_move([225.0, 177.5])
        .expect("live scale preview");
    assert!(scaled.scale_x > 1.0 && scaled.scale_y > 1.0);
    let scale_tx = match manip.pointer_up("Scale shape".to_string()) {
        DragCommitOutcome::Commit { transaction, .. } => transaction,
        other => panic!("expected Commit from shape scale, got {other:?}"),
    };
    assert!(matches!(
        scale_tx.commands.as_slice(),
        [ProtoCommand::TransformLayer { layer_id, .. }] if layer_id == "layer-card"
    ));
}

#[test]
fn inspector_shape_and_quick_insert_tx_builders_and_palette_items() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, project) = create_shape_ui_project(&tmp.path().join("inspector-shape-tx"));

    // 1. Inspector fill transaction builder (solid + gradient + adversarial NaN/invalid rejection).
    let solid_fill = ShapeFill::Solid(ColorRgba::from_u8(59, 130, 246, 255));
    let fill_tx = build_inspector_shape_fill_tx(
        "comp-shapes",
        "page-1",
        "layer-card",
        solid_fill.clone(),
        "Update shape fill".to_string(),
    )
    .expect("valid solid fill tx");
    assert!(matches!(
        fill_tx.commands.as_slice(),
        [ProtoCommand::UpdateShapeLayer {
            layer_id,
            fill: Some(f),
            ..
        }] if layer_id == "layer-card" && *f == solid_fill
    ));
    assert!(
        build_inspector_shape_fill_tx(
            "comp-shapes",
            "page-1",
            "layer-card",
            ShapeFill::Solid(ColorRgba {
                r: f32::NAN,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            }),
            "Invalid fill".to_string(),
        )
        .is_none()
    );

    // 2. Inspector stroke transaction builder (Set + Clear + adversarial negative width rejection).
    let set_stroke_tx = build_inspector_shape_stroke_tx(
        "comp-shapes",
        "page-1",
        "layer-card",
        ShapeStrokeUpdate::Set {
            stroke: ShapeStroke {
                color: ColorRgba::from_u8(255, 255, 255, 255),
                width: 4.0,
            },
        },
        "Update stroke".to_string(),
    )
    .expect("valid set stroke tx");
    assert!(matches!(
        set_stroke_tx.commands.as_slice(),
        [ProtoCommand::UpdateShapeLayer {
            stroke: Some(ShapeStrokeUpdate::Set { .. }),
            ..
        }]
    ));

    let clear_stroke_tx = build_inspector_shape_stroke_tx(
        "comp-shapes",
        "page-1",
        "layer-card",
        ShapeStrokeUpdate::Clear,
        "Clear stroke".to_string(),
    )
    .expect("valid clear stroke tx");
    assert!(matches!(
        clear_stroke_tx.commands.as_slice(),
        [ProtoCommand::UpdateShapeLayer {
            stroke: Some(ShapeStrokeUpdate::Clear),
            ..
        }]
    ));

    assert!(
        build_inspector_shape_stroke_tx(
            "comp-shapes",
            "page-1",
            "layer-card",
            ShapeStrokeUpdate::Set {
                stroke: ShapeStroke {
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    width: -2.0,
                },
            },
            "Negative stroke".to_string(),
        )
        .is_none()
    );

    // 3. Inspector corner_radius transaction builder.
    let radius_tx = build_inspector_shape_corner_radius_tx(
        "comp-shapes",
        "page-1",
        "layer-card",
        20.0,
        "Update corner radius".to_string(),
    )
    .expect("valid corner radius tx");
    assert!(matches!(
        radius_tx.commands.as_slice(),
        [ProtoCommand::UpdateShapeLayer {
            corner_radius: Some(r),
            ..
        }] if (*r - 20.0).abs() < 1e-4
    ));
    assert!(
        build_inspector_shape_corner_radius_tx(
            "comp-shapes",
            "page-1",
            "layer-card",
            -4.0,
            "Negative radius".to_string(),
        )
        .is_none()
    );
    assert!(
        build_inspector_shape_corner_radius_tx(
            "comp-shapes",
            "page-1",
            "layer-card",
            f32::NAN,
            "NaN radius".to_string(),
        )
        .is_none()
    );

    // 4. Quick Shape insert transaction builders for all 4 presets.
    for preset in [
        QuickShapePreset::Rect,
        QuickShapePreset::RoundedRect,
        QuickShapePreset::Ellipse,
        QuickShapePreset::Line,
    ] {
        let tx = build_insert_shape_layer_transaction(
            &project,
            "comp-shapes",
            "page-1",
            preset,
            format!("New {preset:?}"),
            "Insert shape".to_string(),
        )
        .unwrap_or_else(|e| panic!("insert preset {preset:?} failed: {e:?}"));
        assert!(matches!(
            tx.commands.as_slice(),
            [ProtoCommand::AddShapeLayer {
                composition_id,
                page_id,
                ..
            }] if composition_id == "comp-shapes" && page_id == "page-1"
        ));
    }

    // 5. Command Palette exposes all 4 localized Quick Shape insertion commands when a project is active.
    let catalog = I18nCatalog::bundled().expect("bundled catalog");
    let items = build_palette_items(&catalog, None, &[], Some(&canonical_dir));
    for (id, expected_preset) in [
        ("shape.insert.rect", QuickShapePreset::Rect),
        ("shape.insert.rounded_rect", QuickShapePreset::RoundedRect),
        ("shape.insert.ellipse", QuickShapePreset::Ellipse),
        ("shape.insert.line", QuickShapePreset::Line),
    ] {
        let item = items
            .iter()
            .find(|it| it.id == id)
            .unwrap_or_else(|| panic!("expected palette item `{id}` for quick shape insertion"));
        assert_eq!(
            item.action,
            PaletteAction::InsertShape {
                preset: expected_preset
            }
        );
        assert!(!item.title.is_empty() && item.title != id);
    }
}

#[test]
fn fluent_en_and_es_shape_keys_exist_and_localize_cleanly() {
    let mut catalog = I18nCatalog::bundled().expect("bundled catalog");
    let required_keys = [
        "layers-kind-shape",
        "layers-kind-shape-label",
        "inspector-shape-heading",
        "inspector-shape-fill-label",
        "inspector-shape-stroke-label",
        "inspector-shape-stroke-width-label",
        "inspector-shape-corner-radius-label",
        "inspector-tx-shape-fill",
        "inspector-tx-shape-stroke",
        "inspector-tx-shape-corner-radius",
        "cmd-shape-insert-rect-title",
        "cmd-shape-insert-rounded-rect-title",
        "cmd-shape-insert-ellipse-title",
        "cmd-shape-insert-line-title",
        "layers-toolbar-add-shape",
        "layers-tx-insert-shape",
    ];

    let mut en_values = Vec::with_capacity(required_keys.len());
    for key in required_keys {
        let val = catalog.lookup(key);
        assert!(
            !val.is_empty() && val != key,
            "missing English Fluent translation for `{key}`"
        );
        assert!(!val.contains('\u{2068}') && !val.contains('\u{2069}'));
        en_values.push((key, val));
    }

    catalog.set_locale("es").expect("switch to es");
    for (key, en_val) in en_values {
        let es_val = catalog.lookup(key);
        assert!(
            !es_val.is_empty() && es_val != key,
            "missing Spanish Fluent translation for `{key}`"
        );
        assert!(!es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'));
        assert_ne!(
            en_val, es_val,
            "Fluent key `{key}` must localize between en and es (both were `{en_val}`)"
        );
    }
}

#[test]
fn headless_zonda_ui_renders_shape_layers_with_zero_warnings() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("ShapesStage");
    let (canonical_proj, _) = create_shape_ui_project(&project_dir);

    let script_path = tmp.path().join("shape_ui_check.json");
    fs::write(
        &script_path,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.08, "type": "tap", "key": "resource-slot-layers", "hold": 0.02},
            {"t": 0.14, "type": "tap", "key": "layer-item-page-1-layer-card", "hold": 0.02},
            {"t": 0.18, "type": "tap", "key": "chat-tab-inspector", "hold": 0.02}
        ]"#,
    )
    .expect("write shape script");

    let snap_path = tmp.path().join("shapes_ui_en.png");
    let tree_path = tmp.path().join("shapes_ui_en.json");
    let out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            script_path.to_str().expect("script path"),
            "--snap",
            snap_path.to_str().expect("snap path"),
            "--tree",
            tree_path.to_str().expect("tree path"),
            "--fps",
            "120",
            "--at",
            "0.28",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            canonical_proj.to_str().expect("project"),
            "--deliverable",
            "deliv-shapes",
            "--layout",
            "editor-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run headless zonda-ui with shape layers");

    assert!(
        out.status.success(),
        "headless zonda-ui failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let tree: Value =
        serde_json::from_str(&fs::read_to_string(&tree_path).expect("read tree json"))
            .expect("parse tree json");
    assert_eq!(
        tree["warnings"],
        Value::Array(vec![]),
        "headless Shape UI tree must have zero warnings, got: {}",
        tree["warnings"]
    );

    // Shape layers appear in the Layer Tree and selecting one reveals the Shape Inspector section.
    for key in [
        "layer-item-page-1-layer-card",
        "layer-item-page-1-layer-dot",
        "layer-item-page-1-layer-rule",
        "inspector-layer-section",
        "inspector-shape-group",
        "canvas-gpu-viewport",
    ] {
        assert!(
            find_element(&tree, key).is_some(),
            "expected element key `{key}` in headless Shape UI tree"
        );
    }

    // Cropped GPU viewport region in --snap PNG must show non-blank Shape pixels (not just background).
    let snap = image::open(&snap_path).expect("open snap png");
    let logical_rect = element_rect(&tree, "canvas-gpu-viewport");
    let dev_slot_rect = [
        (logical_rect[0] as f32) * 2.0,
        (logical_rect[1] as f32) * 2.0,
        (logical_rect[2] as f32) * 2.0,
        (logical_rect[3] as f32) * 2.0,
    ];
    let fitted = fit_canvas_rect_in_slot(dev_slot_rect, 320, 240).expect("fit canvas rect");
    let fx = fitted[0].max(0.0) as u32;
    let fy = fitted[1].max(0.0) as u32;
    let fw = fitted[2] as u32;
    let fh = fitted[3] as u32;
    assert!(fw >= 64 && fh >= 48);

    let rgba = snap.to_rgba8();
    let mut non_bg_pixels = 0usize;
    for y in fy..(fy + fh).min(rgba.height()) {
        for x in fx..(fx + fw).min(rgba.width()) {
            let px = rgba.get_pixel(x, y);
            let dist = u16::from(px[0].abs_diff(20))
                + u16::from(px[1].abs_diff(24))
                + u16::from(px[2].abs_diff(34));
            if dist > 40 {
                non_bg_pixels += 1;
            }
        }
    }
    assert!(
        non_bg_pixels > 200,
        "live GPU viewport must render visible Shape pixels, found only {non_bg_pixels} non-background pixels"
    );

    shutdown_test_daemon(&runtime_dir);
}

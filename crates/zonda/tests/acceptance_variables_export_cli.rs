use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat, Layer,
    LayerKind, LayerProperty, PROJECT_FILE_NAME, Page, TextAlignment, TextStyle, Transform2D,
    Variable, VariableId, VariableValue, load_project_dir, save_project_dir,
};
use zonda_proto::{Command as ProtoCommand, Transaction};
use zonda_render::{RgbaImageBuffer, decode_png_bytes};

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn run_zonda(
    args: &[&str],
    runtime_dir: &Path,
    config_dir: &Path,
    projects_dir: &Path,
) -> Output {
    Command::new(zonda_bin())
        .args(args)
        .env("ZONDA_RUNTIME_DIR", runtime_dir)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .output()
        .expect("execute zonda binary")
}

/// Counts pixels where one primary RGB channel strongly dominates the others (for verifying rendered
/// bound text token colors cleanly independent of antialiasing coverage).
fn count_dominant_channel_pixels(img: &RgbaImageBuffer, channel: usize) -> usize {
    let mut count = 0usize;
    for px in img.pixels.as_chunks::<4>().0 {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        let is_match = match channel {
            0 => r >= 180 && g <= 80 && b <= 80,
            1 => g >= 180 && r <= 80 && b <= 80,
            2 => b >= 180 && r <= 80 && g <= 80,
            _ => false,
        };
        if is_match {
            count += 1;
        }
    }
    count
}

#[test]
fn cli_export_png_reflects_bound_color_variable_before_rebind_after_rebind_and_after_undo() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("variables-export-proj");
    let proj_str = project_dir.to_string_lossy().to_string();

    // 1. Create project and seed a composition with a bold text layer on a dark background.
    let new_out = run_zonda(
        &["project", "new", "A6 Variables Export", "--dir", &proj_str],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        new_out.status.success(),
        "project new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );

    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load project");
    project.compositions.insert(
        "comp-card".to_string(),
        Composition {
            id: "comp-card".to_string(),
            name: "Token Card".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Card".to_string(),
                    width: 320,
                    height: 160,
                    background: ColorRgba::from_u8(12, 14, 18, 255),
                    layers: vec![Layer {
                        id: "headline".to_string(),
                        name: "Headline".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 160.0,
                            y: 80.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "ZONDA".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 56.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(300.0),
                            },
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-card".to_string(),
        Deliverable {
            id: "deliv-card".to_string(),
            name: "Card PNG".to_string(),
            composition_id: "comp-card".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 160,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save seeded project");

    let red_id = VariableId::new("color.red").expect("id");
    let blue_id = VariableId::new("color.blue").expect("id");
    let green_id = VariableId::new("color.green").expect("id");

    // 2. Define color tokens and bind `headline` text color to `color.red` via `zonda tx apply`.
    let tx_define_bind = Transaction::new(
        "Define color tokens and bind headline to red",
        vec![
            ProtoCommand::DefineVariable {
                variable: Variable {
                    id: red_id.clone(),
                    name: Some("Red".to_string()),
                    value: VariableValue::Color(ColorRgba::from_u8(245, 20, 20, 255)),
                    ext: BTreeMap::new(),
                },
            },
            ProtoCommand::DefineVariable {
                variable: Variable {
                    id: blue_id.clone(),
                    name: Some("Blue".to_string()),
                    value: VariableValue::Color(ColorRgba::from_u8(20, 60, 245, 255)),
                    ext: BTreeMap::new(),
                },
            },
            ProtoCommand::DefineVariable {
                variable: Variable {
                    id: green_id.clone(),
                    name: Some("Green".to_string()),
                    value: VariableValue::Color(ColorRgba::from_u8(20, 235, 40, 255)),
                    ext: BTreeMap::new(),
                },
            },
            ProtoCommand::BindLayerVariable {
                composition_id: "comp-card".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "headline".to_string(),
                property: LayerProperty::TextColor,
                variable_id: Some(red_id.clone()),
            },
        ],
    )
    .expect("tx_define_bind");
    let tx1_json = tx_define_bind.to_json_pretty().expect("tx1 json");
    let apply1 = run_zonda(
        &["tx", "apply", "--project", &proj_str, "--inline", &tx1_json],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        apply1.status.success(),
        "tx1 apply failed: {}",
        String::from_utf8_lossy(&apply1.stderr)
    );

    // Export BEFORE rebind (red).
    let export_before = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-card",
            "--out",
            "before_rebind.png",
        ],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        export_before.status.success(),
        "export before rebind failed: {}",
        String::from_utf8_lossy(&export_before.stderr)
    );
    let img_before = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("before_rebind.png"))
            .expect("read before_rebind.png"),
    )
    .expect("decode before");

    let red_before = count_dominant_channel_pixels(&img_before, 0);
    let blue_before = count_dominant_channel_pixels(&img_before, 2);
    assert!(
        red_before > 100,
        "expected visible red glyph pixels before rebind, got {red_before}"
    );
    assert_eq!(
        blue_before, 0,
        "expected zero blue glyph pixels before rebind, got {blue_before}"
    );

    // 3. Rebind `headline` to `color.blue` via `zonda tx apply`, then export AFTER rebind (blue).
    let tx_rebind = Transaction::single(
        "Rebind headline to blue token",
        ProtoCommand::BindLayerVariable {
            composition_id: "comp-card".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "headline".to_string(),
            property: LayerProperty::TextColor,
            variable_id: Some(blue_id.clone()),
        },
    )
    .expect("tx_rebind");
    let tx2_json = tx_rebind.to_json_pretty().expect("tx2 json");
    let apply2 = run_zonda(
        &["tx", "apply", "--project", &proj_str, "--inline", &tx2_json],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        apply2.status.success(),
        "tx2 apply failed: {}",
        String::from_utf8_lossy(&apply2.stderr)
    );

    let export_after = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-card",
            "--out",
            "after_rebind.png",
        ],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        export_after.status.success(),
        "export after rebind failed: {}",
        String::from_utf8_lossy(&export_after.stderr)
    );
    let img_after = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("after_rebind.png"))
            .expect("read after_rebind.png"),
    )
    .expect("decode after");

    let red_after = count_dominant_channel_pixels(&img_after, 0);
    let blue_after = count_dominant_channel_pixels(&img_after, 2);
    assert_eq!(
        red_after, 0,
        "expected zero red glyph pixels after rebind to blue, got {red_after}"
    );
    assert!(
        blue_after > 100,
        "expected visible blue glyph pixels after rebind, got {blue_after}"
    );
    assert_ne!(img_before.pixels, img_after.pixels);

    // 4. Update `color.blue` in place via `SetVariable` to green, export, verify green pixels, then undo twice.
    let tx_set_green = Transaction::single(
        "Set blue token to green",
        ProtoCommand::SetVariable {
            variable_id: blue_id,
            value: VariableValue::Color(ColorRgba::from_u8(20, 235, 40, 255)),
            ext: None,
        },
    )
    .expect("tx_set_green");
    let tx3_json = tx_set_green.to_json_pretty().expect("tx3 json");
    let apply3 = run_zonda(
        &["tx", "apply", "--project", &proj_str, "--inline", &tx3_json],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        apply3.status.success(),
        "tx3 apply failed: {}",
        String::from_utf8_lossy(&apply3.stderr)
    );

    let export_green = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-card",
            "--out",
            "after_set_green.png",
        ],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(export_green.status.success());
    let img_green = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("after_set_green.png"))
            .expect("read after_set_green.png"),
    )
    .expect("decode green");
    assert!(
        count_dominant_channel_pixels(&img_green, 1) > 100,
        "expected green glyph pixels after SetVariable"
    );

    // Undo SetVariable -> reverts to blue (exact pixel match with after_rebind.png).
    let undo_set = run_zonda(
        &["undo", "--project", &proj_str],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(undo_set.status.success());

    // Undo rebind -> reverts to red (exact pixel match with before_rebind.png).
    let undo_rebind = run_zonda(
        &["undo", "--project", &proj_str],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(undo_rebind.status.success());

    let export_after_undo = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-card",
            "--out",
            "after_undo.png",
        ],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(export_after_undo.status.success());
    let img_after_undo = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("after_undo.png"))
            .expect("read after_undo.png"),
    )
    .expect("decode after_undo");
    assert_eq!(
        img_after_undo.pixels, img_before.pixels,
        "export after undo must match pre-rebind PNG pixel-for-pixel"
    );

    // 5. Redo rebind -> reverts to blue (exact pixel match with after_rebind.png).
    let redo_rebind = run_zonda(
        &["redo", "--project", &proj_str],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(redo_rebind.status.success());

    let export_after_redo = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-card",
            "--out",
            "after_redo.png",
        ],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(export_after_redo.status.success());
    let img_after_redo = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("after_redo.png"))
            .expect("read after_redo.png"),
    )
    .expect("decode after_redo");
    assert_eq!(
        img_after_redo.pixels, img_after.pixels,
        "export after redo must match post-rebind PNG pixel-for-pixel"
    );

    // 6. Adversarial CLI test: undefined VariableId fails non-zero with zero mutation to zonda.json.
    let json_before_invalid =
        fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("read zonda.json before invalid");
    let invalid_tx = Transaction::single(
        "Bind undefined variable",
        ProtoCommand::BindLayerVariable {
            composition_id: "comp-card".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "headline".to_string(),
            property: LayerProperty::TextColor,
            variable_id: Some(VariableId::new("color.nonexistent").expect("id")),
        },
    )
    .expect("invalid_tx");
    let invalid_json = invalid_tx.to_json_pretty().expect("invalid json");
    let bad_apply = run_zonda(
        &[
            "tx",
            "apply",
            "--project",
            &proj_str,
            "--inline",
            &invalid_json,
        ],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        !bad_apply.status.success(),
        "binding undefined VariableId via CLI must fail"
    );
    let json_after_invalid =
        fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("read zonda.json after invalid");
    assert_eq!(
        json_before_invalid, json_after_invalid,
        "failed CLI variable transaction must leave zonda.json byte-identical"
    );

    // Cleanly stop the spawned test daemon.
    let _ = run_zonda(
        &["daemon", "stop"],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
}

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind, Page,
    Transform2D, import_image_copy, init_project_in_dir, save_project_dir,
};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zonda_ui::canvas_transform::{
    CanvasViewportTransform, SELECTION_BOUNDS_KEY, SELECTION_READOUT_KEY,
};
use zonda_ui::safe_zones::SAFE_ZONE_TOGGLE_BTN_KEY;

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_zondad_bin() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }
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
    let candidate = target_profile.join("zondad");
    if candidate.is_file() {
        return candidate;
    }
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
        .current_dir(repo_root());
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build zondad");
    assert!(
        out.status.success(),
        "building zondad failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    candidate
}

fn make_solid_png_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for chunk in pixels.as_chunks_mut::<4>().0 {
        *chunk = rgba;
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("solid buffer");
    encode_png_bytes(&buf).expect("encode solid png")
}

fn element_rect(tree: &Value, key: &str) -> [f64; 4] {
    let el = tree["elements"]
        .as_array()
        .expect("elements array")
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
        .unwrap_or_else(|| panic!("missing element `{key}` in tree"));
    let r = el["rect"].as_array().expect("rect array");
    [
        r[0].as_f64().expect("x"),
        r[1].as_f64().expect("y"),
        r[2].as_f64().expect("w"),
        r[3].as_f64().expect("h"),
    ]
}

#[test]
fn safe_zone_overlay_and_selected_layer_readout_do_not_overlap() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_zondad_bin();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("SafeZoneSelectionStage");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Safe Zone Selection", "2026-12-16T00:00:00Z")
            .expect("init project");
    let hero_src = scratch_dir.join("hero.png");
    fs::write(&hero_src, make_solid_png_bytes(100, 80, [245, 158, 11, 255]))
        .expect("write hero png");
    let media_hero =
        import_image_copy(&canonical_dir, &hero_src, "media-hero", None).expect("import hero");
    project.media.insert(media_hero.id.clone(), media_hero);

    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(24, 36, 54, 255),
                    layers: vec![Layer {
                        id: "layer-hero".to_string(),
                        name: "Hero Graphic".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 160.0,
                            y: 120.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-hero".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-1".to_string(),
        Deliverable {
            id: "deliv-1".to_string(),
            name: "Poster".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save project");
    let canonical_proj = fs::canonicalize(&project_dir).expect("canonical project");

    let run_ui = |script: Option<&Path>, tree: &Path, at: &str| {
        let mut cmd = Command::new(&ui_bin);
        cmd.env("ZONDA_DAEMON_BIN", &zondad_bin);
        if let Some(s) = script {
            cmd.args(["--script", s.to_str().expect("script path")]);
        }
        cmd.args([
            "--tree",
            tree.to_str().expect("tree path"),
            "--fps",
            "120",
            "--at",
            at,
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
            "--layout",
            "editor-first",
            "--locale",
            "en",
        ]);
        let out = cmd.output().expect("execute headless zonda-ui");
        assert!(
            out.status.success(),
            "headless zonda-ui failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: Value =
            serde_json::from_str(&fs::read_to_string(tree).expect("read tree")).expect("json");
        assert_eq!(parsed["warnings"], Value::Array(vec![]));
        parsed
    };

    let base_tree = run_ui(None, &tmp.path().join("base.json"), "0.20");
    let vp_rect = element_rect(&base_tree, "canvas-gpu-viewport");
    let vp_xform = CanvasViewportTransform::new(
        [
            vp_rect[0] as f32,
            vp_rect[1] as f32,
            vp_rect[2] as f32,
            vp_rect[3] as f32,
        ],
        320,
        240,
        1.0,
        [0.0, 0.0],
        [0.0, 0.0],
        2.0,
    )
    .expect("vp transform");
    let hero_pt = vp_xform
        .canvas_to_viewport([160.0, 120.0])
        .expect("hero pt");

    let script = tmp.path().join("safe_zones_and_select.json");
    fs::write(
        &script,
        serde_json::json!([
            {"t": 0.05, "type": "tap", "key": SAFE_ZONE_TOGGLE_BTN_KEY, "hold": 0.02},
            {"t": 0.14, "type": "tap", "x": hero_pt[0], "y": hero_pt[1], "hold": 0.02}
        ])
        .to_string(),
    )
    .expect("write script");

    let both_tree = run_ui(Some(&script), &tmp.path().join("both.json"), "0.28");
    let safe_zone_rect = element_rect(&both_tree, "canvas-safe-zone-overlay");
    let readout_rect = element_rect(&both_tree, SELECTION_READOUT_KEY);
    let bounds_rect = element_rect(&both_tree, SELECTION_BOUNDS_KEY);

    assert!(bounds_rect[2] > 20.0 && bounds_rect[3] > 20.0);
    assert!(
        readout_rect[1] >= safe_zone_rect[1] + safe_zone_rect[3] - 1.0,
        "selection readout {readout_rect:?} should sit cleanly below safe-zone badge {safe_zone_rect:?}"
    );

    // Shutdown daemon cleanly
    let pid_file = runtime_dir.join("zondad.pid");
    if let Ok(raw) = fs::read_to_string(&pid_file)
        && let Ok(pid) = raw.trim().parse::<i32>()
    {
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }
}

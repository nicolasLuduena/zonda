use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat,
    INTERNALS_DIR_NAME, Layer, LayerKind, PROJECT_FILE_NAME, Page, Transform2D, load_project_dir,
    save_project_dir,
};
use zonda_engine::UNDO_HISTORY_FILE_NAME;
use zonda_proto::{Command as ProtoCommand, Transaction};
use zonda_render::decode_png_bytes;

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn run_zonda(args: &[&str], config_dir: &Path, projects_dir: &Path) -> Output {
    Command::new(zonda_bin())
        .args(args)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .env("ZONDA_RUNTIME_DIR", config_dir.join("runtime"))
        .output()
        .expect("execute zonda binary")
}

fn export_and_decode(
    proj_str: &str,
    canonical_dir: &Path,
    out_name: &str,
    config_dir: &Path,
    projects_dir: &Path,
) -> Vec<u8> {
    let out = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            proj_str,
            "--deliverable",
            "deliv-main",
            "--out",
            out_name,
        ],
        config_dir,
        projects_dir,
    );
    assert!(
        out.status.success(),
        "zonda export --png failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let png_bytes =
        fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join(out_name)).expect("read exported png");
    decode_png_bytes(&png_bytes).expect("decode png").pixels
}

#[test]
fn cli_tx_undo_redo_and_export_png_roundtrip_matches_exact_pixels() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("cli-undo-redo");
    let proj_str = project_dir.to_string_lossy().to_string();

    // 1. Create project and import sample image.
    let new_out = run_zonda(
        &["project", "new", "CLI Undo Redo", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(new_out.status.success());

    let fixture_str = fixture_quad_path().to_string_lossy().to_string();
    let import_out = run_zonda(
        &[
            "import",
            &fixture_str,
            "--project",
            &proj_str,
            "--id",
            "media-quad",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(import_out.status.success());

    // Seed initial 1-page static Composition + Deliverable.
    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load project");
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(20, 20, 40, 255),
                    layers: vec![Layer {
                        id: "layer-quad".to_string(),
                        name: "Quad".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 32.0,
                            y: 48.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-quad".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Poster PNG".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save seeded project");

    // Export S0 baseline PNG.
    let pixels_s0 = export_and_decode(&proj_str, &canonical_dir, "s0.png", &config_dir, &projects_dir);

    // 2. Apply single-command Transaction (transform layer-quad to the right and rotate).
    let tx1 = Transaction::single(
        "Transform quad",
        ProtoCommand::TransformLayer {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-quad".to_string(),
            transform: Transform2D {
                x: 96.0,
                y: 48.0,
                scale_x: 1.5,
                scale_y: 1.5,
                rotation_deg: 90.0,
            },
        },
    )
    .expect("tx1");
    let tx1_json = tx1.to_json_pretty().expect("serialize tx1");
    let tx1_out = run_zonda(
        &["tx", "apply", "--project", &proj_str, "--inline", &tx1_json],
        &config_dir,
        &projects_dir,
    );
    assert!(
        tx1_out.status.success(),
        "tx1 apply failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&tx1_out.stdout),
        String::from_utf8_lossy(&tx1_out.stderr)
    );
    let pixels_s1 = export_and_decode(&proj_str, &canonical_dir, "s1.png", &config_dir, &projects_dir);
    assert_ne!(pixels_s1, pixels_s0, "tx1 must change rendered PNG");

    // 3. Apply multi-command Transaction from a JSON file (add second layer, reorder, hide first, rename deliverable).
    let tx2 = Transaction::new(
        "Swap visible layers",
        vec![
            ProtoCommand::AddLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer: Layer {
                    id: "layer-second".to_string(),
                    name: "Second Quad".to_string(),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D {
                        x: 64.0,
                        y: 48.0,
                        scale_x: 2.0,
                        scale_y: 1.0,
                        rotation_deg: 180.0,
                    },
                    content: LayerKind::Image {
                        media_id: "media-quad".to_string(),
                    },
                },
                index: None,
            },
            ProtoCommand::ReorderLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-second".to_string(),
                to_index: 0,
            },
            ProtoCommand::SetLayerVisibility {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-quad".to_string(),
                visible: false,
            },
            ProtoCommand::RenameDeliverable {
                deliverable_id: "deliv-main".to_string(),
                name: "Poster V2".to_string(),
            },
        ],
    )
    .expect("tx2");
    let tx2_file = tmp.path().join("tx2.json");
    fs::write(&tx2_file, tx2.to_json_pretty().expect("serialize tx2")).expect("write tx2 file");
    let tx2_file_str = tx2_file.to_string_lossy().to_string();
    let tx2_out = run_zonda(
        &["tx", "apply", "--project", &proj_str, "--file", &tx2_file_str],
        &config_dir,
        &projects_dir,
    );
    assert!(
        tx2_out.status.success(),
        "tx2 apply failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&tx2_out.stdout),
        String::from_utf8_lossy(&tx2_out.stderr)
    );
    let pixels_s2 = export_and_decode(&proj_str, &canonical_dir, "s2.png", &config_dir, &projects_dir);
    assert_ne!(pixels_s2, pixels_s1, "tx2 must change rendered PNG");

    // 4. Invalid multi-command tx leaves zonda.json and history byte-identical.
    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let history_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(UNDO_HISTORY_FILE_NAME);
    let pre_doc = fs::read(&doc_path).expect("read pre doc");
    let pre_hist = fs::read(&history_path).expect("read pre hist");

    let bad_tx = Transaction::new(
        "Atomic fail",
        vec![
            ProtoCommand::RenameDeliverable {
                deliverable_id: "deliv-main".to_string(),
                name: "Never Saved".to_string(),
            },
            ProtoCommand::ReorderLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-second".to_string(),
                to_index: 50,
            },
        ],
    )
    .expect("bad tx");
    let bad_json = bad_tx.to_json_pretty().expect("serialize bad tx");
    let bad_out = run_zonda(
        &["tx", "apply", "--project", &proj_str, "--inline", &bad_json],
        &config_dir,
        &projects_dir,
    );
    assert!(!bad_out.status.success(), "invalid tx must fail");
    assert!(
        !String::from_utf8_lossy(&bad_out.stderr).contains("panicked at"),
        "invalid tx must not panic"
    );
    assert_eq!(fs::read(&doc_path).expect("doc intact"), pre_doc);
    assert_eq!(fs::read(&history_path).expect("hist intact"), pre_hist);

    // 5. Undo TX 2 -> PNG matches S1 pixel-for-pixel.
    let undo1 = run_zonda(&["undo", "--project", &proj_str], &config_dir, &projects_dir);
    assert!(
        undo1.status.success(),
        "undo1 failed: {}",
        String::from_utf8_lossy(&undo1.stderr)
    );
    let pixels_after_undo1 =
        export_and_decode(&proj_str, &canonical_dir, "undo1.png", &config_dir, &projects_dir);
    assert_eq!(
        pixels_after_undo1, pixels_s1,
        "PNG after undoing tx2 must match S1 pixel-for-pixel"
    );

    // 6. Undo TX 1 -> PNG matches S0 pixel-for-pixel.
    let undo2 = run_zonda(&["undo", "--project", &proj_str], &config_dir, &projects_dir);
    assert!(
        undo2.status.success(),
        "undo2 failed: {}",
        String::from_utf8_lossy(&undo2.stderr)
    );
    let pixels_after_undo2 =
        export_and_decode(&proj_str, &canonical_dir, "undo2.png", &config_dir, &projects_dir);
    assert_eq!(
        pixels_after_undo2, pixels_s0,
        "PNG after undoing tx1 must match S0 pixel-for-pixel"
    );

    // 7. Redo TX 1 -> PNG matches S1 pixel-for-pixel.
    let redo1 = run_zonda(&["redo", "--project", &proj_str], &config_dir, &projects_dir);
    assert!(
        redo1.status.success(),
        "redo1 failed: {}",
        String::from_utf8_lossy(&redo1.stderr)
    );
    let pixels_after_redo1 =
        export_and_decode(&proj_str, &canonical_dir, "redo1.png", &config_dir, &projects_dir);
    assert_eq!(
        pixels_after_redo1, pixels_s1,
        "PNG after redoing tx1 must match S1 pixel-for-pixel"
    );

    // 8. Redo TX 2 -> PNG matches S2 pixel-for-pixel.
    let redo2 = run_zonda(&["redo", "--project", &proj_str], &config_dir, &projects_dir);
    assert!(
        redo2.status.success(),
        "redo2 failed: {}",
        String::from_utf8_lossy(&redo2.stderr)
    );
    let pixels_after_redo2 =
        export_and_decode(&proj_str, &canonical_dir, "redo2.png", &config_dir, &projects_dir);
    assert_eq!(
        pixels_after_redo2, pixels_s2,
        "PNG after redoing tx2 must match S2 pixel-for-pixel"
    );
}

#[test]
fn cli_undo_redo_and_tx_reject_empty_history_traversal_and_oversized_payload_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("cli-adversarial");
    let proj_str = project_dir.to_string_lossy().to_string();

    let new_out = run_zonda(
        &["project", "new", "Adversarial CLI", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(new_out.status.success());

    let assert_clean_failure = |out: &Output, label: &str| {
        assert!(!out.status.success(), "{label} must fail");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("panicked at"), "{label} panicked:\n{stderr}");
        assert!(!stderr.trim().is_empty(), "{label} printed empty stderr");
    };

    // Empty undo/redo history fails cleanly.
    assert_clean_failure(
        &run_zonda(&["undo", "--project", &proj_str], &config_dir, &projects_dir),
        "empty undo",
    );
    assert_clean_failure(
        &run_zonda(&["redo", "--project", &proj_str], &config_dir, &projects_dir),
        "empty redo",
    );

    // Traversal in --file fails cleanly.
    let bad_file = tmp.path().join("sub").join("..").join("tx.json");
    let bad_file_str = bad_file.to_string_lossy().to_string();
    assert_clean_failure(
        &run_zonda(
            &["tx", "apply", "--project", &proj_str, "--file", &bad_file_str],
            &config_dir,
            &projects_dir,
        ),
        "traversal tx file",
    );

    // Deeply nested untrusted payload fails cleanly without panicking.
    let deep_file = tmp.path().join("deep.json");
    let mut deep = Vec::with_capacity(20_000);
    deep.extend(std::iter::repeat_n(b'[', 10_000));
    deep.extend(std::iter::repeat_n(b']', 10_000));
    fs::write(&deep_file, &deep).expect("write deep tx");
    let deep_str = deep_file.to_string_lossy().to_string();
    assert_clean_failure(
        &run_zonda(
            &["tx", "apply", "--project", &proj_str, "--file", &deep_str],
            &config_dir,
            &projects_dir,
        ),
        "deeply nested tx file",
    );
}

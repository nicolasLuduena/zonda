use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat,
    INTERNALS_DIR_NAME, Layer, LayerKind, PROJECT_FILE_NAME, Page, Transform2D, load_project_dir,
    save_project_dir, sha256_file,
};
use zonda_engine::{HISTORY_DB_FILE_NAME, SnapshotKind, SnapshotMetadata};
use zonda_proto::{Command as ProtoCommand, DiffKind, DocumentDiff, Transaction};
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
fn cli_snapshot_create_ls_restore_and_undo_redo_roundtrip_across_processes() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("cli-snapshots");
    let proj_str = project_dir.to_string_lossy().to_string();

    let source_dir = tmp.path().join("source");
    fs::create_dir_all(&source_dir).expect("create source dir");
    let source_img = source_dir.join("quad.png");
    fs::copy(fixture_quad_path(), &source_img).expect("copy fixture");
    let source_str = source_img.to_string_lossy().to_string();

    // 1. Create project and import sample image.
    let new_out = run_zonda(
        &["project", "new", "CLI Snapshots", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(new_out.status.success());

    let import_out = run_zonda(
        &[
            "import",
            &source_str,
            "--project",
            &proj_str,
            "--id",
            "media-quad",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(import_out.status.success());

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

    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let asset_path = canonical_dir.join("assets").join("quad.png");
    let initial_asset_sha = sha256_file(&asset_path).expect("asset sha");
    let initial_asset_mtime = fs::metadata(&asset_path)
        .expect("asset meta")
        .modified()
        .expect("asset mtime");
    let initial_source_sha = sha256_file(&source_img).expect("source sha");
    let initial_source_mtime = fs::metadata(&source_img)
        .expect("source meta")
        .modified()
        .expect("source mtime");

    let s0_bytes = fs::read(&doc_path).expect("s0 zonda.json");
    let pixels_s0 = export_and_decode(&proj_str, &canonical_dir, "s0.png", &config_dir, &projects_dir);

    // 2. Create named checkpoint via `zonda snapshot create <label>`.
    let create_named = run_zonda(
        &[
            "snapshot",
            "create",
            "Before color pass",
            "--project",
            &proj_str,
            "--json",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        create_named.status.success(),
        "snapshot create named failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&create_named.stdout),
        String::from_utf8_lossy(&create_named.stderr)
    );
    let snap0: SnapshotMetadata =
        serde_json::from_slice(&create_named.stdout).expect("parse SnapshotMetadata JSON");
    assert_eq!(snap0.label, "Before color pass");
    assert_eq!(snap0.kind, SnapshotKind::Named);
    assert_eq!(snap0.revision, 0);

    // 3. Apply Transaction mutating the layer and deliverable.
    let tx1 = Transaction::new(
        "Move quad right",
        vec![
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
            ProtoCommand::RenameDeliverable {
                deliverable_id: "deliv-main".to_string(),
                name: "Poster Mutated".to_string(),
            },
        ],
    )
    .expect("tx1");
    let tx1_json = tx1.to_json_pretty().expect("serialize tx1");
    let tx1_out = run_zonda(
        &["tx", "apply", "--project", &proj_str, "--inline", &tx1_json],
        &config_dir,
        &projects_dir,
    );
    assert!(tx1_out.status.success());

    let s1_bytes = fs::read(&doc_path).expect("s1 zonda.json");
    assert_ne!(s1_bytes, s0_bytes);
    let pixels_s1 = export_and_decode(&proj_str, &canonical_dir, "s1.png", &config_dir, &projects_dir);
    assert_ne!(pixels_s1, pixels_s0);

    // 4. Create auto-labeled checkpoint via `zonda snapshot create --auto`.
    let create_auto = run_zonda(
        &["snapshot", "create", "--auto", "--project", &proj_str, "--json"],
        &config_dir,
        &projects_dir,
    );
    assert!(
        create_auto.status.success(),
        "snapshot create --auto failed:\n{}",
        String::from_utf8_lossy(&create_auto.stderr)
    );
    let snap1: SnapshotMetadata =
        serde_json::from_slice(&create_auto.stdout).expect("parse auto SnapshotMetadata JSON");
    assert_eq!(snap1.kind, SnapshotKind::Auto);
    assert_eq!(snap1.revision, 1);

    // 5. List snapshots across separate process via `zonda snapshot ls` (text and --json).
    let ls_text = run_zonda(
        &["snapshot", "ls", "--project", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(ls_text.status.success());
    let ls_stdout = String::from_utf8_lossy(&ls_text.stdout);
    assert!(ls_stdout.contains(&snap0.snapshot_id));
    assert!(ls_stdout.contains("Before color pass"));
    assert!(ls_stdout.contains(&snap1.snapshot_id));

    let ls_json = run_zonda(
        &["snapshot", "ls", "--project", &proj_str, "--json"],
        &config_dir,
        &projects_dir,
    );
    assert!(ls_json.status.success());
    let listed: Vec<SnapshotMetadata> =
        serde_json::from_slice(&ls_json.stdout).expect("parse snapshot ls JSON");
    assert_eq!(listed, vec![snap1.clone(), snap0.clone()]);

    // Wait briefly so any unintended media file write would alter mtime.
    std::thread::sleep(Duration::from_millis(20));

    // 6. Restore snap0 via `zonda snapshot restore <id>`.
    let restore_out = run_zonda(
        &[
            "snapshot",
            "restore",
            &snap0.snapshot_id,
            "--project",
            &proj_str,
            "--json",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        restore_out.status.success(),
        "snapshot restore failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&restore_out.stdout),
        String::from_utf8_lossy(&restore_out.stderr)
    );
    let restore_diff =
        DocumentDiff::from_json_bytes(&restore_out.stdout).expect("parse restore DocumentDiff");
    assert_eq!(restore_diff.base_revision, 1);
    assert_eq!(restore_diff.revision, 2);
    assert_eq!(restore_diff.kind, DiffKind::Commit);
    assert_eq!(fs::read(&doc_path).expect("restored zonda.json"), s0_bytes);

    let pixels_restored = export_and_decode(
        &proj_str,
        &canonical_dir,
        "restored.png",
        &config_dir,
        &projects_dir,
    );
    assert_eq!(
        pixels_restored, pixels_s0,
        "restored snapshot must render pixel-for-pixel identical to S0"
    );

    // 7. Undo the restore -> back to S1; Redo -> back to S0.
    let undo_out = run_zonda(&["undo", "--project", &proj_str], &config_dir, &projects_dir);
    assert!(undo_out.status.success());
    assert_eq!(fs::read(&doc_path).expect("undone zonda.json"), s1_bytes);
    let pixels_undone = export_and_decode(
        &proj_str,
        &canonical_dir,
        "undone.png",
        &config_dir,
        &projects_dir,
    );
    assert_eq!(pixels_undone, pixels_s1);

    let redo_out = run_zonda(&["redo", "--project", &proj_str], &config_dir, &projects_dir);
    assert!(redo_out.status.success());
    assert_eq!(fs::read(&doc_path).expect("redone zonda.json"), s0_bytes);

    // 8. Media files in assets/ and external source remain untouched.
    assert_eq!(sha256_file(&asset_path).expect("asset sha"), initial_asset_sha);
    assert_eq!(
        fs::metadata(&asset_path)
            .expect("asset meta")
            .modified()
            .expect("asset mtime"),
        initial_asset_mtime
    );
    assert_eq!(sha256_file(&source_img).expect("source sha"), initial_source_sha);
    assert_eq!(
        fs::metadata(&source_img)
            .expect("source meta")
            .modified()
            .expect("source mtime"),
        initial_source_mtime
    );
}

#[test]
fn cli_snapshot_rejects_missing_corrupt_and_traversal_inputs_without_mutating_project() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("cli-snap-adversarial");
    let proj_str = project_dir.to_string_lossy().to_string();

    let new_out = run_zonda(
        &["project", "new", "Adversarial Snap", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(new_out.status.success());

    let (canonical_dir, _) = load_project_dir(&project_dir).expect("load project");
    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let db_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(HISTORY_DB_FILE_NAME);
    let pre_doc = fs::read(&doc_path).expect("read initial zonda.json");

    let assert_clean_failure = |out: &Output, label: &str| {
        assert!(!out.status.success(), "{label} must fail");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("panicked at"), "{label} panicked:\n{stderr}");
        assert!(!stderr.trim().is_empty(), "{label} printed empty stderr");
        assert_eq!(
            fs::read(&doc_path).expect("zonda.json intact"),
            pre_doc,
            "{label} must not mutate zonda.json"
        );
    };

    // Missing snapshot ID fails cleanly before history.db exists.
    assert_clean_failure(
        &run_zonda(
            &["snapshot", "restore", "snap-999999", "--project", &proj_str],
            &config_dir,
            &projects_dir,
        ),
        "restore missing snapshot",
    );

    // Traversal snapshot ID fails cleanly.
    assert_clean_failure(
        &run_zonda(
            &["snapshot", "restore", "../escape", "--project", &proj_str],
            &config_dir,
            &projects_dir,
        ),
        "restore traversal snapshot id",
    );

    // Blank label fails cleanly.
    assert_clean_failure(
        &run_zonda(
            &["snapshot", "create", "   ", "--project", &proj_str],
            &config_dir,
            &projects_dir,
        ),
        "create blank label",
    );

    // Corrupt .zonda/history.db fails cleanly on ls and restore.
    fs::write(&db_path, b"corrupt sqlite bytes").expect("write corrupt db");
    assert_clean_failure(
        &run_zonda(
            &["snapshot", "ls", "--project", &proj_str],
            &config_dir,
            &projects_dir,
        ),
        "ls corrupt history.db",
    );
    assert_clean_failure(
        &run_zonda(
            &["snapshot", "restore", "snap-000001", "--project", &proj_str],
            &config_dir,
            &projects_dir,
        ),
        "restore corrupt history.db",
    );
}

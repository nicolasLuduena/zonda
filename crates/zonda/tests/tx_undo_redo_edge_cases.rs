use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Page, load_project_dir,
    save_project_dir,
};
use zonda_proto::{
    Command as ProtoCommand, DEFAULT_MAX_PROTO_JSON_BYTES, DiffKind, DocumentDiff, Transaction,
};

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn run_zonda(args: &[&str], config_dir: &Path, projects_dir: &Path) -> Output {
    Command::new(zonda_bin())
        .args(args)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_RUNTIME_DIR", config_dir.join("runtime"))
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .output()
        .expect("execute zonda binary")
}

#[test]
fn cli_tx_undo_redo_json_output_parses_as_monotonic_document_diffs() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("json-diffs");
    let proj_str = project_dir.to_string_lossy().to_string();

    assert!(
        run_zonda(
            &["project", "new", "JSON Diffs", "--dir", &proj_str],
            &config_dir,
            &projects_dir,
        )
        .status
        .success()
    );

    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load");
    project.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![],
                }],
            },
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save");

    let tx = Transaction::single(
        "Create deliverable",
        ProtoCommand::CreateDeliverable {
            deliverable: Deliverable {
                id: "d1".to_string(),
                name: "Poster".to_string(),
                composition_id: "c1".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 64,
                copy_docs: Vec::new(),
            },
        },
    )
    .expect("tx");
    let tx_json = tx.to_json_pretty().expect("serialize");

    let apply_out = run_zonda(
        &[
            "tx",
            "apply",
            "--project",
            &proj_str,
            "--inline",
            &tx_json,
            "--json",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(apply_out.status.success());
    let commit_diff = DocumentDiff::from_json_bytes(&apply_out.stdout).expect("parse commit diff");
    assert_eq!(
        (commit_diff.base_revision, commit_diff.revision, commit_diff.kind),
        (0, 1, DiffKind::Commit)
    );

    let undo_out = run_zonda(
        &["undo", "--project", &proj_str, "--json"],
        &config_dir,
        &projects_dir,
    );
    assert!(undo_out.status.success());
    let undo_diff = DocumentDiff::from_json_bytes(&undo_out.stdout).expect("parse undo diff");
    assert_eq!(
        (undo_diff.base_revision, undo_diff.revision, undo_diff.kind),
        (1, 2, DiffKind::Undo)
    );

    let redo_out = run_zonda(
        &["redo", "--project", &proj_str, "--json"],
        &config_dir,
        &projects_dir,
    );
    assert!(redo_out.status.success());
    let redo_diff = DocumentDiff::from_json_bytes(&redo_out.stdout).expect("parse redo diff");
    assert_eq!(
        (redo_diff.base_revision, redo_diff.revision, redo_diff.kind),
        (2, 3, DiffKind::Redo)
    );

    // Oversized transaction file fails cleanly without panicking.
    let huge_tx = tmp.path().join("huge_tx.json");
    let huge_file = fs::File::create(&huge_tx).expect("create huge tx");
    huge_file
        .set_len((DEFAULT_MAX_PROTO_JSON_BYTES + 1) as u64)
        .expect("set_len");
    let huge_str = huge_tx.to_string_lossy().to_string();
    let huge_out = run_zonda(
        &["tx", "apply", "--project", &proj_str, "--file", &huge_str],
        &config_dir,
        &projects_dir,
    );
    assert!(!huge_out.status.success());
    assert!(!String::from_utf8_lossy(&huge_out.stderr).contains("panicked at"));

    // Passing a directory as --file fails cleanly without panicking.
    let dir_str = tmp.path().to_string_lossy().to_string();
    let dir_out = run_zonda(
        &["tx", "apply", "--project", &proj_str, "--file", &dir_str],
        &config_dir,
        &projects_dir,
    );
    assert!(!dir_out.status.success());
    assert!(!String::from_utf8_lossy(&dir_out.stderr).contains("panicked at"));
}

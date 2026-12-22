//! `zonda import` says when text will not use the font it just imported, and when other text changes.

use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use zonda_doc::init_project_in_dir;

/// Imports a fixture font as `id` and returns what the command printed on stdout and stderr.
fn import(tmp: &TempDir, project: &Path, font: &str, id: &str) -> (String, String) {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/fonts");
    let source = std::fs::canonicalize(fixtures.join(font)).expect("fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_zonda"))
        .arg("import")
        .arg(source)
        .arg("--project")
        .arg(project)
        .args(["--id", id])
        .env("ZONDA_CONFIG_DIR", tmp.path().join("config"))
        .env("ZONDA_RUNTIME_DIR", tmp.path().join("runtime"))
        .output()
        .expect("run zonda");
    assert!(output.status.success(), "{output:?}");
    (
        String::from_utf8(output.stdout).expect("stdout"),
        String::from_utf8(output.stderr).expect("stderr"),
    )
}

fn new_project(tmp: &TempDir) -> PathBuf {
    init_project_in_dir(&tmp.path().join("Fonts"), "Fonts", "2026-12-21T10:00:00Z")
        .expect("init project")
        .0
}

#[test]
fn importing_a_font_that_changes_other_text_prints_a_warning() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = new_project(&tmp);
    let (_, stderr) = import(&tmp, &dir, "zonda-fixture-block.ttf", "z-older");
    assert!(!stderr.contains("warning"), "{stderr}");

    // The same family and style again. The lowest media id wins.
    let (_, stderr) = import(&tmp, &dir, "zonda-fixture-block-alt.ttf", "a-newer");
    assert!(
        stderr.contains("changes the font of text that used `z-older`"),
        "{stderr}"
    );
}

#[test]
fn importing_a_font_that_another_one_hides_prints_a_warning() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = new_project(&tmp);
    let (stdout, stderr) = import(&tmp, &dir, "zonda-fixture-block.ttf", "a-older");
    assert!(stdout.contains("Zonda Fixture Block"), "{stdout}");
    assert!(!stderr.contains("warning"), "{stderr}");

    // The same family and style again.
    let (stdout, stderr) = import(&tmp, &dir, "zonda-fixture-block-alt.ttf", "z-newer");
    assert!(stdout.contains("Zonda Fixture Block"), "{stdout}");
    assert!(stderr.contains("another font of this family"), "{stderr}");
}

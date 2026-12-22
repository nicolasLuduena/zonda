//! `zonda import` says when text will not use the font it just imported.

use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use zonda_doc::init_project_in_dir;

#[test]
fn importing_a_font_that_another_one_hides_prints_a_warning() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, _) = init_project_in_dir(&tmp.path().join("Fonts"), "Fonts", "2026-12-21T10:00:00Z")
        .expect("init project");
    let import = |font: &str| {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/fonts");
        let source = std::fs::canonicalize(fixtures.join(font)).expect("fixture");
        let output = Command::new(env!("CARGO_BIN_EXE_zonda"))
            .arg("import")
            .arg(source)
            .arg("--project")
            .arg(&dir)
            .env("ZONDA_CONFIG_DIR", tmp.path().join("config"))
            .env("ZONDA_RUNTIME_DIR", tmp.path().join("runtime"))
            .output()
            .expect("run zonda");
        assert!(output.status.success(), "{output:?}");
        (
            String::from_utf8(output.stdout).expect("stdout"),
            String::from_utf8(output.stderr).expect("stderr"),
        )
    };

    let (stdout, stderr) = import("zonda-fixture-block.ttf");
    assert!(stdout.contains("Zonda Fixture Block"), "{stdout}");
    assert!(!stderr.contains("warning"), "{stderr}");

    // The same family and style again.
    let (stdout, stderr) = import("zonda-fixture-block-alt.ttf");
    assert!(stdout.contains("Zonda Fixture Block"), "{stdout}");
    assert!(stderr.contains("another font of this family"), "{stderr}");
}

//! `POST /v1/projects/media/import` names an imported font and says whether text will use it.

use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{FontUsage, init_project_in_dir};
use zondad::{DaemonClient, DaemonConfig, ImportMediaRequest, start_daemon};

#[tokio::test]
async fn importing_a_font_returns_its_family_and_whether_it_is_used() {
    let tmp = TempDir::new().expect("tempdir");
    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("runtime"),
        config_dir: Some(tmp.path().join("config")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let (dir, _) = init_project_in_dir(
        &tmp.path().join("projects/Fonts"),
        "Fonts",
        "2026-12-21T10:00:00Z",
    )
    .expect("init project");

    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    let block = Some("Zonda Fixture Block");
    let slab = Some("Zonda Fixture Slab");
    for (file, family, usage) in [
        (
            "fonts/zonda-fixture-block.ttf",
            block,
            Some(FontUsage::Used),
        ),
        // The same family and style as the first one.
        (
            "fonts/zonda-fixture-block-alt.ttf",
            block,
            Some(FontUsage::Shadowed),
        ),
        ("fonts/zonda-fixture-slab.otf", slab, Some(FontUsage::Used)),
        ("a2_sample_quad.png", None, None),
    ] {
        let source = std::fs::canonicalize(fixtures.join(file)).expect("fixture");
        let response = client
            .import_media(&ImportMediaRequest {
                project_dir: dir.to_string_lossy().into_owned(),
                source_path: source.to_string_lossy().into_owned(),
                media_id: None,
                asset_file_name: None,
                is_ai_generated: false,
            })
            .await
            .expect("import");
        assert_eq!(response.font_family.as_deref(), family, "{file}");
        assert_eq!(response.font_usage, usage, "{file}");
    }

    // Sorts before the first font, so text switches to it.
    let source = std::fs::canonicalize(fixtures.join("fonts/zonda-fixture-block-alt.ttf"));
    let font = [std::fs::read(source.expect("fixture")).expect("read"), vec![0]].concat();
    let other = tmp.path().join("other.ttf");
    std::fs::write(&other, font).expect("write font");
    let response = client
        .import_media(&ImportMediaRequest {
            project_dir: dir.to_string_lossy().into_owned(),
            source_path: other.to_string_lossy().into_owned(),
            media_id: Some("a-font".to_string()),
            asset_file_name: None,
            is_ai_generated: false,
        })
        .await
        .expect("import");
    assert_eq!(response.font_usage, Some(FontUsage::Used));
    assert_eq!(response.font_replaces, ["media-zonda-fixture-block"]);
    daemon.shutdown().await.expect("shutdown daemon");
}

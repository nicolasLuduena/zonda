//! Project fonts through the daemon: a relink that fails to commit leaves no copy behind.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{init_project_in_dir, resolve_smart_media_path, save_project_dir};
use zonda_media::{ImportOptions, smart_media_import};
use zondad::{DaemonClient, DaemonConfig, RelinkMediaRequest, start_daemon};

fn assets(dir: &Path) -> BTreeSet<PathBuf> {
    fs::read_dir(dir.join("assets"))
        .expect("read assets")
        .map(|entry| entry.expect("entry").path())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relink_that_cannot_be_saved_leaves_no_font_in_assets() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) =
        init_project_in_dir(&tmp.path().join("relink"), "Relink", "2026-12-21T10:00:00Z")
            .expect("init project");
    let outside = tmp.path().join("fonts");
    fs::create_dir(&outside).expect("fonts dir");
    let source = outside.join("block.ttf");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/fonts/zonda-fixture-block.ttf"),
        &source,
    )
    .expect("copy fixture");
    let font = smart_media_import(&dir, &source, "media-font", ImportOptions::default())
        .expect("import font");
    let asset = resolve_smart_media_path(&dir, &font).expect("asset path");
    project.media.insert(font.id.clone(), font);
    save_project_dir(&dir, &project).expect("save project");
    fs::remove_file(&asset).expect("lose the asset");
    // Another file name, so the copy is not the file the saved record already points at.
    let moved = outside.join("moved.ttf");
    fs::rename(&source, &moved).expect("rename the source font");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start zondad");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let request = |by_file: bool| RelinkMediaRequest {
        project_dir: dir.to_string_lossy().into_owned(),
        media_id: Some("media-font".to_string()),
        candidate_path: by_file.then(|| moved.to_string_lossy().into_owned()),
        search_dir: (!by_file).then(|| outside.to_string_lossy().into_owned()),
        require_checksum_match: true,
    };

    // `assets/` stays writable, but `zonda.json` cannot be replaced.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).expect("lock project");
    for by_file in [true, false] {
        let result = client.relink_media(&request(by_file)).await;
        assert!(result.is_err(), "the commit must fail, got {result:?}");
        assert_eq!(assets(&dir), BTreeSet::new(), "by_file={by_file}");
    }

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("unlock project");
    client.relink_media(&request(true)).await.expect("relink");
    assert_eq!(assets(&dir).len(), 1);
    daemon.shutdown().await.expect("stop zondad");
}

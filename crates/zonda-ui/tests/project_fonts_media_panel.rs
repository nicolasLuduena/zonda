//! The app reads Project fonts before drawing with them, and the Smart Media panel names each imported font and marks the ones text uses another font before.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{init_project_in_dir, save_project_dir};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_render::ProjectFonts;
use zonda_ui::daemon::{DaemonConnection, DaemonPaths, ReadOnlyMirror, WsEvent};
use zonda_ui::i18n::I18nCatalog;

fn font_fixture(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/fonts")
        .join(name);
    fs::canonicalize(path).expect("font fixture")
}

/// The `zondad` binary CI names, or the one next to `zonda-ui`, built when it is missing.
fn zondad_binary(ui: &Path) -> PathBuf {
    if let Some(binary) = std::env::var_os("ZONDA_DAEMON_BIN").map(PathBuf::from)
        && binary.is_file()
    {
        return binary;
    }
    let binary = ui.with_file_name(format!("zondad{}", std::env::consts::EXE_SUFFIX));
    if !binary.is_file() {
        let mut build = Command::new(env!("CARGO"));
        build.args(["build", "-p", "zondad", "--bin", "zondad"]);
        if ui.parent().is_some_and(|dir| dir.ends_with("release")) {
            build.arg("--release");
        }
        assert!(build.status().expect("run cargo").success());
    }
    binary
}

/// Stops the test's own daemon, also when an assertion fails.
struct DaemonGuard(PathBuf);

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        runtime.block_on(async {
            if let Ok(daemon) = DaemonConnection::connect_existing(&self.0).await {
                let _ = daemon.shutdown().await;
            }
        });
    }
}

/// Text of every element whose centre lies inside the element with this key.
fn text_in(tree: &Value, key: &str) -> String {
    let elements = tree["elements"].as_array().expect("elements");
    let rect = |element: &Value| -> Option<[f64; 4]> {
        serde_json::from_value(element["rect"].clone()).ok()
    };
    let [left, top, width, height] = elements
        .iter()
        .find(|element| element["key"] == key)
        .and_then(rect)
        .unwrap_or_else(|| panic!("no element `{key}`"));
    let texts: Vec<&str> = elements
        .iter()
        .filter(|element| {
            rect(element).is_some_and(|[x, y, w, h]| {
                (left..=left + width).contains(&(x + w / 2.0))
                    && (top..=top + height).contains(&(y + h / 2.0))
            })
        })
        .filter_map(|element| element["text"].as_str())
        .collect();
    texts.join(" ")
}

#[tokio::test]
async fn fonts_are_read_when_a_project_opens_and_when_another_client_imports_one() {
    let tmp = TempDir::new().expect("tempdir");
    let path = |name: &str| tmp.path().join(name);
    let (dir, mut project) =
        init_project_in_dir(&path("projects/Open"), "Open", "2026-12-22T10:00:00Z")
            .expect("init project");
    let block = smart_media_import(
        &dir,
        &font_fixture("zonda-fixture-block.ttf"),
        "opened-font",
        ImportOptions::default(),
    )
    .expect("import font");
    project.media.insert(block.id.clone(), block);
    save_project_dir(&dir, &project).expect("save project");

    // The daemon is another process, so only the mirror can fill this process's font cache.
    let daemon = DaemonConnection::connect_or_spawn(&DaemonPaths {
        runtime_dir: path("runtime"),
        config_dir: path("config"),
        projects_dir: path("projects"),
        daemon_bin_override: Some(zondad_binary(Path::new(env!("CARGO_BIN_EXE_zonda-ui")))),
    })
    .await
    .expect("start daemon");
    let loaded = |mirror: &ReadOnlyMirror| {
        ProjectFonts::already_loaded(mirror.project())
            .content_hashes()
            .count()
    };
    let mut mirror = ReadOnlyMirror::baseline(&daemon, &dir)
        .await
        .expect("open project");
    assert_eq!(loaded(&mirror), 1, "read when the Project opens");

    let mut events = daemon.connect_ws(Some(&dir)).await.expect("websocket");
    daemon
        .import_media(&dir, &font_fixture("zonda-fixture-slab.otf"), None, None, false)
        .await
        .expect("import font");
    let imported = loop {
        let event = events.next_event().await.expect("open").expect("event");
        if matches!(event, WsEvent::Diff { .. }) {
            break event;
        }
    };
    let changed = mirror.reconcile_ws_event(&daemon, &imported).await;
    assert!(changed.expect("apply import"));
    assert_eq!(loaded(&mirror), 2, "read when the import arrives");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[test]
fn importing_a_font_in_the_app_shows_its_family_and_marks_it_when_another_comes_first() {
    let tmp = TempDir::new().expect("tempdir");
    let path = |name: &str| tmp.path().join(name);
    let (dir, mut project) =
        init_project_in_dir(&path("projects/Fonts"), "Fonts", "2026-12-21T10:00:00Z")
            .expect("init project");
    let block = smart_media_import(
        &dir,
        &font_fixture("zonda-fixture-block.ttf"),
        "font-block",
        ImportOptions::default(),
    )
    .expect("import font");
    project.media.insert(block.id.clone(), block);
    save_project_dir(&dir, &project).expect("save project");

    // Same family and style as the font already there, so text keeps using that one.
    let duplicate = path("other-block.ttf");
    fs::copy(font_fixture("zonda-fixture-block-alt.ttf"), &duplicate).expect("copy font");
    let script = path("script.json");
    fs::write(
        &script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-media", "hold": 0.02},
            {"t": 0.18, "type": "tap", "key": "btn-media-import", "hold": 0.02}
        ]"#,
    )
    .expect("write script");

    let ui = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let _daemon = DaemonGuard(path("runtime"));
    let output = Command::new(&ui)
        .env("ZONDA_DAEMON_BIN", zondad_binary(&ui))
        .arg("--script")
        .arg(&script)
        .arg("--snap")
        .arg(path("panel.png"))
        .arg("--tree")
        .arg(path("panel.json"))
        .args(["--fps", "120", "--at", "0.62", "--scale", "2", "--"])
        .arg("--runtime-dir")
        .arg(path("runtime"))
        .arg("--config-dir")
        .arg(path("config"))
        .arg("--projects-dir")
        .arg(path("projects"))
        .arg("--project")
        .arg(&dir)
        .args(["--layout", "chat-first", "--locale", "en"])
        .arg("--media-import-path")
        .arg(&duplicate)
        .output()
        .expect("run zonda-ui");
    assert!(
        output.status.success(),
        "zonda-ui failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let tree: Value =
        serde_json::from_slice(&fs::read(path("panel.json")).expect("read tree")).expect("tree");
    let catalog = I18nCatalog::bundled().expect("catalog");
    let unused = catalog.lookup("media-font-shadowed-badge");
    let imported = text_in(&tree, "media-item-media-other-block");
    assert!(imported.contains("Zonda Fixture Block"), "{imported}");
    assert!(imported.contains(&unused), "{imported}");
    let used = text_in(&tree, "media-item-font-block");
    assert!(used.contains("Zonda Fixture Block"), "{used}");
    assert!(!used.contains(&unused), "{used}");
}

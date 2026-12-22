//! Issue #172, headless: rows show where unsaved text went, and the list of drafts to recover
//! leaves room for the editor in the smallest window.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Page,
    init_project_in_dir, save_project_dir, write_copy_doc_atomic,
};
use zonda_ui::copy_doc_editor::{COPY_DOC_EDITOR_INPUT_KEY, COPY_DOC_RECOVERABLE_PANEL_KEY};
use zonda_ui::daemon::{DaemonConnection, DaemonPaths};
use zonda_ui::i18n::I18nCatalog;

struct DaemonShutdownGuard {
    runtime_dir: PathBuf,
}

impl Drop for DaemonShutdownGuard {
    fn drop(&mut self) {
        block_on(async {
            if let Ok(conn) = DaemonConnection::connect_existing(&self.runtime_dir).await {
                let _ = conn.shutdown().await;
            }
        });
    }
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(future)
}

fn zondad_binary() -> PathBuf {
    if let Some(explicit) = std::env::var_os("ZONDA_DAEMON_BIN") {
        return PathBuf::from(explicit);
    }
    let profile_dir = Path::new(env!("CARGO_BIN_EXE_zonda-ui"))
        .parent()
        .expect("profile dir");
    let bin = profile_dir.join(format!("zondad{}", std::env::consts::EXE_SUFFIX));
    if !bin.is_file() {
        let mut cmd = Command::new("cargo");
        cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        if profile_dir.ends_with("release") {
            cmd.arg("--release");
        }
        assert!(cmd.status().expect("build zondad").success());
    }
    bin
}

/// A Project whose Deliverables hold the given `(id, title)` Copy Docs.
fn seed_project(dir: &Path, title: &str, deliverables: &[(&str, &[(&str, &str)])]) -> PathBuf {
    let (dir, mut project) =
        init_project_in_dir(dir, title, "2026-12-22T00:00:00Z").expect("init project");
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Canvas".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(20, 24, 34, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    for &(id, docs) in deliverables {
        let copy_docs: Vec<CopyDoc> = docs
            .iter()
            .map(|&(doc_id, title)| CopyDoc {
                id: doc_id.to_string(),
                title: title.to_string(),
                path: format!("docs/{doc_id}.md"),
                language: None,
            })
            .collect();
        for doc in &copy_docs {
            write_copy_doc_atomic(&dir, &doc.path, "Committed.").expect("write Copy Doc");
        }
        project.deliverables.insert(
            id.to_string(),
            Deliverable {
                id: id.to_string(),
                name: id.to_string(),
                composition_id: "comp".to_string(),
                format: ExportFormat::Png,
                width: 1080,
                height: 1080,
                copy_docs,
            },
        );
    }
    save_project_dir(&dir, &project).expect("save project");
    dir
}

fn element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree["elements"]
        .as_array()
        .expect("elements")
        .iter()
        .find(|el| el["key"] == key)
}

/// `[x, y, w, h]`
fn rect(tree: &Value, key: &str) -> [f64; 4] {
    let el = element(tree, key).unwrap_or_else(|| panic!("no element `{key}`"));
    serde_json::from_value(el["rect"].clone()).expect("rect")
}

#[test]
fn rows_mark_unsaved_text_and_the_recoverable_list_leaves_room_for_the_editor() {
    let zondad = zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let paths = DaemonPaths {
        runtime_dir: tmp.path().join("runtime"),
        config_dir: tmp.path().join("config"),
        projects_dir: tmp.path().join("projects"),
        daemon_bin_override: Some(zondad.clone()),
    };
    for dir in [&paths.runtime_dir, &paths.config_dir, &paths.projects_dir] {
        fs::create_dir_all(dir).expect("mkdir");
    }
    let _guard = DaemonShutdownGuard {
        runtime_dir: paths.runtime_dir.clone(),
    };

    let long_title = "Una descripción larguísima ".repeat(60);
    let dir_a = seed_project(
        &paths.projects_dir.join("a"),
        "Studio A",
        &[
            ("deliv-1", &[("caption", &long_title), ("script", "Script")]),
            ("deliv-2", &[("teaser", "Teaser")]),
        ],
    );
    let dir_b = seed_project(
        &paths.projects_dir.join("b"),
        "Studio B",
        &[("deliv-1", &[("other", "Other")])],
    );
    // A opens last, so `recent-project-1` is always the Project that is not open.
    block_on(async {
        let conn = DaemonConnection::connect_or_spawn(&paths)
            .await
            .expect("spawn zondad");
        for dir in [&dir_b, &dir_a] {
            conn.open_project(dir, Some(&paths.config_dir))
                .await
                .expect("open project");
        }
    });

    let input = COPY_DOC_EDITOR_INPUT_KEY;
    let script = tmp.path().join("script.json");
    fs::write(
        &script,
        format!(
            r#"[
                {{"t": 0.05, "type": "tap", "key": "chat-tab-copy", "hold": 0.02, "wait_s": 10.0}},
                {{"t": 0.20, "type": "tap", "key": "{input}", "hold": 0.02, "wait_s": 10.0}},
                {{"t": 0.30, "type": "type", "text": " one", "every": 0.01}},
                {{"t": 0.50, "type": "tap", "key": "copy-doc-card-1", "hold": 0.02}},
                {{"t": 0.70, "type": "tap", "key": "{input}", "hold": 0.02}},
                {{"t": 0.80, "type": "type", "text": " two", "every": 0.01}},
                {{"t": 1.20, "type": "tap", "key": "deliverable-item-deliv-2", "hold": 0.02}},
                {{"t": 1.90, "type": "tap", "key": "recent-project-1", "hold": 0.02}},
                {{"t": 2.00, "type": "move", "key": "{COPY_DOC_RECOVERABLE_PANEL_KEY}", "wait_s": 10.0}}
            ]"#
        ),
    )
    .expect("write script");

    let out = Command::new(env!("CARGO_BIN_EXE_zonda-ui"))
        .env("ZONDA_DAEMON_BIN", &zondad)
        .arg("--script")
        .arg(&script)
        .arg("--tree")
        .arg(tmp.path().join("tree.json"))
        .args(["--tree-at", "0.45,1.10,1.80,3.00", "--settle"])
        .args(["--at", "3.10", "--size", "860x560", "--"])
        .arg("--runtime-dir")
        .arg(&paths.runtime_dir)
        .arg("--config-dir")
        .arg(&paths.config_dir)
        .arg("--projects-dir")
        .arg(&paths.projects_dir)
        .arg("--project")
        .arg(&dir_a)
        .args(["--locale", "es"])
        .output()
        .expect("run zonda-ui");
    assert!(
        out.status.success(),
        "zonda-ui failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let tree_at = |n: usize| -> Value {
        let raw = fs::read_to_string(tmp.path().join(format!("tree.{n}.json"))).expect("tree");
        let tree: Value = serde_json::from_str(&raw).expect("tree JSON");
        assert_eq!(tree["warnings"], Value::Array(vec![]), "tree {n}");
        tree
    };
    const ROW_0: &str = "copy-doc-unsaved-0";
    const ROW_1: &str = "copy-doc-unsaved-1";
    const DELIV_1: &str = "deliverable-unsaved-deliv-1";

    // The open doc has its own badge, so its row needs no mark.
    let typing = tree_at(0);
    for key in [ROW_0, ROW_1, DELIV_1] {
        assert!(element(&typing, key).is_none(), "{key}");
    }

    let mut catalog = I18nCatalog::bundled().expect("catalog");
    catalog.set_locale("es").expect("es");
    let second_doc = tree_at(1);
    assert_eq!(
        element(&second_doc, ROW_0).expect("mark")["text"],
        catalog.lookup("copy-doc-dirty-badge")
    );
    assert!(element(&second_doc, ROW_1).is_none());

    let other_deliverable = tree_at(2);
    assert!(element(&other_deliverable, DELIV_1).is_some());
    let name_w = |tree: &Value| rect(tree, "deliverable-name-deliv-1")[2];
    assert_eq!(
        name_w(&other_deliverable),
        name_w(&typing),
        "the mark takes no room from the name"
    );
    assert!(element(&other_deliverable, "deliverable-unsaved-deliv-2").is_none());

    // Two drafts, one with a very long title: both listed, and the editor is still on screen.
    let switched = tree_at(3);
    assert!(element(&switched, "copy-doc-recoverable-1").is_some());
    let [_, _, _, source_h] = rect(&switched, "copy-doc-recoverable-source-0");
    assert!(source_h <= 32.0, "source line is {source_h} high");
    let [_, input_y, _, _] = rect(&switched, input);
    assert!(input_y + 80.0 <= 560.0, "editor input starts at {input_y}");
    assert!(element(&switched, DELIV_1).is_none(), "marks are per Project");
}

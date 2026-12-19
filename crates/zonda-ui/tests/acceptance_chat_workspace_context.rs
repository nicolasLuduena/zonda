//! Frozen acceptance tests for Issue #114 (`zonda-ui` live workspace context capture):
//! - Headless `zonda-ui` with a mock ACP wrapper sends `--chat-prompt "[acp-echo-context]"`
//!   through a `--script` tap on `chat-send-btn`.
//! - Static composition run (`--layout chat-first`): tapping a Layer selects it and the echoed
//!   `<zonda-workspace-selection>` includes active deliverable/composition/page/layer.
//! - Timed composition run (`--layout editor-first`, `--start-time 1`): tapping a Timeline clip
//!   selects track/clip and the echoed context includes exact playhead ticks (`705_600_000`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind,
    Page, TextAlignment, TextStyle, Timeline, Track, TrackKind, Transform2D, import_image_copy,
    init_project_in_dir, save_project_dir,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::DaemonConnection;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn ensure_bin(package: &str, bin_name: &str) -> PathBuf {
    if bin_name == "zondad"
        && let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return path;
        }
    }
    if bin_name == "zonda-mock-acp"
        && let Ok(explicit) = std::env::var("ZONDA_MOCK_ACP_BIN")
        && !explicit.is_empty()
    {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return path;
        }
    }
    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_string()
    };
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
    let candidate = target_profile.join(&exe_name);
    if candidate.is_file() {
        return candidate;
    }
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(repo_root());
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build workspace binary");
    assert!(
        out.status.success(),
        "building {bin_name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        candidate.is_file(),
        "expected built binary at {}",
        candidate.display()
    );
    candidate
}

#[cfg(unix)]
fn write_mock_wrapper(dir: &Path, mock_bin: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let wrapper = dir.join("zonda-mock-acp-wrapper.sh");
    let escaped = mock_bin.to_string_lossy().replace('\'', "'\\''");
    let script = format!("#!/bin/sh\nexec '{escaped}' \"$@\"\n");
    fs::write(&wrapper, script).expect("write mock ACP wrapper");
    let mut perms = fs::metadata(&wrapper).expect("stat wrapper").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&wrapper, perms).expect("chmod wrapper");
    wrapper
}

fn seed_workspace_project(project_dir: &Path, scratch_dir: &Path) -> PathBuf {
    let (canonical_dir, mut project) = init_project_in_dir(
        project_dir,
        "Chat Workspace Context Studio",
        "2026-12-19T10:00:00Z",
    )
    .expect("init project");
    let source_badge = scratch_dir.join("overlay_quad.png");
    fs::copy(fixture_quad_path(), &source_badge).expect("copy overlay fixture");
    let media = import_image_copy(&canonical_dir, &source_badge, "media-overlay", None)
        .expect("import overlay media");
    project.media.insert(media.id.clone(), media);

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Cover".to_string(),
                    width: 320,
                    height: 180,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    layers: vec![Layer {
                        id: "layer-title".to_string(),
                        name: "Headline".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D::identity(),
                        content: LayerKind::Text {
                            text: "Workspace Context Headline".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 32.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(248, 250, 252, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(280.0),
                            },
                        },
                    }],
                }],
            },
        },
    );
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 320,
                    height: 180,
                    background: ColorRgba::from_u8(8, 10, 14, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(2).expect("2s"),
                    tracks: vec![Track {
                        id: "track-ov".to_string(),
                        name: "Overlay".to_string(),
                        kind: TrackKind::Overlay,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-ov".to_string(),
                            name: "Overlay Clip".to_string(),
                            media_id: "media-overlay".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: Ticks::from_millis(1_500).expect("1.5s"),
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                        }],
                    }],
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Static Deliverable".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 180,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "deliv-timed".to_string(),
        Deliverable {
            id: "deliv-timed".to_string(),
            name: "Timed Deliverable".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 320,
            height: 180,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    canonical_dir
}

fn shutdown_test_daemon(runtime_dir: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for cleanup");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

fn read_tree_no_warnings(path: &Path) -> Value {
    let raw = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read tree {}: {err}", path.display()));
    let value: Value = serde_json::from_str(&raw).expect("parse tree json");
    assert_eq!(
        value["warnings"],
        Value::Array(vec![]),
        "tree {} must have zero warnings, got: {}",
        path.display(),
        value["warnings"]
    );
    value
}

fn echo_payload_from_thread(project_dir: &Path, thread_id: &str) -> Value {
    let thread_path = project_dir
        .join(".zonda")
        .join("chats")
        .join(format!("{thread_id}.json"));
    let raw = fs::read_to_string(&thread_path)
        .unwrap_or_else(|err| panic!("read persisted thread {}: {err}", thread_path.display()));
    let thread: Value = serde_json::from_str(&raw).expect("parse persisted thread JSON");
    let turns = thread["turns"].as_array().expect("thread turns array");
    assert!(!turns.is_empty(), "thread must persist at least one turn");
    let assistant_text = turns[0]["assistant_text"]
        .as_str()
        .expect("assistant_text string");
    serde_json::from_str(assistant_text).unwrap_or_else(|err| {
        panic!("assistant_text must be mock ACP echo JSON: {err}\n{assistant_text}")
    })
}

fn collect_echo_context(echo: &Value) -> String {
    let mut out = String::new();
    for key in [
        "initial_context",
        "latest_context",
        "turn_context_text",
        "latest_context_text",
    ] {
        if let Some(value) = echo.get(key) {
            match value {
                Value::String(text) => out.push_str(text),
                other if !other.is_null() => out.push_str(&other.to_string()),
                _ => {}
            }
            out.push('\n');
        }
    }
    out
}

fn contains_exact_ticks(text: &str, ticks: i64) -> bool {
    let raw = ticks.to_string();
    let underscored = raw
        .as_bytes()
        .rchunks(3)
        .rev()
        .map(|chunk| std::str::from_utf8(chunk).expect("ascii digits"))
        .collect::<Vec<_>>()
        .join("_");
    text.contains(&raw) || text.contains(&underscored)
}

#[test]
fn headless_zonda_ui_captures_static_layer_and_timed_clip_playhead_in_workspace_context() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let mock_acp_bin = ensure_bin("zonda-acp", "zonda-mock-acp");

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");
    let canonical_project =
        seed_workspace_project(&projects_dir.join("WorkspaceContext"), &scratch_dir);
    let canonical_str = canonical_project.to_string_lossy().into_owned();
    #[cfg(unix)]
    let mock_wrapper = write_mock_wrapper(tmp.path(), &mock_acp_bin);
    #[cfg(not(unix))]
    let mock_wrapper = mock_acp_bin.clone();

    // --- Run A: static Composition, chat-first layout, script selects a Layer then sends prompt.
    let static_script = tmp.path().join("wsctx_static_script.json");
    fs::write(
        &static_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.10, "type": "tap", "key": "resource-slot-layers", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.18, "type": "tap", "key": "layer-item-page-1-layer-title", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.28, "type": "tap", "key": "chat-send-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.36, "type": "move", "key": "chat-turn-status-completed-0", "wait_s": 15.0}
        ]"#,
    )
    .expect("write static workspace context script");
    let static_snap = tmp.path().join("wsctx_static.png");
    let static_tree = tmp.path().join("wsctx_static_tree.json");
    let static_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .env("ZONDA_MOCK_ACP_BIN", &mock_wrapper)
        .args([
            "--script",
            static_script.to_str().expect("static script path"),
            "--snap",
            static_snap.to_str().expect("static snap path"),
            "--tree",
            static_tree.to_str().expect("static tree path"),
            "--fps",
            "120",
            "--at",
            "0.48",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("runtime dir"),
            "--config-dir",
            config_dir.to_str().expect("config dir"),
            "--projects-dir",
            projects_dir.to_str().expect("projects dir"),
            "--project",
            &canonical_str,
            "--deliverable",
            "deliv-static",
            "--composition",
            "comp-static",
            "--page",
            "page-1",
            "--layout",
            "chat-first",
            "--locale",
            "en",
            "--chat-profile",
            "mock",
            "--chat-thread",
            "thread-wsctx-static",
            "--chat-prompt",
            "[acp-echo-context]",
        ])
        .output()
        .expect("run zonda-ui static workspace context script");
    assert!(
        static_out.status.success(),
        "zonda-ui static workspace context run failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&static_out.stdout),
        String::from_utf8_lossy(&static_out.stderr)
    );
    let static_tree_json = read_tree_no_warnings(&static_tree);
    assert!(
        static_tree_json["elements"].is_array(),
        "expected structured tree output"
    );

    let static_echo = echo_payload_from_thread(&canonical_project, "thread-wsctx-static");
    let static_context = collect_echo_context(&static_echo);
    assert!(
        static_context.contains("<zonda-workspace-selection>"),
        "echoed context missing workspace selection for static run:\n{static_context}"
    );
    for expected in ["deliv-static", "comp-static", "page-1", "layer-title"] {
        assert!(
            static_context.contains(expected),
            "static echoed workspace context missing `{expected}`:\n{static_context}"
        );
    }

    // --- Run B: timed Composition, editor-first layout, clip selection + --start-time 1.
    let timed_script = tmp.path().join("wsctx_timed_script.json");
    fs::write(
        &timed_script,
        r#"[
            {"t": 0.05, "type": "tap", "key": "timeline-clip-clip-ov", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.15, "type": "tap", "key": "chat-send-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.23, "type": "move", "key": "chat-turn-status-completed-0", "wait_s": 15.0}
        ]"#,
    )
    .expect("write timed workspace context script");
    let timed_snap = tmp.path().join("wsctx_timed.png");
    let timed_tree = tmp.path().join("wsctx_timed_tree.json");
    let timed_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .env("ZONDA_MOCK_ACP_BIN", &mock_wrapper)
        .args([
            "--script",
            timed_script.to_str().expect("timed script path"),
            "--snap",
            timed_snap.to_str().expect("timed snap path"),
            "--tree",
            timed_tree.to_str().expect("timed tree path"),
            "--fps",
            "120",
            "--at",
            "0.35",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("runtime dir"),
            "--config-dir",
            config_dir.to_str().expect("config dir"),
            "--projects-dir",
            projects_dir.to_str().expect("projects dir"),
            "--project",
            &canonical_str,
            "--deliverable",
            "deliv-timed",
            "--composition",
            "comp-timed",
            "--layout",
            "editor-first",
            "--locale",
            "en",
            "--start-time",
            "1",
            "--chat-profile",
            "mock",
            "--chat-thread",
            "thread-wsctx-timed",
            "--chat-prompt",
            "[acp-echo-context]",
        ])
        .output()
        .expect("run zonda-ui timed workspace context script");
    assert!(
        timed_out.status.success(),
        "zonda-ui timed workspace context run failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&timed_out.stdout),
        String::from_utf8_lossy(&timed_out.stderr)
    );
    let timed_tree_json = read_tree_no_warnings(&timed_tree);
    assert!(
        timed_tree_json["elements"].is_array(),
        "expected structured tree output"
    );

    let timed_echo = echo_payload_from_thread(&canonical_project, "thread-wsctx-timed");
    let timed_context = collect_echo_context(&timed_echo);
    assert!(
        timed_context.contains("<zonda-workspace-selection>"),
        "echoed context missing workspace selection for timed run:\n{timed_context}"
    );
    for expected in ["deliv-timed", "comp-timed", "track-ov", "clip-ov"] {
        assert!(
            timed_context.contains(expected),
            "timed echoed workspace context missing `{expected}`:\n{timed_context}"
        );
    }
    assert!(
        contains_exact_ticks(&timed_context, 705_600_000),
        "timed echoed workspace context missing playhead_ticks 705_600_000:\n{timed_context}"
    );

    shutdown_test_daemon(&runtime_dir);
}

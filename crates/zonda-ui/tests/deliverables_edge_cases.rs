use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Page, Project,
    Timeline, Track, TrackKind, Transform2D, init_project_in_dir, load_project_dir,
    save_project_dir,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::DaemonConnection;
use zonda_ui::deliverables::{
    DeliverableActionError, DeliverableCompositionKind, DeliverablesPanelState,
    build_create_deliverable_transaction, build_rename_deliverable_transaction,
    list_project_deliverables, resolve_active_deliverable_id,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_zondad_bin() -> PathBuf {
    let current = std::env::current_exe().expect("current_exe");
    let profile = current
        .parent()
        .and_then(|p| {
            if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                p.parent()
            } else {
                Some(p)
            }
        })
        .expect("profile dir");
    let exe = if cfg!(windows) {
        "zondad.exe"
    } else {
        "zondad"
    };
    let bin = profile.join(exe);
    assert!(bin.is_file(), "expected zondad at {}", bin.display());
    bin
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn read_clean_tree(path: &Path) -> Value {
    let v: Value = serde_json::from_str(&fs::read_to_string(path).expect("read tree")).expect("json");
    assert_eq!(
        v["warnings"],
        Value::Array(vec![]),
        "expected zero warnings in {}, got: {}",
        path.display(),
        v["warnings"]
    );
    v
}

#[test]
fn unicode_deliverable_names_and_page_fallback_sanitize_cleanly() {
    let project = Project::new("Estudio", "2026-12-16T00:00:00Z").expect("new project");
    let created = build_create_deliverable_transaction(
        &project,
        DeliverableCompositionKind::Static,
        "  Campaña Verano 2026  ",
        "   ",
        "Crear entregable".to_string(),
    )
    .expect("create unicode deliverable");
    assert_eq!(created.deliverable_id, "deliv-1");
    assert_eq!(created.composition_id, "comp-1");
    assert!(created.transaction.validate().is_ok());

    let mut proj2 = project.clone();
    if let zonda_proto::Command::CreateComposition { composition } = &created.transaction.commands[0]
    {
        if let CompositionKind::Static { pages } = &composition.body {
            assert_eq!(pages[0].name, "Page 1");
        }
        proj2
            .compositions
            .insert(composition.id.clone(), composition.clone());
    }
    if let zonda_proto::Command::CreateDeliverable { deliverable } = &created.transaction.commands[1]
    {
        assert_eq!(deliverable.name, "Campaña Verano 2026");
        proj2
            .deliverables
            .insert(deliverable.id.clone(), deliverable.clone());
    }

    let items = list_project_deliverables(&proj2, None);
    assert_eq!(items.len(), 1);
    assert!(items[0].is_active);
    assert_eq!(items[0].name, "Campaña Verano 2026");

    assert_eq!(
        build_rename_deliverable_transaction(
            &proj2,
            "deliv-1",
            "Campaña Verano 2026",
            "Renombrar".to_string(),
        ),
        Err(DeliverableActionError::UnchangedName {
            id: "deliv-1".to_string()
        })
    );
}

#[test]
fn panel_state_promotes_pending_selection_and_resets_cleanly() {
    let mut project = Project::new("Studio", "2026-12-16T00:00:00Z").expect("new project");
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "One".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 100,
                    height: 100,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-a".to_string(),
        Deliverable {
            id: "deliv-a".to_string(),
            name: "Alpha".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 100,
            height: 100,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "deliv-b".to_string(),
        Deliverable {
            id: "deliv-b".to_string(),
            name: "Beta".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 100,
            height: 100,
            copy_docs: Vec::new(),
        },
    );

    let mut panel = DeliverablesPanelState::new();
    panel.set_pending_select("deliv-b".to_string());
    let resolved = panel.reconcile_with_project(&project, Some("deliv-a"));
    assert_eq!(resolved.as_deref(), Some("deliv-b"));

    // Subsequent reconcile preserves current selection since pending was consumed.
    let kept = panel.reconcile_with_project(&project, Some("deliv-a"));
    assert_eq!(kept.as_deref(), Some("deliv-a"));

    // Reset clears both renaming and pending states.
    panel.begin_rename("deliv-a".to_string());
    panel.set_pending_select("deliv-b".to_string());
    panel.reset();
    assert_eq!(panel.renaming_id(), None);
    assert_eq!(
        resolve_active_deliverable_id(&project, Some("deliv-b")).as_deref(),
        Some("deliv-b")
    );
}

#[test]
fn headless_script_full_create_rename_switch_flow_and_optional_evidence_capture() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_zondad_bin();
    let root = repo_root();
    let fixture_mp4 = root.join("tests").join("fixtures").join("v1_bt709_quads.mp4");

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("DeliverablesStudio");

    let (canonical_proj, mut project) =
        init_project_in_dir(&project_dir, "Deliverables Studio", "2026-12-16T00:00:00Z")
            .expect("init project");
    let video_media = smart_media_import(
        &canonical_proj,
        &fixture_mp4,
        "media-video",
        ImportOptions {
            asset_file_name: Some("reel.mp4".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import video");
    let duration = video_media
        .duration
        .filter(|t| *t > Ticks::ZERO)
        .unwrap_or_else(|| Ticks::from_seconds(1).expect("1s"));
    let (vw, vh) = (video_media.width, video_media.height);
    project.media.insert(video_media.id.clone(), video_media);

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Carousel Deck".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "page-1".to_string(),
                        name: "Cover Slide".to_string(),
                        width: 320,
                        height: 240,
                        background: ColorRgba::from_u8(28, 42, 62, 255),
                        layers: Vec::new(),
                    },
                    Page {
                        id: "page-2".to_string(),
                        name: "Detail Slide".to_string(),
                        width: 320,
                        height: 240,
                        background: ColorRgba::from_u8(24, 58, 48, 255),
                        layers: Vec::new(),
                    },
                ],
            },
        },
    );
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Reel Master".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: vw,
                    height: vh,
                    frame_rate: FrameRate::FPS_30,
                    duration,
                    background: ColorRgba::from_u8(16, 18, 22, 255),
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-v1".to_string(),
                            name: "Hero Cut".to_string(),
                            media_id: "media-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: (vw as f32) * 0.5,
                                y: (vh as f32) * 0.5,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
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
            name: "Carousel Deck".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "deliv-timed".to_string(),
        Deliverable {
            id: "deliv-timed".to_string(),
            name: "Reel Master".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: vw,
            height: vh,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_proj, &project).expect("save project");

    let evidence_dir = std::env::var("ZONDA_SAVE_U3A_EVIDENCE_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    if let Some(dir) = &evidence_dir {
        fs::create_dir_all(dir).expect("mkdir evidence dir");
    }

    // EN initial
    let en_snap = evidence_dir
        .as_ref()
        .map(|d| d.join("u3a_deliverables_sidebar_en.png"))
        .unwrap_or_else(|| tmp.path().join("en.png"));
    let en_tree_path = tmp.path().join("en.json");
    let out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            en_snap.to_str().expect("en snap"),
            "--tree",
            en_tree_path.to_str().expect("en tree"),
            "--fps",
            "120",
            "--at",
            "0.20",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            canonical_proj.to_str().expect("project"),
            "--deliverable",
            "deliv-static",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run en");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = read_clean_tree(&en_tree_path);

    // ES initial
    let es_snap = evidence_dir
        .as_ref()
        .map(|d| d.join("u3a_deliverables_sidebar_es.png"))
        .unwrap_or_else(|| tmp.path().join("es.png"));
    let es_tree_path = tmp.path().join("es.json");
    let out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            es_snap.to_str().expect("es snap"),
            "--tree",
            es_tree_path.to_str().expect("es tree"),
            "--fps",
            "120",
            "--at",
            "0.20",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            canonical_proj.to_str().expect("project"),
            "--deliverable",
            "deliv-static",
            "--layout",
            "chat-first",
            "--locale",
            "es",
        ])
        .output()
        .expect("run es");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = read_clean_tree(&es_tree_path);

    // Ops script (exact Run 3 sequence)
    let ops_script = tmp.path().join("ops.json");
    fs::write(
        &ops_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "deliverable-item-deliv-timed", "hold": 0.02},
            {"t": 0.18, "type": "tap", "key": "deliverables-create-name-input", "hold": 0.02},
            {"t": 0.22, "type": "type", "text": "Hero Poster", "every": 0.012},
            {"t": 0.40, "type": "tap", "key": "btn-deliverable-create-static", "hold": 0.02},
            {"t": 0.60, "type": "tap", "key": "deliverables-create-name-input", "hold": 0.02},
            {"t": 0.64, "type": "type", "text": "Teaser Cut", "every": 0.012},
            {"t": 0.82, "type": "tap", "key": "btn-deliverable-create-timed", "hold": 0.02},
            {"t": 1.02, "type": "tap", "key": "btn-deliverable-rename-deliv-1", "hold": 0.02},
            {"t": 1.12, "type": "tap", "key": "btn-deliverable-rename-cancel-deliv-1", "hold": 0.02},
            {"t": 1.22, "type": "tap", "key": "btn-deliverable-rename-deliv-1", "hold": 0.02},
            {"t": 1.28, "type": "tap", "key": "deliverable-rename-input-deliv-1", "hold": 0.02},
            {"t": 1.32, "type": "type", "text": "Launch Poster", "every": 0.012},
            {"t": 1.54, "type": "tap", "key": "btn-deliverable-rename-confirm-deliv-1", "hold": 0.02},
            {"t": 1.70, "type": "tap", "key": "deliverable-item-deliv-1", "hold": 0.02}
        ]"#,
    )
    .expect("write ops");
    let ops_snap = evidence_dir
        .as_ref()
        .map(|d| d.join("u3a_deliverables_after_ops_en.png"))
        .unwrap_or_else(|| tmp.path().join("ops.png"));
    let ops_tree = tmp.path().join("ops_tree.json");
    let out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            ops_script.to_str().expect("ops script"),
            "--snap",
            ops_snap.to_str().expect("ops snap"),
            "--tree",
            ops_tree.to_str().expect("ops tree"),
            "--tree-at",
            "0.14,0.56,0.98,1.08,1.18",
            "--fps",
            "120",
            "--at",
            "1.86",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            canonical_proj.to_str().expect("project"),
            "--deliverable",
            "deliv-static",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run ops");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    for idx in 0..5 {
        let _ = read_clean_tree(&tmp.path().join(format!("ops_tree.{idx}.json")));
    }
    let final_tree = read_clean_tree(&ops_tree);
    assert!(find_element(&final_tree, "deliverable-item-deliv-1").is_some());
    assert!(find_element(&final_tree, "deliverable-item-deliv-2").is_some());
    assert!(find_element(&final_tree, "slot-slide-strip").is_some());

    let (_, persisted) = load_project_dir(&canonical_proj).expect("reload persisted");
    assert_eq!(persisted.deliverables.len(), 4);
    assert_eq!(persisted.deliverables["deliv-1"].name, "Launch Poster");
    assert_eq!(persisted.deliverables["deliv-2"].name, "Teaser Cut");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(&runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

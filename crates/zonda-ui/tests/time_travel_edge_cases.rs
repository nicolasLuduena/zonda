use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use tempfile::TempDir;
use tokio::time::timeout;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Project,
    Timeline, Track, TrackKind, Transform2D, import_image_copy, init_project_in_dir,
    save_project_dir, write_copy_doc_atomic,
};
use zonda_proto::{Command as ProtoCommand, DiffKind, DiffOp, DocumentDiff, Transaction};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::{DaemonConnection, DaemonPaths, MirrorSyncOutcome, ReadOnlyMirror};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::time_travel::{
    MAX_CHECKPOINT_LABEL_BYTES, checkpoint_label_error_key, format_snapshot_timestamp,
};

struct DaemonShutdownGuard {
    runtime_dir: PathBuf,
}

impl Drop for DaemonShutdownGuard {
    fn drop(&mut self) {
        let dir = self.runtime_dir.clone();
        let run = move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio rt");
            rt.block_on(async {
                if let Ok(conn) = DaemonConnection::connect_existing(&dir).await {
                    let _ = conn.shutdown().await;
                }
            });
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            let _ = std::thread::spawn(run).join();
        } else {
            run();
        }
    }
}

fn ensure_zondad_bin() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }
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
        .expect("target profile");
    let candidate = target_profile.join(if cfg!(windows) {
        "zondad.exe"
    } else {
        "zondad"
    });
    if candidate.is_file() {
        return candidate;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root");
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
        .current_dir(root);
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build zondad");
    assert!(out.status.success(), "build zondad failed");
    candidate
}

fn timeline_clips<'a>(project: &'a Project, comp_id: &str) -> &'a [Clip] {
    match &project.compositions[comp_id].body {
        CompositionKind::Timed { timeline } => &timeline.tracks[0].clips,
        CompositionKind::Static { .. } => panic!("expected timed composition"),
    }
}

#[tokio::test]
async fn timed_composition_and_copy_doc_revert_live_on_snapshot_restore_via_ws() {
    let zondad_bin = ensure_zondad_bin();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&runtime_dir).expect("mkdir rt");

    let (canonical_proj, mut project) = init_project_in_dir(
        &projects_dir.join("timed-restore-studio"),
        "Timed Restore Studio",
        "2026-12-15T00:00:00Z",
    )
    .expect("init project");

    let img_path = tmp.path().join("overlay.png");
    let img_buf = RgbaImageBuffer::new(16, 16, [245, 158, 11, 255].repeat(16 * 16))
        .expect("overlay rgba");
    fs::write(&img_path, encode_png_bytes(&img_buf).expect("encode png")).expect("write png");
    let media =
        import_image_copy(&canonical_proj, &img_path, "media-overlay", None).expect("import media");
    project.media.insert(media.id.clone(), media);

    let fps = FrameRate::FPS_30;
    let tpf = fps.ticks_per_frame().expect("ticks per frame");
    let clip_duration = tpf.checked_mul(60).expect("2s");
    let comp = Composition {
        id: "comp-reel".to_string(),
        name: "Launch Reel".to_string(),
        body: CompositionKind::Timed {
            timeline: Timeline {
                frame_rate: fps,
                duration: clip_duration,
                width: 1080,
                height: 1920,
                background: ColorRgba::from_u8(19, 19, 21, 255),
                tracks: vec![Track {
                    id: "track-overlay".to_string(),
                    name: "Overlay".to_string(),
                    kind: TrackKind::Overlay,
                    visible: true,
                    clips: vec![Clip {
                        id: "clip-1".to_string(),
                        name: "Opening Hook".to_string(),
                        media_id: "media-overlay".to_string(),
                        timeline_in: Ticks::ZERO,
                        duration: clip_duration,
                        source_in: Ticks::ZERO,
                        playback_rate: Rational::ONE,
                        opacity: 1.0,
                        transform: Transform2D::identity(),
                    }],
                }],
            },
        },
    };
    project.compositions.insert(comp.id.clone(), comp);

    let initial_copy = "# Reel Script\n\nHook V1.\n";
    let mutated_copy = "# Reel Script\n\nHook V2 after split.\n";
    write_copy_doc_atomic(&canonical_proj, "docs/script.md", initial_copy)
        .expect("write initial script copy doc");
    project.deliverables.insert(
        "deliv-reel".to_string(),
        Deliverable {
            id: "deliv-reel".to_string(),
            name: "Reel Master".to_string(),
            composition_id: "comp-reel".to_string(),
            format: ExportFormat::Mp4,
            width: 1080,
            height: 1920,
            copy_docs: vec![CopyDoc {
                id: "copy-script".to_string(),
                title: "Reel Script".to_string(),
                path: "docs/script.md".to_string(),
                language: Some("en".to_string()),
            }],
        },
    );
    save_project_dir(&canonical_proj, &project).expect("save project");

    let _guard = DaemonShutdownGuard {
        runtime_dir: runtime_dir.clone(),
    };
    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect zondad");
    conn.open_project(&canonical_proj, Some(&config_dir))
        .await
        .expect("open project");

    let mut ws = conn
        .connect_ws(Some(&canonical_proj))
        .await
        .expect("connect ws");
    let _hello = timeout(Duration::from_secs(5), ws.next_event())
        .await
        .expect("hello timeout");

    let mut mirror = ReadOnlyMirror::baseline(&conn, &canonical_proj)
        .await
        .expect("baseline mirror");
    assert_eq!(timeline_clips(mirror.project(), "comp-reel").len(), 1);
    assert_eq!(
        mirror.copy_docs().get("docs/script.md").map(String::as_str),
        Some(initial_copy)
    );

    // Create checkpoint before Timeline split + Copy Doc edit
    let checkpoint = conn
        .create_time_travel_snapshot(&canonical_proj, "Before Reel Split")
        .await
        .expect("create checkpoint");

    // Mutate BOTH Timeline (SplitClip) and Copy Doc (UpdateCopyDoc)
    let split_at = tpf.checked_mul(30).expect("1s");
    let edit_tx = Transaction::new(
        "Split hook and revise script",
        vec![
            ProtoCommand::SplitClip {
                composition_id: "comp-reel".to_string(),
                track_id: "track-overlay".to_string(),
                clip_id: "clip-1".to_string(),
                split_at,
                new_clip_id: "clip-2".to_string(),
                new_clip_name: Some("Hook Part 2".to_string()),
            },
            ProtoCommand::UpdateCopyDoc {
                deliverable_id: "deliv-reel".to_string(),
                copy_doc_id: "copy-script".to_string(),
                content: mutated_copy.to_string(),
            },
        ],
    )
    .expect("construct timeline + copy tx");
    conn.dispatch_tx(&canonical_proj, &edit_tx)
        .await
        .expect("dispatch timeline + copy tx");

    let ws_edit = timeout(Duration::from_secs(5), ws.next_event())
        .await
        .expect("ws edit timeout")
        .expect("ws open")
        .expect("parse ws edit");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_edit)
            .await
            .expect("reconcile edit"),
        Some(MirrorSyncOutcome::Applied { revision: 1 })
    );
    assert_eq!(timeline_clips(mirror.project(), "comp-reel").len(), 2);
    assert_eq!(
        mirror.copy_docs().get("docs/script.md").map(String::as_str),
        Some(mutated_copy)
    );

    // Restore checkpoint -> reverts BOTH Timeline clips and Copy Doc live over WS diff
    conn.restore_time_travel_snapshot(&canonical_proj, &checkpoint.snapshot.snapshot_id)
        .await
        .expect("restore timed checkpoint");
    let ws_restore = timeout(Duration::from_secs(5), ws.next_event())
        .await
        .expect("ws restore timeout")
        .expect("ws open")
        .expect("parse ws restore");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_restore)
            .await
            .expect("reconcile restore"),
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );
    assert_eq!(timeline_clips(mirror.project(), "comp-reel").len(), 1);
    assert_eq!(
        timeline_clips(mirror.project(), "comp-reel")[0].duration,
        clip_duration
    );
    assert_eq!(
        mirror.copy_docs().get("docs/script.md").map(String::as_str),
        Some(initial_copy)
    );

    ws.close().await.expect("close ws");
    conn.shutdown().await.expect("shutdown");
}

#[test]
fn document_replaced_rejects_missing_attached_copy_doc_so_resync_triggers() {
    let mut project = Project::new("Consistency Check", "2026-12-15T00:00:00Z").expect("project");
    let comp = Composition {
        id: "comp-1".to_string(),
        name: "Static".to_string(),
        body: CompositionKind::Static {
            pages: vec![zonda_doc::Page {
                id: "page-1".to_string(),
                name: "Slide 1".to_string(),
                width: 100,
                height: 100,
                background: zonda_doc::ColorRgba::from_u8(0, 0, 0, 255),
                layers: Vec::new(),
            }],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);
    project.deliverables.insert(
        "deliv-1".to_string(),
        Deliverable {
            id: "deliv-1".to_string(),
            name: "Card".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 100,
            height: 100,
            copy_docs: vec![CopyDoc {
                id: "doc-1".to_string(),
                title: "Caption".to_string(),
                path: "docs/caption.md".to_string(),
                language: None,
            }],
        },
    );

    // Mirror missing `docs/caption.md` (e.g. initialized without copy_docs)
    let mut mirror = ReadOnlyMirror::from_parts(PathBuf::from("/tmp/p"), 0, project.clone());
    let tx = zonda_ui::daemon::TxResult {
        project_dir: "/tmp/p".to_string(),
        base_revision: 0,
        revision: 1,
        diff: DocumentDiff {
            kind: DiffKind::Commit,
            label: "restore".to_string(),
            base_revision: 0,
            revision: 1,
            ops: vec![DiffOp::DocumentReplaced {
                previous: Box::new(project.clone()),
                next: Box::new(project),
                previous_copy_docs: BTreeMap::new(),
                next_copy_docs: BTreeMap::new(),
            }],
        },
    };
    assert!(
        !mirror.apply_tx_result(&tx),
        "DocumentReplaced must fail incremental apply when an attached CopyDoc is missing from local copy_docs"
    );
}

#[test]
fn copy_doc_removed_rejects_missing_local_copy_doc_so_resync_triggers() {
    let mut project = Project::new("Remove Check", "2026-12-15T00:00:00Z").expect("project");
    let comp = Composition {
        id: "comp-1".to_string(),
        name: "Static".to_string(),
        body: CompositionKind::Static {
            pages: vec![zonda_doc::Page {
                id: "page-1".to_string(),
                name: "Slide 1".to_string(),
                width: 100,
                height: 100,
                background: zonda_doc::ColorRgba::from_u8(0, 0, 0, 255),
                layers: Vec::new(),
            }],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);
    project.deliverables.insert(
        "deliv-1".to_string(),
        Deliverable {
            id: "deliv-1".to_string(),
            name: "Card".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 100,
            height: 100,
            copy_docs: vec![CopyDoc {
                id: "doc-1".to_string(),
                title: "Caption".to_string(),
                path: "docs/caption.md".to_string(),
                language: None,
            }],
        },
    );

    // Mirror initialized without `docs/caption.md` in local copy_docs map
    let mut mirror = ReadOnlyMirror::from_parts(PathBuf::from("/tmp/p"), 0, project);
    let tx = zonda_ui::daemon::TxResult {
        project_dir: "/tmp/p".to_string(),
        base_revision: 0,
        revision: 1,
        diff: DocumentDiff {
            kind: DiffKind::Undo,
            label: "remove copy doc".to_string(),
            base_revision: 0,
            revision: 1,
            ops: vec![DiffOp::CopyDocRemoved {
                deliverable_id: "deliv-1".to_string(),
                copy_doc_id: "doc-1".to_string(),
                path: "docs/caption.md".to_string(),
            }],
        },
    };
    assert!(
        !mirror.apply_tx_result(&tx),
        "CopyDocRemoved must fail incremental apply when local copy_docs lacks the removed path"
    );
}

#[test]
fn checkpoint_validation_errors_localize_cleanly_in_spanish_without_english_leakage() {
    let mut catalog = I18nCatalog::bundled().expect("bundled");
    catalog.set_locale("es").expect("set es");

    for bad in ["   ", "bad\nlabel", &"a".repeat(MAX_CHECKPOINT_LABEL_BYTES + 1)] {
        let key = checkpoint_label_error_key(bad).expect("invalid label must yield error key");
        let reason = catalog.lookup(key);
        assert_ne!(reason, key, "Spanish catalog missing key `{key}`");
        let mut args = FluentArgs::new();
        args.set("reason", reason);
        let full_msg = catalog.lookup_args("time-travel-invalid-label", &args);
        assert!(
            !full_msg.contains("checkpoint label"),
            "Spanish validation error must not leak English strings, got: `{full_msg}`"
        );
    }

    assert_eq!(
        format_snapshot_timestamp("2026-12-15T14:30:45-03:00"),
        "2026-12-15 14:30:45 -03:00"
    );
}

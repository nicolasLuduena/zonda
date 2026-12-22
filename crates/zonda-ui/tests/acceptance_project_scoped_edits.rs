//! Frozen acceptance tests for Issue #198 (an edit only ever reaches the Project it was made in):
//! - Every `BridgeCommand` that belongs to a Project names it. When that Project is not the active
//!   one by the time the bridge reaches the command, the answer is `BridgeEvent::EditRefused` with
//!   the command itself, and neither Project changes.
//! - The refused command still works: sent again with its Project open, it applies there.
//! - Commands that belong to no Project (a Global Skill toggle, listings) are never refused.
//!
//! Projects A and B share every id, path, revision number and snapshot id, so a command that
//! lands in the wrong one succeeds there and changes it. The bridge handles commands in the order
//! they were sent, so queueing a switch first is enough: no test depends on timing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use fluent_bundle::FluentArgs;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Page,
    init_project_in_dir, save_project_dir, write_copy_doc_atomic,
};
use zonda_proto::{
    AudioSynthRequest, Command as ProtoCommand, ImageGenRequest, InpaintApplyMode,
    InpaintEditRequest, InpaintMask, MatteApplyMode, MatteSegmentRequest, NormalizedMaskRect,
    Transaction, VideoGenRequest,
};
use zonda_ui::chat::{ChatAgentProfile, ChatFallbackPermissionPolicy};
use zonda_ui::copy_doc_editor::CopyDocEditorState;
use zonda_ui::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, DaemonBridge, DaemonConnection, DaemonPaths,
    ReadOnlyMirror, SecretInput, TimeTravelSnapshot,
};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::skills::SkillToggleScope;

const TITLE_A: &str = "Studio A";
const TITLE_B: &str = "Studio B";
const DELIVERABLE: &str = "deliv-1";
const COMPOSITION: &str = "comp-social";
const COPY_DOC: &str = "copy-caption";
const COPY_DOC_PATH: &str = "docs/caption.md";
const CHAT: &str = "chat-shared";
const BUILTIN_SKILL: &str = "hook-writer";
const SAVED: &str = "Text saved from the editor of one Project. ¡áéñ! 👩‍👧\n";

/// Generous, because the machine may be busy. Nothing waits this long when it works.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

// --- Fixture -------------------------------------------------------------------------------------

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(future)
}

/// Builds `bin` into the target directory this test runs from, unless it is already there.
fn ensure_built(profile_dir: &Path, package: &str, bin: &str) -> PathBuf {
    let candidate = profile_dir.join(format!("{bin}{}", std::env::consts::EXE_SUFFIX));
    if candidate.is_file() {
        return candidate;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin, "--target-dir"])
        .arg(profile_dir.parent().expect("<target>/<profile>"))
        .current_dir(root);
    if profile_dir.ends_with("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("run cargo build");
    assert!(
        candidate.is_file(),
        "building {bin} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    candidate
}

fn ensure_zondad_binary() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && Path::new(&explicit).is_file()
    {
        return PathBuf::from(explicit);
    }
    static BUILT_ZONDAD: OnceLock<PathBuf> = OnceLock::new();
    BUILT_ZONDAD
        .get_or_init(|| {
            let current = std::env::current_exe().expect("current_exe");
            let profile_dir = current
                .parent()
                .and_then(Path::parent)
                .expect("test binaries live in <profile>/deps");
            // zondad looks for the mock chat agent next to its own binary.
            ensure_built(profile_dir, "zonda-acp", "zonda-mock-acp");
            ensure_built(profile_dir, "zondad", "zondad")
        })
        .clone()
}

/// Texts of one Project: as created, after its first edit, and after the edit that was undone.
struct Texts {
    created: String,
    edited: String,
    undone: String,
}

fn texts(title: &str) -> Texts {
    Texts {
        created: format!("{title}: caption as created."),
        edited: format!("{title}: caption after the first edit."),
        undone: format!("{title}: caption of the edit that was undone."),
    }
}

fn update_caption(text: &str) -> Transaction {
    Transaction::new(
        "Save Copy Doc",
        vec![ProtoCommand::UpdateCopyDoc {
            deliverable_id: DELIVERABLE.to_string(),
            copy_doc_id: COPY_DOC.to_string(),
            content: text.to_string(),
        }],
    )
    .expect("valid transaction")
}

fn save(project_dir: &Path, text: &str) -> BridgeCommand {
    BridgeCommand::DispatchTx {
        project_dir: project_dir.to_path_buf(),
        transaction: update_caption(text),
    }
}

fn undo(project_dir: &Path) -> BridgeCommand {
    BridgeCommand::Undo {
        project_dir: project_dir.to_path_buf(),
    }
}

fn redo(project_dir: &Path) -> BridgeCommand {
    BridgeCommand::Redo {
        project_dir: project_dir.to_path_buf(),
    }
}

fn switch_to(project_dir: &Path) -> BridgeCommand {
    BridgeCommand::SwitchProject {
        path: project_dir.to_path_buf(),
    }
}

fn seed_project(dir: &Path, title: &str) -> PathBuf {
    let (dir, mut project) =
        init_project_in_dir(dir, title, "2026-12-22T00:00:00Z").expect("init project");
    project.compositions.insert(
        COMPOSITION.to_string(),
        Composition {
            id: COMPOSITION.to_string(),
            name: "Social Cut".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 1080,
                    height: 1350,
                    background: ColorRgba::from_u8(20, 24, 34, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        DELIVERABLE.to_string(),
        Deliverable {
            id: DELIVERABLE.to_string(),
            name: "Post".to_string(),
            composition_id: COMPOSITION.to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1350,
            copy_docs: vec![CopyDoc {
                id: COPY_DOC.to_string(),
                title: "Hero Caption".to_string(),
                path: COPY_DOC_PATH.to_string(),
                language: Some("en".to_string()),
            }],
        },
    );
    write_copy_doc_atomic(&dir, COPY_DOC_PATH, &texts(title).created).expect("write Copy Doc");
    save_project_dir(&dir, &project).expect("save project");
    dir
}

/// Gives a Project something to undo, something to redo, a snapshot that differs from the current
/// text, and a chat. Returns the snapshot id.
async fn seed_history(conn: &DaemonConnection, dir: &Path, title: &str) -> String {
    let texts = texts(title);
    let snapshot = conn
        .create_time_travel_snapshot(dir, "Checkpoint")
        .await
        .expect("create snapshot")
        .snapshot;
    for text in [&texts.edited, &texts.undone] {
        conn.dispatch_tx(dir, &update_caption(text))
            .await
            .expect("seed edit");
    }
    conn.undo(dir).await.expect("seed undo");
    conn.start_chat(
        dir,
        ChatAgentProfile::Mock,
        Some(CHAT),
        Some("Shared chat id"),
    )
    .await
    .expect("seed chat");
    snapshot.snapshot_id
}

/// Everything of a Project that an edit could change.
struct ProjectState {
    revision: u64,
    can_undo: bool,
    can_redo: bool,
    caption: String,
    snapshots: Vec<TimeTravelSnapshot>,
    files: BTreeMap<PathBuf, Vec<u8>>,
}

fn collect_files(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for entry in fs::read_dir(dir).expect("read project dir") {
        let path = entry.expect("dir entry").path();
        let rel = path.strip_prefix(root).expect("inside project").to_owned();
        // SQLite may rewrite its files on a plain read. What the database holds is compared
        // through the snapshot list.
        if rel.to_string_lossy().starts_with(".zonda/history.db") {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, files);
        } else {
            files.insert(rel, fs::read(&path).expect("read project file"));
        }
    }
}

struct Studio {
    /// `None` once dropped, so the bridge is gone before its daemon stops.
    bridge: Option<DaemonBridge>,
    conn: DaemonConnection,
    paths: DaemonPaths,
    dir_a: PathBuf,
    dir_b: PathBuf,
    /// The same id in A and in B.
    snapshot_id: String,
    tmp: TempDir,
}

/// Stops the daemon also when a test fails while the fixture is being built.
struct DaemonShutdownGuard<'a>(Option<&'a DaemonConnection>);

impl Drop for DaemonShutdownGuard<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.0 {
            let _ = block_on(conn.shutdown());
        }
    }
}

impl Drop for Studio {
    fn drop(&mut self) {
        self.bridge = None;
        let _ = block_on(self.conn.shutdown());
    }
}

impl Studio {
    /// A daemon with Projects A and B, and a bridge with A open.
    fn with_a_open() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let projects_dir = tmp.path().join("ZondaProjects");
        let paths = Self::paths(&tmp);
        let dir_a = seed_project(&projects_dir.join("studio-a"), TITLE_A);
        let dir_b = seed_project(&projects_dir.join("studio-b"), TITLE_B);

        let conn =
            block_on(DaemonConnection::connect_or_spawn(&paths)).expect("connect_or_spawn zondad");
        let mut guard = DaemonShutdownGuard(Some(&conn));
        let snapshot_id = block_on(async {
            // B is opened and listed once before any state is recorded, so that everything the
            // daemon creates by merely opening a Project is already there.
            for dir in [&dir_b, &dir_a] {
                conn.open_project(dir, Some(&paths.config_dir))
                    .await
                    .expect("open project");
            }
            let in_a = seed_history(&conn, &dir_a, TITLE_A).await;
            let in_b = seed_history(&conn, &dir_b, TITLE_B).await;
            assert_eq!(in_a, in_b, "fixture: both Projects must share snapshot ids");
            in_a
        });

        let (bridge, connected) =
            DaemonBridge::start(paths.clone(), Some(dir_a.clone()), ANSWER_TIMEOUT);
        match connected {
            Some(BridgeEvent::Connected {
                active_mirror: Some(mirror),
                ..
            }) => assert_eq!(mirror.project_dir(), dir_a),
            other => panic!("expected Connected with Project A, got {other:?}"),
        }
        guard.0 = None;
        drop(guard);

        let studio = Self {
            bridge: Some(bridge),
            conn,
            paths,
            dir_a,
            dir_b,
            snapshot_id,
            tmp,
        };
        for (dir, title) in [(&studio.dir_a, TITLE_A), (&studio.dir_b, TITLE_B)] {
            let state = studio.state(dir);
            assert_eq!(state.revision, 3, "fixture: revisions must be shared too");
            assert!(state.can_undo && state.can_redo, "fixture: {title}");
            assert_eq!(state.caption, texts(title).edited);
        }
        studio
    }

    fn paths(tmp: &TempDir) -> DaemonPaths {
        let paths = DaemonPaths {
            runtime_dir: tmp.path().join("runtime"),
            config_dir: tmp.path().join("config"),
            projects_dir: tmp.path().join("ZondaProjects"),
            daemon_bin_override: Some(ensure_zondad_binary()),
        };
        for dir in [&paths.runtime_dir, &paths.config_dir, &paths.projects_dir] {
            fs::create_dir_all(dir).expect("mkdir");
        }
        paths
    }

    fn bridge(&self) -> &DaemonBridge {
        self.bridge.as_ref().expect("bridge is running")
    }

    fn state(&self, dir: &Path) -> ProjectState {
        let snapshot = block_on(self.conn.snapshot(dir)).expect("project snapshot");
        let snapshots = block_on(self.conn.list_time_travel_snapshots(dir))
            .expect("list snapshots")
            .snapshots;
        let mut files = BTreeMap::new();
        collect_files(dir, dir, &mut files);
        let caption = fs::read_to_string(dir.join(COPY_DOC_PATH)).expect("read caption");
        assert_eq!(
            snapshot.copy_docs.get(COPY_DOC_PATH),
            Some(&caption),
            "the daemon and the disk must agree"
        );
        ProjectState {
            revision: snapshot.revision,
            can_undo: snapshot.can_undo,
            can_redo: snapshot.can_redo,
            caption,
            snapshots,
            files,
        }
    }

    fn ask(&self, command: BridgeCommand) -> BridgeEvent {
        let sent = format!("{command:?}");
        self.bridge()
            .send_blocking(command, ANSWER_TIMEOUT)
            .unwrap_or_else(|| panic!("no answer to {sent}"))
    }

    /// Sends `command` and requires it back untouched.
    fn ask_refused(&self, command: BridgeCommand) -> BridgeCommand {
        let sent = format!("{command:?}");
        match self.ask(command) {
            BridgeEvent::EditRefused { command } => {
                assert_eq!(
                    format!("{command:?}"),
                    sent,
                    "the command must come back untouched"
                );
                *command
            }
            other => panic!("expected EditRefused for {sent}, got {other:?}"),
        }
    }

    /// Sends an edit and requires the synced mirror of `dir` as the answer.
    fn ask_synced(&self, command: BridgeCommand, dir: &Path) -> ReadOnlyMirror {
        let sent = format!("{command:?}");
        match self.ask(command) {
            BridgeEvent::MirrorSynced { mirror, .. } => {
                assert_eq!(mirror.project_dir(), dir);
                mirror
            }
            other => panic!("expected MirrorSynced for {sent}, got {other:?}"),
        }
    }

    /// Requires `dir` to be open after a switch.
    fn ask_switched(&self, dir: &Path) -> ReadOnlyMirror {
        match self.ask(switch_to(dir)) {
            BridgeEvent::ProjectsUpdated {
                active_mirror: Some(mirror),
                ..
            } => {
                assert_eq!(mirror.project_dir(), dir);
                mirror
            }
            other => panic!("expected ProjectsUpdated, got {other:?}"),
        }
    }
}

fn assert_unchanged(before: &ProjectState, after: &ProjectState, what: &str) {
    assert_eq!(after.caption, before.caption, "{what}: Copy Doc text");
    assert_eq!(after.revision, before.revision, "{what}: revision");
    assert_eq!(
        (after.can_undo, after.can_redo),
        (before.can_undo, before.can_redo),
        "{what}: undo and redo"
    );
    assert_eq!(after.snapshots, before.snapshots, "{what}: snapshots");
    let changed: BTreeSet<&PathBuf> = before
        .files
        .keys()
        .chain(after.files.keys())
        .filter(|path| before.files.get(*path) != after.files.get(*path))
        .collect();
    assert!(changed.is_empty(), "{what}: files changed: {changed:?}");
}

/// Every command that names a Project, all made in `dir`, aimed at things that exist in both
/// Projects wherever that is possible. The untracked `DispatchTranscriptCut` is not here: it has
/// its own answer.
fn project_commands(studio: &Studio, dir: &Path) -> Vec<BridgeCommand> {
    let project_dir = dir.to_path_buf();
    let import_source = studio.tmp.path().join("import-me.png");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/a2_sample_quad.png"),
        &import_source,
    )
    .expect("copy fixture image");
    let audio = AudioSynthRequest {
        text: Some("Hello".to_string()),
        copy_doc_path: None,
        language: "en".to_string(),
        tool_id: None,
        voice_id: None,
        speed: None,
        deliverable_id: None,
        track_id: None,
        timeline_start_ticks: None,
    };
    vec![
        save(dir, SAVED),
        undo(dir),
        redo(dir),
        BridgeCommand::DispatchTranscriptCutTracked {
            project_dir: project_dir.clone(),
            transaction: update_caption(SAVED),
            request_id: 11,
        },
        BridgeCommand::ApplyBrandKit {
            project_dir: project_dir.clone(),
            brand_kit_id: "zonda.brand.cobalt-signal".to_string(),
        },
        BridgeCommand::ApplyPlatformPreset {
            project_dir: project_dir.clone(),
            composition_id: COMPOSITION.to_string(),
            preset_id: "9:16".to_string(),
        },
        BridgeCommand::InstantiateCopyTemplate {
            project_dir: project_dir.clone(),
            deliverable_id: DELIVERABLE.to_string(),
            template_id: "reels-caption".to_string(),
            copy_doc_id: None,
            language: Some("en".to_string()),
        },
        BridgeCommand::ToggleSkill {
            project_dir: Some(project_dir.clone()),
            skill_id: BUILTIN_SKILL.to_string(),
            enabled: false,
            scope: SkillToggleScope::Project,
            request_gen: 5,
        },
        BridgeCommand::CreateSnapshot {
            project_dir: project_dir.clone(),
            label: "Made in the other Project".to_string(),
        },
        BridgeCommand::RestoreSnapshot {
            project_dir: project_dir.clone(),
            snapshot_id: studio.snapshot_id.clone(),
        },
        BridgeCommand::UndoChatTurn {
            project_dir: project_dir.clone(),
            thread_id: CHAT.to_string(),
            turn_id: "turn-1".to_string(),
            pre_revision: 1,
        },
        BridgeCommand::StartExportJob {
            project_dir: project_dir.clone(),
            deliverable_id: DELIVERABLE.to_string(),
            format: ExportFormat::Png,
            output_name: None,
        },
        BridgeCommand::CancelExportJob {
            project_dir: project_dir.clone(),
            job_id: "job-1".to_string(),
        },
        BridgeCommand::ImportMedia {
            project_dir: project_dir.clone(),
            source_path: import_source,
        },
        BridgeCommand::RelinkMissingMedia {
            project_dir: project_dir.clone(),
            search_dir: studio.tmp.path().to_path_buf(),
            require_checksum_match: false,
        },
        BridgeCommand::ConsolidateMedia {
            project_dir: project_dir.clone(),
            media_ids: Vec::new(),
        },
        BridgeCommand::CancelMediaJob {
            project_dir: project_dir.clone(),
            job_id: "job-1".to_string(),
        },
        BridgeCommand::SelectChatThread {
            project_dir: project_dir.clone(),
            thread_id: CHAT.to_string(),
        },
        BridgeCommand::StartChatThread {
            project_dir: project_dir.clone(),
            profile: ChatAgentProfile::Mock,
            thread_id: Some("chat-new".to_string()),
            title: None,
        },
        BridgeCommand::SendChatPrompt {
            project_dir: project_dir.clone(),
            existing_thread_id: Some(CHAT.to_string()),
            create_thread_id: None,
            profile: ChatAgentProfile::Mock,
            prompt: "Rewrite the caption".to_string(),
            attachments: Vec::new(),
            workspace_context: None,
        },
        BridgeCommand::SetChatConfig {
            project_dir: project_dir.clone(),
            thread_id: CHAT.to_string(),
            profile: ChatAgentProfile::Mock,
            config_id: None,
            value: None,
            fallback_permission_policy: Some(ChatFallbackPermissionPolicy::AutoApprove),
        },
        BridgeCommand::CancelChatTurn {
            project_dir: project_dir.clone(),
            thread_id: CHAT.to_string(),
        },
        BridgeCommand::AnswerChatPermission {
            project_dir: project_dir.clone(),
            thread_id: CHAT.to_string(),
            request_id: "request-1".to_string(),
            option_id: Some("allow".to_string()),
        },
        BridgeCommand::AudioSynth {
            project_dir: project_dir.clone(),
            request: audio.clone(),
        },
        BridgeCommand::AudioSynthTracked {
            project_dir: project_dir.clone(),
            request_id: 12,
            request: audio,
        },
        BridgeCommand::StartMatteSegmentJob {
            project_dir: project_dir.clone(),
            request: MatteSegmentRequest {
                asset_id: Some("media-1".to_string()),
                composition_id: None,
                page_id: None,
                layer_id: None,
                tool_id: None,
                foreground_hint: None,
                apply_mode: MatteApplyMode::default(),
            },
        },
        BridgeCommand::StartImageGen {
            project_dir: project_dir.clone(),
            request: ImageGenRequest {
                tool_id: None,
                prompt: "A cobalt sky".to_string(),
                negative_prompt: None,
                width: None,
                height: None,
                aspect_ratio: None,
                seed: None,
                reference_asset_ids: Vec::new(),
                placement: None,
            },
        },
        BridgeCommand::StartVideoGen {
            project_dir: project_dir.clone(),
            request: VideoGenRequest {
                tool_id: None,
                prompt: "Slow clouds".to_string(),
                reference_image_asset_id: None,
                end_frame_asset_id: None,
                aspect_ratio: None,
                duration_secs: None,
                seed: None,
                deliverable_id: None,
                track_id: None,
                timeline_start_ticks: None,
            },
        },
        BridgeCommand::StartInpaintEdit {
            project_dir,
            request: InpaintEditRequest {
                asset_id: Some("media-1".to_string()),
                composition_id: None,
                page_id: None,
                layer_id: None,
                tool_id: None,
                mask: InpaintMask::NormalizedRects {
                    rects: vec![NormalizedMaskRect {
                        x: 0.1,
                        y: 0.1,
                        width: 0.5,
                        height: 0.5,
                    }],
                },
                prompt: None,
                seed: None,
                apply_mode: InpaintApplyMode::default(),
            },
        },
    ]
}

// --- Switch followed by Save, Undo and Redo ------------------------------------------------------

#[test]
fn a_save_queued_behind_a_switch_is_refused_and_can_be_sent_again_to_its_own_project() {
    let studio = Studio::with_a_open();
    let (a0, b0) = (studio.state(&studio.dir_a), studio.state(&studio.dir_b));

    // The user clicks Project B and presses Save before the screen changes.
    studio.bridge().send_async(switch_to(&studio.dir_b));
    let refused = studio.ask_refused(save(&studio.dir_a, SAVED));
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B after the refusal");
    assert_unchanged(&a0, &studio.state(&studio.dir_a), "A after the refusal");

    // Refusing A's edit must not get in the way of B's own.
    let text_b = "Saved in B, for B.";
    let mirror = studio.ask_synced(save(&studio.dir_b, text_b), &studio.dir_b);
    assert_eq!(mirror.copy_docs()[COPY_DOC_PATH], text_b);
    let b1 = studio.state(&studio.dir_b);
    assert_eq!(
        (b1.caption.as_str(), b1.revision),
        (text_b, b0.revision + 1)
    );
    assert_unchanged(&a0, &studio.state(&studio.dir_a), "A after a save in B");

    studio.ask_switched(&studio.dir_a);
    let mirror = studio.ask_synced(refused, &studio.dir_a);
    assert_eq!(mirror.copy_docs()[COPY_DOC_PATH], SAVED);
    let a1 = studio.state(&studio.dir_a);
    assert_eq!((a1.caption.as_str(), a1.revision), (SAVED, a0.revision + 1));
    assert_unchanged(&b1, &studio.state(&studio.dir_b), "B after A's late save");
}

#[test]
fn undo_and_redo_queued_behind_a_switch_never_step_through_the_other_projects_history() {
    let studio = Studio::with_a_open();
    let (a0, b0) = (studio.state(&studio.dir_a), studio.state(&studio.dir_b));

    studio.bridge().send_async(switch_to(&studio.dir_b));
    let refused_undo = studio.ask_refused(undo(&studio.dir_a));
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B after A's Undo");

    // Once more with a fresh switch in front of Redo: B has something to redo as well.
    studio.ask_switched(&studio.dir_a);
    studio.bridge().send_async(switch_to(&studio.dir_b));
    let refused_redo = studio.ask_refused(redo(&studio.dir_a));
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B after A's Redo");
    assert_unchanged(&a0, &studio.state(&studio.dir_a), "A after both");

    // B's own history still works.
    studio.ask_synced(redo(&studio.dir_b), &studio.dir_b);
    assert_eq!(
        studio.state(&studio.dir_b).caption,
        texts(TITLE_B).undone,
        "Redo named for B"
    );
    studio.ask_synced(undo(&studio.dir_b), &studio.dir_b);
    let b1 = studio.state(&studio.dir_b);
    assert_eq!(b1.caption, texts(TITLE_B).edited, "Undo named for B");
    assert_unchanged(&a0, &studio.state(&studio.dir_a), "A after B's history");

    // The refused commands step through A's history, and only there.
    studio.ask_switched(&studio.dir_a);
    studio.ask_synced(refused_redo, &studio.dir_a);
    assert_eq!(studio.state(&studio.dir_a).caption, texts(TITLE_A).undone);
    studio.ask_synced(refused_undo, &studio.dir_a);
    assert_eq!(studio.state(&studio.dir_a).caption, texts(TITLE_A).edited);
    assert_unchanged(&b1, &studio.state(&studio.dir_b), "B after A's history");
}

#[test]
fn queued_edits_are_answered_in_order_through_the_event_inbox() {
    let studio = Studio::with_a_open();
    let (a0, b0) = (studio.state(&studio.dir_a), studio.state(&studio.dir_b));
    let bridge = studio.bridge();
    drop(bridge.drain_events());

    let edits = [
        save(&studio.dir_a, SAVED),
        undo(&studio.dir_a),
        redo(&studio.dir_a),
        BridgeCommand::RestoreSnapshot {
            project_dir: studio.dir_a.clone(),
            snapshot_id: studio.snapshot_id.clone(),
        },
    ];
    let sent: Vec<String> = edits.iter().map(|cmd| format!("{cmd:?}")).collect();
    bridge.send_async(switch_to(&studio.dir_b));
    for edit in edits {
        bridge.send_async(edit);
    }
    // Answered only after everything queued before it, whose events are in the inbox by then.
    let listed = studio.ask(BridgeCommand::ListExportJobs);
    assert!(
        matches!(&listed, BridgeEvent::ExportJobsLoaded { jobs } if jobs.is_empty()),
        "a listing belongs to no Project and must be answered, got {listed:?}"
    );

    let mut switched = false;
    let mut refused = Vec::new();
    for event in bridge.drain_events() {
        match event {
            BridgeEvent::ProjectsUpdated {
                active_mirror: Some(mirror),
                ..
            } => {
                assert_eq!(mirror.project_dir(), studio.dir_b);
                switched = true;
            }
            BridgeEvent::EditRefused { command } => {
                assert!(switched, "a refusal must follow the switch that caused it");
                refused.push(format!("{command:?}"));
            }
            BridgeEvent::MirrorSynced { .. }
            | BridgeEvent::SnapshotRestored { .. }
            | BridgeEvent::ActionError { .. }
            | BridgeEvent::Disconnected { .. } => panic!("unexpected {event:?}"),
            _ => {}
        }
    }
    assert_eq!(refused, sent, "one refusal per edit, in the order sent");
    assert_unchanged(&a0, &studio.state(&studio.dir_a), "A");
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B");
}

#[test]
fn an_edit_applies_when_its_project_is_open_again_by_the_time_it_runs() {
    let studio = Studio::with_a_open();
    let b0 = studio.state(&studio.dir_b);

    studio.bridge().send_async(switch_to(&studio.dir_b));
    studio.bridge().send_async(switch_to(&studio.dir_a));
    studio.ask_synced(save(&studio.dir_a, SAVED), &studio.dir_a);

    assert_eq!(studio.state(&studio.dir_a).caption, SAVED);
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B");
}

#[test]
fn a_refused_save_stays_an_unsaved_draft_of_its_own_project() {
    let studio = Studio::with_a_open();
    let mirror_a = block_on(ReadOnlyMirror::baseline(&studio.conn, &studio.dir_a)).expect("A");
    let mut editor = CopyDocEditorState::new();
    editor.sync_with_mirror(&mirror_a, Some(DELIVERABLE), false);
    editor.set_draft_content(SAVED.to_string());
    let transaction = editor
        .build_save_transaction("Save".to_string())
        .expect("save transaction");

    studio.bridge().send_async(switch_to(&studio.dir_b));
    let refused = studio.ask_refused(BridgeCommand::DispatchTx {
        project_dir: studio.dir_a.clone(),
        transaction,
    });

    let mirror_b = block_on(ReadOnlyMirror::baseline(&studio.conn, &studio.dir_b)).expect("B");
    editor.clear_for_project_switch();
    editor.sync_with_mirror(&mirror_b, Some(DELIVERABLE), false);
    assert_eq!(editor.draft_content(), texts(TITLE_B).edited);
    assert!(!editor.is_dirty(), "B never had unsaved text");
    let drafts = editor.recoverable_drafts();
    assert_eq!(drafts.len(), 1);
    assert_eq!(
        (drafts[0].text.as_str(), drafts[0].project_title.as_str()),
        (SAVED, TITLE_A)
    );

    let mirror_a = studio.ask_switched(&studio.dir_a);
    editor.clear_for_project_switch();
    editor.sync_with_mirror(&mirror_a, Some(DELIVERABLE), false);
    assert_eq!(editor.draft_content(), SAVED);
    assert!(editor.is_dirty(), "the text was never saved");

    let saved = studio.ask_synced(refused, &studio.dir_a);
    editor.sync_with_mirror(&saved, Some(DELIVERABLE), false);
    assert_eq!(editor.committed_content(), SAVED);
    assert!(!editor.is_dirty());
    assert!(!editor.has_any_dirty_draft());
}

// --- Every other command that belongs to a Project -----------------------------------------------

#[test]
fn every_project_command_queued_behind_a_switch_is_refused_and_changes_neither_project() {
    let studio = Studio::with_a_open();
    let commands = project_commands(&studio, &studio.dir_a);
    let (a0, b0) = (studio.state(&studio.dir_a), studio.state(&studio.dir_b));

    studio.bridge().send_async(switch_to(&studio.dir_b));
    for command in commands {
        assert_eq!(command.project_dir(), Some(studio.dir_a.as_path()));
        studio.ask_refused(command);
    }

    for (dir, before, name) in [(&studio.dir_a, &a0, "A"), (&studio.dir_b, &b0, "B")] {
        assert_unchanged(before, &studio.state(dir), name);
        assert_eq!(
            block_on(studio.conn.list_exports(dir)).expect("exports"),
            vec![],
            "{name}: no export may have started"
        );
        assert_eq!(
            block_on(studio.conn.list_media_jobs(dir)).expect("media jobs"),
            vec![],
            "{name}: no media job may have started"
        );
    }
    assert!(
        !studio.paths.config_dir.join("skills-state.json").exists(),
        "a refused Project toggle must not become a Global one"
    );
}

#[test]
fn an_untracked_transcript_cut_keeps_its_own_error() {
    let studio = Studio::with_a_open();
    let (a0, b0) = (studio.state(&studio.dir_a), studio.state(&studio.dir_b));

    studio.bridge().send_async(switch_to(&studio.dir_b));
    let answer = studio.ask(BridgeCommand::DispatchTranscriptCut {
        project_dir: studio.dir_a.clone(),
        transaction: update_caption(SAVED),
    });
    assert!(
        matches!(
            answer,
            BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::TranscriptCut,
                ..
            }
        ),
        "got {answer:?}"
    );
    assert_unchanged(&a0, &studio.state(&studio.dir_a), "A");
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B");
}

#[test]
fn a_global_skill_toggle_is_applied_whatever_project_is_open() {
    let studio = Studio::with_a_open();
    let (a0, b0) = (studio.state(&studio.dir_a), studio.state(&studio.dir_b));
    let toggle = |scope, project_dir: &Path, enabled| BridgeCommand::ToggleSkill {
        project_dir: Some(project_dir.to_path_buf()),
        skill_id: BUILTIN_SKILL.to_string(),
        enabled,
        scope,
        request_gen: 8,
    };
    let assert_toggled = |answer: BridgeEvent, enabled: bool| match answer {
        BridgeEvent::SkillToggled {
            skill_id,
            catalog,
            request_gen: 8,
            ..
        } => {
            assert_eq!(skill_id, BUILTIN_SKILL);
            let skill = catalog
                .skills
                .iter()
                .find(|skill| skill.id == BUILTIN_SKILL)
                .expect("built-in Skill is listed");
            assert_eq!(skill.enabled, enabled);
        }
        other => panic!("expected SkillToggled, got {other:?}"),
    };

    studio.bridge().send_async(switch_to(&studio.dir_b));
    let answer = studio.ask(toggle(SkillToggleScope::Global, &studio.dir_a, false));
    assert_toggled(answer, false);
    let saved = fs::read_to_string(studio.paths.config_dir.join("skills-state.json"))
        .expect("the toggle is written to the user's config");
    assert!(saved.contains(BUILTIN_SKILL));
    assert_unchanged(&a0, &studio.state(&studio.dir_a), "A");
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B");

    let answer = studio.ask(toggle(SkillToggleScope::Global, &studio.dir_a, true));
    assert_toggled(answer, true);

    // The same toggle for one Project is that Project's edit.
    studio.ask_refused(toggle(SkillToggleScope::Project, &studio.dir_a, false));
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B");
    let answer = studio.ask(toggle(SkillToggleScope::Project, &studio.dir_b, false));
    assert_toggled(answer, false);
    assert_eq!(studio.state(&studio.dir_b).revision, b0.revision + 1);
    assert_unchanged(&a0, &studio.state(&studio.dir_a), "A");
}

// --- Other ways the active Project changes -------------------------------------------------------

#[test]
fn opening_a_folder_or_creating_a_project_refuses_edits_of_the_one_left_behind() {
    let studio = Studio::with_a_open();
    let (a0, b0) = (studio.state(&studio.dir_a), studio.state(&studio.dir_b));

    studio.bridge().send_async(BridgeCommand::OpenFolder {
        path: studio.dir_b.clone(),
    });
    studio.ask_refused(save(&studio.dir_a, SAVED));

    studio.ask_switched(&studio.dir_a);
    studio
        .bridge()
        .send_async(BridgeCommand::NewDefaultProject {
            name: "Brand New".to_string(),
        });
    studio.ask_refused(save(&studio.dir_a, SAVED));
    // B was never the Project before the new one either.
    studio.ask_refused(save(&studio.dir_b, SAVED));

    assert_unchanged(&a0, &studio.state(&studio.dir_a), "A");
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B");
}

#[test]
fn a_switch_to_a_folder_that_fails_to_open_keeps_the_project_and_applies_its_edit() {
    let studio = Studio::with_a_open();
    let b0 = studio.state(&studio.dir_b);
    let empty = studio.tmp.path().join("not-a-project");
    fs::create_dir_all(&empty).expect("mkdir");
    drop(studio.bridge().drain_events());

    studio.bridge().send_async(switch_to(&empty));
    studio.ask_synced(save(&studio.dir_a, SAVED), &studio.dir_a);

    assert!(
        studio.bridge().drain_events().iter().any(|event| matches!(
            event,
            BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::OpenProject,
                ..
            }
        )),
        "the failed switch is reported"
    );
    assert_eq!(studio.state(&studio.dir_a).caption, SAVED);
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B");
}

async fn mcp_switch_project(conn: &DaemonConnection, project_dir: &Path) {
    let discovery = conn.discovery();
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", discovery.port))
        .await
        .expect("connect to zondad");
    let (mut sender, driver) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = driver.await;
    });
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "switch_project",
            "arguments": { "project_dir": project_dir.to_string_lossy() },
        }
    });
    let request = hyper::Request::builder()
        .method(hyper::Method::POST)
        .uri("/v1/mcp")
        .header("host", format!("127.0.0.1:{}", discovery.port))
        .header("authorization", format!("Bearer {}", discovery.token))
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .expect("build request");
    let response = sender.send_request(request).await.expect("send request");
    assert!(response.status().is_success());
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("read response")
        .to_bytes();
    let answer: Value = serde_json::from_slice(&bytes).expect("JSON-RPC response");
    assert_eq!(answer["result"]["isError"], json!(false), "got {answer}");
}

#[test]
fn a_switch_made_by_an_agent_refuses_edits_of_the_project_left_behind() {
    let studio = Studio::with_a_open();
    let (a0, b0) = (studio.state(&studio.dir_a), studio.state(&studio.dir_b));

    block_on(mcp_switch_project(&studio.conn, &studio.dir_b));
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    let switched = |event: &BridgeEvent| {
        matches!(
            event,
            BridgeEvent::ProjectsUpdated { active_mirror: Some(mirror), .. }
                if mirror.project_dir() == studio.dir_b
        )
    };
    while !studio.bridge().drain_events().iter().any(switched) {
        assert!(Instant::now() < deadline, "the bridge never switched to B");
        std::thread::sleep(Duration::from_millis(20));
    }

    let refused = studio.ask_refused(save(&studio.dir_a, SAVED));
    studio.ask_refused(undo(&studio.dir_a));
    assert_unchanged(&a0, &studio.state(&studio.dir_a), "A");
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B");

    studio.ask_switched(&studio.dir_a);
    studio.ask_synced(refused, &studio.dir_a);
    assert_eq!(studio.state(&studio.dir_a).caption, SAVED);
    assert_unchanged(&b0, &studio.state(&studio.dir_b), "B");
}

#[test]
fn an_edit_is_refused_when_no_project_is_open() {
    let tmp = TempDir::new().expect("tempdir");
    let paths = Studio::paths(&tmp);
    let dir = seed_project(&paths.projects_dir.join("studio-a"), TITLE_A);
    let conn = block_on(DaemonConnection::connect_or_spawn(&paths)).expect("spawn zondad");
    let guard = DaemonShutdownGuard(Some(&conn));

    // The config directory is new, so there is no recent Project to fall back to.
    let (bridge, connected) = DaemonBridge::start(paths.clone(), None, ANSWER_TIMEOUT);
    assert!(
        matches!(
            connected,
            Some(BridgeEvent::Connected {
                active_mirror: None,
                ..
            })
        ),
        "got {connected:?}"
    );
    for command in [
        save(&dir, SAVED),
        undo(&dir),
        redo(&dir),
        BridgeCommand::CreateSnapshot {
            project_dir: dir.clone(),
            label: "Nothing open".to_string(),
        },
    ] {
        let sent = format!("{command:?}");
        match bridge.send_blocking(command, ANSWER_TIMEOUT) {
            Some(BridgeEvent::EditRefused { command }) => {
                assert_eq!(format!("{command:?}"), sent);
            }
            other => panic!("expected EditRefused for {sent}, got {other:?}"),
        }
    }
    assert_eq!(
        fs::read_to_string(dir.join(COPY_DOC_PATH)).expect("read caption"),
        texts(TITLE_A).created
    );
    drop(bridge);
    drop(guard);
}

// --- `BridgeCommand::project_dir` and the messages -----------------------------------------------

#[test]
fn commands_that_belong_to_no_project_name_none() {
    let dir = Path::new("/zonda-tests/project-a");
    let global_toggle = |project_dir| BridgeCommand::ToggleSkill {
        project_dir,
        skill_id: BUILTIN_SKILL.to_string(),
        enabled: false,
        scope: SkillToggleScope::Global,
        request_gen: 1,
    };
    for command in [
        global_toggle(Some(dir.to_path_buf())),
        global_toggle(None),
        // Naming a Project to open is not an edit of it.
        switch_to(dir),
        BridgeCommand::OpenFolder {
            path: dir.to_path_buf(),
        },
        BridgeCommand::NewDefaultProject {
            name: "New".to_string(),
        },
        BridgeCommand::RefreshProjects,
        BridgeCommand::FetchCommands,
        BridgeCommand::ReloadPlugins,
        BridgeCommand::FetchSkills { request_gen: 1 },
        BridgeCommand::FetchSnapshots,
        BridgeCommand::ListExportJobs,
        BridgeCommand::ListMediaJobs,
        BridgeCommand::ListMediaTools,
        BridgeCommand::LoadChatState {
            locale: "en".to_string(),
            preferred_thread_id: None,
        },
        BridgeCommand::RefreshChatThread {
            thread_id: CHAT.to_string(),
        },
        BridgeCommand::CheckChatAgent {
            profile: ChatAgentProfile::Mock,
        },
        BridgeCommand::FetchExternalMcpServers,
        BridgeCommand::ToggleExternalMcpServer {
            name: "server".to_string(),
            enabled: true,
        },
        BridgeCommand::ListSecrets,
        BridgeCommand::SetSecret {
            key: "OPENAI_API_KEY".to_string(),
            value: SecretInput::new("sk-test"),
        },
    ] {
        assert_eq!(command.project_dir(), None, "{command:?}");
    }

    // The one Project command the table of refusals leaves out.
    let cut = BridgeCommand::DispatchTranscriptCut {
        project_dir: dir.to_path_buf(),
        transaction: update_caption(SAVED),
    };
    assert_eq!(cut.project_dir(), Some(dir));
}

#[test]
fn fluent_catalog_names_the_project_of_a_refused_edit_in_en_and_es() {
    const EDIT: &str = "edit-refused-other-project";
    const COPY_DOC_SAVE: &str = "copy-doc-save-refused-other-project";
    let catalog = I18nCatalog::bundled().expect("bundled en/es catalog");
    let mut args = FluentArgs::new();
    args.set("project", TITLE_A);

    for key in [EDIT, COPY_DOC_SAVE] {
        for locale in ["en", "es"] {
            assert!(
                catalog.lookup_exact_locale(locale, key).is_some(),
                "{locale} Fluent catalog missing `{key}`"
            );
            let text = catalog.lookup_for(locale, key, Some(&args));
            assert!(
                text.contains(TITLE_A),
                "{locale}: `{TITLE_A}` not in `{text}`"
            );
        }
        assert_ne!(
            catalog.lookup_for("en", key, Some(&args)),
            catalog.lookup_for("es", key, Some(&args)),
            "`{key}` must be translated"
        );
    }
    for locale in ["en", "es"] {
        assert_ne!(
            catalog.lookup_for(locale, EDIT, Some(&args)),
            catalog.lookup_for(locale, COPY_DOC_SAVE, Some(&args)),
            "{locale}: a refused Copy Doc save must also say that its text is kept"
        );
    }
}

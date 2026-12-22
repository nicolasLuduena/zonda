//! Ticket #182: `zonda import` and `zonda snapshot create|ls|restore` never lose anybody's work.
//!
//! - With a daemon running they edit through it, so connected clients get a `Diff` and nothing the
//!   daemon holds is overwritten.
//! - Without one they start none, and still record a revision and an undo entry.
//! - Commands that run at the same time all land, in whatever order they run.
//! - A refused or failed import leaves the Project as it was.
//! - What the commands print does not depend on whether a daemon runs.
//!
//! Every daemon here runs inside the test process, in its own temporary runtime folder.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, INTERNALS_DIR_NAME, PROJECT_FILE_NAME, Project, init_project_in_dir,
    load_project_dir, sha256_file,
};
use zonda_engine::{ProjectEngine, SnapshotKind, SnapshotMetadata, UNDO_HISTORY_FILE_NAME};
use zonda_proto::{Command as ProtoCommand, DocumentDiff, Transaction};
use zondad::{
    DISCOVERY_FILE_NAME, DaemonClient, DaemonConfig, RunningDaemon, WsEventStream, WsServerMessage,
    start_daemon,
};

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";
const CONCURRENT_COMMANDS: usize = 8;

/// A Project named `proj` with its own daemon folders.
struct Sandbox {
    root: PathBuf,
    /// Canonical path of the Project.
    project: PathBuf,
    daemon: Option<RunningDaemon>,
    _tmp: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let root = fs::canonicalize(tmp.path()).expect("canonical tempdir");
        for dir in ["rt", "cfg", "projects", "sources"] {
            fs::create_dir(root.join(dir)).expect("mkdir");
        }
        #[cfg(unix)]
        set_mode(&root.join("rt"), 0o700);
        let (project, _) =
            init_project_in_dir(&root.join("proj"), "CLI edits", TIMESTAMP).expect("init Project");
        Self {
            root,
            project,
            daemon: None,
            _tmp: tmp,
        }
    }

    async fn with_daemon(with_daemon: bool) -> Self {
        let mut sandbox = Self::new();
        if with_daemon {
            sandbox.start_daemon().await;
        }
        sandbox
    }

    fn runtime_dir(&self) -> PathBuf {
        self.root.join("rt")
    }

    async fn start_daemon(&mut self) -> DaemonClient {
        let daemon = start_daemon(DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir: self.runtime_dir(),
            config_dir: Some(self.root.join("cfg")),
            projects_dir: Some(self.root.join("projects")),
        })
        .await
        .expect("start daemon");
        let client = DaemonClient::from_discovery(daemon.discovery().clone());
        self.daemon = Some(daemon);
        client
    }

    /// Stops the daemon, or checks that no command started one when there was none.
    async fn finish(mut self) {
        match self.daemon.take() {
            Some(daemon) => daemon.shutdown().await.expect("shutdown"),
            None => self.assert_no_daemon_started(),
        }
    }

    fn assert_no_daemon_started(&self) {
        assert!(
            !self.runtime_dir().join(DISCOVERY_FILE_NAME).exists(),
            "the command started a daemon"
        );
    }

    /// `zonda` with this sandbox's folders, run from the folder that holds the Project.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zonda"));
        command
            .args(args)
            .current_dir(&self.root)
            .env("ZONDA_RUNTIME_DIR", self.runtime_dir())
            .env("ZONDA_CONFIG_DIR", self.root.join("cfg"))
            .env("ZONDA_PROJECTS_DIR", self.root.join("projects"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("run zonda")
    }

    /// Runs a command that has to succeed and returns its stdout and stderr.
    fn ok(&self, args: &[&str]) -> (String, String) {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        (
            String::from_utf8(output.stdout).expect("stdout"),
            String::from_utf8(output.stderr).expect("stderr"),
        )
    }

    fn refused(&self, args: &[&str]) {
        let output = self.run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert!(!stderr.trim().is_empty(), "{args:?} says nothing");
        assert!(!stderr.contains("panicked at"), "{stderr}");
    }

    fn snapshot_json(&self, args: &[&str]) -> SnapshotMetadata {
        let (stdout, _) = self.ok(args);
        serde_json::from_str(&stdout).expect("SnapshotMetadata")
    }

    /// Writes an image that differs from every image with another `shade`.
    fn image(&self, relative: &str, shade: u8) -> PathBuf {
        let mut bytes = fs::read(fixture("image_quad.bmp")).expect("fixture");
        *bytes.last_mut().expect("pixels") = shade;
        let path = self.root.join("sources").join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, bytes).expect("write image");
        path
    }

    fn project_on_disk(&self) -> Project {
        load_project_dir(&self.project).expect("load Project").1
    }

    /// What an import may change: `zonda.json`, the undo history and the files in `assets/`, the
    /// last as checksums.
    fn files(&self) -> BTreeMap<PathBuf, String> {
        let mut paths = vec![
            self.project.join(PROJECT_FILE_NAME),
            self.project
                .join(INTERNALS_DIR_NAME)
                .join(UNDO_HISTORY_FILE_NAME),
        ];
        let mut folders = vec![self.project.join(ASSETS_DIR_NAME)];
        while let Some(folder) = folders.pop() {
            let Ok(entries) = fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    paths.push(path);
                }
            }
        }
        paths
            .into_iter()
            .filter_map(|path| {
                let content = match path.extension().and_then(|name| name.to_str()) {
                    Some("json") => fs::read_to_string(&path).ok()?,
                    _ => sha256_file(&path).ok()?,
                };
                Some((path, content))
            })
            .collect()
    }

    /// Every source is one Smart Media with its own asset file that has the source's bytes, and
    /// `assets/` holds nothing else.
    fn assert_media_match(&self, sources: &[PathBuf]) {
        let project = self.project_on_disk();
        let mut expected: Vec<String> = sources
            .iter()
            .map(|source| sha256_file(source).expect("source sha"))
            .collect();
        expected.sort();
        let mut stored = Vec::new();
        let mut asset_paths = BTreeSet::new();
        for (id, media) in &project.media {
            assert_eq!(id, &media.id);
            let on_disk = sha256_file(&self.project.join(&media.asset_path)).expect("asset sha");
            assert_eq!(on_disk, media.sha256, "{id}");
            asset_paths.insert(self.project.join(&media.asset_path));
            stored.push(on_disk);
        }
        stored.sort();
        assert_eq!(stored, expected);
        assert_eq!(asset_paths.len(), sources.len(), "{asset_paths:?}");
        let on_disk: BTreeSet<PathBuf> = fs::read_dir(self.project.join(ASSETS_DIR_NAME))
            .expect("assets")
            .map(|entry| entry.expect("entry").path())
            .collect();
        assert_eq!(on_disk, asset_paths);
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            let _ = daemon.shutdown_handle().send(true);
        } else if self.runtime_dir().join(DISCOVERY_FILE_NAME).exists() {
            // A command started a daemon here that nothing else would stop.
            let _ = self.run(&["daemon", "stop"]);
        }
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set permissions");
}

fn fixture(relative: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(relative);
    fs::canonicalize(path).expect("fixture")
}

fn text(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

fn write_doc(name: &str) -> Transaction {
    Transaction::single(
        "Write a Copy Doc",
        ProtoCommand::UpsertCopyDoc {
            path: format!("docs/{name}.md"),
            content: format!("# {name}\n"),
        },
    )
    .expect("tx")
}

/// Runs every command at once and returns the outputs, in the order of `commands`.
fn run_together(commands: Vec<Command>) -> Vec<Output> {
    let children: Vec<_> = commands
        .into_iter()
        .map(|mut command| {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn zonda")
        })
        .collect();
    children
        .into_iter()
        .map(|child| child.wait_with_output().expect("wait for zonda"))
        .collect()
}

async fn subscribe(client: &DaemonClient, project: &Path) -> WsEventStream {
    let mut ws = client.connect_ws(Some(project)).await.expect("connect WS");
    let hello = tokio::time::timeout(Duration::from_secs(30), ws.next_message())
        .await
        .expect("Hello in time")
        .expect("open WS")
        .expect("decode");
    assert!(matches!(hello, WsServerMessage::Hello { .. }), "{hello:?}");
    ws
}

/// The next edit the subscriber hears of. A request to resync means somebody wrote the Project
/// behind the daemon's back.
async fn next_diff(ws: &mut WsEventStream) -> (u64, u64, DocumentDiff) {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(30), ws.next_message())
            .await
            .expect("an edit in time")
            .expect("open WS")
            .expect("decode");
        match message {
            WsServerMessage::Diff {
                base_revision,
                revision,
                diff,
                ..
            } => return (base_revision, revision, diff),
            WsServerMessage::ResyncRequired { .. } => {
                panic!("the Project was changed without the daemon")
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn edits_reach_the_clients_of_a_daemon_that_has_the_project_open() {
    let mut sandbox = Sandbox::new();
    let client = sandbox.start_daemon().await;
    let project = sandbox.project.clone();
    client
        .open_project(&project, None)
        .await
        .expect("open Project");
    let mut ws = subscribe(&client, &project).await;
    client
        .dispatch_tx(&project, write_doc("earlier"))
        .await
        .expect("earlier edit");
    let (base, revision, _) = next_diff(&mut ws).await;
    assert_eq!((base, revision), (0, 1));

    // Import.
    let source = sandbox.image("shot.bmp", 1);
    sandbox.ok(&["import", text(&source), "--project", "proj", "--id", "shot"]);
    let (base, revision, diff) = next_diff(&mut ws).await;
    assert_eq!((base, revision), (1, 2));
    assert_eq!((diff.base_revision, diff.revision), (1, 2));
    let live = client.snapshot(&project).await.expect("snapshot");
    assert_eq!(live.revision, 2);
    assert!(live.can_undo);
    assert!(live.project.media.contains_key("shot"));
    assert_eq!(live.project, sandbox.project_on_disk());
    assert!(live.copy_docs.contains_key("docs/earlier.md"));

    // The import is one undo step, and only that.
    client.undo(&project).await.expect("undo");
    let (base, revision, _) = next_diff(&mut ws).await;
    assert_eq!((base, revision), (2, 3));
    let live = client.snapshot(&project).await.expect("snapshot");
    assert!(live.project.media.is_empty());
    assert!(live.copy_docs.contains_key("docs/earlier.md"));
    client.redo(&project).await.expect("redo");
    next_diff(&mut ws).await;

    // Snapshot create and ls edit nothing. Restore is an edit like any other.
    let saved = sandbox.snapshot_json(&[
        "snapshot",
        "create",
        "With shot",
        "--project",
        "proj",
        "--json",
    ]);
    assert_eq!(saved.revision, 4);
    sandbox.ok(&["snapshot", "ls", "--project", "proj"]);
    let listed = client
        .list_time_travel_snapshots(&project)
        .await
        .expect("list");
    assert_eq!(listed.snapshots, std::slice::from_ref(&saved));
    client
        .dispatch_tx(&project, write_doc("later"))
        .await
        .expect("later edit");
    let (base, revision, _) = next_diff(&mut ws).await;
    assert_eq!((base, revision), (4, 5));

    let (stdout, _) = sandbox.ok(&[
        "snapshot",
        "restore",
        &saved.snapshot_id,
        "--project",
        "proj",
        "--json",
    ]);
    let (base, revision, diff) = next_diff(&mut ws).await;
    assert_eq!((base, revision), (5, 6));
    assert_eq!(
        DocumentDiff::from_json_bytes(stdout.as_bytes()).expect("diff"),
        diff
    );
    let live = client.snapshot(&project).await.expect("snapshot");
    assert_eq!(live.revision, 6);
    assert!(live.project.media.contains_key("shot"));
    assert!(live.copy_docs.contains_key("docs/earlier.md"));
    assert!(!live.copy_docs.contains_key("docs/later.md"));

    client.undo(&project).await.expect("undo restore");
    let live = client.snapshot(&project).await.expect("snapshot");
    assert!(live.copy_docs.contains_key("docs/later.md"));
    drop(ws);
    sandbox.finish().await;
}

#[tokio::test]
async fn a_daemon_that_never_opened_the_project_builds_on_an_import() {
    let mut sandbox = Sandbox::new();
    let client = sandbox.start_daemon().await;
    let source = sandbox.image("shot.bmp", 1);
    sandbox.ok(&["import", text(&source), "--project", "proj", "--id", "shot"]);

    let edited = client
        .dispatch_tx(&sandbox.project, write_doc("later"))
        .await
        .expect("dispatch");
    assert_eq!((edited.base_revision, edited.revision), (1, 2));
    let live = client.snapshot(&sandbox.project).await.expect("snapshot");
    assert!(live.project.media.contains_key("shot"));
    assert!(live.copy_docs.contains_key("docs/later.md"));

    client.undo(&sandbox.project).await.expect("undo edit");
    client.undo(&sandbox.project).await.expect("undo import");
    let live = client.snapshot(&sandbox.project).await.expect("snapshot");
    assert!(live.project.media.is_empty());
    assert!(!live.can_undo);
    sandbox.finish().await;
}

#[tokio::test]
async fn without_a_daemon_an_import_is_a_revision_that_undo_reverts() {
    let mut sandbox = Sandbox::new();
    let sources = [sandbox.image("one.bmp", 1), sandbox.image("two.bmp", 2)];
    for source in &sources {
        sandbox.ok(&["import", text(source), "--project", "proj"]);
        sandbox.assert_no_daemon_started();
    }
    sandbox.assert_media_match(&sources);
    let engine = ProjectEngine::open(&sandbox.project).expect("open");
    assert_eq!(engine.revision(), 2);
    assert!(engine.can_undo());
    drop(engine);

    let saved =
        sandbox.snapshot_json(&["snapshot", "create", "Two", "--project", "proj", "--json"]);
    assert_eq!(saved.revision, 2);
    sandbox.ok(&["snapshot", "ls", "--project", "proj"]);
    sandbox.assert_no_daemon_started();

    // `zonda undo` runs through a daemon, which has never seen this Project.
    let client = sandbox.start_daemon().await;
    sandbox.ok(&["undo", "--project", "proj"]);
    let live = client.snapshot(&sandbox.project).await.expect("snapshot");
    assert_eq!(live.revision, 3);
    assert_eq!(live.project.media.keys().collect::<Vec<_>>(), ["media-one"]);
    let daemon = sandbox.daemon.take().expect("daemon");
    daemon.shutdown().await.expect("shutdown");

    sandbox.ok(&[
        "snapshot",
        "restore",
        &saved.snapshot_id,
        "--project",
        "proj",
    ]);
    sandbox.assert_no_daemon_started();
    let mut engine = ProjectEngine::open(&sandbox.project).expect("open");
    assert_eq!(engine.revision(), 4);
    assert_eq!(engine.project().media.len(), 2);
    engine.undo().expect("undo restore");
    assert_eq!(engine.project().media.len(), 1);
    drop(engine);
    sandbox.finish().await;
}

#[tokio::test]
async fn a_daemon_that_died_without_cleaning_up_does_not_stop_an_import() {
    let mut sandbox = Sandbox::new();
    sandbox.start_daemon().await;
    let daemon = sandbox.daemon.take().expect("daemon");
    let discovery_path = sandbox.runtime_dir().join(DISCOVERY_FILE_NAME);
    let mut left_behind: serde_json::Value =
        serde_json::from_slice(&fs::read(&discovery_path).expect("daemon.json")).expect("JSON");
    daemon.shutdown().await.expect("shutdown");

    // The process id of a process that has ended, like that of a daemon that crashed.
    let mut ended = sandbox.command(&["--version"]);
    let mut ended = ended.stdout(Stdio::null()).spawn().expect("spawn");
    left_behind["pid"] = ended.id().into();
    ended.wait().expect("wait");
    let left_behind = serde_json::to_vec(&left_behind).expect("JSON");
    fs::write(&discovery_path, &left_behind).expect("daemon.json");
    #[cfg(unix)]
    set_mode(&discovery_path, 0o600);

    let source = sandbox.image("shot.bmp", 1);
    sandbox.ok(&["import", text(&source), "--project", "proj"]);
    sandbox.assert_media_match(&[source]);
    // Whether the command tidies up is its own business, but nothing may be running.
    assert!(
        DaemonClient::connect_existing(&sandbox.runtime_dir())
            .await
            .is_err(),
        "the command started a daemon"
    );
    let _ = fs::remove_file(&discovery_path);
    let engine = ProjectEngine::open(&sandbox.project).expect("open");
    assert_eq!(engine.revision(), 1);
    drop(engine);
    sandbox.finish().await;
}

#[tokio::test]
async fn a_daemon_that_is_ahead_is_never_overwritten() {
    let mut sandbox = Sandbox::new();
    let client = sandbox.start_daemon().await;
    let project = sandbox.project.clone();
    let mut ws = subscribe(&client, &project).await;
    let first = sandbox.image("first.bmp", 1);
    sandbox.ok(&["import", text(&first), "--project", "proj"]);
    let saved =
        sandbox.snapshot_json(&["snapshot", "create", "Early", "--project", "proj", "--json"]);
    assert_eq!(saved.revision, 1);
    for name in ["a", "b", "c"] {
        client
            .dispatch_tx(&project, write_doc(name))
            .await
            .expect("dispatch");
    }

    let second = sandbox.image("second.bmp", 2);
    sandbox.ok(&["import", text(&second), "--project", "proj"]);
    let live = client.snapshot(&project).await.expect("snapshot");
    assert_eq!(live.revision, 5);
    assert_eq!(live.project.media.len(), 2);
    assert_eq!(live.copy_docs.len(), 3);

    let (stdout, _) = sandbox.ok(&[
        "snapshot",
        "restore",
        &saved.snapshot_id,
        "--project",
        "proj",
        "--json",
    ]);
    let diff = DocumentDiff::from_json_bytes(stdout.as_bytes()).expect("diff");
    assert_eq!((diff.base_revision, diff.revision), (5, 6));

    // Each edit follows the one before, and undo goes back through all of them.
    for expected in 0..6 {
        let (base, revision, _) = next_diff(&mut ws).await;
        assert_eq!((base, revision), (expected, expected + 1));
    }
    client.undo(&project).await.expect("undo restore");
    let live = client.snapshot(&project).await.expect("snapshot");
    assert_eq!(live.project.media.len(), 2);
    assert_eq!(live.copy_docs.len(), 3);
    for _ in 0..5 {
        client.undo(&project).await.expect("undo");
    }
    let live = client.snapshot(&project).await.expect("snapshot");
    assert!(live.project.media.is_empty() && live.copy_docs.is_empty());
    assert!(!live.can_undo);
    drop(ws);
    sandbox.finish().await;
}

#[tokio::test]
async fn imports_that_run_at_the_same_time_all_land() {
    for with_daemon in [false, true] {
        let mut sandbox = Sandbox::new();
        let client = if with_daemon {
            Some(sandbox.start_daemon().await)
        } else {
            None
        };
        // Half have an id of their own. The others have the same file name, so they compete for
        // the same id and the same asset name.
        let sources: Vec<PathBuf> = (0..CONCURRENT_COMMANDS)
            .map(|index| {
                let shade = u8::try_from(index).expect("shade");
                sandbox.image(&format!("{index}/shared.bmp"), shade)
            })
            .collect();
        let imports = sources
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let mut command = sandbox.command(&["import", text(source), "--project", "proj"]);
                if index % 2 == 0 {
                    command.args(["--id", &format!("own-{index}")]);
                }
                command
            })
            .collect();
        for output in run_together(imports) {
            assert!(output.status.success(), "daemon {with_daemon}: {output:?}");
        }

        sandbox.assert_media_match(&sources);
        let expected = u64::try_from(CONCURRENT_COMMANDS).expect("count");
        if let Some(client) = &client {
            let live = client.snapshot(&sandbox.project).await.expect("snapshot");
            assert_eq!(live.revision, expected);
            assert_eq!(live.project, sandbox.project_on_disk());
        }
        let mut engine = ProjectEngine::open(&sandbox.project).expect("open");
        assert_eq!(engine.revision(), expected, "daemon {with_daemon}");
        // Each import is an undo step of its own.
        for left in (0..CONCURRENT_COMMANDS).rev() {
            engine.undo().expect("undo");
            assert_eq!(engine.project().media.len(), left);
        }
        assert!(!engine.can_undo());
        drop(engine);
        sandbox.finish().await;
    }
}

#[tokio::test]
async fn imports_and_daemon_edits_at_the_same_time_all_land() {
    let mut sandbox = Sandbox::new();
    let client = sandbox.start_daemon().await;
    let project = sandbox.project.clone();
    let mut ws = subscribe(&client, &project).await;
    let sources: Vec<PathBuf> = (0..4)
        .map(|index| sandbox.image(&format!("shot-{index}.bmp"), index))
        .collect();
    let imports: Vec<Command> = sources
        .iter()
        .map(|source| sandbox.command(&["import", text(source), "--project", "proj"]))
        .collect();
    let running = tokio::task::spawn_blocking(move || run_together(imports));
    for index in 0..8 {
        client
            .dispatch_tx(&project, write_doc(&format!("doc-{index}")))
            .await
            .expect("dispatch");
    }
    for output in running.await.expect("imports") {
        assert!(output.status.success(), "{output:?}");
    }

    sandbox.assert_media_match(&sources);
    let live = client.snapshot(&project).await.expect("snapshot");
    assert_eq!(live.revision, 12);
    assert_eq!(live.copy_docs.len(), 8);
    for expected in 0..12 {
        let (base, revision, _) = next_diff(&mut ws).await;
        assert_eq!((base, revision), (expected, expected + 1));
    }
    drop(ws);
    sandbox.finish().await;
}

#[tokio::test]
async fn snapshots_and_imports_at_the_same_time_all_land() {
    for with_daemon in [false, true] {
        let sandbox = Sandbox::with_daemon(with_daemon).await;
        let sources: Vec<PathBuf> = (0..4)
            .map(|index| sandbox.image(&format!("shot-{index}.bmp"), index))
            .collect();
        let labels: Vec<String> = (0..4).map(|index| format!("Label {index}")).collect();
        let mut commands = Vec::new();
        for (source, label) in sources.iter().zip(&labels) {
            commands.push(sandbox.command(&["import", text(source), "--project", "proj"]));
            commands.push(sandbox.command(&["snapshot", "create", label, "--project", "proj"]));
        }
        for output in run_together(commands) {
            assert!(output.status.success(), "daemon {with_daemon}: {output:?}");
        }

        sandbox.assert_media_match(&sources);
        let engine = ProjectEngine::open(&sandbox.project).expect("open");
        assert_eq!(engine.revision(), 4, "daemon {with_daemon}");
        let saved = engine.list_snapshots().expect("snapshots");
        let ids: BTreeSet<&str> = saved.iter().map(|item| item.snapshot_id.as_str()).collect();
        assert_eq!(ids.len(), 4);
        let mut saved_labels: Vec<&str> = saved.iter().map(|item| item.label.as_str()).collect();
        saved_labels.sort_unstable();
        assert_eq!(saved_labels, labels);
        drop(engine);
        sandbox.finish().await;
    }
}

#[tokio::test]
async fn one_of_several_imports_with_the_same_id_wins() {
    for with_daemon in [false, true] {
        let sandbox = Sandbox::with_daemon(with_daemon).await;
        let sources: Vec<PathBuf> = (0..4)
            .map(|index| sandbox.image(&format!("shot-{index}.bmp"), index))
            .collect();
        let imports = sources
            .iter()
            .map(|source| {
                sandbox.command(&["import", text(source), "--project", "proj", "--id", "same"])
            })
            .collect();
        let winners: Vec<PathBuf> = run_together(imports)
            .iter()
            .zip(&sources)
            .filter(|(output, _)| output.status.success())
            .map(|(_, source)| source.clone())
            .collect();
        assert_eq!(winners.len(), 1, "daemon {with_daemon}: {winners:?}");
        sandbox.assert_media_match(&winners);
        let engine = ProjectEngine::open(&sandbox.project).expect("open");
        assert_eq!(engine.revision(), 1);
        drop(engine);
        sandbox.finish().await;
    }
}

#[tokio::test]
async fn a_duplicate_id_is_refused_and_leaves_no_asset() {
    for with_daemon in [false, true] {
        let sandbox = Sandbox::with_daemon(with_daemon).await;
        let first = sandbox.image("first.bmp", 1);
        let second = sandbox.image("second.bmp", 2);
        sandbox.ok(&["import", text(&first), "--project", "proj", "--id", "shot"]);
        let before = sandbox.files();
        sandbox.refused(&["import", text(&second), "--project", "proj", "--id", "shot"]);
        assert_eq!(sandbox.files(), before, "daemon {with_daemon}");
        sandbox.finish().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_source_is_refused() {
    for with_daemon in [false, true] {
        let sandbox = Sandbox::with_daemon(with_daemon).await;
        let before = sandbox.files();
        for (target, link) in [
            (sandbox.image("real.bmp", 1), "link.bmp"),
            (fixture("fonts/zonda-fixture-block.ttf"), "link.ttf"),
            (fixture("media_quads.mp4"), "link.mp4"),
        ] {
            let link = sandbox.root.join("sources").join(link);
            std::os::unix::fs::symlink(&target, &link).expect("symlink");
            sandbox.refused(&["import", text(&link), "--project", "proj"]);
            assert_eq!(sandbox.files(), before, "{}", link.display());
        }
        sandbox.finish().await;
    }
}

#[tokio::test]
async fn bad_requests_are_refused_and_change_nothing() {
    for with_daemon in [false, true] {
        let sandbox = Sandbox::with_daemon(with_daemon).await;
        let source = sandbox.image("shot.bmp", 1);
        sandbox.ok(&["import", text(&source), "--project", "proj"]);
        let before = sandbox.files();
        let not_media = sandbox.root.join("sources/notes.txt");
        fs::write(&not_media, b"plain text").expect("notes");
        for args in [
            vec!["import", "sources/absent.bmp"],
            vec!["import", "sources"],
            vec!["import", text(&not_media)],
            vec!["import", text(&source), "--id", "../escape"],
            vec!["import", text(&source), "--name", "../escape.bmp"],
            vec!["snapshot", "create", "   "],
            vec!["snapshot", "restore", "snap-999999"],
            vec!["snapshot", "restore", "../escape"],
        ] {
            let args: Vec<&str> = args.into_iter().chain(["--project", "proj"]).collect();
            sandbox.refused(&args);
            assert_eq!(sandbox.files(), before, "daemon {with_daemon}: {args:?}");
        }
        assert_eq!(
            sandbox.ok(&["snapshot", "ls", "--project", "proj"]).0,
            "No snapshots.\n"
        );
        sandbox.finish().await;
    }
}

#[cfg(unix)]
struct ReadOnlyDir(PathBuf);

#[cfg(unix)]
impl ReadOnlyDir {
    /// `None` when this user may write to a read-only folder all the same, as root does.
    fn new(dir: &Path) -> Option<Self> {
        set_mode(dir, 0o555);
        let guard = Self(dir.to_path_buf());
        let probe = dir.join(".probe");
        if fs::write(&probe, b"x").is_ok() {
            fs::remove_file(&probe).expect("remove probe");
            eprintln!("skipped: this user can write to a read-only folder");
            return None;
        }
        Some(guard)
    }
}

#[cfg(unix)]
impl Drop for ReadOnlyDir {
    fn drop(&mut self) {
        set_mode(&self.0, 0o755);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_import_that_cannot_be_saved_leaves_the_project_as_it_was() {
    for with_daemon in [false, true] {
        let sandbox = Sandbox::with_daemon(with_daemon).await;
        let first = sandbox.image("first.bmp", 1);
        let second = sandbox.image("second.bmp", 2);
        let font = fixture("fonts/zonda-fixture-block.ttf");
        sandbox.ok(&["import", text(&first), "--project", "proj"]);
        let before = sandbox.files();

        // `assets/` stays writable, so the import gets as far as copying the file. The Project
        // folder holds `zonda.json`, and `.zonda/` the undo history.
        for blocked in [
            sandbox.project.clone(),
            sandbox.project.join(INTERNALS_DIR_NAME),
        ] {
            let Some(read_only) = ReadOnlyDir::new(&blocked) else {
                return;
            };
            for source in [&second, &font] {
                sandbox.refused(&["import", text(source), "--project", "proj"]);
                assert_eq!(
                    sandbox.files(),
                    before,
                    "daemon {with_daemon}: {}",
                    blocked.display()
                );
            }
            drop(read_only);
        }

        sandbox.ok(&["import", text(&second), "--project", "proj"]);
        sandbox.assert_media_match(&[first, second]);
        let engine = ProjectEngine::open(&sandbox.project).expect("open");
        assert_eq!(engine.revision(), 2);
        drop(engine);
        sandbox.finish().await;
    }
}

/// Runs the same commands in each sandbox and checks every line they print.
#[tokio::test]
async fn commands_print_the_same_with_and_without_a_daemon() {
    let mut seen = Vec::new();
    for with_daemon in [false, true] {
        let sandbox = Sandbox::with_daemon(with_daemon).await;
        let mut printed = Vec::new();

        // Imports, with sources and Projects named relative to the current folder.
        let long_stem = "Scene 01 ".repeat(8);
        let long_name = format!("sources/{long_stem}.bmp");
        sandbox.image(&format!("{long_stem}.bmp"), 1);
        sandbox.image("quad.bmp", 2);
        sandbox.image("again/quad.bmp", 3);
        let long_id = format!("media-{}", "scene-01-".repeat(8).trim_end_matches('-'));
        for (args, id) in [
            (vec!["sources/quad.bmp"], "media-quad"),
            (vec!["sources/again/quad.bmp"], "media-quad-2"),
            (vec![long_name.as_str()], long_id.as_str()),
            (
                vec![
                    "sources/quad.bmp",
                    "--id",
                    "named",
                    "--name",
                    "chosen.bmp",
                    "--ai-generated",
                ],
                "named",
            ),
        ] {
            let args: Vec<&str> = ["import"]
                .into_iter()
                .chain(args)
                .chain(["--project", "proj"])
                .collect();
            let (stdout, stderr) = sandbox.ok(&args);
            let project = sandbox.project_on_disk();
            let media = project
                .media
                .get(id)
                .unwrap_or_else(|| panic!("no `{id}`: {stdout}"));
            assert_eq!(
                stdout,
                format!(
                    "Imported media `{id}` -> {} ({}x{})\n",
                    media.asset_path, media.width, media.height
                )
            );
            assert_eq!(stderr, "");
            printed.push(stdout);
        }
        assert!(sandbox.project.join("assets/chosen.bmp").is_file());

        // Fonts say which family they are, and warn when they change or never reach other text.
        for (font, id, warning) in [
            ("zonda-fixture-block.ttf", "m-font", None),
            (
                "zonda-fixture-block-alt.ttf",
                "a-font",
                Some("changes the font of text that used `m-font`"),
            ),
            (
                "zonda-fixture-block.ttf",
                "z-font",
                Some("another font of this family"),
            ),
        ] {
            let source = fixture("fonts").join(font);
            let (stdout, stderr) =
                sandbox.ok(&["import", text(&source), "--project", "proj", "--id", id]);
            assert!(
                stdout.starts_with(&format!("Imported media `{id}` -> assets/"))
                    && stdout.ends_with(" (font family `Zonda Fixture Block`)\n"),
                "{stdout}"
            );
            match warning {
                Some(warning) => assert!(
                    stderr.starts_with("warning: ") && stderr.contains(warning),
                    "{stderr}"
                ),
                None => assert_eq!(stderr, ""),
            }
            printed.extend([stdout, stderr]);
        }

        // Snapshots.
        let ls = ["snapshot", "ls", "--project", "proj"];
        let ls_json = ["snapshot", "ls", "--project", "proj", "--json"];
        assert_eq!(sandbox.ok(&ls), ("No snapshots.\n".into(), String::new()));
        assert_eq!(sandbox.ok(&ls_json), ("[]\n".into(), String::new()));

        let mut newest_first: Vec<SnapshotMetadata> = Vec::new();
        for (args, kind, label) in [
            (vec!["Before"], SnapshotKind::Named, Some("Before")),
            (vec!["--auto"], SnapshotKind::Auto, None),
            (
                vec!["--auto", "Nightly"],
                SnapshotKind::Auto,
                Some("Nightly"),
            ),
        ] {
            for json in [false, true] {
                let mut args: Vec<&str> = ["snapshot", "create"]
                    .into_iter()
                    .chain(args.iter().copied())
                    .chain(["--project", "proj"])
                    .collect();
                if json {
                    args.push("--json");
                }
                let (stdout, stderr) = sandbox.ok(&args);
                assert_eq!(stderr, "");
                let listed: Vec<SnapshotMetadata> =
                    serde_json::from_str(&sandbox.ok(&ls_json).0).expect("snapshots");
                let created = listed.first().expect("a snapshot").clone();
                assert_eq!(listed[1..], newest_first[..]);
                newest_first = listed;
                assert_eq!(created.kind, kind, "daemon {with_daemon}: {args:?}");
                if let Some(label) = label {
                    assert_eq!(created.label, label);
                }
                if json {
                    let pretty = serde_json::to_string_pretty(&created).expect("JSON");
                    assert_eq!(stdout, format!("{pretty}\n"));
                } else {
                    assert_eq!(
                        stdout,
                        format!(
                            "Created {} snapshot `{}` (\"{}\", rev {}, {} bytes)\n",
                            created.kind.as_str(),
                            created.snapshot_id,
                            created.label,
                            created.revision,
                            created.compressed_bytes
                        )
                    );
                }
                printed.push(format!(
                    "{} {} {}",
                    created.snapshot_id, created.label, created.revision
                ));
            }
        }
        let pretty = serde_json::to_string_pretty(&newest_first).expect("JSON");
        assert_eq!(sandbox.ok(&ls_json).0, format!("{pretty}\n"));
        let lines: String = newest_first
            .iter()
            .map(|item| {
                format!(
                    "{}\t{}\trev:{}\t{}\t{}B\t{}\n",
                    item.snapshot_id,
                    item.kind.as_str(),
                    item.revision,
                    item.created_at,
                    item.compressed_bytes,
                    item.label
                )
            })
            .collect();
        assert_eq!(sandbox.ok(&ls).0, lines);

        // Restores, each of which takes one import back.
        let id = newest_first.last().expect("a snapshot").snapshot_id.clone();
        let restore = ["snapshot", "restore", &id, "--project", "proj"];
        for json in [false, true] {
            sandbox.ok(&["import", "sources/quad.bmp", "--project", "proj"]);
            let mut args = restore.to_vec();
            if json {
                args.push("--json");
            }
            let (stdout, stderr) = sandbox.ok(&args);
            assert_eq!(stderr, "");
            if json {
                let diff = DocumentDiff::from_json_bytes(stdout.as_bytes()).expect("diff");
                assert_eq!(stdout, diff.to_json_pretty().expect("JSON"));
                printed.push(format!(
                    "{} {} {} {}",
                    diff.label,
                    diff.base_revision,
                    diff.revision,
                    diff.ops.len()
                ));
            } else {
                assert!(
                    stdout.starts_with(&format!("Restored snapshot `{id}` -> revision "))
                        && stdout.ends_with(" op(s))\n"),
                    "{stdout}"
                );
                printed.push(stdout);
            }
        }
        seen.push(printed);
        sandbox.finish().await;
    }
    assert_eq!(seen[0], seen[1]);
}

#[tokio::test]
async fn an_auto_snapshot_made_through_a_daemon_is_an_auto_snapshot() {
    let mut sandbox = Sandbox::new();
    let client = sandbox.start_daemon().await;
    client
        .dispatch_tx(&sandbox.project, write_doc("brief"))
        .await
        .expect("dispatch");
    let auto = sandbox.snapshot_json(&[
        "snapshot",
        "create",
        "--auto",
        "--project",
        "proj",
        "--json",
    ]);
    let named = client
        .create_time_travel_snapshot(&sandbox.project, "Mine")
        .await
        .expect("snapshot")
        .snapshot;
    assert_eq!((auto.kind, auto.revision), (SnapshotKind::Auto, 1));
    assert_eq!(named.kind, SnapshotKind::Named);
    assert!(!auto.label.trim().is_empty());
    let listed = client
        .list_time_travel_snapshots(&sandbox.project)
        .await
        .expect("list");
    assert_eq!(listed.snapshots, [named, auto]);
    sandbox.finish().await;
}

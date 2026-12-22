//! Ticket #182: a Project create or delete that fails part-way leaves the Project folder and
//! `projects.json` agreeing with each other, and works again once the cause is gone.
//!
//! - Create: a failed registry write (or a failed step before or after it) leaves nothing behind
//!   that the operation made, and nothing registered. A folder that was there before survives with
//!   the user's own files.
//! - Delete: a failed registry write puts the Project back; a failed move into the trash leaves the
//!   Project on disk and registered.
//!
//! Failures that only a permission can cause use a read-only folder and are skipped for a user who
//! can write there all the same, as root can. The others happen for every user.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{MCP_TOOL_CREATE_PROJECT, MCP_TOOL_DELETE_PROJECT};
use zonda_doc::{INTERNALS_DIR_NAME, load_project_dir, read_copy_doc};
use zonda_engine::UNDO_HISTORY_FILE_NAME;
use zonda_proto::{Command, Transaction};
use zondad::{
    DaemonClient, DaemonConfig, ProjectRegistry, REGISTRY_FILE_NAME, RunningDaemon, start_daemon,
};

const TITLE: &str = "Campaign";
const BRIEF: &str = "docs/brief.md";

/// Stops the daemon when a test panics before it can shut it down itself.
struct StopOnDrop(tokio::sync::watch::Sender<bool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

struct Harness {
    _stop: StopOnDrop,
    /// Canonical path of the temporary folder that holds everything below.
    root: PathBuf,
    config_dir: PathBuf,
    projects_dir: PathBuf,
    daemon: RunningDaemon,
    client: DaemonClient,
    _tmp: TempDir,
}

impl Harness {
    async fn start() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let root = fs::canonicalize(tmp.path()).expect("canonical tempdir");
        let config_dir = root.join("cfg");
        let projects_dir = root.join("projects");
        // The trash exists from the start, so a read-only config folder only stops the registry.
        fs::create_dir_all(config_dir.join("trash")).expect("mkdir trash");
        fs::create_dir_all(&projects_dir).expect("mkdir projects");
        let daemon = start_daemon(DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir: root.join("rt"),
            config_dir: Some(config_dir.clone()),
            projects_dir: Some(projects_dir.clone()),
        })
        .await
        .expect("start daemon");
        Self {
            _stop: StopOnDrop(daemon.shutdown_handle()),
            root,
            config_dir,
            projects_dir,
            client: DaemonClient::from_discovery(daemon.discovery().clone()),
            daemon,
            _tmp: tmp,
        }
    }

    async fn stop(self) {
        self.daemon.shutdown().await.expect("shutdown");
    }

    /// Creates a Project with one edit in it, so that it has an undo history.
    async fn edited_project(&self) -> PathBuf {
        let created = self
            .client
            .new_project(TITLE, None, None, None)
            .await
            .expect("create Project");
        let dir = PathBuf::from(created.project_dir);
        self.write_brief(&dir, "first").await;
        dir
    }

    async fn write_brief(&self, dir: &Path, text: &str) {
        let tx = Transaction::single(
            "Write the brief",
            Command::UpsertCopyDoc {
                path: BRIEF.to_string(),
                content: text.to_string(),
            },
        )
        .expect("tx");
        self.client.dispatch_tx(dir, tx).await.expect("dispatch");
    }

    fn registry_bytes(&self) -> Vec<u8> {
        fs::read(self.config_dir.join(REGISTRY_FILE_NAME)).expect("projects.json")
    }

    fn registered(&self) -> Vec<String> {
        registered(&self.config_dir)
    }

    fn trash(&self) -> PathBuf {
        self.config_dir.join("trash")
    }

    /// Calls an MCP tool and returns whether it succeeded, with the response.
    fn mcp(&self, name: &str, arguments: Value) -> (bool, Value) {
        let discovery = self.daemon.discovery();
        let body = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .expect("payload");
        let mut stream =
            TcpStream::connect(("127.0.0.1", discovery.port)).expect("connect loopback");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("read timeout");
        write!(
            stream,
            "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            discovery.port,
            discovery.token,
            body.len()
        )
        .expect("write request");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read response");
        let (head, body) = response.split_once("\r\n\r\n").expect("HTTP response");
        assert!(head.starts_with("HTTP/1.1 200"), "{response}");
        let value: Value = serde_json::from_str(body).expect("MCP response");
        let ok = value["result"]["isError"] == json!(false);
        (ok, value)
    }

    fn delete(&self, dir: &Path) -> (bool, Value) {
        self.mcp(
            MCP_TOOL_DELETE_PROJECT,
            json!({ "project_dir": dir.to_string_lossy(), "confirm_title": TITLE }),
        )
    }

    /// The Project is where it was, registered as before, and takes edits through the daemon.
    async fn assert_survived_delete(&self, dir: &Path, files: &Tree, registry: &[u8]) {
        assert!(dir.is_dir(), "{} is gone", dir.display());
        assert_eq!(&tree(dir), files);
        assert_eq!(self.registry_bytes(), registry);
        assert!(tree(&self.trash()).is_empty(), "{:?}", tree(&self.trash()));

        let snapshot = self.client.snapshot(dir).await.expect("snapshot");
        assert_eq!(snapshot.revision, 1);
        assert!(snapshot.can_undo);
        self.write_brief(dir, "second").await;
        self.client.undo(dir).await.expect("undo");
        load_project_dir(dir).expect("load");
        assert_eq!(read_copy_doc(dir, BRIEF).expect("brief"), "first");
    }

    fn assert_delete_succeeds(&self, dir: &Path) {
        let (ok, response) = self.delete(dir);
        assert!(ok, "{response}");
        assert!(!dir.exists());
        assert_eq!(self.registered(), Vec::<String>::new());
        let trashed = response["result"]["structuredContent"]["trashed_to"]
            .as_str()
            .expect("trashed_to");
        load_project_dir(Path::new(trashed)).expect("trashed Project loads");
    }
}

fn registered(config_dir: &Path) -> Vec<String> {
    ProjectRegistry::load(config_dir)
        .expect("registry")
        .projects
        .into_iter()
        .map(|entry| entry.path)
        .collect()
}

/// Every file below a folder with its content, and every folder with `None`.
type Tree = BTreeMap<PathBuf, Option<String>>;

fn tree(root: &Path) -> Tree {
    let mut found = Tree::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("read dir") {
            let path = entry.expect("entry").path();
            let relative = path.strip_prefix(root).expect("below root").to_path_buf();
            if path.is_dir() {
                found.insert(relative, None);
                pending.push(path);
            } else {
                let bytes = fs::read(&path).expect("read file");
                found.insert(relative, Some(bytes.escape_ascii().to_string()));
            }
        }
    }
    found
}

/// A config folder that cannot be made because its parent is a file: the registry is empty when it
/// is read, and cannot be written. Returns the file in the way and the config folder.
fn blocked_config_dir(root: &Path) -> (PathBuf, PathBuf) {
    let in_the_way = root.join("not-a-folder");
    fs::write(&in_the_way, b"in the way").expect("write file");
    let config_dir = in_the_way.join("cfg");
    assert!(ProjectRegistry::load(&config_dir).is_ok());
    assert!(ProjectRegistry::empty().save(&config_dir).is_err());
    (in_the_way, config_dir)
}

/// The user's files a Project folder may hold before the Project is made.
fn write_user_files(dir: &Path) {
    fs::create_dir_all(dir.join("footage/day one")).expect("mkdir footage");
    fs::create_dir_all(dir.join("empty")).expect("mkdir empty");
    fs::write(dir.join("footage/day one/a.txt"), b"clip list").expect("a.txt");
    fs::write(dir.join("notes.md"), b"# Mine\n").expect("notes.md");
}

#[tokio::test]
async fn a_create_that_cannot_write_the_registry_leaves_no_new_folder() {
    let harness = Harness::start().await;
    let (in_the_way, config_dir) = blocked_config_dir(&harness.root);
    let named = harness.root.join("chosen");

    for dir in [None, Some(named.as_path())] {
        let target = dir.map_or_else(|| harness.projects_dir.join(TITLE), Path::to_path_buf);
        harness
            .client
            .new_project(TITLE, dir, Some(&config_dir), None)
            .await
            .expect_err("the registry cannot be written");
        assert!(
            !target.exists(),
            "{}: {:?}",
            target.display(),
            tree(&target)
        );
        assert!(harness.client.snapshot(&target).await.is_err());
    }
    assert!(tree(&harness.projects_dir).is_empty());

    fs::remove_file(&in_the_way).expect("unblock");
    for dir in [None, Some(named.as_path())] {
        let created = harness
            .client
            .new_project(TITLE, dir, Some(&config_dir), None)
            .await
            .expect("create after the cause is gone");
        let project_dir = PathBuf::from(&created.project_dir);
        load_project_dir(&project_dir).expect("load");
        assert!(registered(&config_dir).contains(&created.project_dir));
        harness.write_brief(&project_dir, "works").await;
    }
    harness.stop().await;
}

#[tokio::test]
async fn a_create_that_cannot_write_the_registry_keeps_the_folder_that_was_there() {
    let harness = Harness::start().await;
    let (in_the_way, config_dir) = blocked_config_dir(&harness.root);

    let empty = harness.root.join("empty");
    fs::create_dir(&empty).expect("mkdir");

    let with_files = harness.root.join("with-files");
    write_user_files(&with_files);

    let with_gitignore = harness.root.join("with-gitignore");
    write_user_files(&with_gitignore);
    // No newline at the end, so appending an entry has to change the last line too.
    fs::write(with_gitignore.join(".gitignore"), b"*.tmp\nrenders/").expect(".gitignore");

    let with_internals = harness.root.join("with-internals");
    fs::create_dir_all(with_internals.join(INTERNALS_DIR_NAME)).expect("mkdir .zonda");
    fs::write(with_internals.join(INTERNALS_DIR_NAME).join("mine"), b"x").expect("mine");

    // A folder with a Project's name in the default Projects folder.
    let in_projects = harness.projects_dir.join(TITLE);
    write_user_files(&in_projects);

    let folders = [
        (empty, true),
        (with_files, true),
        (with_gitignore, true),
        (with_internals, true),
        (in_projects, false),
    ];
    for (folder, explicit) in &folders {
        let before = tree(folder);
        harness
            .client
            .new_project(
                TITLE,
                explicit.then_some(folder.as_path()),
                Some(&config_dir),
                None,
            )
            .await
            .expect_err("the registry cannot be written");
        assert!(folder.is_dir(), "{} is gone", folder.display());
        assert_eq!(tree(folder), before, "{}", folder.display());
    }

    fs::remove_file(&in_the_way).expect("unblock");
    for (folder, explicit) in &folders {
        let before = tree(folder);
        let created = harness
            .client
            .new_project(
                TITLE,
                explicit.then_some(folder.as_path()),
                Some(&config_dir),
                None,
            )
            .await
            .expect("create after the cause is gone");
        assert_eq!(Path::new(&created.project_dir), folder);
        load_project_dir(folder).expect("load");
        assert!(registered(&config_dir).contains(&created.project_dir));
        let after = tree(folder);
        for (path, bytes) in &before {
            if path != Path::new(".gitignore") {
                assert_eq!(after.get(path), Some(bytes), "{}", path.display());
            }
        }
    }
    harness.stop().await;
}

#[tokio::test]
async fn a_create_that_fails_inside_the_folder_removes_what_it_made_there() {
    let harness = Harness::start().await;
    let folder = harness.root.join("blocked");
    write_user_files(&folder);
    // `.gitignore` is written after `.zonda/` and before `zonda.json`.
    let in_the_way = folder.join(".gitignore");
    fs::create_dir(&in_the_way).expect("mkdir .gitignore");
    fs::write(in_the_way.join("keep"), b"keep").expect("keep");
    let before = tree(&folder);

    harness
        .client
        .new_project(TITLE, Some(&folder), None, None)
        .await
        .expect_err("`.gitignore` is a folder");
    assert_eq!(tree(&folder), before);
    assert_eq!(harness.registered(), Vec::<String>::new());

    fs::remove_dir_all(&in_the_way).expect("unblock");
    harness
        .client
        .new_project(TITLE, Some(&folder), None, None)
        .await
        .expect("create after the cause is gone");
    assert_eq!(harness.registered(), [folder.to_string_lossy()]);
    harness.stop().await;
}

#[tokio::test]
async fn a_create_whose_project_cannot_be_opened_is_neither_registered_nor_left_behind() {
    let harness = Harness::start().await;
    let folder = harness.root.join("leftover-history");
    write_user_files(&folder);
    let internals = folder.join(INTERNALS_DIR_NAME);
    fs::create_dir(&internals).expect("mkdir .zonda");
    // The Project is written and registered before anything reads this.
    let history = internals.join(UNDO_HISTORY_FILE_NAME);
    fs::write(&history, b"not an undo history").expect("history");
    let before = tree(&folder);

    harness
        .client
        .new_project(TITLE, Some(&folder), None, None)
        .await
        .expect_err("the undo history is unreadable");
    assert_eq!(tree(&folder), before);
    assert_eq!(harness.registered(), Vec::<String>::new());

    fs::remove_file(&history).expect("unblock");
    harness
        .client
        .new_project(TITLE, Some(&folder), None, None)
        .await
        .expect("create after the cause is gone");
    assert_eq!(harness.registered(), [folder.to_string_lossy()]);
    harness.stop().await;
}

#[tokio::test]
async fn a_create_over_an_existing_project_leaves_that_project_alone() {
    let harness = Harness::start().await;
    let dir = harness.edited_project().await;
    let files = tree(&dir);
    let registry = harness.registry_bytes();

    for target in [None, Some(dir.as_path())] {
        harness
            .client
            .new_project(TITLE, target, None, None)
            .await
            .expect_err("a Project is already there");
        assert_eq!(tree(&dir), files);
        assert_eq!(harness.registry_bytes(), registry);
    }
    let (ok, response) = harness.mcp(MCP_TOOL_CREATE_PROJECT, json!({ "name": TITLE }));
    assert!(!ok, "{response}");
    harness
        .assert_survived_delete(&dir, &files, &registry)
        .await;
    harness.stop().await;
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
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set permissions");
}

#[cfg(unix)]
#[tokio::test]
async fn an_agent_create_that_cannot_write_the_registry_leaves_the_other_projects_registered() {
    let harness = Harness::start().await;
    let other = harness.edited_project().await;
    let files = tree(&other);
    let registry = harness.registry_bytes();

    let Some(read_only) = ReadOnlyDir::new(&harness.config_dir) else {
        return;
    };
    let (ok, response) = harness.mcp(MCP_TOOL_CREATE_PROJECT, json!({ "name": "Second" }));
    assert!(!ok, "{response}");
    assert!(!harness.projects_dir.join("Second").exists());
    assert_eq!(harness.registry_bytes(), registry);
    assert_eq!(tree(&other), files);
    drop(read_only);

    let (ok, response) = harness.mcp(MCP_TOOL_CREATE_PROJECT, json!({ "name": "Second" }));
    assert!(ok, "{response}");
    assert_eq!(harness.registered().len(), 2);
    harness.stop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_delete_that_cannot_write_the_registry_puts_the_project_back() {
    let harness = Harness::start().await;
    let dir = harness.edited_project().await;
    let files = tree(&dir);
    let registry = harness.registry_bytes();

    let Some(read_only) = ReadOnlyDir::new(&harness.config_dir) else {
        return;
    };
    let (ok, response) = harness.delete(&dir);
    assert!(!ok, "{response}");
    harness
        .assert_survived_delete(&dir, &files, &registry)
        .await;
    drop(read_only);

    harness.assert_delete_succeeds(&dir);
    harness.stop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_delete_that_cannot_move_the_project_leaves_it_registered() {
    // The move fails at its destination, then at its source.
    for block_trash in [true, false] {
        let harness = Harness::start().await;
        let dir = harness.edited_project().await;
        let files = tree(&dir);
        let registry = harness.registry_bytes();

        let blocked = if block_trash {
            harness.trash()
        } else {
            harness.projects_dir.clone()
        };
        let Some(read_only) = ReadOnlyDir::new(&blocked) else {
            return;
        };
        let (ok, response) = harness.delete(&dir);
        assert!(!ok, "{response}");
        harness
            .assert_survived_delete(&dir, &files, &registry)
            .await;
        drop(read_only);

        harness.assert_delete_succeeds(&dir);
        harness.stop().await;
    }
}

#[tokio::test]
async fn a_delete_without_a_usable_trash_leaves_the_project_registered() {
    let harness = Harness::start().await;
    let dir = harness.edited_project().await;
    let files = tree(&dir);
    let registry = harness.registry_bytes();

    fs::remove_dir(harness.trash()).expect("remove trash");
    fs::write(harness.trash(), b"in the way").expect("block trash");
    let (ok, response) = harness.delete(&dir);
    assert!(!ok, "{response}");
    assert_eq!(tree(&dir), files);
    assert_eq!(harness.registry_bytes(), registry);

    fs::remove_file(harness.trash()).expect("unblock");
    harness.assert_delete_succeeds(&dir);
    harness.stop().await;
}

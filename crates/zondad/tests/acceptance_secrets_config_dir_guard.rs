//! Frozen acceptance tests for Issue #173 (ADR-0005): the User Secret Store never lives inside a
//! Project folder and never loosens or tightens a directory it did not create.
//!
//! - `/v1/secrets`, `/v1/secrets/set`, `/v1/secrets/check`, and `/v1/secrets/delete` reject every
//!   effective `config_dir` (request override or daemon default) that is a Project root or sits
//!   below any ancestor holding `zonda.json`, exactly like the External MCP config guard, without
//!   touching the disk or echoing secrets.
//! - `UserSecretStore::save_atomic` preserves the mode of pre-existing directories, still writes
//!   `secrets.json` as `0600`, and creates missing directories as `0700`.
//!
//! All directories live inside a `TempDir`; every credential is an obviously fake literal.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use zonda_doc::{PROJECT_FILE_NAME, init_project_in_dir};
use zondad::{
    DaemonClient, DaemonConfig, RunningDaemon, SECRETS_FILE_NAME, UserSecretStore, start_daemon,
};

const SECRET_KEY: &str = "GUARD_PROVIDER_KEY";
const SECRET_VALUE: &str = "fake-not-a-real-secret-FAKE0000";
const PLANTED_KEY: &str = "PLANTED_PROVIDER_KEY";
const PLANTED_VALUE: &str = "fake-planted-secret-FAKE1111";

/// Hermetic directory layout: an ordinary user config dir next to one initialized Project. The
/// daemon's runtime dir lives apart, so `tmp` can be watched for unexpected writes.
struct Sandbox {
    tmp: TempDir,
    runtime: TempDir,
    config_dir: PathBuf,
    projects_dir: PathBuf,
    project_dir: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let runtime = TempDir::new().expect("runtime tempdir");
        let config_dir = tmp.path().join("config");
        let projects_dir = tmp.path().join("projects");
        fs::create_dir_all(&config_dir).expect("mkdir config");
        fs::create_dir_all(&projects_dir).expect("mkdir projects");
        let (project_dir, _) = init_project_in_dir(
            &projects_dir.join("my-project"),
            "Secrets Guard",
            "2026-12-20T00:00:00Z",
        )
        .expect("init project");
        Self {
            tmp,
            runtime,
            config_dir,
            projects_dir,
            project_dir,
        }
    }

    fn runtime_dir(&self) -> PathBuf {
        self.runtime.path().join("runtime")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    async fn start(&self, default_config_dir: &Path) -> RunningDaemon {
        start_daemon(DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir: self.runtime_dir(),
            config_dir: Some(default_config_dir.to_path_buf()),
            projects_dir: Some(self.projects_dir.clone()),
        })
        .await
        .expect("start zondad")
    }

    /// Writes `secrets.json` holding [`PLANTED_KEY`] directly into `dir`, as a store left behind
    /// by an earlier version would.
    fn plant_store(&self, dir: &Path) {
        let staging = self.path("staging");
        let mut store = UserSecretStore::new();
        store
            .set_secret(PLANTED_KEY, PLANTED_VALUE)
            .expect("set planted secret");
        let saved = store.save_atomic(&staging).expect("save planted store");
        fs::copy(&saved, dir.join(SECRETS_FILE_NAME)).expect("plant secrets.json");
        fs::remove_dir_all(&staging).expect("remove staging");
    }
}

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(path)
        .unwrap_or_else(|err| panic!("stat `{}`: {err}", path.display()))
        .permissions()
        .mode()
        & 0o7777
}

#[cfg(not(unix))]
fn mode_of(_path: &Path) -> u32 {
    0
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
}

/// Every entry below (and including) `root` with its mode and file bytes; symlinks not followed.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u32, Option<Vec<u8>>)> {
    let mut entries = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let meta = fs::symlink_metadata(&path).expect("lstat");
        let bytes = meta.is_file().then(|| fs::read(&path).expect("read file"));
        if meta.is_dir() {
            for entry in fs::read_dir(&path).expect("read_dir") {
                pending.push(entry.expect("dir entry").path());
            }
        }
        entries.insert(path.clone(), (mode_of(&path), bytes));
    }
    entries
}

fn assert_unchanged(
    label: &str,
    before: &BTreeMap<PathBuf, (u32, Option<Vec<u8>>)>,
    after: &BTreeMap<PathBuf, (u32, Option<Vec<u8>>)>,
) {
    let differing: Vec<&PathBuf> = before
        .iter()
        .filter(|(path, entry)| after.get(*path) != Some(*entry))
        .chain(after.iter().filter(|(path, _)| !before.contains_key(*path)))
        .map(|(path, _)| path)
        .collect();
    assert!(
        differing.is_empty(),
        "{label}: created, changed, chmodded, or removed: {differing:?}"
    );
}

async fn send(
    daemon: &RunningDaemon,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, String) {
    let port = daemon.addr().port();
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect loopback");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .expect("http handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, format!("127.0.0.1:{port}"))
        .header(CONTENT_TYPE, "application/json")
        .header(
            AUTHORIZATION,
            format!("Bearer {}", daemon.discovery().token),
        )
        .body(Full::new(Bytes::from(
            body.map(|b| b.to_string()).unwrap_or_default(),
        )))
        .expect("build request");
    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Calls all four `/v1/secrets*` endpoints for `config_dir` (`None` sends no override).
async fn call_secret_endpoints(
    daemon: &RunningDaemon,
    config_dir: Option<&str>,
) -> Vec<(&'static str, StatusCode, String)> {
    let with_dir = |mut body: Value| {
        if let Some(dir) = config_dir {
            body["config_dir"] = json!(dir);
        }
        Some(body)
    };
    let list_path = config_dir.map_or_else(
        || "/v1/secrets".to_string(),
        |dir| format!("/v1/secrets?config_dir={dir}"),
    );
    let mut responses = Vec::new();
    for (endpoint, method, path, body) in [
        ("list", Method::GET, list_path.as_str(), None),
        (
            "set",
            Method::POST,
            "/v1/secrets/set",
            with_dir(json!({ "key": SECRET_KEY, "value": SECRET_VALUE })),
        ),
        (
            "check",
            Method::POST,
            "/v1/secrets/check",
            with_dir(json!({ "key": PLANTED_KEY })),
        ),
        (
            "delete",
            Method::POST,
            "/v1/secrets/delete",
            with_dir(json!({ "key": PLANTED_KEY })),
        ),
    ] {
        let (status, text) = send(daemon, method, path, body).await;
        responses.push((endpoint, status, text));
    }
    responses
}

/// Asserts all four endpoints refuse `config_dir` with a 4xx, leak nothing, and leave the whole
/// `watched` tree untouched.
async fn assert_all_rejected(
    daemon: &RunningDaemon,
    label: &str,
    config_dir: Option<&str>,
    watched: &Path,
) {
    let before = snapshot(watched);
    let responses = call_secret_endpoints(daemon, config_dir).await;
    let accepted: Vec<_> = responses
        .iter()
        .filter(|(_, status, _)| !status.is_client_error())
        .map(|(endpoint, status, _)| (*endpoint, status.as_u16()))
        .collect();
    assert!(
        accepted.is_empty(),
        "{label}: every /v1/secrets* endpoint must answer 4xx, but got {accepted:?}"
    );
    for (endpoint, _, text) in &responses {
        for hidden in [SECRET_VALUE, PLANTED_VALUE] {
            assert!(
                !text.contains(hidden),
                "{label}: `{endpoint}` rejection echoed a secret value: {text}"
            );
        }
    }
    assert_unchanged(label, &before, &snapshot(watched));
}

fn as_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

#[tokio::test]
async fn all_secret_endpoints_reject_config_dir_at_or_below_a_project() {
    let sandbox = Sandbox::new();
    let project = &sandbox.project_dir;
    let nested = project.join(".zonda");
    let deep = project.join("assets").join("deep").join("er");
    fs::create_dir_all(&nested).expect("mkdir nested");
    fs::create_dir_all(&deep).expect("mkdir deep");
    let daemon = sandbox.start(&sandbox.config_dir).await;

    let missing = project.join("private").join("keys").join("nested");
    let trailing_slash = format!("{}/", as_str(project));
    let dotted = format!("{}/./assets/.", as_str(project));
    for (label, dir) in [
        ("Project root", as_str(project)),
        ("Project root with trailing slash", trailing_slash.as_str()),
        ("Project subfolder through `.` components", dotted.as_str()),
        ("nested existing directory", as_str(&nested)),
        ("deep existing directory", as_str(&deep)),
        ("deep nonexistent directory", as_str(&missing)),
    ] {
        assert_all_rejected(&daemon, label, Some(dir), sandbox.tmp.path()).await;
    }

    // Any `zonda.json` marks a Project, even one Zonda itself could not load.
    let broken_project = sandbox.path("broken-project");
    fs::create_dir_all(broken_project.join("inner")).expect("mkdir broken project");
    fs::write(broken_project.join(PROJECT_FILE_NAME), "not json").expect("write broken zonda.json");
    let inner = broken_project.join("inner");
    assert_all_rejected(
        &daemon,
        "folder below an unparsable zonda.json",
        Some(as_str(&inner)),
        sandbox.tmp.path(),
    )
    .await;

    // The guard matches the External MCP one for the same directories.
    for dir in [project, &nested, &deep, &missing, &inner] {
        let (status, _) = send(
            &daemon,
            Method::GET,
            &format!("/v1/external-mcp?config_dir={}", as_str(dir)),
            None,
        )
        .await;
        assert!(status.is_client_error(), "External MCP guard: {status}");
    }

    // Refusals neither wedge the store nor leak into the daemon's ordinary config dir.
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let listed = client.list_secrets(None).await.expect("list default store");
    assert!(listed.secrets.is_empty());
    client
        .set_secret(SECRET_KEY, SECRET_VALUE, None)
        .await
        .expect("ordinary set after refusals");
    assert!(sandbox.config_dir.join(SECRETS_FILE_NAME).is_file());

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn secret_store_already_inside_a_project_is_neither_read_nor_modified() {
    let sandbox = Sandbox::new();
    let nested = sandbox.project_dir.join("settings");
    fs::create_dir_all(&nested).expect("mkdir settings");
    sandbox.plant_store(&sandbox.project_dir);
    sandbox.plant_store(&nested);
    let daemon = sandbox.start(&sandbox.config_dir).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    for dir in [&sandbox.project_dir, &nested] {
        assert_all_rejected(
            &daemon,
            "Project folder with a leftover secrets.json",
            Some(as_str(dir)),
            sandbox.tmp.path(),
        )
        .await;

        // The typed client surfaces the same refusals as errors.
        assert!(client.list_secrets(Some(dir)).await.is_err());
        assert!(
            client
                .set_secret(SECRET_KEY, SECRET_VALUE, Some(dir))
                .await
                .is_err()
        );
        assert!(client.check_secret(PLANTED_KEY, Some(dir)).await.is_err());
        assert!(client.delete_secret(PLANTED_KEY, Some(dir)).await.is_err());
    }

    daemon.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn all_secret_endpoints_reject_symlinked_paths_into_a_project() {
    use std::os::unix::fs::symlink;

    let sandbox = Sandbox::new();
    let project = &sandbox.project_dir;
    let assets = project.join("assets");
    fs::create_dir_all(&assets).expect("mkdir assets");

    let to_root = sandbox.path("link-to-project");
    let to_assets = sandbox.path("link-to-assets");
    let chained = sandbox.path("link-to-link");
    symlink(project, &to_root).expect("symlink project");
    symlink(&assets, &to_assets).expect("symlink assets");
    symlink(&to_assets, &chained).expect("symlink chain");
    let below_root = to_root.join("assets");
    let missing_below_link = to_assets.join("missing").join("keys");

    // A link that lives inside the Project is still a path inside the Project.
    let outside = sandbox.path("outside");
    fs::create_dir_all(&outside).expect("mkdir outside");
    let link_out = project.join("link-out");
    symlink(&outside, &link_out).expect("symlink out of project");

    let daemon = sandbox.start(&sandbox.config_dir).await;
    for (label, dir) in [
        ("symlink to Project root", &to_root),
        ("symlink to Project subfolder", &to_assets),
        ("symlink chain into Project", &chained),
        ("subfolder below a symlinked Project", &below_root),
        ("nonexistent folder below a symlink", &missing_below_link),
        ("symlink inside Project pointing elsewhere", &link_out),
    ] {
        assert_all_rejected(&daemon, label, Some(as_str(dir)), sandbox.tmp.path()).await;
        let (status, _) = send(
            &daemon,
            Method::GET,
            &format!("/v1/external-mcp?config_dir={}", as_str(dir)),
            None,
        )
        .await;
        assert!(
            status.is_client_error(),
            "External MCP guard, {label}: {status}"
        );
    }

    // A dangling link must not be used to materialize a store inside the Project either.
    let dangling = sandbox.path("dangling");
    symlink(project.join("not-yet"), &dangling).expect("dangling symlink");
    let before = snapshot(project);
    let (status, text) = send(
        &daemon,
        Method::POST,
        "/v1/secrets/set",
        Some(json!({
            "key": SECRET_KEY,
            "value": SECRET_VALUE,
            "config_dir": as_str(&dangling)
        })),
    )
    .await;
    assert!(!status.is_success(), "set through dangling link: {status}");
    assert!(!text.contains(SECRET_VALUE), "error echoed secret: {text}");
    assert_unchanged("dangling link into Project", &before, &snapshot(project));

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn daemon_default_config_dir_inside_a_project_is_rejected_without_override() {
    let sandbox = Sandbox::new();
    let nested = sandbox.project_dir.join("settings");
    fs::create_dir_all(&nested).expect("mkdir settings");

    for default_dir in [&sandbox.project_dir, &nested] {
        let daemon = sandbox.start(default_dir).await;
        assert_all_rejected(
            &daemon,
            "daemon default config dir inside a Project",
            None,
            &sandbox.project_dir,
        )
        .await;

        // An explicit ordinary override still works on the same daemon.
        for (endpoint, status, text) in
            call_secret_endpoints(&daemon, Some(as_str(&sandbox.config_dir))).await
        {
            assert_eq!(status, StatusCode::OK, "`{endpoint}` with override: {text}");
        }
        daemon.shutdown().await.expect("shutdown");
    }
    assert!(sandbox.config_dir.join(SECRETS_FILE_NAME).is_file());
}

#[tokio::test]
async fn ordinary_config_dirs_next_to_projects_still_work_on_all_endpoints() {
    let sandbox = Sandbox::new();
    let daemon = sandbox.start(&sandbox.config_dir).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // Sharing a name prefix with a Project, or merely containing Projects, is not being in one.
    let sibling = sandbox.projects_dir.join("my-project-config");
    fs::create_dir_all(&sibling).expect("mkdir sibling");
    let missing = sandbox.path("fresh").join("zonda");
    let dirs = [
        &sandbox.config_dir,
        &sibling,
        &missing,
        &sandbox.projects_dir,
    ];

    let project_before = snapshot(&sandbox.project_dir);
    for dir in dirs {
        let set = client
            .set_secret(SECRET_KEY, SECRET_VALUE, Some(dir))
            .await
            .unwrap_or_else(|err| panic!("set in `{}`: {err}", dir.display()));
        assert!(set.secret.present);
        assert!(dir.join(SECRETS_FILE_NAME).is_file());
        let listed = client.list_secrets(Some(dir)).await.expect("list");
        assert_eq!(listed.secrets.len(), 1);
        let present = client.check_secret(SECRET_KEY, Some(dir)).await;
        assert!(present.expect("check").present);
        let deleted = client.delete_secret(SECRET_KEY, Some(dir)).await;
        assert!(deleted.expect("delete").deleted);
    }
    assert_unchanged("Project", &project_before, &snapshot(&sandbox.project_dir));

    daemon.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
fn sample_store() -> UserSecretStore {
    let mut store = UserSecretStore::new();
    store
        .set_secret(SECRET_KEY, SECRET_VALUE)
        .expect("set secret");
    store
}

#[cfg(unix)]
#[test]
fn save_atomic_preserves_existing_directory_mode_and_writes_0600_file() {
    let tmp = TempDir::new().expect("tempdir");
    for mode in [0o755, 0o750, 0o711, 0o700] {
        let dir = tmp.path().join(format!("existing-{mode:o}"));
        fs::create_dir(&dir).expect("mkdir existing");
        let bystander = dir.join("notes.txt");
        fs::write(&bystander, "unrelated").expect("write bystander");
        set_mode(&bystander, 0o644);
        set_mode(&dir, mode);

        // The first save creates the file, the second one replaces it.
        for round in ["create", "replace"] {
            let saved = sample_store()
                .save_atomic(&dir)
                .unwrap_or_else(|err| panic!("{round} in {mode:04o} dir: {err}"));
            assert_eq!(
                mode_of(&dir),
                mode,
                "{round}: pre-existing {mode:04o} directory must keep its mode, got {:04o}",
                mode_of(&dir)
            );
            assert_eq!(mode_of(&saved), 0o600, "{round}: secrets.json mode");
        }

        assert_eq!(mode_of(&bystander), 0o644);
        let mut names: Vec<_> = fs::read_dir(&dir)
            .expect("read_dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["notes.txt", SECRETS_FILE_NAME],
            "no temp file may be left behind"
        );
    }
}

#[cfg(unix)]
#[test]
fn save_atomic_never_chmods_shared_or_read_only_existing_directories() {
    let tmp = TempDir::new().expect("tempdir");
    // Whether saving into these succeeds is left open; changing their mode is not.
    for mode in [0o775, 0o1777, 0o555] {
        let dir = tmp.path().join(format!("shared-{mode:o}"));
        fs::create_dir(&dir).expect("mkdir shared");
        set_mode(&dir, mode);
        let outcome = sample_store().save_atomic(&dir);
        let after = mode_of(&dir);
        set_mode(&dir, 0o700);
        assert_eq!(
            after, mode,
            "pre-existing {mode:04o} directory must keep its mode, got {after:04o}"
        );
        if let Ok(saved) = outcome {
            assert_eq!(mode_of(&saved), 0o600);
        }
    }
}

#[cfg(unix)]
#[test]
fn save_atomic_tightens_a_lax_secrets_file_without_touching_its_directory() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path().join("existing");
    fs::create_dir(&dir).expect("mkdir existing");
    set_mode(&dir, 0o755);
    let saved = sample_store().save_atomic(&dir).expect("first save");
    set_mode(&saved, 0o644);

    let saved = sample_store().save_atomic(&dir).expect("second save");
    assert_eq!(mode_of(&saved), 0o600, "secrets.json must end up 0600");
    assert_eq!(mode_of(&dir), 0o755, "directory mode must be preserved");
}

#[cfg(unix)]
#[test]
fn save_atomic_creates_missing_directories_private_and_preserves_the_existing_parent() {
    let tmp = TempDir::new().expect("tempdir");
    let parent = tmp.path().join("home");
    fs::create_dir(&parent).expect("mkdir home");
    set_mode(&parent, 0o755);

    for dir in [parent.join("zonda"), parent.join("nested").join("zonda")] {
        let saved = sample_store().save_atomic(&dir).expect("save in new dir");
        assert_eq!(mode_of(&dir), 0o700, "new `{}` must be 0700", dir.display());
        assert_eq!(mode_of(&saved), 0o600);
        assert_eq!(
            mode_of(&parent),
            0o755,
            "existing parent must keep its mode"
        );
        let reloaded = UserSecretStore::load_from_config_dir(&dir).expect("reload");
        assert!(reloaded.has_secret(SECRET_KEY));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn secret_endpoints_preserve_existing_config_dir_mode_while_runtime_dir_stays_private() {
    let sandbox = Sandbox::new();
    let shared = sandbox.path("shared-home");
    let runtime = sandbox.runtime_dir();
    fs::create_dir(&shared).expect("mkdir shared home");
    fs::create_dir(&runtime).expect("mkdir runtime");
    for dir in [&shared, &runtime, &sandbox.config_dir] {
        set_mode(dir, 0o755);
    }
    let daemon = sandbox.start(&sandbox.config_dir).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    assert_eq!(
        mode_of(&runtime),
        0o700,
        "the daemon's own runtime dir must still be tightened to 0700"
    );

    for (dir, over) in [
        (&shared, Some(shared.as_path())),
        (&sandbox.config_dir, None),
    ] {
        client
            .set_secret(SECRET_KEY, SECRET_VALUE, over)
            .await
            .expect("set secret");
        assert_eq!(mode_of(dir), 0o755, "set must keep `{}`", dir.display());
        assert_eq!(mode_of(&dir.join(SECRETS_FILE_NAME)), 0o600);
        client
            .delete_secret(SECRET_KEY, over)
            .await
            .expect("delete secret");
        assert_eq!(mode_of(dir), 0o755, "delete must keep `{}`", dir.display());
        assert_eq!(mode_of(&dir.join(SECRETS_FILE_NAME)), 0o600);
    }

    daemon.shutdown().await.expect("shutdown");
}

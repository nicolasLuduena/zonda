//! Frozen acceptance tests for Issue #136 (`zondad` User Secret Store, generalized `Subprocess`
//! and `HttpAsync` Media Tool execution, tracked async Media Jobs with WS progress & cancellation,
//! Smart Media import + sanitized `ext["zonda.media_provenance"]`, SSRF/bounds adversarial guards,
//! and MCP `run_media_tool` / `media_job_status` / `media_job_cancel`).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream as StdTcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode as AxumStatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use zonda_acp::{
    MCP_TOOL_MEDIA_JOB_CANCEL, MCP_TOOL_MEDIA_JOB_STATUS, MCP_TOOL_RELOAD_PLUGINS,
    MCP_TOOL_RUN_MEDIA_TOOL,
};
use zonda_doc::{
    ASSETS_DIR_NAME, MediaStorage, init_project_in_dir, load_project_dir, save_project_dir,
    sha256_bytes, sha256_file,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_plugin::{
    HttpAsyncBackendConfig, HttpEndpointPolicy, HttpMethod, HttpPollSpec, HttpResultSpec,
    HttpSubmitSpec, MEDIA_PROVENANCE_EXT_NAMESPACE, MEDIA_TOOL_MANIFEST_FILE_NAME,
    MediaToolBackend, MediaToolBackendKind, MediaToolKind, MediaToolManifest,
    MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME,
    SubprocessBackendConfig, find_mock_media_tool_binary, read_media_provenance_ext,
};
use zondad::{
    DaemonClient, DaemonConfig, DeleteSecretResponse, MediaJobCancelResponse, MediaJobId,
    MediaJobListResponse, MediaJobManager, MediaJobRecord, MediaJobResponse, MediaJobStartRequest,
    MediaJobState, RunningDaemon, SECRETS_FILE_NAME, SecretKeyRequest, SecretMetadata,
    SecretPresenceResponse, SecretsListResponse, SetSecretRequest, SetSecretResponse,
    UserSecretStore, WsEventStream, WsServerMessage, start_daemon, start_daemon_with_http_policy,
};

const TEST_SECRET_VALUE: &str = "sk-zonda-hermetic-secret-987654321";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn encode_base64_standard(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((n >> 18) & 0x3f) as usize]));
        out.push(char::from(TABLE[((n >> 12) & 0x3f) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((n >> 6) & 0x3f) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(n & 0x3f) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

fn ensure_mock_media_tool_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = find_mock_media_tool_binary() {
            return found;
        }
        let exe_name = if cfg!(windows) {
            "zonda-mock-media-tool.exe"
        } else {
            "zonda-mock-media-tool"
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
        let candidate = target_profile.join(exe_name);
        if candidate.is_file() {
            return candidate;
        }
        let mut cmd = ProcessCommand::new("cargo");
        cmd.args([
            "build",
            "--package",
            "zonda-plugin",
            "--bin",
            "zonda-mock-media-tool",
        ])
        .current_dir(repo_root());
        if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
            cmd.arg("--release");
        }
        let out = cmd.output().expect("build zonda-mock-media-tool");
        assert!(
            out.status.success(),
            "building zonda-mock-media-tool failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            candidate.is_file(),
            "expected built binary at {}",
            candidate.display()
        );
        candidate
    })
    .clone()
}

async fn send_raw_http(
    port: u16,
    method: Method,
    path: &str,
    host: &str,
    auth: Option<&str>,
    origin: Option<&str>,
    body: &str,
) -> (StatusCode, String) {
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect loopback");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .expect("http handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, host)
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = auth {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(orig) = origin {
        builder = builder.header(ORIGIN, orig);
    }
    let req = builder
        .body(Full::new(Bytes::from(body.to_string())))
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

static NEXT_MCP_ID: AtomicU64 = AtomicU64::new(1);

fn post_mcp_json(port: u16, token: &str, payload: &Value) -> (u16, Value) {
    let body = serde_json::to_string(payload).expect("serialize MCP payload");
    let raw = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = StdTcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    stream.write_all(raw.as_bytes()).expect("write request");
    stream.flush().expect("flush");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, resp_body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got:\n{response}"));
    let parsed: Value = serde_json::from_str(resp_body).unwrap_or_else(|err| {
        panic!("expected JSON MCP response (status {status}): {err}\nbody: {resp_body}")
    });
    (status, parsed)
}

fn mcp_ok(port: u16, token: &str, name: &str, arguments: Value) -> Value {
    let id = NEXT_MCP_ID.fetch_add(1, Ordering::Relaxed);
    let (status, response) = post_mcp_json(
        port,
        token,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }),
    );
    assert_eq!(status, 200, "MCP call `{name}` HTTP status must be 200");
    assert!(
        response.get("error").is_none(),
        "MCP call `{name}` returned JSON-RPC error: {response}"
    );
    let result = response
        .get("result")
        .unwrap_or_else(|| panic!("MCP call `{name}` missing result: {response}"));
    assert_eq!(
        result.get("isError").and_then(Value::as_bool),
        Some(false),
        "MCP call `{name}` returned tool error: {result}"
    );
    result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| panic!("MCP call `{name}` missing structuredContent: {result}"))
}

fn write_tool_manifest(path: &Path, manifest: &MediaToolManifest) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create tool manifest parent");
    }
    fs::write(
        path,
        serde_json::to_string_pretty(manifest).expect("serialize tool manifest"),
    )
    .expect("write tool manifest");
}

fn assert_dir_contains_no_secret(root: &Path, secret: &str) {
    fn walk(dir: &Path, secret: &str) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = entry.file_name();
            assert_ne!(
                file_name.to_str(),
                Some(SECRETS_FILE_NAME),
                "secrets.json must NEVER be persisted inside Project folder: {}",
                path.display()
            );
            if path.is_dir() {
                walk(&path, secret);
            } else if path.is_file()
                && let Ok(bytes) = fs::read(&path)
            {
                let needle = secret.as_bytes();
                assert!(
                    !bytes.windows(needle.len()).any(|w| w == needle),
                    "raw secret value leaked into Project file {}",
                    path.display()
                );
            }
        }
    }
    walk(root, secret);
}

#[cfg(unix)]
fn assert_regular_non_link_file(path: &Path) {
    use std::os::unix::fs::MetadataExt;
    let lstat = fs::symlink_metadata(path).expect("lstat asset");
    assert!(
        !lstat.file_type().is_symlink(),
        "asset `{}` must not be a symlink",
        path.display()
    );
    assert!(
        lstat.is_file(),
        "asset `{}` must be a regular file",
        path.display()
    );
    assert_eq!(
        lstat.nlink(),
        1,
        "generated Smart Media asset `{}` must not be a hardlink",
        path.display()
    );
}

async fn collect_media_job_events_until_terminal(
    ws: &mut WsEventStream,
    expected_project: &str,
    expected_job_id: &str,
    timeout: Duration,
) -> (Vec<(u64, MediaJobRecord)>, bool) {
    let mut collected: Vec<(u64, MediaJobRecord)> = Vec::new();
    let mut saw_diff = false;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!(
                "timed out waiting for terminal MediaJobEvent for `{expected_job_id}`; got {:?}",
                collected
                    .iter()
                    .map(|(seq, rec)| (*seq, rec.state.clone()))
                    .collect::<Vec<_>>()
            );
        }
        let msg = tokio::time::timeout(remaining, ws.next_message())
            .await
            .expect("WS timeout waiting for MediaJobEvent")
            .expect("WS closed early")
            .expect("WS decode");
        match msg {
            WsServerMessage::Diff { project_dir, .. } if project_dir == expected_project => {
                saw_diff = true;
            }
            WsServerMessage::MediaJobEvent {
                project_dir,
                sequence,
                job,
            } if job.job_id.as_str() == expected_job_id => {
                assert_eq!(project_dir, expected_project);
                assert_eq!(job.project_dir, expected_project);
                if let Some((last_seq, _)) = collected.last() {
                    assert!(sequence > *last_seq, "WS MediaJobEvent sequence must increase");
                }
                let terminal = job.state.is_terminal();
                collected.push((sequence, job));
                if terminal {
                    return (collected, saw_diff);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone)]
struct MockProviderState {
    expected_bearer: String,
    png_bytes: Vec<u8>,
    png_base64: String,
    base_url: String,
    poll_counter: Arc<AtomicUsize>,
    slow_poll_counter: Arc<AtomicUsize>,
    forever_poll_counter: Arc<AtomicUsize>,
}

async fn spawn_mock_http_provider(
    expected_bearer: &str,
    png_bytes: Vec<u8>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock provider");
    let addr = listener.local_addr().expect("mock provider addr");
    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let png_base64 = encode_base64_standard(&png_bytes);

    let state = MockProviderState {
        expected_bearer: format!("Bearer {expected_bearer}"),
        png_bytes,
        png_base64,
        base_url: base_url.clone(),
        poll_counter: Arc::new(AtomicUsize::new(0)),
        slow_poll_counter: Arc::new(AtomicUsize::new(0)),
        forever_poll_counter: Arc::new(AtomicUsize::new(0)),
    };

    let router = Router::new()
        .route(
            "/v1/generate",
            post(
                |State(st): State<MockProviderState>, headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != st.expected_bearer {
                        return (
                            AxumStatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "invalid bearer secret" })),
                        );
                    }
                    st.poll_counter.store(0, Ordering::SeqCst);
                    (AxumStatusCode::OK, Json(json!({ "job_id": "remote-job-1" })))
                },
            ),
        )
        .route(
            "/v1/jobs/remote-job-1",
            get(
                |State(st): State<MockProviderState>, headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != st.expected_bearer {
                        return (
                            AxumStatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "invalid bearer secret" })),
                        );
                    }
                    let attempt = st.poll_counter.fetch_add(1, Ordering::SeqCst) + 1;
                    let payload = match attempt {
                        1 => json!({ "status": "running", "progress": 0.25 }),
                        2 => json!({ "status": "running", "progress": 0.75 }),
                        _ => json!({
                            "status": "succeeded",
                            "progress": 1.0,
                            "output": { "url": format!("{}/v1/artifacts/quad.png", st.base_url) }
                        }),
                    };
                    (AxumStatusCode::OK, Json(payload))
                },
            ),
        )
        .route(
            "/v1/artifacts/quad.png",
            get(|State(st): State<MockProviderState>| async move {
                (AxumStatusCode::OK, st.png_bytes)
            }),
        )
        .route(
            "/v1/generate-b64",
            post(
                |State(st): State<MockProviderState>, headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != st.expected_bearer {
                        return (
                            AxumStatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "invalid bearer secret" })),
                        );
                    }
                    (
                        AxumStatusCode::OK,
                        Json(json!({ "data": { "image_b64": st.png_base64 } })),
                    )
                },
            ),
        )
        .route(
            "/v1/generate-slow",
            post(|State(st): State<MockProviderState>| async move {
                st.slow_poll_counter.store(0, Ordering::SeqCst);
                (AxumStatusCode::OK, Json(json!({ "job_id": "slow-job-1" })))
            }),
        )
        .route(
            "/v1/jobs/slow-job-1",
            get(|State(st): State<MockProviderState>| async move {
                let n = st.slow_poll_counter.fetch_add(1, Ordering::SeqCst) + 1;
                let progress = (n as f64 * 0.05).min(0.95);
                (
                    AxumStatusCode::OK,
                    Json(json!({ "status": "running", "progress": progress })),
                )
            }),
        )
        .route(
            "/v1/generate-ssrf-result",
            post(|| async {
                (
                    AxumStatusCode::OK,
                    Json(json!({
                        "output": { "url": "http://169.254.169.254/latest/meta-data/iam" }
                    })),
                )
            }),
        )
        .route(
            "/v1/generate-nonhttps-result",
            post(|| async {
                (
                    AxumStatusCode::OK,
                    Json(json!({
                        "output": { "url": "http://evil.example/payload.png" }
                    })),
                )
            }),
        )
        .route(
            "/v1/generate-oversized-json",
            post(|| async {
                let huge = "x".repeat(32 * 1024);
                (AxumStatusCode::OK, Json(json!({ "padding": huge })))
            }),
        )
        .route(
            "/v1/generate-oversized-download",
            post(|State(st): State<MockProviderState>| async move {
                (
                    AxumStatusCode::OK,
                    Json(json!({
                        "output": { "url": format!("{}/v1/artifacts/huge.bin", st.base_url) }
                    })),
                )
            }),
        )
        .route(
            "/v1/artifacts/huge.bin",
            get(|| async { (AxumStatusCode::OK, vec![0xABu8; 64 * 1024]) }),
        )
        .route(
            "/v1/generate-forever",
            post(|State(st): State<MockProviderState>| async move {
                st.forever_poll_counter.store(0, Ordering::SeqCst);
                (
                    AxumStatusCode::OK,
                    Json(json!({ "job_id": "forever-job-1" })),
                )
            }),
        )
        .route(
            "/v1/jobs/forever-job-1",
            get(|State(st): State<MockProviderState>| async move {
                let _ = st.forever_poll_counter.fetch_add(1, Ordering::SeqCst);
                (
                    AxumStatusCode::OK,
                    Json(json!({ "status": "running", "progress": 0.1 })),
                )
            }),
        )
        .with_state(state);

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (base_url, handle)
}

#[test]
fn user_secret_store_enforces_0600_atomic_persistence_redaction_and_template_resolution() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("zonda-config");

    let mut store =
        UserSecretStore::load_from_config_dir(&config_dir).expect("load empty secret store");
    assert!(store.list_metadata().is_empty());
    assert!(!store.has_secret("OPENAI_API_KEY"));

    let meta: SecretMetadata = store
        .set_secret("OPENAI_API_KEY", TEST_SECRET_VALUE)
        .expect("set secret");
    assert_eq!(meta.key, "OPENAI_API_KEY");
    assert!(meta.present);
    assert!(!meta.masked_preview.is_empty());
    assert!(
        !meta.masked_preview.contains(TEST_SECRET_VALUE)
            && !meta.masked_preview.contains("987654321")
            && !meta.masked_preview.contains("sk-zonda"),
        "masked_preview must never expose raw secret characters: {:?}",
        meta.masked_preview
    );
    assert!(store.has_secret("OPENAI_API_KEY"));

    // Debug output on store and request types must NEVER expose raw secret values.
    let store_dbg = format!("{store:?}");
    assert!(
        !store_dbg.contains(TEST_SECRET_VALUE),
        "UserSecretStore Debug leaked raw secret: {store_dbg}"
    );
    let set_req = SetSecretRequest {
        key: "OPENAI_API_KEY".to_string(),
        value: TEST_SECRET_VALUE.to_string(),
        config_dir: None,
    };
    let req_dbg = format!("{set_req:?}");
    assert!(
        !req_dbg.contains(TEST_SECRET_VALUE),
        "SetSecretRequest Debug leaked raw secret: {req_dbg}"
    );

    // Atomic save under `<config_dir>/secrets.json` with 0700 dir + 0600 file on Unix.
    let saved_path = store.save_atomic(&config_dir).expect("save secret store");
    assert_eq!(saved_path, config_dir.join(SECRETS_FILE_NAME));
    assert!(saved_path.is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(&config_dir)
            .expect("config dir meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            dir_mode, 0o700,
            "config dir holding secrets must have 0700 permissions, got {dir_mode:04o}"
        );
        let file_mode = fs::metadata(&saved_path)
            .expect("secrets file meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            file_mode, 0o600,
            "secrets.json must have 0600 permissions, got {file_mode:04o}"
        );
    }

    // Reload from disk and resolve `${secret:...}` and `${env:...}` in-memory.
    let mut reloaded =
        UserSecretStore::load_from_config_dir(&config_dir).expect("reload secret store");
    assert!(reloaded.has_secret("OPENAI_API_KEY"));
    assert_eq!(reloaded.list_metadata().len(), 1);

    let resolved = reloaded
        .resolve_template_with_env(
            "Bearer ${secret:OPENAI_API_KEY} org=${env:MOCK_ORG_ID}",
            |name| match name {
                "MOCK_ORG_ID" => Some("org-zonda-42".to_string()),
                _ => None,
            },
        )
        .expect("resolve secret + env template");
    assert_eq!(resolved, format!("Bearer {TEST_SECRET_VALUE} org=org-zonda-42"));

    // Missing secret or missing env var fails cleanly without panicking.
    assert!(
        reloaded
            .resolve_template_with_env("${secret:NONEXISTENT_KEY}", |_| None)
            .is_err()
    );
    assert!(
        reloaded
            .resolve_template_with_env("${env:NONEXISTENT_ENV}", |_| None)
            .is_err()
    );

    // Invalid secret key names and empty secret values rejected.
    for bad_key in ["", "  ", "../escape", "bad/key", "bad key", "key:bad"] {
        assert!(
            reloaded.set_secret(bad_key, "some-value").is_err(),
            "bad secret key `{bad_key:?}` must be rejected"
        );
    }
    assert!(reloaded.set_secret("VALID_KEY", "").is_err());

    // Delete removes key cleanly.
    assert!(
        reloaded
            .delete_secret("OPENAI_API_KEY")
            .expect("delete existing secret")
    );
    assert!(
        !reloaded
            .delete_secret("OPENAI_API_KEY")
            .expect("delete absent secret")
    );
    assert!(!reloaded.has_secret("OPENAI_API_KEY"));
    reloaded.save_atomic(&config_dir).expect("save after delete");
    let reloaded2 =
        UserSecretStore::load_from_config_dir(&config_dir).expect("reload empty after delete");
    assert!(reloaded2.list_metadata().is_empty());

    // Adversarial: symlinked secrets.json escaping config_dir must be rejected.
    #[cfg(unix)]
    {
        let escape_cfg = tmp.path().join("escape-cfg");
        fs::create_dir_all(&escape_cfg).expect("mkdir escape cfg");
        let outside = tmp.path().join("outside-secrets.json");
        fs::write(&outside, "{}").expect("write outside");
        std::os::unix::fs::symlink(&outside, escape_cfg.join(SECRETS_FILE_NAME))
            .expect("symlink secrets.json");
        assert!(
            UserSecretStore::load_from_config_dir(&escape_cfg).is_err(),
            "symlinked secrets.json must be rejected"
        );
    }
}

#[tokio::test]
async fn daemon_secrets_http_api_enforces_security_masking_and_project_isolation() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let (project_dir, _) = init_project_in_dir(
        &projects_dir.join("secret-isolation"),
        "Secret Isolation",
        "2026-12-20T00:00:00Z",
    )
    .expect("init project");

    let daemon: RunningDaemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let host = format!("127.0.0.1:{port}");

    // 1. Security middleware: unauthenticated, foreign Origin, and invalid Host rejected.
    let (st_unauth, _) = send_raw_http(port, Method::GET, "/v1/secrets", &host, None, None, "").await;
    assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);

    let (st_origin, _) = send_raw_http(
        port,
        Method::GET,
        "/v1/secrets",
        &host,
        Some(&token),
        Some("https://evil.example"),
        "",
    )
    .await;
    assert_eq!(st_origin, StatusCode::FORBIDDEN);

    let (st_host, _) = send_raw_http(
        port,
        Method::GET,
        "/v1/secrets",
        "evil.example:8080",
        Some(&token),
        None,
        "",
    )
    .await;
    assert_eq!(st_host, StatusCode::FORBIDDEN);

    // 2. Set / list / check / delete via DaemonClient + raw HTTP body inspection for zero leakage.
    let initial: SecretsListResponse = client
        .list_secrets(Some(&config_dir))
        .await
        .expect("list empty secrets");
    assert!(initial.secrets.is_empty());

    let set_body = serde_json::to_string(&SetSecretRequest {
        key: "PROVIDER_KEY".to_string(),
        value: TEST_SECRET_VALUE.to_string(),
        config_dir: Some(config_dir.to_string_lossy().into_owned()),
    })
    .expect("serialize SetSecretRequest");
    let (st_set, raw_set_resp) = send_raw_http(
        port,
        Method::POST,
        "/v1/secrets/set",
        &host,
        Some(&token),
        None,
        &set_body,
    )
    .await;
    assert_eq!(st_set, StatusCode::OK, "set secret failed: {raw_set_resp}");
    assert!(
        !raw_set_resp.contains(TEST_SECRET_VALUE),
        "POST /v1/secrets/set response leaked raw secret: {raw_set_resp}"
    );
    let parsed_set: SetSecretResponse =
        serde_json::from_str(&raw_set_resp).expect("parse SetSecretResponse");
    assert_eq!(parsed_set.secret.key, "PROVIDER_KEY");
    assert!(parsed_set.secret.present);
    assert_eq!(parsed_set.secrets.len(), 1);

    let (st_list, raw_list_resp) = send_raw_http(
        port,
        Method::GET,
        "/v1/secrets",
        &host,
        Some(&token),
        None,
        "",
    )
    .await;
    assert_eq!(st_list, StatusCode::OK);
    assert!(
        !raw_list_resp.contains(TEST_SECRET_VALUE),
        "GET /v1/secrets response leaked raw secret: {raw_list_resp}"
    );

    let presence: SecretPresenceResponse = client
        .check_secret("PROVIDER_KEY", Some(&config_dir))
        .await
        .expect("check present secret");
    assert_eq!(presence.key, "PROVIDER_KEY");
    assert!(presence.present);

    let absent = client
        .check_secret("MISSING_KEY", Some(&config_dir))
        .await
        .expect("check absent secret");
    assert!(!absent.present);

    // Persisted exclusively under `<config_dir>/secrets.json` (0600), NEVER in `<project_dir>`.
    let secrets_file = config_dir.join(SECRETS_FILE_NAME);
    assert!(secrets_file.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&secrets_file)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    assert_dir_contains_no_secret(&project_dir, TEST_SECRET_VALUE);

    // Delete via DaemonClient.
    let del_req = SecretKeyRequest {
        key: "PROVIDER_KEY".to_string(),
        config_dir: Some(config_dir.to_string_lossy().into_owned()),
    };
    let _ = format!("{del_req:?}");
    let deleted: DeleteSecretResponse = client
        .delete_secret("PROVIDER_KEY", Some(&config_dir))
        .await
        .expect("delete secret");
    assert!(deleted.deleted);
    assert!(deleted.secrets.is_empty());

    let after_del = client
        .check_secret("PROVIDER_KEY", Some(&config_dir))
        .await
        .expect("check deleted secret");
    assert!(!after_del.present);

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn e2e_subprocess_and_http_async_media_jobs_stream_progress_cancel_import_smart_media_and_record_provenance() {
    // Verify MediaJobManager type is publicly exported and constructible.
    let _manager_check = MediaJobManager::new();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let fixture_png = fixture_quad_png();
    let fixture_bytes = fs::read(&fixture_png).expect("read quad png fixture");
    let fixture_sha = sha256_file(&fixture_png).expect("sha quad png");

    // Seed project with an immutable source Smart Media file (`source-orig`).
    let external_src = tmp.path().join("source_original.png");
    fs::copy(&fixture_png, &external_src).expect("copy source png");
    let (project_dir, mut project) = init_project_in_dir(
        &projects_dir.join("media-jobs-e2e"),
        "Media Jobs E2E",
        "2026-12-20T00:00:00Z",
    )
    .expect("init project");
    let orig_media = smart_media_import(
        &project_dir,
        &external_src,
        "source-orig",
        ImportOptions::default(),
    )
    .expect("import source-orig");
    let orig_asset_path = project_dir.join(&orig_media.asset_path);
    let orig_asset_sha = sha256_file(&orig_asset_path).expect("sha orig asset");
    project
        .media
        .insert(orig_media.id.clone(), orig_media.clone());
    let _ = save_project_dir(&project_dir, &project).expect("save seeded project");

    // Start hermetic loopback mock HTTP provider.
    let (mock_base_url, mock_provider_handle) =
        spawn_mock_http_provider(TEST_SECRET_VALUE, fixture_bytes.clone()).await;

    // Register project-local Media Tool manifests: Subprocess + HttpAsync (poll, b64, slow).
    let mock_bin = ensure_mock_media_tool_binary();
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);

    let mut sub_env = BTreeMap::new();
    sub_env.insert(
        "PROVIDER_KEY".to_string(),
        "${secret:HERMETIC_API_KEY}".to_string(),
    );

    let sub_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.subprocess.image".to_string(),
        name: "Mock Subprocess ImageGen".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Hermetic subprocess ImageGen mock".to_string()),
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--fixture".to_string(),
                fixture_png.to_string_lossy().into_owned(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--require-env-sha256".to_string(),
                format!("PROVIDER_KEY={}", sha256_bytes(TEST_SECRET_VALUE.as_bytes())),
                "--progress".to_string(),
                "--sleep-ms".to_string(),
                "60".to_string(),
            ],
            env: sub_env,
            timeout_ms: 15_000,
            max_output_bytes: 1024 * 1024,
            output_extension: Some("png".to_string()),
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-sub-image")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &sub_tool,
    );

    let sub_slow_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.subprocess.slow".to_string(),
        name: "Mock Slow Subprocess".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 30_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--fixture".to_string(),
                fixture_png.to_string_lossy().into_owned(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--sleep-ms".to_string(),
                "15000".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 30_000,
            max_output_bytes: 1024 * 1024,
            output_extension: Some("png".to_string()),
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-sub-slow")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &sub_slow_tool,
    );

    let mut auth_headers = BTreeMap::new();
    auth_headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:HERMETIC_API_KEY}".to_string(),
    );

    let http_poll_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.http.poll".to_string(),
        name: "Mock HttpAsync Poll ImageGen".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Hermetic loopback submit+poll tool".to_string()),
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: format!("{mock_base_url}/v1/generate"),
                method: HttpMethod::Post,
                headers: auth_headers.clone(),
                body_template: json!({ "prompt": "{prompt}" }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: format!("{mock_base_url}/v1/jobs/{{job_id}}"),
                method: HttpMethod::Get,
                headers: auth_headers.clone(),
                interval_ms: 25,
                max_attempts: 20,
                status_path: "status".to_string(),
                progress_path: Some("progress".to_string()),
                succeeded_values: vec!["succeeded".to_string()],
                failed_values: vec!["failed".to_string()],
                error_path: Some("error".to_string()),
            }),
            result: HttpResultSpec {
                result_url_path: Some("output.url".to_string()),
                result_base64_path: None,
                output_extension: "png".to_string(),
            },
            timeout_ms: 15_000,
            max_response_bytes: 1024 * 1024,
            max_download_bytes: 4 * 1024 * 1024,
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-http-poll")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &http_poll_tool,
    );

    let http_b64_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.http.b64".to_string(),
        name: "Mock HttpAsync Base64 ImageGen".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: format!("{mock_base_url}/v1/generate-b64"),
                method: HttpMethod::Post,
                headers: auth_headers.clone(),
                body_template: json!({ "prompt": "{prompt}" }),
                job_id_path: None,
            },
            poll: None,
            result: HttpResultSpec {
                result_url_path: None,
                result_base64_path: Some("data.image_b64".to_string()),
                output_extension: "png".to_string(),
            },
            timeout_ms: 15_000,
            max_response_bytes: 1024 * 1024,
            max_download_bytes: 4 * 1024 * 1024,
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-http-b64")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &http_b64_tool,
    );

    let http_slow_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.http.slow".to_string(),
        name: "Mock HttpAsync Slow Cancel".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::VideoGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 30_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: format!("{mock_base_url}/v1/generate-slow"),
                method: HttpMethod::Post,
                headers: auth_headers.clone(),
                body_template: json!({ "prompt": "{prompt}" }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: format!("{mock_base_url}/v1/jobs/{{job_id}}"),
                method: HttpMethod::Get,
                headers: auth_headers,
                interval_ms: 40,
                max_attempts: 500,
                status_path: "status".to_string(),
                progress_path: Some("progress".to_string()),
                succeeded_values: vec!["succeeded".to_string()],
                failed_values: vec!["failed".to_string()],
                error_path: Some("error".to_string()),
            }),
            result: HttpResultSpec {
                result_url_path: Some("output.url".to_string()),
                result_base64_path: None,
                output_extension: "png".to_string(),
            },
            timeout_ms: 30_000,
            max_response_bytes: 1024 * 1024,
            max_download_bytes: 4 * 1024 * 1024,
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-http-slow")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &http_slow_tool,
    );

    // Start daemon with explicit test-only loopback HTTP policy.
    let daemon = start_daemon_with_http_policy(
        DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir,
            config_dir: Some(config_dir.clone()),
            projects_dir: Some(projects_dir),
        },
        HttpEndpointPolicy::allow_loopback_for_tests(),
    )
    .await
    .expect("start zondad with test loopback policy");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_str = project_dir.to_string_lossy().into_owned();

    // Store secret in user config_dir.
    let _ = client
        .set_secret("HERMETIC_API_KEY", TEST_SECRET_VALUE, Some(&config_dir))
        .await
        .expect("set HERMETIC_API_KEY secret");

    // Reload plugins so all project-local tools are discovered.
    let plugins = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");
    for tool_id in [
        "mock.subprocess.image",
        "mock.subprocess.slow",
        "mock.http.poll",
        "mock.http.b64",
        "mock.http.slow",
    ] {
        assert!(
            plugins.media_tools.iter().any(|t| t.tool.id == tool_id),
            "expected reloaded tool `{tool_id}` in plugins response"
        );
    }

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let hello = ws.next_message().await.expect("hello").expect("decode");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    // --- 1. Subprocess E2E with `${secret:...}` env injection, WS progress, Smart Media & provenance ---
    let mut sub_params = BTreeMap::new();
    sub_params.insert("prompt".to_string(), json!("editorial studio poster"));
    sub_params.insert("api_key".to_string(), json!("must-be-redacted-in-provenance"));
    let sub_started: MediaJobResponse = client
        .start_media_job(&MediaJobStartRequest {
            project_dir: project_str.clone(),
            tool_id: "mock.subprocess.image".to_string(),
            params: sub_params,
            media_id: Some("source-orig".to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start subprocess media job");
    let sub_job_id: MediaJobId = sub_started.job.job_id.clone();

    let (sub_events, sub_saw_diff) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        sub_job_id.as_str(),
        Duration::from_secs(10),
    )
    .await;
    assert!(
        sub_saw_diff,
        "subprocess Smart Media import + provenance commit must broadcast WS Diff"
    );
    let (_, sub_final) = sub_events.last().expect("final subprocess event");
    let (sub_asset_id, sub_rel_path) = match &sub_final.state {
        MediaJobState::Succeeded {
            asset_id,
            relative_path,
        } => (asset_id.clone(), relative_path.clone()),
        other => panic!("expected Succeeded for subprocess job, got {other:?}"),
    };
    assert_ne!(sub_asset_id, "source-orig");
    assert!(sub_rel_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    let sub_disk_path = project_dir.join(&sub_rel_path);
    assert!(sub_disk_path.is_file());
    #[cfg(unix)]
    assert_regular_non_link_file(&sub_disk_path);
    assert_eq!(sha256_file(&sub_disk_path).expect("sub sha"), fixture_sha);

    let (_, proj_after_sub) = load_project_dir(&project_dir).expect("load project after sub");
    let sub_media = proj_after_sub
        .media
        .get(&sub_asset_id)
        .expect("generated Smart Media registered");
    assert_eq!(sub_media.storage, MediaStorage::CopiedAsset);
    assert_eq!(sub_media.sha256, fixture_sha);
    assert!(proj_after_sub.ext.contains_key(MEDIA_PROVENANCE_EXT_NAMESPACE));
    let prov_after_sub = read_media_provenance_ext(&proj_after_sub)
        .expect("parse provenance")
        .expect("provenance present");
    let sub_prov = prov_after_sub
        .entries
        .get(&sub_asset_id)
        .expect("subprocess provenance entry");
    assert_eq!(sub_prov.tool_id, "mock.subprocess.image");
    assert_eq!(sub_prov.tool_kind, MediaToolKind::ImageGen);
    assert_eq!(sub_prov.backend_kind, MediaToolBackendKind::Subprocess);
    assert_eq!(sub_prov.relative_path, sub_rel_path);
    assert_eq!(sub_prov.asset_sha256, fixture_sha);
    assert!(!sub_prov.created_at.trim().is_empty());
    assert_eq!(
        sub_prov.sanitized_params.get("prompt"),
        Some(&json!("editorial studio poster"))
    );
    assert!(
        !sub_prov.sanitized_params.contains_key("api_key"),
        "secret-like parameter key must be stripped from sanitized_params: {:?}",
        sub_prov.sanitized_params
    );

    // --- 2. HttpAsync submit + multi-step poll + download E2E ---
    let mut http_params = BTreeMap::new();
    http_params.insert("prompt".to_string(), json!("sunlit ceramic vase"));
    let http_started = client
        .start_media_job(&MediaJobStartRequest {
            project_dir: project_str.clone(),
            tool_id: "mock.http.poll".to_string(),
            params: http_params,
            media_id: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start http poll media job");

    let (http_events, http_saw_diff) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        http_started.job.job_id.as_str(),
        Duration::from_secs(10),
    )
    .await;
    assert!(http_saw_diff, "HttpAsync import must broadcast WS Diff");
    let observed_progress: Vec<f32> = http_events
        .iter()
        .filter_map(|(_, rec)| match rec.state {
            MediaJobState::Running { progress } => Some(progress),
            _ => None,
        })
        .collect();
    assert!(
        observed_progress.iter().any(|&p| (0.20..=0.80).contains(&p)),
        "HttpAsync poll must stream intermediate progress over WS, saw: {observed_progress:?}"
    );
    let (_, http_final) = http_events.last().expect("final http event");
    let (http_asset_id, http_rel_path) = match &http_final.state {
        MediaJobState::Succeeded {
            asset_id,
            relative_path,
        } => (asset_id.clone(), relative_path.clone()),
        other => panic!("expected Succeeded for http poll job, got {other:?}"),
    };
    assert_ne!(http_asset_id, sub_asset_id);
    assert!(http_rel_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    assert_eq!(
        sha256_file(&project_dir.join(&http_rel_path)).expect("http asset sha"),
        fixture_sha
    );

    let (_, proj_after_http) = load_project_dir(&project_dir).expect("load project after http");
    let prov_after_http = read_media_provenance_ext(&proj_after_http)
        .expect("parse provenance")
        .expect("provenance present");
    let http_prov = prov_after_http
        .entries
        .get(&http_asset_id)
        .expect("http provenance entry");
    assert_eq!(http_prov.tool_id, "mock.http.poll");
    assert_eq!(http_prov.backend_kind, MediaToolBackendKind::HttpAsync);
    assert_eq!(http_prov.asset_sha256, fixture_sha);

    // --- 3. HttpAsync base64 single-shot E2E ---
    let b64_started = client
        .start_media_job(&MediaJobStartRequest {
            project_dir: project_str.clone(),
            tool_id: "mock.http.b64".to_string(),
            params: BTreeMap::new(),
            media_id: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start http b64 job");
    let (b64_events, _) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        b64_started.job.job_id.as_str(),
        Duration::from_secs(10),
    )
    .await;
    match &b64_events.last().expect("final b64 event").1.state {
        MediaJobState::Succeeded { relative_path, .. } => {
            assert_eq!(
                sha256_file(&project_dir.join(relative_path)).expect("b64 sha"),
                fixture_sha
            );
        }
        other => panic!("expected Succeeded for b64 job, got {other:?}"),
    }

    // --- 4. Cancel in-flight HttpAsync job & in-flight Subprocess job ---
    let media_count_before_cancel = load_project_dir(&project_dir)
        .expect("load before cancel")
        .1
        .media
        .len();

    let slow_http = client
        .start_media_job(&MediaJobStartRequest {
            project_dir: project_str.clone(),
            tool_id: "mock.http.slow".to_string(),
            params: BTreeMap::new(),
            media_id: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start slow http job");
    tokio::time::sleep(Duration::from_millis(60)).await;
    let http_cancel: MediaJobCancelResponse = client
        .cancel_media_job(&project_dir, slow_http.job.job_id.as_str())
        .await
        .expect("cancel slow http job");
    assert!(http_cancel.cancelled);
    let (cancel_http_events, _) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        slow_http.job.job_id.as_str(),
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        cancel_http_events.last().expect("final cancel event").1.state,
        MediaJobState::Cancelled
    );

    let sub_cancel_started = Instant::now();
    let slow_sub = client
        .start_media_job(&MediaJobStartRequest {
            project_dir: project_str.clone(),
            tool_id: "mock.subprocess.slow".to_string(),
            params: BTreeMap::new(),
            media_id: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start slow subprocess job");
    tokio::time::sleep(Duration::from_millis(60)).await;
    let sub_cancel = client
        .cancel_media_job(&project_dir, slow_sub.job.job_id.as_str())
        .await
        .expect("cancel slow subprocess job");
    assert!(sub_cancel.cancelled);
    let (cancel_sub_events, _) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        slow_sub.job.job_id.as_str(),
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        cancel_sub_events.last().expect("final sub cancel").1.state,
        MediaJobState::Cancelled
    );
    assert!(
        sub_cancel_started.elapsed() < Duration::from_secs(5),
        "cancelling a 15s subprocess job must kill it promptly"
    );

    assert_eq!(
        load_project_dir(&project_dir)
            .expect("load after cancels")
            .1
            .media
            .len(),
        media_count_before_cancel,
        "cancelled jobs must not import Smart Media"
    );

    // --- 5. List & Get HTTP endpoints ---
    let listed: MediaJobListResponse = client
        .list_media_jobs(&project_dir)
        .await
        .expect("list media jobs");
    assert!(listed.jobs.len() >= 5);
    let fetched = client
        .get_media_job(&project_dir, http_started.job.job_id.as_str())
        .await
        .expect("get media job");
    assert_eq!(fetched.job.job_id, http_started.job.job_id);
    assert!(matches!(fetched.job.state, MediaJobState::Succeeded { .. }));

    // --- 6. MCP tools (`run_media_tool` + `media_job_status` + `media_job_cancel`) ---
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();

    let _ = mcp_ok(
        port,
        &token,
        MCP_TOOL_RELOAD_PLUGINS,
        json!({ "project_dir": project_str }),
    );
    let mcp_started = mcp_ok(
        port,
        &token,
        MCP_TOOL_RUN_MEDIA_TOOL,
        json!({
            "project_dir": project_str,
            "tool_name": "start_media_job",
            "args": {
                "tool_id": "mock.http.b64",
                "params": { "prompt": "generated via MCP" }
            }
        }),
    );
    let mcp_job_id = mcp_started["job"]["job_id"]
        .as_str()
        .expect("MCP start_media_job returns job.job_id")
        .to_string();

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut mcp_succeeded = None;
    while Instant::now() < deadline {
        let status = mcp_ok(
            port,
            &token,
            MCP_TOOL_MEDIA_JOB_STATUS,
            json!({ "project_dir": project_str, "job_id": mcp_job_id }),
        );
        if status["job"]["state"]["state"].as_str() == Some("succeeded") {
            mcp_succeeded = Some(status);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let mcp_done = mcp_succeeded.expect("MCP media job must reach succeeded state");
    assert!(
        mcp_done["job"]["state"]["asset_id"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "MCP media_job_status must expose structured asset_id: {mcp_done}"
    );
    assert!(
        mcp_done["job"]["state"]["relative_path"]
            .as_str()
            .is_some_and(|p| p.starts_with("assets/")),
        "MCP media_job_status must expose assets/ relative_path: {mcp_done}"
    );

    let mcp_list = mcp_ok(
        port,
        &token,
        MCP_TOOL_MEDIA_JOB_STATUS,
        json!({ "project_dir": project_str }),
    );
    assert!(
        mcp_list["jobs"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty()),
        "MCP media_job_status without job_id must list jobs: {mcp_list}"
    );

    let mcp_slow = mcp_ok(
        port,
        &token,
        MCP_TOOL_RUN_MEDIA_TOOL,
        json!({
            "project_dir": project_str,
            "tool_name": "start_media_job",
            "args": { "tool_id": "mock.http.slow", "params": {} }
        }),
    );
    let mcp_slow_id = mcp_slow["job"]["job_id"]
        .as_str()
        .expect("slow job id")
        .to_string();
    let mcp_cancelled = mcp_ok(
        port,
        &token,
        MCP_TOOL_MEDIA_JOB_CANCEL,
        json!({ "project_dir": project_str, "job_id": mcp_slow_id }),
    );
    assert_eq!(mcp_cancelled["cancelled"].as_bool(), Some(true));

    // --- 7. Non-destructive source immutability & zero secret leakage into Project ---
    assert_eq!(
        sha256_file(&orig_asset_path).expect("orig asset sha after"),
        orig_asset_sha,
        "existing source asset in project must NEVER be mutated"
    );
    assert_eq!(
        sha256_file(&external_src).expect("external source sha after"),
        fixture_sha,
        "external source file must NEVER be mutated"
    );
    assert_dir_contains_no_secret(&project_dir, TEST_SECRET_VALUE);

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
    mock_provider_handle.abort();
}

#[tokio::test]
async fn adversarial_http_async_runtime_blocks_ssrf_oversized_responses_and_excessive_polls() {
    let tmp = TempDir::new().expect("tempdir");
    let fixture_png = fixture_quad_png();
    let fixture_bytes = fs::read(&fixture_png).expect("read quad png");
    let (mock_base_url, mock_handle) =
        spawn_mock_http_provider(TEST_SECRET_VALUE, fixture_bytes).await;

    // --- Part A: Strict default daemon rejects loopback HTTP manifests completely ---
    {
        let strict_rt = tmp.path().join("strict-rt");
        let strict_cfg = tmp.path().join("strict-cfg");
        let strict_proj_root = tmp.path().join("strict-projects");
        fs::create_dir_all(&strict_cfg).expect("mkdir strict cfg");
        fs::create_dir_all(&strict_proj_root).expect("mkdir strict projects");

        let (strict_proj, _) = init_project_in_dir(
            &strict_proj_root.join("strict-ssrf"),
            "Strict SSRF",
            "2026-12-20T00:00:00Z",
        )
        .expect("init strict proj");

        let loopback_manifest = MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "evil.loopback".to_string(),
            name: "Blocked Loopback".to_string(),
            version: "0.1.0".to_string(),
            description: None,
            kind: MediaToolKind::ImageGen,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 5_000,
            max_output_bytes: 65_536,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
                submit: HttpSubmitSpec {
                    url: format!("{mock_base_url}/v1/generate-b64"),
                    method: HttpMethod::Post,
                    headers: BTreeMap::new(),
                    body_template: json!({}),
                    job_id_path: None,
                },
                poll: None,
                result: HttpResultSpec {
                    result_url_path: None,
                    result_base64_path: Some("data.image_b64".to_string()),
                    output_extension: "png".to_string(),
                },
                timeout_ms: 5_000,
                max_response_bytes: 65_536,
                max_download_bytes: 65_536,
            })),
        };
        write_tool_manifest(
            &strict_proj
                .join(PLUGINS_DIR_NAME)
                .join("evil-loopback")
                .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
            &loopback_manifest,
        );

        let strict_daemon = start_daemon(DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir: strict_rt,
            config_dir: Some(strict_cfg.clone()),
            projects_dir: Some(strict_proj_root),
        })
        .await
        .expect("start strict daemon");
        let strict_client = DaemonClient::from_discovery(strict_daemon.discovery().clone());
        let reloaded = strict_client
            .reload_plugins(Some(&strict_proj), Some(&strict_cfg))
            .await
            .expect("reload strict plugins");
        assert!(
            reloaded.media_tools.iter().all(|t| t.tool.id != "evil.loopback"),
            "default strict daemon must not load loopback HTTP tool"
        );
        assert!(
            strict_client
                .start_media_job(&MediaJobStartRequest {
                    project_dir: strict_proj.to_string_lossy().into_owned(),
                    tool_id: "evil.loopback".to_string(),
                    params: BTreeMap::new(),
                    media_id: None,
                    config_dir: Some(strict_cfg.to_string_lossy().into_owned()),
                })
                .await
                .is_err(),
            "starting blocked loopback tool on strict daemon must fail"
        );
        strict_daemon.shutdown().await.expect("shutdown strict daemon");
    }

    // --- Part B: Runtime guards (SSRF result URL, non-HTTPS result URL, oversized JSON, oversized download, excessive polls, oversized subprocess) ---
    let rt = tmp.path().join("adv-rt");
    let cfg = tmp.path().join("adv-cfg");
    let proj_root = tmp.path().join("adv-projects");
    fs::create_dir_all(&cfg).expect("mkdir cfg");
    fs::create_dir_all(&proj_root).expect("mkdir proj root");

    let (project_dir, _) = init_project_in_dir(
        &proj_root.join("adv-runtime"),
        "Adversarial Runtime",
        "2026-12-20T00:00:00Z",
    )
    .expect("init adv proj");
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);
    let mock_bin = ensure_mock_media_tool_binary();

    let make_http_tool =
        |id: &str, submit_path: &str, poll: Option<HttpPollSpec>, max_resp: usize, max_dl: usize| {
            MediaToolManifest {
                schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
                id: id.to_string(),
                name: id.to_string(),
                version: "0.1.0".to_string(),
                description: None,
                kind: MediaToolKind::ImageGen,
                binary: String::new(),
                args_template: Vec::new(),
                timeout_ms: 5_000,
                max_output_bytes: max_dl,
                output_format: MediaToolOutputFormat::BinaryArtifact,
                default_model_path: None,
                backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
                    submit: HttpSubmitSpec {
                        url: format!("{mock_base_url}{submit_path}"),
                        method: HttpMethod::Post,
                        headers: BTreeMap::new(),
                        body_template: json!({}),
                        job_id_path: poll.as_ref().map(|_| "job_id".to_string()),
                    },
                    poll,
                    result: HttpResultSpec {
                        result_url_path: Some("output.url".to_string()),
                        result_base64_path: None,
                        output_extension: "png".to_string(),
                    },
                    timeout_ms: 5_000,
                    max_response_bytes: max_resp,
                    max_download_bytes: max_dl,
                })),
            }
        };

    write_tool_manifest(
        &plugins_dir
            .join("ssrf-result")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &make_http_tool(
            "adv.ssrf.result",
            "/v1/generate-ssrf-result",
            None,
            65_536,
            65_536,
        ),
    );
    write_tool_manifest(
        &plugins_dir
            .join("nonhttps-result")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &make_http_tool(
            "adv.nonhttps.result",
            "/v1/generate-nonhttps-result",
            None,
            65_536,
            65_536,
        ),
    );
    write_tool_manifest(
        &plugins_dir
            .join("oversized-json")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &make_http_tool(
            "adv.oversized.json",
            "/v1/generate-oversized-json",
            None,
            1024,
            65_536,
        ),
    );
    write_tool_manifest(
        &plugins_dir
            .join("oversized-dl")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &make_http_tool(
            "adv.oversized.download",
            "/v1/generate-oversized-download",
            None,
            65_536,
            4096,
        ),
    );
    write_tool_manifest(
        &plugins_dir
            .join("excessive-polls")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &make_http_tool(
            "adv.excessive.polls",
            "/v1/generate-forever",
            Some(HttpPollSpec {
                url_template: format!("{mock_base_url}/v1/jobs/{{job_id}}"),
                method: HttpMethod::Get,
                headers: BTreeMap::new(),
                interval_ms: 15,
                max_attempts: 3,
                status_path: "status".to_string(),
                progress_path: Some("progress".to_string()),
                succeeded_values: vec!["succeeded".to_string()],
                failed_values: vec!["failed".to_string()],
                error_path: None,
            }),
            65_536,
            65_536,
        ),
    );
    write_tool_manifest(
        &plugins_dir
            .join("oversized-sub")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "adv.oversized.sub".to_string(),
            name: "Oversized Subprocess".to_string(),
            version: "0.1.0".to_string(),
            description: None,
            kind: MediaToolKind::ImageGen,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 5_000,
            max_output_bytes: 1024,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
                binary: mock_bin.to_string_lossy().into_owned(),
                args_template: vec![
                    "--out".to_string(),
                    "{output_path}".to_string(),
                    "--oversized-bytes".to_string(),
                    "32768".to_string(),
                ],
                env: BTreeMap::new(),
                timeout_ms: 5_000,
                max_output_bytes: 1024,
                output_extension: Some("png".to_string()),
            })),
        },
    );

    let daemon = start_daemon_with_http_policy(
        DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir: rt,
            config_dir: Some(cfg.clone()),
            projects_dir: Some(proj_root),
        },
        HttpEndpointPolicy::allow_loopback_for_tests(),
    )
    .await
    .expect("start adv daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_str = project_dir.to_string_lossy().into_owned();
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&cfg))
        .await
        .expect("reload adv plugins");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect adv ws");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    for tool_id in [
        "adv.ssrf.result",
        "adv.nonhttps.result",
        "adv.oversized.json",
        "adv.oversized.download",
        "adv.excessive.polls",
        "adv.oversized.sub",
    ] {
        let started = client
            .start_media_job(&MediaJobStartRequest {
                project_dir: project_str.clone(),
                tool_id: tool_id.to_string(),
                params: BTreeMap::new(),
                media_id: None,
                config_dir: Some(cfg.to_string_lossy().into_owned()),
            })
            .await
            .unwrap_or_else(|err| panic!("starting adversarial tool `{tool_id}` errored: {err}"));

        let (events, _) = collect_media_job_events_until_terminal(
            &mut ws,
            &project_str,
            started.job.job_id.as_str(),
            Duration::from_secs(5),
        )
        .await;
        let final_state = &events.last().expect("final event").1.state;
        assert!(
            matches!(final_state, MediaJobState::Failed { reason } if !reason.trim().is_empty()),
            "adversarial tool `{tool_id}` must fail cleanly, got {final_state:?}"
        );
    }

    // Zero assets imported or left orphaned under `<project>/assets/`.
    let (_, final_proj) = load_project_dir(&project_dir).expect("load final adv project");
    assert!(
        final_proj.media.is_empty(),
        "failed adversarial jobs must never register Smart Media"
    );
    let assets_dir = project_dir.join(ASSETS_DIR_NAME);
    if assets_dir.is_dir() {
        let entries: Vec<_> = fs::read_dir(&assets_dir)
            .expect("read assets dir")
            .filter_map(Result::ok)
            .collect();
        assert!(
            entries.is_empty(),
            "failed adversarial jobs must not leave orphan files in assets/: {entries:?}"
        );
    }

    ws.close().await.expect("close adv ws");
    daemon.shutdown().await.expect("shutdown adv daemon");
    mock_handle.abort();
}

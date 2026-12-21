//! Frozen acceptance tests for Issue #137 (`zondad` `image_gen` Media Tool execution via both
//! `Subprocess` and `HttpAsync`, raster validation, non-destructive Smart Media import, sanitized
//! `ext["zonda.media_provenance"]`, atomic undoable Image Layer placement, connected mock ACP
//! end-to-end workflow with `list_plugins` -> `generate_image` -> `render_frame` ->
//! `run_media_tool("image_gen")`, and adversarial security/corrupt-raster rejection).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream as StdTcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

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
    AgentEvent, AgentProfileKind, MCP_TOOL_GENERATE_IMAGE, MCP_TOOL_LIST_PLUGINS,
    MCP_TOOL_RENDER_FRAME, MCP_TOOL_RUN_MEDIA_TOOL, StopReason, find_mock_acp_binary,
};
use zonda_doc::{
    ASSETS_DIR_NAME, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, LayerKind,
    MAX_CANVAS_DIMENSION, MediaStorage, Page, init_project_in_dir, load_project_dir,
    save_project_dir, sha256_bytes, sha256_file,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_plugin::{
    HttpAsyncBackendConfig, HttpEndpointPolicy, HttpMethod, HttpPollSpec, HttpResultSpec,
    HttpSubmitSpec, MEDIA_PROVENANCE_EXT_NAMESPACE, MEDIA_TOOL_MANIFEST_FILE_NAME,
    MediaToolBackend, MediaToolBackendKind, MediaToolKind, MediaToolManifest,
    MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME,
    SubprocessBackendConfig, find_mock_media_tool_binary, read_media_provenance_ext,
};
use zonda_proto::{
    ImageGenPlacement, ImageGenRequest, ImageGenResult, MAX_IMAGE_GEN_PROMPT_BYTES,
};
use zonda_render::decode_png_bytes;
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, ImageGenJobStartRequest,
    MediaJobRecord, MediaJobResponse, MediaJobState, SECRETS_FILE_NAME, WsEventStream,
    WsServerMessage, start_daemon_with_http_policy,
};

const TEST_IMAGE_SECRET: &str = "sk-zonda-image-gen-hermetic-secret-137";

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
        assert!(candidate.is_file());
        candidate
    })
    .clone()
}

fn ensure_mock_acp_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = find_mock_acp_binary() {
            return found;
        }
        let status = ProcessCommand::new("cargo")
            .args(["build", "--package", "zonda-acp", "--bin", "zonda-mock-acp"])
            .current_dir(repo_root())
            .status()
            .expect("build zonda-mock-acp binary");
        assert!(status.success(), "building zonda-mock-acp must succeed");
        find_mock_acp_binary().expect("locate built zonda-mock-acp binary")
    })
    .clone()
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

fn seed_static_project_with_reference(
    project_path: &Path,
    title: &str,
    ref_source: &Path,
) -> (PathBuf, String) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_path, title, "2026-12-20T00:00:00Z").expect("init project");

    let ref_media = smart_media_import(
        &canonical_dir,
        ref_source,
        "media-ref-quad",
        ImportOptions::default(),
    )
    .expect("import reference smart media");
    let ref_sha = sha256_file(&canonical_dir.join(&ref_media.asset_path)).expect("ref sha");
    project.media.insert(ref_media.id.clone(), ref_media);

    project.compositions.insert(
        "comp-hero".to_string(),
        Composition {
            id: "comp-hero".to_string(),
            name: "Hero Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 160,
                    height: 120,
                    background: ColorRgba::from_u8(19, 17, 18, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-hero".to_string(),
        Deliverable {
            id: "deliv-hero".to_string(),
            name: "Hero Poster".to_string(),
            composition_id: "comp-hero".to_string(),
            format: ExportFormat::Png,
            width: 160,
            height: 120,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, ref_sha)
}

fn assert_dir_contains_no_secret(root: &Path, secret: &str) {
    fn walk(dir: &Path, secret: &str) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            assert_ne!(
                entry.file_name().to_str(),
                Some(SECRETS_FILE_NAME),
                "secrets.json must never appear inside Project folder: {}",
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
                    "raw secret leaked into Project file {}",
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
    let lstat = fs::symlink_metadata(path).expect("lstat generated asset");
    assert!(!lstat.file_type().is_symlink(), "asset must not be symlink");
    assert!(lstat.is_file(), "asset must be regular file");
    assert_eq!(lstat.nlink(), 1, "generated asset must not be a hardlink");
}

fn build_forged_oversized_png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }
    fn push_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        let mut crc_buf = Vec::with_capacity(4 + data.len());
        crc_buf.extend_from_slice(chunk_type);
        crc_buf.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
    }

    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    push_chunk(&mut png, b"IHDR", &ihdr);
    push_chunk(&mut png, b"IEND", &[]);
    png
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
        .set_read_timeout(Some(Duration::from_secs(15)))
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

fn mcp_call(port: u16, token: &str, name: &str, arguments: Value) -> Value {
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
    response
}

fn assert_mcp_rejected(port: u16, token: &str, name: &str, arguments: Value, what: &str) {
    let response = mcp_call(port, token, name, arguments);
    let rejected = response.get("error").is_some()
        || response
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(Value::as_bool)
            == Some(true);
    assert!(
        rejected,
        "{what} must be rejected by MCP tool `{name}`, got: {response}"
    );
}

async fn collect_media_job_events_until_terminal(
    ws: &mut WsEventStream,
    expected_project: &str,
    expected_job_id: &str,
    timeout: Duration,
) -> (Vec<(u64, MediaJobRecord)>, bool) {
    let mut collected = Vec::new();
    let mut saw_diff = false;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for terminal MediaJobEvent for `{expected_job_id}`"
        );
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
struct MockImageProviderState {
    expected_bearer: String,
    png_bytes: Vec<u8>,
    base_url: String,
    poll_counter: Arc<AtomicUsize>,
    last_submit_body: Arc<Mutex<Option<Value>>>,
}

async fn spawn_mock_image_http_provider(
    expected_bearer: &str,
    png_bytes: Vec<u8>,
) -> (String, Arc<Mutex<Option<Value>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock image provider");
    let addr = listener.local_addr().expect("provider addr");
    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let last_submit_body = Arc::new(Mutex::new(None));

    let state = MockImageProviderState {
        expected_bearer: format!("Bearer {expected_bearer}"),
        png_bytes,
        base_url: base_url.clone(),
        poll_counter: Arc::new(AtomicUsize::new(0)),
        last_submit_body: Arc::clone(&last_submit_body),
    };

    let router = Router::new()
        .route(
            "/v1/images",
            post(
                |State(st): State<MockImageProviderState>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != st.expected_bearer {
                        return (
                            AxumStatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "invalid bearer" })),
                        );
                    }
                    if let Ok(mut slot) = st.last_submit_body.lock() {
                        *slot = Some(body);
                    }
                    st.poll_counter.store(0, Ordering::SeqCst);
                    (AxumStatusCode::OK, Json(json!({ "job_id": "img-job-1" })))
                },
            ),
        )
        .route(
            "/v1/jobs/img-job-1",
            get(
                |State(st): State<MockImageProviderState>, headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != st.expected_bearer {
                        return (
                            AxumStatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "invalid bearer" })),
                        );
                    }
                    let attempt = st.poll_counter.fetch_add(1, Ordering::SeqCst) + 1;
                    let payload = match attempt {
                        1 => json!({ "status": "running", "progress": 0.4 }),
                        _ => json!({
                            "status": "succeeded",
                            "progress": 1.0,
                            "output": { "url": format!("{}/v1/artifacts/generated.png", st.base_url) }
                        }),
                    };
                    (AxumStatusCode::OK, Json(payload))
                },
            ),
        )
        .route(
            "/v1/artifacts/generated.png",
            get(|State(st): State<MockImageProviderState>| async move {
                (AxumStatusCode::OK, st.png_bytes)
            }),
        )
        .with_state(state);

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (base_url, last_submit_body, handle)
}

fn make_subprocess_image_tool(
    id: &str,
    mock_bin: &Path,
    fixture_png: &Path,
    secret_sha: Option<&str>,
) -> MediaToolManifest {
    let mut env = BTreeMap::new();
    let mut args = vec![
        "--prompt".to_string(),
        "{prompt}".to_string(),
        "--negative-prompt".to_string(),
        "{negative_prompt}".to_string(),
        "--width".to_string(),
        "{width}".to_string(),
        "--height".to_string(),
        "{height}".to_string(),
        "--aspect-ratio".to_string(),
        "{aspect_ratio}".to_string(),
        "--seed".to_string(),
        "{seed}".to_string(),
        "--reference-paths".to_string(),
        "{reference_paths}".to_string(),
        "--fixture".to_string(),
        fixture_png.to_string_lossy().into_owned(),
        "--out".to_string(),
        "{output_path}".to_string(),
        "--progress".to_string(),
        "--sleep-ms".to_string(),
        "40".to_string(),
    ];
    if let Some(sha) = secret_sha {
        env.insert(
            "PROVIDER_KEY".to_string(),
            "${secret:HERMETIC_IMAGE_KEY}".to_string(),
        );
        args.push("--require-env-sha256".to_string());
        args.push(format!("PROVIDER_KEY={sha}"));
    }

    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: "Mock Subprocess ImageGen".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Deterministic hermetic subprocess image generator".to_string()),
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: args,
            env,
            timeout_ms: 15_000,
            max_output_bytes: 1024 * 1024,
            output_extension: Some("png".to_string()),
        })),
    }
}

#[tokio::test]
async fn e2e_image_gen_http_endpoint_runs_subprocess_and_http_async_with_provenance_and_undoable_placement()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let fixture_png = fixture_quad_png();
    let fixture_bytes = fs::read(&fixture_png).expect("read quad png");
    let fixture_sha = sha256_file(&fixture_png).expect("fixture sha");
    let external_ref = tmp.path().join("ref_source.png");
    fs::copy(&fixture_png, &external_ref).expect("copy external ref");

    let (project_dir, ref_asset_sha) =
        seed_static_project_with_reference(&projects_dir.join("img-gen-e2e"), "ImageGen E2E", &external_ref);
    let project_str = project_dir.to_string_lossy().into_owned();

    let (mock_base_url, last_submit_body, mock_provider_handle) =
        spawn_mock_image_http_provider(TEST_IMAGE_SECRET, fixture_bytes).await;
    let mock_bin = ensure_mock_media_tool_binary();
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);

    // 1. Register project-local Subprocess and HttpAsync image_gen manifests.
    let sub_manifest = make_subprocess_image_tool(
        "mock.image.sub",
        &mock_bin,
        &fixture_png,
        Some(&sha256_bytes(TEST_IMAGE_SECRET.as_bytes())),
    );
    write_tool_manifest(
        &plugins_dir
            .join("mock-image-sub")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &sub_manifest,
    );

    let mut auth_headers = BTreeMap::new();
    auth_headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:HERMETIC_IMAGE_KEY}".to_string(),
    );
    let http_manifest = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.image.http".to_string(),
        name: "Mock HttpAsync ImageGen".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Deterministic loopback HTTP image generator".to_string()),
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: format!("{mock_base_url}/v1/images"),
                method: HttpMethod::Post,
                headers: auth_headers.clone(),
                body_template: json!({
                    "prompt": "{prompt}",
                    "aspect_ratio": "{aspect_ratio}",
                    "seed": "{seed}"
                }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: format!("{mock_base_url}/v1/jobs/{{job_id}}"),
                method: HttpMethod::Get,
                headers: auth_headers,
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
            .join("mock-image-http")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &http_manifest,
    );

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
    .expect("start zondad");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let _ = client
        .set_secret("HERMETIC_IMAGE_KEY", TEST_IMAGE_SECRET, Some(&config_dir))
        .await
        .expect("set secret");
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let hello = ws.next_message().await.expect("hello").expect("decode");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    // --- Part 1: Subprocess image_gen with placement, seed, negative_prompt, and reference asset ---
    let sub_req = ImageGenJobStartRequest {
        project_dir: project_str.clone(),
        request: ImageGenRequest {
            tool_id: Some("mock.image.sub".to_string()),
            prompt: "warm amber editorial studio background".to_string(),
            negative_prompt: Some("text, watermark".to_string()),
            width: Some(512),
            height: Some(512),
            aspect_ratio: None,
            seed: Some(9001),
            reference_asset_ids: vec!["media-ref-quad".to_string()],
            placement: Some(ImageGenPlacement {
                deliverable_id: "deliv-hero".to_string(),
                page_index: 0,
                layer_name: Some("Generated Backdrop".to_string()),
            }),
        },
        config_dir: Some(config_dir.to_string_lossy().into_owned()),
    };
    let sub_resp: MediaJobResponse = client
        .start_image_gen_job(&sub_req)
        .await
        .expect("start subprocess image_gen job");
    assert_eq!(sub_resp.job.tool_id, "mock.image.sub");
    assert_eq!(sub_resp.job.tool_kind, MediaToolKind::ImageGen);

    let (sub_events, sub_saw_diff) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        sub_resp.job.job_id.as_str(),
        Duration::from_secs(10),
    )
    .await;
    assert!(
        sub_saw_diff,
        "image_gen Smart Media import + Layer placement must broadcast WS Diff"
    );
    let (sub_asset_id, sub_rel_path) = match &sub_events.last().expect("final sub event").1.state {
        MediaJobState::Succeeded {
            asset_id,
            relative_path,
        } => (asset_id.clone(), relative_path.clone()),
        other => panic!("expected Succeeded for subprocess image_gen, got {other:?}"),
    };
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
        .expect("Smart Media entry created");
    assert_eq!(sub_media.storage, MediaStorage::CopiedAsset);
    assert_eq!(sub_media.width, 32);
    assert_eq!(sub_media.height, 32);
    assert_eq!(sub_media.sha256, fixture_sha);

    assert!(proj_after_sub.ext.contains_key(MEDIA_PROVENANCE_EXT_NAMESPACE));
    let prov = read_media_provenance_ext(&proj_after_sub)
        .expect("parse provenance")
        .expect("provenance present");
    let sub_prov = prov
        .entries
        .get(&sub_asset_id)
        .expect("subprocess image_gen provenance entry");
    assert_eq!(sub_prov.tool_id, "mock.image.sub");
    assert_eq!(sub_prov.tool_kind, MediaToolKind::ImageGen);
    assert_eq!(sub_prov.backend_kind, MediaToolBackendKind::Subprocess);
    assert_eq!(sub_prov.asset_sha256, fixture_sha);
    assert_eq!(
        sub_prov.sanitized_params.get("prompt"),
        Some(&json!("warm amber editorial studio background"))
    );
    assert_eq!(sub_prov.sanitized_params.get("seed"), Some(&json!(9001)));

    // Verify atomic Image Layer placement on page 0.
    let layers_after_place = match &proj_after_sub.compositions["comp-hero"].body {
        CompositionKind::Static { pages } => &pages[0].layers,
        CompositionKind::Timed { .. } => panic!("expected static composition"),
    };
    assert_eq!(layers_after_place.len(), 1);
    assert_eq!(layers_after_place[0].name, "Generated Backdrop");
    assert_eq!(
        layers_after_place[0].content,
        LayerKind::Image {
            media_id: sub_asset_id.clone()
        }
    );

    // 1-click Undo removes the placed Image Layer; Redo restores it deterministically.
    let _ = client.undo(&project_dir).await.expect("undo placement");
    let (_, proj_after_undo) = load_project_dir(&project_dir).expect("load after undo");
    let layers_after_undo = match &proj_after_undo.compositions["comp-hero"].body {
        CompositionKind::Static { pages } => &pages[0].layers,
        CompositionKind::Timed { .. } => panic!("expected static composition"),
    };
    assert!(
        layers_after_undo.is_empty(),
        "1-click undo must remove placed Image Layer"
    );

    let _ = client.redo(&project_dir).await.expect("redo placement");
    let (_, proj_after_redo) = load_project_dir(&project_dir).expect("load after redo");
    let layers_after_redo = match &proj_after_redo.compositions["comp-hero"].body {
        CompositionKind::Static { pages } => &pages[0].layers,
        CompositionKind::Timed { .. } => panic!("expected static composition"),
    };
    assert_eq!(layers_after_redo.len(), 1);
    assert_eq!(layers_after_redo[0].name, "Generated Backdrop");

    // --- Part 2: HttpAsync image_gen without placement ---
    let http_req = ImageGenJobStartRequest {
        project_dir: project_str.clone(),
        request: ImageGenRequest {
            tool_id: Some("mock.image.http".to_string()),
            prompt: "sunlit architectural glass".to_string(),
            negative_prompt: None,
            width: None,
            height: None,
            aspect_ratio: Some("16:9".to_string()),
            seed: Some(77),
            reference_asset_ids: Vec::new(),
            placement: None,
        },
        config_dir: Some(config_dir.to_string_lossy().into_owned()),
    };
    let http_resp = client
        .start_image_gen_job(&http_req)
        .await
        .expect("start http_async image_gen job");
    let (http_events, _) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        http_resp.job.job_id.as_str(),
        Duration::from_secs(10),
    )
    .await;
    assert!(
        http_events
            .iter()
            .any(|(_, r)| matches!(r.state, MediaJobState::Running { progress } if progress > 0.0)),
        "HttpAsync image_gen must stream intermediate Running progress"
    );
    let (http_asset_id, http_rel_path) =
        match &http_events.last().expect("final http event").1.state {
            MediaJobState::Succeeded {
                asset_id,
                relative_path,
            } => (asset_id.clone(), relative_path.clone()),
            other => panic!("expected Succeeded for http_async image_gen, got {other:?}"),
        };
    assert_ne!(http_asset_id, sub_asset_id);
    assert!(http_rel_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    assert_eq!(
        sha256_file(&project_dir.join(&http_rel_path)).expect("http asset sha"),
        fixture_sha
    );

    let submitted = last_submit_body
        .lock()
        .expect("lock submit body")
        .clone()
        .expect("provider received HTTP submit body");
    assert_eq!(submitted["prompt"], "sunlit architectural glass");
    assert_eq!(submitted["aspect_ratio"], "16:9");

    let (_, proj_after_http) = load_project_dir(&project_dir).expect("load after http");
    let prov_http = read_media_provenance_ext(&proj_after_http)
        .expect("parse provenance")
        .expect("provenance present");
    let http_entry = prov_http
        .entries
        .get(&http_asset_id)
        .expect("http provenance entry");
    assert_eq!(http_entry.tool_id, "mock.image.http");
    assert_eq!(http_entry.backend_kind, MediaToolBackendKind::HttpAsync);
    assert_eq!(http_entry.asset_sha256, fixture_sha);
    let layers_still_one = match &proj_after_http.compositions["comp-hero"].body {
        CompositionKind::Static { pages } => pages[0].layers.len(),
        CompositionKind::Timed { .. } => panic!("expected static composition"),
    };
    assert_eq!(
        layers_still_one, 1,
        "unplaced image_gen must not add a Layer"
    );

    // Non-destructive immutability of reference media + zero secrets leaked into Project.
    let ref_rel = &proj_after_http.media["media-ref-quad"].asset_path;
    assert_eq!(
        sha256_file(&project_dir.join(ref_rel)).expect("ref asset sha after"),
        ref_asset_sha,
        "reference Smart Media asset must never be mutated"
    );
    assert_eq!(
        sha256_file(&external_ref).expect("external ref sha after"),
        fixture_sha
    );
    assert_dir_contains_no_secret(&project_dir, TEST_IMAGE_SECRET);

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
    mock_provider_handle.abort();
}

#[tokio::test]
async fn e2e_connected_mock_acp_agent_discovers_generates_places_and_renders_frame() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let fixture_png = fixture_quad_png();
    let fixture_sha = sha256_file(&fixture_png).expect("fixture sha");
    let external_ref = tmp.path().join("ref_source.png");
    fs::copy(&fixture_png, &external_ref).expect("copy ref");

    let (project_dir, _) = seed_static_project_with_reference(
        &projects_dir.join("acp-image-gen"),
        "ACP ImageGen Studio",
        &external_ref,
    );
    let project_str = project_dir.to_string_lossy().into_owned();

    let mock_media_bin = ensure_mock_media_tool_binary();
    let mock_acp_bin = ensure_mock_acp_binary();
    let sub_manifest = make_subprocess_image_tool("mock.acp.image", &mock_media_bin, &fixture_png, None);
    write_tool_manifest(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join("mock-acp-image")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &sub_manifest,
    );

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
    .expect("start zondad");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let script_path = tmp.path().join("acp_image_gen_script.json");
    let script = json!({
        "steps": [
            {
                "id": "discover",
                "title": "List installed image_gen tools",
                "kind": "read",
                "tool": MCP_TOOL_LIST_PLUGINS,
                "arguments": {
                    "project_dir": "$CWD",
                    "kind": "media_tools"
                }
            },
            {
                "id": "gen",
                "title": "Generate and place image",
                "kind": "edit",
                "tool": MCP_TOOL_GENERATE_IMAGE,
                "arguments": {
                    "project_dir": "$CWD",
                    "tool_id": "mock.acp.image",
                    "prompt": "editorial product photograph on warm stone",
                    "aspect_ratio": "1:1",
                    "seed": 137,
                    "placement": {
                        "deliverable_id": "deliv-hero",
                        "page_index": 0,
                        "layer_name": "ACP Generated Hero"
                    }
                }
            },
            {
                "id": "qa",
                "title": "Render placed image frame",
                "kind": "read",
                "tool": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": "$CWD",
                    "deliverable_id": "deliv-hero",
                    "target": { "kind": "page", "page_index": 0 }
                }
            },
            {
                "id": "run-media",
                "title": "Invoke image_gen via run_media_tool",
                "kind": "edit",
                "tool": MCP_TOOL_RUN_MEDIA_TOOL,
                "arguments": {
                    "project_dir": "$CWD",
                    "tool_name": "image_gen",
                    "args": {
                        "tool_id": "mock.acp.image",
                        "prompt": "secondary texture variant",
                        "width": 256,
                        "height": 256
                    }
                }
            }
        ]
    });
    fs::write(
        &script_path,
        serde_json::to_string_pretty(&script).expect("serialize script"),
    )
    .expect("write script");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    let started = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: None,
            title: Some("ImageGen ACP E2E".to_string()),
            program: Some(mock_acp_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start mock ACP thread");

    let prompt_resp = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: started.thread.id.clone(),
            prompt: "[mcp-script] generate image and verify render".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send scripted ACP prompt");

    let mut tool_outputs: BTreeMap<String, Value> = BTreeMap::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for ACP turn completion");
        let msg = tokio::time::timeout(remaining, ws.next_message())
            .await
            .expect("WS timeout")
            .expect("WS closed")
            .expect("WS decode");
        if let WsServerMessage::AgentEvent {
            thread_id,
            turn_id,
            event,
            ..
        } = msg
            && thread_id == started.thread.id
            && turn_id == prompt_resp.turn_id
        {
            match event {
                AgentEvent::ToolCallUpdate(update) => {
                    if let Some(raw) = update.raw_output {
                        tool_outputs.insert(update.tool_call_id, raw);
                    }
                }
                AgentEvent::TurnCompleted { stop_reason } => {
                    assert_eq!(stop_reason, StopReason::EndTurn);
                    break;
                }
                AgentEvent::TurnFailed { error } => {
                    panic!("connected mock ACP image_gen turn failed: {error}");
                }
                _ => {}
            }
        }
    }

    // 1. Verify `list_plugins` exposed `mock.acp.image` with `kind == "image_gen"`.
    let discover_out = tool_outputs
        .values()
        .find(|v| v.get("tool").and_then(Value::as_str) == Some(MCP_TOOL_LIST_PLUGINS))
        .expect("list_plugins tool output");
    let media_tools_json = discover_out["structuredContent"].to_string();
    assert!(
        media_tools_json.contains("mock.acp.image") && media_tools_json.contains("image_gen"),
        "list_plugins must expose installed image_gen tool: {media_tools_json}"
    );

    // 2. Verify `generate_image` returned structured `ImageGenResult` with `asset_id` and `layer_id`.
    let gen_out = tool_outputs
        .values()
        .find(|v| v.get("tool").and_then(Value::as_str) == Some(MCP_TOOL_GENERATE_IMAGE))
        .expect("generate_image tool output");
    let gen_result: ImageGenResult = serde_json::from_value(
        gen_out
            .get("structuredContent")
            .cloned()
            .expect("generate_image structuredContent"),
    )
    .expect("generate_image structuredContent must deserialize to ImageGenResult");
    assert!(!gen_result.job_id.is_empty());
    assert_eq!(gen_result.tool_id, "mock.acp.image");
    assert!(!gen_result.asset_id.is_empty());
    assert!(gen_result.relative_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    assert_eq!(gen_result.width, 32);
    assert_eq!(gen_result.height, 32);
    assert_eq!(gen_result.sha256, fixture_sha);
    let placed_layer_id = gen_result
        .layer_id
        .clone()
        .expect("generate_image with placement must return layer_id");
    assert_eq!(gen_result.deliverable_id.as_deref(), Some("deliv-hero"));
    assert_eq!(gen_result.page_id.as_deref(), Some("page-1"));
    assert!(gen_result.revision.is_some());

    // 3. Verify `render_frame` rendered a valid non-blank PNG of the placed layer.
    let render_out = tool_outputs
        .values()
        .find(|v| v.get("renders").is_some())
        .expect("render_frame tool output");
    let render_path = render_out["renders"][0]["output_path"]
        .as_str()
        .expect("render_frame output_path");
    let rendered_bytes = fs::read(render_path).expect("read rendered qa png");
    let decoded = decode_png_bytes(&rendered_bytes).expect("decode rendered png");
    assert_eq!(decoded.width, 160);
    assert_eq!(decoded.height, 120);
    let (pixels, _) = decoded.pixels.as_chunks::<4>();
    let first = pixels[0];
    assert!(
        pixels.iter().any(|&p| p != first),
        "rendered page with placed Image Layer must not be blank/uniform"
    );

    // 4. Verify `run_media_tool` `"image_gen"` succeeded and returned a second distinct asset.
    let run_media_out = tool_outputs
        .values()
        .find(|v| v.get("tool").and_then(Value::as_str) == Some(MCP_TOOL_RUN_MEDIA_TOOL))
        .expect("run_media_tool output");
    let run_media_result: ImageGenResult = serde_json::from_value(
        run_media_out
            .get("structuredContent")
            .cloned()
            .expect("run_media_tool image_gen structuredContent"),
    )
    .expect("run_media_tool image_gen must deserialize to ImageGenResult");
    assert_ne!(run_media_result.asset_id, gen_result.asset_id);
    assert_eq!(run_media_result.layer_id, None);
    assert!(project_dir.join(&run_media_result.relative_path).is_file());

    // 5. Verify persisted `zonda.json` matches returned IDs.
    let (_, persisted) = load_project_dir(&project_dir).expect("load persisted project");
    assert!(persisted.media.contains_key(&gen_result.asset_id));
    assert!(persisted.media.contains_key(&run_media_result.asset_id));
    let pages = match &persisted.compositions["comp-hero"].body {
        CompositionKind::Static { pages } => pages,
        CompositionKind::Timed { .. } => panic!("expected static"),
    };
    assert!(
        pages[0].layers.iter().any(|l| {
            l.id == placed_layer_id
                && l.name == "ACP Generated Hero"
                && l.content
                    == LayerKind::Image {
                        media_id: gen_result.asset_id.clone(),
                    }
        }),
        "placed Image Layer must persist with returned layer_id and asset_id"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_image_gen_rejects_corrupt_raster_oversized_dimensions_invalid_requests_and_security_violations()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let fixture_png = fixture_quad_png();
    let external_ref = tmp.path().join("ref.png");
    fs::copy(&fixture_png, &external_ref).expect("copy ref");

    // Empty project with NO configured image_gen tools (starter templates must not auto-run).
    let (empty_proj_dir, _) = seed_static_project_with_reference(
        &projects_dir.join("no-tools-proj"),
        "No ImageGen Tools",
        &external_ref,
    );

    // Project with hostile mock tools: corrupt non-raster bytes & forged 16385x16385 PNG IHDR.
    let (hostile_proj_dir, _) = seed_static_project_with_reference(
        &projects_dir.join("hostile-img-proj"),
        "Hostile ImageGen",
        &external_ref,
    );
    let hostile_proj_str = hostile_proj_dir.to_string_lossy().into_owned();
    let mock_bin = ensure_mock_media_tool_binary();

    let forged_png_path = tmp.path().join("forged_oversized.png");
    fs::write(
        &forged_png_path,
        build_forged_oversized_png(MAX_CANVAS_DIMENSION + 1, MAX_CANVAS_DIMENSION + 1),
    )
    .expect("write forged png");

    let corrupt_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "hostile.corrupt.image".to_string(),
        name: "Corrupt Output Tool".to_string(),
        version: "0.1.0".to_string(),
        description: None,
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
                "--prompt".to_string(),
                "{prompt}".to_string(),
                "--invalid-output".to_string(),
                "<html><body>not-a-raster-image</body></html>".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 15_000,
            max_output_bytes: 1024 * 1024,
            output_extension: Some("png".to_string()),
        })),
    };
    write_tool_manifest(
        &hostile_proj_dir
            .join(PLUGINS_DIR_NAME)
            .join("hostile-corrupt")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &corrupt_tool,
    );

    let oversized_dim_tool =
        make_subprocess_image_tool("hostile.oversized.image", &mock_bin, &forged_png_path, None);
    write_tool_manifest(
        &hostile_proj_dir
            .join(PLUGINS_DIR_NAME)
            .join("hostile-oversized")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &oversized_dim_tool,
    );

    let good_tool = make_subprocess_image_tool("good.image", &mock_bin, &fixture_png, None);
    write_tool_manifest(
        &hostile_proj_dir
            .join(PLUGINS_DIR_NAME)
            .join("good-image")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &good_tool,
    );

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
    .expect("start zondad");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let host = format!("127.0.0.1:{port}");

    // 1. Security middleware on `POST /v1/media-jobs/image-gen`.
    let valid_http_body = serde_json::to_string(&ImageGenJobStartRequest {
        project_dir: hostile_proj_str.clone(),
        request: ImageGenRequest {
            tool_id: Some("good.image".to_string()),
            prompt: "security test".to_string(),
            negative_prompt: None,
            width: None,
            height: None,
            aspect_ratio: None,
            seed: None,
            reference_asset_ids: Vec::new(),
            placement: None,
        },
        config_dir: None,
    })
    .expect("serialize request");

    let (st_unauth, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/image-gen",
        &host,
        None,
        None,
        &valid_http_body,
    )
    .await;
    assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);

    let (st_origin, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/image-gen",
        &host,
        Some(&token),
        Some("https://evil.example"),
        &valid_http_body,
    )
    .await;
    assert_eq!(st_origin, StatusCode::FORBIDDEN);

    let (st_host, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/image-gen",
        "evil.example:8080",
        Some(&token),
        None,
        &valid_http_body,
    )
    .await;
    assert_eq!(st_host, StatusCode::FORBIDDEN);

    // `ImageGenJobStartRequest` rejects unknown JSON fields.
    assert!(
        serde_json::from_value::<ImageGenJobStartRequest>(json!({
            "project_dir": hostile_proj_str,
            "request": { "prompt": "ok" },
            "extra_smuggled": true
        }))
        .is_err(),
        "ImageGenJobStartRequest must deny unknown fields"
    );

    // 2. Pre-dispatch request validation & traversal rejection over HTTP.
    let invalid_requests = [
        ImageGenJobStartRequest {
            project_dir: "../escape".to_string(),
            request: ImageGenRequest {
                tool_id: Some("good.image".to_string()),
                prompt: "valid".to_string(),
                negative_prompt: None,
                width: None,
                height: None,
                aspect_ratio: None,
                seed: None,
                reference_asset_ids: Vec::new(),
                placement: None,
            },
            config_dir: None,
        },
        ImageGenJobStartRequest {
            project_dir: hostile_proj_str.clone(),
            request: ImageGenRequest {
                tool_id: Some("good.image".to_string()),
                prompt: "   ".to_string(),
                negative_prompt: None,
                width: None,
                height: None,
                aspect_ratio: None,
                seed: None,
                reference_asset_ids: Vec::new(),
                placement: None,
            },
            config_dir: None,
        },
        ImageGenJobStartRequest {
            project_dir: hostile_proj_str.clone(),
            request: ImageGenRequest {
                tool_id: Some("good.image".to_string()),
                prompt: "x".repeat(MAX_IMAGE_GEN_PROMPT_BYTES + 1),
                negative_prompt: None,
                width: None,
                height: None,
                aspect_ratio: None,
                seed: None,
                reference_asset_ids: Vec::new(),
                placement: None,
            },
            config_dir: None,
        },
        ImageGenJobStartRequest {
            project_dir: hostile_proj_str.clone(),
            request: ImageGenRequest {
                tool_id: Some("good.image".to_string()),
                prompt: "bad dims".to_string(),
                negative_prompt: None,
                width: Some(512),
                height: None,
                aspect_ratio: None,
                seed: None,
                reference_asset_ids: Vec::new(),
                placement: None,
            },
            config_dir: None,
        },
    ];
    for req in &invalid_requests {
        assert!(
            client.start_image_gen_job(req).await.is_err(),
            "malformed/traversal ImageGenJobStartRequest must be rejected: {req:?}"
        );
    }

    // 3. Corrupt non-raster output and forged 16385x16385 PNG must fail cleanly without importing.
    let _ = client
        .reload_plugins(Some(&hostile_proj_dir), Some(&config_dir))
        .await
        .expect("reload hostile plugins");
    let media_count_before = load_project_dir(&hostile_proj_dir)
        .expect("load before")
        .1
        .media
        .len();

    let mut ws = client
        .connect_ws(Some(&hostile_proj_dir))
        .await
        .expect("connect ws");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    for tool_id in ["hostile.corrupt.image", "hostile.oversized.image"] {
        let started = client
            .start_image_gen_job(&ImageGenJobStartRequest {
                project_dir: hostile_proj_str.clone(),
                request: ImageGenRequest {
                    tool_id: Some(tool_id.to_string()),
                    prompt: "adversarial raster validation".to_string(),
                    negative_prompt: None,
                    width: None,
                    height: None,
                    aspect_ratio: None,
                    seed: None,
                    reference_asset_ids: Vec::new(),
                    placement: None,
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            })
            .await
            .expect("start adversarial job");
        let (events, _) = collect_media_job_events_until_terminal(
            &mut ws,
            &hostile_proj_str,
            started.job.job_id.as_str(),
            Duration::from_secs(10),
        )
        .await;
        assert!(
            matches!(
                events.last().expect("final event").1.state,
                MediaJobState::Failed { .. }
            ),
            "tool `{tool_id}` must fail raster validation, got: {:?}",
            events.last()
        );
    }

    // Unknown reference asset ID and invalid placement deliverable must fail without mutating project.
    let bad_ref_res = client
        .start_image_gen_job(&ImageGenJobStartRequest {
            project_dir: hostile_proj_str.clone(),
            request: ImageGenRequest {
                tool_id: Some("good.image".to_string()),
                prompt: "missing ref".to_string(),
                negative_prompt: None,
                width: None,
                height: None,
                aspect_ratio: None,
                seed: None,
                reference_asset_ids: vec!["nonexistent-media-id".to_string()],
                placement: None,
            },
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await;
    if let Ok(started) = bad_ref_res {
        let (events, _) = collect_media_job_events_until_terminal(
            &mut ws,
            &hostile_proj_str,
            started.job.job_id.as_str(),
            Duration::from_secs(10),
        )
        .await;
        assert!(matches!(
            events.last().expect("final bad ref event").1.state,
            MediaJobState::Failed { .. }
        ));
    }

    let (_, proj_after_hostile) =
        load_project_dir(&hostile_proj_dir).expect("load after hostile");
    assert_eq!(
        proj_after_hostile.media.len(),
        media_count_before,
        "failed/corrupt image_gen jobs must never pollute zonda.json Smart Media"
    );

    // 4. MCP adversarial checks: malformed params, traversal, and unconfigured empty project.
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_GENERATE_IMAGE,
        json!({ "project_dir": hostile_proj_str, "prompt": "" }),
        "empty prompt",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_GENERATE_IMAGE,
        json!({
            "project_dir": hostile_proj_str,
            "prompt": "huge",
            "width": MAX_CANVAS_DIMENSION + 1,
            "height": MAX_CANVAS_DIMENSION + 1
        }),
        "oversized dimensions",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_GENERATE_IMAGE,
        json!({ "project_dir": "../escape", "prompt": "traversal" }),
        "traversal project_dir",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_GENERATE_IMAGE,
        json!({
            "project_dir": empty_proj_dir.to_string_lossy().into_owned(),
            "prompt": "no configured tool"
        }),
        "project without configured image_gen tools",
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

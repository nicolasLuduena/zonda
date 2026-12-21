//! Frozen acceptance tests for Issue #141 (`zondad` `inpaint_edit` Media Tool capability:
//! deterministic mask rasterization & cache-path validation, non-destructive Smart Media Erase &
//! Inpaint flows via mock subprocess and loopback mock HTTP tools, provenance recording,
//! `ReplaceLayerAsset` / `AddLayerAbove` atomic Transactions preserving `Transform2D` + 1-click
//! Undo, MCP `inpaint_edit`, and adversarial security/corruption guards).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream as StdTcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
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
use zonda_acp::{MCP_TOOL_INPAINT_EDIT, MCP_TOOL_MEDIA_JOB_STATUS, MCP_TOOL_RELOAD_PLUGINS};
use zonda_doc::{
    ASSETS_DIR_NAME, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat,
    INTERNALS_DIR_NAME, Layer, LayerKind, MediaStorage, Page, Project, Transform2D,
    init_project_in_dir, load_project_dir, save_project_dir, sha256_file,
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
    InpaintApplyMode, InpaintBrushStroke, InpaintEditRequest, InpaintMask, NormalizedMaskPoint,
    NormalizedMaskRect,
};
use zonda_render::{RgbaImageBuffer, decode_png_bytes, encode_png_bytes};
use zondad::inpaint::{INPAINT_MASKS_CACHE_SUBDIR, rasterize_inpaint_mask_png};
use zondad::{
    DaemonClient, DaemonConfig, InpaintMediaJobRequest, MediaJobRecord, MediaJobResponse,
    MediaJobState, SECRETS_FILE_NAME, WsEventStream, WsServerMessage,
    start_daemon_with_http_policy,
};

const INPAINT_TEST_SECRET: &str = "sk-zonda-inpaint-secret-42424242";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
}

fn make_solid_png_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for chunk in pixels.chunks_exact_mut(4) {
        chunk.copy_from_slice(&rgba);
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("solid rgba buffer");
    encode_png_bytes(&buf).expect("encode solid png")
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

fn find_layer<'a>(project: &'a Project, comp_id: &str, page_id: &str, layer_id: &str) -> &'a Layer {
    match &project.compositions[comp_id].body {
        CompositionKind::Static { pages } => pages
            .iter()
            .find(|p| p.id == page_id)
            .expect("page exists")
            .layers
            .iter()
            .find(|l| l.id == layer_id)
            .expect("layer exists"),
        CompositionKind::Timed { .. } => panic!("expected static composition"),
    }
}

fn page_layers<'a>(project: &'a Project, comp_id: &str, page_id: &str) -> &'a [Layer] {
    match &project.compositions[comp_id].body {
        CompositionKind::Static { pages } => &pages
            .iter()
            .find(|p| p.id == page_id)
            .expect("page exists")
            .layers,
        CompositionKind::Timed { .. } => panic!("expected static composition"),
    }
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
                "secrets.json must never be persisted inside Project folder: {}",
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

fn assert_no_temp_inpaint_masks_left(project_dir: &Path) {
    let masks_dir = project_dir
        .join(INTERNALS_DIR_NAME)
        .join("cache")
        .join(INPAINT_MASKS_CACHE_SUBDIR);
    if masks_dir.is_dir() {
        let remaining: Vec<_> = fs::read_dir(&masks_dir)
            .expect("read inpaint_masks cache dir")
            .filter_map(Result::ok)
            .collect();
        assert!(
            remaining.is_empty(),
            "temporary inpaint masks must be cleaned up after job completion, remaining: {remaining:?}"
        );
    }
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
                    assert!(
                        sequence > *last_seq,
                        "WS MediaJobEvent sequence must increase"
                    );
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
struct MockInpaintHttpState {
    expected_bearer: String,
    edited_png_bytes: Vec<u8>,
    base_url: String,
    poll_counter: Arc<AtomicUsize>,
    captured_submits: Arc<Mutex<Vec<Value>>>,
}

async fn spawn_mock_inpaint_http_provider(
    expected_bearer: &str,
    edited_png_bytes: Vec<u8>,
) -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock inpaint provider");
    let addr = listener.local_addr().expect("mock inpaint addr");
    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let captured_submits = Arc::new(Mutex::new(Vec::new()));

    let state = MockInpaintHttpState {
        expected_bearer: format!("Bearer {expected_bearer}"),
        edited_png_bytes,
        base_url: base_url.clone(),
        poll_counter: Arc::new(AtomicUsize::new(0)),
        captured_submits: Arc::clone(&captured_submits),
    };

    let router = Router::new()
        .route(
            "/v1/inpaint",
            post(
                |State(st): State<MockInpaintHttpState>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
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
                    // Verify rasterized mask file actually exists on disk at submit time when provided.
                    if let Some(mask_path) = body.get("mask_path").and_then(Value::as_str) {
                        let mask_bytes = fs::read(mask_path).unwrap_or_default();
                        if !mask_bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                            return (
                                AxumStatusCode::BAD_REQUEST,
                                Json(json!({ "error": "mask_path is not a valid PNG" })),
                            );
                        }
                    }
                    st.captured_submits
                        .lock()
                        .expect("lock submits")
                        .push(body);
                    st.poll_counter.store(0, Ordering::SeqCst);
                    (
                        AxumStatusCode::OK,
                        Json(json!({ "job_id": "inpaint-remote-1" })),
                    )
                },
            ),
        )
        .route(
            "/v1/jobs/inpaint-remote-1",
            get(
                |State(st): State<MockInpaintHttpState>, headers: HeaderMap| async move {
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
                    let payload = if attempt == 1 {
                        json!({ "status": "running", "progress": 0.5 })
                    } else {
                        json!({
                            "status": "succeeded",
                            "progress": 1.0,
                            "output": { "url": format!("{}/v1/artifacts/inpainted.png", st.base_url) }
                        })
                    };
                    (AxumStatusCode::OK, Json(payload))
                },
            ),
        )
        .route(
            "/v1/artifacts/inpainted.png",
            get(|State(st): State<MockInpaintHttpState>| async move {
                (AxumStatusCode::OK, st.edited_png_bytes)
            }),
        )
        .with_state(state);

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (base_url, captured_submits, handle)
}

#[test]
fn deterministic_inpaint_mask_rasterization_and_cache_path_validation() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = init_project_in_dir(
        &tmp.path().join("mask-raster-proj"),
        "Mask Raster",
        "2026-12-21T00:00:00Z",
    )
    .expect("init project");

    // 1. NormalizedRects rasterization: exact dimensions, white inside, black outside, deterministic.
    let rect_mask = InpaintMask::NormalizedRects {
        rects: vec![NormalizedMaskRect {
            x: 0.2,
            y: 0.25,
            width: 0.4,
            height: 0.5,
        }],
    };
    let png_a = rasterize_inpaint_mask_png(&rect_mask, 100, 80, &project_dir)
        .expect("rasterize rect mask A");
    let png_b = rasterize_inpaint_mask_png(&rect_mask, 100, 80, &project_dir)
        .expect("rasterize rect mask B");
    assert_eq!(png_a, png_b, "rect mask rasterization must be deterministic");

    let decoded = decode_png_bytes(&png_a).expect("decode rect mask png");
    assert_eq!(decoded.width, 100);
    assert_eq!(decoded.height, 80);
    let pixel = |buf: &RgbaImageBuffer, x: u32, y: u32| -> [u8; 4] {
        let idx = ((y * buf.width + x) * 4) as usize;
        [
            buf.pixels[idx],
            buf.pixels[idx + 1],
            buf.pixels[idx + 2],
            buf.pixels[idx + 3],
        ]
    };
    assert_eq!(
        pixel(&decoded, 40, 40),
        [255, 255, 255, 255],
        "interior rect pixel must be white (edit region)"
    );
    assert_eq!(
        pixel(&decoded, 5, 5),
        [0, 0, 0, 255],
        "exterior top-left pixel must be black (preserve)"
    );
    assert_eq!(
        pixel(&decoded, 95, 75),
        [0, 0, 0, 255],
        "exterior bottom-right pixel must be black (preserve)"
    );

    // 2. BrushStrokes rasterization: stroke capsule white, far corner black, deterministic.
    let brush_mask = InpaintMask::BrushStrokes {
        strokes: vec![InpaintBrushStroke {
            points: vec![
                NormalizedMaskPoint { x: 0.25, y: 0.25 },
                NormalizedMaskPoint { x: 0.35, y: 0.25 },
            ],
            radius: 0.1,
        }],
    };
    let brush_a = rasterize_inpaint_mask_png(&brush_mask, 100, 100, &project_dir)
        .expect("rasterize brush mask A");
    let brush_b = rasterize_inpaint_mask_png(&brush_mask, 100, 100, &project_dir)
        .expect("rasterize brush mask B");
    assert_eq!(
        brush_a, brush_b,
        "brush stroke rasterization must be deterministic"
    );
    let brush_decoded = decode_png_bytes(&brush_a).expect("decode brush mask png");
    assert_eq!(brush_decoded.width, 100);
    assert_eq!(brush_decoded.height, 100);
    assert_eq!(pixel(&brush_decoded, 25, 25), [255, 255, 255, 255]);
    assert_eq!(pixel(&brush_decoded, 30, 25), [255, 255, 255, 255]);
    assert_eq!(pixel(&brush_decoded, 35, 25), [255, 255, 255, 255]);
    assert_eq!(pixel(&brush_decoded, 90, 90), [0, 0, 0, 255]);

    // 3. Valid CacheMaskPath matching source dimensions passes; mismatch/corrupt/traversal/symlink rejected.
    let cache_dir = project_dir.join(INTERNALS_DIR_NAME).join("cache");
    fs::create_dir_all(&cache_dir).expect("mkdir .zonda/cache");
    let valid_cache_png = cache_dir.join("good_mask.png");
    fs::write(&valid_cache_png, &png_a).expect("write good cache mask");
    let loaded = rasterize_inpaint_mask_png(
        &InpaintMask::CacheMaskPath {
            path: ".zonda/cache/good_mask.png".to_string(),
        },
        100,
        80,
        &project_dir,
    )
    .expect("valid cache mask matching dimensions must pass");
    assert_eq!(loaded, png_a);

    // Dimension mismatch rejected.
    assert!(
        rasterize_inpaint_mask_png(
            &InpaintMask::CacheMaskPath {
                path: ".zonda/cache/good_mask.png".to_string(),
            },
            64,
            64,
            &project_dir,
        )
        .is_err(),
        "CacheMaskPath with mismatched dimensions must be rejected"
    );

    // Non-PNG bytes rejected.
    fs::write(cache_dir.join("corrupt.png"), b"not-a-png").expect("write corrupt png");
    assert!(
        rasterize_inpaint_mask_png(
            &InpaintMask::CacheMaskPath {
                path: ".zonda/cache/corrupt.png".to_string(),
            },
            100,
            80,
            &project_dir,
        )
        .is_err(),
        "corrupt CacheMaskPath must be rejected"
    );

    // Traversal and zero dimensions rejected.
    assert!(
        rasterize_inpaint_mask_png(
            &InpaintMask::CacheMaskPath {
                path: ".zonda/cache/../../outside.png".to_string(),
            },
            100,
            80,
            &project_dir,
        )
        .is_err()
    );
    assert!(rasterize_inpaint_mask_png(&rect_mask, 0, 80, &project_dir).is_err());
    assert!(rasterize_inpaint_mask_png(&rect_mask, 100, 0, &project_dir).is_err());

    // Symlink escaping `.zonda/cache/` rejected on Unix.
    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside_mask.png");
        fs::write(&outside, &png_a).expect("write outside png");
        std::os::unix::fs::symlink(&outside, cache_dir.join("escape_link.png"))
            .expect("create symlink");
        assert!(
            rasterize_inpaint_mask_png(
                &InpaintMask::CacheMaskPath {
                    path: ".zonda/cache/escape_link.png".to_string(),
                },
                100,
                80,
                &project_dir,
            )
            .is_err(),
            "symlinked CacheMaskPath escaping .zonda/cache/ must be rejected"
        );
    }
}

#[tokio::test]
async fn e2e_inpaint_edit_erase_inpaint_mcp_undo_and_adversarial_guards() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    // Distinct deterministic PNG fixtures: original (red), erase result (teal), fill result (amber).
    let orig_png_bytes = make_solid_png_bytes(64, 64, [220, 60, 60, 255]);
    let erase_png_bytes = make_solid_png_bytes(64, 64, [32, 180, 165, 255]);
    let fill_png_bytes = make_solid_png_bytes(64, 64, [240, 170, 40, 255]);

    let external_src = tmp.path().join("hero_source.png");
    let erase_fixture = tmp.path().join("erase_output.png");
    let corrupt_fixture = tmp.path().join("corrupt_output.bin");
    fs::write(&external_src, &orig_png_bytes).expect("write external source");
    fs::write(&erase_fixture, &erase_png_bytes).expect("write erase fixture");
    fs::write(&corrupt_fixture, b"definitely-not-an-image").expect("write corrupt fixture");

    let external_src_sha = sha256_file(&external_src).expect("sha external src");
    let erase_fixture_sha = sha256_file(&erase_fixture).expect("sha erase fixture");
    assert_ne!(external_src_sha, erase_fixture_sha);

    // Seed Project with static Composition, unlocked Image Layer (`layer-hero`) with non-trivial
    // Transform2D, and a locked Image Layer (`layer-locked`).
    let hero_transform = Transform2D {
        x: 145.5,
        y: 92.25,
        scale_x: 1.25,
        scale_y: 0.85,
        rotation_deg: 12.0,
    };
    let (project_dir, mut project) = init_project_in_dir(
        &projects_dir.join("inpaint-e2e"),
        "Inpaint E2E",
        "2026-12-21T00:00:00Z",
    )
    .expect("init project");
    let hero_media = smart_media_import(
        &project_dir,
        &external_src,
        "media-hero",
        ImportOptions::default(),
    )
    .expect("import media-hero");
    let orig_asset_path = project_dir.join(&hero_media.asset_path);
    let orig_asset_sha = sha256_file(&orig_asset_path).expect("sha orig asset");
    assert_eq!(orig_asset_sha, external_src_sha);
    project
        .media
        .insert(hero_media.id.clone(), hero_media.clone());

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Stage".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(20, 24, 32, 255),
                    layers: vec![
                        Layer {
                            id: "layer-hero".to_string(),
                            name: "Hero Photo".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: hero_transform,
                            content: LayerKind::Image {
                                media_id: "media-hero".to_string(),
                            },
                        },
                        Layer {
                            id: "layer-locked".to_string(),
                            name: "Locked Badge".to_string(),
                            visible: true,
                            locked: true,
                            opacity: 1.0,
                            transform: Transform2D::default(),
                            content: LayerKind::Image {
                                media_id: "media-hero".to_string(),
                            },
                        },
                    ],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Main Poster".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );
    let _ = save_project_dir(&project_dir, &project).expect("save seeded project");

    // Start hermetic loopback mock HTTP provider for Inpaint / Generative Fill.
    let (mock_base_url, captured_submits, mock_http_handle) =
        spawn_mock_inpaint_http_provider(INPAINT_TEST_SECRET, fill_png_bytes.clone()).await;
    let fill_expected_sha = zonda_doc::sha256_bytes(&fill_png_bytes);
    assert_ne!(fill_expected_sha, orig_asset_sha);

    // Register project-local Media Tools:
    // 1. Subprocess InpaintEdit (Erase verification via zonda-mock-media-tool)
    // 2. HttpAsync InpaintEdit (Generative Fill verification via loopback mock HTTP)
    // 3. Subprocess InpaintEdit producing corrupt non-image bytes (adversarial)
    // 4. Non-InpaintEdit ImageGen tool (adversarial kind mismatch)
    let mock_bin = ensure_mock_media_tool_binary();
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);

    let sub_inpaint_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.inpaint.sub".to_string(),
        name: "Mock Subprocess Inpaint".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Hermetic subprocess Magic Erase mock".to_string()),
        kind: MediaToolKind::InpaintEdit,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 2 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--input-image".to_string(),
                "{input_image_path}".to_string(),
                "--mask".to_string(),
                "{mask_path}".to_string(),
                "--mode".to_string(),
                "{mode}".to_string(),
                "--require-mode".to_string(),
                "erase".to_string(),
                "--prompt".to_string(),
                "{prompt}".to_string(),
                "--fixture".to_string(),
                erase_fixture.to_string_lossy().into_owned(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--progress".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 15_000,
            max_output_bytes: 2 * 1024 * 1024,
            output_extension: Some("png".to_string()),
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-inpaint-sub")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &sub_inpaint_tool,
    );

    let mut auth_headers = BTreeMap::new();
    auth_headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:INPAINT_API_KEY}".to_string(),
    );
    let http_inpaint_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.inpaint.http".to_string(),
        name: "Mock HttpAsync Inpaint".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Hermetic loopback HttpAsync Generative Fill mock".to_string()),
        kind: MediaToolKind::InpaintEdit,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 2 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: format!("{mock_base_url}/v1/inpaint"),
                method: HttpMethod::Post,
                headers: auth_headers.clone(),
                body_template: json!({
                    "mode": "{mode}",
                    "prompt": "{prompt}",
                    "seed": "{seed}",
                    "input_image_path": "{input_image_path}",
                    "mask_path": "{mask_path}"
                }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: format!("{mock_base_url}/v1/jobs/{{job_id}}"),
                method: HttpMethod::Get,
                headers: auth_headers,
                interval_ms: 20,
                max_attempts: 25,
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
            .join("mock-inpaint-http")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &http_inpaint_tool,
    );

    let corrupt_inpaint_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.inpaint.corrupt".to_string(),
        name: "Mock Corrupt Inpaint".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::InpaintEdit,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 10_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--fixture".to_string(),
                corrupt_fixture.to_string_lossy().into_owned(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 10_000,
            max_output_bytes: 1024 * 1024,
            output_extension: Some("png".to_string()),
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-inpaint-corrupt")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &corrupt_inpaint_tool,
    );

    let wrong_kind_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.imagegen.not_inpaint".to_string(),
        name: "Mock ImageGen".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 10_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--fixture".to_string(),
                erase_fixture.to_string_lossy().into_owned(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 10_000,
            max_output_bytes: 1024 * 1024,
            output_extension: Some("png".to_string()),
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-imagegen")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &wrong_kind_tool,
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
    let project_str = project_dir.to_string_lossy().into_owned();
    let config_str = config_dir.to_string_lossy().into_owned();

    // Store BYOK secret & reload plugins.
    let _ = client
        .set_secret("INPAINT_API_KEY", INPAINT_TEST_SECRET, Some(&config_dir))
        .await
        .expect("set INPAINT_API_KEY");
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

    // --- 1. Subprocess Magic Erase + ReplaceLayerAsset + Transform2D preservation + 1-click Undo ---
    let erase_started: MediaJobResponse = client
        .start_inpaint_job(&InpaintMediaJobRequest {
            project_dir: project_str.clone(),
            request: InpaintEditRequest {
                asset_id: None,
                composition_id: Some("comp-main".to_string()),
                page_id: Some("page-1".to_string()),
                layer_id: Some("layer-hero".to_string()),
                tool_id: Some("mock.inpaint.sub".to_string()),
                mask: InpaintMask::NormalizedRects {
                    rects: vec![NormalizedMaskRect {
                        x: 0.25,
                        y: 0.25,
                        width: 0.5,
                        height: 0.5,
                    }],
                },
                prompt: Some("   ".to_string()),
                seed: None,
                apply_mode: InpaintApplyMode::ReplaceLayerAsset,
            },
            config_dir: Some(config_str.clone()),
        })
        .await
        .expect("start subprocess erase job");
    assert_eq!(erase_started.job.tool_kind, MediaToolKind::InpaintEdit);

    let (erase_events, erase_saw_diff) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        erase_started.job.job_id.as_str(),
        Duration::from_secs(10),
    )
    .await;
    assert!(
        erase_saw_diff,
        "ReplaceLayerAsset inpaint commit must broadcast WS Diff"
    );
    let (erase_asset_id, erase_rel_path) = match &erase_events.last().expect("final").1.state {
        MediaJobState::Succeeded {
            asset_id,
            relative_path,
        } => (asset_id.clone(), relative_path.clone()),
        other => panic!("expected Succeeded for subprocess erase job, got {other:?}"),
    };
    assert_ne!(erase_asset_id, "media-hero");
    assert!(erase_rel_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    let erase_disk_path = project_dir.join(&erase_rel_path);
    #[cfg(unix)]
    assert_regular_non_link_file(&erase_disk_path);
    assert_eq!(
        sha256_file(&erase_disk_path).expect("erase disk sha"),
        erase_fixture_sha
    );
    assert_eq!(
        sha256_file(&orig_asset_path).expect("orig asset sha after erase"),
        orig_asset_sha,
        "original project Smart Media image must NEVER be mutated by Magic Erase"
    );
    assert_eq!(
        sha256_file(&external_src).expect("external src sha after erase"),
        external_src_sha,
        "external source image must NEVER be mutated by Magic Erase"
    );
    assert_no_temp_inpaint_masks_left(&project_dir);

    let (_, proj_after_erase) = load_project_dir(&project_dir).expect("load after erase");
    let erase_media = proj_after_erase
        .media
        .get(&erase_asset_id)
        .expect("new erase Smart Media registered");
    assert_eq!(erase_media.storage, MediaStorage::CopiedAsset);
    assert_eq!(erase_media.sha256, erase_fixture_sha);
    assert!(
        proj_after_erase
            .ext
            .contains_key(MEDIA_PROVENANCE_EXT_NAMESPACE)
    );
    let prov_erase = read_media_provenance_ext(&proj_after_erase)
        .expect("parse provenance")
        .expect("provenance present");
    let erase_entry = prov_erase
        .entries
        .get(&erase_asset_id)
        .expect("erase provenance entry");
    assert_eq!(erase_entry.tool_id, "mock.inpaint.sub");
    assert_eq!(erase_entry.tool_kind, MediaToolKind::InpaintEdit);
    assert_eq!(erase_entry.backend_kind, MediaToolBackendKind::Subprocess);
    assert_eq!(erase_entry.asset_sha256, erase_fixture_sha);
    assert_eq!(
        erase_entry.sanitized_params.get("mode"),
        Some(&json!("erase"))
    );
    assert_eq!(
        erase_entry.sanitized_params.get("source_asset_id"),
        Some(&json!("media-hero"))
    );

    // ReplaceLayerAsset swapped media_id while preserving exact Transform2D.
    let replaced_hero = find_layer(&proj_after_erase, "comp-main", "page-1", "layer-hero");
    assert_eq!(
        replaced_hero.content,
        LayerKind::Image {
            media_id: erase_asset_id.clone()
        }
    );
    assert_eq!(
        replaced_hero.transform, hero_transform,
        "ReplaceLayerAsset must preserve exact Transform2D"
    );

    // 1-click Undo restores original `media-hero` and exact `Transform2D`.
    let _ = client.undo(&project_dir).await.expect("undo erase replace");
    let (_, proj_after_undo_erase) = load_project_dir(&project_dir).expect("load after undo");
    let restored_hero = find_layer(&proj_after_undo_erase, "comp-main", "page-1", "layer-hero");
    assert_eq!(
        restored_hero.content,
        LayerKind::Image {
            media_id: "media-hero".to_string()
        },
        "1-click Undo must restore original layer media_id"
    );
    assert_eq!(restored_hero.transform, hero_transform);

    // --- 2. Loopback HttpAsync Generative Fill + BrushStrokes + AddLayerAbove + Undo ---
    let fill_started = client
        .start_inpaint_job(&InpaintMediaJobRequest {
            project_dir: project_str.clone(),
            request: InpaintEditRequest {
                asset_id: Some("media-hero".to_string()),
                composition_id: Some("comp-main".to_string()),
                page_id: Some("page-1".to_string()),
                layer_id: Some("layer-hero".to_string()),
                tool_id: Some("mock.inpaint.http".to_string()),
                mask: InpaintMask::BrushStrokes {
                    strokes: vec![InpaintBrushStroke {
                        points: vec![
                            NormalizedMaskPoint { x: 0.2, y: 0.3 },
                            NormalizedMaskPoint { x: 0.6, y: 0.3 },
                        ],
                        radius: 0.08,
                    }],
                },
                prompt: Some("warm sunlit studio desk".to_string()),
                seed: Some(42),
                apply_mode: InpaintApplyMode::AddLayerAbove,
            },
            config_dir: Some(config_str.clone()),
        })
        .await
        .expect("start http inpaint fill job");

    let (fill_events, fill_saw_diff) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        fill_started.job.job_id.as_str(),
        Duration::from_secs(10),
    )
    .await;
    assert!(
        fill_saw_diff,
        "AddLayerAbove inpaint commit must broadcast WS Diff"
    );
    let (fill_asset_id, fill_rel_path) = match &fill_events.last().expect("final fill").1.state {
        MediaJobState::Succeeded {
            asset_id,
            relative_path,
        } => (asset_id.clone(), relative_path.clone()),
        other => panic!("expected Succeeded for http fill job, got {other:?}"),
    };
    assert_eq!(
        sha256_file(&project_dir.join(&fill_rel_path)).expect("fill disk sha"),
        fill_expected_sha
    );
    assert_eq!(
        sha256_file(&orig_asset_path).expect("orig sha after fill"),
        orig_asset_sha,
        "original Smart Media must NEVER be mutated by Generative Fill"
    );
    assert_no_temp_inpaint_masks_left(&project_dir);

    // Verify submitted HTTP body carried mode=inpaint, prompt, and seed.
    {
        let submits = captured_submits.lock().expect("lock submits");
        assert!(!submits.is_empty());
        let first_submit = &submits[0];
        assert_eq!(first_submit["mode"], "inpaint");
        assert_eq!(first_submit["prompt"], "warm sunlit studio desk");
        assert_eq!(first_submit["seed"], json!(42));
    }

    let (_, proj_after_fill) = load_project_dir(&project_dir).expect("load after fill");
    let prov_fill = read_media_provenance_ext(&proj_after_fill)
        .expect("parse fill provenance")
        .expect("provenance present");
    let fill_entry = prov_fill
        .entries
        .get(&fill_asset_id)
        .expect("fill provenance entry");
    assert_eq!(fill_entry.tool_id, "mock.inpaint.http");
    assert_eq!(fill_entry.tool_kind, MediaToolKind::InpaintEdit);
    assert_eq!(fill_entry.backend_kind, MediaToolBackendKind::HttpAsync);
    assert_eq!(fill_entry.asset_sha256, fill_expected_sha);
    assert_eq!(
        fill_entry.sanitized_params.get("mode"),
        Some(&json!("inpaint"))
    );
    assert_eq!(
        fill_entry.sanitized_params.get("source_asset_id"),
        Some(&json!("media-hero"))
    );
    assert_eq!(
        fill_entry.sanitized_params.get("prompt"),
        Some(&json!("warm sunlit studio desk"))
    );

    // AddLayerAbove inserted new Image Layer immediately above `layer-hero` with exact Transform2D.
    let layers_after_fill = page_layers(&proj_after_fill, "comp-main", "page-1");
    assert_eq!(layers_after_fill.len(), 3);
    assert_eq!(layers_after_fill[0].id, "layer-hero");
    assert_eq!(
        layers_after_fill[1].content,
        LayerKind::Image {
            media_id: fill_asset_id.clone()
        }
    );
    assert_eq!(
        layers_after_fill[1].transform, hero_transform,
        "AddLayerAbove must preserve target layer Transform2D"
    );

    // Undo cleanly removes the added layer.
    let _ = client.undo(&project_dir).await.expect("undo add layer above");
    let (_, proj_after_undo_fill) = load_project_dir(&project_dir).expect("load after undo fill");
    assert_eq!(
        page_layers(&proj_after_undo_fill, "comp-main", "page-1").len(),
        2,
        "Undo of AddLayerAbove must remove added layer"
    );

    // --- 3. MCP `inpaint_edit` over token-gated loopback MCP server ---
    let _ = mcp_ok(
        port,
        &token,
        MCP_TOOL_RELOAD_PLUGINS,
        json!({ "project_dir": project_str }),
    );
    let mcp_started = mcp_ok(
        port,
        &token,
        MCP_TOOL_INPAINT_EDIT,
        json!({
            "project_dir": project_str,
            "composition_id": "comp-main",
            "page_id": "page-1",
            "layer_id": "layer-hero",
            "tool_id": "mock.inpaint.http",
            "mask": {
                "kind": "normalized_rects",
                "rects": [{ "x": 0.1, "y": 0.1, "width": 0.3, "height": 0.3 }]
            },
            "prompt": "editorial marble surface",
            "apply_mode": "replace_layer_asset"
        }),
    );
    let mcp_job_id = mcp_started["job"]["job_id"]
        .as_str()
        .expect("MCP inpaint_edit returns job.job_id")
        .to_string();

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut mcp_done = None;
    while Instant::now() < deadline {
        let status = mcp_ok(
            port,
            &token,
            MCP_TOOL_MEDIA_JOB_STATUS,
            json!({ "project_dir": project_str, "job_id": mcp_job_id }),
        );
        if status["job"]["state"]["state"].as_str() == Some("succeeded") {
            mcp_done = Some(status);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let mcp_done = mcp_done.expect("MCP inpaint_edit job must succeed");
    let mcp_asset_id = mcp_done["job"]["state"]["asset_id"]
        .as_str()
        .expect("MCP asset_id")
        .to_string();
    let (_, proj_after_mcp) = load_project_dir(&project_dir).expect("load after MCP");
    let mcp_hero = find_layer(&proj_after_mcp, "comp-main", "page-1", "layer-hero");
    assert_eq!(
        mcp_hero.content,
        LayerKind::Image {
            media_id: mcp_asset_id
        }
    );
    assert_eq!(mcp_hero.transform, hero_transform);

    // --- 4. Adversarial checks ---
    // 4a. Corrupt/non-image tool output fails cleanly without polluting assets/ or mutating layer.
    let assets_before_corrupt: usize = fs::read_dir(project_dir.join(ASSETS_DIR_NAME))
        .expect("read assets dir")
        .filter_map(Result::ok)
        .count();
    let media_count_before_corrupt = proj_after_mcp.media.len();

    let corrupt_started = client
        .start_inpaint_job(&InpaintMediaJobRequest {
            project_dir: project_str.clone(),
            request: InpaintEditRequest {
                asset_id: Some("media-hero".to_string()),
                composition_id: Some("comp-main".to_string()),
                page_id: Some("page-1".to_string()),
                layer_id: Some("layer-hero".to_string()),
                tool_id: Some("mock.inpaint.corrupt".to_string()),
                mask: InpaintMask::NormalizedRects {
                    rects: vec![NormalizedMaskRect {
                        x: 0.1,
                        y: 0.1,
                        width: 0.2,
                        height: 0.2,
                    }],
                },
                prompt: None,
                seed: None,
                apply_mode: InpaintApplyMode::ReplaceLayerAsset,
            },
            config_dir: Some(config_str.clone()),
        })
        .await
        .expect("start corrupt inpaint job");
    let (corrupt_events, _) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        corrupt_started.job.job_id.as_str(),
        Duration::from_secs(5),
    )
    .await;
    assert!(
        matches!(
            &corrupt_events.last().expect("corrupt final").1.state,
            MediaJobState::Failed { reason } if !reason.trim().is_empty()
        ),
        "corrupt tool output must fail job cleanly"
    );
    assert_no_temp_inpaint_masks_left(&project_dir);
    let assets_after_corrupt: usize = fs::read_dir(project_dir.join(ASSETS_DIR_NAME))
        .expect("read assets dir")
        .filter_map(Result::ok)
        .count();
    assert_eq!(
        assets_after_corrupt, assets_before_corrupt,
        "failed corrupt inpaint job must not leave orphan files in assets/"
    );
    let (_, proj_after_corrupt) = load_project_dir(&project_dir).expect("load after corrupt");
    assert_eq!(proj_after_corrupt.media.len(), media_count_before_corrupt);

    // 4b. Locked layer with ReplaceLayerAsset rejected immediately.
    assert!(
        client
            .start_inpaint_job(&InpaintMediaJobRequest {
                project_dir: project_str.clone(),
                request: InpaintEditRequest {
                    asset_id: None,
                    composition_id: Some("comp-main".to_string()),
                    page_id: Some("page-1".to_string()),
                    layer_id: Some("layer-locked".to_string()),
                    tool_id: Some("mock.inpaint.sub".to_string()),
                    mask: InpaintMask::NormalizedRects {
                        rects: vec![NormalizedMaskRect {
                            x: 0.1,
                            y: 0.1,
                            width: 0.2,
                            height: 0.2,
                        }],
                    },
                    prompt: None,
                    seed: None,
                    apply_mode: InpaintApplyMode::ReplaceLayerAsset,
                },
                config_dir: Some(config_str.clone()),
            })
            .await
            .is_err(),
        "ReplaceLayerAsset targeting a locked layer must be rejected"
    );

    // 4c. Non-InpaintEdit tool_id rejected.
    assert!(
        client
            .start_inpaint_job(&InpaintMediaJobRequest {
                project_dir: project_str.clone(),
                request: InpaintEditRequest {
                    asset_id: Some("media-hero".to_string()),
                    composition_id: None,
                    page_id: None,
                    layer_id: None,
                    tool_id: Some("mock.imagegen.not_inpaint".to_string()),
                    mask: InpaintMask::NormalizedRects {
                        rects: vec![NormalizedMaskRect {
                            x: 0.1,
                            y: 0.1,
                            width: 0.2,
                            height: 0.2,
                        }],
                    },
                    prompt: None,
                    seed: None,
                    apply_mode: InpaintApplyMode::ImportOnly,
                },
                config_dir: Some(config_str.clone()),
            })
            .await
            .is_err(),
        "non-InpaintEdit tool_id must be rejected by inpaint endpoint"
    );

    // 4d. Traversal CacheMaskPath rejected over HTTP.
    assert!(
        client
            .start_inpaint_job(&InpaintMediaJobRequest {
                project_dir: project_str.clone(),
                request: InpaintEditRequest {
                    asset_id: Some("media-hero".to_string()),
                    composition_id: None,
                    page_id: None,
                    layer_id: None,
                    tool_id: Some("mock.inpaint.sub".to_string()),
                    mask: InpaintMask::CacheMaskPath {
                        path: ".zonda/cache/../../etc/passwd.png".to_string(),
                    },
                    prompt: None,
                    seed: None,
                    apply_mode: InpaintApplyMode::ImportOnly,
                },
                config_dir: Some(config_str),
            })
            .await
            .is_err(),
        "traversal CacheMaskPath must be rejected"
    );

    // 4e. Localhost security middleware on POST /v1/media-jobs/inpaint (unauth, foreign Origin, bad Host).
    let (st_unauth, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/inpaint",
        &host,
        None,
        None,
        "{}",
    )
    .await;
    assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);

    let (st_origin, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/inpaint",
        &host,
        Some(&token),
        Some("https://evil.example"),
        "{}",
    )
    .await;
    assert_eq!(st_origin, StatusCode::FORBIDDEN);

    let (st_host, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/inpaint",
        "evil.example:9999",
        Some(&token),
        None,
        "{}",
    )
    .await;
    assert_eq!(st_host, StatusCode::FORBIDDEN);

    // Final non-destructive immutability & zero-secret-leakage checks.
    assert_eq!(
        sha256_file(&orig_asset_path).expect("final orig asset sha"),
        orig_asset_sha
    );
    assert_eq!(
        sha256_file(&external_src).expect("final external src sha"),
        external_src_sha
    );
    assert_dir_contains_no_secret(&project_dir, INPAINT_TEST_SECRET);

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
    mock_http_handle.abort();
}

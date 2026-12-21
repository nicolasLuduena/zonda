//! Frozen acceptance tests for Issue #138 (A4: AI Background Removal & Cutout `matte_segment`):
//! - Strict non-destructive invariant: source image file SHA-256 unchanged before and after execution.
//! - Subprocess (`zonda-mock-media-tool` with `{input_image_path}`, `{output_path}`, `{hint_json}`)
//!   and loopback mock HTTP (`HttpAsync` under `HttpEndpointPolicy::allow_loopback_for_tests()`)
//!   execution with secret redaction.
//! - Output validation: RGBA PNG with alpha channel (color type 6) within dimension/byte bounds;
//!   RGB PNG without alpha, corrupt/truncated PNG, non-PNG bytes, empty output, and oversized IHDR
//!   all rejected cleanly without importing or mutating target layers.
//! - New Smart Media asset imported under `<project>/assets/` with `ext["zonda.media_provenance"]`
//!   linking back to `source_asset_id`.
//! - `ImportOnly`, `ReplaceLayerAsset`, and `AddLayerAbove` modes preserving non-identity
//!   `Transform2D` with atomic `undo` / `redo`.
//! - End-to-end MCP `matte_segment` invocation by mock ACP agent (`zonda-mock-acp`).
//! - Adversarial request/layer-lock/non-image/HTTP-security checks and `CommandRegistry`
//!   `layer.remove_background` gating.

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
use zonda_acp::{
    AgentEvent, AgentProfileKind, MCP_TOOL_MATTE_SEGMENT, StopReason, find_mock_acp_binary,
};
use zonda_doc::{
    ASSETS_DIR_NAME, ColorRgba, Composition, CompositionKind, Layer, LayerKind,
    MAX_CANVAS_DIMENSION, MediaKind, MediaStorage, Page, SmartMedia, TextAlignment, TextStyle,
    Transform2D, init_project_in_dir, load_project_dir, resolve_smart_media_path, save_project_dir,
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
use zonda_proto::{
    Command as ProtoCommand, MatteApplyMode, MatteForegroundHint, MatteSegmentResult, Transaction,
};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, MatteSegmentJobStartRequest,
    MediaJobRecord, MediaJobState, RunningDaemon, WsEventStream, WsServerMessage,
    start_daemon_with_http_policy,
};

const TEST_MATTE_SECRET: &str = "sk-zonda-matte-secret-never-leak-44321";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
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
        let mut cmd = ProcessCommand::new("cargo");
        cmd.args(["build", "--package", "zonda-acp", "--bin", "zonda-mock-acp"])
            .current_dir(repo_root());
        if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
            cmd.arg("--release");
        }
        let out = cmd.output().expect("build zonda-mock-acp");
        assert!(
            out.status.success(),
            "building zonda-mock-acp failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        find_mock_acp_binary().expect("locate zonda-mock-acp binary")
    })
    .clone()
}

/// Minimal deterministic CRC-32 (IEEE 802.3) for pure-Rust PNG encoding in hermetic tests.
fn crc32_ieee(bytes: &[u8]) -> u32 {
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

fn adler32(bytes: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in bytes {
        s1 = (s1 + u32::from(b)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).expect("chunk length fits u32");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
}

fn encode_zlib_stored(raw: &[u8]) -> Vec<u8> {
    assert!(raw.len() <= u16::MAX as usize, "test PNG scanlines fit one stored block");
    let len = u16::try_from(raw.len()).expect("len u16");
    let mut zlib = Vec::with_capacity(raw.len() + 11);
    // CMF=0x78 (deflate, 32K window), FLG=0x01 (no dict, FCHECK valid: 0x7801 % 31 == 0).
    zlib.push(0x78);
    zlib.push(0x01);
    // BFINAL=1, BTYPE=00 (stored uncompressed block).
    zlib.push(0x01);
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(raw);
    zlib.extend_from_slice(&adler32(raw).to_be_bytes());
    zlib
}

/// Builds a valid 8-bit RGBA PNG (color type 6) containing transparent background (alpha = 0)
/// around an opaque subject square (alpha = 255).
fn build_valid_rgba_png(width: u32, height: u32) -> Vec<u8> {
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // bit_depth=8, color_type=6 (RGBA)
    push_png_chunk(&mut png, b"IHDR", &ihdr);

    let mut raw = Vec::with_capacity((height as usize) * (1 + (width as usize) * 4));
    for y in 0..height {
        raw.push(0); // filter type None
        for x in 0..width {
            let inside_subject =
                x >= width / 4 && x < (3 * width) / 4 && y >= height / 4 && y < (3 * height) / 4;
            if inside_subject {
                raw.extend_from_slice(&[220, 70, 40, 255]);
            } else {
                raw.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    let idat = encode_zlib_stored(&raw);
    push_png_chunk(&mut png, b"IDAT", &idat);
    push_png_chunk(&mut png, b"IEND", &[]);
    png
}

/// Builds a valid 8-bit RGB PNG (color type 2, NO alpha channel).
fn build_valid_rgb_png(width: u32, height: u32) -> Vec<u8> {
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // bit_depth=8, color_type=2 (RGB, no alpha)
    push_png_chunk(&mut png, b"IHDR", &ihdr);

    let mut raw = Vec::with_capacity((height as usize) * (1 + (width as usize) * 3));
    for _y in 0..height {
        raw.push(0);
        for _x in 0..width {
            raw.extend_from_slice(&[40, 120, 200]);
        }
    }
    let idat = encode_zlib_stored(&raw);
    push_png_chunk(&mut png, b"IDAT", &idat);
    push_png_chunk(&mut png, b"IEND", &[]);
    png
}

/// Builds a PNG whose IHDR claims dimensions exceeding `MAX_CANVAS_DIMENSION` (decompression bomb guard).
fn build_oversized_ihdr_png(width: u32, height: u32) -> Vec<u8> {
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn png_ihdr_color_type(bytes: &[u8]) -> Option<u8> {
    if bytes.len() < 26 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    Some(bytes[25])
}

fn write_matte_tool_manifest(project_dir: &Path, pack_name: &str, manifest: &MediaToolManifest) {
    let dir = project_dir.join(PLUGINS_DIR_NAME).join(pack_name);
    fs::create_dir_all(&dir).expect("create matte tool plugin dir");
    fs::write(
        dir.join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        serde_json::to_vec_pretty(manifest).expect("serialize matte tool manifest"),
    )
    .expect("write tool.json");
}

fn make_subprocess_matte_manifest(
    id: &str,
    mock_bin: &Path,
    args_template: Vec<String>,
    max_output_bytes: usize,
) -> MediaToolManifest {
    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: format!("Mock Matte ({id})"),
        version: "1.0.0".to_string(),
        description: Some("Hermetic mock matte_segment subprocess".to_string()),
        kind: MediaToolKind::MatteSegment,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 30_000,
        max_output_bytes,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template,
            env: BTreeMap::new(),
            timeout_ms: 30_000,
            max_output_bytes,
            output_extension: Some("png".to_string()),
        })),
    }
}

fn custom_subject_transform() -> Transform2D {
    Transform2D {
        x: 120.5,
        y: -48.25,
        scale_x: 1.35,
        scale_y: 0.85,
        rotation_deg: 22.5,
    }
}

/// Initializes a Project with an imported source PNG (`media-src`) and a static Composition
/// (`comp-main`, `page-1`) containing three layers:
/// - index 0: `layer-bg` (Image referencing `media-src`)
/// - index 1: `layer-subject` (Image referencing `media-src` with non-identity Transform2D + opacity 0.9)
/// - index 2: `layer-title` (Text layer)
fn setup_matte_test_project(project_dir: &Path, src_png_path: &Path) -> (PathBuf, String) {
    let (_, mut project) =
        init_project_in_dir(project_dir, "Matte Studio", "2026-12-21T00:00:00Z")
            .expect("init project");
    let imported = smart_media_import(
        project_dir,
        src_png_path,
        "media-src",
        ImportOptions::default(),
    )
    .expect("import source PNG");
    let src_asset_disk_path = resolve_smart_media_path(project_dir, &imported)
        .expect("resolve imported source asset path");
    let src_sha = sha256_file(&src_asset_disk_path).expect("hash source asset");
    project.media.insert(imported.id.clone(), imported);

    let bg_layer = Layer {
        id: "layer-bg".to_string(),
        name: "Background".to_string(),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: Transform2D::identity(),
        content: LayerKind::Image {
            media_id: "media-src".to_string(),
        },
    };
    let subject_layer = Layer {
        id: "layer-subject".to_string(),
        name: "Subject".to_string(),
        visible: true,
        locked: false,
        opacity: 0.9,
        transform: custom_subject_transform(),
        content: LayerKind::Image {
            media_id: "media-src".to_string(),
        },
    };
    let title_layer = Layer {
        id: "layer-title".to_string(),
        name: "Headline".to_string(),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: Transform2D::identity(),
        content: LayerKind::Text {
            text: "Launch Cut".to_string(),
            language: "en".to_string(),
            style: TextStyle {
                font_family: "sans-serif".to_string(),
                font_size: 48.0,
                font_weight: 700,
                color: ColorRgba {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
                alignment: TextAlignment::Center,
                max_width: None,
            },
        },
    };

    let page = Page {
        id: "page-1".to_string(),
        name: "Slide 1".to_string(),
        width: 1080,
        height: 1080,
        background: ColorRgba {
            r: 0.05,
            g: 0.05,
            b: 0.08,
            a: 1.0,
        },
        layers: vec![bg_layer, subject_layer, title_layer],
    };
    let comp = Composition {
        id: "comp-main".to_string(),
        name: "Main Canvas".to_string(),
        body: CompositionKind::Static { pages: vec![page] },
    };
    project.compositions.insert(comp.id.clone(), comp);
    save_project_dir(project_dir, &project).expect("save project");
    (src_asset_disk_path, src_sha)
}

async fn start_test_daemon(
    tmp: &TempDir,
    policy: HttpEndpointPolicy,
) -> (RunningDaemon, DaemonClient, PathBuf) {
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("create cfg dir");
    fs::create_dir_all(&projects_dir).expect("create projects dir");

    let daemon = start_daemon_with_http_policy(
        DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir,
            config_dir: Some(config_dir.clone()),
            projects_dir: Some(projects_dir),
        },
        policy,
    )
    .await
    .expect("start zondad");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    (daemon, client, config_dir)
}

async fn wait_for_media_job_terminal(
    client: &DaemonClient,
    project_dir: &Path,
    job_id: &str,
    timeout: Duration,
) -> MediaJobRecord {
    let deadline = Instant::now() + timeout;
    loop {
        let resp = client
            .get_media_job(project_dir, job_id)
            .await
            .expect("get_media_job");
        if resp.job.state.is_terminal() {
            return resp.job;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for media job `{job_id}` to reach terminal state (last: {:?})",
            resp.job.state
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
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

fn count_asset_files(project_dir: &Path) -> usize {
    let assets_dir = project_dir.join(ASSETS_DIR_NAME);
    if !assets_dir.is_dir() {
        return 0;
    }
    fs::read_dir(&assets_dir)
        .expect("read assets dir")
        .filter_map(Result::ok)
        .filter(|e| e.path().is_file())
        .count()
}

async fn wait_for_chat_turn_finished(ws: &mut WsEventStream, expected_thread_id: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !rem.is_zero(),
            "timed out waiting for mock ACP turn on `{expected_thread_id}` to finish"
        );
        let msg = tokio::time::timeout(rem, ws.next_message())
            .await
            .expect("WS timeout waiting for ACP turn")
            .expect("WS stream closed")
            .expect("WS decode");
        if let WsServerMessage::AgentEvent {
            thread_id, event, ..
        } = msg
            && thread_id == expected_thread_id
        {
            match event {
                AgentEvent::TurnCompleted { stop_reason } => {
                    assert_eq!(stop_reason, StopReason::EndTurn);
                    return;
                }
                AgentEvent::TurnFailed { error } => {
                    panic!("mock ACP turn failed with error: {error}");
                }
                _ => {}
            }
        }
    }
}

#[tokio::test]
async fn matte_segment_subprocess_replace_layer_preserves_transform_provenance_source_sha_and_undo() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("proj-replace");
    let fixtures_dir = tmp.path().join("fixtures");
    fs::create_dir_all(&fixtures_dir).expect("create fixtures dir");

    let src_png = fixtures_dir.join("source.png");
    let cutout_png = fixtures_dir.join("cutout_rgba.png");
    let hint_capture = fixtures_dir.join("captured_hint.txt");
    fs::write(&src_png, build_valid_rgba_png(24, 24)).expect("write source png");
    let cutout_bytes = build_valid_rgba_png(24, 24);
    let expected_cutout_sha = sha256_bytes(&cutout_bytes);
    fs::write(&cutout_png, &cutout_bytes).expect("write cutout png");

    let (src_asset_disk_path, src_sha_before) = setup_matte_test_project(&project_dir, &src_png);

    let mock_bin = ensure_mock_media_tool_binary();
    let manifest = make_subprocess_matte_manifest(
        "proj.matte.local",
        &mock_bin,
        vec![
            "--input-image".to_string(),
            "{input_image_path}".to_string(),
            "--out".to_string(),
            "{output_path}".to_string(),
            "--hint-json".to_string(),
            "{hint_json}".to_string(),
            "--write-hint-to".to_string(),
            hint_capture.to_string_lossy().into_owned(),
            "--fixture".to_string(),
            cutout_png.to_string_lossy().into_owned(),
            "--progress".to_string(),
        ],
        4 * 1024 * 1024,
    );
    write_matte_tool_manifest(&project_dir, "local-matte", &manifest);

    let (daemon, client, config_dir) = start_test_daemon(&tmp, HttpEndpointPolicy::strict()).await;
    client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open project");
    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");

    let hint = MatteForegroundHint::Box {
        x: 0.1,
        y: 0.15,
        width: 0.6,
        height: 0.7,
    };
    let started = client
        .start_matte_segment_job(&MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: None,
            composition_id: Some("comp-main".to_string()),
            page_id: Some("page-1".to_string()),
            layer_id: Some("layer-subject".to_string()),
            tool_id: Some("proj.matte.local".to_string()),
            foreground_hint: Some(hint),
            apply_mode: MatteApplyMode::ReplaceLayerAsset,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start matte_segment job");
    assert_eq!(started.job.tool_kind, MediaToolKind::MatteSegment);
    assert_eq!(started.job.backend_kind, MediaToolBackendKind::Subprocess);

    let final_job = wait_for_media_job_terminal(
        &client,
        &project_dir,
        started.job.job_id.as_str(),
        Duration::from_secs(15),
    )
    .await;
    let (cutout_asset_id, cutout_rel_path) = match &final_job.state {
        MediaJobState::Succeeded {
            asset_id,
            relative_path,
        } => (asset_id.clone(), relative_path.clone()),
        other => panic!("expected matte_segment job Succeeded, got {other:?}"),
    };
    assert_ne!(cutout_asset_id, "media-src");
    assert!(cutout_rel_path.starts_with("assets/"));

    // Verify WS delivered a terminal MediaJobEvent and a DocumentDiff for the atomic commit.
    let mut saw_succeeded_ws = false;
    let mut saw_diff_ws = false;
    let ws_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(saw_succeeded_ws && saw_diff_ws) {
        let rem = ws_deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            break;
        }
        if let Ok(Some(Ok(msg))) = tokio::time::timeout(rem, ws.next_message()).await {
            match msg {
                WsServerMessage::MediaJobEvent { job, .. }
                    if job.job_id == started.job.job_id
                        && matches!(job.state, MediaJobState::Succeeded { .. }) =>
                {
                    saw_succeeded_ws = true;
                }
                WsServerMessage::Diff { .. } => {
                    saw_diff_ws = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_succeeded_ws, "WS must broadcast MediaJobEvent(Succeeded)");
    assert!(saw_diff_ws, "WS must broadcast DocumentDiff for cutout layer swap");

    // 1. Source file SHA-256 must be strictly identical (non-destructive invariant).
    let src_sha_after = sha256_file(&src_asset_disk_path).expect("re-hash source asset");
    assert_eq!(
        src_sha_before, src_sha_after,
        "source Smart Media file must NEVER be mutated by matte_segment"
    );

    // 2. Verify subprocess received serialized `{hint_json}` verbatim.
    let captured_hint_raw =
        fs::read_to_string(&hint_capture).expect("mock tool must record received --hint-json");
    let captured_hint: MatteForegroundHint =
        serde_json::from_str(captured_hint_raw.trim()).expect("parse captured hint json");
    assert_eq!(captured_hint, hint);

    // 3. Verify imported cutout Smart Media asset & RGBA alpha channel on disk.
    let (_, project) = load_project_dir(&project_dir).expect("reload project");
    let cutout_media = project
        .media
        .get(&cutout_asset_id)
        .expect("cutout asset must be registered in project.media");
    assert_eq!(cutout_media.kind, MediaKind::Image);
    assert_eq!(cutout_media.storage, MediaStorage::CopiedAsset);
    assert_eq!(cutout_media.asset_path, cutout_rel_path);
    assert_eq!(cutout_media.sha256, expected_cutout_sha);
    assert_eq!(cutout_media.width, 24);
    assert_eq!(cutout_media.height, 24);

    let cutout_disk =
        resolve_smart_media_path(&project_dir, cutout_media).expect("resolve cutout path");
    let cutout_disk_bytes = fs::read(&cutout_disk).expect("read imported cutout PNG");
    assert_eq!(
        png_ihdr_color_type(&cutout_disk_bytes),
        Some(6),
        "imported cutout must be an RGBA PNG (color type 6)"
    );

    // 4. Verify `ext["zonda.media_provenance"]` links back to `source_asset_id`.
    let prov = read_media_provenance_ext(&project)
        .expect("parse provenance ext")
        .expect("provenance ext must exist");
    let entry = prov
        .entries
        .get(&cutout_asset_id)
        .expect("cutout provenance entry must exist");
    assert_eq!(entry.tool_id, "proj.matte.local");
    assert_eq!(entry.tool_kind, MediaToolKind::MatteSegment);
    assert_eq!(entry.backend_kind, MediaToolBackendKind::Subprocess);
    assert_eq!(entry.source_asset_id(), Some("media-src"));
    assert_eq!(entry.asset_sha256, expected_cutout_sha);

    // 5. Target layer swapped to cutout asset while preserving exact Transform2D & opacity.
    let page = &project.compositions["comp-main"].pages()[0];
    let subject = page
        .layers
        .iter()
        .find(|l| l.id == "layer-subject")
        .expect("layer-subject present");
    assert_eq!(
        subject.content,
        LayerKind::Image {
            media_id: cutout_asset_id.clone()
        }
    );
    assert_eq!(subject.transform, custom_subject_transform());
    assert!((subject.opacity - 0.9).abs() < f32::EPSILON);

    // 6. Atomic Undo restores original un-cutout asset immediately while preserving Transform2D.
    client.undo(&project_dir).await.expect("undo matte_segment");
    let (_, undone) = load_project_dir(&project_dir).expect("reload undone project");
    let undone_subject = undone.compositions["comp-main"].pages()[0]
        .layers
        .iter()
        .find(|l| l.id == "layer-subject")
        .expect("layer-subject after undo");
    assert_eq!(
        undone_subject.content,
        LayerKind::Image {
            media_id: "media-src".to_string()
        }
    );
    assert_eq!(undone_subject.transform, custom_subject_transform());

    // 7. Redo cleanly re-applies the cutout layer reference.
    client.redo(&project_dir).await.expect("redo matte_segment");
    let (_, redone) = load_project_dir(&project_dir).expect("reload redone project");
    let redone_subject = redone.compositions["comp-main"].pages()[0]
        .layers
        .iter()
        .find(|l| l.id == "layer-subject")
        .expect("layer-subject after redo");
    assert_eq!(
        redone_subject.content,
        LayerKind::Image {
            media_id: cutout_asset_id
        }
    );
    assert_eq!(redone_subject.transform, custom_subject_transform());

    let _ = ws.close().await;
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn matte_segment_import_only_and_add_layer_above_modes_with_atomic_undo() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("proj-modes");
    let fixtures_dir = tmp.path().join("fixtures");
    fs::create_dir_all(&fixtures_dir).expect("create fixtures dir");

    let src_png = fixtures_dir.join("source.png");
    let cutout_png = fixtures_dir.join("cutout_rgba.png");
    fs::write(&src_png, build_valid_rgba_png(16, 16)).expect("write source png");
    fs::write(&cutout_png, build_valid_rgba_png(16, 16)).expect("write cutout png");

    let (src_asset_disk_path, src_sha_before) = setup_matte_test_project(&project_dir, &src_png);

    let mock_bin = ensure_mock_media_tool_binary();
    let manifest = make_subprocess_matte_manifest(
        "proj.matte.modes",
        &mock_bin,
        vec![
            "--input-image".to_string(),
            "{input_image_path}".to_string(),
            "--out".to_string(),
            "{output_path}".to_string(),
            "--fixture".to_string(),
            cutout_png.to_string_lossy().into_owned(),
        ],
        4 * 1024 * 1024,
    );
    write_matte_tool_manifest(&project_dir, "matte-modes", &manifest);

    let (daemon, client, config_dir) = start_test_daemon(&tmp, HttpEndpointPolicy::strict()).await;
    client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open project");

    // 1. ImportOnly by asset_id (no layer_id): imports cutout asset + provenance without touching layers.
    let import_job = client
        .start_matte_segment_job(&MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: Some("media-src".to_string()),
            composition_id: None,
            page_id: None,
            layer_id: None,
            tool_id: None, // auto-select sole configured MatteSegment tool
            foreground_hint: None,
            apply_mode: MatteApplyMode::ImportOnly,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start ImportOnly job");
    let import_done = wait_for_media_job_terminal(
        &client,
        &project_dir,
        import_job.job.job_id.as_str(),
        Duration::from_secs(15),
    )
    .await;
    let import_asset_id = match import_done.state {
        MediaJobState::Succeeded { asset_id, .. } => asset_id,
        other => panic!("expected ImportOnly Succeeded, got {other:?}"),
    };

    let (_, proj_after_import) = load_project_dir(&project_dir).expect("load after import");
    assert!(proj_after_import.media.contains_key(&import_asset_id));
    let layers_after_import = &proj_after_import.compositions["comp-main"].pages()[0].layers;
    assert_eq!(layers_after_import.len(), 3);
    assert_eq!(
        layers_after_import[1].content,
        LayerKind::Image {
            media_id: "media-src".to_string()
        }
    );
    let prov = read_media_provenance_ext(&proj_after_import)
        .expect("parse provenance")
        .expect("provenance exists");
    assert_eq!(
        prov.entries[&import_asset_id].source_asset_id(),
        Some("media-src")
    );

    // 2. AddLayerAbove on `layer-subject` (index 1 of [layer-bg, layer-subject, layer-title]):
    // inserts new cutout layer directly above `layer-subject` (index 2) with identical Transform2D.
    let above_job = client
        .start_matte_segment_job(&MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: None,
            composition_id: Some("comp-main".to_string()),
            page_id: Some("page-1".to_string()),
            layer_id: Some("layer-subject".to_string()),
            tool_id: Some("proj.matte.modes".to_string()),
            foreground_hint: None,
            apply_mode: MatteApplyMode::AddLayerAbove,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start AddLayerAbove job");
    let above_done = wait_for_media_job_terminal(
        &client,
        &project_dir,
        above_job.job.job_id.as_str(),
        Duration::from_secs(15),
    )
    .await;
    let above_asset_id = match above_done.state {
        MediaJobState::Succeeded { asset_id, .. } => asset_id,
        other => panic!("expected AddLayerAbove Succeeded, got {other:?}"),
    };

    let (_, proj_after_above) = load_project_dir(&project_dir).expect("load after add above");
    let layers = &proj_after_above.compositions["comp-main"].pages()[0].layers;
    assert_eq!(layers.len(), 4, "AddLayerAbove must insert 1 new cutout layer");
    assert_eq!(layers[0].id, "layer-bg");
    assert_eq!(layers[1].id, "layer-subject");
    assert_eq!(
        layers[1].content,
        LayerKind::Image {
            media_id: "media-src".to_string()
        },
        "AddLayerAbove must leave original target layer untouched"
    );
    assert_ne!(layers[2].id, "layer-subject");
    assert_eq!(
        layers[2].content,
        LayerKind::Image {
            media_id: above_asset_id
        }
    );
    assert_eq!(
        layers[2].transform,
        custom_subject_transform(),
        "new cutout layer added above must preserve target layer Transform2D"
    );
    assert_eq!(layers[3].id, "layer-title");

    // 3. Undo atomically removes the newly inserted cutout layer.
    client.undo(&project_dir).await.expect("undo AddLayerAbove");
    let (_, undone) = load_project_dir(&project_dir).expect("load after undo");
    let undone_ids: Vec<&str> = undone.compositions["comp-main"].pages()[0]
        .layers
        .iter()
        .map(|l| l.id.as_str())
        .collect();
    assert_eq!(undone_ids, vec!["layer-bg", "layer-subject", "layer-title"]);

    // Source SHA-256 unchanged across both runs.
    assert_eq!(
        sha256_file(&src_asset_disk_path).expect("re-hash source"),
        src_sha_before
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[derive(Clone)]
struct MockMatteHttpState {
    expected_auth: String,
    cutout_png: Vec<u8>,
    poll_count: Arc<AtomicUsize>,
    base_url: String,
    received_submit: Arc<Mutex<Option<Value>>>,
}

#[tokio::test]
async fn matte_segment_http_async_loopback_provider_with_secret_redaction() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("proj-http");
    let fixtures_dir = tmp.path().join("fixtures");
    fs::create_dir_all(&fixtures_dir).expect("create fixtures dir");

    let src_png = fixtures_dir.join("source.png");
    fs::write(&src_png, build_valid_rgba_png(20, 20)).expect("write source png");
    let cutout_png_bytes = build_valid_rgba_png(20, 20);
    let expected_cutout_sha = sha256_bytes(&cutout_png_bytes);

    let (src_asset_disk_path, src_sha_before) = setup_matte_test_project(&project_dir, &src_png);

    // Start hermetic loopback mock HTTPAsync matte provider server.
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock provider");
    let mock_addr = listener.local_addr().expect("mock provider addr");
    let base_url = format!("http://127.0.0.1:{}", mock_addr.port());
    let received_submit: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));

    let mock_state = MockMatteHttpState {
        expected_auth: format!("Bearer {TEST_MATTE_SECRET}"),
        cutout_png: cutout_png_bytes,
        poll_count: Arc::new(AtomicUsize::new(0)),
        base_url: base_url.clone(),
        received_submit: Arc::clone(&received_submit),
    };

    let router = Router::new()
        .route(
            "/v1/matte/submit",
            post(
                |State(st): State<MockMatteHttpState>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != st.expected_auth {
                        return (
                            AxumStatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "bad bearer token" })),
                        );
                    }
                    *st.received_submit.lock().expect("lock submit") = Some(body);
                    (AxumStatusCode::OK, Json(json!({ "id": "cutout-remote-1" })))
                },
            ),
        )
        .route(
            "/v1/matte/jobs/cutout-remote-1",
            get(
                |State(st): State<MockMatteHttpState>, headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != st.expected_auth {
                        return (
                            AxumStatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "bad bearer token" })),
                        );
                    }
                    let attempt = st.poll_count.fetch_add(1, Ordering::SeqCst);
                    if attempt == 0 {
                        (
                            AxumStatusCode::OK,
                            Json(json!({ "status": "processing", "progress": 0.5 })),
                        )
                    } else {
                        (
                            AxumStatusCode::OK,
                            Json(json!({
                                "status": "succeeded",
                                "progress": 1.0,
                                "output": { "url": format!("{}/v1/artifacts/cutout.png", st.base_url) }
                            })),
                        )
                    }
                },
            ),
        )
        .route(
            "/v1/artifacts/cutout.png",
            get(|State(st): State<MockMatteHttpState>| async move {
                (
                    AxumStatusCode::OK,
                    [("content-type", "image/png")],
                    st.cutout_png,
                )
            }),
        )
        .with_state(mock_state);

    let mock_server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:MATTE_API_KEY}".to_string(),
    );
    let http_manifest = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "proj.matte.http-mock".to_string(),
        name: "Mock Cloud Matte".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Loopback mock HttpAsync matte_segment provider".to_string()),
        kind: MediaToolKind::MatteSegment,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 30_000,
        max_output_bytes: 4 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: format!("{base_url}/v1/matte/submit"),
                method: HttpMethod::Post,
                headers: headers.clone(),
                body_template: json!({
                    "image_base64": "{input_image_base64}",
                    "hint_json": "{hint_json}"
                }),
                job_id_path: Some("id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: format!("{base_url}/v1/matte/jobs/{{job_id}}"),
                method: HttpMethod::Get,
                headers,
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
            timeout_ms: 30_000,
            max_response_bytes: 1024 * 1024,
            max_download_bytes: 4 * 1024 * 1024,
        })),
    };
    write_matte_tool_manifest(&project_dir, "http-matte", &http_manifest);

    let (daemon, client, config_dir) =
        start_test_daemon(&tmp, HttpEndpointPolicy::allow_loopback_for_tests()).await;
    client
        .set_secret("MATTE_API_KEY", TEST_MATTE_SECRET, Some(&config_dir))
        .await
        .expect("store matte api secret");
    client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open project");

    let point_hint = MatteForegroundHint::Point { x: 0.5, y: 0.4 };
    let started = client
        .start_matte_segment_job(&MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: Some("media-src".to_string()),
            composition_id: None,
            page_id: None,
            layer_id: None,
            tool_id: Some("proj.matte.http-mock".to_string()),
            foreground_hint: Some(point_hint),
            apply_mode: MatteApplyMode::ImportOnly,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start HttpAsync matte job");
    assert_eq!(started.job.backend_kind, MediaToolBackendKind::HttpAsync);

    let done = wait_for_media_job_terminal(
        &client,
        &project_dir,
        started.job.job_id.as_str(),
        Duration::from_secs(15),
    )
    .await;
    let output_asset_id = match done.state {
        MediaJobState::Succeeded { asset_id, .. } => asset_id,
        other => panic!("expected HttpAsync matte_segment Succeeded, got {other:?}"),
    };

    // Verify submit body received non-empty base64 image + foreground hint.
    let submitted = received_submit
        .lock()
        .expect("lock submit")
        .clone()
        .expect("mock HTTP provider must receive submit body");
    let img_b64 = submitted["image_base64"]
        .as_str()
        .expect("image_base64 string");
    assert!(!img_b64.is_empty() && !img_b64.contains("{input_image_base64}"));
    let hint_str = submitted["hint_json"].as_str().expect("hint_json string");
    let parsed_hint: MatteForegroundHint =
        serde_json::from_str(hint_str).expect("parse forwarded hint_json");
    assert_eq!(parsed_hint, point_hint);

    // Verify source SHA-256 unchanged, provenance recorded, and secret never leaked into project.
    assert_eq!(
        sha256_file(&src_asset_disk_path).expect("hash source"),
        src_sha_before
    );
    let (_, project) = load_project_dir(&project_dir).expect("reload project");
    let prov = read_media_provenance_ext(&project)
        .expect("parse provenance")
        .expect("provenance exists");
    let entry = &prov.entries[&output_asset_id];
    assert_eq!(entry.tool_kind, MediaToolKind::MatteSegment);
    assert_eq!(entry.backend_kind, MediaToolBackendKind::HttpAsync);
    assert_eq!(entry.source_asset_id(), Some("media-src"));
    assert_eq!(entry.asset_sha256, expected_cutout_sha);

    let zonda_json = fs::read_to_string(project_dir.join("zonda.json")).expect("read zonda.json");
    assert!(
        !zonda_json.contains(TEST_MATTE_SECRET),
        "user secret must NEVER leak into zonda.json or provenance"
    );
    assert!(!project.ext[MEDIA_PROVENANCE_EXT_NAMESPACE].to_string().contains(TEST_MATTE_SECRET));

    mock_server.abort();
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn matte_segment_mcp_invocation_by_mock_acp_agent_and_direct_mcp_error_handling() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("proj-mcp");
    let fixtures_dir = tmp.path().join("fixtures");
    fs::create_dir_all(&fixtures_dir).expect("create fixtures dir");

    let src_png = fixtures_dir.join("source.png");
    let cutout_png = fixtures_dir.join("cutout_rgba.png");
    let bad_rgb_png = fixtures_dir.join("bad_rgb.png");
    fs::write(&src_png, build_valid_rgba_png(16, 16)).expect("write source png");
    fs::write(&cutout_png, build_valid_rgba_png(16, 16)).expect("write cutout png");
    fs::write(&bad_rgb_png, build_valid_rgb_png(16, 16)).expect("write rgb png");

    let (src_asset_disk_path, src_sha_before) = setup_matte_test_project(&project_dir, &src_png);

    let mock_media_bin = ensure_mock_media_tool_binary();
    let mock_acp_bin = ensure_mock_acp_binary();

    let good_manifest = make_subprocess_matte_manifest(
        "proj.matte.good",
        &mock_media_bin,
        vec![
            "--input-image".to_string(),
            "{input_image_path}".to_string(),
            "--out".to_string(),
            "{output_path}".to_string(),
            "--hint-json".to_string(),
            "{hint_json}".to_string(),
            "--fixture".to_string(),
            cutout_png.to_string_lossy().into_owned(),
        ],
        4 * 1024 * 1024,
    );
    let bad_rgb_manifest = make_subprocess_matte_manifest(
        "proj.matte.bad-rgb",
        &mock_media_bin,
        vec![
            "--input-image".to_string(),
            "{input_image_path}".to_string(),
            "--out".to_string(),
            "{output_path}".to_string(),
            "--fixture".to_string(),
            bad_rgb_png.to_string_lossy().into_owned(),
        ],
        4 * 1024 * 1024,
    );
    write_matte_tool_manifest(&project_dir, "matte-good", &good_manifest);
    write_matte_tool_manifest(&project_dir, "matte-bad-rgb", &bad_rgb_manifest);

    // Script for `zonda-mock-acp` invoking MCP `matte_segment` end-to-end.
    let script_path = fixtures_dir.join("matte_mcp_script.json");
    let script_json = json!({
        "steps": [
            {
                "id": "cutout-1",
                "title": "Remove subject background",
                "kind": "edit",
                "tool": MCP_TOOL_MATTE_SEGMENT,
                "arguments": {
                    "project_dir": "$CWD",
                    "composition_id": "comp-main",
                    "page_id": "page-1",
                    "layer_id": "layer-subject",
                    "tool_id": "proj.matte.good",
                    "foreground_hint": { "kind": "point", "x": 0.5, "y": 0.5 },
                    "apply_mode": "replace_layer_asset"
                }
            }
        ]
    });
    fs::write(
        &script_path,
        serde_json::to_vec_pretty(&script_json).expect("serialize mcp script"),
    )
    .expect("write mcp script");

    let (daemon, client, config_dir) = start_test_daemon(&tmp, HttpEndpointPolicy::strict()).await;
    client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open project");
    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");

    let started_chat = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            profile: AgentProfileKind::Mock,
            thread_id: None,
            title: Some("Matte Cutout Turn".to_string()),
            program: Some(mock_acp_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start mock ACP chat thread");

    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: started_chat.thread.id.clone(),
            prompt: "[mcp-script] remove background from subject layer".to_string(),
            attachments: Vec::new(),
            profile: Some(AgentProfileKind::Mock),
            program: Some(mock_acp_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]),
            workspace_context: None,
        })
        .await
        .expect("send mcp-script prompt");

    wait_for_chat_turn_finished(&mut ws, &started_chat.thread.id).await;

    // Inspect recorded ACP thread tool call output as typed `MatteSegmentResult`.
    let thread = client
        .get_chat_thread(&project_dir, &started_chat.thread.id)
        .await
        .expect("get chat thread")
        .thread;
    let turn = thread.turns.last().expect("recorded chat turn");
    let raw_output = turn
        .steps
        .iter()
        .find_map(|tc| tc.raw_output.as_ref())
        .expect("matte_segment tool call raw_output");
    assert_eq!(raw_output["tool"], MCP_TOOL_MATTE_SEGMENT);
    let structured: MatteSegmentResult =
        serde_json::from_value(raw_output["structuredContent"].clone())
            .expect("structuredContent must deserialize as MatteSegmentResult");
    structured.validate().expect("MCP MatteSegmentResult validates");
    assert_eq!(structured.source_asset_id, "media-src");
    assert_eq!(structured.tool_id, "proj.matte.good");
    assert_eq!(structured.apply_mode, MatteApplyMode::ReplaceLayerAsset);
    assert_eq!(structured.target_layer_id.as_deref(), Some("layer-subject"));
    assert_ne!(structured.output_asset_id, "media-src");

    // Verify Project on disk updated target layer preserving Transform2D, provenance linked, and source SHA intact.
    let (_, project) = load_project_dir(&project_dir).expect("reload project");
    let subject = project.compositions["comp-main"].pages()[0]
        .layers
        .iter()
        .find(|l| l.id == "layer-subject")
        .expect("layer-subject");
    assert_eq!(
        subject.content,
        LayerKind::Image {
            media_id: structured.output_asset_id.clone()
        }
    );
    assert_eq!(subject.transform, custom_subject_transform());
    assert_eq!(
        sha256_file(&src_asset_disk_path).expect("re-hash source"),
        src_sha_before
    );

    // Direct MCP adversarial check: tool producing RGB PNG (no alpha) returns MCP error without mutating layer.
    let port = daemon.discovery().port;
    let token = daemon.discovery().token.as_str();
    let assets_before_bad = count_asset_files(&project_dir);
    let bad_resp = mcp_call(
        port,
        token,
        MCP_TOOL_MATTE_SEGMENT,
        json!({
            "project_dir": project_dir.to_string_lossy(),
            "composition_id": "comp-main",
            "page_id": "page-1",
            "layer_id": "layer-subject",
            "tool_id": "proj.matte.bad-rgb",
            "apply_mode": "replace_layer_asset"
        }),
    );
    let is_rejected = bad_resp.get("error").is_some()
        || bad_resp
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(Value::as_bool)
            == Some(true);
    assert!(
        is_rejected,
        "MCP matte_segment with RGB-only tool output must fail, got: {bad_resp}"
    );
    assert_eq!(
        count_asset_files(&project_dir),
        assets_before_bad,
        "failed MCP matte_segment must not leave orphan assets"
    );

    let _ = ws.close().await;
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn matte_segment_adversarial_output_validation_rejects_rgb_corrupt_non_png_empty_and_oversized()
{
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("proj-adv-out");
    let fixtures_dir = tmp.path().join("fixtures");
    fs::create_dir_all(&fixtures_dir).expect("create fixtures dir");

    let src_png = fixtures_dir.join("source.png");
    fs::write(&src_png, build_valid_rgba_png(16, 16)).expect("write source png");
    let (src_asset_disk_path, src_sha_before) = setup_matte_test_project(&project_dir, &src_png);

    let rgb_path = fixtures_dir.join("rgb_no_alpha.png");
    let corrupt_path = fixtures_dir.join("corrupt.png");
    let jpeg_path = fixtures_dir.join("not_a_png.jpg");
    let empty_path = fixtures_dir.join("empty.png");
    let huge_dim_path = fixtures_dir.join("huge_dim.png");

    fs::write(&rgb_path, build_valid_rgb_png(16, 16)).expect("write rgb png");
    fs::write(
        &corrupt_path,
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDRcorrupt-truncated",
    )
    .expect("write corrupt png");
    fs::write(&jpeg_path, b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00\x01\x01").expect("write jpeg bytes");
    fs::write(&empty_path, b"").expect("write empty file");
    fs::write(
        &huge_dim_path,
        build_oversized_ihdr_png(MAX_CANVAS_DIMENSION + 64, MAX_CANVAS_DIMENSION + 64),
    )
    .expect("write oversized IHDR png");

    let mock_bin = ensure_mock_media_tool_binary();
    let bad_tools: [(&str, &str, Vec<String>, usize); 6] = [
        (
            "bad-rgb",
            "proj.matte.rgb",
            vec![
                "--input-image".to_string(),
                "{input_image_path}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--fixture".to_string(),
                rgb_path.to_string_lossy().into_owned(),
            ],
            4 * 1024 * 1024,
        ),
        (
            "bad-corrupt",
            "proj.matte.corrupt",
            vec![
                "--input-image".to_string(),
                "{input_image_path}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--fixture".to_string(),
                corrupt_path.to_string_lossy().into_owned(),
            ],
            4 * 1024 * 1024,
        ),
        (
            "bad-jpeg",
            "proj.matte.jpeg",
            vec![
                "--input-image".to_string(),
                "{input_image_path}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--fixture".to_string(),
                jpeg_path.to_string_lossy().into_owned(),
            ],
            4 * 1024 * 1024,
        ),
        (
            "bad-empty",
            "proj.matte.empty",
            vec![
                "--input-image".to_string(),
                "{input_image_path}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--fixture".to_string(),
                empty_path.to_string_lossy().into_owned(),
            ],
            4 * 1024 * 1024,
        ),
        (
            "bad-huge-dims",
            "proj.matte.huge-dims",
            vec![
                "--input-image".to_string(),
                "{input_image_path}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--fixture".to_string(),
                huge_dim_path.to_string_lossy().into_owned(),
            ],
            4 * 1024 * 1024,
        ),
        (
            "bad-oversized-bytes",
            "proj.matte.oversized-bytes",
            vec![
                "--input-image".to_string(),
                "{input_image_path}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--oversized-bytes".to_string(),
                "131072".to_string(),
            ],
            32 * 1024,
        ),
    ];

    for (pack_name, tool_id, args, max_bytes) in &bad_tools {
        let manifest = make_subprocess_matte_manifest(tool_id, &mock_bin, args.clone(), *max_bytes);
        write_matte_tool_manifest(&project_dir, pack_name, &manifest);
    }

    let (daemon, client, config_dir) = start_test_daemon(&tmp, HttpEndpointPolicy::strict()).await;
    client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open project");

    let initial_media_count = load_project_dir(&project_dir).expect("load").1.media.len();
    let initial_asset_files = count_asset_files(&project_dir);

    for (_, tool_id, _, _) in &bad_tools {
        let started = client
            .start_matte_segment_job(&MatteSegmentJobStartRequest {
                project_dir: project_dir.to_string_lossy().into_owned(),
                asset_id: None,
                composition_id: Some("comp-main".to_string()),
                page_id: Some("page-1".to_string()),
                layer_id: Some("layer-subject".to_string()),
                tool_id: Some((*tool_id).to_string()),
                foreground_hint: None,
                apply_mode: MatteApplyMode::ReplaceLayerAsset,
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            })
            .await
            .unwrap_or_else(|e| panic!("starting adversarial job for `{tool_id}` failed: {e}"));

        let terminal = wait_for_media_job_terminal(
            &client,
            &project_dir,
            started.job.job_id.as_str(),
            Duration::from_secs(15),
        )
        .await;
        match terminal.state {
            MediaJobState::Failed { reason } => {
                assert!(
                    !reason.trim().is_empty(),
                    "failure reason for `{tool_id}` must be non-empty"
                );
            }
            other => panic!("tool `{tool_id}` must fail validation, got {other:?}"),
        }

        let (_, proj) = load_project_dir(&project_dir).expect("reload project");
        assert_eq!(
            proj.media.len(),
            initial_media_count,
            "failed `{tool_id}` must not import any Smart Media record"
        );
        assert_eq!(
            count_asset_files(&project_dir),
            initial_asset_files,
            "failed `{tool_id}` must not leave orphan files in assets/"
        );
        assert_eq!(
            proj.compositions["comp-main"].pages()[0].layers[1].content,
            LayerKind::Image {
                media_id: "media-src".to_string()
            },
            "failed `{tool_id}` must leave target layer referencing media-src"
        );
    }

    assert_eq!(
        sha256_file(&src_asset_disk_path).expect("hash source"),
        src_sha_before
    );
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn matte_segment_adversarial_request_layer_lock_non_image_security_and_command_registry() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("proj-adv-req");
    let fixtures_dir = tmp.path().join("fixtures");
    fs::create_dir_all(&fixtures_dir).expect("create fixtures dir");

    let src_png = fixtures_dir.join("source.png");
    let cutout_png = fixtures_dir.join("cutout_rgba.png");
    fs::write(&src_png, build_valid_rgba_png(16, 16)).expect("write source png");
    fs::write(&cutout_png, build_valid_rgba_png(16, 16)).expect("write cutout png");
    setup_matte_test_project(&project_dir, &src_png);

    // Also add a non-image (Audio) SmartMedia entry to test non-image asset rejection.
    {
        let (_, mut proj) = load_project_dir(&project_dir).expect("load project");
        let audio_rel = "assets/voice.wav";
        let audio_bytes = b"RIFF\x24\x00\x00\x00WAVEfmt ";
        fs::write(project_dir.join(audio_rel), audio_bytes).expect("write dummy audio file");
        proj.media.insert(
            "media-audio".to_string(),
            SmartMedia {
                id: "media-audio".to_string(),
                kind: MediaKind::Audio,
                storage: MediaStorage::CopiedAsset,
                asset_path: audio_rel.to_string(),
                sha256: sha256_bytes(audio_bytes),
                size_bytes: audio_bytes.len() as u64,
                width: 0,
                height: 0,
                duration: None,
            },
        );
        save_project_dir(&project_dir, &proj).expect("save with audio asset");
    }

    let (daemon, client, config_dir) = start_test_daemon(&tmp, HttpEndpointPolicy::strict()).await;

    // 1. CommandRegistry gating: without project -> disabled; with project & no tool -> disabled.
    let reg_no_proj = client
        .list_commands(None, Some(&config_dir))
        .await
        .expect("list_commands without project");
    let cmd_no_proj = reg_no_proj
        .commands
        .iter()
        .find(|c| c.id == "layer.remove_background")
        .expect("CommandRegistry must advertise layer.remove_background");
    assert!(cmd_no_proj.requires_project);
    assert!(!cmd_no_proj.enabled);

    client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open project");
    let reg_no_tool = client
        .list_commands(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list_commands without matte tool");
    let cmd_no_tool = reg_no_tool
        .commands
        .iter()
        .find(|c| c.id == "layer.remove_background")
        .expect("layer.remove_background present");
    assert!(
        !cmd_no_tool.enabled,
        "layer.remove_background must be disabled when no matte_segment tool is configured"
    );

    // Calling start_matte_segment_job without a configured tool must be rejected cleanly.
    let no_tool_err = client
        .start_matte_segment_job(&MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: Some("media-src".to_string()),
            composition_id: None,
            page_id: None,
            layer_id: None,
            tool_id: None,
            foreground_hint: None,
            apply_mode: MatteApplyMode::ImportOnly,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await;
    assert!(no_tool_err.is_err(), "matte_segment without configured tool must fail");

    // Configure a MatteSegment tool and reload -> CommandRegistry enables layer.remove_background.
    let mock_bin = ensure_mock_media_tool_binary();
    let manifest = make_subprocess_matte_manifest(
        "proj.matte.valid",
        &mock_bin,
        vec![
            "--input-image".to_string(),
            "{input_image_path}".to_string(),
            "--out".to_string(),
            "{output_path}".to_string(),
            "--fixture".to_string(),
            cutout_png.to_string_lossy().into_owned(),
        ],
        4 * 1024 * 1024,
    );
    write_matte_tool_manifest(&project_dir, "matte-valid", &manifest);
    client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let reg_with_tool = client
        .list_commands(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list_commands with matte tool");
    let cmd_with_tool = reg_with_tool
        .commands
        .iter()
        .find(|c| c.id == "layer.remove_background")
        .expect("layer.remove_background present");
    assert!(
        cmd_with_tool.enabled,
        "layer.remove_background must be enabled once active project + matte_segment tool exist"
    );

    // 2. Lock `layer-subject` and verify ReplaceLayerAsset is rejected cleanly with zero mutations.
    let lock_tx = Transaction::single(
        "Lock subject layer",
        ProtoCommand::SetLayerLock {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-subject".to_string(),
            locked: true,
        },
    )
    .expect("lock tx");
    let lock_resp = client
        .dispatch_tx(&project_dir, lock_tx)
        .await
        .expect("lock layer-subject");
    let rev_after_lock = lock_resp.revision;
    let assets_before = count_asset_files(&project_dir);

    let locked_err = client
        .start_matte_segment_job(&MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: None,
            composition_id: Some("comp-main".to_string()),
            page_id: Some("page-1".to_string()),
            layer_id: Some("layer-subject".to_string()),
            tool_id: Some("proj.matte.valid".to_string()),
            foreground_hint: None,
            apply_mode: MatteApplyMode::ReplaceLayerAsset,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await;
    assert!(
        locked_err.is_err(),
        "ReplaceLayerAsset on a locked layer must be rejected cleanly"
    );
    let snap = client.snapshot(&project_dir).await.expect("snapshot");
    assert_eq!(snap.revision, rev_after_lock);
    assert_eq!(count_asset_files(&project_dir), assets_before);

    // 3. Targeting a Text layer or non-image (Audio) asset must be rejected.
    let text_layer_err = client
        .start_matte_segment_job(&MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: None,
            composition_id: Some("comp-main".to_string()),
            page_id: Some("page-1".to_string()),
            layer_id: Some("layer-title".to_string()),
            tool_id: Some("proj.matte.valid".to_string()),
            foreground_hint: None,
            apply_mode: MatteApplyMode::ReplaceLayerAsset,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await;
    assert!(text_layer_err.is_err(), "text layer target must be rejected");

    let audio_asset_err = client
        .start_matte_segment_job(&MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: Some("media-audio".to_string()),
            composition_id: None,
            page_id: None,
            layer_id: None,
            tool_id: Some("proj.matte.valid".to_string()),
            foreground_hint: None,
            apply_mode: MatteApplyMode::ImportOnly,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await;
    assert!(audio_asset_err.is_err(), "audio asset target must be rejected");

    // 4. Invalid request combinations rejected.
    let invalid_requests = [
        // Neither asset_id nor layer_id.
        MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: None,
            composition_id: None,
            page_id: None,
            layer_id: None,
            tool_id: Some("proj.matte.valid".to_string()),
            foreground_hint: None,
            apply_mode: MatteApplyMode::ImportOnly,
            config_dir: None,
        },
        // ReplaceLayerAsset without layer_id.
        MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: Some("media-src".to_string()),
            composition_id: None,
            page_id: None,
            layer_id: None,
            tool_id: Some("proj.matte.valid".to_string()),
            foreground_hint: None,
            apply_mode: MatteApplyMode::ReplaceLayerAsset,
            config_dir: None,
        },
        // Out-of-bounds foreground_hint.
        MatteSegmentJobStartRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: Some("media-src".to_string()),
            composition_id: None,
            page_id: None,
            layer_id: None,
            tool_id: Some("proj.matte.valid".to_string()),
            foreground_hint: Some(MatteForegroundHint::Box {
                x: 0.7,
                y: 0.2,
                width: 0.5,
                height: 0.3,
            }),
            apply_mode: MatteApplyMode::ImportOnly,
            config_dir: None,
        },
    ];
    for req in &invalid_requests {
        assert!(
            client.start_matte_segment_job(req).await.is_err(),
            "invalid request {req:?} must be rejected"
        );
    }

    // 5. HTTP security guards on `POST /v1/media-jobs/matte-segment`:
    // missing auth (401), wrong token (401), foreign Origin (403), invalid Host (403), traversal (400).
    let port = daemon.discovery().port;
    let token = daemon.discovery().token.as_str();
    let host_ok = format!("127.0.0.1:{port}");
    let valid_body = json!({
        "project_dir": project_dir.to_string_lossy(),
        "asset_id": "media-src",
        "apply_mode": "import_only"
    })
    .to_string();

    let (status_no_auth, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/matte-segment",
        &host_ok,
        None,
        None,
        &valid_body,
    )
    .await;
    assert_eq!(status_no_auth, StatusCode::UNAUTHORIZED);

    let (status_bad_auth, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/matte-segment",
        &host_ok,
        Some("wrong-token"),
        None,
        &valid_body,
    )
    .await;
    assert_eq!(status_bad_auth, StatusCode::UNAUTHORIZED);

    let (status_foreign_origin, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/matte-segment",
        &host_ok,
        Some(token),
        Some("https://evil.example"),
        &valid_body,
    )
    .await;
    assert_eq!(status_foreign_origin, StatusCode::FORBIDDEN);

    let (status_bad_host, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/matte-segment",
        "evil.example:43210",
        Some(token),
        None,
        &valid_body,
    )
    .await;
    assert_eq!(status_bad_host, StatusCode::FORBIDDEN);

    let traversal_body = json!({
        "project_dir": "../escape",
        "asset_id": "media-src",
        "apply_mode": "import_only"
    })
    .to_string();
    let (status_traversal, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/matte-segment",
        &host_ok,
        Some(token),
        None,
        &traversal_body,
    )
    .await;
    assert_eq!(status_traversal, StatusCode::BAD_REQUEST);

    daemon.shutdown().await.expect("shutdown daemon");
}

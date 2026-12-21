//! Frozen acceptance tests for Issue #139 (`zondad` `audio_synth` TTS Media Tool capability:
//! local subprocess `{text}` & Copy Doc `{text_file_path}` execution, loopback `HttpAsync` BYOK
//! provider with `${secret:...}` auth + poll + WAV download/base64, `zonda-media::probe_audio`
//! exact `zonda-time::Ticks` probing, non-destructive Smart Media import + sanitized
//! `ext["zonda.media_provenance"]`, atomic undoable Timeline `AudioClip` placement + real PCM
//! mixing via `eval_audio_plan` + `mix_audio_plan`, `POST /v1/media-tools/audio-synth`,
//! `DaemonClient::audio_synth`, MCP `audio_synth` direct & via `zonda-mock-acp`, and adversarial
//! security & rollback guards).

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
    AgentEvent, AgentProfileKind, MCP_TOOL_AUDIO_SYNTH, MCP_TOOL_MEDIA_JOB_STATUS,
    MCP_TOOL_RELOAD_PLUGINS, StopReason, find_mock_acp_binary,
};
use zonda_doc::{
    ASSETS_DIR_NAME, ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat,
    MediaKind, MediaStorage, Page, Timeline, eval_audio_plan, init_project_in_dir,
    load_project_dir, save_project_dir, sha256_bytes, sha256_file, write_copy_doc_atomic,
};
use zonda_media::{TARGET_AUDIO_SAMPLE_RATE, mix_audio_plan, probe_audio};
use zonda_plugin::{
    HttpAsyncBackendConfig, HttpEndpointPolicy, HttpMethod, HttpPollSpec, HttpResultSpec,
    HttpSubmitSpec, MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolBackend, MediaToolBackendKind,
    MediaToolKind, MediaToolManifest, MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION,
    PLUGINS_DIR_NAME, SubprocessBackendConfig, find_mock_media_tool_binary,
    read_media_provenance_ext,
};
use zonda_proto::{AudioSynthRequest, AudioSynthResult};
use zonda_time::{FrameRate, Ticks};
use zondad::{
    AudioSynthDaemonRequest, AudioSynthResponse, ChatPromptRequest, ChatStartRequest, DaemonClient,
    DaemonConfig, MediaJobState, RunningDaemon, SECRETS_FILE_NAME, WsServerMessage, start_daemon,
    start_daemon_with_http_policy,
};

const TEST_TTS_SECRET: &str = "sk-zonda-tts-hermetic-secret-13999";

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
        let status = ProcessCommand::new("cargo")
            .args(["build", "--package", "zonda-acp", "--bin", "zonda-mock-acp"])
            .current_dir(repo_root())
            .status()
            .expect("build zonda-mock-acp");
        assert!(status.success(), "building zonda-mock-acp must succeed");
        find_mock_acp_binary().expect("locate zonda-mock-acp binary")
    })
    .clone()
}

/// Builds a deterministic, valid 48 kHz stereo 16-bit PCM RIFF/WAVE tone buffer of `duration_ms`.
fn synth_test_wav_bytes(duration_ms: u64, freq_hz: f64) -> Vec<u8> {
    let sample_rate: u32 = TARGET_AUDIO_SAMPLE_RATE;
    let channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let frame_count: u32 = ((u64::from(sample_rate) * duration_ms) / 1000) as u32;
    let byte_rate = sample_rate * u32::from(channels) * u32::from(bits_per_sample / 8);
    let block_align = channels * (bits_per_sample / 8);
    let data_bytes = frame_count * u32::from(block_align);
    let riff_size = 36 + data_bytes;

    let mut out = Vec::with_capacity((44 + data_bytes) as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    let amp = 16_000.0_f64;
    for i in 0..frame_count {
        let t = f64::from(i) / f64::from(sample_rate);
        let sample = (amp * (2.0 * std::f64::consts::PI * freq_hz * t).sin()).round() as i16;
        let bytes = sample.to_le_bytes();
        out.extend_from_slice(&bytes);
        out.extend_from_slice(&bytes);
    }
    out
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
            assert_ne!(
                entry.file_name().to_str(),
                Some(SECRETS_FILE_NAME),
                "secrets.json must never exist inside Project dir: {}",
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
    assert!(!lstat.file_type().is_symlink(), "asset must not be symlink");
    assert!(lstat.is_file(), "asset must be regular file");
    assert_eq!(lstat.nlink(), 1, "asset must not be hardlink");
}

fn seed_voiceover_project(project_dir: &Path, title: &str) -> PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, title, "2026-12-21T00:00:00Z").expect("init project");

    project.compositions.insert(
        "comp-video".to_string(),
        Composition {
            id: "comp-video".to_string(),
            name: "Timed Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(10).expect("10s"),
                    tracks: Vec::new(),
                },
            },
        },
    );

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Poster 1".to_string(),
                    width: 1080,
                    height: 1350,
                    background: ColorRgba::from_u8(20, 24, 34, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );

    write_copy_doc_atomic(
        &canonical_dir,
        "docs/voiceover.md",
        "# Launch Script\n\nWelcome to Zonda Studio! Exact audio timing.\n",
    )
    .expect("write en voiceover copy doc");
    write_copy_doc_atomic(
        &canonical_dir,
        "docs/es/locucion.md",
        "# Guión\n\n¡Hola desde Zonda! Audio no destructivo.\n",
    )
    .expect("write es voiceover copy doc");

    project.deliverables.insert(
        "deliv-video".to_string(),
        Deliverable {
            id: "deliv-video".to_string(),
            name: "Launch Reel".to_string(),
            composition_id: "comp-video".to_string(),
            format: ExportFormat::Mp4,
            width: 1080,
            height: 1920,
            copy_docs: vec![
                CopyDoc {
                    id: "copy-vo-en".to_string(),
                    title: "Voiceover EN".to_string(),
                    path: "docs/voiceover.md".to_string(),
                    language: Some("en".to_string()),
                },
                CopyDoc {
                    id: "copy-vo-es".to_string(),
                    title: "Locución ES".to_string(),
                    path: "docs/es/locucion.md".to_string(),
                    language: Some("es-419".to_string()),
                },
            ],
        },
    );

    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Campaign Poster".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1350,
            copy_docs: Vec::new(),
        },
    );

    let _ = save_project_dir(&canonical_dir, &project).expect("save seeded project");
    canonical_dir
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

#[derive(Clone)]
struct MockTtsHttpState {
    expected_bearer: String,
    wav_bytes: Vec<u8>,
    wav_base64: String,
    base_url: String,
    poll_counter: Arc<AtomicUsize>,
}

async fn spawn_mock_tts_http_server(
    expected_bearer: &str,
    wav_bytes: Vec<u8>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock TTS server");
    let addr = listener.local_addr().expect("mock TTS addr");
    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let wav_base64 = encode_base64_standard(&wav_bytes);

    let state = MockTtsHttpState {
        expected_bearer: format!("Bearer {expected_bearer}"),
        wav_bytes,
        wav_base64,
        base_url: base_url.clone(),
        poll_counter: Arc::new(AtomicUsize::new(0)),
    };

    let router = Router::new()
        .route(
            "/v1/tts/submit",
            post(
                |State(st): State<MockTtsHttpState>,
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
                    let has_text = body
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    let has_lang = body
                        .get("language")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_text || !has_lang {
                        return (
                            AxumStatusCode::BAD_REQUEST,
                            Json(json!({ "error": "missing text or language in TTS payload" })),
                        );
                    }
                    st.poll_counter.store(0, Ordering::SeqCst);
                    (
                        AxumStatusCode::OK,
                        Json(json!({ "job_id": "tts-remote-1" })),
                    )
                },
            ),
        )
        .route(
            "/v1/tts/jobs/tts-remote-1",
            get(
                |State(st): State<MockTtsHttpState>, headers: HeaderMap| async move {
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
                        1 => json!({ "status": "running", "progress": 0.4 }),
                        _ => json!({
                            "status": "succeeded",
                            "progress": 1.0,
                            "output": { "url": format!("{}/v1/tts/artifacts/vo.wav", st.base_url) }
                        }),
                    };
                    (AxumStatusCode::OK, Json(payload))
                },
            ),
        )
        .route(
            "/v1/tts/artifacts/vo.wav",
            get(|State(st): State<MockTtsHttpState>| async move {
                (AxumStatusCode::OK, st.wav_bytes)
            }),
        )
        .route(
            "/v1/tts/direct-b64",
            post(
                |State(st): State<MockTtsHttpState>,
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
                    if body
                        .get("text")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s.trim().is_empty())
                    {
                        return (
                            AxumStatusCode::BAD_REQUEST,
                            Json(json!({ "error": "missing text" })),
                        );
                    }
                    (
                        AxumStatusCode::OK,
                        Json(json!({ "data": { "audio_b64": st.wav_base64 } })),
                    )
                },
            ),
        )
        .with_state(state);

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (base_url, handle)
}

#[tokio::test]
async fn audio_synth_subprocess_inline_and_copy_doc_import_place_undo_redo_and_mix() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let project_dir = seed_voiceover_project(&projects_dir.join("tts-sub-proj"), "TTS Subprocess");
    let copy_doc_es_path = project_dir.join("docs/es/locucion.md");
    let copy_doc_es_sha_before = sha256_file(&copy_doc_es_path).expect("sha before");

    let mock_bin = ensure_mock_media_tool_binary();
    let secret_sha = sha256_bytes(TEST_TTS_SECRET.as_bytes());
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);

    // Tool 1: Inline `{text}` + secret env verification + 500ms WAV synthesis.
    let mut inline_env = BTreeMap::new();
    inline_env.insert(
        "TTS_API_KEY".to_string(),
        "${secret:TTS_PROVIDER_KEY}".to_string(),
    );
    let inline_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.tts.inline".to_string(),
        name: "Mock Inline TTS".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Offline mock inline TTS subprocess".to_string()),
        kind: MediaToolKind::AudioSynth,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 2 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--text".to_string(),
                "{text}".to_string(),
                "--language".to_string(),
                "{language}".to_string(),
                "--voice-id".to_string(),
                "{voice_id}".to_string(),
                "--speed".to_string(),
                "{speed}".to_string(),
                "--require-env-sha256".to_string(),
                format!("TTS_API_KEY={secret_sha}"),
                "--generate-wav-ms".to_string(),
                "500".to_string(),
                "--progress".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env: inline_env,
            timeout_ms: 15_000,
            max_output_bytes: 2 * 1024 * 1024,
            output_extension: Some("wav".to_string()),
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-tts-inline")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &inline_tool,
    );

    // Tool 2: Copy Doc `{text_file_path}` + `--require-text-contains Hola` + 600ms WAV synthesis.
    let file_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.tts.file".to_string(),
        name: "Mock Copy Doc TTS".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Offline mock Copy Doc file TTS subprocess".to_string()),
        kind: MediaToolKind::AudioSynth,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 2 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--text-file".to_string(),
                "{text_file_path}".to_string(),
                "--require-text-contains".to_string(),
                "Hola".to_string(),
                "--language".to_string(),
                "{language}".to_string(),
                "--voice-id".to_string(),
                "{voice_id}".to_string(),
                "--speed".to_string(),
                "{speed}".to_string(),
                "--generate-wav-ms".to_string(),
                "600".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 15_000,
            max_output_bytes: 2 * 1024 * 1024,
            output_extension: Some("wav".to_string()),
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-tts-file")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &file_tool,
    );

    let daemon: RunningDaemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let _ = client
        .set_secret("TTS_PROVIDER_KEY", TEST_TTS_SECRET, Some(&config_dir))
        .await
        .expect("store TTS_PROVIDER_KEY");
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect WS");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    // --- 1. Inline `{text}` with non-EN/ES BCP-47 tag `"ja"` + Timeline placement at 200ms ---
    let start_1 = Ticks::from_millis(200).expect("200ms");
    let inline_req = AudioSynthRequest {
        text: Some("こんにちは Zonda Studio".to_string()),
        copy_doc_path: None,
        language: "ja".to_string(),
        tool_id: Some("mock.tts.inline".to_string()),
        voice_id: Some("kuro-1".to_string()),
        speed: Some(1.25),
        deliverable_id: Some("deliv-video".to_string()),
        track_id: None,
        timeline_start_ticks: Some(start_1),
    };
    let resp1: AudioSynthResponse = client
        .audio_synth(&project_dir, &inline_req, Some(&config_dir))
        .await
        .expect("inline audio_synth must succeed");

    let expected_500ms = Ticks::from_millis(500).expect("500ms");
    assert_eq!(resp1.result.tool_id, "mock.tts.inline");
    assert_eq!(resp1.result.duration_ticks, expected_500ms);
    assert!(resp1.result.relative_path.starts_with("assets/"));
    assert_eq!(resp1.result.deliverable_id.as_deref(), Some("deliv-video"));
    assert_eq!(resp1.result.composition_id.as_deref(), Some("comp-video"));
    let track_id = resp1
        .result
        .track_id
        .clone()
        .expect("track_id must be returned when placed");
    let clip1_id = resp1
        .result
        .clip_id
        .clone()
        .expect("clip_id must be returned when placed");

    // Verify tracked MediaJobRecord exists with frozen fields intact.
    let job_record = client
        .get_media_job(&project_dir, &resp1.result.job_id)
        .await
        .expect("get_media_job for audio_synth");
    assert_eq!(job_record.job.tool_kind, MediaToolKind::AudioSynth);
    assert_eq!(job_record.job.backend_kind, MediaToolBackendKind::Subprocess);
    assert_eq!(
        job_record.job.state,
        MediaJobState::Succeeded {
            asset_id: resp1.result.asset_id.clone(),
            relative_path: resp1.result.relative_path.clone(),
        }
    );

    // Drain WS to confirm MediaJobEvent + Diff arrived.
    let mut saw_job_succeeded = false;
    let mut saw_diff = false;
    let drain_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while (!saw_job_succeeded || !saw_diff) && tokio::time::Instant::now() < drain_deadline {
        if let Ok(Some(Ok(msg))) =
            tokio::time::timeout(Duration::from_millis(500), ws.next_message()).await
        {
            match msg {
                WsServerMessage::MediaJobEvent { job, .. }
                    if job.job_id.as_str() == resp1.result.job_id
                        && matches!(job.state, MediaJobState::Succeeded { .. }) =>
                {
                    saw_job_succeeded = true;
                }
                WsServerMessage::Diff { revision, .. } if revision == resp1.revision => {
                    saw_diff = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_job_succeeded, "WS must broadcast MediaJobEvent(Succeeded)");
    assert!(saw_diff, "WS must broadcast Diff for atomic audio_synth Transaction");

    // Verify persisted zonda.json, Smart Media, exact probed duration, provenance, and non-link asset.
    let (_, proj1) = load_project_dir(&project_dir).expect("load project after inline synth");
    let sm1 = proj1
        .media
        .get(&resp1.result.asset_id)
        .expect("SmartMedia registered");
    assert_eq!(sm1.kind, MediaKind::Audio);
    assert_eq!(sm1.storage, MediaStorage::CopiedAsset);
    assert_eq!(sm1.duration, Some(expected_500ms));

    let asset1_path = project_dir.join(&resp1.result.relative_path);
    assert!(asset1_path.is_file());
    #[cfg(unix)]
    assert_regular_non_link_file(&asset1_path);
    let probed1 = probe_audio(&asset1_path).expect("probe imported WAV");
    assert_eq!(probed1.duration, expected_500ms);
    assert_eq!(sm1.sha256, sha256_file(&asset1_path).expect("sha asset1"));

    let prov1 = read_media_provenance_ext(&proj1)
        .expect("read provenance")
        .expect("provenance present");
    let entry1 = prov1
        .entries
        .get(&resp1.result.asset_id)
        .expect("provenance entry for asset1");
    assert_eq!(entry1.tool_id, "mock.tts.inline");
    assert_eq!(entry1.tool_kind, MediaToolKind::AudioSynth);
    assert_eq!(entry1.backend_kind, MediaToolBackendKind::Subprocess);
    assert_eq!(entry1.asset_sha256, sm1.sha256);
    assert_eq!(entry1.sanitized_params.get("language"), Some(&json!("ja")));
    assert_eq!(
        entry1.sanitized_params.get("voice_id"),
        Some(&json!("kuro-1"))
    );
    assert_eq!(entry1.sanitized_params.get("speed"), Some(&json!(1.25)));
    assert_eq!(
        entry1.sanitized_params.get("duration_ticks"),
        Some(&json!(expected_500ms.as_i64()))
    );

    // Verify placed AudioClip and real audio mix via eval_audio_plan + mix_audio_plan!
    let audio_tracks = proj1.audio_tracks("comp-video");
    let placed_track = audio_tracks
        .iter()
        .find(|t| t.id == track_id)
        .expect("audio track created");
    let placed_clip = placed_track
        .clips
        .iter()
        .find(|c| c.id == clip1_id)
        .expect("audio clip placed");
    assert_eq!(placed_clip.media_id, resp1.result.asset_id);
    assert_eq!(placed_clip.timeline_in, start_1);
    assert_eq!(placed_clip.duration, expected_500ms);

    let plan1 = eval_audio_plan(&proj1, "comp-video").expect("eval_audio_plan");
    let mixed1 = mix_audio_plan(&project_dir, &proj1, &plan1)
        .expect("mix_audio_plan")
        .expect("non-empty audio mix");
    let rms_active = mixed1
        .rms_in_range(start_1, Ticks::from_millis(700).expect("700ms"))
        .expect("rms active");
    let rms_before = mixed1
        .rms_in_range(Ticks::ZERO, Ticks::from_millis(150).expect("150ms"))
        .expect("rms before");
    let rms_after = mixed1
        .rms_in_range(
            Ticks::from_millis(750).expect("750ms"),
            Ticks::from_millis(1000).expect("1000ms"),
        )
        .expect("rms after");
    assert!(
        rms_active > 0.05,
        "mixed audio on placed interval [200ms, 700ms) must be non-silent, got RMS={rms_active}"
    );
    assert!(
        rms_before < 1e-4 && rms_after < 1e-4,
        "mixed audio outside placed interval must be silent, got before={rms_before}, after={rms_after}"
    );

    // --- 2. Atomic Undo / Redo ---
    let _ = client.undo(&project_dir).await.expect("undo audio_synth");
    let (_, proj_undone) = load_project_dir(&project_dir).expect("load undone");
    assert!(
        !proj_undone.media.contains_key(&resp1.result.asset_id),
        "undo must remove generated SmartMedia atomically"
    );
    assert!(
        proj_undone.audio_tracks("comp-video").is_empty(),
        "undo must remove placed AudioTrack/AudioClip atomically"
    );

    let _ = client.redo(&project_dir).await.expect("redo audio_synth");
    let (_, proj_redone) = load_project_dir(&project_dir).expect("load redone");
    assert!(proj_redone.media.contains_key(&resp1.result.asset_id));
    assert!(
        proj_redone
            .audio_tracks("comp-video")
            .iter()
            .any(|t| t.id == track_id && t.clips.iter().any(|c| c.id == clip1_id))
    );

    // --- 3. Copy Doc `{text_file_path}` onto the SAME track at 800ms ---
    let start_2 = Ticks::from_millis(800).expect("800ms");
    let copy_req = AudioSynthRequest {
        text: None,
        copy_doc_path: Some("docs/es/locucion.md".to_string()),
        language: "es-419".to_string(),
        tool_id: Some("mock.tts.file".to_string()),
        voice_id: None,
        speed: None,
        deliverable_id: Some("deliv-video".to_string()),
        track_id: Some(track_id.clone()),
        timeline_start_ticks: Some(start_2),
    };
    let resp2 = client
        .audio_synth(&project_dir, &copy_req, Some(&config_dir))
        .await
        .expect("Copy Doc audio_synth must succeed");
    let expected_600ms = Ticks::from_millis(600).expect("600ms");
    assert_eq!(resp2.result.duration_ticks, expected_600ms);
    assert_eq!(resp2.result.track_id.as_deref(), Some(track_id.as_str()));

    let (_, proj2) = load_project_dir(&project_dir).expect("load project after copy doc synth");
    let prov2 = read_media_provenance_ext(&proj2)
        .expect("read prov2")
        .expect("prov2 present");
    let entry2 = prov2
        .entries
        .get(&resp2.result.asset_id)
        .expect("entry2 present");
    assert_eq!(
        entry2.sanitized_params.get("source_copy_doc_path"),
        Some(&json!("docs/es/locucion.md"))
    );
    assert_eq!(
        entry2.sanitized_params.get("language"),
        Some(&json!("es-419"))
    );

    let plan2 = eval_audio_plan(&proj2, "comp-video").expect("eval_audio_plan 2");
    let mixed2 = mix_audio_plan(&project_dir, &proj2, &plan2)
        .expect("mix_audio_plan 2")
        .expect("non-empty audio mix 2");
    assert!(
        mixed2
            .rms_in_range(start_1, Ticks::from_millis(700).expect("700ms"))
            .expect("rms1")
            > 0.05
    );
    assert!(
        mixed2
            .rms_in_range(start_2, Ticks::from_millis(1400).expect("1400ms"))
            .expect("rms2")
            > 0.05
    );

    // Non-destructive Copy Doc guarantee & zero secret leakage in project folder.
    assert_eq!(
        sha256_file(&copy_doc_es_path).expect("sha after"),
        copy_doc_es_sha_before,
        "Copy Doc file must never be mutated by audio_synth"
    );
    assert_dir_contains_no_secret(&project_dir, TEST_TTS_SECRET);

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn audio_synth_http_async_byok_mcp_direct_and_mock_acp_agent_e2e() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let wav_400ms = synth_test_wav_bytes(400, 523.25);
    let (mock_base_url, mock_http_handle) =
        spawn_mock_tts_http_server(TEST_TTS_SECRET, wav_400ms).await;

    let project_dir = seed_voiceover_project(&projects_dir.join("tts-http-proj"), "TTS HTTP & ACP");
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);

    let mut auth_headers = BTreeMap::new();
    auth_headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:TTS_CLOUD_KEY}".to_string(),
    );

    // 1. HttpAsync poll + download WAV tool.
    let http_poll_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.tts.http-poll".to_string(),
        name: "Mock Cloud TTS (Poll)".to_string(),
        version: "1.0.0".to_string(),
        description: None,
        kind: MediaToolKind::AudioSynth,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 2 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: format!("{mock_base_url}/v1/tts/submit"),
                method: HttpMethod::Post,
                headers: auth_headers.clone(),
                body_template: json!({
                    "text": "{text}",
                    "language": "{language}",
                    "voice_id": "{voice_id}",
                    "speed": "{speed}"
                }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: format!("{mock_base_url}/v1/tts/jobs/{{job_id}}"),
                method: HttpMethod::Get,
                headers: auth_headers.clone(),
                interval_ms: 20,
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
                output_extension: "wav".to_string(),
            },
            timeout_ms: 15_000,
            max_response_bytes: 512 * 1024,
            max_download_bytes: 2 * 1024 * 1024,
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-tts-http-poll")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &http_poll_tool,
    );

    // 2. HttpAsync direct base64 WAV tool.
    let http_b64_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.tts.http-b64".to_string(),
        name: "Mock Cloud TTS (Base64)".to_string(),
        version: "1.0.0".to_string(),
        description: None,
        kind: MediaToolKind::AudioSynth,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 15_000,
        max_output_bytes: 2 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: format!("{mock_base_url}/v1/tts/direct-b64"),
                method: HttpMethod::Post,
                headers: auth_headers,
                body_template: json!({
                    "text": "{text}",
                    "language": "{language}"
                }),
                job_id_path: None,
            },
            poll: None,
            result: HttpResultSpec {
                result_url_path: None,
                result_base64_path: Some("data.audio_b64".to_string()),
                output_extension: "wav".to_string(),
            },
            timeout_ms: 15_000,
            max_response_bytes: 2 * 1024 * 1024,
            max_download_bytes: 2 * 1024 * 1024,
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-tts-http-b64")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &http_b64_tool,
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
    .expect("start loopback-enabled daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let project_str = project_dir.to_string_lossy().into_owned();

    let _ = client
        .set_secret("TTS_CLOUD_KEY", TEST_TTS_SECRET, Some(&config_dir))
        .await
        .expect("store TTS_CLOUD_KEY");
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let expected_400ms = Ticks::from_millis(400).expect("400ms");

    // --- A. HttpAsync submit + async poll + WAV download via DaemonClient::audio_synth ---
    let poll_resp = client
        .audio_synth(
            &project_dir,
            &AudioSynthRequest {
                text: Some("Bonjour de Zonda Studio!".to_string()),
                copy_doc_path: None,
                language: "fr-CA".to_string(),
                tool_id: Some("mock.tts.http-poll".to_string()),
                voice_id: Some("claire".to_string()),
                speed: Some(1.0),
                deliverable_id: None,
                track_id: None,
                timeline_start_ticks: None,
            },
            Some(&config_dir),
        )
        .await
        .expect("HttpAsync poll audio_synth must succeed");
    assert_eq!(poll_resp.result.duration_ticks, expected_400ms);
    assert_eq!(poll_resp.result.deliverable_id, None);
    assert_eq!(poll_resp.result.clip_id, None);

    let (_, proj_after_poll) = load_project_dir(&project_dir).expect("load project");
    let prov = read_media_provenance_ext(&proj_after_poll)
        .expect("read prov")
        .expect("prov present");
    let poll_entry = prov
        .entries
        .get(&poll_resp.result.asset_id)
        .expect("poll provenance");
    assert_eq!(poll_entry.backend_kind, MediaToolBackendKind::HttpAsync);
    assert_eq!(poll_entry.tool_kind, MediaToolKind::AudioSynth);
    assert_eq!(
        poll_entry.sanitized_params.get("language"),
        Some(&json!("fr-CA"))
    );

    // --- B. Direct MCP JSON-RPC `audio_synth` with HttpAsync base64 tool ---
    let _ = mcp_ok(
        port,
        &token,
        MCP_TOOL_RELOAD_PLUGINS,
        json!({ "project_dir": project_str }),
    );
    let mcp_raw = mcp_ok(
        port,
        &token,
        MCP_TOOL_AUDIO_SYNTH,
        json!({
            "project_dir": project_str,
            "text": "Direct MCP voiceover generation",
            "language": "pt-BR",
            "tool_id": "mock.tts.http-b64"
        }),
    );
    let mcp_result: AudioSynthResult =
        serde_json::from_value(mcp_raw).expect("MCP structuredContent must decode as AudioSynthResult");
    mcp_result.validate().expect("MCP AudioSynthResult validates");
    assert_eq!(mcp_result.duration_ticks, expected_400ms);
    assert_eq!(mcp_result.tool_id, "mock.tts.http-b64");

    let job_status = mcp_ok(
        port,
        &token,
        MCP_TOOL_MEDIA_JOB_STATUS,
        json!({ "project_dir": project_str, "job_id": mcp_result.job_id }),
    );
    assert_eq!(
        job_status["job"]["state"]["state"].as_str(),
        Some("succeeded")
    );

    // --- C. Full scripted ACP turn via `zonda-mock-acp` calling MCP `audio_synth` ---
    let mock_acp = ensure_mock_acp_binary();
    let script_path = tmp.path().join("acp_audio_synth_script.json");
    fs::write(
        &script_path,
        serde_json::to_string_pretty(&json!({
            "steps": [
                {
                    "id": "synth-copy-doc",
                    "title": "Synthesize voiceover from Copy Doc",
                    "kind": "edit",
                    "tool": MCP_TOOL_AUDIO_SYNTH,
                    "arguments": {
                        "project_dir": "$CWD",
                        "copy_doc_path": "docs/voiceover.md",
                        "language": "en",
                        "tool_id": "mock.tts.http-poll",
                        "voice_id": "studio-en",
                        "speed": 1.0,
                        "deliverable_id": "deliv-video",
                        "track_id": "track-acp-vo",
                        "timeline_start_ticks": 0
                    }
                }
            ]
        }))
        .expect("serialize ACP script"),
    )
    .expect("write ACP script");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect WS for ACP turn");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    let started_thread = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("thread-audio-synth".to_string()),
            title: Some("Voiceover Turn".to_string()),
            program: Some(mock_acp.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start mock ACP thread");

    let _prompt_ack = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: started_thread.thread.id.clone(),
            prompt: "[mcp-script]".to_string(),
            attachments: Vec::new(),
            profile: Some(AgentProfileKind::Mock),
            program: Some(mock_acp.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]),
            workspace_context: None,
        })
        .await
        .expect("send [mcp-script] prompt");

    let turn_deadline = Instant::now() + Duration::from_secs(15);
    let mut completed = false;
    while Instant::now() < turn_deadline {
        if let Ok(Some(Ok(WsServerMessage::AgentEvent { event, .. }))) =
            tokio::time::timeout(Duration::from_secs(2), ws.next_message()).await
        {
            match event {
                AgentEvent::TurnCompleted { stop_reason } => {
                    assert_eq!(stop_reason, StopReason::EndTurn);
                    completed = true;
                    break;
                }
                AgentEvent::TurnFailed { error } => {
                    panic!("mock ACP turn calling MCP audio_synth failed: {error}");
                }
                _ => {}
            }
        }
    }
    assert!(completed, "mock ACP turn calling MCP audio_synth must finish cleanly");

    let (_, final_proj) = load_project_dir(&project_dir).expect("load final project after ACP");
    let acp_track = final_proj
        .audio_tracks("comp-video")
        .iter()
        .find(|t| t.id == "track-acp-vo")
        .expect("ACP audio_synth must create track-acp-vo on comp-video");
    assert_eq!(acp_track.clips.len(), 1);
    assert_eq!(acp_track.clips[0].timeline_in, Ticks::ZERO);
    assert_eq!(acp_track.clips[0].duration, expected_400ms);

    assert_dir_contains_no_secret(&project_dir, TEST_TTS_SECRET);

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
    mock_http_handle.abort();
}

#[tokio::test]
async fn audio_synth_adversarial_security_corrupt_output_static_comp_and_overlap_rollback() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let project_dir =
        seed_voiceover_project(&projects_dir.join("tts-adv-proj"), "TTS Adversarial");
    let mock_bin = ensure_mock_media_tool_binary();
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);

    // Valid 500ms WAV TTS tool.
    write_tool_manifest(
        &plugins_dir
            .join("good-tts")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "adv.tts.good".to_string(),
            name: "Good TTS".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            kind: MediaToolKind::AudioSynth,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 10_000,
            max_output_bytes: 2 * 1024 * 1024,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
                binary: mock_bin.to_string_lossy().into_owned(),
                args_template: vec![
                    "--text".to_string(),
                    "{text}".to_string(),
                    "--generate-wav-ms".to_string(),
                    "500".to_string(),
                    "--out".to_string(),
                    "{output_path}".to_string(),
                ],
                env: BTreeMap::new(),
                timeout_ms: 10_000,
                max_output_bytes: 2 * 1024 * 1024,
                output_extension: Some("wav".to_string()),
            })),
        },
    );

    // Corrupt output TTS tool (writes 128 bytes of garbage instead of valid audio).
    write_tool_manifest(
        &plugins_dir
            .join("corrupt-tts")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "adv.tts.corrupt".to_string(),
            name: "Corrupt TTS".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            kind: MediaToolKind::AudioSynth,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 10_000,
            max_output_bytes: 2 * 1024 * 1024,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
                binary: mock_bin.to_string_lossy().into_owned(),
                args_template: vec![
                    "--text".to_string(),
                    "{text}".to_string(),
                    "--corrupt-bytes".to_string(),
                    "128".to_string(),
                    "--out".to_string(),
                    "{output_path}".to_string(),
                ],
                env: BTreeMap::new(),
                timeout_ms: 10_000,
                max_output_bytes: 2 * 1024 * 1024,
                output_extension: Some("wav".to_string()),
            })),
        },
    );

    // Non-AudioSynth tool (ImageGen) to verify kind mismatch rejection.
    write_tool_manifest(
        &plugins_dir
            .join("wrong-kind")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "adv.image.wrong".to_string(),
            name: "Image Tool".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            kind: MediaToolKind::ImageGen,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 10_000,
            max_output_bytes: 2 * 1024 * 1024,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
                binary: mock_bin.to_string_lossy().into_owned(),
                args_template: vec!["--out".to_string(), "{output_path}".to_string()],
                env: BTreeMap::new(),
                timeout_ms: 10_000,
                max_output_bytes: 2 * 1024 * 1024,
                output_extension: Some("png".to_string()),
            })),
        },
    );

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let host = format!("127.0.0.1:{port}");
    let project_str = project_dir.to_string_lossy().into_owned();

    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let valid_http_body = serde_json::to_string(&AudioSynthDaemonRequest {
        project_dir: project_str.clone(),
        request: AudioSynthRequest {
            text: Some("Security test".to_string()),
            copy_doc_path: None,
            language: "en".to_string(),
            tool_id: Some("adv.tts.good".to_string()),
            voice_id: None,
            speed: None,
            deliverable_id: None,
            track_id: None,
            timeline_start_ticks: None,
        },
        config_dir: Some(config_dir.to_string_lossy().into_owned()),
    })
    .expect("serialize daemon request");

    // 1. HTTP security middleware: missing token, bad token, foreign Origin, invalid Host rejected.
    let (st_no_auth, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-tools/audio-synth",
        &host,
        None,
        None,
        &valid_http_body,
    )
    .await;
    assert_eq!(st_no_auth, StatusCode::UNAUTHORIZED);

    let (st_bad_auth, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-tools/audio-synth",
        &host,
        Some("wrong-token"),
        None,
        &valid_http_body,
    )
    .await;
    assert_eq!(st_bad_auth, StatusCode::UNAUTHORIZED);

    let (st_origin, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-tools/audio-synth",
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
        "/v1/media-tools/audio-synth",
        "evil.example:9999",
        Some(&token),
        None,
        &valid_http_body,
    )
    .await;
    assert_eq!(st_host, StatusCode::FORBIDDEN);

    // 2. Path traversal, symlink escape on copy_doc_path, invalid BCP-47, wrong tool kind rejected.
    let traversal_req = AudioSynthRequest {
        text: None,
        copy_doc_path: Some("docs/../../etc/passwd".to_string()),
        language: "en".to_string(),
        tool_id: Some("adv.tts.good".to_string()),
        voice_id: None,
        speed: None,
        deliverable_id: None,
        track_id: None,
        timeline_start_ticks: None,
    };
    assert!(
        client
            .audio_synth(&project_dir, &traversal_req, Some(&config_dir))
            .await
            .is_err()
    );

    #[cfg(unix)]
    {
        let outside_file = tmp.path().join("outside-secret.md");
        fs::write(&outside_file, "TOP SECRET OUTSIDE DOCS").expect("write outside");
        let symlink_doc = project_dir.join("docs/escape.md");
        std::os::unix::fs::symlink(&outside_file, &symlink_doc).expect("symlink escape");
        let symlink_req = AudioSynthRequest {
            text: None,
            copy_doc_path: Some("docs/escape.md".to_string()),
            language: "en".to_string(),
            tool_id: Some("adv.tts.good".to_string()),
            voice_id: None,
            speed: None,
            deliverable_id: None,
            track_id: None,
            timeline_start_ticks: None,
        };
        assert!(
            client
                .audio_synth(&project_dir, &symlink_req, Some(&config_dir))
                .await
                .is_err(),
            "symlinked Copy Doc escaping docs/ must be rejected"
        );
        let _ = fs::remove_file(&symlink_doc);
    }

    let bad_lang_req = AudioSynthRequest {
        text: Some("Bad lang".to_string()),
        copy_doc_path: None,
        language: "not_valid!".to_string(),
        tool_id: Some("adv.tts.good".to_string()),
        voice_id: None,
        speed: None,
        deliverable_id: None,
        track_id: None,
        timeline_start_ticks: None,
    };
    assert!(
        client
            .audio_synth(&project_dir, &bad_lang_req, Some(&config_dir))
            .await
            .is_err()
    );

    let wrong_kind_req = AudioSynthRequest {
        text: Some("Wrong kind".to_string()),
        copy_doc_path: None,
        language: "en".to_string(),
        tool_id: Some("adv.image.wrong".to_string()),
        voice_id: None,
        speed: None,
        deliverable_id: None,
        track_id: None,
        timeline_start_ticks: None,
    };
    assert!(
        client
            .audio_synth(&project_dir, &wrong_kind_req, Some(&config_dir))
            .await
            .is_err(),
        "non-AudioSynth tool_id must be rejected by audio_synth"
    );

    // 3. Corrupt/non-audio output rejected BEFORE polluting `<project>/assets/`.
    let corrupt_req = AudioSynthRequest {
        text: Some("Corrupt output test".to_string()),
        copy_doc_path: None,
        language: "en".to_string(),
        tool_id: Some("adv.tts.corrupt".to_string()),
        voice_id: None,
        speed: None,
        deliverable_id: None,
        track_id: None,
        timeline_start_ticks: None,
    };
    assert!(
        client
            .audio_synth(&project_dir, &corrupt_req, Some(&config_dir))
            .await
            .is_err(),
        "corrupt non-audio output must fail probe_audio and be rejected"
    );

    // 4. Static Composition rejected for timeline placement without polluting `<project>/assets/`.
    let static_req = AudioSynthRequest {
        text: Some("Cannot place on static poster".to_string()),
        copy_doc_path: None,
        language: "en".to_string(),
        tool_id: Some("adv.tts.good".to_string()),
        voice_id: None,
        speed: None,
        deliverable_id: Some("deliv-static".to_string()),
        track_id: None,
        timeline_start_ticks: Some(Ticks::ZERO),
    };
    assert!(
        client
            .audio_synth(&project_dir, &static_req, Some(&config_dir))
            .await
            .is_err(),
        "timeline placement onto a static Composition must fail"
    );

    let assets_dir = project_dir.join(ASSETS_DIR_NAME);
    let count_assets = || -> usize {
        if !assets_dir.is_dir() {
            return 0;
        }
        fs::read_dir(&assets_dir)
            .expect("read assets")
            .filter_map(Result::ok)
            .count()
    };
    assert_eq!(
        count_assets(),
        0,
        "failed corrupt/static audio_synth calls must leave zero files in assets/"
    );
    let (_, proj_clean) = load_project_dir(&project_dir).expect("load clean project");
    assert!(proj_clean.media.is_empty());

    // 5. Overlapping AudioClip placement rejected with complete asset rollback.
    let first = client
        .audio_synth(
            &project_dir,
            &AudioSynthRequest {
                text: Some("First clip 0..500ms".to_string()),
                copy_doc_path: None,
                language: "en".to_string(),
                tool_id: Some("adv.tts.good".to_string()),
                voice_id: None,
                speed: None,
                deliverable_id: Some("deliv-video".to_string()),
                track_id: Some("track-overlap-test".to_string()),
                timeline_start_ticks: Some(Ticks::ZERO),
            },
            Some(&config_dir),
        )
        .await
        .expect("first non-overlapping clip succeeds");
    assert_eq!(count_assets(), 1);

    let overlap = client
        .audio_synth(
            &project_dir,
            &AudioSynthRequest {
                text: Some("Overlapping clip at 250ms".to_string()),
                copy_doc_path: None,
                language: "en".to_string(),
                tool_id: Some("adv.tts.good".to_string()),
                voice_id: None,
                speed: None,
                deliverable_id: Some("deliv-video".to_string()),
                track_id: Some("track-overlap-test".to_string()),
                timeline_start_ticks: Some(Ticks::from_millis(250).expect("250ms")),
            },
            Some(&config_dir),
        )
        .await;
    assert!(
        overlap.is_err(),
        "overlapping clip on same AudioTrack must fail atomically"
    );
    assert_eq!(
        count_assets(),
        1,
        "failed overlapping placement must roll back its copied asset file in assets/"
    );
    let (_, proj_after_overlap) = load_project_dir(&project_dir).expect("load after overlap");
    assert_eq!(proj_after_overlap.media.len(), 1);
    assert!(proj_after_overlap.media.contains_key(&first.result.asset_id));

    daemon.shutdown().await.expect("shutdown adv daemon");
}

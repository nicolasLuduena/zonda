//! Frozen acceptance tests for Issue #140 (`video_gen` async Media Tool execution in `zondad`,
//! `HttpAsync` multi-step submit/poll/download + WS progress & cancellation, local `Subprocess`
//! CLI via `zonda-mock-media-tool`, `zonda-media` probing into exact `Ticks`/`FrameRate`,
//! Smart Media import + sanitized `ext["zonda.media_provenance"]`, atomic undoable Timeline
//! `Clip` + linked `AudioClip` placement, adversarial rejection guards, and connected mock ACP
//! agent E2E via MCP `video_gen` -> `media_job_status` -> `render_frame`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicUsize, Ordering};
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
    AgentEvent, AgentHost, AgentProfileKind, MAX_VIDEO_GEN_ASPECT_RATIO_BYTES,
    MAX_VIDEO_GEN_DURATION_SECS, MAX_VIDEO_GEN_PROMPT_BYTES, MCP_TOOL_MEDIA_JOB_STATUS,
    MCP_TOOL_RENDER_FRAME, MCP_TOOL_VIDEO_GEN, MIN_VIDEO_GEN_DURATION_SECS, StopReason,
    TurnSnapshotContext, VideoGenRequest, VideoGenResult, find_mock_acp_binary,
};
use zonda_doc::{
    ASSETS_DIR_NAME, AudioTrack, ColorRgba, Composition, CompositionKind, Deliverable,
    ExportFormat, MediaKind, MediaStorage, Page, Timeline, Track, TrackKind, import_image_copy,
    init_project_in_dir, load_project_dir, save_project_dir, sha256_file,
};
use zonda_media::{ImportOptions, probe_audio, probe_video, smart_media_import};
use zonda_plugin::{
    BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY, HttpAsyncBackendConfig, HttpEndpointPolicy, HttpMethod,
    HttpPollSpec, HttpResultSpec, HttpSubmitSpec, MEDIA_PROVENANCE_EXT_NAMESPACE,
    MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolBackend, MediaToolBackendKind, MediaToolKind,
    MediaToolManifest, MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME,
    SubprocessBackendConfig, find_mock_media_tool_binary, read_media_provenance_ext,
};
use zonda_time::{FrameRate, Ticks};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, MediaJobRecord,
    MediaJobResponse, MediaJobState, RunningDaemon, SECRETS_FILE_NAME, VideoGenStartRequest,
    WsEventStream, WsServerMessage, start_daemon_with_http_policy,
};

const TEST_VIDEO_SECRET: &str = "sk-zonda-video-gen-secret-20261221";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
}

fn fixture_av_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("p5_av_sample.mp4")
}

fn fixture_video_only_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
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
        assert!(
            candidate.is_file(),
            "expected built binary at {}",
            candidate.display()
        );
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
        find_mock_acp_binary().expect("locate freshly built zonda-mock-acp binary")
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

fn list_files_in_dir(dir: &Path) -> Vec<String> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read_dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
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

/// Seeds a Project with a timed Composition (`comp-timed`, short 500ms initial duration so
/// timeline extension is tested), an empty video Track (`track-v1`), an empty AudioTrack
/// (`track-a1`), a timed Deliverable (`deliv-video`), a static Composition (`comp-static`) +
/// static Deliverable (`deliv-static`), and two reference image Smart Media assets (`ref-start`,
/// `ref-end`).
fn seed_video_gen_project(project_root: &Path) -> PathBuf {
    let (canonical_dir, mut project) = init_project_in_dir(
        project_root,
        "Video Gen Acceptance",
        "2026-12-21T00:00:00Z",
    )
    .expect("init project");

    let quad_png = fixture_quad_png();
    let ref_start =
        import_image_copy(&canonical_dir, &quad_png, "ref-start", None).expect("import ref-start");
    let ref_end =
        import_image_copy(&canonical_dir, &quad_png, "ref-end", None).expect("import ref-end");
    project.media.insert(ref_start.id.clone(), ref_start);
    project.media.insert(ref_end.id.clone(), ref_end);

    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 160,
                    height: 120,
                    background: ColorRgba::from_u8(10, 12, 16, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_millis(500).expect("500ms"),
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: Vec::new(),
                    }],
                },
            },
        },
    );
    project.audio_tracks.insert(
        "comp-timed".to_string(),
        vec![AudioTrack {
            id: "track-a1".to_string(),
            name: "Audio 1".to_string(),
            gain: 1.0,
            muted: false,
            clips: Vec::new(),
        }],
    );

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 160,
                    height: 120,
                    background: ColorRgba::from_u8(18, 22, 28, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );

    project.deliverables.insert(
        "deliv-video".to_string(),
        Deliverable {
            id: "deliv-video".to_string(),
            name: "Timed Video Deliverable".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 160,
            height: 120,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Static Graphic Deliverable".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 160,
            height: 120,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded video gen project");
    canonical_dir
}

#[derive(Clone)]
struct MockVideoProviderState {
    expected_bearer: String,
    av_mp4_bytes: Vec<u8>,
    base_url: String,
    last_submit_body: Arc<Mutex<Option<Value>>>,
    poll_counter: Arc<AtomicUsize>,
    slow_poll_counter: Arc<AtomicUsize>,
}

async fn spawn_mock_video_http_provider(
    expected_bearer: &str,
    av_mp4_bytes: Vec<u8>,
) -> (
    String,
    Arc<Mutex<Option<Value>>>,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock video provider");
    let addr = listener.local_addr().expect("mock video provider addr");
    let base_url = format!("http://127.0.0.1:{}", addr.port());

    let last_submit_body = Arc::new(Mutex::new(None));
    let slow_poll_counter = Arc::new(AtomicUsize::new(0));
    let state = MockVideoProviderState {
        expected_bearer: format!("Bearer {expected_bearer}"),
        av_mp4_bytes,
        base_url: base_url.clone(),
        last_submit_body: Arc::clone(&last_submit_body),
        poll_counter: Arc::new(AtomicUsize::new(0)),
        slow_poll_counter: Arc::clone(&slow_poll_counter),
    };

    let router = Router::new()
        .route(
            "/v1/videos/generate",
            post(
                |State(st): State<MockVideoProviderState>,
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
                    *st.last_submit_body.lock().expect("lock submit body") = Some(body);
                    st.poll_counter.store(0, Ordering::SeqCst);
                    (
                        AxumStatusCode::OK,
                        Json(json!({ "job_id": "video-remote-1" })),
                    )
                },
            ),
        )
        .route(
            "/v1/videos/jobs/video-remote-1",
            get(
                |State(st): State<MockVideoProviderState>, headers: HeaderMap| async move {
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
                            "output": { "url": format!("{}/v1/videos/artifacts/av.mp4", st.base_url) }
                        }),
                    };
                    (AxumStatusCode::OK, Json(payload))
                },
            ),
        )
        .route(
            "/v1/videos/artifacts/av.mp4",
            get(|State(st): State<MockVideoProviderState>| async move {
                (AxumStatusCode::OK, st.av_mp4_bytes)
            }),
        )
        .route(
            "/v1/videos/generate-slow",
            post(|State(st): State<MockVideoProviderState>| async move {
                st.slow_poll_counter.store(0, Ordering::SeqCst);
                (
                    AxumStatusCode::OK,
                    Json(json!({ "job_id": "video-slow-1" })),
                )
            }),
        )
        .route(
            "/v1/videos/jobs/video-slow-1",
            get(|State(st): State<MockVideoProviderState>| async move {
                let n = st.slow_poll_counter.fetch_add(1, Ordering::SeqCst) + 1;
                let progress = (n as f64 * 0.04).min(0.95);
                (
                    AxumStatusCode::OK,
                    Json(json!({ "status": "running", "progress": progress })),
                )
            }),
        )
        .route(
            "/v1/videos/generate-oversized",
            post(|State(st): State<MockVideoProviderState>| async move {
                (
                    AxumStatusCode::OK,
                    Json(json!({
                        "output": { "url": format!("{}/v1/videos/artifacts/oversized.mp4", st.base_url) }
                    })),
                )
            }),
        )
        .route(
            "/v1/videos/artifacts/oversized.mp4",
            get(|| async { (AxumStatusCode::OK, vec![0x5Au8; 64 * 1024]) }),
        )
        .route(
            "/v1/videos/generate-corrupt",
            post(|State(st): State<MockVideoProviderState>| async move {
                (
                    AxumStatusCode::OK,
                    Json(json!({
                        "output": { "url": format!("{}/v1/videos/artifacts/corrupt.mp4", st.base_url) }
                    })),
                )
            }),
        )
        .route(
            "/v1/videos/artifacts/corrupt.mp4",
            get(|| async {
                (
                    AxumStatusCode::OK,
                    b"DEFINITELY_NOT_A_VALID_MP4_CONTAINER_HEADER".to_vec(),
                )
            }),
        )
        .with_state(state);

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (base_url, last_submit_body, slow_poll_counter, handle)
}

#[tokio::test]
async fn http_async_video_gen_submit_poll_download_probes_imports_places_av_clips_and_undoes_cleanly()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let av_fixture = fixture_av_mp4();
    let av_bytes = fs::read(&av_fixture).expect("read p5_av_sample.mp4");
    let av_sha = sha256_file(&av_fixture).expect("sha p5_av_sample.mp4");
    let expected_video_probe = probe_video(&av_fixture).expect("probe video fixture");
    assert!(
        probe_audio(&av_fixture).is_ok(),
        "p5_av_sample.mp4 must carry an audio stream"
    );

    let project_dir = seed_video_gen_project(&projects_dir.join("video-http-e2e"));
    let project_str = project_dir.to_string_lossy().into_owned();
    let (_, initial_proj) = load_project_dir(&project_dir).expect("load initial project");
    let ref_start_path = project_dir.join(&initial_proj.media["ref-start"].asset_path);
    let ref_end_path = project_dir.join(&initial_proj.media["ref-end"].asset_path);
    let ref_start_sha_before = sha256_file(&ref_start_path).expect("ref-start sha");
    let ref_end_sha_before = sha256_file(&ref_end_path).expect("ref-end sha");
    let initial_timeline_duration = match &initial_proj.compositions["comp-timed"].body {
        CompositionKind::Timed { timeline } => timeline.duration,
        CompositionKind::Static { .. } => panic!("expected timed composition"),
    };

    let (mock_base_url, last_submit_body, _slow_counter, mock_handle) =
        spawn_mock_video_http_provider(TEST_VIDEO_SECRET, av_bytes).await;

    let mut auth_headers = BTreeMap::new();
    auth_headers.insert(
        "Authorization".to_string(),
        format!("Bearer ${{secret:{BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY}}}"),
    );

    let http_video_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.http.video-av".to_string(),
        name: "Mock HttpAsync AV VideoGen".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Hermetic loopback submit+poll AV video generator".to_string()),
        kind: MediaToolKind::VideoGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 20_000,
        max_output_bytes: 2 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: format!("{mock_base_url}/v1/videos/generate"),
                method: HttpMethod::Post,
                headers: auth_headers.clone(),
                body_template: json!({
                    "prompt": "{prompt}",
                    "reference_image_path": "{reference_image_path}",
                    "end_frame_path": "{end_frame_path}",
                    "aspect_ratio": "{aspect_ratio}",
                    "duration_secs": "{duration_secs}",
                    "seed": "{seed}"
                }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: format!("{mock_base_url}/v1/videos/jobs/{{job_id}}"),
                method: HttpMethod::Get,
                headers: auth_headers,
                interval_ms: 25,
                max_attempts: 40,
                status_path: "status".to_string(),
                progress_path: Some("progress".to_string()),
                succeeded_values: vec!["succeeded".to_string()],
                failed_values: vec!["failed".to_string()],
                error_path: Some("error".to_string()),
            }),
            result: HttpResultSpec {
                result_url_path: Some("output.url".to_string()),
                result_base64_path: None,
                output_extension: "mp4".to_string(),
            },
            timeout_ms: 20_000,
            max_response_bytes: 1024 * 1024,
            max_download_bytes: 8 * 1024 * 1024,
        })),
    };
    write_tool_manifest(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join("mock-http-video-av")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &http_video_tool,
    );

    let daemon: RunningDaemon = start_daemon_with_http_policy(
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

    client
        .set_secret(
            BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY,
            TEST_VIDEO_SECRET,
            Some(&config_dir),
        )
        .await
        .expect("set VIDEO_GEN_API_KEY secret");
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

    let start_ticks = Ticks::from_seconds(1).expect("1s");
    let started: MediaJobResponse = client
        .start_video_gen(&VideoGenStartRequest {
            project_dir: project_str.clone(),
            request: VideoGenRequest {
                tool_id: Some("mock.http.video-av".to_string()),
                prompt: "cinematic studio dolly shot across warm oak table".to_string(),
                reference_image_asset_id: Some("ref-start".to_string()),
                end_frame_asset_id: Some("ref-end".to_string()),
                aspect_ratio: Some("16:9".to_string()),
                duration_secs: Some(4),
                seed: Some(4242),
                deliverable_id: Some("deliv-video".to_string()),
                track_id: Some("track-v1".to_string()),
                timeline_start_ticks: Some(start_ticks),
            },
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start_video_gen");
    let job_id = started.job.job_id.clone();

    let (events, saw_diff) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        job_id.as_str(),
        Duration::from_secs(15),
    )
    .await;
    assert!(
        saw_diff,
        "video_gen Smart Media + Timeline placement commit must broadcast WS Diff"
    );

    let observed_progress: Vec<f32> = events
        .iter()
        .filter_map(|(_, rec)| match rec.state {
            MediaJobState::Running { progress } => Some(progress),
            _ => None,
        })
        .collect();
    assert!(
        observed_progress.iter().any(|&p| (0.20..=0.80).contains(&p)),
        "HttpAsync video_gen must stream intermediate poll progress over WS, saw: {observed_progress:?}"
    );

    let (_, final_rec) = events.last().expect("final ws event");
    let (ws_asset_id, ws_rel_path) = match &final_rec.state {
        MediaJobState::Succeeded {
            asset_id,
            relative_path,
        } => (asset_id.clone(), relative_path.clone()),
        other => panic!("expected Succeeded state, got {other:?}"),
    };

    // Inspect typed VideoGenResult via get_media_job.
    let fetched: MediaJobResponse = client
        .get_media_job(&project_dir, job_id.as_str())
        .await
        .expect("get_media_job");
    let video_res: VideoGenResult = fetched
        .video_result
        .expect("completed video_gen job must populate MediaJobResponse.video_result");
    video_res
        .validate()
        .expect("returned VideoGenResult must pass validation");
    assert_eq!(video_res.job_id, job_id.as_str());
    assert_eq!(video_res.asset_id, ws_asset_id);
    assert_eq!(video_res.relative_path, ws_rel_path);
    assert!(video_res.relative_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    assert_eq!(video_res.duration_ticks, expected_video_probe.duration);
    assert_eq!(video_res.width, expected_video_probe.width);
    assert_eq!(video_res.height, expected_video_probe.height);
    assert_eq!(video_res.frame_rate, expected_video_probe.frame_rate);
    assert!(video_res.has_audio);
    let placed_clip_id = video_res
        .clip_id
        .clone()
        .expect("timeline placement must return video clip_id");
    let placed_audio_clip_id = video_res
        .audio_clip_id
        .clone()
        .expect("AV video placement must return linked audio_clip_id");

    // Verify submitted provider body substituted placeholders accurately.
    let submitted = last_submit_body
        .lock()
        .expect("lock submit body")
        .clone()
        .expect("mock provider must have received submit payload");
    assert_eq!(
        submitted["prompt"].as_str(),
        Some("cinematic studio dolly shot across warm oak table")
    );
    assert_eq!(submitted["aspect_ratio"].as_str(), Some("16:9"));
    assert_eq!(submitted["duration_secs"].as_str(), Some("4"));
    assert_eq!(submitted["seed"].as_str(), Some("4242"));
    assert!(
        submitted["reference_image_path"]
            .as_str()
            .is_some_and(|p| Path::new(p).is_file()),
        "reference_image_path placeholder must resolve to existing asset path: {submitted}"
    );
    assert!(
        submitted["end_frame_path"]
            .as_str()
            .is_some_and(|p| Path::new(p).is_file()),
        "end_frame_path placeholder must resolve to existing asset path: {submitted}"
    );

    // Verify Smart Media import, non-link file, SHA-256, provenance, and exact Timeline placement.
    let imported_disk_path = project_dir.join(&video_res.relative_path);
    assert!(imported_disk_path.is_file());
    #[cfg(unix)]
    assert_regular_non_link_file(&imported_disk_path);
    assert_eq!(sha256_file(&imported_disk_path).expect("video sha"), av_sha);

    let (_, proj_after) = load_project_dir(&project_dir).expect("load project after video_gen");
    let smart_media = proj_after
        .media
        .get(&video_res.asset_id)
        .expect("Smart Media registered for generated video");
    assert_eq!(smart_media.storage, MediaStorage::CopiedAsset);
    assert_eq!(smart_media.kind, MediaKind::Video);
    assert_eq!(smart_media.sha256, av_sha);
    assert_eq!(smart_media.width, expected_video_probe.width);
    assert_eq!(smart_media.height, expected_video_probe.height);
    assert_eq!(smart_media.duration, Some(expected_video_probe.duration));

    assert!(proj_after.ext.contains_key(MEDIA_PROVENANCE_EXT_NAMESPACE));
    let provenance = read_media_provenance_ext(&proj_after)
        .expect("parse provenance ext")
        .expect("provenance present");
    let entry = provenance
        .entries
        .get(&video_res.asset_id)
        .expect("provenance entry for generated video");
    assert_eq!(entry.tool_id, "mock.http.video-av");
    assert_eq!(entry.tool_kind, MediaToolKind::VideoGen);
    assert_eq!(entry.backend_kind, MediaToolBackendKind::HttpAsync);
    assert_eq!(entry.asset_sha256, av_sha);
    assert_eq!(
        entry.sanitized_params.get("prompt"),
        Some(&json!("cinematic studio dolly shot across warm oak table"))
    );
    assert_eq!(
        entry.sanitized_params.get("reference_image_asset_id"),
        Some(&json!("ref-start"))
    );
    assert_eq!(
        entry.sanitized_params.get("end_frame_asset_id"),
        Some(&json!("ref-end"))
    );
    assert_eq!(entry.sanitized_params.get("seed"), Some(&json!(4242)));

    // Exact-tick Timeline Clip + linked AudioClip + Timeline.duration extension.
    let expected_end_ticks = start_ticks
        .checked_add(expected_video_probe.duration)
        .expect("end ticks");
    match &proj_after.compositions["comp-timed"].body {
        CompositionKind::Timed { timeline } => {
            assert!(
                timeline.duration >= expected_end_ticks,
                "Timeline.duration ({:?}) must extend to cover placed clip end ({:?})",
                timeline.duration,
                expected_end_ticks
            );
            assert!(timeline.duration > initial_timeline_duration);
            let track = timeline
                .tracks
                .iter()
                .find(|t| t.id == "track-v1")
                .expect("track-v1");
            let clip = track
                .clips
                .iter()
                .find(|c| c.id == placed_clip_id)
                .expect("placed video clip on track-v1");
            assert_eq!(clip.media_id, video_res.asset_id);
            assert_eq!(clip.timeline_in, start_ticks);
            assert_eq!(clip.duration, expected_video_probe.duration);
        }
        CompositionKind::Static { .. } => panic!("expected timed composition"),
    }

    let linked_audio_clip = proj_after
        .audio_tracks("comp-timed")
        .iter()
        .flat_map(|t| t.clips.iter())
        .find(|c| c.id == placed_audio_clip_id)
        .expect("linked AudioClip inserted on timed composition");
    assert_eq!(linked_audio_clip.media_id, video_res.asset_id);
    assert_eq!(linked_audio_clip.timeline_in, start_ticks);
    assert_eq!(linked_audio_clip.duration, expected_video_probe.duration);

    // Reference images untouched & zero secret leak in Project directory.
    assert_eq!(
        sha256_file(&ref_start_path).expect("ref-start sha after"),
        ref_start_sha_before
    );
    assert_eq!(
        sha256_file(&ref_end_path).expect("ref-end sha after"),
        ref_end_sha_before
    );
    assert_dir_contains_no_secret(&project_dir, TEST_VIDEO_SECRET);

    // Single-step Undo must atomically revert video clip + linked audio clip + Smart Media + provenance + duration.
    let _undo_resp = client.undo(&project_dir).await.expect("undo video_gen commit");
    let (_, proj_undone) = load_project_dir(&project_dir).expect("load undone project");
    assert!(
        !proj_undone.media.contains_key(&video_res.asset_id),
        "single-step Undo must remove generated Smart Media asset"
    );
    let prov_undone = read_media_provenance_ext(&proj_undone).expect("parse undone provenance");
    assert!(
        prov_undone
            .as_ref()
            .and_then(|p| p.entries.get(&video_res.asset_id))
            .is_none(),
        "single-step Undo must remove generated media provenance entry"
    );
    match &proj_undone.compositions["comp-timed"].body {
        CompositionKind::Timed { timeline } => {
            assert_eq!(timeline.duration, initial_timeline_duration);
            let track = timeline
                .tracks
                .iter()
                .find(|t| t.id == "track-v1")
                .expect("track-v1");
            assert!(
                track.clips.is_empty(),
                "single-step Undo must remove placed video clip"
            );
        }
        CompositionKind::Static { .. } => panic!("expected timed composition"),
    }
    assert!(
        proj_undone
            .audio_tracks("comp-timed")
            .iter()
            .all(|t| t.clips.is_empty()),
        "single-step Undo must remove linked audio clip"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
    mock_handle.abort();
}

#[tokio::test]
async fn subprocess_video_gen_places_video_only_clip_preserves_reference_image_and_enforces_bounds()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let project_dir = seed_video_gen_project(&projects_dir.join("video-sub-e2e"));
    let project_str = project_dir.to_string_lossy().into_owned();
    let (_, initial_proj) = load_project_dir(&project_dir).expect("load initial project");
    let ref_start_path = project_dir.join(&initial_proj.media["ref-start"].asset_path);
    let ref_start_sha_before = sha256_file(&ref_start_path).expect("ref-start sha");

    let mock_bin = ensure_mock_media_tool_binary();
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);

    let sub_video_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.sub.video-only".to_string(),
        name: "Mock Subprocess Video-Only Generator".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Offline CI subprocess video generator".to_string()),
        kind: MediaToolKind::VideoGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 20_000,
        max_output_bytes: 2 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--generate-mp4-video-only".to_string(),
                "--prompt".to_string(),
                "{prompt}".to_string(),
                "--reference-image".to_string(),
                "{reference_image_path}".to_string(),
                "--aspect-ratio".to_string(),
                "{aspect_ratio}".to_string(),
                "--duration-secs".to_string(),
                "{duration_secs}".to_string(),
                "--seed".to_string(),
                "{seed}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--progress".to_string(),
                "--sleep-ms".to_string(),
                "40".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 20_000,
            max_output_bytes: 2 * 1024 * 1024,
            output_extension: Some("mp4".to_string()),
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-sub-video-only")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &sub_video_tool,
    );

    let oversized_sub_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.sub.video-oversized".to_string(),
        name: "Mock Oversized Subprocess Video".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::VideoGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 10_000,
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
            timeout_ms: 10_000,
            max_output_bytes: 1024,
            output_extension: Some("mp4".to_string()),
        })),
    };
    write_tool_manifest(
        &plugins_dir
            .join("mock-sub-video-oversized")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &oversized_sub_tool,
    );

    let daemon = start_daemon_with_http_policy(
        DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir,
            config_dir: Some(config_dir.clone()),
            projects_dir: Some(projects_dir),
        },
        HttpEndpointPolicy::strict(),
    )
    .await
    .expect("start strict zondad for subprocess video_gen");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    // 1. Video-only subprocess generation + Timeline placement (no spurious audio clip).
    let started = client
        .start_video_gen(&VideoGenStartRequest {
            project_dir: project_str.clone(),
            request: VideoGenRequest {
                tool_id: Some("mock.sub.video-only".to_string()),
                prompt: "minimalist monochrome geometric motion study".to_string(),
                reference_image_asset_id: Some("ref-start".to_string()),
                end_frame_asset_id: None,
                aspect_ratio: Some("16:9".to_string()),
                duration_secs: Some(2),
                seed: Some(77),
                deliverable_id: Some("deliv-video".to_string()),
                track_id: Some("track-v1".to_string()),
                timeline_start_ticks: Some(Ticks::ZERO),
            },
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start subprocess video_gen");

    let (events, saw_diff) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        started.job.job_id.as_str(),
        Duration::from_secs(15),
    )
    .await;
    assert!(saw_diff);
    assert!(matches!(
        events.last().expect("final event").1.state,
        MediaJobState::Succeeded { .. }
    ));

    let fetched = client
        .get_media_job(&project_dir, started.job.job_id.as_str())
        .await
        .expect("get subprocess video job");
    let video_res = fetched
        .video_result
        .expect("subprocess video_gen must return VideoGenResult");
    video_res.validate().expect("valid VideoGenResult");
    assert!(
        !video_res.has_audio,
        "video-only MP4 must report has_audio == false"
    );
    assert!(video_res.clip_id.is_some());
    assert!(
        video_res.audio_clip_id.is_none(),
        "video-only MP4 must NOT create a spurious AudioClip"
    );

    let imported_path = project_dir.join(&video_res.relative_path);
    let actual_probe = probe_video(&imported_path).expect("probe imported video-only mp4");
    assert_eq!(video_res.duration_ticks, actual_probe.duration);
    assert_eq!(video_res.width, actual_probe.width);
    assert_eq!(video_res.height, actual_probe.height);
    assert_eq!(video_res.frame_rate, actual_probe.frame_rate);

    let (_, proj_after) = load_project_dir(&project_dir).expect("load project after sub video");
    assert!(
        proj_after
            .audio_tracks("comp-timed")
            .iter()
            .all(|t| t.clips.is_empty()),
        "video-only placement must leave audio tracks empty"
    );
    assert_eq!(
        sha256_file(&ref_start_path).expect("ref-start sha after"),
        ref_start_sha_before,
        "reference image file must NEVER be mutated"
    );

    // 2. Bounded subprocess output enforcement rejects oversized output cleanly.
    let assets_before_oversized = list_files_in_dir(&project_dir.join(ASSETS_DIR_NAME));
    let rev_before_oversized = client
        .snapshot(&project_dir)
        .await
        .expect("snapshot")
        .revision;

    let over_started = client
        .start_video_gen(&VideoGenStartRequest {
            project_dir: project_str.clone(),
            request: VideoGenRequest {
                tool_id: Some("mock.sub.video-oversized".to_string()),
                prompt: "oversized output test".to_string(),
                reference_image_asset_id: None,
                end_frame_asset_id: None,
                aspect_ratio: None,
                duration_secs: None,
                seed: None,
                deliverable_id: None,
                track_id: None,
                timeline_start_ticks: None,
            },
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start oversized subprocess video_gen");
    let (over_events, _) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        over_started.job.job_id.as_str(),
        Duration::from_secs(10),
    )
    .await;
    assert!(matches!(
        over_events.last().expect("final oversized event").1.state,
        MediaJobState::Failed { .. }
    ));
    assert_eq!(
        list_files_in_dir(&project_dir.join(ASSETS_DIR_NAME)),
        assets_before_oversized,
        "oversized subprocess output must leave zero files in assets/"
    );
    assert_eq!(
        client
            .snapshot(&project_dir)
            .await
            .expect("snapshot after oversized")
            .revision,
        rev_before_oversized,
        "oversized subprocess failure must mutate zero document state"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn cancelling_in_flight_http_async_video_gen_stops_polling_cleans_temp_files_and_mutates_zero_state()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let av_bytes = fs::read(fixture_av_mp4()).expect("read av mp4");
    let (mock_base_url, _submit_body, slow_poll_counter, mock_handle) =
        spawn_mock_video_http_provider(TEST_VIDEO_SECRET, av_bytes).await;

    let project_dir = seed_video_gen_project(&projects_dir.join("video-cancel-e2e"));
    let project_str = project_dir.to_string_lossy().into_owned();

    let slow_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.http.video-slow".to_string(),
        name: "Mock Slow VideoGen".to_string(),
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
                url: format!("{mock_base_url}/v1/videos/generate-slow"),
                method: HttpMethod::Post,
                headers: BTreeMap::new(),
                body_template: json!({ "prompt": "{prompt}" }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: format!("{mock_base_url}/v1/videos/jobs/{{job_id}}"),
                method: HttpMethod::Get,
                headers: BTreeMap::new(),
                interval_ms: 30,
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
                output_extension: "mp4".to_string(),
            },
            timeout_ms: 30_000,
            max_response_bytes: 1024 * 1024,
            max_download_bytes: 4 * 1024 * 1024,
        })),
    };
    write_tool_manifest(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join("mock-http-video-slow")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &slow_tool,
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
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let assets_before = list_files_in_dir(&project_dir.join(ASSETS_DIR_NAME));
    let rev_before = client
        .snapshot(&project_dir)
        .await
        .expect("initial snapshot")
        .revision;

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    let started = client
        .start_video_gen(&VideoGenStartRequest {
            project_dir: project_str.clone(),
            request: VideoGenRequest {
                tool_id: Some("mock.http.video-slow".to_string()),
                prompt: "long running clouds timelapse".to_string(),
                reference_image_asset_id: None,
                end_frame_asset_id: None,
                aspect_ratio: Some("16:9".to_string()),
                duration_secs: Some(5),
                seed: None,
                deliverable_id: Some("deliv-video".to_string()),
                track_id: Some("track-v1".to_string()),
                timeline_start_ticks: Some(Ticks::ZERO),
            },
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("start slow video_gen");

    // Wait until polling has started.
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    while slow_poll_counter.load(Ordering::SeqCst) == 0 && Instant::now() < wait_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        slow_poll_counter.load(Ordering::SeqCst) >= 1,
        "slow video_gen job must have begun polling before cancel"
    );

    let cancel_resp = client
        .cancel_media_job(&project_dir, started.job.job_id.as_str())
        .await
        .expect("cancel slow video_gen");
    assert!(cancel_resp.cancelled);

    let (events, saw_diff) = collect_media_job_events_until_terminal(
        &mut ws,
        &project_str,
        started.job.job_id.as_str(),
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        events.last().expect("final cancel event").1.state,
        MediaJobState::Cancelled
    );
    assert!(
        !saw_diff,
        "cancelled video_gen job must NOT commit or broadcast any document Diff"
    );

    // Confirm polling stopped advancing cleanly after cancellation.
    let polls_after_cancel = slow_poll_counter.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let polls_later = slow_poll_counter.load(Ordering::SeqCst);
    assert!(
        polls_later <= polls_after_cancel + 1,
        "polling must stop after cancel: at_cancel={polls_after_cancel}, later={polls_later}"
    );

    // Zero partial files left in assets/ and zero document state mutated.
    assert_eq!(
        list_files_in_dir(&project_dir.join(ASSETS_DIR_NAME)),
        assets_before,
        "cancelled video_gen must leave ZERO partial files in assets/"
    );
    assert_eq!(
        client
            .snapshot(&project_dir)
            .await
            .expect("snapshot after cancel")
            .revision,
        rev_before,
        "cancelled video_gen must mutate ZERO document state"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
    mock_handle.abort();
}

#[tokio::test]
async fn adversarial_video_gen_rejects_bad_refs_bounds_corrupt_bytes_oversized_download_and_static_comp()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let av_bytes = fs::read(fixture_av_mp4()).expect("read av mp4");
    let (mock_base_url, _submit_body, _slow_counter, mock_handle) =
        spawn_mock_video_http_provider(TEST_VIDEO_SECRET, av_bytes).await;

    let project_dir = seed_video_gen_project(&projects_dir.join("video-adv"));
    let project_str = project_dir.to_string_lossy().into_owned();

    // Seed a non-image (video) Smart Media asset so we can test non-image reference rejection.
    let (_, mut seeded_proj) = load_project_dir(&project_dir).expect("load seeded project");
    let imported_vid = smart_media_import(
        &project_dir,
        &fixture_video_only_mp4(),
        "non-image-video",
        ImportOptions::default(),
    )
    .expect("import non-image video");
    seeded_proj
        .media
        .insert(imported_vid.id.clone(), imported_vid);
    save_project_dir(&project_dir, &seeded_proj).expect("save seeded with video asset");

    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);
    let make_http_video_tool = |id: &str, submit_path: &str, max_download_bytes: usize| {
        MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: id.to_string(),
            name: id.to_string(),
            version: "0.1.0".to_string(),
            description: None,
            kind: MediaToolKind::VideoGen,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 10_000,
            max_output_bytes: max_download_bytes,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
                submit: HttpSubmitSpec {
                    url: format!("{mock_base_url}{submit_path}"),
                    method: HttpMethod::Post,
                    headers: BTreeMap::new(),
                    body_template: json!({ "prompt": "{prompt}" }),
                    job_id_path: None,
                },
                poll: None,
                result: HttpResultSpec {
                    result_url_path: Some("output.url".to_string()),
                    result_base64_path: None,
                    output_extension: "mp4".to_string(),
                },
                timeout_ms: 10_000,
                max_response_bytes: 65_536,
                max_download_bytes,
            })),
        }
    };

    write_tool_manifest(
        &plugins_dir
            .join("adv-video-oversized")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &make_http_video_tool("adv.video.oversized", "/v1/videos/generate-oversized", 4096),
    );
    write_tool_manifest(
        &plugins_dir
            .join("adv-video-corrupt")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &make_http_video_tool("adv.video.corrupt", "/v1/videos/generate-corrupt", 65_536),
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
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let host = format!("127.0.0.1:{port}");

    // 1. Security middleware guards on POST /v1/media-jobs/video-gen.
    let valid_body = serde_json::to_string(&VideoGenStartRequest {
        project_dir: project_str.clone(),
        request: VideoGenRequest {
            tool_id: Some("adv.video.corrupt".to_string()),
            prompt: "security test".to_string(),
            reference_image_asset_id: None,
            end_frame_asset_id: None,
            aspect_ratio: None,
            duration_secs: None,
            seed: None,
            deliverable_id: None,
            track_id: None,
            timeline_start_ticks: None,
        },
        config_dir: Some(config_dir.to_string_lossy().into_owned()),
    })
    .expect("serialize body");

    let (st_unauth, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/video-gen",
        &host,
        None,
        None,
        &valid_body,
    )
    .await;
    assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);

    let (st_origin, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/video-gen",
        &host,
        Some(&token),
        Some("https://evil.example"),
        &valid_body,
    )
    .await;
    assert_eq!(st_origin, StatusCode::FORBIDDEN);

    let (st_host, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/media-jobs/video-gen",
        "evil.example:8080",
        Some(&token),
        None,
        &valid_body,
    )
    .await;
    assert_eq!(st_host, StatusCode::FORBIDDEN);

    let assets_before = list_files_in_dir(&project_dir.join(ASSETS_DIR_NAME));
    let rev_before = client
        .snapshot(&project_dir)
        .await
        .expect("initial snapshot")
        .revision;

    // 2. Synchronous pre-flight rejections: missing refs, non-image refs, bad bounds, static comp, traversal.
    let rejected_cases: Vec<(&str, VideoGenStartRequest)> = vec![
        (
            "missing reference_image_asset_id",
            VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: Some("does-not-exist".to_string()),
                    end_frame_asset_id: None,
                    aspect_ratio: None,
                    duration_secs: None,
                    seed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            },
        ),
        (
            "missing end_frame_asset_id",
            VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: None,
                    end_frame_asset_id: Some("missing-end-frame".to_string()),
                    aspect_ratio: None,
                    duration_secs: None,
                    seed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            },
        ),
        (
            "non-image reference_image_asset_id",
            VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: Some("non-image-video".to_string()),
                    end_frame_asset_id: None,
                    aspect_ratio: None,
                    duration_secs: None,
                    seed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            },
        ),
        (
            "non-image end_frame_asset_id",
            VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: None,
                    end_frame_asset_id: Some("non-image-video".to_string()),
                    aspect_ratio: None,
                    duration_secs: None,
                    seed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            },
        ),
        (
            "zero duration_secs",
            VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: None,
                    end_frame_asset_id: None,
                    aspect_ratio: None,
                    duration_secs: Some(0),
                    seed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            },
        ),
        (
            "negative duration_secs",
            VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: None,
                    end_frame_asset_id: None,
                    aspect_ratio: None,
                    duration_secs: Some(-4),
                    seed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            },
        ),
        (
            "excessive duration_secs",
            VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: None,
                    end_frame_asset_id: None,
                    aspect_ratio: None,
                    duration_secs: Some(MAX_VIDEO_GEN_DURATION_SECS + 1),
                    seed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            },
        ),
        (
            "invalid aspect_ratio",
            VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: None,
                    end_frame_asset_id: None,
                    aspect_ratio: Some("0:16".to_string()),
                    duration_secs: None,
                    seed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            },
        ),
        (
            "negative timeline_start_ticks",
            VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: None,
                    end_frame_asset_id: None,
                    aspect_ratio: None,
                    duration_secs: None,
                    seed: None,
                    deliverable_id: Some("deliv-video".to_string()),
                    track_id: Some("track-v1".to_string()),
                    timeline_start_ticks: Some(Ticks::new(-1)),
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            },
        ),
        (
            "static composition placement",
            VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: None,
                    end_frame_asset_id: None,
                    aspect_ratio: None,
                    duration_secs: None,
                    seed: None,
                    deliverable_id: Some("deliv-static".to_string()),
                    track_id: None,
                    timeline_start_ticks: Some(Ticks::ZERO),
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            },
        ),
        (
            "project_dir path traversal",
            VideoGenStartRequest {
                project_dir: "../escape-project".to_string(),
                request: VideoGenRequest {
                    tool_id: Some("adv.video.corrupt".to_string()),
                    prompt: "test".to_string(),
                    reference_image_asset_id: None,
                    end_frame_asset_id: None,
                    aspect_ratio: None,
                    duration_secs: None,
                    seed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                config_dir: None,
            },
        ),
    ];

    for (label, req) in rejected_cases {
        assert!(
            client.start_video_gen(&req).await.is_err(),
            "adversarial video_gen case `{label}` must be rejected"
        );
    }

    // 3. Async runtime rejections: oversized download and corrupt non-video bytes.
    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    for tool_id in ["adv.video.oversized", "adv.video.corrupt"] {
        let started = client
            .start_video_gen(&VideoGenStartRequest {
                project_dir: project_str.clone(),
                request: VideoGenRequest {
                    tool_id: Some(tool_id.to_string()),
                    prompt: "adversarial payload test".to_string(),
                    reference_image_asset_id: None,
                    end_frame_asset_id: None,
                    aspect_ratio: None,
                    duration_secs: None,
                    seed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            })
            .await
            .unwrap_or_else(|err| panic!("start `{tool_id}` errored: {err}"));

        let (events, saw_diff) = collect_media_job_events_until_terminal(
            &mut ws,
            &project_str,
            started.job.job_id.as_str(),
            Duration::from_secs(10),
        )
        .await;
        assert!(
            !saw_diff,
            "failed adversarial video_gen `{tool_id}` must not broadcast document Diff"
        );
        let final_state = &events.last().expect("final event").1.state;
        assert!(
            matches!(final_state, MediaJobState::Failed { reason } if !reason.trim().is_empty()),
            "adversarial video_gen `{tool_id}` must fail cleanly, got {final_state:?}"
        );
    }

    // Zero orphan files in assets/ and zero document mutation across all adversarial checks.
    assert_eq!(
        list_files_in_dir(&project_dir.join(ASSETS_DIR_NAME)),
        assets_before,
        "adversarial rejections must leave assets/ untouched"
    );
    assert_eq!(
        client
            .snapshot(&project_dir)
            .await
            .expect("final snapshot")
            .revision,
        rev_before,
        "adversarial rejections must mutate zero document state"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
    mock_handle.abort();
}

#[tokio::test]
async fn connected_mock_acp_agent_runs_video_gen_polls_status_and_renders_placed_clip_frame() {
    // Verify zonda_acp re-exports and AgentHost::video_gen signature are accessible.
    const {
        assert!(MAX_VIDEO_GEN_PROMPT_BYTES == 4096);
        assert!(MIN_VIDEO_GEN_DURATION_SECS == 1);
        assert!(MAX_VIDEO_GEN_DURATION_SECS == 60);
        assert!(MAX_VIDEO_GEN_ASPECT_RATIO_BYTES == 32);
    }
    assert_eq!(MCP_TOOL_VIDEO_GEN, "video_gen");
    let _host_method_sig: for<'a> fn(
        &'a (dyn AgentHost + 'static),
        &'a Path,
        VideoGenRequest,
        Option<TurnSnapshotContext>,
    ) -> zonda_acp::HostFuture<'a, Value> = <dyn AgentHost>::video_gen;

    let mock_acp_bin = ensure_mock_acp_binary();
    let mock_media_bin = ensure_mock_media_tool_binary();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let project_dir = seed_video_gen_project(&projects_dir.join("video-acp-e2e"));
    let project_str = project_dir.to_string_lossy().into_owned();

    let acp_video_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.sub.video-acp".to_string(),
        name: "Mock ACP Subprocess VideoGen".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Deterministic offline video_gen for ACP E2E".to_string()),
        kind: MediaToolKind::VideoGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 20_000,
        max_output_bytes: 2 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: mock_media_bin.to_string_lossy().into_owned(),
            args_template: vec![
                "--generate-mp4-video-only".to_string(),
                "--prompt".to_string(),
                "{prompt}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
                "--progress".to_string(),
                "--sleep-ms".to_string(),
                "40".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 20_000,
            max_output_bytes: 2 * 1024 * 1024,
            output_extension: Some("mp4".to_string()),
        })),
    };
    write_tool_manifest(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join("mock-sub-video-acp")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &acp_video_tool,
    );

    // 1 frame at 30fps = 23_520_000 exact ticks (guaranteed inside generated multi-frame MP4).
    let render_tick = FrameRate::FPS_30
        .ticks_per_frame()
        .expect("30fps ticks per frame")
        .as_i64();

    let script_path = tmp.path().join("video_gen_acp_script.json");
    let script = json!({
        "steps": [
            {
                "id": "start-video-gen",
                "title": "Generate AI Video Clip",
                "kind": "execute",
                "tool": MCP_TOOL_VIDEO_GEN,
                "arguments": {
                    "project_dir": "$CWD",
                    "tool_id": "mock.sub.video-acp",
                    "prompt": "editorial neon geometric opener",
                    "aspect_ratio": "16:9",
                    "duration_secs": 2,
                    "seed": 1337,
                    "deliverable_id": "deliv-video",
                    "track_id": "track-v1",
                    "timeline_start_ticks": 0
                }
            },
            {
                "id": "poll-video-gen",
                "title": "Poll Video Generation Job",
                "kind": "read",
                "tool": MCP_TOOL_MEDIA_JOB_STATUS,
                "poll_until_terminal": true,
                "arguments": {
                    "project_dir": "$CWD",
                    "job_id": "$LAST_JOB_ID"
                }
            },
            {
                "id": "render-placed-clip",
                "title": "Render Frame From Placed Video Clip",
                "kind": "read",
                "tool": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": "$CWD",
                    "deliverable_id": "deliv-video",
                    "target": { "kind": "tick", "ticks": render_tick },
                    "show_safe_zones": false
                }
            }
        ]
    });
    fs::write(
        &script_path,
        serde_json::to_string_pretty(&script).expect("serialize ACP script"),
    )
    .expect("write ACP script");

    let daemon = start_daemon_with_http_policy(
        DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir,
            config_dir: Some(config_dir.clone()),
            projects_dir: Some(projects_dir),
        },
        HttpEndpointPolicy::strict(),
    )
    .await
    .expect("start daemon for ACP video_gen");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    let thread_resp = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("thread-video-gen".to_string()),
            title: Some("Video Gen ACP E2E".to_string()),
            program: Some(mock_acp_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start_chat_thread");

    let prompt_resp = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: thread_resp.thread.id.clone(),
            prompt: "[mcp-script] Generate video, wait for completion, and render QA frame"
                .to_string(),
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
        .expect("send_chat_prompt");

    let mut agent_events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for ACP video_gen turn; events={agent_events:?}"
        );
        let msg = tokio::time::timeout(remaining, ws.next_message())
            .await
            .expect("WS timeout")
            .expect("WS closed early")
            .expect("WS decode");
        if let WsServerMessage::AgentEvent {
            project_dir: dir,
            thread_id: tid,
            turn_id: turn,
            event,
            ..
        } = msg
            && dir == project_str
            && tid == thread_resp.thread.id
            && turn == prompt_resp.turn_id
        {
            match &event {
                AgentEvent::TurnCompleted { stop_reason } => {
                    assert_eq!(*stop_reason, StopReason::EndTurn);
                    agent_events.push(event);
                    break;
                }
                AgentEvent::TurnFailed { error } => {
                    panic!("ACP video_gen turn failed: {error}");
                }
                _ => agent_events.push(event),
            }
        }
    }

    // Inspect poll step output (`video_result`) and render step output (`.zonda/cache/qa/*.png`).
    let mut poll_output: Option<Value> = None;
    let mut render_output: Option<Value> = None;
    for ev in &agent_events {
        if let AgentEvent::ToolCallUpdate(update) = ev
            && let Some(out) = &update.raw_output
        {
            if update.tool_call_id.ends_with("poll-video-gen") {
                poll_output = Some(out.clone());
            } else if update.tool_call_id.ends_with("render-placed-clip") {
                render_output = Some(out.clone());
            }
        }
    }

    let poll_out = poll_output.expect("expected ToolCallUpdate raw_output for poll-video-gen");
    let poll_sc = &poll_out["structuredContent"];
    assert_eq!(
        poll_sc["job"]["state"]["state"].as_str(),
        Some("succeeded"),
        "polled media_job_status must reach succeeded: {poll_sc}"
    );
    let vr = &poll_sc["video_result"];
    assert!(
        vr["asset_id"].as_str().is_some_and(|s| !s.is_empty()),
        "video_result must include asset_id: {poll_sc}"
    );
    assert!(
        vr["duration_ticks"].as_i64().is_some_and(|d| d > 0),
        "video_result must include positive exact duration_ticks: {poll_sc}"
    );
    assert!(
        vr["width"].as_u64().is_some_and(|w| w > 0),
        "video_result must include positive width: {poll_sc}"
    );
    assert!(
        vr["height"].as_u64().is_some_and(|h| h > 0),
        "video_result must include positive height: {poll_sc}"
    );
    assert!(
        vr["clip_id"].as_str().is_some_and(|c| !c.is_empty()),
        "video_result must include placed clip_id: {poll_sc}"
    );

    let render_out =
        render_output.expect("expected ToolCallUpdate raw_output for render-placed-clip");
    let render_entry = &render_out["renders"][0];
    let rel_qa_path = render_entry["relative_path"]
        .as_str()
        .expect("render_frame must return relative_path");
    assert!(
        rel_qa_path.starts_with(".zonda/cache/qa/"),
        "render_frame output must be written under .zonda/cache/qa/, got `{rel_qa_path}`"
    );
    let qa_png_path = project_dir.join(rel_qa_path);
    assert!(
        qa_png_path.is_file(),
        "rendered QA PNG must exist at {}",
        qa_png_path.display()
    );
    let png_bytes = fs::read(&qa_png_path).expect("read rendered QA PNG");
    assert!(
        png_bytes.len() > 8 && &png_bytes[..8] == b"\x89PNG\r\n\x1a\n",
        "rendered QA file must be a valid non-empty PNG"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

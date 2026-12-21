//! Frozen acceptance tests for Issue #114 (`zondad` MCP media, Whisper, and export tools):
//! - `media_status`, `import_media`, `relink_media`, `consolidate_media`, `run_media_tool`
//!   (`list_media`, `verify_media`, `probe_media`) and `transcribe_media` over `/v1/mcp`.
//! - Non-destructive Smart Media invariants: source SHA-256 unchanged, project copies are regular
//!   non-symlink/non-hardlink files, path references can be relinked/consolidated.
//! - Direct-argv Whisper transcription via a project-local mock Whisper media tool manifest and
//!   also via `run_media_tool(tool_name="transcribe_media")`.
//! - Path traversal, relative paths, and symlink sources are rejected on media tools.
//! - `export_start`/`export_status`/`export_cancel` track Export Jobs in `<project>/exports/`,
//!   reject output-name traversal, and emit WS Diff + ExportJobEvent messages.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    MCP_TOOL_CONSOLIDATE_MEDIA, MCP_TOOL_EXPORT_CANCEL, MCP_TOOL_EXPORT_START,
    MCP_TOOL_EXPORT_STATUS, MCP_TOOL_IMPORT_MEDIA, MCP_TOOL_MEDIA_STATUS, MCP_TOOL_RELINK_MEDIA,
    MCP_TOOL_RELOAD_PLUGINS, MCP_TOOL_RUN_MEDIA_TOOL, MCP_TOOL_TRANSCRIBE_MEDIA,
};
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat,
    MediaKind, MediaStorage, Page, SmartMedia, Timeline, init_project_in_dir, load_project_dir,
    load_transcript_asset, save_project_dir, sha256_file,
};
use zonda_media::{ExportJobState, ImportOptions, smart_media_import};
use zonda_plugin::{
    BUILTIN_WHISPER_TOOL_ID, MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolKind, MediaToolManifest,
    MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME,
};
use zonda_proto::DocumentDiff;
use zonda_time::{FrameRate, Ticks};
use zondad::{
    DaemonClient, DaemonConfig, ExportJobRecord, WsEventStream, WsServerMessage, start_daemon,
};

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

fn fixture_av_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("p5_av_sample.mp4")
}

fn ensure_workspace_bin(package: &str, bin_name: &str) -> PathBuf {
    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_string()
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
    let candidate = target_profile.join(&exe_name);
    if candidate.is_file() {
        return candidate;
    }
    let mut cmd = ProcessCommand::new("cargo");
    cmd.args(["build", "--package", package, "--bin", bin_name])
        .current_dir(repo_root());
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build workspace binary");
    assert!(
        out.status.success(),
        "building {bin_name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        candidate.is_file(),
        "expected built binary at {}",
        candidate.display()
    );
    candidate
}

fn ensure_mock_whisper_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = zonda_plugin::find_mock_whisper_binary() {
            return found;
        }
        ensure_workspace_bin("zonda-plugin", "zonda-mock-whisper")
    })
    .clone()
}

static NEXT_MCP_ID: AtomicU64 = AtomicU64::new(1);

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got:\n{response}"));
    (status, head.to_string(), body.to_string())
}

fn post_mcp_json(port: u16, token: &str, payload: &Value) -> (u16, Value) {
    let body = serde_json::to_string(payload).expect("serialize MCP payload");
    let raw = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _head, response_body) = send_raw_http(port, &raw);
    let parsed: Value = serde_json::from_str(&response_body).unwrap_or_else(|err| {
        panic!("expected JSON MCP response (status {status}): {err}\nbody: {response_body}")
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

fn mcp_ok(port: u16, token: &str, name: &str, arguments: Value) -> Value {
    let response = mcp_call(port, token, name, arguments);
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

fn value_contains_string(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(s) => s.contains(needle),
        Value::Array(arr) => arr.iter().any(|v| value_contains_string(v, needle)),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| k.contains(needle) || value_contains_string(v, needle)),
        _ => false,
    }
}

fn find_key_recursive<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            if let Some(found) = map.get(key) {
                return Some(found);
            }
            map.values().find_map(|v| find_key_recursive(v, key))
        }
        Value::Array(arr) => arr.iter().find_map(|v| find_key_recursive(v, key)),
        _ => None,
    }
}

fn extract_revision(payload: &Value) -> u64 {
    payload
        .get("revision")
        .and_then(Value::as_u64)
        .or_else(|| {
            payload
                .get("diff")
                .and_then(|d| d.get("revision"))
                .and_then(Value::as_u64)
        })
        .or_else(|| {
            payload
                .get("base_revision")
                .and_then(Value::as_u64)
                .map(|r| r + 1)
        })
        .unwrap_or_else(|| panic!("payload missing revision field: {payload}"))
}

fn extract_diff(payload: &Value) -> DocumentDiff {
    let raw = if let Some(diff) = payload.get("diff") {
        diff.clone()
    } else if payload.get("ops").is_some() {
        payload.clone()
    } else if let Some(diff) = payload.get("document_diff") {
        diff.clone()
    } else {
        panic!("payload missing DocumentDiff: {payload}");
    };
    let diff: DocumentDiff = serde_json::from_value(raw)
        .unwrap_or_else(|err| panic!("invalid DocumentDiff in payload: {err}\n{payload}"));
    diff.validate().expect("MCP DocumentDiff must validate");
    diff
}

fn assert_mutation_result(payload: &Value, expected_revision: u64) -> DocumentDiff {
    assert_eq!(
        extract_revision(payload),
        expected_revision,
        "unexpected revision in payload: {payload}"
    );
    let diff = extract_diff(payload);
    assert_eq!(diff.revision, expected_revision);
    assert!(!diff.ops.is_empty());
    diff
}

async fn wait_for_ws_diff(
    ws: &mut WsEventStream,
    project_dir: &str,
    expected_revision: u64,
) -> DocumentDiff {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(8), ws.next_message())
            .await
            .expect("timed out waiting for WS Diff")
            .expect("WS closed before Diff")
            .expect("WS decode");
        if let WsServerMessage::Diff {
            project_dir: diff_project,
            revision,
            diff,
            ..
        } = msg
            && diff_project == project_dir
            && revision == expected_revision
        {
            diff.validate().expect("WS Diff must validate");
            return diff;
        }
    }
}

async fn collect_export_job_events_until_terminal(
    ws: &mut WsEventStream,
    expected_project: &str,
    expected_job_id: &str,
    timeout: Duration,
) -> Vec<(u64, ExportJobRecord)> {
    let mut collected: Vec<(u64, ExportJobRecord)> = Vec::new();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!(
                "timed out waiting for terminal ExportJobEvent for {expected_job_id}; got {:?}",
                collected
                    .iter()
                    .map(|(s, j)| (*s, j.progress.state))
                    .collect::<Vec<_>>()
            );
        }
        let msg = tokio::time::timeout(remaining, ws.next_message())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "timed out waiting for ExportJobEvent for {expected_job_id}; got {:?}",
                    collected
                        .iter()
                        .map(|(s, j)| (*s, j.progress.state))
                        .collect::<Vec<_>>()
                )
            })
            .expect("WS closed before ExportJobEvent")
            .expect("WS decode");
        if let WsServerMessage::ExportJobEvent {
            project_dir,
            sequence,
            job,
        } = msg
            && job.job_id == expected_job_id
        {
            assert_eq!(project_dir, expected_project);
            assert_eq!(job.project_dir, expected_project);
            if let Some((last_seq, _)) = collected.last() {
                assert!(sequence > *last_seq);
            }
            let terminal = job.progress.is_terminal();
            collected.push((sequence, job));
            if terminal {
                return collected;
            }
        }
    }
}

fn write_tool_manifest(path: &Path, manifest: &MediaToolManifest) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir tool manifest parent");
    }
    fs::write(
        path,
        serde_json::to_string_pretty(manifest).expect("serialize manifest"),
    )
    .expect("write tool manifest");
}

fn seed_media_project(tmp: &TempDir, source_video: &Path) -> (PathBuf, PathBuf) {
    let project_dir = tmp.path().join("media-project");
    let (canonical_dir, mut project) = init_project_in_dir(
        &project_dir,
        "MCP Media Export Studio",
        "2026-12-19T10:00:00Z",
    )
    .expect("init project");

    let av_media = smart_media_import(
        &canonical_dir,
        source_video,
        "media-av",
        ImportOptions::default(),
    )
    .expect("seed media-av");
    project.media.insert("media-av".to_string(), av_media);

    let relocated = tmp.path().join("external").join("relocated.mp4");
    if let Some(parent) = relocated.parent() {
        fs::create_dir_all(parent).expect("mkdir external");
    }
    fs::copy(source_video, &relocated).expect("copy relocated source");
    let relocated_canon = fs::canonicalize(&relocated).expect("canonicalize relocated");
    let relocated_sha = sha256_file(&relocated_canon).expect("sha relocated");
    let relocated_size = fs::metadata(&relocated_canon)
        .expect("meta relocated")
        .len();
    let missing_original = tmp.path().join("external").join("missing-original.mp4");
    project.media.insert(
        "media-path".to_string(),
        SmartMedia {
            id: "media-path".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: missing_original.to_string_lossy().into_owned(),
            sha256: relocated_sha,
            size_bytes: relocated_size,
            width: 128,
            height: 96,
            duration: Some(Ticks::from_seconds(1).expect("1s")),
        },
    );

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Tiny Export Still".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(24, 64, 128, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Transcription Timeline".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(8, 10, 14, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(2).expect("2s"),
                    tracks: Vec::new(),
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Tiny PNG".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded media project");

    let mock_whisper = ensure_mock_whisper_binary();
    write_tool_manifest(
        &canonical_dir
            .join(PLUGINS_DIR_NAME)
            .join("whisper-mock")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: BUILTIN_WHISPER_TOOL_ID.to_string(),
            name: "Mock Whisper STT".to_string(),
            version: "0.1.0".to_string(),
            description: Some("Deterministic mock Whisper tool".to_string()),
            kind: MediaToolKind::Transcribe,
            binary: mock_whisper.to_string_lossy().into_owned(),
            args_template: vec![
                "--audio".to_string(),
                "{audio_path}".to_string(),
                "--language".to_string(),
                "{language}".to_string(),
            ],
            timeout_ms: 10_000,
            max_output_bytes: 1024 * 1024,
            output_format: MediaToolOutputFormat::WhisperJson,
            default_model_path: None,
            backend: None,
        },
    );
    (canonical_dir, relocated)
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
        "project asset `{}` must not be a hardlink",
        path.display()
    );
}

#[cfg(unix)]
fn assert_export_result_tolerant(job: &ExportJobRecord, project_dir: &Path) {
    match job.progress.state {
        ExportJobState::Completed => {
            assert!(
                !job.output_paths.is_empty(),
                "completed export job must report output_paths"
            );
            let exports_dir = fs::canonicalize(project_dir.join(EXPORTS_DIR_NAME))
                .expect("canonicalize exports dir");
            for output in &job.output_paths {
                let canonical = fs::canonicalize(output)
                    .unwrap_or_else(|err| panic!("canonicalize export output `{output}`: {err}"));
                assert!(
                    canonical.starts_with(&exports_dir),
                    "export output `{output}` escaped <project>/exports/"
                );
            }
        }
        ExportJobState::Failed | ExportJobState::Cancelled => {
            // GPU availability differs across CI/local environments; tracking must remain sound.
        }
        ExportJobState::Queued | ExportJobState::Running => {
            panic!(
                "terminal export event must not remain {:?}",
                job.progress.state
            );
        }
    }
}

#[tokio::test]
async fn mcp_media_whisper_import_relink_consolidate_and_export_jobs_enforce_adr0002_adr0003() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    let source_dir = tmp.path().join("sources");
    fs::create_dir_all(&source_dir).expect("mkdir sources");
    let source_img = source_dir.join("source_quad.png");
    fs::copy(fixture_quad_png(), &source_img).expect("copy source image");
    let source_img_optional = source_dir.join("optional_quad.png");
    fs::copy(fixture_quad_png(), &source_img_optional).expect("copy optional source image");
    let source_video = source_dir.join("interview.mp4");
    fs::copy(fixture_av_mp4(), &source_video).expect("copy source video");

    let img_sha_before = sha256_file(&source_img).expect("image sha before");
    let img_bytes_before = fs::read(&source_img).expect("image bytes before");
    let opt_img_bytes_before = fs::read(&source_img_optional).expect("optional image bytes");
    let video_sha_before = sha256_file(&source_video).expect("video sha before");

    let (canonical_project, relocated_video) = seed_media_project(&tmp, &source_video);
    let project_str = canonical_project.to_string_lossy().into_owned();
    let relocated_video_str = relocated_video.to_string_lossy().into_owned();
    let relocated_sha_before = sha256_file(&relocated_video).expect("relocated sha before");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let mut ws = client
        .connect_ws(Some(&canonical_project))
        .await
        .expect("connect ws");
    let hello = ws.next_message().await.expect("hello").expect("decode");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    // Reload plugins so the project-local mock Whisper tool manifest is discovered.
    let reloaded = mcp_ok(
        port,
        &token,
        MCP_TOOL_RELOAD_PLUGINS,
        json!({ "project_dir": project_str }),
    );
    assert!(value_contains_string(&reloaded, BUILTIN_WHISPER_TOOL_ID));

    // 1. media_status reports the missing PathReference record.
    let status = mcp_ok(
        port,
        &token,
        MCP_TOOL_MEDIA_STATUS,
        json!({ "project_dir": project_str }),
    );
    assert_eq!(status["total_media"].as_u64(), Some(2));
    let missing = status["missing_media"]
        .as_array()
        .unwrap_or_else(|| panic!("media_status missing missing_media array: {status}"));
    assert_eq!(missing.len(), 1);
    assert!(value_contains_string(&missing[0], "media-path"));

    // 2. import_media with explicit media_id and optional media_id; non-destructive copy.
    let imported = mcp_ok(
        port,
        &token,
        MCP_TOOL_IMPORT_MEDIA,
        json!({
            "project_dir": project_str,
            "source_path": source_img.to_string_lossy(),
            "media_id": "media-imported"
        }),
    );
    assert_mutation_result(&imported, 1);
    wait_for_ws_diff(&mut ws, &project_str, 1).await;
    let media_obj = imported
        .get("media")
        .cloned()
        .or_else(|| find_key_recursive(&imported, "media").cloned())
        .unwrap_or_else(|| panic!("import_media missing media object: {imported}"));
    assert_eq!(media_obj["id"], "media-imported");
    assert_eq!(media_obj["kind"], "image");
    assert_eq!(media_obj["sha256"], img_sha_before.clone());
    let asset_rel = media_obj["asset_path"].as_str().expect("asset_path string");
    assert!(asset_rel.starts_with("assets/"));
    let asset_path = canonical_project.join(asset_rel);
    assert!(asset_path.is_file());
    #[cfg(unix)]
    assert_regular_non_link_file(&asset_path);
    assert_eq!(sha256_file(&asset_path).expect("asset sha"), img_sha_before);
    assert_eq!(
        fs::read(&source_img).expect("source bytes after import"),
        img_bytes_before
    );

    let imported_optional = mcp_ok(
        port,
        &token,
        MCP_TOOL_IMPORT_MEDIA,
        json!({
            "project_dir": project_str,
            "source_path": source_img_optional.to_string_lossy()
        }),
    );
    assert_mutation_result(&imported_optional, 2);
    wait_for_ws_diff(&mut ws, &project_str, 2).await;
    let optional_media = imported_optional
        .get("media")
        .cloned()
        .or_else(|| find_key_recursive(&imported_optional, "media").cloned())
        .unwrap_or_else(|| panic!("optional import missing media object: {imported_optional}"));
    let optional_id = optional_media["id"]
        .as_str()
        .expect("derived media id string");
    assert!(!optional_id.is_empty() && optional_id != "media-imported");
    assert_eq!(
        fs::read(&source_img_optional).expect("optional source bytes"),
        opt_img_bytes_before
    );

    // 3. run_media_tool list/verify/probe existing MCP actions.
    let list = mcp_ok(
        port,
        &token,
        MCP_TOOL_RUN_MEDIA_TOOL,
        json!({ "project_dir": project_str, "tool_name": "list_media", "args": {} }),
    );
    assert!(value_contains_string(&list, "media-imported"));
    let verify = mcp_ok(
        port,
        &token,
        MCP_TOOL_RUN_MEDIA_TOOL,
        json!({
            "project_dir": project_str,
            "tool_name": "verify_media",
            "args": { "media_id": "media-imported" }
        }),
    );
    assert_eq!(verify["verified"].as_bool(), Some(true));
    let probe = mcp_ok(
        port,
        &token,
        MCP_TOOL_RUN_MEDIA_TOOL,
        json!({
            "project_dir": project_str,
            "tool_name": "probe_media",
            "args": { "media_id": "media-imported" }
        }),
    );
    assert!(value_contains_string(&probe, "media-imported"));

    // 4. relink_media resolves the missing PathReference candidate without mutating source.
    let relinked = mcp_ok(
        port,
        &token,
        MCP_TOOL_RELINK_MEDIA,
        json!({
            "project_dir": project_str,
            "media_id": "media-path",
            "new_source_path": relocated_video_str
        }),
    );
    assert_mutation_result(&relinked, 3);
    wait_for_ws_diff(&mut ws, &project_str, 3).await;
    let (_, project) = load_project_dir(&canonical_project).expect("load after relink");
    let relinked_media = project.media.get("media-path").expect("media-path present");
    assert_eq!(relinked_media.storage, MediaStorage::PathReference);
    let status_after_relink = mcp_ok(
        port,
        &token,
        MCP_TOOL_MEDIA_STATUS,
        json!({ "project_dir": project_str }),
    );
    assert_eq!(
        status_after_relink["missing_media"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );
    assert_eq!(
        sha256_file(&relocated_video).expect("relocated sha after relink"),
        relocated_sha_before
    );

    // 5. consolidate_media copies the path-reference asset into <project>/assets/.
    let consolidated = mcp_ok(
        port,
        &token,
        MCP_TOOL_CONSOLIDATE_MEDIA,
        json!({ "project_dir": project_str, "media_id": "media-path" }),
    );
    assert_mutation_result(&consolidated, 4);
    wait_for_ws_diff(&mut ws, &project_str, 4).await;
    assert!(value_contains_string(&consolidated, "media-path"));
    let (_, project) = load_project_dir(&canonical_project).expect("load after consolidate");
    let consolidated_media = project.media.get("media-path").expect("media-path present");
    assert!(
        matches!(
            consolidated_media.storage,
            MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
        ),
        "consolidated media must live inside project assets: {consolidated_media:?}"
    );
    assert!(consolidated_media.asset_path.starts_with("assets/"));
    let co_asset = canonical_project.join(&consolidated_media.asset_path);
    assert!(co_asset.is_file());
    #[cfg(unix)]
    assert_regular_non_link_file(&co_asset);
    assert_eq!(
        sha256_file(&co_asset).expect("consolidated asset sha"),
        relocated_sha_before
    );
    assert_eq!(
        sha256_file(&relocated_video).expect("relocated source sha after consolidate"),
        relocated_sha_before
    );

    // 6. transcribe_media direct MCP tool + run_media_tool(tool_name="transcribe_media").
    let transcribed = mcp_ok(
        port,
        &token,
        MCP_TOOL_TRANSCRIBE_MEDIA,
        json!({
            "project_dir": project_str,
            "composition_id": "comp-timed",
            "media_id": "media-av",
            "language": "en",
            "tool_id": BUILTIN_WHISPER_TOOL_ID
        }),
    );
    assert_mutation_result(&transcribed, 5);
    wait_for_ws_diff(&mut ws, &project_str, 5).await;
    assert!(
        value_contains_string(&transcribed, "transcript")
            || value_contains_string(&transcribed, "captions")
    );
    let (_, project) = load_project_dir(&canonical_project).expect("load after transcribe en");
    let en_asset = project
        .transcripts
        .values()
        .find(|asset| asset.language == "en")
        .unwrap_or_else(|| {
            panic!(
                "expected English transcript asset: {:?}",
                project.transcripts
            )
        });
    let en_doc = load_transcript_asset(&canonical_project, &en_asset.asset_path)
        .expect("load English transcript");
    assert!(!en_doc.words.is_empty());
    let CompositionKind::Timed { timeline } = &project.compositions["comp-timed"].body else {
        panic!("expected timed composition");
    };
    assert!(
        timeline
            .tracks
            .iter()
            .any(|track| track_kind_is_caption(track) && !track.clips.is_empty()),
        "transcription must add a caption track with word-timed clips"
    );

    let via_media_tool = mcp_ok(
        port,
        &token,
        MCP_TOOL_RUN_MEDIA_TOOL,
        json!({
            "project_dir": project_str,
            "tool_name": "transcribe_media",
            "args": {
                "composition_id": "comp-timed",
                "media_id": "media-av",
                "language": "es",
                "tool_id": BUILTIN_WHISPER_TOOL_ID
            }
        }),
    );
    assert_mutation_result(&via_media_tool, 6);
    wait_for_ws_diff(&mut ws, &project_str, 6).await;
    let (_, project) = load_project_dir(&canonical_project).expect("load after transcribe es");
    assert!(project.transcripts.len() >= 2);
    assert!(
        project
            .transcripts
            .values()
            .any(|asset| asset.language == "es")
    );
    assert_eq!(
        sha256_file(&source_video).expect("source video sha after transcribe"),
        video_sha_before
    );
    assert_eq!(
        sha256_file(&source_img).expect("source image sha after media ops"),
        img_sha_before
    );

    // 7. Adversarial path traversal, relative paths, and symlinks are rejected.
    #[cfg(unix)]
    let symlink_img = {
        let link = source_dir.join("link_quad.png");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&source_img, &link).expect("create symlink image");
        link
    };
    #[cfg(unix)]
    let symlink_video = {
        let link = source_dir.join("link_video.mp4");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&source_video, &link).expect("create symlink video");
        link
    };
    let traversal_img = format!("{}/../outside.png", source_dir.to_string_lossy());
    let traversal_video = format!("{}/../outside.mp4", source_dir.to_string_lossy());

    for bad_source in [json!("relative.png"), json!(traversal_img.as_str())] {
        assert_mcp_rejected(
            port,
            &token,
            MCP_TOOL_IMPORT_MEDIA,
            json!({ "project_dir": project_str, "source_path": bad_source }),
            "relative/traversal import source_path",
        );
    }
    #[cfg(unix)]
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_IMPORT_MEDIA,
        json!({
            "project_dir": project_str,
            "source_path": symlink_img.to_string_lossy()
        }),
        "symlink import source_path",
    );

    for bad_path in [json!("relative.mp4"), json!(traversal_video.as_str())] {
        assert_mcp_rejected(
            port,
            &token,
            MCP_TOOL_RELINK_MEDIA,
            json!({
                "project_dir": project_str,
                "media_id": "media-path",
                "new_source_path": bad_path
            }),
            "relative/traversal relink path",
        );
    }
    #[cfg(unix)]
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_RELINK_MEDIA,
        json!({
            "project_dir": project_str,
            "media_id": "media-path",
            "new_source_path": symlink_video.to_string_lossy()
        }),
        "symlink relink path",
    );

    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_CONSOLIDATE_MEDIA,
        json!({ "project_dir": project_str, "media_id": "../escape" }),
        "traversal consolidate media_id",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_CONSOLIDATE_MEDIA,
        json!({ "project_dir": "../outside", "media_id": "media-path" }),
        "traversal consolidate project_dir",
    );

    for bad_source in [json!("relative.mp4"), json!(traversal_video.as_str())] {
        assert_mcp_rejected(
            port,
            &token,
            MCP_TOOL_TRANSCRIBE_MEDIA,
            json!({
                "project_dir": project_str,
                "composition_id": "comp-timed",
                "source_path": bad_source,
                "language": "en"
            }),
            "relative/traversal transcribe source_path",
        );
    }
    #[cfg(unix)]
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_TRANSCRIBE_MEDIA,
        json!({
            "project_dir": project_str,
            "composition_id": "comp-timed",
            "source_path": symlink_video.to_string_lossy(),
            "language": "en"
        }),
        "symlink transcribe source_path",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_TRANSCRIBE_MEDIA,
        json!({
            "project_dir": project_str,
            "composition_id": "comp-timed",
            "media_id": "media-av",
            "language": "en",
            "model_path": "../model.bin"
        }),
        "traversal transcribe model_path",
    );
    assert_eq!(
        client
            .snapshot(&canonical_project)
            .await
            .expect("snapshot")
            .revision,
        6,
        "rejected media/tool requests must not mutate project state"
    );

    // 8. Export jobs: start, status (single + list), cancel, traversal rejection, WS events.
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_EXPORT_START,
        json!({
            "project_dir": project_str,
            "deliverable_id": "deliv-static",
            "format": "png",
            "output_name": "../escape"
        }),
        "traversal export output_name",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_EXPORT_START,
        json!({
            "project_dir": project_str,
            "deliverable_id": "missing-deliverable"
        }),
        "unknown export deliverable",
    );

    let export_started = mcp_ok(
        port,
        &token,
        MCP_TOOL_EXPORT_START,
        json!({
            "project_dir": project_str,
            "deliverable_id": "deliv-static",
            "format": "png",
            "output_name": "mcp-export.png"
        }),
    );
    let export_job = export_started
        .get("job")
        .cloned()
        .unwrap_or_else(|| export_started.clone());
    let job_id = find_key_recursive(&export_job, "job_id")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("export_start missing job_id: {export_started}"))
        .to_string();
    assert!(value_contains_string(&export_job, "deliv-static"));

    let event_history = collect_export_job_events_until_terminal(
        &mut ws,
        &project_str,
        &job_id,
        Duration::from_secs(25),
    )
    .await;
    let final_job = event_history
        .last()
        .map(|(_, job)| job.clone())
        .expect("terminal export job event");
    #[cfg(unix)]
    assert_export_result_tolerant(&final_job, &canonical_project);

    let status_single = mcp_ok(
        port,
        &token,
        MCP_TOOL_EXPORT_STATUS,
        json!({ "project_dir": project_str, "job_id": job_id }),
    );
    assert!(value_contains_string(&status_single, &job_id));
    let status_all = mcp_ok(
        port,
        &token,
        MCP_TOOL_EXPORT_STATUS,
        json!({ "project_dir": project_str }),
    );
    assert!(value_contains_string(&status_all, &job_id));
    assert!(
        status_all.get("jobs").is_some()
            || find_key_recursive(&status_all, "jobs").is_some()
            || status_all.is_array(),
        "export_status without job_id must list all tracked jobs: {status_all}"
    );

    let cancel_known = mcp_ok(
        port,
        &token,
        MCP_TOOL_EXPORT_CANCEL,
        json!({ "project_dir": project_str, "job_id": job_id }),
    );
    assert!(value_contains_string(&cancel_known, &job_id));
    assert!(
        find_key_recursive(&cancel_known, "cancelled").is_some()
            || find_key_recursive(&cancel_known, "job").is_some(),
        "export_cancel response must include cancelled/job fields: {cancel_known}"
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_EXPORT_CANCEL,
        json!({ "project_dir": project_str, "job_id": "job-does-not-exist" }),
        "unknown export job cancellation",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_EXPORT_STATUS,
        json!({ "project_dir": project_str, "job_id": "job-does-not-exist" }),
        "unknown export job status",
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

fn track_kind_is_caption(track: &zonda_doc::Track) -> bool {
    matches!(track.kind, zonda_doc::TrackKind::Caption)
}

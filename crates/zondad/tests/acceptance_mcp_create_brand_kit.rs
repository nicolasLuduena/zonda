//! Frozen acceptance tests for Issue #117 (`AI7: Agent-native Brand Kit authoring`):
//! - `tools/list` advertises `create_brand_kit` with strict schema (`additionalProperties: false`),
//!   required fields `["id", "name", "version", "palette"]`, and guidance pointing to
//!   `apply_brand_kit` and `list_plugins` without auto-applying.
//! - Happy path creates a validated project-local Brand Kit manifest atomically under
//!   `<project>/plugins/<pack-dir>/brand-kit.json`, supports both hex (`#RRGGBB` / `#RRGGBBAA`)
//!   and RGBA object palette tokens, typography, font_sizes, voice_notes, and project-local
//!   `logo_path`, reloads plugin discovery (`GET /v1/plugins` + MCP `list_plugins`), does NOT
//!   auto-apply, and integrates with `apply_brand_kit` + `undo`.
//! - Overwrite semantics (`overwrite` default `false` and explicit `false` reject without mutating
//!   disk; `overwrite: true` atomically updates the same deterministic manifest path while
//!   preserving unrelated packs, built-ins, and global plugins).
//! - Invalid inputs are rejected cleanly with zero partial/temp files and zero stale cache entries.
//! - Adversarial filesystem security (bad/missing/symlink/non-project `project_dir`, symlinked
//!   `plugins/`, symlinked `<pack-dir>`, symlinked `brand-kit.json`, symlinked `logo_path` file
//!   and directory), ADR-0002 HTTP security (`Host`/`Origin`/bearer token), and cross-project
//!   discovery + session-token scoping are enforced.
//! - End-to-end ACP mock chat session (`zonda-mock-acp --script`) creates, lists, and applies a
//!   project-local Brand Kit omitting `project_dir` via its session-scoped token.

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, MCP_TOOL_APPLY_BRAND_KIT, MCP_TOOL_CREATE_BRAND_KIT,
    MCP_TOOL_LIST_PLUGINS, MCP_TOOL_UNDO, StopReason, find_mock_acp_binary,
};
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Layer, LayerKind, Page, TextAlignment, TextStyle,
    Transform2D, VariableId, VariableValue, init_project_in_dir, load_project_dir,
    save_project_dir,
};
use zonda_plugin::{
    BRAND_KIT_EXT_NAMESPACE, BRAND_KIT_LOGO_VARIABLE_ID, BRAND_KIT_MANIFEST_FILE_NAME,
    BRAND_KIT_VOICE_NOTES_VARIABLE_ID, BUILTIN_BRAND_KIT_STUDIO_ID, BrandKitManifest,
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, MAX_BRAND_KIT_COLORS, MAX_BRAND_VOICE_NOTES_BYTES,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginSource, read_applied_brand_kit,
};
use zonda_proto::{DiffKind, DocumentDiff};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, WsEventStream,
    WsServerMessage, start_daemon,
};

static NEXT_MCP_ID: AtomicU64 = AtomicU64::new(1);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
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

fn assert_mcp_tool_error(port: u16, token: &str, name: &str, arguments: Value, what: &str) {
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
    let rejected = status >= 400
        || response.get("error").is_some()
        || response
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(Value::as_bool)
            == Some(true);
    assert!(
        rejected,
        "{what} must be rejected by MCP tool `{name}`, got HTTP {status}: {response}"
    );
}

fn seed_studio_project(root: &Path, title: &str) -> PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(root, title, "2026-12-19T12:00:00Z").expect("init project");
    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Hero Card".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(16, 20, 32, 255),
                    layers: vec![Layer {
                        id: "layer-title".to_string(),
                        name: "Headline".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D::identity(),
                        content: LayerKind::Text {
                            text: "Brand Preview".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 48.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(800.0),
                            },
                        },
                    }],
                }],
            },
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    canonical_dir
}

fn seed_project_logo(project_dir: &Path, rel_path: &str) -> PathBuf {
    let dest = project_dir.join(rel_path);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).expect("create logo parent dir");
    }
    fs::copy(fixture_quad_path(), &dest).expect("copy fixture PNG as project logo");
    dest
}

fn collect_all_paths_under(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                out.push(path.clone());
                if fs::symlink_metadata(&path)
                    .map(|m| m.file_type().is_dir())
                    .unwrap_or(false)
                {
                    walk(&path, out);
                }
            }
        }
    }
    let mut paths = Vec::new();
    if root.exists() {
        walk(root, &mut paths);
    }
    paths
}

fn extract_diff(payload: &Value) -> DocumentDiff {
    let raw = if let Some(diff) = payload.get("diff") {
        diff.clone()
    } else if payload.get("ops").is_some() {
        payload.clone()
    } else {
        panic!("payload missing DocumentDiff: {payload}");
    };
    let diff: DocumentDiff = serde_json::from_value(raw)
        .unwrap_or_else(|err| panic!("invalid DocumentDiff: {err}\n{payload}"));
    diff.validate().expect("DocumentDiff must validate");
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

async fn wait_for_chat_turn(
    ws: &mut WsEventStream,
    project_dir: &str,
    thread_id: &str,
    turn_id: &str,
) -> (Vec<AgentEvent>, bool) {
    let mut events = Vec::new();
    let mut saw_diff = false;
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(20), ws.next_message())
            .await
            .expect("timed out waiting for chat turn completion")
            .expect("WS closed before turn completed")
            .expect("WS decode");
        match msg {
            WsServerMessage::Diff {
                project_dir: dir, ..
            } if dir == project_dir => {
                saw_diff = true;
            }
            WsServerMessage::AgentEvent {
                project_dir: dir,
                thread_id: tid,
                turn_id: turn,
                event,
                ..
            } if dir == project_dir && tid == thread_id && turn == turn_id => {
                let done = matches!(
                    event,
                    AgentEvent::TurnCompleted { .. } | AgentEvent::TurnFailed { .. }
                );
                events.push(event);
                if done {
                    return (events, saw_diff);
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn mcp_tools_list_advertises_create_brand_kit_with_strict_schema_and_guidance() {
    let tmp = TempDir::new().expect("tempdir");
    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();

    let (status, resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list",
            "params": {}
        }),
    );
    assert_eq!(status, 200);
    let tools = resp["result"]["tools"]
        .as_array()
        .expect("tools/list result.tools array");
    let desc = tools
        .iter()
        .find(|t| t.get("name").and_then(Value::as_str) == Some(MCP_TOOL_CREATE_BRAND_KIT))
        .unwrap_or_else(|| panic!("tools/list missing `{MCP_TOOL_CREATE_BRAND_KIT}`: {resp}"));

    let description = desc["description"]
        .as_str()
        .expect("create_brand_kit description string");
    assert!(!description.trim().is_empty());
    assert!(
        description.contains(MCP_TOOL_APPLY_BRAND_KIT),
        "description must tell agent about `{MCP_TOOL_APPLY_BRAND_KIT}`: {description}"
    );
    assert!(
        description.contains(MCP_TOOL_LIST_PLUGINS),
        "description must tell agent about `{MCP_TOOL_LIST_PLUGINS}`: {description}"
    );
    let lower = description.to_ascii_lowercase();
    assert!(
        lower.contains("not automatically")
            || lower.contains("does not apply")
            || lower.contains("doesn't apply")
            || lower.contains("not apply")
            || lower.contains("not auto-apply"),
        "description must state it does not automatically apply: {description}"
    );

    let schema = &desc["inputSchema"];
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], Value::Bool(false));

    let required: BTreeSet<&str> = schema["required"]
        .as_array()
        .expect("required array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let expected_required: BTreeSet<&str> = ["id", "name", "version", "palette"]
        .into_iter()
        .collect();
    assert_eq!(required, expected_required);

    let props = schema["properties"].as_object().expect("properties object");
    for prop in [
        "project_dir",
        "id",
        "name",
        "version",
        "description",
        "palette",
        "typography",
        "font_sizes",
        "logo_path",
        "voice_notes",
        "overwrite",
    ] {
        assert!(
            props.contains_key(prop),
            "create_brand_kit schema missing property `{prop}`: {schema}"
        );
    }

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn create_brand_kit_happy_path_does_not_auto_apply_reloads_plugins_and_applies_with_undo() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");

    let project_a = seed_studio_project(&projects_dir.join("project-a"), "Brand Studio A");
    let project_b = seed_studio_project(&projects_dir.join("project-b"), "Brand Studio B");
    seed_project_logo(&project_a, "assets/brand-logo.png");
    let project_a_str = project_a.to_string_lossy().into_owned();
    let project_b_str = project_b.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // Prime plugin cache for Project A before creating the kit to confirm cache invalidation/reload.
    let before_plugins = client
        .list_plugins(Some(&project_a), Some(&config_dir))
        .await
        .expect("list plugins before create");
    assert!(
        before_plugins
            .brand_kits
            .iter()
            .all(|k| k.brand_kit.id != "acme.brand.solar-pulse")
    );

    let mut ws = client
        .connect_ws(Some(&project_a))
        .await
        .expect("connect ws");
    let hello = ws.next_message().await.expect("hello").expect("decode");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    let created = mcp_ok(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        json!({
            "project_dir": project_a_str,
            "id": "acme.brand.solar-pulse",
            "name": "Solar Pulse",
            "version": "1.0.0",
            "description": "Warm editorial campaign brand kit",
            "palette": {
                "primary": "#E64A19",
                "overlay": "#0F172ACC",
                "accent": { "r": 0.1, "g": 0.75, "b": 0.6, "a": 1.0 }
            },
            "typography": {
                "heading": "Space Grotesk",
                "body": "Inter"
            },
            "font_sizes": {
                "h1": 72.0,
                "body": 24.0
            },
            "logo_path": "assets/brand-logo.png",
            "voice_notes": "Direct, energetic, concise studio copy."
        }),
    );

    assert_eq!(created["brand_kit_id"], "acme.brand.solar-pulse");
    let plugin_id = created["plugin_id"]
        .as_str()
        .expect("plugin_id string in create_brand_kit response");
    assert!(!plugin_id.trim().is_empty());
    assert_eq!(created["name"], "Solar Pulse");
    assert_eq!(created["version"], "1.0.0");
    assert_eq!(created["source"], "project_local");

    let manifest_rel = created["manifest_path"]
        .as_str()
        .expect("project-relative manifest_path string");
    assert!(
        !manifest_rel.starts_with('/') && !manifest_rel.contains(".."),
        "manifest_path must be strictly project-relative: `{manifest_rel}`"
    );
    assert!(
        manifest_rel.starts_with(&format!("{PLUGINS_DIR_NAME}/"))
            && manifest_rel.ends_with(&format!("/{BRAND_KIT_MANIFEST_FILE_NAME}")),
        "manifest_path must lie under plugins/<pack-dir>/brand-kit.json: `{manifest_rel}`"
    );
    assert!(
        created.get("brand_kit").is_some_and(Value::is_object),
        "response must include loaded kit summary `brand_kit`: {created}"
    );

    // Manifest exists on disk and parses cleanly via BrandKitManifest.
    let manifest_abs = project_a.join(manifest_rel);
    let raw_bytes = fs::read(&manifest_abs).expect("read written brand-kit.json");
    let parsed_manifest =
        BrandKitManifest::from_json_bytes(&raw_bytes).expect("written manifest must validate");
    assert_eq!(parsed_manifest.schema_version, PLUGIN_MANIFEST_SCHEMA_VERSION);
    assert_eq!(parsed_manifest.id, "acme.brand.solar-pulse");
    assert_eq!(parsed_manifest.name, "Solar Pulse");
    assert_eq!(parsed_manifest.version, "1.0.0");
    assert_eq!(
        parsed_manifest.palette.get("primary"),
        Some(&ColorRgba::from_u8(0xE6, 0x4A, 0x19, 0xFF))
    );
    assert_eq!(
        parsed_manifest.palette.get("overlay"),
        Some(&ColorRgba::from_u8(0x0F, 0x17, 0x2A, 0xCC))
    );
    let accent = parsed_manifest
        .palette
        .get("accent")
        .expect("accent color present");
    assert!((accent.r - 0.1).abs() < 1e-4 && (accent.g - 0.75).abs() < 1e-4);
    assert_eq!(
        parsed_manifest.typography.get("heading").map(String::as_str),
        Some("Space Grotesk")
    );
    assert_eq!(parsed_manifest.font_sizes.get("h1"), Some(&72.0));
    assert_eq!(
        parsed_manifest.logo_path.as_deref(),
        Some("assets/brand-logo.png")
    );
    assert_eq!(
        parsed_manifest.voice_notes.as_deref(),
        Some("Direct, energetic, concise studio copy.")
    );

    // Must NOT auto-apply the kit or bump project revision.
    let snap_after_create = client.snapshot(&project_a).await.expect("snapshot");
    assert_eq!(
        snap_after_create.revision, 0,
        "create_brand_kit must not mutate Project revision"
    );
    let (_, project_after_create) = load_project_dir(&project_a).expect("load project_a");
    assert!(
        project_after_create
            .ext
            .get(BRAND_KIT_EXT_NAMESPACE)
            .is_none(),
        "create_brand_kit must not auto-apply Project.ext[zonda.brand_kit]"
    );
    assert_eq!(
        read_applied_brand_kit(&project_after_create).expect("read brand kit"),
        None
    );

    // GET /v1/plugins immediately exposes the new kit as project_local with zero warnings for it.
    let refreshed = client
        .list_plugins(Some(&project_a), Some(&config_dir))
        .await
        .expect("GET /v1/plugins after create");
    let resolved = refreshed
        .brand_kits
        .iter()
        .find(|k| k.brand_kit.id == "acme.brand.solar-pulse")
        .unwrap_or_else(|| {
            panic!(
                "GET /v1/plugins missing created brand kit: {:?}",
                refreshed.brand_kits
            )
        });
    assert_eq!(resolved.source, PluginSource::ProjectLocal);
    assert_eq!(resolved.plugin_id, plugin_id);
    assert_eq!(resolved.brand_kit, parsed_manifest);
    assert!(
        refreshed.warnings.iter().all(|w| {
            !w.path.contains("brand-kit.json") && !w.message.contains("acme.brand.solar-pulse")
        }),
        "discovery must emit zero warnings for created kit: {:?}",
        refreshed.warnings
    );

    // MCP list_plugins immediately exposes the new kit with source "project_local".
    let listed = mcp_ok(
        port,
        &token,
        MCP_TOOL_LIST_PLUGINS,
        json!({ "project_dir": project_a_str, "kind": "brand_kits" }),
    );
    let mcp_entry = listed["brand_kits"]
        .as_array()
        .expect("brand_kits array")
        .iter()
        .find(|entry| entry["brand_kit"]["id"] == "acme.brand.solar-pulse")
        .unwrap_or_else(|| panic!("MCP list_plugins missing created kit: {listed}"));
    assert_eq!(mcp_entry["source"], "project_local");

    // Project B must NOT see Project A's project-local Brand Kit (still sees built-ins).
    let proj_b_plugins = client
        .list_plugins(Some(&project_b), Some(&config_dir))
        .await
        .expect("GET /v1/plugins for project B");
    assert!(
        proj_b_plugins
            .brand_kits
            .iter()
            .all(|k| k.brand_kit.id != "acme.brand.solar-pulse"),
        "Project B must not see Project A's project-local Brand Kit"
    );
    assert!(
        proj_b_plugins
            .brand_kits
            .iter()
            .any(|k| k.brand_kit.id == BUILTIN_BRAND_KIT_STUDIO_ID),
        "Project B must still see built-in Brand Kits"
    );
    let proj_b_mcp = mcp_ok(
        port,
        &token,
        MCP_TOOL_LIST_PLUGINS,
        json!({ "project_dir": project_b_str, "kind": "brand_kits" }),
    );
    assert!(
        proj_b_mcp["brand_kits"]
            .as_array()
            .expect("brand_kits array")
            .iter()
            .all(|entry| entry["brand_kit"]["id"] != "acme.brand.solar-pulse"),
        "MCP list_plugins for Project B must not expose Project A's kit"
    );

    // Applying the newly authored kit works atomically, binds Variables + ext, and undoes cleanly.
    let applied = mcp_ok(
        port,
        &token,
        MCP_TOOL_APPLY_BRAND_KIT,
        json!({
            "project_dir": project_a_str,
            "brand_kit_id": "acme.brand.solar-pulse"
        }),
    );
    let apply_diff = extract_diff(&applied);
    assert_eq!(apply_diff.revision, 1);
    wait_for_ws_diff(&mut ws, &project_a_str, 1).await;

    let (_, project_applied) = load_project_dir(&project_a).expect("load applied project");
    let applied_meta = read_applied_brand_kit(&project_applied)
        .expect("read applied brand kit")
        .expect("applied metadata present");
    assert_eq!(applied_meta.brand_kit_id, "acme.brand.solar-pulse");
    assert_eq!(applied_meta.name, "Solar Pulse");
    assert_eq!(applied_meta.version, "1.0.0");

    for var_key in [
        "color.primary",
        "color.overlay",
        "color.accent",
        "font.heading",
        "font.body",
        "font_size.h1",
        "font_size.body",
        BRAND_KIT_LOGO_VARIABLE_ID,
        BRAND_KIT_VOICE_NOTES_VARIABLE_ID,
    ] {
        let var_id = VariableId::new(var_key).expect("var id");
        assert!(
            project_applied.variables.contains_key(&var_id),
            "expected variable `{var_key}` to be bound by apply_brand_kit"
        );
    }
    assert_eq!(
        project_applied
            .variables
            .get(&VariableId::new(BRAND_KIT_LOGO_VARIABLE_ID).expect("id"))
            .map(|v| &v.value),
        Some(&VariableValue::String("assets/brand-logo.png".to_string()))
    );
    assert_eq!(
        project_applied
            .variables
            .get(&VariableId::new(BRAND_KIT_VOICE_NOTES_VARIABLE_ID).expect("id"))
            .map(|v| &v.value),
        Some(&VariableValue::String(
            "Direct, energetic, concise studio copy.".to_string()
        ))
    );

    let undone = mcp_ok(
        port,
        &token,
        MCP_TOOL_UNDO,
        json!({ "project_dir": project_a_str }),
    );
    let undo_diff = extract_diff(&undone);
    assert_eq!(undo_diff.kind, DiffKind::Undo);
    assert_eq!(undo_diff.revision, 2);
    wait_for_ws_diff(&mut ws, &project_a_str, 2).await;

    let (_, project_undone) = load_project_dir(&project_a).expect("load undone project");
    assert_eq!(
        read_applied_brand_kit(&project_undone).expect("read brand kit after undo"),
        None
    );
    assert!(
        project_undone.variables.is_empty(),
        "undo must restore prior variable state"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn create_brand_kit_overwrite_semantics_and_preserves_unrelated_packs_and_global_builtin_kits()
{
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");

    let project_a = seed_studio_project(&projects_dir.join("overwrite-a"), "Overwrite Studio A");
    let project_b = seed_studio_project(&projects_dir.join("overwrite-b"), "Overwrite Studio B");
    let project_a_str = project_a.to_string_lossy().into_owned();

    // Seed an unrelated project-local pack + companion file.
    let other_pack_dir = project_a.join(PLUGINS_DIR_NAME).join("other-pack");
    fs::create_dir_all(&other_pack_dir).expect("mkdir other-pack");
    let other_manifest_path = other_pack_dir.join(BRAND_KIT_MANIFEST_FILE_NAME);
    let other_manifest_bytes = serde_json::to_vec_pretty(&json!({
        "schema_version": 1,
        "id": "other.brand.pack",
        "name": "Other Pack",
        "version": "1.0.0",
        "palette": { "primary": "#223344" }
    }))
    .expect("serialize other pack");
    fs::write(&other_manifest_path, &other_manifest_bytes).expect("write other pack");
    let companion_path = other_pack_dir.join("README.txt");
    let companion_bytes = b"Do not touch companion file.\n".to_vec();
    fs::write(&companion_path, &companion_bytes).expect("write companion file");

    // Seed a global Brand Kit under <config_dir>/plugins/global-kit/brand-kit.json.
    let global_pack_dir = config_dir.join(PLUGINS_DIR_NAME).join("global-kit");
    fs::create_dir_all(&global_pack_dir).expect("mkdir global-kit");
    let global_manifest_path = global_pack_dir.join(BRAND_KIT_MANIFEST_FILE_NAME);
    let global_manifest_bytes = serde_json::to_vec_pretty(&json!({
        "schema_version": 1,
        "id": "global.brand.aurora",
        "name": "Global Aurora",
        "version": "1.0.0",
        "palette": { "primary": "#1188CC" }
    }))
    .expect("serialize global pack");
    fs::write(&global_manifest_path, &global_manifest_bytes).expect("write global pack");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // Initial creation.
    let first = mcp_ok(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        json!({
            "project_dir": project_a_str,
            "id": "acme.brand.studio",
            "name": "Acme Studio v1",
            "version": "1.0.0",
            "palette": { "primary": "#112233" }
        }),
    );
    let manifest_rel_1 = first["manifest_path"]
        .as_str()
        .expect("manifest_path")
        .to_string();
    let manifest_abs_1 = project_a.join(&manifest_rel_1);
    let bytes_v1 = fs::read(&manifest_abs_1).expect("read v1 manifest");

    // Default overwrite (omitted -> false) must fail and leave disk byte-for-byte unchanged.
    assert_mcp_tool_error(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        json!({
            "project_dir": project_a_str,
            "id": "acme.brand.studio",
            "name": "Acme Studio Attempt",
            "version": "1.1.0",
            "palette": { "primary": "#999999" }
        }),
        "duplicate id with omitted overwrite (default false)",
    );
    assert_eq!(
        fs::read(&manifest_abs_1).expect("re-read v1"),
        bytes_v1,
        "omitted overwrite must leave existing manifest unchanged"
    );

    // Explicit overwrite: false must fail and leave disk byte-for-byte unchanged.
    assert_mcp_tool_error(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        json!({
            "project_dir": project_a_str,
            "id": "acme.brand.studio",
            "name": "Acme Studio Attempt 2",
            "version": "1.2.0",
            "palette": { "primary": "#888888" },
            "overwrite": false
        }),
        "duplicate id with overwrite=false",
    );
    assert_eq!(
        fs::read(&manifest_abs_1).expect("re-read v1"),
        bytes_v1,
        "overwrite=false must leave existing manifest unchanged"
    );

    // Explicit overwrite: true updates atomically at the same deterministic path.
    let second = mcp_ok(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        json!({
            "project_dir": project_a_str,
            "id": "acme.brand.studio",
            "name": "Acme Studio v2",
            "version": "2.0.0",
            "palette": { "primary": "#445566" },
            "overwrite": true
        }),
    );
    let manifest_rel_2 = second["manifest_path"]
        .as_str()
        .expect("manifest_path v2")
        .to_string();
    assert_eq!(
        manifest_rel_2, manifest_rel_1,
        "pack-dir path must be deterministic for a given Brand Kit id"
    );
    assert_eq!(second["version"], "2.0.0");
    assert_eq!(second["name"], "Acme Studio v2");

    let refreshed = client
        .list_plugins(Some(&project_a), Some(&config_dir))
        .await
        .expect("list plugins after overwrite");
    let updated = refreshed
        .brand_kits
        .iter()
        .find(|k| k.brand_kit.id == "acme.brand.studio")
        .expect("updated kit present");
    assert_eq!(updated.brand_kit.version, "2.0.0");
    assert_eq!(updated.brand_kit.name, "Acme Studio v2");
    assert_eq!(updated.source, PluginSource::ProjectLocal);

    // Unrelated project-local pack + companion file remain untouched and discovered.
    assert_eq!(
        fs::read(&other_manifest_path).expect("read other pack"),
        other_manifest_bytes
    );
    assert_eq!(
        fs::read(&companion_path).expect("read companion"),
        companion_bytes
    );
    assert!(
        refreshed
            .brand_kits
            .iter()
            .any(|k| k.brand_kit.id == "other.brand.pack"),
        "unrelated project-local pack must remain discovered"
    );

    // Authoring a project-local kit with a global kit's ID + overwrite=true must NEVER mutate
    // the global plugin file under <config_dir>/plugins/.
    let shadow_global = mcp_ok(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        json!({
            "project_dir": project_a_str,
            "id": "global.brand.aurora",
            "name": "Project Local Aurora Override",
            "version": "9.9.9",
            "palette": { "primary": "#FF00AA" },
            "overwrite": true
        }),
    );
    assert_eq!(shadow_global["source"], "project_local");
    assert_eq!(
        fs::read(&global_manifest_path).expect("read global pack"),
        global_manifest_bytes,
        "global plugin file must never be modified"
    );

    // Authoring a project-local kit with a built-in kit's ID + overwrite=true writes only into
    // Project A's plugins/ and leaves built-in discovery intact for Project B.
    let shadow_builtin = mcp_ok(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        json!({
            "project_dir": project_a_str,
            "id": BUILTIN_BRAND_KIT_STUDIO_ID,
            "name": "Project Local Builtin Override",
            "version": "9.9.9",
            "palette": { "primary": "#00FFAA" },
            "overwrite": true
        }),
    );
    assert_eq!(shadow_builtin["source"], "project_local");

    let proj_b_plugins = client
        .list_plugins(Some(&project_b), Some(&config_dir))
        .await
        .expect("list plugins for project B");
    let builtin_in_b = proj_b_plugins
        .brand_kits
        .iter()
        .find(|k| k.brand_kit.id == BUILTIN_BRAND_KIT_STUDIO_ID)
        .expect("built-in kit still present in Project B");
    assert_eq!(builtin_in_b.source, PluginSource::BuiltIn);
    assert_ne!(builtin_in_b.brand_kit.version, "9.9.9");
    let global_in_b = proj_b_plugins
        .brand_kits
        .iter()
        .find(|k| k.brand_kit.id == "global.brand.aurora")
        .expect("global kit still present in Project B");
    assert_eq!(global_in_b.source, PluginSource::Global);
    assert_eq!(global_in_b.brand_kit.version, "1.0.0");

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn create_brand_kit_rejects_invalid_inputs_without_partial_files_or_stale_cache() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");

    let project_dir = seed_studio_project(&projects_dir.join("invalid-inputs"), "Invalid Inputs");
    let project_str = project_dir.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let mut oversized_palette = Map::new();
    for i in 0..=MAX_BRAND_KIT_COLORS {
        oversized_palette.insert(format!("c{i}"), json!("#112233"));
    }
    let oversized_description = "x".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_BYTES + 1024);
    let oversized_voice_notes = "v".repeat(MAX_BRAND_VOICE_NOTES_BYTES + 64);

    let invalid_cases: Vec<(&str, Value)> = vec![
        (
            "empty id",
            json!({
                "project_dir": project_str,
                "id": "",
                "name": "Bad",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            }),
        ),
        (
            "whitespace id",
            json!({
                "project_dir": project_str,
                "id": "   ",
                "name": "Bad",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            }),
        ),
        (
            "traversal id",
            json!({
                "project_dir": project_str,
                "id": "../escape",
                "name": "Bad",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            }),
        ),
        (
            "slash id",
            json!({
                "project_dir": project_str,
                "id": "acme/kit",
                "name": "Bad",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            }),
        ),
        (
            "NUL byte in id",
            json!({
                "project_dir": project_str,
                "id": "acme\0kit",
                "name": "Bad",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            }),
        ),
        (
            "empty name",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.bad-name",
                "name": "   ",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            }),
        ),
        (
            "empty version",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.bad-ver",
                "name": "Valid Name",
                "version": "",
                "palette": { "primary": "#112233" }
            }),
        ),
        (
            "out-of-range RGBA color",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.bad-rgba",
                "name": "Bad RGBA",
                "version": "1.0.0",
                "palette": { "primary": { "r": 1.5, "g": 0.0, "b": 0.0, "a": 1.0 } }
            }),
        ),
        (
            "malformed hex color",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.bad-hex",
                "name": "Bad Hex",
                "version": "1.0.0",
                "palette": { "primary": "#12345" }
            }),
        ),
        (
            "empty palette",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.empty-palette",
                "name": "Empty Palette",
                "version": "1.0.0",
                "palette": {}
            }),
        ),
        (
            "too many palette tokens (>64)",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.huge-palette",
                "name": "Huge Palette",
                "version": "1.0.0",
                "palette": Value::Object(oversized_palette)
            }),
        ),
        (
            "zero font size",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.zero-font",
                "name": "Zero Font",
                "version": "1.0.0",
                "palette": { "primary": "#112233" },
                "font_sizes": { "h1": 0.0 }
            }),
        ),
        (
            "oversized font size (>1024)",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.huge-font",
                "name": "Huge Font",
                "version": "1.0.0",
                "palette": { "primary": "#112233" },
                "font_sizes": { "h1": 2048.0 }
            }),
        ),
        (
            "oversized manifest (>256 KiB description)",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.huge-manifest",
                "name": "Huge Manifest",
                "version": "1.0.0",
                "description": oversized_description,
                "palette": { "primary": "#112233" }
            }),
        ),
        (
            "oversized voice_notes (>16 KiB)",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.huge-voice",
                "name": "Huge Voice",
                "version": "1.0.0",
                "palette": { "primary": "#112233" },
                "voice_notes": oversized_voice_notes
            }),
        ),
        (
            "logo_path traversal",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.bad-logo-trav",
                "name": "Bad Logo",
                "version": "1.0.0",
                "palette": { "primary": "#112233" },
                "logo_path": "../outside.png"
            }),
        ),
        (
            "logo_path absolute",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.bad-logo-abs",
                "name": "Bad Logo",
                "version": "1.0.0",
                "palette": { "primary": "#112233" },
                "logo_path": "/etc/passwd"
            }),
        ),
        (
            "logo_path backslash",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.bad-logo-bs",
                "name": "Bad Logo",
                "version": "1.0.0",
                "palette": { "primary": "#112233" },
                "logo_path": "assets\\logo.png"
            }),
        ),
        (
            "logo_path empty",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.bad-logo-empty",
                "name": "Bad Logo",
                "version": "1.0.0",
                "palette": { "primary": "#112233" },
                "logo_path": ""
            }),
        ),
        (
            "unknown extra argument key",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.extra-key",
                "name": "Extra Key",
                "version": "1.0.0",
                "palette": { "primary": "#112233" },
                "unexpected_extra": true
            }),
        ),
        (
            "missing required palette",
            json!({
                "project_dir": project_str,
                "id": "acme.brand.no-palette",
                "name": "No Palette",
                "version": "1.0.0"
            }),
        ),
    ];

    for (label, args) in invalid_cases {
        assert_mcp_tool_error(port, &token, MCP_TOOL_CREATE_BRAND_KIT, args, label);
    }

    // No partial manifest files, temp files, or stray directories should exist under <project>/plugins/.
    let leftover_paths = collect_all_paths_under(&project_dir.join(PLUGINS_DIR_NAME));
    assert!(
        leftover_paths.is_empty(),
        "rejected create_brand_kit calls must leave zero partial or temp files under plugins/: {leftover_paths:?}"
    );

    // No stale project-local brand kits or warnings in GET /v1/plugins or MCP list_plugins.
    let plugins = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("GET /v1/plugins");
    assert!(
        plugins
            .brand_kits
            .iter()
            .all(|k| k.source != PluginSource::ProjectLocal),
        "no project-local brand kit should be cached after invalid attempts: {:?}",
        plugins.brand_kits
    );
    assert!(
        plugins.warnings.is_empty(),
        "no discovery warnings should linger after invalid attempts: {:?}",
        plugins.warnings
    );

    let mcp_plugins = mcp_ok(
        port,
        &token,
        MCP_TOOL_LIST_PLUGINS,
        json!({ "project_dir": project_str, "kind": "brand_kits" }),
    );
    assert!(
        mcp_plugins["brand_kits"]
            .as_array()
            .expect("brand_kits")
            .iter()
            .all(|k| k["source"] != "project_local"),
        "MCP list_plugins must not expose any rejected kit: {mcp_plugins}"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn create_brand_kit_enforces_adversarial_filesystem_and_http_security() {
    let tmp = TempDir::new().expect("tempdir");
    let tmp_canonical = fs::canonicalize(tmp.path()).expect("canonical tempdir");
    let config_dir = tmp_canonical.join("cfg");
    let projects_dir = tmp_canonical.join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");

    let real_project = seed_studio_project(&projects_dir.join("sec-project"), "Security Studio");
    let real_project_str = real_project.to_string_lossy().into_owned();
    let non_project_dir = tmp_canonical.join("not-a-project");
    fs::create_dir_all(&non_project_dir).expect("mkdir non-project");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp_canonical.join("rt"),
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();

    let valid_kit_fields = |proj: Value| -> Value {
        json!({
            "project_dir": proj,
            "id": "acme.brand.sec-check",
            "name": "Security Check",
            "version": "1.0.0",
            "palette": { "primary": "#224466" }
        })
    };

    // 1. Traversal, missing, non-existent, and non-Project directories are rejected.
    assert_mcp_tool_error(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        valid_kit_fields(json!("../outside")),
        "traversal project_dir",
    );
    assert_mcp_tool_error(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        json!({
            "id": "acme.brand.missing-proj",
            "name": "Missing Proj",
            "version": "1.0.0",
            "palette": { "primary": "#224466" }
        }),
        "missing project_dir with daemon token",
    );
    assert_mcp_tool_error(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        valid_kit_fields(json!(non_project_dir.to_string_lossy().into_owned())),
        "non-Project directory without zonda.json",
    );
    assert!(
        !non_project_dir.join(PLUGINS_DIR_NAME).exists(),
        "non-Project directory must not have plugins/ created"
    );
    assert_mcp_tool_error(
        port,
        &token,
        MCP_TOOL_CREATE_BRAND_KIT,
        valid_kit_fields(json!(
            tmp_canonical
                .join("does-not-exist")
                .to_string_lossy()
                .into_owned()
        )),
        "non-existent project_dir",
    );

    // 2. Unix symlink escape tests.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        // 2a. Symlinked project_dir is rejected.
        let project_symlink = tmp_canonical.join("project-dir-symlink");
        symlink(&real_project, &project_symlink).expect("symlink project_dir");
        assert_mcp_tool_error(
            port,
            &token,
            MCP_TOOL_CREATE_BRAND_KIT,
            valid_kit_fields(json!(project_symlink.to_string_lossy().into_owned())),
            "symlinked project_dir",
        );

        // 2b. <project>/plugins symlink escaping outside the Project is rejected.
        let proj_symlink_plugins =
            seed_studio_project(&projects_dir.join("sym-plugins"), "Sym Plugins");
        let outside_plugins_dir = tmp_canonical.join("outside-plugins");
        fs::create_dir_all(&outside_plugins_dir).expect("mkdir outside-plugins");
        symlink(
            &outside_plugins_dir,
            proj_symlink_plugins.join(PLUGINS_DIR_NAME),
        )
        .expect("symlink plugins dir");
        assert_mcp_tool_error(
            port,
            &token,
            MCP_TOOL_CREATE_BRAND_KIT,
            json!({
                "project_dir": proj_symlink_plugins.to_string_lossy(),
                "id": "acme.brand.sym-plugins",
                "name": "Sym Plugins",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            }),
            "symlinked <project>/plugins directory",
        );
        assert!(
            collect_all_paths_under(&outside_plugins_dir).is_empty(),
            "outside target of symlinked plugins/ must remain empty"
        );

        // 2c. Symlinked <pack-dir> escaping outside the Project is rejected.
        let proj_symlink_pack = seed_studio_project(&projects_dir.join("sym-pack"), "Sym Pack");
        let proj_symlink_pack_str = proj_symlink_pack.to_string_lossy().into_owned();
        let probe = mcp_ok(
            port,
            &token,
            MCP_TOOL_CREATE_BRAND_KIT,
            json!({
                "project_dir": proj_symlink_pack_str,
                "id": "acme.brand.symlink-test",
                "name": "Probe",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            }),
        );
        let deterministic_manifest_rel = probe["manifest_path"]
            .as_str()
            .expect("manifest_path")
            .to_string();
        let deterministic_manifest_abs = proj_symlink_pack.join(&deterministic_manifest_rel);
        let deterministic_pack_dir = deterministic_manifest_abs
            .parent()
            .expect("pack dir parent")
            .to_path_buf();
        fs::remove_dir_all(&deterministic_pack_dir).expect("remove probe pack dir");

        let outside_pack_dir = tmp_canonical.join("outside-pack-dir");
        fs::create_dir_all(&outside_pack_dir).expect("mkdir outside-pack-dir");
        symlink(&outside_pack_dir, &deterministic_pack_dir).expect("symlink pack dir");

        for overwrite in [false, true] {
            assert_mcp_tool_error(
                port,
                &token,
                MCP_TOOL_CREATE_BRAND_KIT,
                json!({
                    "project_dir": proj_symlink_pack_str,
                    "id": "acme.brand.symlink-test",
                    "name": "Escaped Pack",
                    "version": "2.0.0",
                    "palette": { "primary": "#FF0000" },
                    "overwrite": overwrite
                }),
                "symlinked <pack-dir> escaping project",
            );
        }
        assert!(
            collect_all_paths_under(&outside_pack_dir).is_empty(),
            "outside target of symlinked <pack-dir> must remain empty"
        );

        // 2d. Symlinked brand-kit.json escaping outside the Project is rejected even with overwrite=true.
        fs::remove_file(&deterministic_pack_dir).expect("remove pack dir symlink");
        fs::create_dir_all(&deterministic_pack_dir).expect("recreate real pack dir");
        let outside_manifest_file = tmp_canonical.join("outside-brand-kit.json");
        fs::write(&outside_manifest_file, "OUTSIDE SENTINEL").expect("write outside sentinel");
        symlink(&outside_manifest_file, &deterministic_manifest_abs)
            .expect("symlink brand-kit.json");
        assert_mcp_tool_error(
            port,
            &token,
            MCP_TOOL_CREATE_BRAND_KIT,
            json!({
                "project_dir": proj_symlink_pack_str,
                "id": "acme.brand.symlink-test",
                "name": "Escaped File",
                "version": "3.0.0",
                "palette": { "primary": "#00FF00" },
                "overwrite": true
            }),
            "symlinked brand-kit.json escaping project",
        );
        assert_eq!(
            fs::read_to_string(&outside_manifest_file).expect("read outside sentinel"),
            "OUTSIDE SENTINEL",
            "outside file target of symlinked brand-kit.json must remain untouched"
        );

        // 2e. logo_path file symlink and directory symlink escaping outside Project are rejected
        // and leave no manifest file on disk.
        let proj_symlink_logo = seed_studio_project(&projects_dir.join("sym-logo"), "Sym Logo");
        let proj_symlink_logo_str = proj_symlink_logo.to_string_lossy().into_owned();
        let outside_logo_dir = tmp_canonical.join("outside-logo-dir");
        fs::create_dir_all(&outside_logo_dir).expect("mkdir outside-logo-dir");
        let outside_logo_file = outside_logo_dir.join("secret.png");
        fs::copy(fixture_quad_path(), &outside_logo_file).expect("copy outside png");

        let assets_dir = proj_symlink_logo.join("assets");
        fs::create_dir_all(&assets_dir).expect("mkdir assets");
        symlink(&outside_logo_file, assets_dir.join("escape-logo.png"))
            .expect("symlink logo file");
        symlink(&outside_logo_dir, assets_dir.join("escape-dir")).expect("symlink logo dir");

        assert_mcp_tool_error(
            port,
            &token,
            MCP_TOOL_CREATE_BRAND_KIT,
            json!({
                "project_dir": proj_symlink_logo_str,
                "id": "acme.brand.sym-logo-file",
                "name": "Sym Logo File",
                "version": "1.0.0",
                "palette": { "primary": "#112233" },
                "logo_path": "assets/escape-logo.png"
            }),
            "logo_path file symlink escaping project",
        );
        assert_mcp_tool_error(
            port,
            &token,
            MCP_TOOL_CREATE_BRAND_KIT,
            json!({
                "project_dir": proj_symlink_logo_str,
                "id": "acme.brand.sym-logo-dir",
                "name": "Sym Logo Dir",
                "version": "1.0.0",
                "palette": { "primary": "#112233" },
                "logo_path": "assets/escape-dir/secret.png"
            }),
            "logo_path directory symlink escaping project",
        );
        assert!(
            collect_all_paths_under(&proj_symlink_logo.join(PLUGINS_DIR_NAME)).is_empty(),
            "rejected symlink logo_path must not leave manifest files on disk"
        );
    }

    // 3. ADR-0002 HTTP security controls on POST /v1/mcp for create_brand_kit.
    let body = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 77,
        "method": "tools/call",
        "params": {
            "name": MCP_TOOL_CREATE_BRAND_KIT,
            "arguments": {
                "project_dir": real_project_str,
                "id": "acme.brand.http-attack",
                "name": "Attack",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            }
        }
    }))
    .expect("serialize");

    let no_auth = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _, _) = send_raw_http(port, &no_auth);
    assert_eq!(status, 401, "missing bearer token must return 401");

    let bad_auth = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrong-token-0000\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _, _) = send_raw_http(port, &bad_auth);
    assert_eq!(status, 401, "invalid bearer token must return 401");

    let foreign_origin = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _, _) = send_raw_http(port, &foreign_origin);
    assert_eq!(status, 403, "foreign Origin must return 403");

    let spoofed_host = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: rebind.evil.example:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _, _) = send_raw_http(port, &spoofed_host);
    assert_eq!(status, 403, "spoofed Host must return 403");

    assert!(
        collect_all_paths_under(&real_project.join(PLUGINS_DIR_NAME)).is_empty(),
        "rejected HTTP security probes must not write anything under plugins/"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn create_brand_kit_works_in_acp_mock_chat_session_and_enforces_session_project_scoping() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");

    let project_a = seed_studio_project(&projects_dir.join("chat-project-a"), "Chat Brand A");
    let project_b = seed_studio_project(&projects_dir.join("chat-project-b"), "Chat Brand B");
    seed_project_logo(&project_a, "assets/brand-logo.png");
    let project_a_str = project_a.to_string_lossy().into_owned();
    let project_b_str = project_b.to_string_lossy().into_owned();

    // Script 1: omits `project_dir` so the session-scoped token supplies Project A,
    // creates a project-local Brand Kit, verifies with list_plugins, and applies with apply_brand_kit.
    let happy_script_path = tmp.path().join("create_and_apply_brand_kit.json");
    let happy_script = json!({
        "steps": [
            {
                "id": "create-kit",
                "title": "Author project-local Brand Kit",
                "kind": "edit",
                "tool": MCP_TOOL_CREATE_BRAND_KIT,
                "arguments": {
                    "id": "acme.brand.chat-authored",
                    "name": "Chat Authored Studio",
                    "version": "1.0.0",
                    "description": "Created over ACP session-scoped MCP",
                    "palette": {
                        "primary": "#FF6B35",
                        "surface": { "r": 0.08, "g": 0.1, "b": 0.16, "a": 1.0 }
                    },
                    "typography": {
                        "heading": "Sora",
                        "body": "Inter"
                    },
                    "font_sizes": {
                        "h1": 64.0
                    },
                    "logo_path": "assets/brand-logo.png",
                    "voice_notes": "Warm, crisp, direct."
                }
            },
            {
                "id": "verify-kit",
                "title": "List project Brand Kits",
                "kind": "read",
                "tool": MCP_TOOL_LIST_PLUGINS,
                "arguments": {
                    "kind": "brand_kits"
                }
            },
            {
                "id": "apply-kit",
                "title": "Apply newly authored Brand Kit",
                "kind": "edit",
                "tool": MCP_TOOL_APPLY_BRAND_KIT,
                "arguments": {
                    "brand_kit_id": "acme.brand.chat-authored"
                }
            }
        ]
    });
    fs::write(
        &happy_script_path,
        serde_json::to_string_pretty(&happy_script).expect("serialize happy script"),
    )
    .expect("write happy script");

    // Script 2: session bound to Project A attempts to author a Brand Kit into Project B.
    let escape_script_path = tmp.path().join("cross_project_brand_kit.json");
    let escape_script = json!({
        "steps": [
            {
                "id": "escape-kit",
                "title": "Attempt cross-project create_brand_kit",
                "kind": "edit",
                "tool": MCP_TOOL_CREATE_BRAND_KIT,
                "arguments": {
                    "project_dir": project_b_str,
                    "id": "acme.brand.cross-project-escape",
                    "name": "Cross Project Escape",
                    "version": "1.0.0",
                    "palette": { "primary": "#FF0000" }
                }
            }
        ]
    });
    fs::write(
        &escape_script_path,
        serde_json::to_string_pretty(&escape_script).expect("serialize escape script"),
    )
    .expect("write escape script");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let mut ws = client
        .connect_ws(Some(&project_a))
        .await
        .expect("connect ws");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    // 1. Happy path ACP turn.
    let started = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_a_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("brand-kit-thread".to_string()),
            title: Some("Brand Kit Authoring".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                happy_script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start chat thread");
    assert_eq!(started.thread.id, "brand-kit-thread");

    let prompt = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_a_str.clone(),
            thread_id: "brand-kit-thread".to_string(),
            prompt: "[mcp-script] Author and apply project-local Brand Kit".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send happy prompt");

    let (events, saw_ws_diff) =
        wait_for_chat_turn(&mut ws, &project_a_str, "brand-kit-thread", &prompt.turn_id).await;
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AgentEvent::TurnCompleted {
                stop_reason: StopReason::EndTurn
            }
        )),
        "scripted Brand Kit ACP turn must complete with EndTurn: {events:?}"
    );
    assert!(
        saw_ws_diff,
        "apply_brand_kit step in ACP turn must broadcast WS Diff"
    );

    let thread = client
        .get_chat_thread(&project_a, "brand-kit-thread")
        .await
        .expect("get chat thread")
        .thread;
    assert_eq!(thread.turns.len(), 1);
    assert_eq!(thread.turns[0].steps.len(), 3);

    let refreshed_a = client
        .list_plugins(Some(&project_a), Some(&config_dir))
        .await
        .expect("GET /v1/plugins for project A");
    let authored = refreshed_a
        .brand_kits
        .iter()
        .find(|k| k.brand_kit.id == "acme.brand.chat-authored")
        .expect("chat-authored Brand Kit discovered in Project A");
    assert_eq!(authored.source, PluginSource::ProjectLocal);

    let (_, persisted_a) = load_project_dir(&project_a).expect("load project A");
    let applied_meta = read_applied_brand_kit(&persisted_a)
        .expect("read applied brand kit")
        .expect("brand kit applied by ACP turn");
    assert_eq!(applied_meta.brand_kit_id, "acme.brand.chat-authored");

    // 2. Cross-project scoping enforcement: Project A's session token cannot author in Project B.
    let escape_started = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_a_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("brand-kit-escape-thread".to_string()),
            title: Some("Cross Project Scope Check".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                escape_script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start escape thread");
    assert_eq!(escape_started.thread.id, "brand-kit-escape-thread");

    let escape_prompt = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_a_str.clone(),
            thread_id: "brand-kit-escape-thread".to_string(),
            prompt: "[mcp-script] Attempt cross-project create_brand_kit".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send escape prompt");

    let (escape_events, _) = wait_for_chat_turn(
        &mut ws,
        &project_a_str,
        "brand-kit-escape-thread",
        &escape_prompt.turn_id,
    )
    .await;
    assert!(
        escape_events
            .iter()
            .any(|ev| matches!(ev, AgentEvent::TurnFailed { .. })),
        "session-scoped token bound to Project A must reject create_brand_kit targeting Project B: {escape_events:?}"
    );

    assert!(
        collect_all_paths_under(&project_b.join(PLUGINS_DIR_NAME)).is_empty(),
        "Project B plugins/ must remain completely untouched after cross-project attempt"
    );
    let refreshed_b = client
        .list_plugins(Some(&project_b), Some(&config_dir))
        .await
        .expect("GET /v1/plugins for project B");
    assert!(
        refreshed_b
            .brand_kits
            .iter()
            .all(|k| k.brand_kit.id != "acme.brand.cross-project-escape"),
        "Project B must not contain escaped Brand Kit"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

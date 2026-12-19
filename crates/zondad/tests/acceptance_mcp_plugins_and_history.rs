//! Frozen acceptance tests for Issue #114 (`zondad` MCP plugins, styling, copy helpers, history):
//! - `describe_commands` returns `zonda_proto::command_json_schema()` schemas over `/v1/mcp`.
//! - `list_plugins` supports `all` and every kind filter including active/disabled skills.
//! - `apply_brand_kit`, `apply_platform_preset`, `apply_caption_style`, `apply_shader_filter`,
//!   `apply_clip_transition`, `instantiate_copy_template`, and `evaluate_copy_guide` work over
//!   `/v1/mcp`, emit validated diffs + WS Diff broadcasts, and persist to `zonda.json`/`docs/`.
//! - `undo`, `redo`, `create_snapshot`, `list_snapshots`, and `restore_snapshot` round-trip.
//! - Invalid IDs, unknown kinds/paths/traversal are rejected without mutating project state.
//! - Mutating MCP tools called through a mock ACP session-scoped token create exactly one
//!   automatic pre-turn and post-turn Time Travel Snapshot.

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
    AgentEvent, AgentProfileKind, MCP_TOOL_APPLY_BRAND_KIT, MCP_TOOL_APPLY_CAPTION_STYLE,
    MCP_TOOL_APPLY_CLIP_TRANSITION, MCP_TOOL_APPLY_PLATFORM_PRESET, MCP_TOOL_APPLY_SHADER_FILTER,
    MCP_TOOL_CREATE_SNAPSHOT, MCP_TOOL_DESCRIBE_COMMANDS, MCP_TOOL_EVALUATE_COPY_GUIDE,
    MCP_TOOL_INSTANTIATE_COPY_TEMPLATE, MCP_TOOL_LIST_PLUGINS, MCP_TOOL_LIST_SNAPSHOTS,
    MCP_TOOL_REDO, MCP_TOOL_RESTORE_SNAPSHOT, MCP_TOOL_UNDO, StopReason, find_mock_acp_binary,
};
use zonda_doc::{
    CAPTION_STYLE_EXT_NAMESPACE, Clip, ColorRgba, Composition, CompositionKind, CopyDoc,
    Deliverable, ExportFormat, Layer, LayerKind, LayerProperty, MediaKind, MediaStorage, Page,
    SHADER_EFFECTS_EXT_NAMESPACE, SmartMedia, TextAlignment, TextStyle, Timeline, Track, TrackKind,
    TranscriptDocument, TranscriptWord, Transform2D, Variable, VariableId, VariableValue,
    init_project_in_dir, load_project_dir, read_copy_doc, read_shader_effects_ext,
    save_project_dir, save_transcript_asset,
};
use zonda_engine::SnapshotKind;
use zonda_plugin::{
    BUILTIN_BRAND_KIT_STUDIO_ID, BUILTIN_WHISPER_TOOL_ID, CAPTION_STYLE_WORD_HIGHLIGHT_ID,
    COPY_GUIDE_TIKTOK_ID, COPY_TEMPLATE_TIKTOK_HOOK_ID, PRESET_ID_9_16,
    SHADER_FILTER_COLOR_GRADE_ID, SHADER_TRANSITION_CROSSFADE_ID, SkillStateScope,
    read_applied_brand_kit, read_applied_caption_styles, read_applied_platform_preset,
};
use zonda_proto::DocumentDiff;
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, WsEventStream,
    WsServerMessage, start_daemon,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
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

fn schema_payload(payload: &Value) -> &Value {
    if payload.get("oneOf").is_some() {
        payload
    } else if let Some(schema) = payload.get("schema")
        && schema.get("oneOf").is_some()
    {
        schema
    } else {
        panic!("describe_commands result missing JSON schema oneOf: {payload}");
    }
}

fn schema_tags(schema: &Value) -> Vec<String> {
    schema["oneOf"]
        .as_array()
        .expect("oneOf array")
        .iter()
        .filter_map(|v| {
            v.get("properties")?
                .get("type")?
                .get("const")?
                .as_str()
                .map(ToOwned::to_owned)
        })
        .collect()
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

fn snapshot_ids(payload: &Value) -> Vec<String> {
    let arr = payload
        .as_array()
        .or_else(|| payload.get("snapshots").and_then(Value::as_array))
        .unwrap_or_else(|| panic!("list_snapshots payload missing snapshots array: {payload}"));
    arr.iter()
        .filter_map(|entry| {
            entry
                .get("snapshot_id")
                .and_then(Value::as_str)
                .or_else(|| entry.as_str())
                .map(ToOwned::to_owned)
        })
        .collect()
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

fn transform() -> Transform2D {
    Transform2D {
        x: 64.0,
        y: 48.0,
        scale_x: 1.0,
        scale_y: 1.0,
        rotation_deg: 0.0,
    }
}

fn text_style() -> TextStyle {
    TextStyle {
        font_family: "sans-serif".to_string(),
        font_size: 36.0,
        font_weight: 700,
        color: ColorRgba::from_u8(248, 250, 252, 255),
        alignment: TextAlignment::Center,
        max_width: Some(320.0),
    }
}

fn seed_plugins_project(root: &Path) -> PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(root, "MCP Plugins Studio", "2026-12-19T10:00:00Z")
            .expect("init project");

    project.media.insert(
        "media-image".to_string(),
        SmartMedia {
            id: "media-image".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/quad.png".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 120,
            width: 4,
            height: 4,
            duration: None,
        },
    );
    project.media.insert(
        "media-video".to_string(),
        SmartMedia {
            id: "media-video".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/clip.mp4".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 7_377,
            width: 128,
            height: 96,
            duration: Some(Ticks::from_seconds(2).expect("2s")),
        },
    );

    let color_primary = VariableId::new("color.primary").expect("id");
    project.variables.insert(
        color_primary.clone(),
        Variable {
            id: color_primary,
            name: Some("Primary".to_string()),
            value: VariableValue::Color(ColorRgba::from_u8(230, 45, 58, 255)),
            ext: Default::default(),
        },
    );

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static Card".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 320,
                    height: 180,
                    background: ColorRgba::from_u8(10, 12, 16, 255),
                    layers: vec![Layer {
                        id: "layer-title".to_string(),
                        name: "Title".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: transform(),
                        content: LayerKind::Text {
                            text: "Headline".to_string(),
                            language: "en".to_string(),
                            style: text_style(),
                        },
                    }],
                }],
            },
        },
    );
    project.set_layer_binding(
        "comp-static".to_string(),
        "page-1".to_string(),
        "layer-title".to_string(),
        LayerProperty::TextColor,
        Some(VariableId::new("color.primary").expect("id")),
    );

    let doc = TranscriptDocument {
        schema_version: 1,
        id: "tr-en".to_string(),
        source_media_id: None,
        language: "en".to_string(),
        words: vec![
            TranscriptWord {
                index: 0,
                text: "Hola".to_string(),
                start: Ticks::ZERO,
                end: Ticks::from_millis(450).expect("450ms"),
                confidence_bps: Some(9_800),
            },
            TranscriptWord {
                index: 1,
                text: "mundo".to_string(),
                start: Ticks::from_millis(450).expect("450ms"),
                end: Ticks::from_millis(900).expect("900ms"),
                confidence_bps: Some(9_800),
            },
            TranscriptWord {
                index: 2,
                text: "Zonda".to_string(),
                start: Ticks::from_millis(900).expect("900ms"),
                end: Ticks::from_millis(1_500).expect("1500ms"),
                confidence_bps: Some(9_800),
            },
        ],
    };
    let asset = save_transcript_asset(&canonical_dir, &doc, None).expect("save transcript");
    project.transcripts.insert(asset.id.clone(), asset.clone());

    let caption_clips: Vec<Clip> = doc
        .words
        .iter()
        .map(|w| Clip {
            id: format!("cap-{}", w.index),
            name: w.text.clone(),
            media_id: asset.id.clone(),
            timeline_in: w.start,
            duration: w.end.checked_sub(w.start).expect("duration"),
            source_in: w.start,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: transform(),
        })
        .collect();

    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 320,
                    height: 180,
                    background: ColorRgba::from_u8(16, 20, 32, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(2).expect("2s"),
                    tracks: vec![
                        Track {
                            id: "track-video".to_string(),
                            name: "Video".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-video-main".to_string(),
                                name: "Video Main".to_string(),
                                media_id: "media-video".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: Ticks::from_millis(1_500).expect("1.5s"),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: transform(),
                            }],
                        },
                        Track {
                            id: "track-ov".to_string(),
                            name: "Overlay".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-ov".to_string(),
                                name: "Overlay Clip".to_string(),
                                media_id: "media-image".to_string(),
                                timeline_in: Ticks::from_millis(500).expect("500ms"),
                                duration: Ticks::from_millis(1_000).expect("1s"),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: transform(),
                            }],
                        },
                        Track {
                            id: "track-captions".to_string(),
                            name: "Captions".to_string(),
                            kind: TrackKind::Caption,
                            visible: true,
                            clips: caption_clips,
                        },
                    ],
                },
            },
        },
    );

    project.deliverables.insert(
        "deliv-reel".to_string(),
        Deliverable {
            id: "deliv-reel".to_string(),
            name: "Reel Deliverable".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 180,
            copy_docs: vec![CopyDoc {
                id: "copy-brief".to_string(),
                title: "Brief".to_string(),
                path: "docs/brief.md".to_string(),
                language: Some("en".to_string()),
            }],
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    zonda_doc::write_copy_doc_atomic(
        &canonical_dir,
        "docs/brief.md",
        "# Launch Brief\n\nShort TikTok caption with #zonda and a clear CTA.\n",
    )
    .expect("write docs/brief.md");
    canonical_dir
}

#[tokio::test]
async fn mcp_exposes_commands_plugins_styling_copy_helpers_history_with_ws_diffs_and_security() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = seed_plugins_project(&projects_dir.join("plugins-project"));
    let project_str = project_dir.to_string_lossy().into_owned();
    fs::create_dir_all(&config_dir).expect("mkdir config");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let hello = ws.next_message().await.expect("hello").expect("decode");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    // 1. describe_commands returns zonda_proto::command_json_schema() shape.
    let described = mcp_ok(
        port,
        &token,
        MCP_TOOL_DESCRIBE_COMMANDS,
        json!({ "filter": "audio" }),
    );
    let schema = schema_payload(&described);
    assert_eq!(schema["title"], "Zonda Command");
    assert_eq!(schema["x-zonda-meta"]["ticks_per_second"], 705_600_000);
    assert!(
        schema["description"]
            .as_str()
            .is_some_and(|d| d.contains("705_600_000") && d.contains("Rational"))
    );
    let tags = schema_tags(schema);
    for audio_tag in [
        "add_audio_track",
        "update_audio_track",
        "remove_audio_track",
        "add_audio_clip",
        "update_audio_clip",
        "remove_audio_clip",
    ] {
        assert!(tags.contains(&audio_tag.to_string()), "missing {audio_tag}");
    }
    assert!(described.get("oneOf").is_some() || described.get("schema").is_some());
    let all_described = mcp_ok(port, &token, MCP_TOOL_DESCRIBE_COMMANDS, json!({}));
    let all_schema = schema_payload(&all_described);
    let all_tags = schema_tags(all_schema);
    assert!(all_tags.contains(&"update_layer".to_string()));
    assert!(all_tags.contains(&"delete_variable".to_string()));

    // 2. list_plugins all + every kind filter, including active/disabled skill state.
    let all_plugins = mcp_ok(port, &token, MCP_TOOL_LIST_PLUGINS, json!({}));
    assert!(all_plugins["platform_presets"].is_array());
    assert!(all_plugins["skills"].is_array());
    assert!(value_contains_string(
        &all_plugins,
        BUILTIN_BRAND_KIT_STUDIO_ID
    ));
    assert!(value_contains_string(&all_plugins, BUILTIN_WHISPER_TOOL_ID));

    let toggled = client
        .set_skill_enabled(
            "hook-writer",
            false,
            SkillStateScope::Global,
            Some(&project_dir),
            Some(&config_dir),
        )
        .await
        .expect("disable hook-writer globally");
    assert!(!toggled.skill.enabled);

    let kind_filters: [(&str, &str); 8] = [
        ("all", BUILTIN_BRAND_KIT_STUDIO_ID),
        ("brand_kits", BUILTIN_BRAND_KIT_STUDIO_ID),
        ("platform_presets", PRESET_ID_9_16),
        ("caption_styles", CAPTION_STYLE_WORD_HIGHLIGHT_ID),
        ("shaders", SHADER_FILTER_COLOR_GRADE_ID),
        ("social_copy", COPY_GUIDE_TIKTOK_ID),
        ("media_tools", BUILTIN_WHISPER_TOOL_ID),
        ("skills", "hook-writer"),
    ];
    for (kind, expected) in kind_filters {
        let filtered = mcp_ok(
            port,
            &token,
            MCP_TOOL_LIST_PLUGINS,
            json!({ "project_dir": project_str, "kind": kind }),
        );
        assert!(
            value_contains_string(&filtered, expected),
            "list_plugins kind `{kind}` must include `{expected}`: {filtered}"
        );
    }
    let skills_plugins = mcp_ok(
        port,
        &token,
        MCP_TOOL_LIST_PLUGINS,
        json!({ "project_dir": project_str, "kind": "skills" }),
    );
    let skills = skills_plugins["skills"].as_array().unwrap_or_else(|| {
        panic!("list_plugins skills filter missing skills array: {skills_plugins}")
    });
    let hook_writer = skills
        .iter()
        .find(|entry| {
            entry
                .get("skill")
                .and_then(|s| s.get("id"))
                .and_then(Value::as_str)
                == Some("hook-writer")
                || entry.get("id").and_then(Value::as_str) == Some("hook-writer")
        })
        .unwrap_or_else(|| panic!("hook-writer skill missing from list_plugins: {skills_plugins}"));
    assert_eq!(
        hook_writer.get("enabled").and_then(Value::as_bool),
        Some(false),
        "disabled skill must be reported with enabled=false: {hook_writer}"
    );
    assert!(
        skills.iter().any(|entry| {
            entry.get("enabled").and_then(Value::as_bool) == Some(true)
                && (entry
                    .get("skill")
                    .and_then(|s| s.get("id"))
                    .and_then(Value::as_str)
                    != Some("hook-writer"))
        }),
        "list_plugins must include active and disabled skills: {skills_plugins}"
    );
    assert!(
        !value_contains_string(&skills_plugins, SHADER_FILTER_COLOR_GRADE_ID),
        "skills kind filter should not include shader effects: {skills_plugins}"
    );

    // 3. Plugin/styling/effect/copy-helper tools mutate as transactions and broadcast WS Diffs.
    let brand = mcp_ok(
        port,
        &token,
        MCP_TOOL_APPLY_BRAND_KIT,
        json!({ "project_dir": project_str, "brand_kit_id": BUILTIN_BRAND_KIT_STUDIO_ID }),
    );
    assert_mutation_result(&brand, 1);
    wait_for_ws_diff(&mut ws, &project_str, 1).await;
    let (_, project) = load_project_dir(&project_dir).expect("load after brand kit");
    assert!(
        read_applied_brand_kit(&project)
            .expect("read brand")
            .is_some()
    );

    let preset = mcp_ok(
        port,
        &token,
        MCP_TOOL_APPLY_PLATFORM_PRESET,
        json!({
            "project_dir": project_str,
            "composition_id": "comp-timed",
            "preset_id": PRESET_ID_9_16
        }),
    );
    assert_mutation_result(&preset, 2);
    wait_for_ws_diff(&mut ws, &project_str, 2).await;
    let (_, project) = load_project_dir(&project_dir).expect("load after preset");
    assert_eq!(
        read_applied_platform_preset(&project, "comp-timed")
            .expect("read preset")
            .expect("preset present")
            .aspect_ratio,
        "9:16"
    );

    let caption = mcp_ok(
        port,
        &token,
        MCP_TOOL_APPLY_CAPTION_STYLE,
        json!({
            "project_dir": project_str,
            "composition_id": "comp-timed",
            "track_id": "track-captions",
            "preset_id": CAPTION_STYLE_WORD_HIGHLIGHT_ID
        }),
    );
    assert_mutation_result(&caption, 3);
    wait_for_ws_diff(&mut ws, &project_str, 3).await;
    let (_, project) = load_project_dir(&project_dir).expect("load after caption");
    assert!(
        read_applied_caption_styles(&project)
            .expect("read caption styles")
            .expect("caption ext present")
            .tracks
            .get("comp-timed")
            .and_then(|tracks| tracks.get("track-captions"))
            .is_some()
    );

    let filter = mcp_ok(
        port,
        &token,
        MCP_TOOL_APPLY_SHADER_FILTER,
        json!({
            "project_dir": project_str,
            "shader_id": SHADER_FILTER_COLOR_GRADE_ID,
            "target": {
                "target_kind": "track_clip",
                "composition_id": "comp-timed",
                "track_id": "track-video",
                "clip_id": "clip-video-main"
            },
            "binding_id": "filter-agent",
            "params": {}
        }),
    );
    assert_mutation_result(&filter, 4);
    wait_for_ws_diff(&mut ws, &project_str, 4).await;
    let (_, project) = load_project_dir(&project_dir).expect("load after filter");
    let shaders = read_shader_effects_ext(&project)
        .expect("read shader effects")
        .expect("shader ext present");
    assert!(
        shaders
            .clip_filters
            .get("comp-timed")
            .and_then(|tracks| tracks.get("track-video"))
            .and_then(|clips| clips.get("clip-video-main"))
            .is_some_and(|chain| chain.iter().any(|b| b.id == "filter-agent"))
    );

    let transition = mcp_ok(
        port,
        &token,
        MCP_TOOL_APPLY_CLIP_TRANSITION,
        json!({
            "project_dir": project_str,
            "shader_id": SHADER_TRANSITION_CROSSFADE_ID,
            "composition_id": "comp-timed",
            "from_track_id": "track-video",
            "from_clip_id": "clip-video-main",
            "to_track_id": "track-ov",
            "to_clip_id": "clip-ov",
            "transition_id": "transition-agent",
            "params": {}
        }),
    );
    assert_mutation_result(&transition, 5);
    wait_for_ws_diff(&mut ws, &project_str, 5).await;
    let (_, project) = load_project_dir(&project_dir).expect("load after transition");
    let shaders = read_shader_effects_ext(&project)
        .expect("read shader effects")
        .expect("shader ext present");
    assert!(
        shaders
            .transitions
            .get("comp-timed")
            .is_some_and(|list| list.iter().any(|t| t.id == "transition-agent"))
    );
    assert!(
        project.ext.contains_key(CAPTION_STYLE_EXT_NAMESPACE)
            && project.ext.contains_key(SHADER_EFFECTS_EXT_NAMESPACE)
    );

    let template = mcp_ok(
        port,
        &token,
        MCP_TOOL_INSTANTIATE_COPY_TEMPLATE,
        json!({
            "project_dir": project_str,
            "deliverable_id": "deliv-reel",
            "template_id": COPY_TEMPLATE_TIKTOK_HOOK_ID,
            "copy_doc_id": "copy-template",
            "title": "Agent Hook",
            "path": "docs/agent-hook.md",
            "language": "es",
            "overwrite_existing": true
        }),
    );
    assert_mutation_result(&template, 6);
    wait_for_ws_diff(&mut ws, &project_str, 6).await;
    let (_, project) = load_project_dir(&project_dir).expect("load after template");
    assert!(
        project.deliverables["deliv-reel"]
            .copy_docs
            .iter()
            .any(|d| d.id == "copy-template" && d.path == "docs/agent-hook.md")
    );
    assert!(
        !read_copy_doc(&project_dir, "docs/agent-hook.md")
            .expect("read template doc")
            .is_empty()
    );

    // 4. evaluate_copy_guide supports content, path, and deliverable/copy-doc forms + platform_id.
    let eval_content = mcp_ok(
        port,
        &token,
        MCP_TOOL_EVALUATE_COPY_GUIDE,
        json!({
            "content": "Short launch hook with #zonda",
            "platform_id": COPY_GUIDE_TIKTOK_ID
        }),
    );
    let evals = eval_content["evaluations"]
        .as_array()
        .unwrap_or_else(|| panic!("missing evaluations: {eval_content}"));
    assert_eq!(evals.len(), 1);
    assert_eq!(evals[0]["platform_id"], COPY_GUIDE_TIKTOK_ID);

    let eval_path = mcp_ok(
        port,
        &token,
        MCP_TOOL_EVALUATE_COPY_GUIDE,
        json!({
            "project_dir": project_str,
            "copy_doc_path": "docs/brief.md",
            "platform_id": COPY_GUIDE_TIKTOK_ID
        }),
    );
    assert_eq!(eval_path["copy_doc_path"], "docs/brief.md");
    assert_eq!(eval_path["evaluations"].as_array().map(Vec::len), Some(1));

    let eval_doc = mcp_ok(
        port,
        &token,
        MCP_TOOL_EVALUATE_COPY_GUIDE,
        json!({
            "project_dir": project_str,
            "deliverable_id": "deliv-reel",
            "copy_doc_id": "copy-template"
        }),
    );
    assert_eq!(eval_doc["copy_doc_path"], "docs/agent-hook.md");
    assert!(
        eval_doc["evaluations"]
            .as_array()
            .is_some_and(|arr| arr.len() >= 6),
        "evaluating without platform_id must evaluate all active guides: {eval_doc}"
    );

    // 5. create_snapshot / list_snapshots / undo / redo / restore_snapshot over MCP.
    let created = mcp_ok(
        port,
        &token,
        MCP_TOOL_CREATE_SNAPSHOT,
        json!({ "project_dir": project_str, "label": "MCP pre-undo" }),
    );
    let snapshot_id = find_key_recursive(&created, "snapshot_id")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("create_snapshot missing snapshot_id: {created}"))
        .to_string();
    let listed = mcp_ok(
        port,
        &token,
        MCP_TOOL_LIST_SNAPSHOTS,
        json!({ "project_dir": project_str }),
    );
    assert!(
        snapshot_ids(&listed).contains(&snapshot_id),
        "list_snapshots must include {snapshot_id}: {listed}"
    );

    let undo = mcp_ok(
        port,
        &token,
        MCP_TOOL_UNDO,
        json!({ "project_dir": project_str }),
    );
    let undo_diff = assert_mutation_result(&undo, 7);
    assert_eq!(undo_diff.kind, zonda_proto::DiffKind::Undo);
    wait_for_ws_diff(&mut ws, &project_str, 7).await;
    let (_, project) = load_project_dir(&project_dir).expect("load after undo");
    assert!(
        project.deliverables["deliv-reel"]
            .copy_docs
            .iter()
            .all(|d| d.id != "copy-template")
    );

    let redo = mcp_ok(
        port,
        &token,
        MCP_TOOL_REDO,
        json!({ "project_dir": project_str }),
    );
    let redo_diff = assert_mutation_result(&redo, 8);
    assert_eq!(redo_diff.kind, zonda_proto::DiffKind::Redo);
    wait_for_ws_diff(&mut ws, &project_str, 8).await;
    let (_, project) = load_project_dir(&project_dir).expect("load after redo");
    assert!(
        project.deliverables["deliv-reel"]
            .copy_docs
            .iter()
            .any(|d| d.id == "copy-template")
    );

    let restored = mcp_ok(
        port,
        &token,
        MCP_TOOL_RESTORE_SNAPSHOT,
        json!({ "project_dir": project_str, "snapshot_id": snapshot_id }),
    );
    assert_mutation_result(&restored, 9);
    wait_for_ws_diff(&mut ws, &project_str, 9).await;
    let (_, project) = load_project_dir(&project_dir).expect("load after restore");
    assert!(
        project.deliverables["deliv-reel"]
            .copy_docs
            .iter()
            .any(|d| d.id == "copy-template")
    );
    assert!(
        read_shader_effects_ext(&project)
            .expect("read shaders")
            .is_some()
    );

    // 6. Invalid IDs, unknown kinds, traversal, and bad copy-guide combinations are rejected.
    let rev_before_rejections = client.snapshot(&project_dir).await.expect("snap").revision;
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_LIST_PLUGINS,
        json!({ "project_dir": project_str, "kind": "not-a-real-kind" }),
        "unknown list_plugins kind",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_APPLY_BRAND_KIT,
        json!({ "project_dir": project_str, "brand_kit_id": "missing.brand" }),
        "unknown brand kit id",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_APPLY_PLATFORM_PRESET,
        json!({ "project_dir": project_str, "composition_id": "comp-timed", "preset_id": "999:1" }),
        "unknown platform preset",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_APPLY_CAPTION_STYLE,
        json!({
            "project_dir": project_str,
            "composition_id": "comp-timed",
            "track_id": "missing-track",
            "preset_id": CAPTION_STYLE_WORD_HIGHLIGHT_ID
        }),
        "missing caption track",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_APPLY_SHADER_FILTER,
        json!({
            "project_dir": project_str,
            "shader_id": "missing-shader",
            "target": {
                "target_kind": "track_clip",
                "composition_id": "comp-timed",
                "track_id": "track-video",
                "clip_id": "clip-video-main"
            },
            "params": {}
        }),
        "unknown shader id",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_APPLY_CLIP_TRANSITION,
        json!({
            "project_dir": project_str,
            "shader_id": SHADER_TRANSITION_CROSSFADE_ID,
            "composition_id": "comp-timed",
            "from_track_id": "track-video",
            "from_clip_id": "clip-video-main",
            "to_track_id": "track-captions",
            "to_clip_id": "cap-0",
            "params": {}
        }),
        "caption track transition",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_INSTANTIATE_COPY_TEMPLATE,
        json!({
            "project_dir": project_str,
            "deliverable_id": "deliv-reel",
            "template_id": "missing-template"
        }),
        "unknown copy template",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_EVALUATE_COPY_GUIDE,
        json!({
            "project_dir": project_str,
            "content": "hello",
            "copy_doc_path": "docs/brief.md"
        }),
        "copy guide with two content sources",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_EVALUATE_COPY_GUIDE,
        json!({
            "project_dir": project_str,
            "copy_doc_path": "docs/../escape.md"
        }),
        "copy guide traversal path",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_EVALUATE_COPY_GUIDE,
        json!({ "content": "hello", "platform_id": "unknown-platform" }),
        "unknown copy guide platform",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_RESTORE_SNAPSHOT,
        json!({ "project_dir": project_str, "snapshot_id": "snap-999999" }),
        "unknown snapshot id",
    );
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_DESCRIBE_COMMANDS,
        json!({ "project_dir": "../outside" }),
        "traversal project_dir",
    );
    assert_eq!(
        client.snapshot(&project_dir).await.expect("snap").revision,
        rev_before_rejections,
        "rejected MCP calls must not mutate project state"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn turn_scoped_mcp_session_token_mutating_tools_capture_exact_pre_and_post_snapshots() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = seed_plugins_project(&projects_dir.join("turn-snapshots-project"));
    let project_str = project_dir.to_string_lossy().into_owned();
    fs::create_dir_all(&config_dir).expect("mkdir config");

    let script_path = tmp.path().join("history_turn_script.json");
    let script = json!({
        "steps": [
            {
                "id": "inspect",
                "title": "Inspect Project via session-scoped MCP token",
                "kind": "read",
                "tool": "inspect_project",
                "arguments": {}
            },
            {
                "id": "brand",
                "title": "Apply Brand Kit",
                "kind": "edit",
                "tool": MCP_TOOL_APPLY_BRAND_KIT,
                "arguments": { "brand_kit_id": BUILTIN_BRAND_KIT_STUDIO_ID }
            },
            {
                "id": "preset",
                "title": "Apply 9:16 Platform Preset",
                "kind": "edit",
                "tool": MCP_TOOL_APPLY_PLATFORM_PRESET,
                "arguments": { "composition_id": "comp-timed", "preset_id": PRESET_ID_9_16 }
            },
            {
                "id": "undo",
                "title": "Undo preset edit",
                "kind": "edit",
                "tool": MCP_TOOL_UNDO,
                "arguments": {}
            },
            {
                "id": "redo",
                "title": "Redo preset edit",
                "kind": "edit",
                "tool": MCP_TOOL_REDO,
                "arguments": {}
            },
            {
                "id": "snapshot",
                "title": "Create named snapshot",
                "kind": "edit",
                "tool": MCP_TOOL_CREATE_SNAPSHOT,
                "arguments": { "label": "agent checkpoint" }
            },
            {
                "id": "list-snapshots",
                "title": "List snapshots",
                "kind": "read",
                "tool": MCP_TOOL_LIST_SNAPSHOTS,
                "arguments": {}
            }
        ]
    });
    fs::write(
        &script_path,
        serde_json::to_string_pretty(&script).expect("serialize script"),
    )
    .expect("write script");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _ = ws.next_message().await.expect("hello").expect("decode");

    let started = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("turn-snapshots-thread".to_string()),
            title: Some("Turn Snapshots Thread".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start chat thread");
    assert_eq!(started.thread.id, "turn-snapshots-thread");

    let prompt = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: "turn-snapshots-thread".to_string(),
            prompt: "[mcp-script] Exercise MCP history via session token".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send scripted prompt");

    let (events, saw_ws_diff) = wait_for_chat_turn(
        &mut ws,
        &project_str,
        "turn-snapshots-thread",
        &prompt.turn_id,
    )
    .await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::TurnCompleted {
                stop_reason: StopReason::EndTurn
            }
        )),
        "scripted MCP history turn must complete with EndTurn: {events:?}"
    );
    assert!(
        saw_ws_diff,
        "session-token MCP mutations must broadcast live WS Diffs"
    );

    let thread = client
        .get_chat_thread(&project_dir, "turn-snapshots-thread")
        .await
        .expect("load thread")
        .thread;
    assert_eq!(thread.turns.len(), 1);
    assert_eq!(thread.turns[0].status, zonda_acp::TurnStatus::Completed);
    assert_eq!(thread.turns[0].steps.len(), 7);

    let mut snapshots = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        snapshots = client
            .list_time_travel_snapshots(&project_dir)
            .await
            .expect("list snapshots")
            .snapshots;
        let auto_count = snapshots
            .iter()
            .filter(|s| s.kind == SnapshotKind::Auto)
            .count();
        if auto_count == 2 || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let autos: Vec<_> = snapshots
        .iter()
        .filter(|s| s.kind == SnapshotKind::Auto)
        .collect();
    assert_eq!(
        autos.len(),
        2,
        "expected exactly 2 automatic snapshots (pre-turn + post-turn): {snapshots:?}"
    );
    let pre = autos
        .iter()
        .find(|s| s.label.contains("pre-turn"))
        .unwrap_or_else(|| panic!("missing pre-turn snapshot: {snapshots:?}"));
    let post = autos
        .iter()
        .find(|s| s.label.contains("post-turn"))
        .unwrap_or_else(|| panic!("missing post-turn snapshot: {snapshots:?}"));
    assert_eq!(pre.revision, 0);
    assert!(post.revision > pre.revision);
    assert!(
        snapshots
            .iter()
            .any(|s| s.kind == SnapshotKind::Named && s.label == "agent checkpoint"),
        "explicit create_snapshot step must create named snapshot: {snapshots:?}"
    );

    let (_, project) = load_project_dir(&project_dir).expect("load persisted project");
    assert!(
        read_applied_brand_kit(&project)
            .expect("read brand")
            .is_some()
    );
    assert_eq!(
        read_applied_platform_preset(&project, "comp-timed")
            .expect("read preset")
            .expect("preset present")
            .aspect_ratio,
        "9:16"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

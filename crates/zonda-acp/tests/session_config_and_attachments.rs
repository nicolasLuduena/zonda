//! Frozen acceptance tests for Issue #111 (`zonda-acp`):
//! - Bounded ACP `PromptCapabilities`, `configOptions`, and legacy `models`/`modes` parsing
//! - `AcpSession::session_config`, `set_config_option` (modern & legacy), and Model->Effort refresh
//! - `AgentEvent::ConfigOptionsUpdated` and `AgentEvent::CurrentModeUpdated`
//! - Capability-gated `PromptContentBlock` encoding and outbound prompt bounds
//! - Backward-compatible `.zonda/chats/` persistence of `ChatTurn.attachments` (no base64 blobs)
//!   and `ChatThread.preferences`
//! - `zonda-mock-acp --config-mode full|legacy|none`, `[acp-echo-config]`, `[permission-risky]`,
//!   `[permission-reject-only]`, and attachment block-kind echoing

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AcpError, AcpLimits, AcpSession, AgentEvent, AgentProfile, AgentProfileKind,
    AttachmentBlockKind, AttachmentSourceKind, CHAT_SCHEMA_VERSION, ChatAttachmentRecord,
    ChatStore, ChatThread, ChatThreadPreferences, ChatTurn, DEFAULT_MAX_ACP_MESSAGE_BYTES,
    DEFAULT_MAX_OUTBOUND_PROMPT_BYTES, FallbackPermissionPolicy, LEGACY_MODE_CONFIG_ID,
    LEGACY_MODEL_CONFIG_ID, MAX_ATTACHMENTS_PER_PROMPT, MAX_AUDIO_ATTACHMENT_BYTES,
    MAX_CONFIG_CHOICES, MAX_CONFIG_DESC_BYTES, MAX_CONFIG_ID_BYTES, MAX_CONFIG_LABEL_BYTES,
    MAX_CONFIG_OPTIONS, MAX_IMAGE_ATTACHMENT_BYTES, MAX_TEXT_ATTACHMENT_BYTES, PermissionDecision,
    PermissionOptionKind, PermissionRequest, PromptCapabilities, PromptContentBlock,
    PromptTurnHandle, SessionConfigCategory, SessionConfigChoice, SessionConfigMechanism,
    SessionConfigOption, SessionConfigState, StopReason, TurnItem, TurnStatus, detect_mime_type,
    encode_attachment_from_path, encode_text_attachment, path_to_file_uri,
};

const STEP_TIMEOUT: Duration = Duration::from_secs(10);

fn mock_acp_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zonda-mock-acp"))
}

async fn spawn_mock_with_mode(tmp: &TempDir, mode: &str) -> AcpSession {
    let profile = AgentProfile::custom(
        AgentProfileKind::Mock,
        mock_acp_bin(),
        vec!["--config-mode".to_string(), mode.to_string()],
    );
    AcpSession::spawn(&profile, tmp.path(), Vec::new())
        .await
        .expect("spawn mock agent")
}

async fn next_item(turn: &mut PromptTurnHandle) -> Option<TurnItem> {
    tokio::time::timeout(STEP_TIMEOUT, turn.next_item())
        .await
        .expect("turn item arrives in time")
        .map(|item| item.expect("turn item is not an error"))
}

async fn read_until_permission(turn: &mut PromptTurnHandle) -> PermissionRequest {
    loop {
        match next_item(turn).await.expect("turn asks before ending") {
            TurnItem::Permission(request) => return request,
            TurnItem::Event(_) => {}
        }
    }
}

async fn collect_assistant_text(turn: PromptTurnHandle) -> (String, StopReason) {
    let (events, stop) = tokio::time::timeout(STEP_TIMEOUT, turn.collect_events())
        .await
        .expect("turn completes in time")
        .expect("collect events");
    let text: String = events
        .into_iter()
        .filter_map(|ev| match ev {
            AgentEvent::MessageChunk { text } => Some(text),
            _ => None,
        })
        .collect();
    (text, stop)
}

#[test]
fn bounds_and_limits_preserve_inbound_1mib_and_add_outbound_and_config_caps() {
    assert_eq!(DEFAULT_MAX_ACP_MESSAGE_BYTES, 1_048_576);
    assert_eq!(DEFAULT_MAX_OUTBOUND_PROMPT_BYTES, 16 * 1024 * 1024);
    assert_eq!(MAX_ATTACHMENTS_PER_PROMPT, 12);
    assert_eq!(MAX_IMAGE_ATTACHMENT_BYTES, 4 * 1024 * 1024);
    assert_eq!(MAX_AUDIO_ATTACHMENT_BYTES, 4 * 1024 * 1024);
    assert_eq!(MAX_TEXT_ATTACHMENT_BYTES, 128 * 1024);
    assert_eq!(MAX_CONFIG_OPTIONS, 32);
    assert_eq!(MAX_CONFIG_CHOICES, 128);
    assert_eq!(MAX_CONFIG_ID_BYTES, 128);
    assert_eq!(MAX_CONFIG_LABEL_BYTES, 160);
    assert_eq!(MAX_CONFIG_DESC_BYTES, 320);

    let limits = AcpLimits::default();
    assert_eq!(limits.max_message_bytes, DEFAULT_MAX_ACP_MESSAGE_BYTES);
    assert_eq!(
        limits.max_outbound_prompt_bytes,
        DEFAULT_MAX_OUTBOUND_PROMPT_BYTES
    );

    assert_eq!(LEGACY_MODEL_CONFIG_ID, "__legacy_model__");
    assert_eq!(LEGACY_MODE_CONFIG_ID, "__legacy_mode__");
}

#[test]
fn bounded_session_config_parsing_modern_grouped_effort_fallback_legacy_and_preference() {
    // 1. Modern `configOptions`: grouped choices, effort ID fallback (`reasoning_effort` / `effort`),
    //    mode, and extra option.
    let modern_payload = json!({
        "sessionId": "s-1",
        "configOptions": [
            {
                "id": "model",
                "name": "Model",
                "description": "Choose the active model",
                "category": "model",
                "type": "select",
                "currentValue": "sonnet-4",
                "options": [
                    {
                        "group": "Anthropic",
                        "options": [
                            { "value": "sonnet-4", "name": "Sonnet 4", "description": "Balanced" },
                            { "value": "opus-4", "name": "Opus 4", "description": "Deep reasoning" }
                        ]
                    },
                    {
                        "group": "Fast",
                        "options": [
                            { "value": "flash-lite", "name": "Flash Lite" }
                        ]
                    }
                ]
            },
            {
                "id": "reasoning_effort",
                "name": "Reasoning Effort",
                "type": "select",
                "currentValue": "high",
                "options": [
                    { "value": "low", "name": "Low" },
                    { "value": "high", "name": "High" }
                ]
            },
            {
                "id": "mode",
                "name": "Mode",
                "category": "mode",
                "type": "select",
                "currentValue": "ask",
                "options": [
                    { "value": "ask", "name": "Ask" },
                    { "value": "plan", "name": "Plan" },
                    { "value": "code", "name": "Code" }
                ]
            },
            {
                "id": "tone",
                "name": "Tone",
                "type": "select",
                "currentValue": "direct",
                "options": [
                    { "value": "direct", "name": "Direct" }
                ]
            }
        ],
        // Legacy fields covering the same categories must NOT duplicate modern configOptions.
        "models": {
            "currentModelId": "legacy-ignored",
            "availableModels": [
                { "modelId": "legacy-ignored", "name": "Legacy Ignored" }
            ]
        },
        "modes": {
            "currentModeId": "legacy-mode-ignored",
            "availableModes": [
                { "id": "legacy-mode-ignored", "name": "Legacy Mode Ignored" }
            ]
        }
    });

    let mut state = SessionConfigState::parse_from_session_new(&modern_payload);
    assert_eq!(state.options.len(), 4);

    let model = state.model_option().expect("model option");
    assert_eq!(model.id, "model");
    assert_eq!(model.category, SessionConfigCategory::Model);
    assert_eq!(model.mechanism, SessionConfigMechanism::ConfigOption);
    assert_eq!(model.current_value, "sonnet-4");
    assert_eq!(model.options.len(), 3);
    assert_eq!(model.options[0].group.as_deref(), Some("Anthropic"));
    assert_eq!(model.options[2].group.as_deref(), Some("Fast"));

    // Effort ID fallback (`reasoning_effort` without explicit `category: "thought_level"`)
    let effort = state
        .effort_option()
        .expect("effort option via id fallback");
    assert_eq!(effort.id, "reasoning_effort");
    assert_eq!(effort.category, SessionConfigCategory::ThoughtLevel);
    assert_eq!(effort.current_value, "high");

    // Also verify `"effort"` ID fallback via `parse_config_options_array`.
    let effort_id_opts = SessionConfigState::parse_config_options_array(&json!([
        {
            "id": "effort",
            "name": "Effort",
            "type": "select",
            "currentValue": "medium",
            "options": [
                { "value": "low", "name": "Low" },
                { "value": "medium", "name": "Medium" }
            ]
        }
    ]));
    assert_eq!(effort_id_opts.len(), 1);
    assert_eq!(
        effort_id_opts[0].category,
        SessionConfigCategory::ThoughtLevel
    );

    let mode = state.mode_option().expect("mode option");
    assert_eq!(mode.id, "mode");
    assert_eq!(mode.category, SessionConfigCategory::Mode);
    assert_eq!(mode.mechanism, SessionConfigMechanism::ConfigOption);
    assert_eq!(mode.current_value, "ask");

    let other = state.find_option("tone").expect("other option");
    assert_eq!(other.category, SessionConfigCategory::Other);

    // `apply_current_mode_update` updates a known mode and ignores an unknown mode.
    assert!(state.apply_current_mode_update("plan"));
    assert_eq!(
        state.mode_option().map(|o| o.current_value.as_str()),
        Some("plan")
    );
    assert!(!state.apply_current_mode_update("nonexistent-mode"));
    assert_eq!(
        state.mode_option().map(|o| o.current_value.as_str()),
        Some("plan")
    );

    // 2. Legacy-only `models` and `modes` fallback.
    let legacy_payload = json!({
        "sessionId": "s-legacy",
        "models": {
            "currentModelId": "sonnet-4",
            "availableModels": [
                { "modelId": "sonnet-4", "name": "Sonnet 4", "description": "Default" },
                { "modelId": "opus-4", "name": "Opus 4" }
            ]
        },
        "modes": {
            "currentModeId": "code",
            "availableModes": [
                { "id": "code", "name": "Code" },
                { "id": "plan", "name": "Plan" }
            ]
        }
    });
    let legacy = SessionConfigState::parse_from_session_new(&legacy_payload);
    let legacy_model = legacy.model_option().expect("legacy model");
    assert_eq!(legacy_model.id, LEGACY_MODEL_CONFIG_ID);
    assert_eq!(legacy_model.mechanism, SessionConfigMechanism::LegacyModel);
    assert_eq!(legacy_model.current_value, "sonnet-4");
    assert_eq!(legacy_model.options.len(), 2);

    let legacy_mode = legacy.mode_option().expect("legacy mode");
    assert_eq!(legacy_mode.id, LEGACY_MODE_CONFIG_ID);
    assert_eq!(legacy_mode.mechanism, SessionConfigMechanism::LegacyMode);
    assert_eq!(legacy_mode.current_value, "code");
    assert_eq!(legacy_mode.options.len(), 2);
    assert!(legacy.effort_option().is_none());

    // 3. Adversarial bounds: > MAX_CONFIG_OPTIONS options, > MAX_CONFIG_CHOICES choices,
    //    oversized IDs / labels / descriptions.
    let mut huge_choices = Vec::new();
    for i in 0..(MAX_CONFIG_CHOICES + 25) {
        huge_choices.push(json!({
            "value": format!("val-{i}"),
            "name": format!("Choice {} {}", i, "L".repeat(MAX_CONFIG_LABEL_BYTES + 40)),
            "description": "D".repeat(MAX_CONFIG_DESC_BYTES + 80)
        }));
    }
    let mut huge_options = Vec::new();
    // Oversized option ID must be skipped safely.
    huge_options.push(json!({
        "id": "x".repeat(MAX_CONFIG_ID_BYTES + 16),
        "name": "Too long ID",
        "type": "select",
        "currentValue": "a",
        "options": [{ "value": "a", "name": "A" }]
    }));
    for i in 0..(MAX_CONFIG_OPTIONS + 12) {
        huge_options.push(json!({
            "id": format!("opt-{i}"),
            "name": format!("Option {} {}", i, "N".repeat(MAX_CONFIG_LABEL_BYTES + 32)),
            "description": "B".repeat(MAX_CONFIG_DESC_BYTES + 64),
            "type": "select",
            "currentValue": "val-0",
            "options": huge_choices
        }));
    }

    let bounded = SessionConfigState::parse_config_options_array(&Value::Array(huge_options));
    assert_eq!(bounded.len(), MAX_CONFIG_OPTIONS);
    for opt in &bounded {
        assert!(opt.id.len() <= MAX_CONFIG_ID_BYTES);
        assert!(opt.name.len() <= MAX_CONFIG_LABEL_BYTES);
        if let Some(desc) = &opt.description {
            assert!(desc.len() <= MAX_CONFIG_DESC_BYTES);
        }
        assert!(opt.options.len() <= MAX_CONFIG_CHOICES);
        for choice in &opt.options {
            assert!(choice.value.len() <= MAX_CONFIG_ID_BYTES);
            assert!(choice.name.len() <= MAX_CONFIG_LABEL_BYTES);
            if let Some(desc) = &choice.description {
                assert!(desc.len() <= MAX_CONFIG_DESC_BYTES);
            }
        }
    }

    // 4. AgentEvent new variants + FallbackPermissionPolicy serde roundtrips.
    assert_eq!(
        FallbackPermissionPolicy::default(),
        FallbackPermissionPolicy::Ask
    );
    assert_eq!(
        serde_json::to_string(&FallbackPermissionPolicy::Ask).expect("ser ask"),
        "\"ask\""
    );
    assert_eq!(
        serde_json::to_string(&FallbackPermissionPolicy::AutoApprove).expect("ser auto"),
        "\"auto_approve\""
    );

    let cfg_event = AgentEvent::ConfigOptionsUpdated {
        config: SessionConfigState {
            options: vec![SessionConfigOption {
                id: "model".to_string(),
                name: "Model".to_string(),
                description: None,
                category: SessionConfigCategory::Model,
                mechanism: SessionConfigMechanism::ConfigOption,
                current_value: "opus-4".to_string(),
                options: vec![SessionConfigChoice {
                    value: "opus-4".to_string(),
                    name: "Opus 4".to_string(),
                    description: None,
                    group: None,
                }],
            }],
        },
    };
    let cfg_json = serde_json::to_string(&cfg_event).expect("ser ConfigOptionsUpdated");
    assert_eq!(
        serde_json::from_str::<AgentEvent>(&cfg_json).expect("de ConfigOptionsUpdated"),
        cfg_event
    );

    let mode_event = AgentEvent::CurrentModeUpdated {
        mode_id: "plan".to_string(),
    };
    let mode_json = serde_json::to_string(&mode_event).expect("ser CurrentModeUpdated");
    assert_eq!(
        serde_json::from_str::<AgentEvent>(&mode_json).expect("de CurrentModeUpdated"),
        mode_event
    );
}

#[test]
fn capability_gated_attachment_encoding_and_bounds() {
    assert_eq!(
        AsRef::<str>::as_ref(&detect_mime_type(Path::new("poster.png"))),
        "image/png"
    );
    assert_eq!(
        AsRef::<str>::as_ref(&detect_mime_type(Path::new("photo.jpg"))),
        "image/jpeg"
    );
    assert_eq!(
        AsRef::<str>::as_ref(&detect_mime_type(Path::new("clip.wav"))),
        "audio/wav"
    );
    assert_eq!(
        AsRef::<str>::as_ref(&detect_mime_type(Path::new("script.md"))),
        "text/markdown"
    );
    assert_eq!(
        AsRef::<str>::as_ref(&detect_mime_type(Path::new("video.mp4"))),
        "video/mp4"
    );

    let tmp = TempDir::new().expect("tempdir");
    let spaced = tmp.path().join("hero shot.png");
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-body";
    fs::write(&spaced, png_bytes).expect("write png");

    let uri = path_to_file_uri(&spaced).expect("path_to_file_uri");
    assert!(
        uri.starts_with("file://"),
        "expected file:// URI, got {uri}"
    );
    assert!(
        uri.contains("hero%20shot.png"),
        "expected percent-encoded space in URI, got {uri}"
    );
    assert!(
        path_to_file_uri(Path::new("/tmp/../escape.png")).is_err(),
        "path_to_file_uri must reject traversal"
    );

    let wav_path = tmp.path().join("voice.wav");
    fs::write(&wav_path, b"RIFF\x24\x00\x00\x00WAVEfmt ").expect("write wav");

    let md_path = tmp.path().join("brief.md");
    fs::write(&md_path, "# Campaign Brief\n\nLaunch Q3.\n").expect("write md");

    let mp4_path = tmp.path().join("cut.mp4");
    fs::write(&mp4_path, b"\x00\x00\x00\x18ftypmp42").expect("write mp4");

    let full_caps = PromptCapabilities {
        image: true,
        audio: true,
        embedded_context: true,
    };
    let no_caps = PromptCapabilities {
        image: false,
        audio: false,
        embedded_context: false,
    };

    // Image with image capability -> Image block; without -> ResourceLink.
    let (img_block, img_rec) = encode_attachment_from_path(
        &spaced,
        AttachmentSourceKind::ProjectSmartMedia,
        &full_caps,
        Some("media-hero".to_string()),
        Some("assets/hero shot.png".to_string()),
    )
    .expect("encode png with caps");
    assert!(matches!(img_block, PromptContentBlock::Image { .. }));
    assert_eq!(img_rec.block_kind, AttachmentBlockKind::Image);
    assert_eq!(img_rec.source_kind, AttachmentSourceKind::ProjectSmartMedia);
    assert_eq!(img_rec.asset_id.as_deref(), Some("media-hero"));
    assert_eq!(img_rec.size_bytes, png_bytes.len() as u64);
    let img_json = img_block.to_acp_json();
    assert_eq!(img_json["type"], "image");
    assert_eq!(img_json["mimeType"], "image/png");
    assert!(
        img_json["data"].as_str().is_some_and(|s| !s.is_empty()),
        "image ACP block must include base64 data"
    );

    let (img_link_block, img_link_rec) = encode_attachment_from_path(
        &spaced,
        AttachmentSourceKind::LocalFile,
        &no_caps,
        None,
        None,
    )
    .expect("encode png without caps");
    assert!(matches!(
        img_link_block,
        PromptContentBlock::ResourceLink { .. }
    ));
    assert_eq!(img_link_rec.block_kind, AttachmentBlockKind::ResourceLink);
    assert_eq!(img_link_block.to_acp_json()["type"], "resource_link");

    // Audio with audio capability -> Audio block; without -> ResourceLink.
    let (aud_block, aud_rec) = encode_attachment_from_path(
        &wav_path,
        AttachmentSourceKind::LocalFile,
        &full_caps,
        None,
        None,
    )
    .expect("encode wav with caps");
    assert!(matches!(aud_block, PromptContentBlock::Audio { .. }));
    assert_eq!(aud_rec.block_kind, AttachmentBlockKind::Audio);
    assert_eq!(aud_block.to_acp_json()["type"], "audio");

    let (aud_link, aud_link_rec) = encode_attachment_from_path(
        &wav_path,
        AttachmentSourceKind::LocalFile,
        &no_caps,
        None,
        None,
    )
    .expect("encode wav without caps");
    assert!(matches!(aud_link, PromptContentBlock::ResourceLink { .. }));
    assert_eq!(aud_link_rec.block_kind, AttachmentBlockKind::ResourceLink);

    // Text/Markdown with embedded_context -> Resource; without -> ResourceLink.
    let (md_block, md_rec) = encode_attachment_from_path(
        &md_path,
        AttachmentSourceKind::LocalFile,
        &full_caps,
        None,
        None,
    )
    .expect("encode md with caps");
    assert!(matches!(md_block, PromptContentBlock::Resource { .. }));
    assert_eq!(md_rec.block_kind, AttachmentBlockKind::Resource);
    let md_json = md_block.to_acp_json();
    assert_eq!(md_json["type"], "resource");
    assert!(
        md_json["resource"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("Campaign Brief"))
    );

    let (doc_block, doc_rec) = encode_text_attachment(
        "brief.md",
        "file:///project/docs/brief.md",
        "text/markdown",
        "# Copy Doc\n\nHook line.",
        AttachmentSourceKind::ProjectCopyDoc,
        &full_caps,
        Some("copy-brief".to_string()),
        Some("docs/brief.md".to_string()),
    )
    .expect("encode_text_attachment with caps");
    assert!(matches!(doc_block, PromptContentBlock::Resource { .. }));
    assert_eq!(doc_rec.block_kind, AttachmentBlockKind::Resource);
    assert_eq!(doc_rec.source_kind, AttachmentSourceKind::ProjectCopyDoc);
    assert_eq!(doc_rec.doc_id.as_deref(), Some("copy-brief"));

    let (doc_link, doc_link_rec) = encode_text_attachment(
        "brief.md",
        "file:///project/docs/brief.md",
        "text/markdown",
        "# Copy Doc\n\nHook line.",
        AttachmentSourceKind::ProjectCopyDoc,
        &no_caps,
        Some("copy-brief".to_string()),
        Some("docs/brief.md".to_string()),
    )
    .expect("encode_text_attachment without caps");
    assert!(matches!(doc_link, PromptContentBlock::ResourceLink { .. }));
    assert_eq!(doc_link_rec.block_kind, AttachmentBlockKind::ResourceLink);

    // Video/binary always degrades to ResourceLink even with full caps.
    let (vid_block, vid_rec) = encode_attachment_from_path(
        &mp4_path,
        AttachmentSourceKind::LocalFile,
        &full_caps,
        None,
        None,
    )
    .expect("encode mp4");
    assert!(matches!(vid_block, PromptContentBlock::ResourceLink { .. }));
    assert_eq!(vid_rec.block_kind, AttachmentBlockKind::ResourceLink);

    // Oversized image (> 4 MiB), oversized audio (> 4 MiB), and oversized text (> 128 KiB)
    // must fall back to ResourceLink rather than embedding giant payloads.
    let big_png = tmp.path().join("huge.png");
    fs::write(&big_png, vec![0u8; MAX_IMAGE_ATTACHMENT_BYTES + 64]).expect("write big png");
    let (big_img_block, big_img_rec) = encode_attachment_from_path(
        &big_png,
        AttachmentSourceKind::LocalFile,
        &full_caps,
        None,
        None,
    )
    .expect("oversized png degrades to resource_link");
    assert!(matches!(
        big_img_block,
        PromptContentBlock::ResourceLink { .. }
    ));
    assert_eq!(big_img_rec.block_kind, AttachmentBlockKind::ResourceLink);

    let big_wav = tmp.path().join("huge.wav");
    fs::write(&big_wav, vec![0u8; MAX_AUDIO_ATTACHMENT_BYTES + 64]).expect("write big wav");
    let (big_aud_block, big_aud_rec) = encode_attachment_from_path(
        &big_wav,
        AttachmentSourceKind::LocalFile,
        &full_caps,
        None,
        None,
    )
    .expect("oversized wav degrades to resource_link");
    assert!(matches!(
        big_aud_block,
        PromptContentBlock::ResourceLink { .. }
    ));
    assert_eq!(big_aud_rec.block_kind, AttachmentBlockKind::ResourceLink);

    let big_text = "a".repeat(MAX_TEXT_ATTACHMENT_BYTES + 64);
    let (big_doc_block, big_doc_rec) = encode_text_attachment(
        "huge.md",
        "file:///project/docs/huge.md",
        "text/markdown",
        &big_text,
        AttachmentSourceKind::ProjectCopyDoc,
        &full_caps,
        Some("copy-huge".to_string()),
        None,
    )
    .expect("oversized text degrades to resource_link");
    assert!(matches!(
        big_doc_block,
        PromptContentBlock::ResourceLink { .. }
    ));
    assert_eq!(big_doc_rec.block_kind, AttachmentBlockKind::ResourceLink);

    // Non-regular file (directory) and traversal path are rejected.
    let dir_err = encode_attachment_from_path(
        tmp.path(),
        AttachmentSourceKind::LocalFile,
        &full_caps,
        None,
        None,
    )
    .expect_err("directory must be rejected");
    assert!(matches!(
        dir_err,
        AcpError::AttachmentRejected { .. } | AcpError::NotAFile { .. }
    ));

    let trav_err = encode_attachment_from_path(
        Path::new("/tmp/../etc/passwd"),
        AttachmentSourceKind::LocalFile,
        &full_caps,
        None,
        None,
    )
    .expect_err("traversal path must be rejected");
    assert!(matches!(
        trav_err,
        AcpError::PathTraversal { .. } | AcpError::AttachmentRejected { .. }
    ));
}

#[test]
fn chat_store_roundtrips_attachments_and_preferences_without_base64_and_loads_legacy_v1() {
    let tmp = TempDir::new().expect("tempdir");
    let store = ChatStore::new(tmp.path()).expect("open chat store");

    let mut thread = ChatThread::new(
        "thread-prefs".to_string(),
        tmp.path().to_string_lossy().into_owned(),
        AgentProfileKind::Mock,
        Some("Composer Thread".to_string()),
        "2026-12-19T00:00:00Z".to_string(),
    )
    .expect("new thread");
    assert_eq!(thread.schema_version, CHAT_SCHEMA_VERSION);
    assert_eq!(CHAT_SCHEMA_VERSION, 1);

    thread.preferences = ChatThreadPreferences {
        model_id: Some("opus-4".to_string()),
        effort_id: Some("max".to_string()),
        mode_id: Some("plan".to_string()),
        fallback_permission_policy: FallbackPermissionPolicy::AutoApprove,
    };
    thread.turns.push(ChatTurn {
        turn_id: "turn-1".to_string(),
        turn_index: 1,
        prompt: "Review these assets".to_string(),
        assistant_text: "Reviewed.".to_string(),
        thought_text: None,
        steps: Vec::new(),
        attachments: vec![
            ChatAttachmentRecord {
                name: "hero.png".to_string(),
                mime_type: "image/png".to_string(),
                size_bytes: 2048,
                source_kind: AttachmentSourceKind::ProjectSmartMedia,
                block_kind: AttachmentBlockKind::Image,
                asset_id: Some("media-hero".to_string()),
                doc_id: None,
                display_path: Some("assets/hero.png".to_string()),
            },
            ChatAttachmentRecord {
                name: "brief.md".to_string(),
                mime_type: "text/markdown".to_string(),
                size_bytes: 512,
                source_kind: AttachmentSourceKind::ProjectCopyDoc,
                block_kind: AttachmentBlockKind::Resource,
                asset_id: None,
                doc_id: Some("copy-brief".to_string()),
                display_path: Some("docs/brief.md".to_string()),
            },
        ],
        status: TurnStatus::Completed,
        stop_reason: Some(StopReason::EndTurn),
        error: None,
        started_at: "2026-12-19T00:00:01Z".to_string(),
        completed_at: Some("2026-12-19T00:00:02Z".to_string()),
        snapshot_link: None,
        diff_summary: None,
    });

    let saved_path = store.save_thread(&thread).expect("save thread");
    let raw_disk = fs::read_to_string(&saved_path).expect("read saved thread json");
    assert!(
        !raw_disk.contains("data_base64"),
        "persisted chat thread must never store inline base64 payloads"
    );

    let reloaded = store.load_thread("thread-prefs").expect("reload thread");
    assert_eq!(reloaded, thread);

    // Backward-compatible load of a pre-Issue-#111 schema v1 JSON file lacking
    // `preferences` and `turns[].attachments`.
    let legacy_json = json!({
        "schema_version": 1,
        "id": "thread-legacy-v1",
        "project_dir": tmp.path().to_string_lossy(),
        "profile": "mock",
        "title": "Legacy Thread",
        "created_at": "2026-12-16T00:00:00Z",
        "updated_at": "2026-12-16T00:00:05Z",
        "turns": [
            {
                "turn_id": "turn-1",
                "turn_index": 1,
                "prompt": "Hello",
                "assistant_text": "Hi",
                "status": "completed",
                "stop_reason": "end_turn",
                "started_at": "2026-12-16T00:00:01Z",
                "completed_at": "2026-12-16T00:00:02Z"
            }
        ]
    });
    fs::write(
        store.chats_dir().join("thread-legacy-v1.json"),
        serde_json::to_string_pretty(&legacy_json).expect("serialize legacy v1"),
    )
    .expect("write legacy v1 thread");

    let loaded_legacy = store
        .load_thread("thread-legacy-v1")
        .expect("load legacy v1 thread");
    assert_eq!(loaded_legacy.schema_version, 1);
    assert_eq!(
        loaded_legacy.preferences,
        ChatThreadPreferences {
            model_id: None,
            effort_id: None,
            mode_id: None,
            fallback_permission_policy: FallbackPermissionPolicy::Ask,
        }
    );
    assert_eq!(loaded_legacy.turns.len(), 1);
    assert!(loaded_legacy.turns[0].attachments.is_empty());
}

#[tokio::test]
async fn mock_acp_full_legacy_and_none_modes_config_switching_attachments_and_permissions() {
    let tmp = TempDir::new().expect("tempdir");

    // --- 1. `--config-mode full` ---
    let full = spawn_mock_with_mode(&tmp, "full").await;
    let init = full.initialize_result();
    assert!(init.prompt_capabilities.image);
    assert!(init.prompt_capabilities.audio);
    assert!(init.prompt_capabilities.embedded_context);

    let cfg0 = full.session_config().await;
    let model0 = cfg0.model_option().expect("full mode exposes model");
    assert_eq!(model0.current_value, "sonnet-4");
    assert_eq!(model0.mechanism, SessionConfigMechanism::ConfigOption);
    let sonnet_effort = cfg0
        .effort_option()
        .expect("sonnet-4 exposes thought_level")
        .clone();
    assert!(!sonnet_effort.options.is_empty());
    let mode0 = cfg0.mode_option().expect("full mode exposes mode").clone();
    assert!(!mode0.options.is_empty());

    // Switching model to `flash-lite` hides the effort option dynamically.
    let cfg_flash = full
        .set_config_option(&model0.id, "flash-lite")
        .await
        .expect("switch to flash-lite");
    assert_eq!(
        cfg_flash.model_option().map(|o| o.current_value.as_str()),
        Some("flash-lite")
    );
    assert!(
        cfg_flash.effort_option().is_none(),
        "flash-lite must hide effort option"
    );
    assert!(full.session_config().await.effort_option().is_none());

    // Switching model to `opus-4` restores effort with opus-specific choices.
    let cfg_opus = full
        .set_config_option(&model0.id, "opus-4")
        .await
        .expect("switch to opus-4");
    assert_eq!(
        cfg_opus.model_option().map(|o| o.current_value.as_str()),
        Some("opus-4")
    );
    let opus_effort = cfg_opus
        .effort_option()
        .expect("opus-4 exposes effort option")
        .clone();
    let opus_effort_vals: Vec<&str> = opus_effort
        .options
        .iter()
        .map(|c| c.value.as_str())
        .collect();
    let sonnet_effort_vals: Vec<&str> = sonnet_effort
        .options
        .iter()
        .map(|c| c.value.as_str())
        .collect();
    assert_ne!(
        opus_effort_vals, sonnet_effort_vals,
        "opus-4 must expose different effort choices than sonnet-4"
    );

    let next_effort = opus_effort
        .options
        .iter()
        .find(|c| c.value != opus_effort.current_value)
        .unwrap_or(&opus_effort.options[0])
        .value
        .clone();
    let cfg_after_effort = full
        .set_config_option(&opus_effort.id, &next_effort)
        .await
        .expect("set effort");
    assert_eq!(
        cfg_after_effort
            .effort_option()
            .map(|o| o.current_value.as_str()),
        Some(next_effort.as_str())
    );

    let next_mode = mode0
        .options
        .iter()
        .find(|c| c.value != mode0.current_value)
        .unwrap_or(&mode0.options[0])
        .value
        .clone();
    let cfg_after_mode = full
        .set_config_option(&mode0.id, &next_mode)
        .await
        .expect("set mode");
    assert_eq!(
        cfg_after_mode
            .mode_option()
            .map(|o| o.current_value.as_str()),
        Some(next_mode.as_str())
    );

    // Invalid option ID and invalid choice value are rejected cleanly.
    let bad_opt = full
        .set_config_option("no-such-option", "whatever")
        .await
        .expect_err("unknown config option must fail");
    assert!(matches!(
        bad_opt,
        AcpError::InvalidConfigOption { .. } | AcpError::RpcError { .. }
    ));

    let bad_val = full
        .set_config_option(&model0.id, "nonexistent-model-999")
        .await
        .expect_err("unknown config value must fail");
    assert!(matches!(
        bad_val,
        AcpError::InvalidConfigOption { .. } | AcpError::RpcError { .. }
    ));

    // `[acp-echo-config]` echoes active model, effort, and mode.
    let turn = full
        .start_prompt("[acp-echo-config]")
        .await
        .expect("start echo config");
    let (echoed, stop) = collect_assistant_text(turn).await;
    assert_eq!(stop, StopReason::EndTurn);
    assert!(
        echoed.contains("opus-4") && echoed.contains(&next_effort) && echoed.contains(&next_mode),
        "expected echoed config to contain opus-4, {next_effort}, {next_mode}; got: {echoed}"
    );

    // `start_prompt_blocks_with_context` delivers Text + Image + Audio + Resource + ResourceLink.
    let blocks = vec![
        PromptContentBlock::Text {
            text: "Inspect all attached media.".to_string(),
        },
        PromptContentBlock::Image {
            data_base64: "iVBORw0KGgo=".to_string(),
            mime_type: "image/png".to_string(),
            uri: Some("file:///tmp/hero.png".to_string()),
        },
        PromptContentBlock::Audio {
            data_base64: "UklGRg==".to_string(),
            mime_type: "audio/wav".to_string(),
        },
        PromptContentBlock::Resource {
            uri: "file:///tmp/brief.md".to_string(),
            mime_type: Some("text/markdown".to_string()),
            text: "# Brief".to_string(),
        },
        PromptContentBlock::ResourceLink {
            uri: "file:///tmp/cut.mp4".to_string(),
            name: "cut.mp4".to_string(),
            mime_type: Some("video/mp4".to_string()),
            size: Some(1024),
            description: None,
        },
    ];
    let block_turn = full
        .start_prompt_blocks_with_context(blocks, None)
        .await
        .expect("start prompt blocks");
    let (block_reply, block_stop) = collect_assistant_text(block_turn).await;
    assert_eq!(block_stop, StopReason::EndTurn);
    for expected_kind in ["image", "audio", "resource", "resource_link"] {
        assert!(
            block_reply.contains(expected_kind),
            "expected mock reply to echo `{expected_kind}`, got: {block_reply}"
        );
    }

    // `[permission-risky]` lists a refusal option FIRST.
    let mut risky_turn = full
        .start_prompt("[permission-risky] delete assets")
        .await
        .expect("start risky prompt");
    let risky_req = read_until_permission(&mut risky_turn).await;
    assert!(
        matches!(
            risky_req.options.first().map(|o| o.kind),
            Some(PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways)
        ),
        "risky permission request must list refusal first, got: {:?}",
        risky_req.options
    );
    full.respond_permission(
        &risky_req.request_id,
        &PermissionDecision::Selected {
            option_id: risky_req.options[0].option_id.clone(),
        },
    )
    .await
    .expect("answer risky permission");
    let (_, risky_stop) = collect_assistant_text(risky_turn).await;
    assert_eq!(risky_stop, StopReason::EndTurn);

    // `[permission-reject-only]` offers NO allow option.
    let mut reject_only_turn = full
        .start_prompt("[permission-reject-only] forbidden op")
        .await
        .expect("start reject-only prompt");
    let reject_only_req = read_until_permission(&mut reject_only_turn).await;
    assert!(
        !reject_only_req.options.is_empty()
            && reject_only_req.options.iter().all(|o| matches!(
                o.kind,
                PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways
            )),
        "reject-only permission must contain only reject options, got: {:?}",
        reject_only_req.options
    );
    full.respond_permission(
        &reject_only_req.request_id,
        &PermissionDecision::Selected {
            option_id: reject_only_req.options[0].option_id.clone(),
        },
    )
    .await
    .expect("answer reject-only permission");
    let (_, ro_stop) = collect_assistant_text(reject_only_turn).await;
    assert_eq!(ro_stop, StopReason::EndTurn);

    full.close().await.expect("close full session");

    // --- 2. `--config-mode legacy` ---
    let legacy = spawn_mock_with_mode(&tmp, "legacy").await;
    let lcfg = legacy.session_config().await;
    let lmodel = lcfg.model_option().expect("legacy model option").clone();
    assert_eq!(lmodel.id, LEGACY_MODEL_CONFIG_ID);
    assert_eq!(lmodel.mechanism, SessionConfigMechanism::LegacyModel);
    let lmode = lcfg.mode_option().expect("legacy mode option").clone();
    assert_eq!(lmode.id, LEGACY_MODE_CONFIG_ID);
    assert_eq!(lmode.mechanism, SessionConfigMechanism::LegacyMode);

    let next_lmodel = lmodel
        .options
        .iter()
        .find(|c| c.value != lmodel.current_value)
        .unwrap_or(&lmodel.options[0])
        .value
        .clone();
    let updated_lmodel = legacy
        .set_config_option(LEGACY_MODEL_CONFIG_ID, &next_lmodel)
        .await
        .expect("set legacy model");
    assert_eq!(
        updated_lmodel
            .model_option()
            .map(|o| o.current_value.as_str()),
        Some(next_lmodel.as_str())
    );

    let next_lmode = lmode
        .options
        .iter()
        .find(|c| c.value != lmode.current_value)
        .unwrap_or(&lmode.options[0])
        .value
        .clone();
    let updated_lmode = legacy
        .set_config_option(LEGACY_MODE_CONFIG_ID, &next_lmode)
        .await
        .expect("set legacy mode");
    assert_eq!(
        updated_lmode
            .mode_option()
            .map(|o| o.current_value.as_str()),
        Some(next_lmode.as_str())
    );

    let lturn = legacy
        .start_prompt("[acp-echo-config]")
        .await
        .expect("legacy echo config");
    let (lecho, lstop) = collect_assistant_text(lturn).await;
    assert_eq!(lstop, StopReason::EndTurn);
    assert!(
        lecho.contains(&next_lmodel) && lecho.contains(&next_lmode),
        "expected legacy echoed config to contain {next_lmodel} and {next_lmode}, got: {lecho}"
    );
    legacy.close().await.expect("close legacy session");

    // --- 3. `--config-mode none` + outbound prompt byte bound enforcement ---
    let mut tight_profile = AgentProfile::custom(
        AgentProfileKind::Mock,
        mock_acp_bin(),
        vec!["--config-mode".to_string(), "none".to_string()],
    );
    tight_profile.limits.max_outbound_prompt_bytes = 512;
    let none = AcpSession::spawn(&tight_profile, tmp.path(), Vec::new())
        .await
        .expect("spawn none session");
    assert!(none.session_config().await.options.is_empty());

    let oversized_err = none
        .start_prompt_blocks_with_context(
            vec![PromptContentBlock::Text {
                text: "x".repeat(1024),
            }],
            None,
        )
        .await
        .expect_err("outbound prompt exceeding max_outbound_prompt_bytes must fail");
    assert!(
        matches!(oversized_err, AcpError::MessageTooLarge { max: 512, .. }),
        "expected MessageTooLarge(max=512), got {oversized_err:?}"
    );
    none.close().await.expect("close none session");
}

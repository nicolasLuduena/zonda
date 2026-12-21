use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AcpError, AcpSession, AgentHost, AgentProfile, AgentProfileKind, HostFuture,
    MCP_TOOL_AUDIO_SYNTH, MCP_TOOL_CREATE_PROJECT, MCP_TOOL_DELETE_PROJECT,
    MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_GENERATE_IMAGE, MCP_TOOL_INPAINT_EDIT,
    MCP_TOOL_INSPECT_COPY_DOCS, MCP_TOOL_INSPECT_DELIVERABLE, MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
    MCP_TOOL_INSPECT_PROJECT, MCP_TOOL_INSPECT_TRANSCRIPT, MCP_TOOL_LIST_PROJECTS,
    MCP_TOOL_MATTE_SEGMENT, MCP_TOOL_MEDIA_JOB_CANCEL, MCP_TOOL_MEDIA_JOB_STATUS,
    MCP_TOOL_OPEN_PROJECT,
    MCP_TOOL_RELOAD_PLUGINS, MCP_TOOL_RENDER_FRAME, MCP_TOOL_RUN_MEDIA_TOOL,
    MCP_TOOL_SWITCH_PROJECT, MCP_TOOL_VIDEO_GEN, McpServerConfig, McpTransport, RenderFrameRequest,
    RenderFrameResult,
    StopReason, TurnSnapshotContext, ZONDA_MCP_SERVER_NAME, ZONDA_MCP_TOOL_NAMES,
    build_zonda_mcp_server_config, zonda_mcp_tool_descriptors,
};
use zonda_proto::{Command, DiffKind, DiffOp, DocumentDiff, Transaction};

fn mock_acp_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zonda-mock-acp"))
}

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-acp sits two levels below repo root")
        .to_path_buf()
}

struct StubHost;

impl AgentHost for StubHost {
    fn inspect_project<'a>(&'a self, project_dir: &'a Path) -> HostFuture<'a, Value> {
        let dir = project_dir.to_string_lossy().into_owned();
        Box::pin(async move { Ok(json!({ "project_dir": dir, "revision": 0 })) })
    }

    fn inspect_deliverable<'a>(
        &'a self,
        project_dir: &'a Path,
        deliverable_id: &'a str,
    ) -> HostFuture<'a, Value> {
        let dir = project_dir.to_string_lossy().into_owned();
        let id = deliverable_id.to_string();
        Box::pin(async move { Ok(json!({ "project_dir": dir, "deliverable_id": id })) })
    }

    fn inspect_copy_docs<'a>(
        &'a self,
        project_dir: &'a Path,
        path: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        let dir = project_dir.to_string_lossy().into_owned();
        let filter = path.map(ToOwned::to_owned);
        Box::pin(async move { Ok(json!({ "project_dir": dir, "filter": filter, "docs": [] })) })
    }

    fn inspect_transcript<'a>(
        &'a self,
        project_dir: &'a Path,
        media_id: Option<&'a str>,
        path: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        let dir = project_dir.to_string_lossy().into_owned();
        let media = media_id.map(ToOwned::to_owned);
        let p = path.map(ToOwned::to_owned);
        Box::pin(async move {
            Ok(json!({
                "project_dir": dir,
                "media_id": media,
                "path": p,
                "transcripts": []
            }))
        })
    }

    fn dispatch_transaction<'a>(
        &'a self,
        _project_dir: &'a Path,
        transaction: Transaction,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, DocumentDiff> {
        Box::pin(async move {
            Ok(DocumentDiff {
                base_revision: 0,
                revision: 1,
                kind: DiffKind::Commit,
                label: transaction.label,
                ops: vec![DiffOp::CopyDocUpdated {
                    path: "docs/caption.md".to_string(),
                    old_content: None,
                    new_content: Some("Updated".to_string()),
                }],
            })
        })
    }

    fn run_media_tool<'a>(
        &'a self,
        project_dir: &'a Path,
        tool_name: &'a str,
        args: Value,
    ) -> HostFuture<'a, Value> {
        let dir = project_dir.to_string_lossy().into_owned();
        let tool = tool_name.to_string();
        Box::pin(async move { Ok(json!({ "project_dir": dir, "tool": tool, "args": args })) })
    }

    fn reload_plugins<'a>(&'a self, project_dir: Option<&'a Path>) -> HostFuture<'a, Value> {
        let dir = project_dir.map(|p| p.to_string_lossy().into_owned());
        Box::pin(async move { Ok(json!({ "project_dir": dir, "plugins": [] })) })
    }

    fn render_frame<'a>(
        &'a self,
        project_dir: &'a Path,
        request: RenderFrameRequest,
    ) -> HostFuture<'a, RenderFrameResult> {
        let dir = project_dir.to_string_lossy().into_owned();
        Box::pin(async move {
            Ok(RenderFrameResult {
                project_dir: dir.clone(),
                deliverable_id: request.deliverable_id,
                composition_id: "comp-stub".to_string(),
                target: request.target,
                show_safe_zones: request.show_safe_zones,
                width: 64,
                height: 64,
                relative_path: ".zonda/cache/qa/stub.png".to_string(),
                output_path: format!("{dir}/.zonda/cache/qa/stub.png"),
                mime_type: "image/png".to_string(),
                png_bytes: 8,
                sha256: "0".repeat(64),
                png_base64: None,
                diagnostics: Vec::new(),
            })
        })
    }
}

#[tokio::test]
async fn agent_host_trait_is_object_safe_and_exposes_all_seven_capabilities() {
    let host: Arc<dyn AgentHost> = Arc::new(StubHost);
    let project_dir = Path::new("/tmp/zonda-stub");

    let proj = host
        .inspect_project(project_dir)
        .await
        .expect("inspect_project");
    assert_eq!(proj["revision"], 0);

    let deliv = host
        .inspect_deliverable(project_dir, "deliv-1")
        .await
        .expect("inspect_deliverable");
    assert_eq!(deliv["deliverable_id"], "deliv-1");

    let docs = host
        .inspect_copy_docs(project_dir, Some("docs/caption.md"))
        .await
        .expect("inspect_copy_docs");
    assert_eq!(docs["filter"], "docs/caption.md");

    let transcript = host
        .inspect_transcript(project_dir, Some("media-1"), None)
        .await
        .expect("inspect_transcript");
    assert_eq!(transcript["media_id"], "media-1");

    let tx = Transaction::single(
        "Update copy doc",
        Command::UpsertCopyDoc {
            path: "docs/caption.md".to_string(),
            content: "Hello Zonda".to_string(),
        },
    )
    .expect("valid tx");
    let diff = host
        .dispatch_transaction(
            project_dir,
            tx,
            Some(TurnSnapshotContext {
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
            }),
        )
        .await
        .expect("dispatch_transaction");
    assert_eq!(diff.revision, 1);

    let media_res = host
        .run_media_tool(project_dir, "list_media", json!({}))
        .await
        .expect("run_media_tool");
    assert_eq!(media_res["tool"], "list_media");

    let plugins = host
        .reload_plugins(Some(project_dir))
        .await
        .expect("reload_plugins");
    assert!(plugins["plugins"].is_array());
}

#[test]
fn zonda_mcp_tool_descriptors_and_loopback_config_enforce_security_contracts() {
    assert_eq!(ZONDA_MCP_TOOL_NAMES.len(), 44);
    assert_eq!(
        &ZONDA_MCP_TOOL_NAMES[..8],
        &[
            MCP_TOOL_INSPECT_PROJECT,
            MCP_TOOL_INSPECT_DELIVERABLE,
            MCP_TOOL_INSPECT_COPY_DOCS,
            MCP_TOOL_INSPECT_TRANSCRIPT,
            MCP_TOOL_DISPATCH_TRANSACTION,
            MCP_TOOL_RUN_MEDIA_TOOL,
            MCP_TOOL_RELOAD_PLUGINS,
            MCP_TOOL_RENDER_FRAME,
        ]
    );
    assert_eq!(ZONDA_MCP_TOOL_NAMES[30], zonda_acp::MCP_TOOL_CREATE_BRAND_KIT);
    assert_eq!(
        &ZONDA_MCP_TOOL_NAMES[31..36],
        &[
            MCP_TOOL_LIST_PROJECTS,
            MCP_TOOL_CREATE_PROJECT,
            MCP_TOOL_OPEN_PROJECT,
            MCP_TOOL_SWITCH_PROJECT,
            MCP_TOOL_DELETE_PROJECT,
        ]
    );
    assert_eq!(
        &ZONDA_MCP_TOOL_NAMES[36..],
        &[
            MCP_TOOL_MEDIA_JOB_STATUS,
            MCP_TOOL_MEDIA_JOB_CANCEL,
            MCP_TOOL_GENERATE_IMAGE,
            MCP_TOOL_MATTE_SEGMENT,
            MCP_TOOL_AUDIO_SYNTH,
            MCP_TOOL_VIDEO_GEN,
            MCP_TOOL_INPAINT_EDIT,
            MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
        ]
    );

    let descriptors = zonda_mcp_tool_descriptors();
    let names: Vec<&str> = descriptors.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ZONDA_MCP_TOOL_NAMES);
    for desc in &descriptors {
        assert!(!desc.description.trim().is_empty());
        assert_eq!(desc.input_schema["type"], "object");
    }

    // Valid loopback URLs succeed.
    for valid_url in [
        "http://127.0.0.1:43210/v1/mcp",
        "http://localhost:43210/v1/mcp",
        "http://[::1]:43210/v1/mcp",
    ] {
        let cfg = build_zonda_mcp_server_config(valid_url, "deadbeef0123456789")
            .expect("valid loopback mcp config");
        assert_eq!(cfg.name, ZONDA_MCP_SERVER_NAME);
        match cfg.transport {
            McpTransport::Http { url, headers } => {
                assert_eq!(url, valid_url);
                assert_eq!(
                    headers.get("Authorization").map(String::as_str),
                    Some("Bearer deadbeef0123456789")
                );
            }
            McpTransport::Stdio { .. } => panic!("expected Http transport"),
        }
    }

    // Adversarial: non-loopback hosts, non-HTTP schemes, empty tokens, and CRLF header injection must fail.
    for bad_url in [
        "",
        "http://0.0.0.0:8080/v1/mcp",
        "http://192.168.1.50:8080/v1/mcp",
        "http://evil.example:8080/v1/mcp",
        "http://127.0.0.1.evil.example:8080/v1/mcp",
        "https://127.0.0.1:8080/v1/mcp",
        "http://127.0.0.1:8080/v1/mcp\r\nX-Injected: 1",
    ] {
        assert!(
            matches!(
                build_zonda_mcp_server_config(bad_url, "valid-token"),
                Err(AcpError::InvalidProfile { .. })
            ),
            "expected InvalidProfile for bad_url `{bad_url:?}`"
        );
    }

    for bad_token in ["", "   ", "tok\r\nX-Evil: 1", "tok\0nul", "tok with space"] {
        assert!(
            matches!(
                build_zonda_mcp_server_config("http://127.0.0.1:8080/v1/mcp", bad_token),
                Err(AcpError::InvalidProfile { .. })
            ),
            "expected InvalidProfile for bad_token `{bad_token:?}`"
        );
    }
}

#[tokio::test]
async fn acp_session_new_passes_mcp_servers_config_to_agent() {
    let tmp = TempDir::new().expect("tempdir");
    let profile = AgentProfile::custom(AgentProfileKind::Mock, mock_acp_bin(), Vec::new());

    let mcp_cfg =
        build_zonda_mcp_server_config("http://127.0.0.1:49999/v1/mcp", "test-token-abc123")
            .expect("mcp config");
    let session = AcpSession::spawn(&profile, tmp.path(), vec![mcp_cfg.clone()])
        .await
        .expect("spawn mock ACP with mcpServers");

    let turn = session
        .start_prompt("[mcp-echo-servers]")
        .await
        .expect("start echo prompt");
    let (events, stop_reason) = turn.collect_events().await.expect("collect echo turn");
    assert_eq!(stop_reason, StopReason::EndTurn);

    let full_text: String = events
        .iter()
        .filter_map(|ev| match ev {
            zonda_acp::AgentEvent::MessageChunk { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let echoed: Vec<McpServerConfig> =
        serde_json::from_str(&full_text).expect("mock agent should echo session/new mcpServers JSON");
    assert_eq!(echoed, vec![mcp_cfg]);

    // Adversarial: AcpSession::spawn rejects invalid McpServerConfig before spawning subprocess.
    let bad_cfg = McpServerConfig {
        name: "evil".to_string(),
        transport: McpTransport::Http {
            url: "http://evil.example:8080/v1/mcp".to_string(),
            headers: BTreeMap::new(),
        },
    };
    let rejected = AcpSession::spawn(&profile, tmp.path(), vec![bad_cfg]).await;
    assert!(
        matches!(rejected, Err(AcpError::InvalidProfile { .. })),
        "non-loopback HTTP MCP server must be rejected by AcpSession::spawn"
    );

    session.close().await.expect("close session");
}

#[test]
fn zonda_acp_crate_has_zero_zondad_zonda_engine_zonda_doc_or_rune_imports() {
    let acp_root = repo_root().join("crates").join("zonda-acp");
    let cargo_toml =
        fs::read_to_string(acp_root.join("Cargo.toml")).expect("read zonda-acp Cargo.toml");

    for forbidden in ["zondad", "zonda-engine", "zonda-doc", "zonda-render", "zonda-media", "rune", "rusqlite"] {
        assert!(
            !cargo_toml.contains(forbidden),
            "ADR-0001 violation: crates/zonda-acp/Cargo.toml must not depend on `{forbidden}`"
        );
    }

    fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    collect_rs(&p, out);
                } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
                    out.push(p);
                }
            }
        }
    }

    let mut src_files = Vec::new();
    collect_rs(&acp_root.join("src"), &mut src_files);
    assert!(!src_files.is_empty());

    for file in src_files {
        let content = fs::read_to_string(&file).expect("read zonda-acp src file");
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            for forbidden in [
                "zondad::",
                "use zondad",
                "zonda_engine::",
                "use zonda_engine",
                "zonda_doc::",
                "use zonda_doc",
                concat!("rune", "::"),
                concat!("use ", "rune"),
            ] {
                assert!(
                    !trimmed.contains(forbidden),
                    "ADR-0001 violation in {}: found `{forbidden}` in `{trimmed}`",
                    file.display()
                );
            }
        }
    }
}

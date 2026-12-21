use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use zonda_acp::{
    AgentHost, HostFuture, MCP_TOOL_RENDER_FRAME, RenderFrameRequest, RenderFrameResult,
    RenderFrameTarget, TurnSnapshotContext, ZONDA_MCP_TOOL_NAMES, zonda_mcp_tool_descriptors,
};
use zonda_proto::{DiffKind, DocumentDiff, Transaction};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-acp sits two levels below repo root")
        .to_path_buf()
}

struct RenderStubHost;

impl AgentHost for RenderStubHost {
    fn inspect_project<'a>(&'a self, project_dir: &'a Path) -> HostFuture<'a, Value> {
        let dir = project_dir.to_string_lossy().into_owned();
        Box::pin(async move { Ok(json!({ "project_dir": dir })) })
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
        _path: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        let dir = project_dir.to_string_lossy().into_owned();
        Box::pin(async move { Ok(json!({ "project_dir": dir, "docs": [] })) })
    }

    fn inspect_transcript<'a>(
        &'a self,
        project_dir: &'a Path,
        _media_id: Option<&'a str>,
        _path: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        let dir = project_dir.to_string_lossy().into_owned();
        Box::pin(async move { Ok(json!({ "project_dir": dir, "transcripts": [] })) })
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
                ops: Vec::new(),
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
                deliverable_id: request.deliverable_id.clone(),
                composition_id: "comp-stub".to_string(),
                target: request.target,
                show_safe_zones: request.show_safe_zones,
                width: 128,
                height: 96,
                relative_path: ".zonda/cache/qa/stub.png".to_string(),
                output_path: format!("{dir}/.zonda/cache/qa/stub.png"),
                mime_type: "image/png".to_string(),
                png_bytes: 8,
                sha256: "0".repeat(64),
                png_base64: Some("iVBORw0KGgo=".to_string()),
                diagnostics: Vec::new(),
            })
        })
    }
}

#[tokio::test]
async fn agent_host_render_frame_supports_static_page_and_timed_tick_targets() {
    let host: Arc<dyn AgentHost> = Arc::new(RenderStubHost);
    let project_dir = Path::new("/tmp/zonda-render-stub");

    let page_req = RenderFrameRequest {
        deliverable_id: "deliv-static".to_string(),
        target: RenderFrameTarget::Page { page_index: 1 },
        show_safe_zones: true,
        snapshot_id: None,
    };
    let page_res = host
        .render_frame(project_dir, page_req)
        .await
        .expect("render_frame page");
    assert_eq!(page_res.deliverable_id, "deliv-static");
    assert_eq!(page_res.target, RenderFrameTarget::Page { page_index: 1 });
    assert!(page_res.show_safe_zones);
    assert_eq!(page_res.mime_type, "image/png");
    assert!(page_res.relative_path.starts_with(".zonda/cache/qa/"));
    assert!(page_res.diagnostics.is_empty());

    let tick_req = RenderFrameRequest {
        deliverable_id: "deliv-video".to_string(),
        target: RenderFrameTarget::Tick { ticks: 352_800_000 },
        show_safe_zones: false,
        snapshot_id: None,
    };
    let tick_res = host
        .render_frame(project_dir, tick_req)
        .await
        .expect("render_frame tick");
    assert_eq!(tick_res.deliverable_id, "deliv-video");
    assert_eq!(
        tick_res.target,
        RenderFrameTarget::Tick { ticks: 352_800_000 }
    );
    assert!(!tick_res.show_safe_zones);
}

#[test]
fn zonda_mcp_tool_descriptors_expose_render_frame_schema() {
    assert!(
        ZONDA_MCP_TOOL_NAMES.contains(&MCP_TOOL_RENDER_FRAME),
        "ZONDA_MCP_TOOL_NAMES must expose `{MCP_TOOL_RENDER_FRAME}`"
    );

    let descriptors = zonda_mcp_tool_descriptors();
    let render_desc = descriptors
        .iter()
        .find(|d| d.name == MCP_TOOL_RENDER_FRAME)
        .expect("zonda_mcp_tool_descriptors must include render_frame");

    assert!(!render_desc.description.trim().is_empty());
    assert_eq!(render_desc.input_schema["type"], "object");
    let props = render_desc.input_schema["properties"]
        .as_object()
        .expect("render_frame properties object");
    for required_prop in [
        "deliverable_id",
        "target",
        "page_index",
        "ticks",
        "show_safe_zones",
    ] {
        assert!(
            props.contains_key(required_prop),
            "render_frame input_schema missing property `{required_prop}`"
        );
    }
}

#[test]
fn zonda_acp_has_zero_zonda_render_wgpu_media_or_rune_imports() {
    let acp_root = repo_root().join("crates").join("zonda-acp");
    let cargo_toml =
        fs::read_to_string(acp_root.join("Cargo.toml")).expect("read zonda-acp Cargo.toml");

    for forbidden in [
        "zonda-render",
        "zonda-media",
        "zonda-doc",
        "zonda-time",
        "zonda-engine",
        "zondad",
        "wgpu",
        "ffmpeg",
        "rune",
    ] {
        assert!(
            !cargo_toml.contains(forbidden),
            "ADR-0001 violation: crates/zonda-acp/Cargo.toml must not reference `{forbidden}`"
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
                "zonda_render::",
                "use zonda_render",
                "zonda_media::",
                "use zonda_media",
                "wgpu::",
                "use wgpu",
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

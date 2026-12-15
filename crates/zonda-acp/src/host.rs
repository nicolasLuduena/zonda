use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zonda_proto::{DocumentDiff, Transaction};

use crate::bounds::validate_no_traversal;
use crate::error::AcpError;
use crate::profile::{McpServerConfig, McpTransport};

/// Object-safe boxed future returned by [`AgentHost`] methods (zero external async-trait crate).
pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, AcpError>> + Send + 'a>>;

/// Canonical MCP server name passed inside ACP `session/new` (`mcpServers`).
pub const ZONDA_MCP_SERVER_NAME: &str = "zonda";

/// Canonical MCP tool name for inspecting full Project state.
pub const MCP_TOOL_INSPECT_PROJECT: &str = "inspect_project";
/// Canonical MCP tool name for inspecting a specific Deliverable and its Composition.
pub const MCP_TOOL_INSPECT_DELIVERABLE: &str = "inspect_deliverable";
/// Canonical MCP tool name for inspecting attached Markdown Copy Docs (`docs/*.md`).
pub const MCP_TOOL_INSPECT_COPY_DOCS: &str = "inspect_copy_docs";
/// Canonical MCP tool name for inspecting media transcripts under `assets/`.
pub const MCP_TOOL_INSPECT_TRANSCRIPT: &str = "inspect_transcript";
/// Canonical MCP tool name for dispatching an atomic `zonda-proto` Transaction.
pub const MCP_TOOL_DISPATCH_TRANSACTION: &str = "dispatch_transaction";
/// Canonical MCP tool name for executing safe, project-scoped media inspection/tool actions.
pub const MCP_TOOL_RUN_MEDIA_TOOL: &str = "run_media_tool";
/// Canonical MCP tool name for reloading declarative plugins and Platform Presets.
pub const MCP_TOOL_RELOAD_PLUGINS: &str = "reload_plugins";
/// Canonical MCP tool name for rendering a Deliverable Page or exact `zonda-time` frame to PNG for visual QA.
pub const MCP_TOOL_RENDER_FRAME: &str = "render_frame";

/// Ordered list of all canonical Zonda MCP tool names.
pub const ZONDA_MCP_TOOL_NAMES: [&str; 8] = [
    MCP_TOOL_INSPECT_PROJECT,
    MCP_TOOL_INSPECT_DELIVERABLE,
    MCP_TOOL_INSPECT_COPY_DOCS,
    MCP_TOOL_INSPECT_TRANSCRIPT,
    MCP_TOOL_DISPATCH_TRANSACTION,
    MCP_TOOL_RUN_MEDIA_TOOL,
    MCP_TOOL_RELOAD_PLUGINS,
    MCP_TOOL_RENDER_FRAME,
];

/// Standard MCP tool descriptor returned by `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolDescriptor {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// Optional AI-turn correlation context passed to [`AgentHost::dispatch_transaction`] so `zondad`
/// captures automatic pre-turn and post-turn `.zonda/history.db` Time Travel Snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnSnapshotContext {
    pub thread_id: String,
    pub turn_id: String,
}

/// Target frame selector for [`AgentHost::render_frame`]: either a static Page index (`t = 0`)
/// or an exact timed `zonda-time` tick (`705_600_000` ticks/sec).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum RenderFrameTarget {
    /// 0-based page index inside a static Composition (`t = 0`).
    Page { page_index: usize },
    /// Exact `zonda-time` integer tick inside a timed Composition (`0 <= ticks < duration`).
    Tick { ticks: i64 },
}

/// Renderer-agnostic request payload for [`AgentHost::render_frame`] (ADR-0001).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderFrameRequest {
    pub deliverable_id: String,
    pub target: RenderFrameTarget,
    #[serde(default)]
    pub show_safe_zones: bool,
}

/// Structured result returned by [`AgentHost::render_frame`] with canonical `.zonda/cache/qa/`
/// path metadata and optional inline base64 PNG payload for MCP image responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderFrameResult {
    pub project_dir: String,
    pub deliverable_id: String,
    pub composition_id: String,
    pub target: RenderFrameTarget,
    pub show_safe_zones: bool,
    pub width: u32,
    pub height: u32,
    /// Project-relative path strictly under `.zonda/cache/qa/`.
    pub relative_path: String,
    /// Canonical absolute path strictly inside `<project>/.zonda/cache/qa/`.
    pub output_path: String,
    pub mime_type: String,
    pub png_bytes: usize,
    pub sha256: String,
    /// Standard RFC 4648 base64-encoded PNG bytes for MCP `image` content blocks when within bounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub png_base64: Option<String>,
}

/// Host capability boundary defined in L5 `zonda-acp` and implemented by L5 `zondad` (ADR-0001 §3),
/// eliminating any `zondad <-> zonda-acp` dependency cycle while backing Zonda's token-gated MCP server.
pub trait AgentHost: Send + Sync {
    /// Inspects the canonical Project document (`zonda.json`), revision, and Copy Doc index.
    fn inspect_project<'a>(&'a self, project_dir: &'a Path) -> HostFuture<'a, Value>;

    /// Inspects a single Deliverable and its bound Composition metadata.
    fn inspect_deliverable<'a>(
        &'a self,
        project_dir: &'a Path,
        deliverable_id: &'a str,
    ) -> HostFuture<'a, Value>;

    /// Inspects attached Markdown Copy Docs strictly under `<project>/docs/`.
    fn inspect_copy_docs<'a>(
        &'a self,
        project_dir: &'a Path,
        path: Option<&'a str>,
    ) -> HostFuture<'a, Value>;

    /// Inspects transcript files under `<project>/assets/` (optionally filtered by `media_id` or `path`).
    fn inspect_transcript<'a>(
        &'a self,
        project_dir: &'a Path,
        media_id: Option<&'a str>,
        path: Option<&'a str>,
    ) -> HostFuture<'a, Value>;

    /// Validates and commits an atomic [`Transaction`], returning its [`DocumentDiff`].
    fn dispatch_transaction<'a>(
        &'a self,
        project_dir: &'a Path,
        transaction: Transaction,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, DocumentDiff>;

    /// Runs a safe, deterministic, project-scoped media tool (never mutating source media).
    fn run_media_tool<'a>(
        &'a self,
        project_dir: &'a Path,
        tool_name: &'a str,
        args: Value,
    ) -> HostFuture<'a, Value>;

    /// Reloads built-in, global, and project-local declarative plugins and Platform Presets.
    fn reload_plugins<'a>(&'a self, project_dir: Option<&'a Path>) -> HostFuture<'a, Value>;

    /// Renders a static Page or exact timed `zonda-time` frame of a Deliverable to PNG strictly
    /// inside `<project>/.zonda/cache/qa/` via `zonda-render` / `zonda-media`.
    fn render_frame<'a>(
        &'a self,
        project_dir: &'a Path,
        request: RenderFrameRequest,
    ) -> HostFuture<'a, RenderFrameResult>;
}

/// Returns the canonical MCP `tools/list` descriptors for all 8 Zonda MCP tools.
pub fn zonda_mcp_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![
        McpToolDescriptor {
            name: MCP_TOOL_INSPECT_PROJECT.to_string(),
            description: "Inspect the Zonda Project document (zonda.json), monotonic revision, undo/redo availability, and Copy Doc index.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Canonical project directory path (optional when using a session-scoped MCP token)."
                    }
                },
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_INSPECT_DELIVERABLE.to_string(),
            description: "Inspect a specific Deliverable, its bound Composition, and referenced Smart Media records.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "deliverable_id": { "type": "string" }
                },
                "required": ["deliverable_id"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_INSPECT_COPY_DOCS.to_string(),
            description: "Read attached Markdown Copy Docs strictly under `<project>/docs/*.md`.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "path": {
                        "type": "string",
                        "description": "Optional project-relative Copy Doc path such as `docs/caption.md`."
                    }
                },
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_INSPECT_TRANSCRIPT.to_string(),
            description: "Read transcript files under `<project>/assets/` filtered by `media_id` or project-relative `path`.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "media_id": { "type": "string" },
                    "path": { "type": "string" }
                },
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_DISPATCH_TRANSACTION.to_string(),
            description: "Dispatch an atomic, validated zonda-proto Transaction editing Compositions, Deliverables, Layers, ext metadata, and/or Copy Docs (`docs/*.md`). Automatically records pre-turn and post-turn Time Travel Snapshots during AI turns.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "transaction": {
                        "type": "object",
                        "properties": {
                            "label": { "type": "string" },
                            "commands": { "type": "array", "items": { "type": "object" } }
                        },
                        "required": ["label", "commands"]
                    }
                },
                "required": ["transaction"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_RUN_MEDIA_TOOL.to_string(),
            description: "Run a non-destructive project-scoped media inspection tool (`list_media`, `verify_media`, `probe_media`).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "tool_name": {
                        "type": "string",
                        "enum": ["list_media", "verify_media", "probe_media"]
                    },
                    "args": { "type": "object" }
                },
                "required": ["tool_name"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_RELOAD_PLUGINS.to_string(),
            description: "Reload built-in, global, and project-local declarative plugins and Platform Presets.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" }
                },
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_RENDER_FRAME.to_string(),
            description: "Render a static Deliverable Page (by 0-based `page_index`) or a timed Deliverable frame (by exact integer `zonda-time` `ticks`, 705_600_000 ticks/sec) to PNG under `<project>/.zonda/cache/qa/` for visual QA, with optional `show_safe_zones` guide overlays.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Canonical project directory path (optional when using a session-scoped MCP token)."
                    },
                    "deliverable_id": {
                        "type": "string",
                        "description": "Deliverable identifier to render."
                    },
                    "target": {
                        "description": "Explicit frame target: either `{ \"kind\": \"page\", \"page_index\": <u64> }` for static Compositions or `{ \"kind\": \"tick\", \"ticks\": <i64> }` for timed Compositions.",
                        "oneOf": [
                            {
                                "type": "object",
                                "properties": {
                                    "kind": { "type": "string", "const": "page" },
                                    "page_index": { "type": "integer", "minimum": 0 }
                                },
                                "required": ["page_index"],
                                "additionalProperties": false
                            },
                            {
                                "type": "object",
                                "properties": {
                                    "kind": { "type": "string", "const": "tick" },
                                    "ticks": { "type": "integer", "minimum": 0 }
                                },
                                "required": ["ticks"],
                                "additionalProperties": false
                            }
                        ]
                    },
                    "page_index": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Shorthand 0-based static Page index (mutually exclusive with `target` and `ticks`)."
                    },
                    "ticks": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Shorthand exact `zonda-time` integer tick (705_600_000 ticks/sec; mutually exclusive with `target` and `page_index`)."
                    },
                    "show_safe_zones": {
                        "type": "boolean",
                        "default": false,
                        "description": "When true, draws action-safe and title-safe overlays from the applied Platform Preset (or standard 90%/80% guides)."
                    }
                },
                "required": ["deliverable_id"],
                "additionalProperties": false
            }),
        },
    ]
}

/// Constructs and validates the standard loopback HTTP [`McpServerConfig`] entry for Zonda's
/// token-gated MCP server, suitable for passing in ACP `session/new` (`mcpServers`).
pub fn build_zonda_mcp_server_config(
    url: &str,
    bearer_token: &str,
) -> Result<McpServerConfig, AcpError> {
    if bearer_token.is_empty()
        || bearer_token
            .chars()
            .any(|c| c.is_ascii_whitespace() || c.is_control())
    {
        return Err(AcpError::InvalidProfile {
            field: "mcp_server.bearer_token",
            reason: "bearer token must be non-empty without whitespace or control characters",
        });
    }

    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        format!("Bearer {bearer_token}"),
    );

    let cfg = McpServerConfig {
        name: ZONDA_MCP_SERVER_NAME.to_string(),
        transport: McpTransport::Http {
            url: url.to_string(),
            headers,
        },
    };
    validate_mcp_server_config(&cfg)?;
    Ok(cfg)
}

/// Validates an [`McpServerConfig`] before passing it to an external ACP agent in `session/new`,
/// enforcing ADR-0002 loopback-only HTTP endpoints and header safety.
pub fn validate_mcp_server_config(cfg: &McpServerConfig) -> Result<(), AcpError> {
    if cfg.name.trim().is_empty() || cfg.name.chars().any(char::is_control) {
        return Err(AcpError::InvalidProfile {
            field: "mcp_server.name",
            reason: "MCP server name must be non-empty without control characters",
        });
    }

    match &cfg.transport {
        McpTransport::Http { url, headers } => {
            validate_loopback_http_url(url)?;
            for (k, v) in headers {
                if k.trim().is_empty()
                    || k.chars()
                        .any(|c| c.is_control() || c.is_ascii_whitespace() || c == ':')
                {
                    return Err(AcpError::InvalidProfile {
                        field: "mcp_server.headers",
                        reason: "HTTP header name is invalid",
                    });
                }
                if v.chars().any(char::is_control) {
                    return Err(AcpError::InvalidProfile {
                        field: "mcp_server.headers",
                        reason: "HTTP header value cannot contain control characters",
                    });
                }
            }
            Ok(())
        }
        McpTransport::Stdio { command, args, env } => {
            if command.trim().is_empty() || command.contains('\0') {
                return Err(AcpError::InvalidProfile {
                    field: "mcp_server.command",
                    reason: "stdio MCP command cannot be empty or contain NUL bytes",
                });
            }
            validate_no_traversal(Path::new(command))?;
            for arg in args {
                if arg.contains('\0') {
                    return Err(AcpError::InvalidProfile {
                        field: "mcp_server.args",
                        reason: "stdio MCP args cannot contain NUL bytes",
                    });
                }
            }
            for (k, v) in env {
                if k.is_empty() || k.contains('=') || k.contains('\0') || v.contains('\0') {
                    return Err(AcpError::InvalidProfile {
                        field: "mcp_server.env",
                        reason: "stdio MCP env entries are invalid",
                    });
                }
            }
            Ok(())
        }
    }
}

fn validate_loopback_http_url(url: &str) -> Result<(), AcpError> {
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_ascii_whitespace()) {
        return Err(AcpError::InvalidProfile {
            field: "mcp_server.url",
            reason: "MCP HTTP URL cannot be empty or contain whitespace/control characters",
        });
    }
    let Some(rest) = url.strip_prefix("http://") else {
        return Err(AcpError::InvalidProfile {
            field: "mcp_server.url",
            reason: "MCP HTTP URL must use loopback `http://` scheme (ADR-0002)",
        });
    };

    let (authority, path) = match rest.find('/') {
        Some(idx) => {
            let Some(auth) = rest.get(..idx) else {
                return Err(AcpError::InvalidProfile {
                    field: "mcp_server.url",
                    reason: "malformed MCP HTTP URL authority",
                });
            };
            let Some(p) = rest.get(idx..) else {
                return Err(AcpError::InvalidProfile {
                    field: "mcp_server.url",
                    reason: "malformed MCP HTTP URL path",
                });
            };
            (auth, p)
        }
        None => (rest, "/"),
    };

    if authority.contains('@') || path.is_empty() {
        return Err(AcpError::InvalidProfile {
            field: "mcp_server.url",
            reason: "MCP HTTP URL authority must not contain userinfo",
        });
    }

    let is_loopback = if let Some(after_v6) = authority.strip_prefix("[::1]:") {
        parse_nonzero_port(after_v6)
    } else if let Some(after_v4) = authority.strip_prefix("127.0.0.1:") {
        parse_nonzero_port(after_v4)
    } else if let Some((host, port_str)) = authority.split_once(':') {
        host.eq_ignore_ascii_case("localhost") && parse_nonzero_port(port_str)
    } else {
        false
    };

    if !is_loopback {
        return Err(AcpError::InvalidProfile {
            field: "mcp_server.url",
            reason: "MCP HTTP URL must target loopback (127.0.0.1, localhost, or [::1]) with explicit port",
        });
    }

    Ok(())
}

fn parse_nonzero_port(raw: &str) -> bool {
    !raw.is_empty()
        && raw.bytes().all(|b| b.is_ascii_digit())
        && raw.parse::<u16>().is_ok_and(|port| port > 0)
}

use serde::{Deserialize, Serialize};
use zonda_doc::Project;
use zonda_proto::{DocumentDiff, Transaction};

/// Health probe response returned by `GET /v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthResponse {
    pub status: String,
    pub pid: u32,
    pub protocol_version: u32,
}

/// Error body returned for rejected HTTP requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorResponse {
    pub error: String,
}

/// Shutdown acknowledgement returned by `POST /v1/shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShutdownResponse {
    pub status: String,
}

/// Request payload for `POST /v1/projects/new`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectNewRequest {
    pub name: String,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub config_dir: Option<String>,
    #[serde(default)]
    pub projects_dir: Option<String>,
}

/// Request payload for `POST /v1/projects/open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectOpenRequest {
    pub path: String,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Request payload carrying a target Project directory path (snapshot / undo / redo).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectDirRequest {
    pub project_dir: String,
}

/// Request payload for `POST /v1/projects/tx`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TxDispatchRequest {
    pub project_dir: String,
    pub transaction: Transaction,
}

/// Response returned by `POST /v1/projects/new` and `POST /v1/projects/open`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectInfoResponse {
    pub project_dir: String,
    pub title: String,
    pub revision: u64,
    pub project: Project,
}

/// Full-state snapshot response returned by `GET/POST /v1/projects/snapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSnapshot {
    pub project_dir: String,
    pub revision: u64,
    pub can_undo: bool,
    pub can_redo: bool,
    pub project: Project,
}

/// Response returned by `POST /v1/projects/tx`, `POST /v1/projects/undo`, and `POST /v1/projects/redo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TxResponse {
    pub project_dir: String,
    pub base_revision: u64,
    pub revision: u64,
    pub diff: DocumentDiff,
}

/// WebSocket message streamed from `zondad` to authenticated subscribers (ADR-0002).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WsServerMessage {
    Hello {
        protocol_version: u32,
        subscribed_project: Option<String>,
    },
    Diff {
        project_dir: String,
        base_revision: u64,
        revision: u64,
        diff: DocumentDiff,
    },
    ResyncRequired {
        project_dir: String,
        latest_revision: u64,
    },
}

//! Exposes `pub(crate)` ACP message parsers from the frozen `crates/zonda-acp` source directly
//! without modifying `crates/`.

pub use zonda_acp::bounds;

#[allow(dead_code)]
#[path = "../../../../../crates/zonda-acp/src/protocol.rs"]
mod protocol;

#[allow(dead_code)]
#[path = "../../../../../crates/zonda-acp/src/permission.rs"]
mod permission;

#[allow(dead_code)]
#[path = "../../../../../crates/zonda-acp/src/session_config.rs"]
mod session_config;

use serde_json::Value;

pub use permission::{PermissionDecision, PermissionRequest};
pub use protocol::AgentEvent;
pub use session_config::SessionConfigState;

pub enum ConfigUpdateKind {
    Replace(SessionConfigState),
    Merge(SessionConfigState),
}

pub fn parse_session_update(update: &Value) -> Option<AgentEvent> {
    protocol::parse_session_update(update)
}

pub fn parse_permission_request(params: &Value, request_id: String) -> Option<PermissionRequest> {
    permission::parse_permission_request(params, request_id)
}

pub fn decision_to_rpc_result(decision: &PermissionDecision) -> Value {
    decision.to_rpc_result()
}

pub fn parse_config_update(update: &Value) -> Option<ConfigUpdateKind> {
    session_config::SessionConfigState::parse_update(update).map(|parsed| match parsed {
        session_config::ParsedConfigUpdate::Replace(state) => ConfigUpdateKind::Replace(state),
        session_config::ParsedConfigUpdate::Merge(state) => ConfigUpdateKind::Merge(state),
    })
}

pub fn update_replaces_config(update: &Value) -> bool {
    session_config::SessionConfigState::update_replaces_config(update)
}

/// Minimal `DaemonError` mirror covering the variants reachable from `zondad::context` and
/// `zondad::inpaint`, with the same `Debug` variant names and `Display` text as `crates/zondad`.
pub mod error {
    use std::fmt;
    use std::path::PathBuf;

    #[derive(Debug)]
    pub enum DaemonError {
        Doc(zonda_doc::DocError),
        Proto(zonda_proto::ProtoError),
        Plugin(zonda_plugin::PluginError),
        Acp(zonda_acp::AcpError),
        InvalidMediaToolRequest { reason: &'static str },
        MediaJobCancelled,
        NotAFile { path: PathBuf },
        PayloadTooLarge { actual: usize, max: usize },
        Transport { reason: String },
        Io {
            path: PathBuf,
            source: std::io::Error,
        },
    }

    impl From<zonda_doc::DocError> for DaemonError {
        fn from(err: zonda_doc::DocError) -> Self {
            Self::Doc(err)
        }
    }

    impl From<zonda_proto::ProtoError> for DaemonError {
        fn from(err: zonda_proto::ProtoError) -> Self {
            Self::Proto(err)
        }
    }

    impl From<zonda_plugin::PluginError> for DaemonError {
        fn from(err: zonda_plugin::PluginError) -> Self {
            Self::Plugin(err)
        }
    }

    impl From<zonda_acp::AcpError> for DaemonError {
        fn from(err: zonda_acp::AcpError) -> Self {
            Self::Acp(err)
        }
    }

    impl fmt::Display for DaemonError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::Doc(err) => err.fmt(f),
                Self::Proto(err) => err.fmt(f),
                Self::Plugin(err) => err.fmt(f),
                Self::Acp(err) => err.fmt(f),
                Self::InvalidMediaToolRequest { reason } => {
                    write!(f, "invalid media tool request: {reason}")
                }
                Self::MediaJobCancelled => f.write_str("media job was cancelled"),
                Self::NotAFile { path } => write!(f, "expected a regular file at {}", path.display()),
                Self::PayloadTooLarge { actual, max } => write!(
                    f,
                    "request payload exceeds maximum allowed size ({actual} bytes > {max} bytes)"
                ),
                Self::Transport { reason } => write!(f, "transport error: {reason}"),
                Self::Io { path, source } => write!(f, "I/O error at {}: {source}", path.display()),
            }
        }
    }

    impl std::error::Error for DaemonError {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            match self {
                Self::Doc(err) => err.source(),
                Self::Proto(err) => err.source(),
                Self::Plugin(err) => err.source(),
                Self::Acp(err) => err.source(),
                Self::Io { source, .. } => Some(source),
                Self::InvalidMediaToolRequest { .. }
                | Self::MediaJobCancelled
                | Self::NotAFile { .. }
                | Self::PayloadTooLarge { .. }
                | Self::Transport { .. } => None,
            }
        }
    }
}

pub(crate) mod media_job {
    use std::path::{Path, PathBuf};

    use crate::error::DaemonError;

    pub(crate) fn allocate_checked_cache_temp_path(
        canonical_project_dir: &Path,
        subdir: &str,
        prefix: &str,
        ext: &str,
    ) -> Result<PathBuf, DaemonError> {
        Ok(canonical_project_dir
            .join(".zonda")
            .join("cache")
            .join(subdir)
            .join(format!("{prefix}.{ext}")))
    }
}

#[allow(dead_code)]
#[path = "../../../../../crates/zondad/src/context.rs"]
mod zondad_context;

#[allow(dead_code)]
#[path = "../../../../../crates/zondad/src/inpaint.rs"]
mod zondad_inpaint;

pub use zondad_context::{
    DEFAULT_PROJECT_LOCALE, PROJECT_LOCALE_EXT_NAMESPACE, assemble_project_session_context,
    assemble_project_session_context_with_workspace, describe_commands_payload,
    resolve_project_locale,
};

pub use zondad_inpaint::{
    rasterize_inpaint_mask_png, rasterize_inpaint_mask_png_cancellable,
};

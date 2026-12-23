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
/// project parsing, with the same `Debug` variant names and `Display` text as `crates/zondad`.
pub mod error {
    use std::fmt;

    #[derive(Debug)]
    pub enum DaemonError {
        Doc(zonda_doc::DocError),
        Plugin(zonda_plugin::PluginError),
        Acp(zonda_acp::AcpError),
    }

    impl From<zonda_doc::DocError> for DaemonError {
        fn from(err: zonda_doc::DocError) -> Self {
            Self::Doc(err)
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
                Self::Plugin(err) => err.fmt(f),
                Self::Acp(err) => err.fmt(f),
            }
        }
    }

    impl std::error::Error for DaemonError {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            match self {
                Self::Doc(err) => err.source(),
                Self::Plugin(err) => err.source(),
                Self::Acp(err) => err.source(),
            }
        }
    }
}

#[allow(dead_code)]
#[path = "../../../../../crates/zondad/src/context.rs"]
mod zondad_context;

pub use zondad_context::{
    DEFAULT_PROJECT_LOCALE, PROJECT_LOCALE_EXT_NAMESPACE, assemble_project_session_context,
    assemble_project_session_context_with_workspace, describe_commands_payload,
    resolve_project_locale,
};

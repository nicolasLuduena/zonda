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

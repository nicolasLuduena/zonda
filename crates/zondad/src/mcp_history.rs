//! MCP history and Time Travel Snapshot tool implementations (Issue #114 Wave 1).

use std::path::Path;

use serde_json::Value;
use zonda_acp::TurnSnapshotContext;
use zonda_doc::validate_label;
use zonda_engine::EngineError;
use zonda_proto::DocumentDiff;

use crate::error::DaemonError;
use crate::protocol::{SnapshotCreateResponse, SnapshotListResponse, TxResponse};
use crate::server::AppState;
use crate::time::now_rfc3339;
use crate::tx_commit::{capture_pre_turn_snapshot, record_turn_mutation_and_broadcast};

fn tx_response_value(canonical_dir: &Path, diff: DocumentDiff) -> Result<Value, DaemonError> {
    let response = TxResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        base_revision: diff.base_revision,
        revision: diff.revision,
        diff,
    };
    serde_json::to_value(response).map_err(|source| DaemonError::MalformedJson { source })
}

fn resolve_snapshot_label(label: Option<&str>, revision: u64) -> Result<String, DaemonError> {
    match label {
        Some(raw) => {
            validate_label(raw, "label")?;
            Ok(raw.to_string())
        }
        None => Ok(format!("MCP snapshot (rev {revision})")),
    }
}

/// Undoes the latest committed transaction, capturing a pre-turn snapshot and broadcasting the diff.
pub(crate) async fn undo_tool(
    state: &AppState,
    canonical_dir: &Path,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&canonical_dir.to_string_lossy())
        .await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    // Validate preconditions before capturing any automatic pre-turn snapshot.
    if !session.engine.can_undo() {
        return Err(DaemonError::Engine(EngineError::NothingToUndo));
    }

    let pre_snapshot_id =
        capture_pre_turn_snapshot(state, &canonical_dir, &mut session, turn_context).await?;
    let diff = session.engine.undo()?;
    let _ = session.refresh_hashes();
    record_turn_mutation_and_broadcast(state, &canonical_dir, &diff, pre_snapshot_id, turn_context)
        .await;
    drop(session);

    tx_response_value(&canonical_dir, diff)
}

/// Redoes the latest undone transaction, capturing a pre-turn snapshot and broadcasting the diff.
pub(crate) async fn redo_tool(
    state: &AppState,
    canonical_dir: &Path,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&canonical_dir.to_string_lossy())
        .await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    // Validate preconditions before capturing any automatic pre-turn snapshot.
    if !session.engine.can_redo() {
        return Err(DaemonError::Engine(EngineError::NothingToRedo));
    }

    let pre_snapshot_id =
        capture_pre_turn_snapshot(state, &canonical_dir, &mut session, turn_context).await?;
    let diff = session.engine.redo()?;
    let _ = session.refresh_hashes();
    record_turn_mutation_and_broadcast(state, &canonical_dir, &diff, pre_snapshot_id, turn_context)
        .await;
    drop(session);

    tx_response_value(&canonical_dir, diff)
}

/// Lists all persisted Time Travel Snapshots for the Project, newest first.
pub(crate) async fn list_snapshots_tool(
    state: &AppState,
    canonical_dir: &Path,
) -> Result<Value, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&canonical_dir.to_string_lossy())
        .await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;
    let snapshots = session.engine.list_snapshots()?;
    drop(session);

    let response = SnapshotListResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        snapshots,
    };
    serde_json::to_value(response).map_err(|source| DaemonError::MalformedJson { source })
}

/// Creates a named Time Travel Snapshot checkpoint of the current Project and Copy Docs state.
pub(crate) async fn create_snapshot_tool(
    state: &AppState,
    canonical_dir: &Path,
    label: Option<&str>,
) -> Result<Value, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&canonical_dir.to_string_lossy())
        .await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let resolved_label = resolve_snapshot_label(label, session.engine.revision())?;
    let snapshot = session
        .engine
        .create_named_snapshot(resolved_label, now_rfc3339())?;
    drop(session);

    let response = SnapshotCreateResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        snapshot,
    };
    serde_json::to_value(response).map_err(|source| DaemonError::MalformedJson { source })
}

/// Restores a Time Travel Snapshot as an atomic undoable transaction and broadcasts the diff.
pub(crate) async fn restore_snapshot_tool(
    state: &AppState,
    canonical_dir: &Path,
    snapshot_id: &str,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&canonical_dir.to_string_lossy())
        .await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    // Validate the target snapshot exists before capturing any automatic pre-turn snapshot.
    session.engine.get_snapshot(snapshot_id)?;

    let pre_snapshot_id =
        capture_pre_turn_snapshot(state, &canonical_dir, &mut session, turn_context).await?;
    let diff = session.engine.restore_snapshot(snapshot_id)?;
    let _ = session.refresh_hashes();
    record_turn_mutation_and_broadcast(state, &canonical_dir, &diff, pre_snapshot_id, turn_context)
        .await;
    drop(session);

    tx_response_value(&canonical_dir, diff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_snapshot_label_validates_and_defaults() {
        assert_eq!(
            resolve_snapshot_label(Some("agent checkpoint"), 4).expect("valid label"),
            "agent checkpoint"
        );
        assert_eq!(
            resolve_snapshot_label(None, 7).expect("default label"),
            "MCP snapshot (rev 7)"
        );
        assert!(resolve_snapshot_label(Some("   "), 0).is_err());
        assert!(resolve_snapshot_label(Some("bad\0label"), 0).is_err());
    }
}

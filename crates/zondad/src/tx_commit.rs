//! Shared mutation helpers for MCP/HTTP tool handlers: automatic pre-turn Time Travel
//! Snapshots, turn mutation accounting, and live `WsServerMessage::Diff` broadcasts.

use std::path::Path;

use serde_json::Value;
use zonda_acp::TurnSnapshotContext;
use zonda_proto::{DocumentDiff, Transaction};

use crate::error::DaemonError;
use crate::protocol::{TxResponse, WsServerMessage};
use crate::server::{AppState, ProjectSession};
use crate::time::now_rfc3339;

/// Builds the standard `/v1/projects/tx`-compatible response payload for a committed transaction.
pub(crate) fn tx_response(canonical_dir: &Path, diff: DocumentDiff) -> TxResponse {
    TxResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        base_revision: diff.base_revision,
        revision: diff.revision,
        diff,
    }
}

/// Serializes [`tx_response`] into a JSON [`Value`] for MCP tool responses.
pub(crate) fn tx_response_value(
    canonical_dir: &Path,
    diff: DocumentDiff,
) -> Result<Value, DaemonError> {
    serde_json::to_value(tx_response(canonical_dir, diff))
        .map_err(|source| DaemonError::MalformedJson { source })
}

/// Commits `transaction` atomically, capturing an automatic pre-turn snapshot when
/// `turn_context` is present, recording the turn mutation, and broadcasting the resulting diff.
pub(crate) async fn commit_with_turn_context(
    state: &AppState,
    canonical_dir: &Path,
    session: &mut ProjectSession,
    transaction: Transaction,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<DocumentDiff, DaemonError> {
    let pre_label = match turn_context {
        Some(ctx) => {
            state
                .chats
                .pre_turn_snapshot_label_if_needed(canonical_dir, ctx)
                .await
        }
        None => None,
    };
    let (diff, pre_snap) = session.engine.commit_with_pre_snapshot(
        transaction,
        now_rfc3339(),
        pre_label.as_deref(),
    )?;
    let _ = session.refresh_hashes();
    if let Some(ctx) = turn_context {
        state
            .chats
            .record_turn_mutation(
                canonical_dir,
                ctx,
                pre_snap.map(|meta| meta.snapshot_id),
            )
            .await;
    }
    broadcast_diff(state, canonical_dir, &diff);
    Ok(diff)
}

/// Captures an automatic pre-turn snapshot before a non-transaction mutation (undo, redo,
/// restore_snapshot). Callers must validate operation preconditions before calling.
pub(crate) async fn capture_pre_turn_snapshot(
    state: &AppState,
    canonical_dir: &Path,
    session: &mut ProjectSession,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Option<String>, DaemonError> {
    let Some(ctx) = turn_context else {
        return Ok(None);
    };
    let Some(label) = state
        .chats
        .pre_turn_snapshot_label_if_needed(canonical_dir, ctx)
        .await
    else {
        return Ok(None);
    };
    let meta = session
        .engine
        .create_auto_snapshot(Some(&label), now_rfc3339())?;
    Ok(Some(meta.snapshot_id))
}

/// Records a committed non-transaction mutation for the active turn and broadcasts its diff.
pub(crate) async fn record_turn_mutation_and_broadcast(
    state: &AppState,
    canonical_dir: &Path,
    diff: &DocumentDiff,
    pre_snapshot_id: Option<String>,
    turn_context: Option<&TurnSnapshotContext>,
) {
    if let Some(ctx) = turn_context {
        state
            .chats
            .record_turn_mutation(canonical_dir, ctx, pre_snapshot_id)
            .await;
    }
    broadcast_diff(state, canonical_dir, diff);
}

/// Broadcasts a validated document diff to connected WebSocket clients.
pub(crate) fn broadcast_diff(state: &AppState, canonical_dir: &Path, diff: &DocumentDiff) {
    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        base_revision: diff.base_revision,
        revision: diff.revision,
        diff: diff.clone(),
    });
}

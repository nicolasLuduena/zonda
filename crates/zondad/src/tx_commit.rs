//! Shared mutation helpers for MCP/HTTP tool handlers: automatic pre-turn Time Travel
//! Snapshots, turn mutation accounting, and live `WsServerMessage::Diff` broadcasts.

use std::path::Path;

use serde_json::Value;
use tokio::runtime::{Handle, RuntimeFlavor};
use zonda_acp::TurnSnapshotContext;
use zonda_engine::{EngineError, ProjectEngine};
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
    let build = |_: &mut ProjectSession| Ok((transaction, ()));
    let (diff, ()) =
        commit_with_files(state, canonical_dir, session, turn_context, build, || {}).await?;
    Ok(diff)
}

/// Like [`commit_with_turn_context`], for an edit that comes with new files. See
/// [`commit_under_lock`] for `build` and `clean_up`.
pub(crate) async fn commit_with_files<T>(
    state: &AppState,
    canonical_dir: &Path,
    session: &mut ProjectSession,
    turn_context: Option<&TurnSnapshotContext>,
    build: impl FnOnce(&mut ProjectSession) -> Result<(Transaction, T), DaemonError>,
    clean_up: impl FnOnce(),
) -> Result<(DocumentDiff, T), DaemonError> {
    let pre_label = pre_turn_snapshot_label(state, canonical_dir, turn_context).await;
    let (diff, pre_snapshot_id, built) =
        commit_under_lock(session, pre_label.as_deref(), build, clean_up)?;
    record_turn_mutation_and_broadcast(state, canonical_dir, &diff, pre_snapshot_id, turn_context)
        .await;
    Ok((diff, built))
}

/// Commits the edit that `build` makes, or calls `clean_up` to remove the files that are of no use
/// without it. Both run under the lock of the Project. Without the lock nothing is removed: another
/// process may have found the same files and be about to commit an edit that uses them.
pub(crate) fn commit_under_lock<T>(
    session: &mut ProjectSession,
    pre_snapshot_label: Option<&str>,
    build: impl FnOnce(&mut ProjectSession) -> Result<(Transaction, T), DaemonError>,
    clean_up: impl FnOnce(),
) -> Result<(DocumentDiff, Option<String>, T), DaemonError> {
    let lock = off_worker(|| session.engine.lock())?;
    let committed = build(session).and_then(|(tx, built)| {
        let (diff, pre_snapshot) =
            session
                .engine
                .commit_with_pre_snapshot(tx, now_rfc3339(), pre_snapshot_label)?;
        Ok((diff, pre_snapshot.map(|meta| meta.snapshot_id), built))
    });
    if committed.is_err() {
        clean_up();
    }
    drop(lock);
    let committed = committed?;
    let _ = session.refresh_hashes();
    Ok(committed)
}

/// Runs work that can wait for another process to unlock a Project. Meanwhile the requests that
/// this worker of the runtime would handle move to another one.
pub(crate) fn off_worker<T>(work: impl FnOnce() -> T) -> T {
    match Handle::try_current().map(|handle| handle.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(work),
        _ => work(),
    }
}

/// Undoes or redoes one step.
pub(crate) fn step_through_history(
    state: &AppState,
    canonical_dir: &Path,
    session: &mut ProjectSession,
    step: fn(&mut ProjectEngine) -> Result<DocumentDiff, EngineError>,
) -> Result<DocumentDiff, DaemonError> {
    let result = step(&mut session.engine);
    if matches!(result, Err(EngineError::UnusableHistoryStep { .. })) {
        // The history is shorter now, which clients cannot tell from the error.
        state.send_resync(canonical_dir, session);
    }
    let diff = result?;
    let _ = session.refresh_hashes();
    Ok(diff)
}

/// Label for the automatic snapshot to take with the next edit, if it is the first of its turn.
pub(crate) async fn pre_turn_snapshot_label(
    state: &AppState,
    canonical_dir: &Path,
    turn_context: Option<&TurnSnapshotContext>,
) -> Option<String> {
    let ctx = turn_context?;
    state
        .chats
        .pre_turn_snapshot_label_if_needed(canonical_dir, ctx)
        .await
}

/// Captures an automatic pre-turn snapshot before a non-transaction mutation (undo, redo,
/// restore_snapshot). Callers must validate operation preconditions before calling.
pub(crate) fn capture_pre_turn_snapshot(
    session: &mut ProjectSession,
    label: Option<&str>,
) -> Result<Option<String>, DaemonError> {
    let Some(label) = label else {
        return Ok(None);
    };
    let meta = session
        .engine
        .create_auto_snapshot(Some(label), now_rfc3339())?;
    Ok(Some(meta.snapshot_id))
}

/// Records a committed mutation for the active turn and broadcasts its diff, also when the client
/// that asked for it hangs up meanwhile.
pub(crate) async fn record_turn_mutation_and_broadcast(
    state: &AppState,
    canonical_dir: &Path,
    diff: &DocumentDiff,
    pre_snapshot_id: Option<String>,
    turn_context: Option<&TurnSnapshotContext>,
) {
    let Some(ctx) = turn_context.cloned() else {
        broadcast_diff(state, canonical_dir, diff);
        return;
    };
    let (state, dir, diff) = (state.clone(), canonical_dir.to_path_buf(), diff.clone());
    let told = tokio::spawn(async move {
        state
            .chats
            .record_turn_mutation(&dir, &ctx, pre_snapshot_id)
            .await;
        broadcast_diff(&state, &dir, &diff);
    });
    let _ = told.await;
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

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;
    use zonda_doc::{INTERNALS_DIR_NAME, init_project_in_dir};
    use zonda_engine::PROJECT_LOCK_FILE_NAME;
    use zonda_proto::Command;

    use super::*;

    fn write_doc(path: &str) -> Transaction {
        let command = Command::UpsertCopyDoc {
            path: path.to_string(),
            content: "text".to_string(),
        };
        Transaction::single("Write", command).expect("tx")
    }

    #[test]
    fn files_are_only_removed_under_the_lock() {
        let tmp = TempDir::new().expect("tempdir");
        let (dir, _) =
            init_project_in_dir(tmp.path(), "Files", "2026-12-22T10:00:00Z").expect("init");
        let lock_file = dir.join(INTERNALS_DIR_NAME).join(PROJECT_LOCK_FILE_NAME);
        let mut session = ProjectSession::open(&dir).expect("open");

        fs::create_dir(&lock_file).expect("something else in its place");
        commit_under_lock(
            &mut session,
            None,
            |_| Ok((write_doc("docs/a.md"), ())),
            || panic!("removed files without the lock"),
        )
        .expect_err("no lock");
        fs::remove_dir(&lock_file).expect("remove");

        let mut removed = false;
        commit_under_lock(
            &mut session,
            None,
            |_| Err::<(Transaction, ()), _>(EngineError::NothingToUndo.into()),
            || {
                let other = fs::File::open(&lock_file).expect("lock file");
                assert!(matches!(
                    other.try_lock(),
                    Err(fs::TryLockError::WouldBlock)
                ));
                removed = true;
            },
        )
        .expect_err("nothing to commit");
        assert!(removed);

        commit_under_lock(
            &mut session,
            None,
            |_| Ok((write_doc("docs/a.md"), ())),
            || panic!("removed files of an edit that worked"),
        )
        .expect("commit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_project_is_opened_once() {
        let tmp = TempDir::new().expect("tempdir");
        let (dir, _) =
            init_project_in_dir(&tmp.path().join("proj"), "Once", "2026-12-22T10:00:00Z")
                .expect("init");
        let state = AppState::new_for_test(tmp.path().join("cfg"), tmp.path().join("projects"));
        let mut outside = ProjectEngine::open(&dir).expect("open");
        let lock = outside.lock().expect("lock");
        let opened: Vec<_> = (0..4)
            .map(|_| {
                let (state, dir) = (state.clone(), dir.to_string_lossy().into_owned());
                tokio::spawn(async move { state.get_or_open_session(&dir).await })
            })
            .collect();
        drop(lock);
        let mut sessions = Vec::new();
        for request in opened {
            sessions.push(request.await.expect("join").expect("open").1);
        }
        assert!(
            sessions
                .windows(2)
                .all(|pair| std::sync::Arc::ptr_eq(&pair[0], &pair[1]))
        );
    }
}

//! The turn a chat thread is running right now, as streamed so far.
//!
//! The chat file trails the stream (see `save_progress` in [`crate::chat`]), so this is what a
//! client reading the thread mid-turn gets. Recording an event and broadcasting it happen under
//! one lock, so a copy of the turn always contains exactly the events up to its sequence.

use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::broadcast;
use zonda_acp::{
    AgentEvent, ChatStore, ChatThread, ChatTurn, StopReason, ToolCallRecord, ToolCallStatus,
    TurnStatus,
};

use crate::chat::{
    hold_back_partial_secret, json_pretty_byte_cost, json_value_byte_cost, persist_terminal_turn,
    scrub_non_message_agent_event, scrub_turn_secrets, upsert_turn,
};
use crate::protocol::WsServerMessage;
use crate::time::now_rfc3339;

const MAX_STEPS_PER_TURN: usize = 512;

/// The error of a turn whose daemon went away before the turn ended.
/// The UI knows this text and shows it translated.
const INTERRUPTED: &str = "Zonda stopped before this turn finished";

/// Which turn of which chat a stream belongs to, where it is saved and who hears of it.
#[derive(Clone)]
pub(crate) struct TurnStream {
    pub(crate) store: ChatStore,
    pub(crate) project_dir: String,
    pub(crate) thread_id: String,
    pub(crate) turn_id: String,
    pub(crate) ws_tx: broadcast::Sender<WsServerMessage>,
}

impl TurnStream {
    fn send(&self, sequence: u64, event: AgentEvent) {
        let _ = self.ws_tx.send(WsServerMessage::AgentEvent {
            project_dir: self.project_dir.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: self.turn_id.clone(),
            sequence,
            event,
        });
    }
}

/// How and when a turn ended.
#[derive(Debug, Clone)]
pub(crate) struct TurnEnd {
    status: TurnStatus,
    stop_reason: StopReason,
    error: Option<String>,
    completed_at: String,
}

impl TurnEnd {
    pub(crate) fn stopped(stop_reason: StopReason) -> Self {
        Self {
            status: match stop_reason {
                StopReason::Cancelled => TurnStatus::Cancelled,
                StopReason::Error => TurnStatus::Failed,
                StopReason::EndTurn | StopReason::MaxTokens | StopReason::Refusal => {
                    TurnStatus::Completed
                }
            },
            stop_reason,
            error: None,
            completed_at: now_rfc3339(),
        }
    }

    pub(crate) fn failed(error: String) -> Self {
        Self {
            error: Some(error),
            ..Self::stopped(StopReason::Error)
        }
    }

    /// Whether the turn broke off, as opposed to the agent ending it. The agent's session cannot
    /// be used any further.
    pub(crate) fn is_failure(&self) -> bool {
        self.error.is_some()
    }

    fn apply_to(&self, turn: &mut ChatTurn) {
        turn.status = self.status;
        turn.stop_reason = Some(self.stop_reason);
        turn.error.clone_from(&self.error);
        turn.completed_at = Some(self.completed_at.clone());
    }

    fn into_event(self) -> AgentEvent {
        match self.error {
            Some(error) => AgentEvent::TurnFailed { error },
            None => AgentEvent::TurnCompleted {
                stop_reason: self.stop_reason,
            },
        }
    }
}

pub(crate) struct LiveTurn {
    pub(crate) turn: ChatTurn,
    /// Sequence of the last event sent out; 0 before the first.
    sequence: u64,
    /// Set once the agent is done, while the turn still waits for its Turn Receipt.
    pub(crate) end: Option<TurnEnd>,
    output_bytes: usize,
    /// What the turn may still add to its chat file.
    pub(crate) max_output_bytes: usize,
    /// Kept out of every copy of the turn that leaves this process or is saved.
    pub(crate) secrets: Vec<String>,
    stream: TurnStream,
}

impl LiveTurn {
    pub(crate) fn new(
        turn: ChatTurn,
        max_output_bytes: usize,
        secrets: Vec<String>,
        stream: TurnStream,
    ) -> Self {
        Self {
            turn,
            sequence: 0,
            end: None,
            output_bytes: 0,
            max_output_bytes,
            secrets,
            stream,
        }
    }

    /// Adds what the agent just streamed to the turn and sends it out. An error means the turn
    /// must end because `event` no longer fits.
    pub(crate) fn record(&mut self, event: AgentEvent) -> Result<(), String> {
        self.apply(&event)?;
        self.send(event);
        Ok(())
    }

    /// Sends out an event of this turn that does not change the turn itself.
    pub(crate) fn send(&mut self, event: AgentEvent) {
        self.sequence = self.sequence.saturating_add(1);
        let event = scrub_non_message_agent_event(event, &self.secrets);
        self.stream.send(self.sequence, event);
    }

    /// Saves the turn as ended. The caller holds the thread's store lock.
    pub(crate) fn save_ended(self, end: TurnEnd) -> EndedTurn {
        let Self {
            mut turn,
            sequence,
            end: agent_end,
            secrets,
            stream,
            ..
        } = self;
        let end = agent_end.unwrap_or(end);
        end.apply_to(&mut turn);
        let save_error =
            persist_terminal_turn(&stream.store, &stream.thread_id, turn.clone(), &secrets);
        let unsaved = save_error.as_ref().and_then(|reason| {
            // A turn that was only too large is in the file already, as failed.
            let thread = stream.store.load_thread(&stream.thread_id).ok();
            let is_ended = thread.is_some_and(|thread| {
                thread
                    .turns
                    .iter()
                    .any(|t| t.turn_id == turn.turn_id && t.status != TurnStatus::Running)
            });
            (!is_ended).then(|| UnsavedTurn::new(turn, reason.clone(), &secrets))
        });
        EndedTurn {
            is_saved: save_error.is_none(),
            unsaved,
            end: save_error.map_or(end, TurnEnd::failed),
            sequence,
            secrets,
            stream,
        }
    }

    fn charge(&mut self, bytes: usize, what: &str) -> Result<(), String> {
        let total = self.output_bytes.saturating_add(bytes);
        if total > self.max_output_bytes {
            return Err(format!(
                "ACP turn {what} exceeded remaining chat file budget ({} bytes)",
                self.max_output_bytes
            ));
        }
        self.output_bytes = total;
        Ok(())
    }

    fn apply(&mut self, event: &AgentEvent) -> Result<(), String> {
        match event {
            AgentEvent::MessageChunk { text } => {
                self.charge(json_value_byte_cost(text), "output")?;
                self.turn.assistant_text.push_str(text);
            }
            AgentEvent::ThoughtChunk { text } => {
                self.charge(json_value_byte_cost(text), "output")?;
                self.turn
                    .thought_text
                    .get_or_insert_with(String::new)
                    .push_str(text);
            }
            AgentEvent::ToolCall(step) => {
                // An agent may announce a step again to change it; the step stays where it is.
                let previous = self.step(&step.tool_call_id);
                let record = ToolCallRecord {
                    tool_call_id: step.tool_call_id.clone(),
                    title: step.title.clone(),
                    kind: step
                        .kind
                        .clone()
                        .or_else(|| previous.and_then(|p| p.kind.clone())),
                    status: step.status,
                    raw_input: step
                        .raw_input
                        .clone()
                        .or_else(|| previous.and_then(|p| p.raw_input.clone())),
                    raw_output: previous.and_then(|p| p.raw_output.clone()),
                    text_offset: match previous {
                        Some(p) => p.text_offset,
                        None => Some(self.turn.assistant_text.len() as u64),
                    },
                };
                self.put_step(record, "step payload")?;
            }
            AgentEvent::ToolCallUpdate(update) => {
                let mut record =
                    self.step(&update.tool_call_id)
                        .cloned()
                        .unwrap_or_else(|| ToolCallRecord {
                            tool_call_id: update.tool_call_id.clone(),
                            title: "Tool call".to_string(),
                            kind: None,
                            status: ToolCallStatus::InProgress,
                            raw_input: None,
                            raw_output: None,
                            text_offset: Some(self.turn.assistant_text.len() as u64),
                        });
                if let Some(title) = &update.title {
                    record.title.clone_from(title);
                }
                if let Some(status) = update.status {
                    record.status = status;
                }
                if update.raw_output.is_some() {
                    record.raw_output.clone_from(&update.raw_output);
                }
                self.put_step(record, "step update")?;
            }
            AgentEvent::ConfigOptionsUpdated { .. }
            | AgentEvent::CurrentModeUpdated { .. }
            | AgentEvent::TurnCompleted { .. }
            | AgentEvent::TurnFailed { .. } => {}
        }
        Ok(())
    }

    pub(crate) fn step(&self, tool_call_id: &str) -> Option<&ToolCallRecord> {
        self.turn
            .steps
            .iter()
            .find(|step| step.tool_call_id == tool_call_id)
    }

    /// Replaces the step with the same id, or adds it at the end.
    fn put_step(&mut self, record: ToolCallRecord, what: &str) -> Result<(), String> {
        let previous = self.step(&record.tool_call_id);
        if previous.is_none() && self.turn.steps.len() >= MAX_STEPS_PER_TURN {
            return Err(format!(
                "ACP turn exceeded maximum allowed tool-call steps ({MAX_STEPS_PER_TURN})"
            ));
        }
        let grown_by = json_pretty_byte_cost(&record)
            .saturating_sub(previous.map_or(0, json_pretty_byte_cost));
        self.charge(grown_by, what)?;
        let slot = self
            .turn
            .steps
            .iter_mut()
            .find(|step| step.tool_call_id == record.tool_call_id);
        match slot {
            Some(step) => *step = record,
            None => self.turn.steps.push(record),
        }
        Ok(())
    }
}

/// A turn that is over and out of [`LiveTurnSlot`], but whose clients do not know yet.
pub(crate) struct EndedTurn {
    pub(crate) end: TurnEnd,
    /// Whether the turn was saved whole.
    pub(crate) is_saved: bool,
    /// Set when the chat file still has the turn as running.
    pub(crate) unsaved: Option<UnsavedTurn>,
    sequence: u64,
    secrets: Vec<String>,
    stream: TurnStream,
}

impl EndedTurn {
    pub(crate) fn announce(self) {
        let event = scrub_non_message_agent_event(self.end.into_event(), &self.secrets);
        self.stream.send(self.sequence.saturating_add(1), event);
    }
}

/// A turn that ended while its chat file could not be written, without secrets.
pub(crate) struct UnsavedTurn {
    turn: ChatTurn,
    /// Why it could not be saved.
    reason: String,
}

impl UnsavedTurn {
    fn new(mut turn: ChatTurn, reason: String, secrets: &[String]) -> Self {
        scrub_turn_secrets(&mut turn, secrets);
        // Clients were told that the turn failed, without a Turn Receipt.
        turn.snapshot_link = None;
        turn.diff_summary = None;
        Self { turn, reason }
    }

    /// Puts the turn into `thread` and tries to save that. Returns the turn when it could not be
    /// saved again; `thread` then has it as failed. The caller holds the thread's store lock.
    pub(crate) fn save_into(self, store: &ChatStore, thread: &mut ChatThread) -> Option<Self> {
        upsert_turn(thread, self.turn.clone());
        if let Some(completed_at) = &self.turn.completed_at
            && *completed_at > thread.updated_at
        {
            thread.updated_at.clone_from(completed_at);
        }
        if store.save_thread(thread).is_ok() {
            return None;
        }
        let mut failed = self.turn.clone();
        failed.status = TurnStatus::Failed;
        failed.stop_reason = Some(StopReason::Error);
        failed.error = Some(self.reason.clone());
        upsert_turn(thread, failed);
        Some(self)
    }
}

/// Holds the running turn of one thread, if it has one.
#[derive(Default)]
pub(crate) struct LiveTurnSlot(Mutex<Option<LiveTurn>>);

impl LiveTurnSlot {
    fn lock(&self) -> MutexGuard<'_, Option<LiveTurn>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set(&self, live: LiveTurn) {
        *self.lock() = Some(live);
    }

    /// Runs `f` on the turn `turn_id`, or returns `None` when that turn is no longer running.
    pub(crate) fn with<R>(&self, turn_id: &str, f: impl FnOnce(&mut LiveTurn) -> R) -> Option<R> {
        self.lock()
            .as_mut()
            .filter(|live| live.turn.turn_id == turn_id)
            .map(f)
    }

    pub(crate) fn take(&self, turn_id: &str) -> Option<LiveTurn> {
        self.lock().take_if(|live| live.turn.turn_id == turn_id)
    }

    pub(crate) fn take_any(&self) -> Option<LiveTurn> {
        self.lock().take()
    }

    /// The running turn without secrets, and the sequence of the last event it contains.
    pub(crate) fn snapshot(&self) -> Option<(ChatTurn, u64)> {
        let (mut turn, sequence, secrets) = self
            .lock()
            .as_ref()
            .map(|live| (live.turn.clone(), live.sequence, live.secrets.clone()))?;
        scrub_turn_secrets(&mut turn, &secrets);
        Some((turn, sequence))
    }

    /// The running turn as it may be written to disk: also without the part of a secret that the
    /// agent has streamed so far.
    pub(crate) fn checkpoint(&self) -> Option<ChatTurn> {
        let (mut turn, _) = self.snapshot()?;
        let secrets = self.lock().as_ref()?.secrets.clone();
        hold_back_partial_secret(&mut turn.assistant_text, &secrets);
        if let Some(thought) = turn.thought_text.as_mut() {
            hold_back_partial_secret(thought, &secrets);
        }
        let end = turn.assistant_text.len() as u64;
        for offset in turn.steps.iter_mut().filter_map(|s| s.text_offset.as_mut()) {
            *offset = end.min(*offset);
        }
        Some(turn)
    }
}

/// Ends every turn of a saved thread that says it is running but is not `live_turn_id`: the
/// daemon that ran it is gone. Returns the positions of those turns.
///
/// `updated_at` is left alone, so that opening an old chat does not make it the latest one; it is
/// also the last time the turn is known to have run.
pub(crate) fn end_abandoned_turns(
    thread: &mut ChatThread,
    live_turn_id: Option<&str>,
) -> Vec<usize> {
    let end = TurnEnd {
        completed_at: thread.updated_at.clone(),
        ..TurnEnd::failed(INTERRUPTED.to_string())
    };
    let mut ended = Vec::new();
    for (idx, turn) in thread.turns.iter_mut().enumerate() {
        if turn.status == TurnStatus::Running && live_turn_id != Some(turn.turn_id.as_str()) {
            end.apply_to(turn);
            ended.push(idx);
        }
    }
    ended
}

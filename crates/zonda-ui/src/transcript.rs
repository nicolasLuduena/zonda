use std::collections::{BTreeMap, BTreeSet};

use zonda_doc::{CompositionKind, Project, TrackKind, TranscriptDocument};
use zonda_proto::{Command, Transaction, TranscriptCutMode, TranscriptCutSpan};
use zonda_time::{TICKS_PER_SECOND, Ticks};

use crate::i18n::{FluentArgs, I18nCatalog};
use crate::playback::resolve_active_timed_composition;

/// Maximum number of word rows materialized in the Transcript tab UI per pass so very large
/// transcripts stay well within the 120Hz UI frame budget.
pub const MAX_VISIBLE_TRANSCRIPT_WORDS: usize = 256;

/// Inclusive word-index selection range inside the active Whisper transcript.
///
/// `anchor` records the first clicked word and `focus` records the most recently extended word;
/// [`Self::start_index`] and [`Self::end_index`] always normalize into ascending order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WordSpanSelection {
    pub anchor: u32,
    pub focus: u32,
}

impl WordSpanSelection {
    /// Creates a single-word selection covering `index..=index`.
    pub const fn single(index: u32) -> Self {
        Self {
            anchor: index,
            focus: index,
        }
    }

    /// Creates a normalized inclusive range covering `min(start, end)..=max(start, end)`.
    pub const fn range(start: u32, end: u32) -> Self {
        if start <= end {
            Self {
                anchor: start,
                focus: end,
            }
        } else {
            Self {
                anchor: end,
                focus: start,
            }
        }
    }

    /// Returns the inclusive lower word index of the selection.
    pub const fn start_index(self) -> u32 {
        if self.anchor <= self.focus {
            self.anchor
        } else {
            self.focus
        }
    }

    /// Returns the inclusive upper word index of the selection.
    pub const fn end_index(self) -> u32 {
        if self.anchor <= self.focus {
            self.focus
        } else {
            self.anchor
        }
    }

    /// Returns the number of selected words (always `>= 1`).
    pub const fn word_count(self) -> u32 {
        self.end_index()
            .saturating_sub(self.start_index())
            .saturating_add(1)
    }

    /// Returns `true` when `index` falls inside `[start_index, end_index]`.
    pub const fn contains(self, index: u32) -> bool {
        index >= self.start_index() && index <= self.end_index()
    }
}

/// UI-ready view row for a single timed word token inside [`ActiveTranscriptView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptWordRow {
    pub index: u32,
    pub text: String,
    pub transcript_start: Ticks,
    pub transcript_end: Ticks,
    pub timeline_start: Ticks,
    pub timeline_end: Ticks,
    pub confidence_bps: Option<u16>,
    pub is_selected: bool,
    pub is_span_start: bool,
    pub is_span_end: bool,
}

/// Selectable transcript entry available for the active timed `Composition`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableTranscriptOption {
    pub transcript_id: String,
    pub language: String,
    pub word_count: u32,
    pub duration: Ticks,
    pub is_active: bool,
}

/// Resolved read-only projection of the active timed `Composition`'s Whisper transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveTranscriptView {
    pub composition_id: String,
    pub composition_name: String,
    pub timeline_duration: Ticks,
    pub transcript_id: String,
    pub language: String,
    pub asset_path: String,
    pub timeline_offset: Ticks,
    pub total_word_count: u32,
    pub truncated_word_count: usize,
    pub duration: Ticks,
    pub available_transcripts: Vec<AvailableTranscriptOption>,
    pub words: Vec<TranscriptWordRow>,
    pub selection: Option<WordSpanSelection>,
    pub selected_timeline_range: Option<(Ticks, Ticks)>,
    pub cut_mode: TranscriptCutMode,
    pub can_dispatch_cut: bool,
}

/// Structured validation errors produced before dispatching a `TranscriptCut` transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranscriptActionError {
    CompositionNotFound {
        id: String,
    },
    CompositionNotTimed {
        id: String,
    },
    TranscriptNotFound {
        id: String,
    },
    TranscriptDocumentNotLoaded {
        id: String,
    },
    NoWordSpanSelected,
    WordIndexOutOfRange {
        index: u32,
        word_count: u32,
    },
    CannotDeleteAllWords {
        word_count: u32,
    },
    NoRemovableRanges,
    SpanExceedsTimelineDuration,
    SharedAcrossCompositions {
        transcript_id: String,
        other_composition_id: String,
    },
    Protocol {
        reason: String,
    },
}

/// Pure UI interaction state for the Studio Transcript tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptPanelState {
    selected_transcript_id: Option<String>,
    selection: Option<WordSpanSelection>,
    span_extend_armed: bool,
    cut_mode: TranscriptCutMode,
    last_seek_word_index: Option<u32>,
    last_seek_tick: Option<Ticks>,
    cut_pending: bool,
    panel_error: Option<String>,
    panel_notice: Option<String>,
}

impl Default for TranscriptPanelState {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscriptPanelState {
    /// Creates an empty Transcript panel state defaulting to [`TranscriptCutMode::DeleteSpans`].
    pub fn new() -> Self {
        Self {
            selected_transcript_id: None,
            selection: None,
            span_extend_armed: false,
            cut_mode: TranscriptCutMode::DeleteSpans,
            last_seek_word_index: None,
            last_seek_tick: None,
            cut_pending: false,
            panel_error: None,
            panel_notice: None,
        }
    }

    pub fn selected_transcript_id(&self) -> Option<&str> {
        self.selected_transcript_id.as_deref()
    }

    /// Selects a specific transcript by ID and clears stale selection/messages.
    pub fn select_transcript(&mut self, transcript_id: String) {
        self.selected_transcript_id = Some(transcript_id);
        self.selection = None;
        self.span_extend_armed = false;
        self.last_seek_word_index = None;
        self.last_seek_tick = None;
        self.panel_error = None;
        self.panel_notice = None;
    }

    pub fn selection(&self) -> Option<WordSpanSelection> {
        self.selection
    }

    pub fn span_extend_armed(&self) -> bool {
        self.span_extend_armed
    }

    /// Toggles armed multi-word span extension. Arms only when an anchor word is selected.
    pub fn toggle_span_extend(&mut self) -> bool {
        if self.span_extend_armed {
            self.span_extend_armed = false;
        } else if self.selection.is_some() {
            self.span_extend_armed = true;
        }
        self.span_extend_armed
    }

    pub fn set_span_extend_armed(&mut self, armed: bool) {
        self.span_extend_armed = armed && self.selection.is_some();
    }

    pub fn cut_mode(&self) -> TranscriptCutMode {
        self.cut_mode
    }

    pub fn set_cut_mode(&mut self, mode: TranscriptCutMode) {
        self.cut_mode = mode;
        self.panel_error = None;
    }

    pub fn last_seek_word_index(&self) -> Option<u32> {
        self.last_seek_word_index
    }

    pub fn last_seek_tick(&self) -> Option<Ticks> {
        self.last_seek_tick
    }

    pub fn is_cut_pending(&self) -> bool {
        self.cut_pending
    }

    pub fn set_cut_pending(&mut self, pending: bool) {
        self.cut_pending = pending;
    }

    pub fn error(&self) -> Option<&str> {
        self.panel_error.as_deref()
    }

    pub fn set_error(&mut self, error: Option<String>) {
        self.panel_error = error;
    }

    pub fn notice(&self) -> Option<&str> {
        self.panel_notice.as_deref()
    }

    pub fn set_notice(&mut self, notice: Option<String>) {
        self.panel_notice = notice;
    }

    /// Handles a user clicking `word_index`: records the exact seek target and updates the
    /// word-span selection (extending from the prior anchor when `extend` or `span_extend_armed`).
    pub fn click_word(
        &mut self,
        word_index: u32,
        seek_tick: Ticks,
        extend: bool,
    ) -> WordSpanSelection {
        self.last_seek_word_index = Some(word_index);
        self.last_seek_tick = Some(seek_tick);
        self.panel_error = None;

        let next = if (extend || self.span_extend_armed)
            && let Some(prev) = self.selection
        {
            WordSpanSelection {
                anchor: prev.anchor,
                focus: word_index,
            }
        } else {
            WordSpanSelection::single(word_index)
        };
        self.selection = Some(next);
        self.span_extend_armed = false;
        next
    }

    /// Explicitly selects an inclusive word span `[start_index..=end_index]`.
    pub fn select_word_span(&mut self, start_index: u32, end_index: u32) -> WordSpanSelection {
        let next = WordSpanSelection::range(start_index, end_index);
        self.selection = Some(next);
        self.span_extend_armed = false;
        self.panel_error = None;
        next
    }

    /// Clears the active word selection and disarms span extension.
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.span_extend_armed = false;
    }

    /// Reconciles selection and active transcript ID after a mirror diff, cut, or deliverable switch.
    pub fn reconcile_with_view(&mut self, active_transcript_id: Option<&str>, word_count: u32) {
        if self.selected_transcript_id.as_deref() != active_transcript_id {
            self.selected_transcript_id = active_transcript_id.map(ToOwned::to_owned);
            self.selection = None;
            self.span_extend_armed = false;
            self.last_seek_word_index = None;
            self.last_seek_tick = None;
            self.panel_error = None;
            self.panel_notice = None;
            return;
        }
        if word_count == 0
            || self
                .selection
                .is_some_and(|sel| sel.end_index() >= word_count)
        {
            self.selection = None;
            self.span_extend_armed = false;
        }
        if self
            .last_seek_word_index
            .is_some_and(|idx| idx >= word_count)
        {
            self.last_seek_word_index = None;
        }
    }

    /// Resets all Transcript panel state back to defaults (project switch or disconnect).
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

/// Formats an exact `zonda_time::Ticks` timestamp into fixed-width integer `MM:SS.mmm`
/// (or `HH:MM:SS.mmm` when `>= 1 hour`) with zero floating-point drift.
pub fn format_transcript_timestamp(ticks: Ticks) -> String {
    let clamped = ticks.as_i64().max(0) as u128;
    let tps = TICKS_PER_SECOND as u128;
    let total_ms = (clamped.saturating_mul(1000).saturating_add(tps / 2)) / tps;
    let ms = total_ms % 1000;
    let total_secs = total_ms / 1000;
    let secs = total_secs % 60;
    let total_mins = total_secs / 60;
    let mins = total_mins % 60;
    let hours = total_mins / 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{secs:02}.{ms:03}")
    } else {
        format!("{mins:02}:{secs:02}.{ms:03}")
    }
}

/// Returns a deterministic, collision-free element key for a transcript selector button.
///
/// Uses an injective byte encoding so colliding raw identifiers like `"a:1"`, `"a-1"`, `"a_1"`,
/// `"a/1"`, and `"TR-EN"` always map to strictly distinct element keys.
pub fn transcript_selector_key(transcript_id: &str) -> String {
    if transcript_id.is_empty() {
        return "transcript-select-_empty_".to_string();
    }
    let mut out = String::with_capacity("transcript-select-".len() + transcript_id.len());
    out.push_str("transcript-select-");
    for byte in transcript_id.as_bytes() {
        match *byte {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' => out.push(*byte as char),
            b'_' => out.push_str("__"),
            other => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "_{other:02x}_");
            }
        }
    }
    out
}

/// Returns the deterministic element key for clickable word token `word_index`.
pub fn transcript_word_key(word_index: u32) -> String {
    format!("transcript-word-{word_index}")
}

/// Formats a deterministic machine-readable state marker stored in `transcript-state-summary`
/// for structured tree assertions.
pub fn format_transcript_tree_marker(
    transcript_id: &str,
    word_count: u32,
    selection: Option<WordSpanSelection>,
    last_seek_tick: Option<Ticks>,
    cut_mode: TranscriptCutMode,
) -> String {
    let sel_part = match selection {
        Some(sel) => format!("{}..={}", sel.start_index(), sel.end_index()),
        None => "none".to_string(),
    };
    let seek_part = match last_seek_tick {
        Some(tick) => tick.as_i64().to_string(),
        None => "none".to_string(),
    };
    let mode_part = match cut_mode {
        TranscriptCutMode::DeleteSpans => "delete",
        TranscriptCutMode::KeepSpans => "keep",
    };
    format!(
        "transcript={transcript_id};words={word_count};sel={sel_part};seek={seek_part};mode={mode_part}"
    )
}

/// Resolves the active timed `Composition`'s clickable Whisper transcript view.
///
/// Returns `None` when the active composition is static, absent, or has no loaded transcript.
pub fn resolve_active_transcript_view(
    project: &Project,
    transcript_docs: &BTreeMap<String, TranscriptDocument>,
    selected_deliverable_id: Option<&str>,
    selected_composition_id: Option<&str>,
    panel_state: &TranscriptPanelState,
) -> Option<ActiveTranscriptView> {
    let meta = resolve_active_timed_composition(
        project,
        selected_deliverable_id,
        selected_composition_id,
    )?;
    let comp = project.compositions.get(&meta.composition_id)?;
    let CompositionKind::Timed { timeline } = &comp.body else {
        return None;
    };

    let candidate_ids =
        resolve_candidate_transcript_ids(project, transcript_docs, &meta.composition_id, timeline);
    if candidate_ids.is_empty() {
        return None;
    }

    let active_id = panel_state
        .selected_transcript_id()
        .filter(|id| candidate_ids.iter().any(|cand| cand == id))
        .map(ToOwned::to_owned)
        .or_else(|| candidate_ids.first().cloned())?;

    let asset = project.transcripts.get(&active_id)?;
    let doc = transcript_docs.get(&active_id)?;
    let timeline_offset = resolve_transcript_timeline_offset(timeline, &active_id);

    let total_word_count = u32::try_from(doc.words.len()).unwrap_or(u32::MAX);
    let active_selection = panel_state
        .selection()
        .filter(|sel| sel.end_index() < total_word_count);

    let selected_timeline_range = active_selection.and_then(|sel| {
        let first = doc.words.get(sel.start_index() as usize)?;
        let last = doc.words.get(sel.end_index() as usize)?;
        let start_tl = clamp_to_timeline(
            timeline_offset.checked_add(first.start).ok()?,
            meta.duration,
        );
        let end_tl = clamp_to_timeline(timeline_offset.checked_add(last.end).ok()?, meta.duration);
        Some((start_tl, end_tl.max(start_tl)))
    });

    let available_transcripts = candidate_ids
        .iter()
        .filter_map(|id| {
            let opt_doc = transcript_docs.get(id)?;
            Some(AvailableTranscriptOption {
                transcript_id: id.clone(),
                language: opt_doc.language.clone(),
                word_count: u32::try_from(opt_doc.words.len()).unwrap_or(u32::MAX),
                duration: opt_doc.duration(),
                is_active: id == &active_id,
            })
        })
        .collect();

    let visible_len = doc.words.len().min(MAX_VISIBLE_TRANSCRIPT_WORDS);
    let truncated_word_count = doc.words.len().saturating_sub(visible_len);
    let mut words = Vec::with_capacity(visible_len);
    for word in doc.words.iter().take(visible_len) {
        let timeline_start = clamp_to_timeline(
            timeline_offset.checked_add(word.start).unwrap_or(word.start),
            meta.duration,
        );
        let timeline_end = clamp_to_timeline(
            timeline_offset.checked_add(word.end).unwrap_or(word.end),
            meta.duration,
        )
        .max(timeline_start);
        let is_selected = active_selection.is_some_and(|sel| sel.contains(word.index));
        let is_span_start = active_selection.is_some_and(|sel| sel.start_index() == word.index);
        let is_span_end = active_selection.is_some_and(|sel| sel.end_index() == word.index);
        words.push(TranscriptWordRow {
            index: word.index,
            text: word.text.clone(),
            transcript_start: word.start,
            transcript_end: word.end,
            timeline_start,
            timeline_end,
            confidence_bps: word.confidence_bps,
            is_selected,
            is_span_start,
            is_span_end,
        });
    }

    let can_dispatch_cut = !panel_state.is_cut_pending()
        && active_selection.is_some_and(|sel| {
            build_transcript_cut_transaction(
                project,
                transcript_docs,
                &meta.composition_id,
                &active_id,
                panel_state.cut_mode(),
                sel,
                timeline_offset,
                "Transcript cut".to_string(),
            )
            .is_ok()
        });

    Some(ActiveTranscriptView {
        composition_id: meta.composition_id,
        composition_name: meta.composition_name,
        timeline_duration: meta.duration,
        transcript_id: active_id,
        language: doc.language.clone(),
        asset_path: asset.asset_path.clone(),
        timeline_offset,
        total_word_count,
        truncated_word_count,
        duration: doc.duration(),
        available_transcripts,
        words,
        selection: active_selection,
        selected_timeline_range,
        cut_mode: panel_state.cut_mode(),
        can_dispatch_cut,
    })
}

/// Returns the exact `zonda_time::Ticks` playhead target for clicking `word_index` in `view`.
pub fn word_seek_target_tick(view: &ActiveTranscriptView, word_index: u32) -> Option<Ticks> {
    view.words
        .iter()
        .find(|row| row.index == word_index)
        .map(|row| row.timeline_start)
}

/// Validates inputs and constructs a typed `Command::TranscriptCut` `Transaction` for the local daemon.
#[allow(clippy::too_many_arguments)]
pub fn build_transcript_cut_transaction(
    project: &Project,
    transcript_docs: &BTreeMap<String, TranscriptDocument>,
    composition_id: &str,
    transcript_id: &str,
    mode: TranscriptCutMode,
    selection: WordSpanSelection,
    timeline_offset: Ticks,
    tx_label: String,
) -> Result<Transaction, TranscriptActionError> {
    let comp = project.compositions.get(composition_id).ok_or_else(|| {
        TranscriptActionError::CompositionNotFound {
            id: composition_id.to_string(),
        }
    })?;
    let CompositionKind::Timed { timeline } = &comp.body else {
        return Err(TranscriptActionError::CompositionNotTimed {
            id: composition_id.to_string(),
        });
    };

    if !project.transcripts.contains_key(transcript_id) {
        return Err(TranscriptActionError::TranscriptNotFound {
            id: transcript_id.to_string(),
        });
    }
    let doc = transcript_docs.get(transcript_id).ok_or_else(|| {
        TranscriptActionError::TranscriptDocumentNotLoaded {
            id: transcript_id.to_string(),
        }
    })?;

    if let Some(other_comp_id) =
        find_other_caption_referencing_composition(project, composition_id, transcript_id)
    {
        return Err(TranscriptActionError::SharedAcrossCompositions {
            transcript_id: transcript_id.to_string(),
            other_composition_id: other_comp_id,
        });
    }

    let word_count = u32::try_from(doc.words.len()).unwrap_or(u32::MAX);
    if word_count == 0 {
        return Err(TranscriptActionError::NoWordSpanSelected);
    }

    let start_index = selection.start_index();
    let end_index = selection.end_index();
    if end_index >= word_count {
        return Err(TranscriptActionError::WordIndexOutOfRange {
            index: end_index,
            word_count,
        });
    }

    if mode == TranscriptCutMode::DeleteSpans
        && start_index == 0
        && end_index.saturating_add(1) == word_count
    {
        return Err(TranscriptActionError::CannotDeleteAllWords { word_count });
    }

    if timeline_offset < Ticks::ZERO {
        return Err(TranscriptActionError::SpanExceedsTimelineDuration);
    }
    let transcript_timeline_end = timeline_offset
        .checked_add(doc.duration())
        .map_err(|_| TranscriptActionError::SpanExceedsTimelineDuration)?;
    if transcript_timeline_end > timeline.duration {
        return Err(TranscriptActionError::SpanExceedsTimelineDuration);
    }

    let start_word =
        doc.words
            .get(start_index as usize)
            .ok_or(TranscriptActionError::WordIndexOutOfRange {
                index: start_index,
                word_count,
            })?;
    let end_word =
        doc.words
            .get(end_index as usize)
            .ok_or(TranscriptActionError::WordIndexOutOfRange {
                index: end_index,
                word_count,
            })?;
    let span_duration = end_word
        .end
        .checked_sub(start_word.start)
        .map_err(|_| TranscriptActionError::SpanExceedsTimelineDuration)?;
    if span_duration <= Ticks::ZERO {
        return Err(TranscriptActionError::NoWordSpanSelected);
    }
    if mode == TranscriptCutMode::DeleteSpans && span_duration >= timeline.duration {
        return Err(TranscriptActionError::SpanExceedsTimelineDuration);
    }
    if mode == TranscriptCutMode::KeepSpans {
        let span_timeline_start = timeline_offset
            .checked_add(start_word.start)
            .map_err(|_| TranscriptActionError::SpanExceedsTimelineDuration)?;
        let span_timeline_end = timeline_offset
            .checked_add(end_word.end)
            .map_err(|_| TranscriptActionError::SpanExceedsTimelineDuration)?;
        if span_timeline_start == Ticks::ZERO && span_timeline_end == timeline.duration {
            return Err(TranscriptActionError::NoRemovableRanges);
        }
    }

    let offset_opt = (timeline_offset != Ticks::ZERO).then_some(timeline_offset);
    Transaction::single(
        tx_label,
        Command::TranscriptCut {
            composition_id: composition_id.to_string(),
            transcript_id: transcript_id.to_string(),
            mode,
            spans: vec![TranscriptCutSpan::Words {
                start_index,
                end_index,
            }],
            timeline_offset: offset_opt,
        },
    )
    .map_err(|err| TranscriptActionError::Protocol {
        reason: err.to_string(),
    })
}

/// Localizes every [`TranscriptActionError`] variant through the active BCP-47 Fluent catalog.
pub fn localize_transcript_action_error(
    catalog: &I18nCatalog,
    err: &TranscriptActionError,
) -> String {
    match err {
        TranscriptActionError::CompositionNotFound { id } => {
            let mut args = FluentArgs::new();
            args.set("id", id.clone());
            catalog.lookup_args("transcript-err-comp-not-found", &args)
        }
        TranscriptActionError::CompositionNotTimed { id } => {
            let mut args = FluentArgs::new();
            args.set("id", id.clone());
            catalog.lookup_args("transcript-err-comp-not-timed", &args)
        }
        TranscriptActionError::TranscriptNotFound { id } => {
            let mut args = FluentArgs::new();
            args.set("id", id.clone());
            catalog.lookup_args("transcript-err-not-found", &args)
        }
        TranscriptActionError::TranscriptDocumentNotLoaded { id } => {
            let mut args = FluentArgs::new();
            args.set("id", id.clone());
            catalog.lookup_args("transcript-err-doc-not-loaded", &args)
        }
        TranscriptActionError::NoWordSpanSelected => catalog.lookup("transcript-err-no-selection"),
        TranscriptActionError::WordIndexOutOfRange { index, word_count } => {
            let mut args = FluentArgs::new();
            args.set("index", i64::from(*index));
            args.set("count", i64::from(*word_count));
            catalog.lookup_args("transcript-err-word-out-of-range", &args)
        }
        TranscriptActionError::CannotDeleteAllWords { word_count } => {
            let mut args = FluentArgs::new();
            args.set("count", i64::from(*word_count));
            catalog.lookup_args("transcript-err-cannot-delete-all", &args)
        }
        TranscriptActionError::NoRemovableRanges => {
            catalog.lookup("transcript-err-no-removable-ranges")
        }
        TranscriptActionError::SpanExceedsTimelineDuration => {
            catalog.lookup("transcript-err-exceeds-duration")
        }
        TranscriptActionError::SharedAcrossCompositions {
            transcript_id,
            other_composition_id,
        } => {
            let mut args = FluentArgs::new();
            args.set("transcript", transcript_id.clone());
            args.set("other", other_composition_id.clone());
            catalog.lookup_args("transcript-err-shared-across-compositions", &args)
        }
        TranscriptActionError::Protocol { reason } => {
            let mut args = FluentArgs::new();
            args.set("reason", reason.clone());
            catalog.lookup_args("transcript-err-protocol", &args)
        }
    }
}

fn clamp_to_timeline(tick: Ticks, duration: Ticks) -> Ticks {
    let dur = duration.as_i64().max(0);
    Ticks::new(tick.as_i64().clamp(0, dur))
}

fn find_other_caption_referencing_composition(
    project: &Project,
    active_composition_id: &str,
    transcript_id: &str,
) -> Option<String> {
    for (other_id, other_comp) in &project.compositions {
        if other_id == active_composition_id {
            continue;
        }
        if let CompositionKind::Timed { timeline } = &other_comp.body
            && timeline.tracks.iter().any(|track| {
                track.kind == TrackKind::Caption
                    && track.clips.iter().any(|clip| clip.media_id == transcript_id)
            })
        {
            return Some(other_id.clone());
        }
    }
    None
}

fn resolve_candidate_transcript_ids(
    project: &Project,
    transcript_docs: &BTreeMap<String, TranscriptDocument>,
    composition_id: &str,
    timeline: &zonda_doc::Timeline,
) -> Vec<String> {
    let mut ordered: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    // Priority 1: Transcripts explicitly bound to Caption tracks on this composition.
    for track in &timeline.tracks {
        if track.kind != TrackKind::Caption {
            continue;
        }
        for clip in &track.clips {
            if project.transcripts.contains_key(&clip.media_id)
                && transcript_docs.contains_key(&clip.media_id)
                && seen.insert(clip.media_id.clone())
            {
                ordered.push(clip.media_id.clone());
            }
        }
    }

    // Priority 2: Transcripts whose source_media_id matches media used on this composition
    // (excluding transcripts exclusively owned by another composition's Caption track).
    let mut comp_media_ids: BTreeSet<&str> = BTreeSet::new();
    for track in &timeline.tracks {
        if track.kind != TrackKind::Caption {
            for clip in &track.clips {
                comp_media_ids.insert(clip.media_id.as_str());
            }
        }
    }
    for audio_track in project.audio_tracks(composition_id) {
        for clip in &audio_track.clips {
            comp_media_ids.insert(clip.media_id.as_str());
        }
    }

    for (id, asset) in &project.transcripts {
        if seen.contains(id) || !transcript_docs.contains_key(id) {
            continue;
        }
        if asset
            .source_media_id
            .as_deref()
            .is_some_and(|mid| comp_media_ids.contains(mid))
            && find_other_caption_referencing_composition(project, composition_id, id).is_none()
            && seen.insert(id.clone())
        {
            ordered.push(id.clone());
        }
    }

    // Priority 3: Any remaining project transcripts not bound to another composition's Caption track.
    if ordered.is_empty() {
        for id in project.transcripts.keys() {
            if !transcript_docs.contains_key(id) {
                continue;
            }
            if find_other_caption_referencing_composition(project, composition_id, id).is_none()
                && seen.insert(id.clone())
            {
                ordered.push(id.clone());
            }
        }
    }

    ordered
}

fn resolve_transcript_timeline_offset(
    timeline: &zonda_doc::Timeline,
    transcript_id: &str,
) -> Ticks {
    for track in &timeline.tracks {
        if track.kind != TrackKind::Caption {
            continue;
        }
        for clip in &track.clips {
            if clip.media_id == transcript_id
                && clip.timeline_in >= clip.source_in
                && let Ok(offset) = clip.timeline_in.checked_sub(clip.source_in)
            {
                return offset;
            }
        }
    }
    Ticks::ZERO
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_span_selection_normalizes_reverse_bounds() {
        let sel = WordSpanSelection::range(7, 3);
        assert_eq!(sel.start_index(), 3);
        assert_eq!(sel.end_index(), 7);
        assert_eq!(sel.word_count(), 5);
        assert!(sel.contains(5));
        assert!(!sel.contains(2));
        assert!(!sel.contains(8));
    }

    #[test]
    fn toggle_span_extend_requires_existing_selection() {
        let mut st = TranscriptPanelState::new();
        assert!(!st.toggle_span_extend());
        assert!(!st.span_extend_armed());

        let _ = st.click_word(2, Ticks::ZERO, false);
        assert!(st.toggle_span_extend());
        assert!(st.span_extend_armed());
        assert!(!st.toggle_span_extend());
        assert!(!st.span_extend_armed());
    }

    #[test]
    fn selector_keys_are_injective_on_colliding_inputs() {
        let samples = ["", "a-1", "a:1", "a_1", "a__1", "a_3a_1", "tr-en", "TR-EN"];
        let mut keys = BTreeSet::new();
        for s in samples {
            let k = transcript_selector_key(s);
            assert!(keys.insert(k.clone()), "collision on `{s}` -> `{k}`");
        }
    }

    #[test]
    fn reconcile_clears_stale_notice_and_error_when_active_transcript_changes() {
        let mut st = TranscriptPanelState::new();
        st.select_transcript("tr-a".to_string());
        st.set_notice(Some("Applied".to_string()));
        st.set_error(Some("Err".to_string()));
        let _ = st.select_word_span(0, 1);

        // Switching to a different transcript clears banners and selection
        st.reconcile_with_view(Some("tr-b"), 4);
        assert_eq!(st.selected_transcript_id(), Some("tr-b"));
        assert_eq!(st.notice(), None);
        assert_eq!(st.error(), None);
        assert_eq!(st.selection(), None);

        // Switching to static/no transcript also clears banners
        st.set_notice(Some("Applied B".to_string()));
        st.set_error(Some("Err B".to_string()));
        st.reconcile_with_view(None, 0);
        assert_eq!(st.selected_transcript_id(), None);
        assert_eq!(st.notice(), None);
        assert_eq!(st.error(), None);
    }

    #[test]
    fn keep_spans_rejects_full_timeline_coverage_and_localizes_in_en_and_es() {
        use zonda_doc::{
            ColorRgba, Composition, Timeline, TranscriptAsset, TranscriptWord, sha256_bytes,
        };
        use zonda_time::FrameRate;

        let dur = Ticks::from_millis(1_000).expect("1s");
        let doc = TranscriptDocument {
            schema_version: 1,
            id: "tr-full".to_string(),
            source_media_id: None,
            language: "en".to_string(),
            words: vec![
                TranscriptWord {
                    index: 0,
                    text: "Full".to_string(),
                    start: Ticks::ZERO,
                    end: Ticks::from_millis(500).expect("500ms"),
                    confidence_bps: None,
                },
                TranscriptWord {
                    index: 1,
                    text: "Span".to_string(),
                    start: Ticks::from_millis(500).expect("500ms"),
                    end: dur,
                    confidence_bps: None,
                },
            ],
        };
        let rendered = doc.to_json_pretty().expect("json");
        let asset = TranscriptAsset {
            id: doc.id.clone(),
            source_media_id: None,
            language: doc.language.clone(),
            asset_path: "assets/transcripts/tr-full.json".to_string(),
            sha256: sha256_bytes(rendered.as_bytes()),
            size_bytes: rendered.len() as u64,
            word_count: 2,
            duration: dur,
        };
        let mut project = Project::new("FullKeep", "2026-12-16T00:00:00Z").expect("project");
        project.transcripts.insert(asset.id.clone(), asset);
        project.compositions.insert(
            "comp-1".to_string(),
            Composition {
                id: "comp-1".to_string(),
                name: "Main".to_string(),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width: 128,
                        height: 96,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        frame_rate: FrameRate::FPS_30,
                        duration: dur,
                        tracks: Vec::new(),
                    },
                },
            },
        );
        let mut docs = BTreeMap::new();
        docs.insert(doc.id.clone(), doc);

        // Full [0..=1] covers [0, 1000ms) -> NoRemovableRanges
        let err = build_transcript_cut_transaction(
            &project,
            &docs,
            "comp-1",
            "tr-full",
            TranscriptCutMode::KeepSpans,
            WordSpanSelection::range(0, 1),
            Ticks::ZERO,
            "Keep full".to_string(),
        )
        .expect_err("full-timeline KeepSpans must be rejected");
        assert_eq!(err, TranscriptActionError::NoRemovableRanges);

        // Partial [0..=0] keeps [0, 500ms) and removes [500ms, 1000ms) -> Ok
        assert!(
            build_transcript_cut_transaction(
                &project,
                &docs,
                "comp-1",
                "tr-full",
                TranscriptCutMode::KeepSpans,
                WordSpanSelection::single(0),
                Ticks::ZERO,
                "Keep first half".to_string(),
            )
            .is_ok()
        );

        let mut catalog = I18nCatalog::bundled().expect("catalog");
        let en = localize_transcript_action_error(&catalog, &err);
        assert!(!en.is_empty() && !en.starts_with("transcript-"));
        catalog.set_locale("es").expect("es");
        let es = localize_transcript_action_error(&catalog, &err);
        assert!(!es.is_empty() && !es.starts_with("transcript-"));
        assert_ne!(en, es);

        // Raw daemon error string also maps to Spanish without English leakage
        let mapped_es = crate::time_travel::localize_client_error_reason(
            &catalog,
            "transcript cut resolved to zero removable timeline ranges",
        );
        assert_eq!(mapped_es, es);
    }
}

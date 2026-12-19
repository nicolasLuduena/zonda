use rune::{El, LiveText, TextEdit, Tx, col, el, row, text};
use rune_kit_core::{CalloutVariant, ControlSize, FindBar, FindBarAppearance, Kit, ListRow};
use zonda_proto::TranscriptCutMode;
use zonda_time::Ticks;

use crate::i18n::{FluentArgs, I18nCatalog};
use crate::kit::{
    zonda_button_primary, zonda_button_quiet, zonda_button_secondary, zonda_callout_banner,
    zonda_selectable,
};
use crate::theme::DirectionCTheme;
use crate::transcript::{
    ActiveTranscriptView, TranscriptPanelState, format_transcript_timestamp,
    format_transcript_tree_marker, transcript_selector_key, transcript_word_key,
};

/// Minimal host trait implemented by `ShellState` so the Whisper Transcript viewer stays cleanly
/// modularized outside `shell.rs`.
///
/// Find methods have safe defaults so the host can be wired for transcript search in a later step
/// without breaking compilation.
pub(crate) trait TranscriptHost: 'static {
    fn transcript_state(&self) -> &TranscriptPanelState;
    fn transcript_active_view(&self) -> Option<ActiveTranscriptView>;
    fn transcript_has_timed_composition(&self) -> bool;
    fn transcript_is_connected(&self) -> bool;
    fn transcript_catalog(&self) -> &I18nCatalog;
    fn transcript_theme(&self) -> DirectionCTheme;
    fn transcript_live_timecode(&self) -> &LiveText;

    fn transcript_select_id(&mut self, transcript_id: String);
    fn transcript_click_word(&mut self, word_index: u32, seek_tick: Ticks);
    fn transcript_toggle_span_extend(&mut self);
    fn transcript_set_cut_mode(&mut self, mode: TranscriptCutMode);
    fn transcript_clear_selection(&mut self);
    fn transcript_dispatch_cut(&mut self);
    fn transcript_dispatch_undo(&mut self);

    /// Direction C [`Kit`] for `rune-kit-core` components in the transcript pane.
    fn transcript_kit(&self) -> Kit {
        crate::kit::zonda_kit(&self.transcript_theme())
    }

    /// Query buffer for the in-pane find bar, when the host keeps one.
    fn transcript_find_input(&self) -> Option<&TextEdit> {
        None
    }

    /// Mutable query buffer for the in-pane find bar, when the host keeps one.
    fn transcript_find_input_mut(&mut self) -> Option<&mut TextEdit> {
        None
    }

    /// Current find query text, empty while find is closed or unset.
    fn transcript_find_query(&self) -> &str {
        ""
    }

    /// Active match index and total match count for the current find query.
    fn transcript_find_matches(&self) -> (Option<usize>, usize) {
        (None, 0)
    }

    /// Moves to the next (`forward == true`) or previous find match.
    fn transcript_step_find(&mut self, _forward: bool) {}

    /// Closes the in-pane find bar.
    fn transcript_close_find(&mut self) {}
}

/// Renders the clickable Whisper Transcript tab inside the right workspace pane.
///
/// The panel sits on the chat pane's `bg_canvas`, so quiet controls and unselected rows are
/// filled with `bg_canvas`.
pub(crate) fn view_transcript_panel<S: TranscriptHost>(
    s: &S,
    deliverable_badge: Option<El>,
    _overlays: &mut Vec<El>,
) -> El {
    let t = s.transcript_theme();
    let kit = s.transcript_kit();
    let catalog = s.transcript_catalog();
    let state = s.transcript_state();

    let mut root = col()
        .key("transcript-panel")
        .label(catalog.lookup("transcript-panel-title"))
        .w_full()
        .min_w(0.0)
        .gap(12.0);

    if let Some(badge) = deliverable_badge {
        root = root.child(
            row()
                .key("transcript-deliverable-bar")
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(6.0)
                .child(badge),
        );
    }

    let Some(view) = s.transcript_active_view() else {
        let (title_key, body_key) = if s.transcript_has_timed_composition() {
            ("transcript-empty-none-title", "transcript-empty-none-body")
        } else {
            (
                "transcript-empty-static-title",
                "transcript-empty-static-body",
            )
        };
        let empty_state = col()
            .key("transcript-empty-card")
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                text(catalog.lookup(title_key))
                    .w_full()
                    .min_w(0.0)
                    .wrap()
                    .font(DirectionCTheme::sans(12.5, 600.0))
                    .color(t.text_primary),
            )
            .child(
                text(catalog.lookup(body_key))
                    .w_full()
                    .min_w(0.0)
                    .wrap()
                    .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                    .color(t.text_muted),
            );
        return root.child(empty_state);
    };

    root = root.child(view_header_card(s, &view, state, catalog, t, &kit));

    if let Some(field) = s.transcript_find_input() {
        let find_label = catalog.lookup("transcript-find-label");
        let find_placeholder = catalog.lookup("transcript-find-placeholder");
        let previous_label = catalog.lookup("transcript-find-previous");
        let next_label = catalog.lookup("transcript-find-next");
        let close_label = catalog.lookup("transcript-find-close");
        let (active_match, total_matches) = if s.transcript_find_query().is_empty() {
            (None, 0)
        } else {
            s.transcript_find_matches()
        };
        let find_bar = FindBar::new(field)
            .appearance(FindBarAppearance::Inline)
            .input_key("transcript-find-query")
            .autofocus()
            .label(find_label.clone())
            .placeholder(find_placeholder.clone())
            .input_label(find_placeholder)
            .previous_label(previous_label)
            .next_label(next_label)
            .close_label(close_label)
            .matches(active_match, total_matches)
            .on_edit_opt(|s: &mut S| s.transcript_find_input_mut())
            .on_step(|s: &mut S, forward, tx| {
                tx.instant();
                s.transcript_step_find(forward);
            })
            .on_close(|s: &mut S, tx| {
                tx.instant();
                s.transcript_close_find();
            })
            .build(&kit)
            .key("transcript-find-bar");
        root = root.child(find_bar);
    }

    if view.available_transcripts.len() > 1 {
        root = root.child(view_transcript_selector::<S>(&view, catalog, t, &kit));
    }

    root = root.child(view_action_toolbar(s, &view, state, catalog, t, &kit));

    if let Some(err) = state.error() {
        root = root.child(zonda_callout_banner(
            "transcript-error-banner",
            CalloutVariant::Danger,
            err.to_string(),
            &kit,
        ));
    } else if let Some(notice) = state.notice() {
        root = root.child(zonda_callout_banner(
            "transcript-notice-banner",
            CalloutVariant::Success,
            notice.to_string(),
            &kit,
        ));
    }

    let find_query = if s.transcript_find_query().trim().is_empty() {
        String::new()
    } else {
        s.transcript_find_query().trim().to_lowercase()
    };
    let active_find_match = if find_query.is_empty() {
        None
    } else {
        s.transcript_find_matches().0
    };
    root = root.child(view_word_list::<S>(
        &view,
        catalog,
        t,
        &kit,
        &find_query,
        active_find_match,
    ));

    if view.truncated_word_count > 0 {
        let mut trunc_args = FluentArgs::new();
        trunc_args.set("shown", view.words.len() as i64);
        trunc_args.set("total", i64::from(view.total_word_count));
        let trunc_label = catalog.lookup_args("transcript-truncated-notice", &trunc_args);
        root = root.child(zonda_selectable(
            text(trunc_label)
                .key("transcript-truncated-banner")
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 400.0))
                .color(t.text_muted),
            &kit,
        ));
    }

    root
}

/// One line of facts about the transcript: word count and duration, language, live playhead.
fn view_header_card<S: TranscriptHost>(
    s: &S,
    view: &ActiveTranscriptView,
    state: &TranscriptPanelState,
    catalog: &I18nCatalog,
    t: DirectionCTheme,
    kit: &Kit,
) -> El {
    let mut lang_args = FluentArgs::new();
    lang_args.set("lang", view.language.to_ascii_uppercase());
    let lang_badge = catalog.lookup_args("transcript-lang-badge", &lang_args);

    let mut count_args = FluentArgs::new();
    count_args.set("count", i64::from(view.total_word_count));
    let count_label = catalog.lookup_args("transcript-word-count", &count_args);
    let dur_label = format_transcript_timestamp(view.timeline_duration);
    let summary_text = format!("{count_label} · {dur_label}");
    let marker = format_transcript_tree_marker(
        &view.transcript_id,
        view.total_word_count,
        view.selection,
        state.last_seek_tick(),
        view.cut_mode,
    );

    let playhead_label = catalog.lookup("transcript-playhead-label");

    row()
        .key("transcript-header-card")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(
            el().key("transcript-state-summary")
                .description(marker)
                .grow(1.0)
                .min_w(0.0)
                .child(zonda_selectable(
                    text(summary_text)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.5, 500.0))
                        .color(t.text_secondary),
                    kit,
                )),
        )
        .child(zonda_selectable(
            text(lang_badge)
                .key("transcript-lang-badge")
                .font(DirectionCTheme::sans(11.0, 400.0))
                .color(t.text_muted),
            kit,
        ))
        .child(
            row()
                .key("transcript-playhead-chip")
                .items_center()
                .gap(4.0)
                .child(
                    text(playhead_label)
                        .font(DirectionCTheme::sans(11.0, 400.0))
                        .color(t.text_muted),
                )
                .child(
                    text("")
                        .key("transcript-live-playhead")
                        .w(84.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                        .color(t.text_primary)
                        .live_text(s.transcript_live_timecode()),
                ),
        )
}

/// Segmented choice between the transcripts attached to the active composition.
fn view_transcript_selector<S: TranscriptHost>(
    view: &ActiveTranscriptView,
    catalog: &I18nCatalog,
    t: DirectionCTheme,
    kit: &Kit,
) -> El {
    let mut selector_col = col()
        .key("transcript-selector-bar")
        .label(catalog.lookup("transcript-selector-label"))
        .w_full()
        .min_w(0.0);

    for (row_idx, chunk) in view.available_transcripts.chunks(2).enumerate() {
        let mut r = row()
            .key(format!("transcript-selector-row-{row_idx}"))
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        for opt in chunk {
            let tid = opt.transcript_id.clone();
            let selector_key = transcript_selector_key(&opt.transcript_id);
            let is_active = opt.is_active;
            let btn_label = format!("{} ({})", opt.transcript_id, opt.language.to_ascii_uppercase());
            let visible = btn_label.clone();
            let base = if is_active {
                zonda_button_secondary(btn_label, kit)
            } else {
                zonda_button_quiet(btn_label, kit)
            };
            let btn = base
                .pressed(is_active)
                .label_with(move |_font, _ink| {
                    text(visible)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(
                            10.5,
                            if is_active { 600.0 } else { 500.0 },
                        ))
                        .color(if is_active {
                            t.accent_amber
                        } else {
                            t.text_secondary
                        })
                })
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.transcript_select_id(tid.clone());
                })
                .build(kit)
                .key(selector_key)
                .grow(1.0)
                .min_w(0.0);
            r = r.child(btn);
        }
        selector_col = selector_col.child(r);
    }

    selector_col
}

fn view_action_toolbar<S: TranscriptHost>(
    s: &S,
    view: &ActiveTranscriptView,
    state: &TranscriptPanelState,
    catalog: &I18nCatalog,
    t: DirectionCTheme,
    kit: &Kit,
) -> El {
    let summary_text = match (view.selection, view.selected_timeline_range) {
        (Some(sel), Some((from_tick, to_tick))) => {
            let mut args = FluentArgs::new();
            args.set("start", i64::from(sel.start_index()));
            args.set("end", i64::from(sel.end_index()));
            args.set("count", i64::from(sel.word_count()));
            args.set("from", format_transcript_timestamp(from_tick));
            args.set("to", format_transcript_timestamp(to_tick));
            catalog.lookup_args("transcript-selection-summary", &args)
        }
        _ => catalog.lookup("transcript-selection-hint"),
    };

    let delete_active = view.cut_mode == TranscriptCutMode::DeleteSpans;
    let keep_active = view.cut_mode == TranscriptCutMode::KeepSpans;
    let extend_armed = state.span_extend_armed();
    let has_selection = view.selection.is_some();
    let cut_pending = state.is_cut_pending();
    let is_connected = s.transcript_is_connected();
    let can_cut = view.can_dispatch_cut && is_connected;

    let delete_label = catalog.lookup("transcript-mode-delete");
    let keep_label = catalog.lookup("transcript-mode-keep");
    let extend_label = if extend_armed {
        catalog.lookup("transcript-extend-span-armed")
    } else {
        catalog.lookup("transcript-extend-span-btn")
    };
    let extend_tooltip = catalog.lookup("transcript-extend-span-tooltip");

    // Delete / Keep is one segmented choice; Span is a separate toggle beside it.
    let delete_visible = delete_label.clone();
    let delete_base = if delete_active {
        zonda_button_secondary(delete_label, kit)
    } else {
        zonda_button_quiet(delete_label, kit)
    };
    let delete_btn = delete_base
        .pressed(delete_active)
        .label_with(move |font, ink| {
            text(delete_visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if delete_active {
                    t.accent_amber
                } else {
                    ink
                })
        })
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.transcript_set_cut_mode(TranscriptCutMode::DeleteSpans);
        })
        .build(kit)
        .key("transcript-mode-delete")
        .shrink()
        .min_w(0.0);

    let keep_visible = keep_label.clone();
    let keep_base = if keep_active {
        zonda_button_secondary(keep_label, kit)
    } else {
        zonda_button_quiet(keep_label, kit)
    };
    let keep_btn = keep_base
        .pressed(keep_active)
        .label_with(move |font, ink| {
            text(keep_visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if keep_active {
                    t.accent_amber
                } else {
                    ink
                })
        })
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.transcript_set_cut_mode(TranscriptCutMode::KeepSpans);
        })
        .build(kit)
        .key("transcript-mode-keep")
        .shrink()
        .min_w(0.0);

    let mode_segment = row()
        .key("transcript-mode-segment")
        .min_w(0.0)
        .items_center()
        .gap(4.0)
        .child(delete_btn)
        .child(keep_btn);

    let extend_visible = extend_label.clone();
    let extend_base = if extend_armed {
        zonda_button_secondary(extend_label, kit)
    } else {
        zonda_button_quiet(extend_label, kit)
    };
    let extend_btn = extend_base
        .help(extend_tooltip)
        .pressed(extend_armed)
        .disabled(!has_selection)
        .label_with(move |font, _ink| {
            text(extend_visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if extend_armed {
                    t.accent_amber
                } else if has_selection {
                    t.text_secondary
                } else {
                    t.text_muted
                })
        })
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.transcript_toggle_span_extend();
        })
        .build(kit)
        .key("transcript-btn-extend-span")
        .shrink()
        .min_w(0.0);

    let mode_and_span_row = row()
        .key("transcript-mode-row")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(mode_segment)
        .child(extend_btn);

    let cut_label = if cut_pending {
        catalog.lookup("transcript-btn-cut-pending")
    } else {
        catalog.lookup("transcript-btn-cut")
    };
    let cut_tooltip = catalog.lookup("transcript-btn-cut-tooltip");
    let clear_label = catalog.lookup("transcript-btn-clear");
    let undo_label = catalog.lookup("transcript-btn-undo");
    let undo_tooltip = catalog.lookup("transcript-btn-undo-tooltip");

    let cut_visible = cut_label.clone();
    let cut_base = if can_cut {
        zonda_button_primary(cut_label, kit)
    } else {
        zonda_button_quiet(cut_label, kit).disabled(true)
    };
    let cut_btn = cut_base
        .help(cut_tooltip)
        .label_with(move |font, ink| {
            text(cut_visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if can_cut { ink } else { t.text_muted })
        })
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.transcript_dispatch_cut();
        })
        .build(kit)
        .key("transcript-btn-cut")
        .shrink()
        .min_w(0.0);

    let clear_visible = clear_label.clone();
    let clear_btn = zonda_button_quiet(clear_label, kit)
        .disabled(!has_selection)
        .label_with(move |font, ink| {
            text(clear_visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if has_selection { ink } else { t.text_muted })
        })
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.transcript_clear_selection();
        })
        .build(kit)
        .key("transcript-btn-clear-selection")
        .shrink()
        .min_w(0.0);

    let undo_visible = undo_label.clone();
    let undo_btn = zonda_button_quiet(undo_label, kit)
        .help(undo_tooltip)
        .disabled(!is_connected)
        .label_with(move |font, ink| {
            text(undo_visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if is_connected { ink } else { t.text_muted })
        })
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.transcript_dispatch_undo();
        })
        .build(kit)
        .key("transcript-btn-undo")
        .shrink()
        .min_w(0.0);

    let actions_row = row()
        .key("transcript-actions-row")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(4.0)
        .child(cut_btn)
        .child(clear_btn)
        .child(undo_btn);

    col()
        .key("transcript-toolbar")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(zonda_selectable(
            text(summary_text)
                .key("transcript-selection-summary")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(if has_selection {
                    t.text_primary
                } else {
                    t.text_muted
                }),
            kit,
        ))
        .child(mode_and_span_row)
        .child(actions_row)
}

fn view_word_list<S: TranscriptHost>(
    view: &ActiveTranscriptView,
    catalog: &I18nCatalog,
    t: DirectionCTheme,
    kit: &Kit,
    find_query: &str,
    active_find_match: Option<usize>,
) -> El {
    let mut list = col().key("transcript-word-list").w_full().min_w(0.0);

    let ts_col_width = if view.timeline_duration >= Ticks::from_seconds(3_600).unwrap_or(Ticks::ZERO)
    {
        84.0
    } else {
        64.0
    };

    let mut match_cursor: usize = 0;
    for word in &view.words {
        let idx = word.index;
        let seek_tick = word.timeline_start;
        let ts_label = format_transcript_timestamp(word.timeline_start);
        let mut tip_args = FluentArgs::new();
        tip_args.set("time", ts_label.clone());
        let tooltip = catalog.lookup_args("transcript-word-seek-tooltip", &tip_args);
        let idx_label = format!("#{idx}");
        let is_selected = word.is_selected;
        let word_text = word.text.clone();
        let is_active_match = if !find_query.is_empty()
            && word.text.to_lowercase().contains(find_query)
        {
            let ordinal = match_cursor;
            match_cursor = match_cursor.saturating_add(1);
            active_find_match == Some(ordinal)
        } else {
            false
        };
        let row_title = format!("{ts_label} {word_text}");
        let word_row = ListRow::new(row_title)
            .key(transcript_word_key(idx))
            .control_size(ControlSize::Mini)
            .selected(is_selected)
            .title_with(move |_font, _ink| {
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(8.0)
                    .child(
                        text(ts_label)
                            .w(ts_col_width)
                            .truncate()
                            .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                            .color(t.text_muted),
                    )
                    .child(
                        text(word_text)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .font(DirectionCTheme::sans(
                                12.0,
                                if is_selected || is_active_match {
                                    600.0
                                } else {
                                    500.0
                                },
                            ))
                            .color(if is_active_match {
                                t.accent_amber
                            } else if is_selected {
                                t.text_primary
                            } else {
                                t.text_secondary
                            }),
                    )
                    .child(
                        text(idx_label)
                            .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                            .color(t.text_muted),
                    )
            })
            .on_press(move |s: &mut S, tx: &mut Tx| {
                tx.instant();
                s.transcript_click_word(idx, seek_tick);
            })
            .build(kit)
            .fill(if is_active_match || is_selected {
                t.bg_surface_raised
            } else {
                t.bg_canvas
            })
            .min_h(26.0)
            .px(8.0)
            .help(tooltip);

        list = list.child(word_row);
    }

    list
}

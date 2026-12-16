use rune::{El, LiveText, Spring, Tx, col, el, row, text};
use zonda_proto::TranscriptCutMode;
use zonda_time::Ticks;

use crate::i18n::{FluentArgs, I18nCatalog};
use crate::theme::DirectionCTheme;
use crate::transcript::{
    ActiveTranscriptView, TranscriptPanelState, format_transcript_timestamp,
    format_transcript_tree_marker, transcript_selector_key, transcript_word_key,
};

/// Minimal host trait implemented by `ShellState` so the Whisper Transcript viewer stays cleanly
/// modularized outside `shell.rs`.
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
}

/// Renders the clickable Whisper Transcript tab inside the right workspace pane.
pub(crate) fn view_transcript_panel<S: TranscriptHost>(s: &S, deliverable_badge: Option<El>) -> El {
    let t = s.transcript_theme();
    let catalog = s.transcript_catalog();
    let state = s.transcript_state();

    let mut root = col()
        .key("transcript-panel")
        .w_full()
        .min_w(0.0)
        .gap(8.0);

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
        let empty_card = col()
            .key("transcript-empty-card")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(12.0)
            .radius(8.0)
            .fill(t.bg_surface)
            .border(1.0, t.border_subtle)
            .gap(6.0)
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
                    .font(DirectionCTheme::sans(11.0, 400.0).lh(16.0))
                    .color(t.text_secondary),
            );
        return root.child(empty_card);
    };

    root = root.child(view_header_card(s, &view, state, catalog, t));

    if view.available_transcripts.len() > 1 {
        root = root.child(view_transcript_selector::<S>(&view, catalog, t));
    }

    root = root.child(view_action_toolbar(s, &view, state, catalog, t));

    if let Some(err) = state.error() {
        root = root.child(
            el().key("transcript-error-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(7.0)
                .fill(t.status_error_soft)
                .border(1.0, t.status_error.alpha(0.45))
                .child(
                    text(err.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.0, 500.0))
                        .color(t.status_error),
                ),
        );
    } else if let Some(notice) = state.notice() {
        root = root.child(
            el().key("transcript-notice-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(7.0)
                .fill(t.status_emerald_soft)
                .border(1.0, t.status_emerald.alpha(0.4))
                .child(
                    text(notice.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.0, 500.0))
                        .color(t.status_emerald),
                ),
        );
    }

    root = root.child(view_word_list::<S>(&view, catalog, t));

    if view.truncated_word_count > 0 {
        let mut trunc_args = FluentArgs::new();
        trunc_args.set("shown", view.words.len() as i64);
        trunc_args.set("total", i64::from(view.total_word_count));
        let trunc_label = catalog.lookup_args("transcript-truncated-notice", &trunc_args);
        root = root.child(
            el().key("transcript-truncated-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(6.0)
                .radius(6.0)
                .fill(t.bg_surface)
                .border(1.0, t.border_subtle)
                .child(
                    text(trunc_label)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.0, 500.0))
                        .color(t.text_muted),
                ),
        );
    }

    root
}

fn view_header_card<S: TranscriptHost>(
    s: &S,
    view: &ActiveTranscriptView,
    state: &TranscriptPanelState,
    catalog: &I18nCatalog,
    t: DirectionCTheme,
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

    let top_row = row()
        .key("transcript-header-top")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            text(catalog.lookup("transcript-panel-title"))
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(12.0, 600.0))
                .color(t.text_primary),
        )
        .child(
            el().key("transcript-lang-badge")
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .fill(t.accent_amber_soft)
                .border(1.0, t.accent_amber.alpha(0.35))
                .child(
                    text(lang_badge)
                        .font(DirectionCTheme::mono_tabular(9.5, 600.0))
                        .color(t.accent_amber),
                ),
        );

    let meta_row = row()
        .key("transcript-header-meta")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            el().key("transcript-state-summary")
                .description(marker)
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(summary_text)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.0, 500.0))
                        .color(t.text_secondary),
                ),
        )
        .child(
            row()
                .key("transcript-playhead-chip")
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .fill(t.bg_canvas)
                .border(1.0, t.border_subtle)
                .items_center()
                .gap(4.0)
                .child(
                    text(playhead_label)
                        .font(DirectionCTheme::sans(9.5, 500.0))
                        .color(t.text_muted),
                )
                .child(
                    text("")
                        .key("transcript-live-playhead")
                        .w(78.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(9.5, 600.0))
                        .color(t.accent_amber)
                        .live_text(s.transcript_live_timecode()),
                ),
        );

    col()
        .key("transcript-header-card")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .radius(8.0)
        .fill(t.bg_surface)
        .border(1.0, t.border_subtle)
        .gap(6.0)
        .child(top_row)
        .child(meta_row)
}

fn view_transcript_selector<S: TranscriptHost>(
    view: &ActiveTranscriptView,
    catalog: &I18nCatalog,
    t: DirectionCTheme,
) -> El {
    let mut selector_col = col()
        .key("transcript-selector-bar")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(7.0)
        .radius(8.0)
        .fill(t.bg_surface)
        .border(1.0, t.border_subtle)
        .gap(5.0)
        .child(
            text(catalog.lookup("transcript-selector-label"))
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(9.0, 700.0).tracking(0.8))
                .color(t.text_muted),
        );

    for (row_idx, chunk) in view.available_transcripts.chunks(2).enumerate() {
        let mut r = row()
            .key(format!("transcript-selector-row-{row_idx}"))
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        for opt in chunk {
            let tid = opt.transcript_id.clone();
            let is_active = opt.is_active;
            let btn_label = format!("{} ({})", opt.transcript_id, opt.language.to_ascii_uppercase());
            r = r.child(
                el().key(transcript_selector_key(&opt.transcript_id))
                    .role("button")
                    .label(btn_label.clone())
                    .focusable(true)
                    .focus_selected(is_active)
                    .grow(1.0)
                    .min_w(0.0)
                    .h(22.0)
                    .px(6.0)
                    .radius(5.0)
                    .fill(if is_active {
                        t.accent_amber_soft
                    } else {
                        t.bg_canvas
                    })
                    .hover_fill(t.bg_surface_hover)
                    .border(
                        1.0,
                        if is_active {
                            t.accent_amber.alpha(0.5)
                        } else {
                            t.border_subtle
                        },
                    )
                    .center()
                    .motion(Spring::NONE)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        tx.instant();
                        s.transcript_select_id(tid.clone());
                    })
                    .child(
                        text(btn_label)
                            .min_w(0.0)
                            .truncate()
                            .font(DirectionCTheme::mono_tabular(10.0, 600.0))
                            .color(if is_active {
                                t.accent_amber
                            } else {
                                t.text_secondary
                            }),
                    ),
            );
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
    let can_cut = view.can_dispatch_cut && s.transcript_is_connected();

    let delete_label = catalog.lookup("transcript-mode-delete");
    let keep_label = catalog.lookup("transcript-mode-keep");
    let extend_label = if extend_armed {
        catalog.lookup("transcript-extend-span-armed")
    } else {
        catalog.lookup("transcript-extend-span-btn")
    };
    let extend_tooltip = catalog.lookup("transcript-extend-span-tooltip");

    let mode_and_span_row = row()
        .key("transcript-mode-row")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(4.0)
        .child(
            el().key("transcript-mode-delete")
                .role("button")
                .label(delete_label.clone())
                .focusable(true)
                .focus_selected(delete_active)
                .grow(1.0)
                .min_w(0.0)
                .h(24.0)
                .px(6.0)
                .radius(5.0)
                .fill(if delete_active {
                    t.bg_surface_raised
                } else {
                    t.bg_canvas
                })
                .hover_fill(t.bg_surface_hover)
                .border(
                    1.0,
                    if delete_active {
                        t.accent_amber.alpha(0.5)
                    } else {
                        t.border_subtle
                    },
                )
                .center()
                .motion(Spring::NONE)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.transcript_set_cut_mode(TranscriptCutMode::DeleteSpans);
                })
                .child(
                    text(delete_label)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(10.5, if delete_active { 600.0 } else { 500.0 }))
                        .color(if delete_active {
                            t.accent_amber
                        } else {
                            t.text_secondary
                        }),
                ),
        )
        .child(
            el().key("transcript-mode-keep")
                .role("button")
                .label(keep_label.clone())
                .focusable(true)
                .focus_selected(keep_active)
                .grow(1.0)
                .min_w(0.0)
                .h(24.0)
                .px(6.0)
                .radius(5.0)
                .fill(if keep_active {
                    t.bg_surface_raised
                } else {
                    t.bg_canvas
                })
                .hover_fill(t.bg_surface_hover)
                .border(
                    1.0,
                    if keep_active {
                        t.accent_amber.alpha(0.5)
                    } else {
                        t.border_subtle
                    },
                )
                .center()
                .motion(Spring::NONE)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.transcript_set_cut_mode(TranscriptCutMode::KeepSpans);
                })
                .child(
                    text(keep_label)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(10.5, if keep_active { 600.0 } else { 500.0 }))
                        .color(if keep_active {
                            t.accent_amber
                        } else {
                            t.text_secondary
                        }),
                ),
        )
        .child(
            el().key("transcript-btn-extend-span")
                .role("button")
                .label(extend_label.clone())
                .help(extend_tooltip)
                .focusable(has_selection)
                .focus_selected(extend_armed)
                .grow(1.0)
                .min_w(0.0)
                .h(24.0)
                .px(6.0)
                .radius(5.0)
                .fill(if extend_armed {
                    t.accent_amber_soft
                } else {
                    t.bg_canvas
                })
                .hover_fill(t.bg_surface_hover)
                .border(
                    1.0,
                    if extend_armed {
                        t.accent_amber
                    } else {
                        t.border_subtle
                    },
                )
                .center()
                .motion(Spring::NONE)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.transcript_toggle_span_extend();
                })
                .child(
                    text(extend_label)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(10.5, 600.0))
                        .color(if extend_armed {
                            t.accent_amber
                        } else if has_selection {
                            t.text_primary
                        } else {
                            t.text_muted
                        }),
                ),
        );

    let cut_label = if cut_pending {
        catalog.lookup("transcript-btn-cut-pending")
    } else {
        catalog.lookup("transcript-btn-cut")
    };
    let cut_tooltip = catalog.lookup("transcript-btn-cut-tooltip");
    let clear_label = catalog.lookup("transcript-btn-clear");
    let undo_label = catalog.lookup("transcript-btn-undo");
    let undo_tooltip = catalog.lookup("transcript-btn-undo-tooltip");

    let actions_row = row()
        .key("transcript-actions-row")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(4.0)
        .child(
            el().key("transcript-btn-cut")
                .role("button")
                .label(cut_label.clone())
                .help(cut_tooltip)
                .focusable(can_cut)
                .grow(1.2)
                .min_w(0.0)
                .h(26.0)
                .px(8.0)
                .radius(5.5)
                .fill(if can_cut {
                    t.accent_amber
                } else {
                    t.bg_surface_raised
                })
                .hover_fill(if can_cut {
                    t.accent_amber_hover
                } else {
                    t.bg_surface_raised
                })
                .border(
                    1.0,
                    if can_cut {
                        t.accent_amber
                    } else {
                        t.border_subtle
                    },
                )
                .center()
                .motion(Spring::NONE)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.transcript_dispatch_cut();
                })
                .child(
                    text(cut_label)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 600.0))
                        .color(if can_cut {
                            t.accent_amber_ink
                        } else {
                            t.text_muted
                        }),
                ),
        )
        .child(
            el().key("transcript-btn-clear-selection")
                .role("button")
                .label(clear_label.clone())
                .focusable(has_selection)
                .grow(0.9)
                .min_w(0.0)
                .h(26.0)
                .px(6.0)
                .radius(5.5)
                .fill(t.bg_canvas)
                .hover_fill(t.bg_surface_hover)
                .border(1.0, t.border_subtle)
                .center()
                .motion(Spring::NONE)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.transcript_clear_selection();
                })
                .child(
                    text(clear_label)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(10.5, 500.0))
                        .color(if has_selection {
                            t.text_secondary
                        } else {
                            t.text_muted
                        }),
                ),
        )
        .child(
            el().key("transcript-btn-undo")
                .role("button")
                .label(undo_label.clone())
                .help(undo_tooltip)
                .focusable(s.transcript_is_connected())
                .grow(0.95)
                .min_w(0.0)
                .h(26.0)
                .px(6.0)
                .radius(5.5)
                .fill(t.bg_canvas)
                .hover_fill(t.bg_surface_hover)
                .border(1.0, t.border_subtle)
                .center()
                .motion(Spring::NONE)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.transcript_dispatch_undo();
                })
                .child(
                    text(undo_label)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(10.5, 500.0))
                        .color(if s.transcript_is_connected() {
                            t.text_primary
                        } else {
                            t.text_muted
                        }),
                ),
        );

    col()
        .key("transcript-toolbar")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .radius(8.0)
        .fill(t.bg_surface)
        .border(1.0, t.border_subtle)
        .gap(6.0)
        .child(
            text(summary_text)
                .key("transcript-selection-summary")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(10.5, 500.0).lh(14.5))
                .color(if has_selection {
                    t.text_primary
                } else {
                    t.text_muted
                }),
        )
        .child(mode_and_span_row)
        .child(actions_row)
}

fn view_word_list<S: TranscriptHost>(
    view: &ActiveTranscriptView,
    catalog: &I18nCatalog,
    t: DirectionCTheme,
) -> El {
    let mut list = col()
        .key("transcript-word-list")
        .w_full()
        .min_w(0.0)
        .gap(4.0);

    let ts_col_width = if view.timeline_duration >= Ticks::from_seconds(3_600).unwrap_or(Ticks::ZERO)
    {
        78.0
    } else {
        60.0
    };

    for word in &view.words {
        let idx = word.index;
        let seek_tick = word.timeline_start;
        let ts_label = format_transcript_timestamp(word.timeline_start);
        let mut tip_args = FluentArgs::new();
        tip_args.set("time", ts_label.clone());
        let tooltip = catalog.lookup_args("transcript-word-seek-tooltip", &tip_args);
        let idx_badge = format!("#{idx}");
        let is_selected = word.is_selected;

        let word_row = row()
            .key(transcript_word_key(idx))
            .role("button")
            .label(format!("{} {}", ts_label, word.text))
            .help(tooltip)
            .focusable(true)
            .focus_selected(is_selected)
            .w_full()
            .min_w(0.0)
            .h(28.0)
            .px(8.0)
            .radius(6.0)
            .fill(if is_selected {
                t.accent_amber_soft
            } else {
                t.bg_surface
            })
            .hover_fill(if is_selected {
                t.accent_amber.alpha(0.24)
            } else {
                t.bg_surface_hover
            })
            .border(
                1.0,
                if is_selected {
                    t.accent_amber.alpha(0.65)
                } else {
                    t.border_subtle
                },
            )
            .items_center()
            .gap(8.0)
            .motion(Spring::NONE)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                tx.instant();
                s.transcript_click_word(idx, seek_tick);
            })
            .child(
                text(ts_label)
                    .w(ts_col_width)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(10.0, 500.0))
                    .color(if is_selected {
                        t.accent_amber
                    } else {
                        t.text_muted
                    }),
            )
            .child(
                text(word.text.clone())
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(
                        12.0,
                        if is_selected { 600.0 } else { 500.0 },
                    ))
                    .color(if is_selected {
                        t.text_primary
                    } else {
                        t.text_secondary
                    }),
            )
            .child(
                el().px(5.0)
                    .py(1.5)
                    .radius(4.0)
                    .fill(if is_selected {
                        t.accent_amber.alpha(0.22)
                    } else {
                        t.bg_canvas
                    })
                    .border(
                        1.0,
                        if is_selected {
                            t.accent_amber.alpha(0.5)
                        } else {
                            t.border_subtle
                        },
                    )
                    .child(
                        text(idx_badge)
                            .font(DirectionCTheme::mono_tabular(9.0, 600.0))
                            .color(if is_selected {
                                t.accent_amber
                            } else {
                                t.text_muted
                            }),
                    ),
            );

        list = list.child(word_row);
    }

    list
}

use std::collections::HashSet;
use std::path::Path;

use rune::tok::motion;
use rune::{
    Color, El, Pixels, ScrollSpec, Spring, SurfaceFit, TextEdit, Tx, col, el, row, text, text_input,
};

use crate::chat::{
    ChatAgentProfile, ChatPaneState, ChatPreviewKey, ChatThreadSummary, ChatToolCallRecord,
    ChatToolCallStatus, ChatTurn, ChatTurnStatus, RenderFramePreviewRef, StepRenderKeys,
    compute_unique_step_keys, disambiguate_element_key, extract_render_frame_previews,
};
use crate::i18n::{FluentArgs, I18nCatalog};
use crate::theme::DirectionCTheme;

const PREVIEW_THUMB_W: f32 = 160.0;
const PREVIEW_THUMB_H: f32 = 120.0;
const MAX_INLINE_THREAD_CHIPS: usize = 6;
const MAX_THREADS_PER_OVERFLOW_ROW: usize = 3;

/// Minimal host trait implemented by `ShellState` so the ACP Chat Pane view builders remain
/// cleanly modularized outside `shell.rs`.
pub(crate) trait ChatHost: 'static {
    fn chat_state(&self) -> &ChatPaneState;
    fn chat_input(&self) -> &TextEdit;
    fn chat_input_mut(&mut self) -> &mut TextEdit;
    fn chat_catalog(&self) -> &I18nCatalog;
    fn chat_theme(&self) -> DirectionCTheme;
    fn chat_active_project_dir(&self) -> Option<&Path>;
    fn chat_is_headless(&self) -> bool;
    fn chat_is_submit_pending(&self) -> bool;
    fn chat_preview_pixels(&self, key: &ChatPreviewKey) -> Option<&Pixels>;
    fn chat_preview_failed(&self, key: &ChatPreviewKey) -> bool;

    fn chat_select_profile(&mut self, profile: ChatAgentProfile);
    fn chat_select_thread(&mut self, thread_id: String);
    fn chat_start_new_thread(&mut self);
    fn chat_toggle_step(&mut self, step_expand_key: String);
    fn chat_submit_prompt(&mut self);
    fn chat_cancel_turn(&mut self);
}

/// Renders the full ACP Chat Pane body (active agent & Skill badges, persisted `.zonda/chats/`
/// thread switcher, streaming conversation turns, collapsible tool-call step cards, and inline
/// `render_frame` visual QA thumbnails).
pub(crate) fn view_acp_chat_body<S: ChatHost>(s: &S) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let chat = s.chat_state();

    let mut body = col()
        .key("slot-chat-acp-body")
        .w_full()
        .min_w(0.0)
        .gap(8.0);

    body = body.child(view_context_bar(s));
    body = body.child(view_thread_bar(s));

    if let Some(err) = chat.chat_error() {
        body = body.child(
            el().key("chat-error-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(7.0)
                .fill(t.status_error_soft)
                .border(1.0, t.status_error.alpha(0.4))
                .child(
                    text(err.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.0, 500.0))
                        .color(t.status_error),
                ),
        );
    }

    body = body.child(view_messages(s, catalog, t));
    body
}

/// Renders the interactive ACP Chat composer dock with `text_input` and Send / Cancel button.
pub(crate) fn view_acp_chat_composer<S: ChatHost>(s: &S) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let chat = s.chat_state();
    let has_project = s.chat_active_project_dir().is_some();
    let is_running = chat.is_turn_running();
    let placeholder = catalog.lookup("chat-composer-placeholder");

    let action_btn = if is_running {
        let cancel_label = catalog.lookup("chat-cancel");
        let cancel_tooltip = catalog.lookup("chat-cancel-tooltip");
        el().key("chat-cancel-btn")
            .role("button")
            .label(cancel_label.clone())
            .help(cancel_tooltip)
            .focusable(true)
            .h(28.0)
            .px(10.0)
            .radius(6.0)
            .fill(t.status_error_soft)
            .hover_fill(t.status_error.alpha(0.28))
            .border(1.0, t.status_error.alpha(0.55))
            .center()
            .motion(Spring::NONE)
            .on_press(|s: &mut S, tx: &mut Tx| {
                tx.instant();
                s.chat_cancel_turn();
            })
            .child(
                text(cancel_label)
                    .font(DirectionCTheme::sans(11.0, 600.0))
                    .color(t.status_error),
            )
    } else {
        let send_label = catalog.lookup("chat-send");
        let send_tooltip = catalog.lookup("chat-send-tooltip");
        let can_send =
            has_project && !s.chat_is_submit_pending() && !s.chat_input().text.trim().is_empty();
        el().key("chat-send-btn")
            .role("button")
            .label(send_label.clone())
            .help(send_tooltip)
            .focusable(can_send)
            .h(28.0)
            .px(10.0)
            .radius(6.0)
            .fill(if can_send {
                t.accent_amber
            } else {
                t.bg_surface_raised
            })
            .hover_fill(if can_send {
                t.accent_amber_hover
            } else {
                t.bg_surface_raised
            })
            .border(
                1.0,
                if can_send {
                    t.accent_amber
                } else {
                    t.border_subtle
                },
            )
            .center()
            .motion(Spring::NONE)
            .on_press(|s: &mut S, tx: &mut Tx| {
                tx.instant();
                s.chat_submit_prompt();
            })
            .child(
                text(send_label)
                    .font(DirectionCTheme::sans(11.0, 600.0))
                    .color(if can_send {
                        t.accent_amber_ink
                    } else {
                        t.text_muted
                    }),
            )
    };

    let input = text_input(s.chat_input(), DirectionCTheme::sans(12.0, 400.0))
        .key("chat-composer-input")
        .label(placeholder.clone())
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .color(t.text_primary)
        .placeholder(placeholder, t.text_muted)
        .on_edit(|s: &mut S| s.chat_input_mut())
        .on_submit(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.chat_submit_prompt();
        });

    el().key("slot-chat-composer")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .child(
            row()
                .key("chat-composer-bar")
                .w_full()
                .min_w(0.0)
                .h(38.0)
                .px(10.0)
                .radius(8.0)
                .fill(t.bg_surface)
                .border(1.0, t.border_subtle)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(input)
                .child(action_btn),
        )
}

fn view_context_bar<S: ChatHost>(s: &S) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let chat = s.chat_state();
    let active_profile = chat.active_profile();
    let agent_name = catalog.lookup(active_profile.label_key());

    let agent_label = catalog.lookup("chat-agent-label");
    let mut agent_args = FluentArgs::new();
    agent_args.set("agent", agent_name);
    let agent_badge_text = catalog.lookup_args("chat-active-agent-badge", &agent_args);

    let agent_header = row()
        .key("chat-agent-row")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            text(agent_label)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(9.0, 700.0).tracking(0.8))
                .color(t.text_muted),
        )
        .child(
            el().key("chat-active-agent-badge")
                .min_w(0.0)
                .px(7.0)
                .py(2.5)
                .radius(5.0)
                .fill(t.accent_amber_soft)
                .border(1.0, t.accent_amber.alpha(0.4))
                .child(
                    text(agent_badge_text)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(9.5, 600.0))
                        .color(t.accent_amber),
                ),
        );

    let mut profile_switcher = row()
        .key("chat-profile-switcher")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(4.0);

    for profile in ChatAgentProfile::ALL {
        let is_active = profile == active_profile;
        let label = catalog.lookup(profile.label_key());
        profile_switcher = profile_switcher.child(
            el().key(format!("chat-profile-btn-{}", profile.as_str()))
                .role("button")
                .label(label.clone())
                .focusable(true)
                .focus_selected(is_active)
                .grow(1.0)
                .min_w(0.0)
                .h(20.0)
                .px(5.0)
                .radius(4.0)
                .fill(if is_active {
                    t.bg_surface_raised
                } else {
                    t.bg_canvas
                })
                .hover_fill(t.bg_surface_hover)
                .border(
                    1.0,
                    if is_active {
                        t.accent_amber.alpha(0.45)
                    } else {
                        t.border_subtle
                    },
                )
                .center()
                .motion(motion::SNAPPY)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.chat_select_profile(profile);
                })
                .child(
                    text(label)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(
                            9.5,
                            if is_active { 600.0 } else { 500.0 },
                        ))
                        .color(if is_active {
                            t.text_primary
                        } else {
                            t.text_muted
                        }),
                ),
        );
    }

    let skills_label = catalog.lookup("chat-skills-label");
    let mut skills_col = col()
        .key("chat-active-skills-strip")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(skills_label)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(9.0, 700.0).tracking(0.8))
                .color(t.text_muted),
        );

    let skills = chat.active_skills();
    let mut used_skill_keys = HashSet::new();
    let mut skill_global_idx: usize = 0;
    for (row_idx, pair) in skills.chunks(2).enumerate() {
        let mut skill_row = row()
            .key(format!("chat-skills-row-{row_idx}"))
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        for skill in pair {
            let safe_id = disambiguate_element_key(&mut used_skill_keys, &skill.id, skill_global_idx);
            skill_global_idx = skill_global_idx.saturating_add(1);
            skill_row = skill_row.child(
                el().key(format!("chat-skill-badge-{safe_id}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .px(6.0)
                    .py(3.0)
                    .radius(4.0)
                    .fill(t.bg_canvas)
                    .border(1.0, t.border_subtle)
                    .child(
                        text(skill.name.clone())
                            .w_full()
                            .min_w(0.0)
                            .truncate()
                            .font(DirectionCTheme::sans(10.0, 500.0))
                            .color(t.text_secondary),
                    ),
            );
        }
        skills_col = skills_col.child(skill_row);
    }

    col()
        .key("chat-context-bar")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(7.0)
        .radius(8.0)
        .fill(t.bg_surface)
        .border(1.0, t.border_subtle)
        .gap(5.0)
        .child(agent_header)
        .child(profile_switcher)
        .child(skills_col)
}

fn view_thread_bar<S: ChatHost>(s: &S) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let chat = s.chat_state();
    let active_id = chat.active_thread().map(|th| th.id.as_str());

    let heading = catalog.lookup("chat-threads-heading");
    let new_label = catalog.lookup("chat-new-thread");
    let new_tooltip = catalog.lookup("chat-new-thread-tooltip");
    let untitled = catalog.lookup("chat-thread-untitled");

    let top_row = row()
        .key("chat-thread-bar-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            text(heading)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(9.5, 700.0).tracking(0.8))
                .color(t.text_muted),
        )
        .child(
            el().key("chat-new-thread-btn")
                .role("button")
                .label(new_label.clone())
                .help(new_tooltip)
                .focusable(true)
                .h(22.0)
                .px(8.0)
                .radius(5.0)
                .fill(t.bg_surface_raised)
                .hover_fill(t.bg_surface_hover)
                .border(1.0, t.border_subtle)
                .center()
                .motion(Spring::NONE)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.chat_start_new_thread();
                })
                .child(
                    text(new_label)
                        .font(DirectionCTheme::sans(10.5, 600.0))
                        .color(t.text_primary),
                ),
        );

    let mut bar = col()
        .key("chat-thread-bar")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(7.0)
        .radius(8.0)
        .fill(t.bg_surface)
        .border(1.0, t.border_subtle)
        .gap(5.0)
        .child(top_row);

    let threads = chat.threads();
    if !threads.is_empty() {
        let mut used_thread_keys = HashSet::new();
        let rows = partition_thread_rows(threads);
        if rows.len() == 1 {
            let mut chips = row()
                .key("chat-thread-chips")
                .w_full()
                .min_w(0.0)
                .gap(5.0);
            if let Some(single_row) = rows.first() {
                for (idx, summary) in single_row.iter().enumerate() {
                    let safe_id =
                        disambiguate_element_key(&mut used_thread_keys, &summary.id, idx);
                    chips = chips.child(view_thread_chip::<S>(
                        t,
                        active_id,
                        &untitled,
                        summary,
                        safe_id,
                    ));
                }
            }
            bar = bar.child(chips);
        } else {
            let mut chips_scroll = col()
                .key("chat-thread-chips")
                .w_full()
                .min_w(0.0)
                .max_h(84.0)
                .scroll(ScrollSpec::default())
                .gap(4.0);
            let mut global_idx: usize = 0;
            for (row_idx, chunk) in rows.iter().enumerate() {
                let mut chip_row = row()
                    .key(format!("chat-thread-chips-row-{row_idx}"))
                    .w_full()
                    .min_w(0.0)
                    .gap(5.0);
                for summary in *chunk {
                    let safe_id =
                        disambiguate_element_key(&mut used_thread_keys, &summary.id, global_idx);
                    global_idx = global_idx.saturating_add(1);
                    chip_row = chip_row.child(view_thread_chip::<S>(
                        t,
                        active_id,
                        &untitled,
                        summary,
                        safe_id,
                    ));
                }
                chips_scroll = chips_scroll.child(chip_row);
            }
            bar = bar.child(chips_scroll);
        }
    }

    bar
}

fn partition_thread_rows(threads: &[ChatThreadSummary]) -> Vec<&[ChatThreadSummary]> {
    if threads.is_empty() {
        return Vec::new();
    }
    if threads.len() <= MAX_INLINE_THREAD_CHIPS {
        return vec![threads];
    }
    threads.chunks(MAX_THREADS_PER_OVERFLOW_ROW).collect()
}

fn view_thread_chip<S: ChatHost>(
    t: DirectionCTheme,
    active_id: Option<&str>,
    untitled: &str,
    summary: &ChatThreadSummary,
    safe_id: String,
) -> El {
    let is_selected = active_id == Some(summary.id.as_str());
    let display = summary
        .title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or(&summary.id);
    let display_text = if display.is_empty() {
        untitled.to_string()
    } else {
        display.to_string()
    };
    let tid_for_click = summary.id.clone();

    el().key(format!("chat-thread-item-{safe_id}"))
        .role("button")
        .label(display_text.clone())
        .focusable(true)
        .focus_selected(is_selected)
        .grow(1.0)
        .min_w(0.0)
        .h(24.0)
        .px(7.0)
        .radius(5.0)
        .fill(if is_selected {
            t.accent_amber_soft
        } else {
            t.bg_canvas
        })
        .hover_fill(t.bg_surface_hover)
        .border(
            1.0,
            if is_selected {
                t.accent_amber.alpha(0.5)
            } else {
                t.border_subtle
            },
        )
        .items_center()
        .motion(Spring::NONE)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.chat_select_thread(tid_for_click.clone());
        })
        .child(
            text(display_text)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(
                    10.5,
                    if is_selected { 600.0 } else { 500.0 },
                ))
                .color(if is_selected {
                    t.accent_amber
                } else {
                    t.text_secondary
                }),
        )
}

fn view_messages<S: ChatHost>(s: &S, catalog: &I18nCatalog, t: DirectionCTheme) -> El {
    let chat = s.chat_state();
    let mut list = col()
        .key("chat-thread-messages")
        .w_full()
        .min_w(0.0)
        .gap(8.0);

    let Some(thread) = chat.active_thread() else {
        return list.child(view_empty_thread_card(catalog, t));
    };

    if thread.turns.is_empty() {
        return list.child(view_empty_thread_card(catalog, t));
    }

    let step_keys = compute_unique_step_keys(&thread.turns);
    for (turn_idx, turn) in thread.turns.iter().enumerate() {
        let turn_step_keys = step_keys
            .get(turn_idx)
            .map(Vec::as_slice)
            .unwrap_or_default();
        list = list.child(view_turn(s, turn_idx, turn, turn_step_keys));
    }
    list
}

fn view_empty_thread_card(catalog: &I18nCatalog, t: DirectionCTheme) -> El {
    let hint = catalog.lookup("chat-empty-thread");
    el().key("chat-thread-empty")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(12.0)
        .radius(8.0)
        .fill(t.bg_surface)
        .border(1.0, t.border_subtle)
        .child(
            text(hint)
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(17.0))
                .color(t.text_secondary),
        )
}

fn view_turn<S: ChatHost>(
    s: &S,
    turn_idx: usize,
    turn: &ChatTurn,
    step_keys: &[StepRenderKeys],
) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let you_label = catalog.lookup("chat-turn-you-label");
    let assistant_label = catalog.lookup("chat-turn-assistant-label");
    let status_label = catalog.lookup(turn.status.label_key());
    let (status_fg, status_bg) = turn_status_colors(turn.status, t);

    let prompt_header = row()
        .key(format!("chat-turn-header-{turn_idx}"))
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            row()
                .key(format!("chat-turn-prompt-{turn_idx}"))
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .child(
                    text(you_label)
                        .font(DirectionCTheme::sans(10.0, 700.0))
                        .color(t.accent_amber),
                )
                .child(
                    text(turn.prompt.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.5, 500.0))
                        .color(t.text_primary),
                ),
        )
        .child(
            el().key(format!(
                "chat-turn-status-{}-{turn_idx}",
                turn.status.as_key_str()
            ))
            .px(6.0)
            .py(2.0)
            .radius(4.0)
            .fill(status_bg)
            .border(1.0, status_fg.alpha(0.35))
            .child(
                text(status_label)
                    .font(DirectionCTheme::mono_tabular(9.5, 600.0))
                    .color(status_fg),
            ),
        );

    let mut card = col()
        .key(format!("chat-turn-{turn_idx}"))
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(9.0)
        .radius(8.0)
        .fill(t.bg_surface)
        .border(1.0, t.border_subtle)
        .gap(6.0)
        .child(prompt_header);

    if !turn.steps.is_empty() {
        let mut count_args = FluentArgs::new();
        count_args.set("count", turn.steps.len() as i64);
        let step_count_label = catalog.lookup_args("chat-step-count", &count_args);

        let mut steps_col = col()
            .key(format!("chat-turn-steps-{turn_idx}"))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                text(step_count_label)
                    .w_full()
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(9.5, 600.0))
                    .color(t.text_muted),
            );

        for (step_idx, step) in turn.steps.iter().enumerate() {
            let fallback;
            let keys = match step_keys.get(step_idx) {
                Some(k) => k,
                None => {
                    fallback = StepRenderKeys {
                        element_key: format!("step-{turn_idx}-{step_idx}"),
                        expand_key: format!("{}@{turn_idx}:{step_idx}", step.tool_call_id),
                    };
                    &fallback
                }
            };
            steps_col = steps_col.child(view_step_card(s, step, keys));
        }
        card = card.child(steps_col);
    }

    // Inline visual QA previews extracted from any completed render_frame step in this turn.
    for (step_idx, step) in turn.steps.iter().enumerate() {
        if let Some(raw_output) = step.raw_output.as_ref() {
            let previews = extract_render_frame_previews(raw_output);
            if !previews.is_empty() {
                let fallback_key = format!("step-{turn_idx}-{step_idx}");
                let safe_step_id = step_keys
                    .get(step_idx)
                    .map(|k| k.element_key.as_str())
                    .unwrap_or(fallback_key.as_str());
                for (preview_idx, preview) in previews.iter().enumerate() {
                    card = card.child(view_preview_card(s, safe_step_id, preview_idx, preview));
                }
            }
        }
    }

    let reply_body = if !turn.assistant_text.is_empty() {
        turn.assistant_text.clone()
    } else if let Some(err) = &turn.error {
        err.clone()
    } else {
        catalog.lookup(turn.status.label_key())
    };

    let reply_box = col()
        .key(format!("chat-turn-reply-{turn_idx}"))
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .radius(6.0)
        .fill(t.bg_canvas)
        .border(1.0, t.border_subtle)
        .gap(2.0)
        .child(
            text(assistant_label)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(9.5, 600.0))
                .color(t.text_muted),
        )
        .child(
            text(reply_body)
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_primary),
        );

    card.child(reply_box)
}

fn view_step_card<S: ChatHost>(s: &S, step: &ChatToolCallRecord, keys: &StepRenderKeys) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let chat = s.chat_state();
    let safe_id = keys.element_key.as_str();
    let is_expanded = chat.is_step_expanded(&keys.expand_key);
    let status_label = catalog.lookup(step.status.label_key());
    let toggle_action = catalog.lookup(if is_expanded {
        "chat-step-collapse"
    } else {
        "chat-step-expand"
    });
    let (status_fg, status_bg) = step_status_colors(step.status, t);
    let step_id_for_click = keys.expand_key.clone();

    let header_btn = row()
        .key(format!("chat-step-toggle-{safe_id}"))
        .role("button")
        .label(format!("{} · {}", step.title, toggle_action))
        .focusable(true)
        .focus_selected(is_expanded)
        .w_full()
        .min_w(0.0)
        .h(26.0)
        .px(8.0)
        .radius(5.0)
        .fill(t.bg_canvas)
        .hover_fill(t.bg_surface_hover)
        .items_center()
        .justify_between()
        .gap(6.0)
        .motion(Spring::NONE)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.chat_toggle_step(step_id_for_click.clone());
        })
        .child(
            row()
                .key(format!("chat-step-title-group-{safe_id}"))
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .child(
                    el().key(format!("chat-step-status-{safe_id}"))
                        .px(5.0)
                        .py(1.5)
                        .radius(3.5)
                        .fill(status_bg)
                        .child(
                            text(status_label)
                                .font(DirectionCTheme::mono_tabular(9.0, 600.0))
                                .color(status_fg),
                        ),
                )
                .child(
                    text(step.title.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 500.0))
                        .color(t.text_primary),
                ),
        )
        .child(
            text(toggle_action)
                .font(DirectionCTheme::mono_tabular(9.5, 600.0))
                .color(if is_expanded {
                    t.accent_amber
                } else {
                    t.text_muted
                }),
        );

    let mut card = col()
        .key(format!("chat-step-card-{safe_id}"))
        .w_full()
        .min_w(0.0)
        .radius(6.0)
        .fill(t.bg_canvas)
        .border(
            1.0,
            if is_expanded {
                t.accent_amber.alpha(0.45)
            } else {
                t.border_subtle
            },
        )
        .child(header_btn);

    if is_expanded {
        let project_dir = s.chat_active_project_dir();
        let headless = s.chat_is_headless();
        let mut details = col()
            .key(format!("chat-step-details-{safe_id}"))
            .w_full()
            .min_w(0.0)
            .max_h(88.0)
            .scroll(ScrollSpec::default())
            .px(8.0)
            .py(6.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
            .gap(4.0);

        if let Some(raw_in) = step.raw_input.as_ref() {
            let input_heading = catalog.lookup("chat-step-input-label");
            let formatted = ChatPaneState::format_step_payload_sanitized(raw_in, project_dir, headless);
            details = details
                .child(
                    text(input_heading)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(8.5, 700.0))
                        .color(t.text_muted),
                )
                .child(
                    text(formatted)
                        .key(format!("chat-step-input-{safe_id}"))
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::mono_tabular(9.5, 400.0).lh(13.0))
                        .color(t.text_secondary),
                );
        }

        if let Some(raw_out) = step.raw_output.as_ref() {
            let output_heading = catalog.lookup("chat-step-output-label");
            let formatted = ChatPaneState::format_step_payload_sanitized(raw_out, project_dir, headless);
            details = details
                .child(
                    text(output_heading)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(8.5, 700.0))
                        .color(t.text_muted),
                )
                .child(
                    text(formatted)
                        .key(format!("chat-step-output-{safe_id}"))
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::mono_tabular(9.5, 400.0).lh(13.0))
                        .color(t.text_secondary),
                );
        }

        card = card.child(details);
    }

    card
}

fn view_preview_card<S: ChatHost>(
    s: &S,
    safe_step_id: &str,
    preview_idx: usize,
    preview: &RenderFramePreviewRef,
) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let heading = catalog.lookup("chat-preview-heading");

    let key = s
        .chat_active_project_dir()
        .zip(preview.path_key())
        .map(|(dir, path_key)| ChatPreviewKey {
            project_dir: dir.to_path_buf(),
            path_key: path_key.to_string(),
            sha256: preview.sha256.clone(),
        });

    let maybe_pixels = key.as_ref().and_then(|k| s.chat_preview_pixels(k));
    let is_failed = key.as_ref().is_some_and(|k| s.chat_preview_failed(k));

    let media_el = if let Some(pixels) = maybe_pixels {
        el().key(format!("chat-preview-image-{safe_step_id}-{preview_idx}"))
            .size(PREVIEW_THUMB_W, PREVIEW_THUMB_H)
            .radius(5.0)
            .clip_rounded(5.0)
            .fill(t.bg_canvas)
            .border(1.0, t.border_strong)
            .pixels_fit(pixels, SurfaceFit::Fit)
    } else if is_failed {
        let unavailable = catalog.lookup("chat-preview-unavailable");
        el().key(format!("chat-preview-error-{safe_step_id}-{preview_idx}"))
            .size(PREVIEW_THUMB_W, 44.0)
            .radius(5.0)
            .fill(t.status_error_soft)
            .border(1.0, t.status_error.alpha(0.35))
            .center()
            .child(
                text(unavailable)
                    .px(6.0)
                    .truncate()
                    .font(DirectionCTheme::sans(10.0, 500.0))
                    .color(t.status_error),
            )
    } else {
        let loading = catalog.lookup("chat-preview-loading");
        el().key(format!("chat-preview-loading-{safe_step_id}-{preview_idx}"))
            .size(PREVIEW_THUMB_W, 44.0)
            .radius(5.0)
            .fill(t.bg_canvas)
            .border(1.0, t.border_subtle)
            .center()
            .child(
                text(loading)
                    .px(6.0)
                    .truncate()
                    .font(DirectionCTheme::sans(10.0, 500.0))
                    .color(t.text_muted),
            )
    };

    let dims_text = match (preview.width, preview.height) {
        (Some(w), Some(h)) => {
            let mut args = FluentArgs::new();
            args.set("width", i64::from(w));
            args.set("height", i64::from(h));
            Some(catalog.lookup_args("chat-preview-dimensions", &args))
        }
        _ => None,
    };

    let mut meta_col = col()
        .key(format!("chat-preview-meta-{safe_step_id}-{preview_idx}"))
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(
            text(heading)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(9.0, 700.0).tracking(0.8))
                .color(t.accent_amber),
        );

    if let Some(deliv_id) = preview.deliverable_id.as_deref() {
        meta_col = meta_col.child(
            text(deliv_id.to_string())
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_primary),
        );
    }

    if let Some(dims) = dims_text {
        meta_col = meta_col.child(
            text(dims)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(10.0, 500.0))
                .color(t.text_secondary),
        );
    }

    row()
        .key(format!("chat-preview-card-{safe_step_id}-{preview_idx}"))
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(7.0)
        .radius(6.0)
        .fill(t.bg_canvas)
        .border(1.0, t.border_subtle)
        .items_center()
        .gap(10.0)
        .child(media_el)
        .child(meta_col)
}

fn turn_status_colors(status: ChatTurnStatus, t: DirectionCTheme) -> (Color, Color) {
    match status {
        ChatTurnStatus::Running => (t.accent_amber, t.accent_amber_soft),
        ChatTurnStatus::Completed => (t.status_emerald, t.status_emerald_soft),
        ChatTurnStatus::Cancelled => (t.text_secondary, t.bg_surface_raised),
        ChatTurnStatus::Failed => (t.status_error, t.status_error_soft),
    }
}

fn step_status_colors(status: ChatToolCallStatus, t: DirectionCTheme) -> (Color, Color) {
    match status {
        ChatToolCallStatus::Pending | ChatToolCallStatus::InProgress => {
            (t.accent_amber, t.accent_amber_soft)
        }
        ChatToolCallStatus::Completed => (t.status_emerald, t.status_emerald_soft),
        ChatToolCallStatus::Cancelled => (t.text_secondary, t.bg_surface_raised),
        ChatToolCallStatus::Failed => (t.status_error, t.status_error_soft),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_summary(id: &str) -> ChatThreadSummary {
        ChatThreadSummary {
            id: id.to_string(),
            profile: ChatAgentProfile::Mock,
            title: Some(format!("Thread {id}")),
            turn_count: 1,
            created_at: "2026-12-15T00:00:00Z".to_string(),
            updated_at: "2026-12-15T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn thread_partition_keeps_inline_row_up_to_six_and_preserves_all_threads_past_six() {
        let six: Vec<ChatThreadSummary> = (0..6).map(|i| make_summary(&format!("t-{i}"))).collect();
        let rows_six = partition_thread_rows(&six);
        assert_eq!(rows_six.len(), 1);
        assert_eq!(rows_six[0].len(), 6);

        let ten: Vec<ChatThreadSummary> =
            (0..10).map(|i| make_summary(&format!("t-{i}"))).collect();
        let rows_ten = partition_thread_rows(&ten);
        assert!(rows_ten.len() > 1, "expected multi-row overflow past 6 threads");
        let flattened_ids: Vec<&str> = rows_ten
            .iter()
            .flat_map(|row| row.iter().map(|s| s.id.as_str()))
            .collect();
        assert_eq!(flattened_ids.len(), 10);
        assert_eq!(flattened_ids[0], "t-0");
        assert_eq!(flattened_ids[6], "t-6");
        assert_eq!(flattened_ids[9], "t-9");
    }

    #[test]
    fn disambiguate_element_key_avoids_thread_and_skill_sanitizer_collisions() {
        let mut used = HashSet::new();
        let k0 = disambiguate_element_key(&mut used, "thread/alpha", 0);
        let k1 = disambiguate_element_key(&mut used, "thread:alpha", 1);
        let k2 = disambiguate_element_key(&mut used, "thread alpha", 2);
        assert_eq!(k0, "thread-alpha");
        assert_ne!(k0, k1);
        assert_ne!(k1, k2);
        assert_ne!(k0, k2);
    }
}

use std::collections::HashSet;
use std::path::Path;

use rune::tok::motion;
use rune::{
    Color, El, Pixels, ScrollSpec, Spring, SurfaceFit, TextEdit, Tx, col, el, row, text, text_input,
};

use crate::chat::{
    ChatAgentProfile, ChatAgentStatus, ChatPaneState, ChatPermissionPrompt, ChatPreviewKey,
    ChatThreadSummary, ChatToolCallRecord,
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
    fn chat_recheck_agent(&mut self);
    fn chat_install_agent(&mut self);
    fn chat_select_thread(&mut self, thread_id: String);
    fn chat_start_new_thread(&mut self);
    fn chat_toggle_step(&mut self, step_expand_key: String);
    fn chat_submit_prompt(&mut self);
    fn chat_cancel_turn(&mut self);
    /// Answers the permission question on screen with its option at `option_index`.
    fn chat_answer_permission(&mut self, option_index: usize);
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
        .gap(14.0);

    body = body.child(view_context_bar(s));
    if let Some(thread_bar) = view_thread_bar(s) {
        body = body.child(thread_bar);
    }

    if let Some(err) = chat.chat_error() {
        body = body.child(
            el().key("chat-error-banner")
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(8.0)
                .fill(t.status_error_soft)
                .child(
                    text(err.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(12.0, 500.0))
                        .color(t.text_primary),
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
            .px(12.0)
            .fill(t.bg_surface_raised)
            .hover_fill(t.bg_surface_hover)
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
            .px(12.0)
            .fill(if can_send {
                t.accent_amber
            } else {
                t.bg_surface
            })
            .hover_fill(if can_send {
                t.accent_amber_hover
            } else {
                t.bg_surface
            })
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

    let bar = row()
        .key("chat-composer-bar")
        .w_full()
        .min_w(0.0)
        .h(40.0)
        .pl(12.0)
        .pr(6.0)
        .fill(t.bg_surface)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(input)
        .child(action_btn);

    // A question from the agent sits on the composer, where it cannot scroll out of view.
    match chat.current_permission() {
        Some(prompt) => col()
            .key("slot-chat-composer")
            .w_full()
            .min_w(0.0)
            .px(16.0)
            .pb(14.0)
            .gap(8.0)
            .child(view_permission_prompt(s, prompt))
            .child(bar),
        None => el()
            .key("slot-chat-composer")
            .w_full()
            .min_w(0.0)
            .px(16.0)
            .pb(14.0)
            .child(bar),
    }
}

/// The agent's question: what it wants to do, and one button per answer it offered, in the
/// agent's order. Nothing happens until one is pressed.
fn view_permission_prompt<S: ChatHost>(s: &S, prompt: &ChatPermissionPrompt) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let request = &prompt.request;

    let mut args = FluentArgs::new();
    args.set(
        "agent",
        catalog.lookup(s.chat_state().active_profile().label_key()),
    );
    let question = catalog.lookup_args("chat-permission-question", &args);
    let action = request
        .title
        .clone()
        .unwrap_or_else(|| catalog.lookup("chat-permission-unnamed-action"));

    let primary_index = request.primary_option_index();
    let mut options = row()
        .key("chat-permission-options")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(6.0);
    for (index, option) in request.options.iter().enumerate() {
        let agent_worded = request.uses_agent_wording(option);
        let label = if agent_worded {
            option.name.clone()
        } else {
            catalog.lookup(option.kind.label_key())
        };
        // Only the agent knows what a standing answer covers, so its words are the tooltip.
        let tooltip = if option.kind.is_standing() && !agent_worded && !option.name.is_empty() {
            option.name.clone()
        } else {
            catalog.lookup(option.kind.tooltip_key())
        };
        let is_primary = primary_index == Some(index);
        options = options.child(
            el().key(format!("chat-permission-option-{index}"))
                .role("button")
                .label(label.clone())
                .help(tooltip)
                .focusable(true)
                .h(26.0)
                .px(10.0)
                .fill(if is_primary {
                    t.accent_amber
                } else {
                    t.bg_surface_raised
                })
                .hover_fill(if is_primary {
                    t.accent_amber_hover
                } else {
                    t.bg_surface_hover
                })
                .center()
                .motion(Spring::NONE)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.chat_answer_permission(index);
                })
                .child(
                    text(label)
                        .font(DirectionCTheme::sans(
                            11.5,
                            if is_primary { 600.0 } else { 500.0 },
                        ))
                        .color(if is_primary {
                            t.accent_amber_ink
                        } else {
                            t.text_primary
                        }),
                ),
        );
    }

    col()
        .key("chat-permission-prompt")
        .label(question.clone())
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .fill(t.accent_amber_soft)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(question)
                        .key("chat-permission-question")
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 600.0).lh(16.0))
                        .color(t.text_primary),
                )
                .child(
                    text(action)
                        .key("chat-permission-action")
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(12.0, 400.0).lh(17.0))
                        .color(t.text_primary),
                ),
        )
        .child(options)
}

/// Two quiet lines above the conversation: which agent answers (the one real choice here), and
/// which Skills it carries. Skills are managed in the sidebar, so here they are only named.
fn view_context_bar<S: ChatHost>(s: &S) -> El {
    /// Shared label gutter so the agent and skills lines align.
    const CONTEXT_LABEL_W: f32 = 72.0;
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let chat = s.chat_state();
    let active_profile = chat.active_profile();
    let agent_name = catalog.lookup(active_profile.label_key());

    let agent_label = catalog.lookup("chat-agent-label");
    let mut agent_args = FluentArgs::new();
    agent_args.set("agent", agent_name);
    let agent_badge_text = catalog.lookup_args("chat-active-agent-badge", &agent_args);

    let mut profile_switcher = row()
        .key("chat-profile-switcher")
        .grow(1.0)
        .min_w(0.0)
        .flex_wrap()
        .items_center();

    for profile in ChatAgentProfile::ALL {
        let is_active = profile == active_profile;
        // The mock agent is a test double: it is only listed when the app was started on it.
        if profile == ChatAgentProfile::Mock && !is_active {
            continue;
        }
        let label = catalog.lookup(profile.label_key());
        profile_switcher = profile_switcher.child(
            el().key(format!("chat-profile-btn-{}", profile.as_str()))
                .role("button")
                .label(label.clone())
                .focusable(true)
                .focus_selected(is_active)
                .min_w(0.0)
                .h(24.0)
                .px(8.0)
                .fill(if is_active {
                    t.bg_surface_raised
                } else {
                    t.bg_canvas
                })
                .hover_fill(t.bg_surface_hover)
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
                            11.5,
                            if is_active { 600.0 } else { 500.0 },
                        ))
                        .color(if is_active {
                            t.accent_amber
                        } else {
                            t.text_secondary
                        }),
                ),
        );
    }

    let agent_status = chat.agent_status(active_profile);

    // One word beside the choice says whether the chosen agent can be reached. Keeping it in the
    // same wrapping row places it directly beside the last choice (row 1 in Chat-First, or beside
    // the wrapped choice on row 2 in Editor-First) without dropping to an orphan row or floating
    // vertically between rows.
    if let Some(status) = agent_status {
        profile_switcher = profile_switcher.child(
            row()
                .key("chat-agent-status-wrap")
                .h(24.0)
                .pl(8.0)
                .min_w(0.0)
                .items_center()
                .child(
                    text(catalog.lookup(status.label_key()))
                        .key(format!("chat-agent-status-{}", status.as_key_str()))
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.5, 500.0))
                        .color(agent_status_color(status, t)),
                ),
        );
    }

    let agent_row = row()
        .key("chat-agent-row")
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(10.0)
        .child(
            el().w(CONTEXT_LABEL_W)
                .h(24.0)
                .items_center()
                .child(
                    text(agent_label)
                        .key("chat-active-agent-badge")
                        .label(agent_badge_text)
                        .w(CONTEXT_LABEL_W)
                        .truncate()
                        .font(DirectionCTheme::sans(11.5, 500.0))
                        .color(t.text_muted),
                ),
        )
        .child(profile_switcher);

    // Skills read as a two-column list of names under the same label gutter as the agent row.
    let skills_label = catalog.lookup("chat-skills-label");
    let mut skills_col = col()
        .key("chat-active-skills-strip")
        .label(skills_label.clone())
        .w_full()
        .min_w(0.0)
        .gap(2.0);

    let skills = chat.active_skills();
    let mut used_skill_keys = HashSet::new();
    let mut skill_global_idx: usize = 0;
    for (row_idx, pair) in skills.chunks(2).enumerate() {
        let mut skill_row = row()
            .key(format!("chat-skills-row-{row_idx}"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(10.0)
            .child(
                text(if row_idx == 0 {
                    skills_label.clone()
                } else {
                    String::new()
                })
                .w(CONTEXT_LABEL_W)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 500.0))
                .color(t.text_muted)
                .a11y_hidden(),
            );
        for skill in pair {
            let safe_id = disambiguate_element_key(&mut used_skill_keys, &skill.id, skill_global_idx);
            skill_global_idx = skill_global_idx.saturating_add(1);
            skill_row = skill_row.child(
                text(skill.name.clone())
                    .key(format!("chat-skill-badge-{safe_id}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.5, 400.0))
                    .color(t.text_secondary),
            );
        }
        skills_col = skills_col.child(skill_row);
    }

    let mut bar = col()
        .key("chat-context-bar")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(agent_row);
    if let Some(help) = agent_status.and_then(|status| {
        view_agent_problem::<S>(
            t,
            catalog,
            &catalog.lookup(active_profile.label_key()),
            status,
            CONTEXT_LABEL_W,
        )
    }) {
        bar = bar.child(help);
    }
    if !skills.is_empty() {
        bar = bar.child(skills_col);
    }
    bar
}

/// What is going on with the chosen agent and what to do about it, under the same label gutter
/// as the agent row: a sentence, then "install" where Zonda can install the agent and "check
/// again" unless an install is running. `None` when the agent is ready or being checked.
fn view_agent_problem<S: ChatHost>(
    t: DirectionCTheme,
    catalog: &I18nCatalog,
    agent_name: &str,
    status: &ChatAgentStatus,
    label_gutter: f32,
) -> Option<El> {
    let mut args = FluentArgs::new();
    args.set("agent", agent_name.to_string());
    let sentence_key = match status {
        ChatAgentStatus::Checking | ChatAgentStatus::Ready => return None,
        ChatAgentStatus::NotInstalled { program, package } => {
            args.set("program", program.clone());
            match package {
                Some(package) => {
                    args.set("package", package.clone());
                    "chat-agent-status-installable-help"
                }
                None => "chat-agent-status-not-installed-help",
            }
        }
        ChatAgentStatus::Failed { reason } => {
            args.set("reason", reason.clone());
            "chat-agent-status-failed-help"
        }
        ChatAgentStatus::Installing => "chat-agent-status-installing-help",
        ChatAgentStatus::NpmMissing => "chat-agent-status-npm-missing-help",
        ChatAgentStatus::InstallFailed { reason } => {
            args.set("reason", reason.clone());
            "chat-agent-status-install-failed-help"
        }
    };

    let mut actions = row()
        .key("chat-agent-problem-actions")
        .items_center()
        .gap(6.0);
    if status.offers_install() {
        actions = actions.child(agent_action_button::<S>(
            t,
            "chat-agent-install-btn",
            catalog.lookup("chat-agent-install"),
            catalog.lookup("chat-agent-install-tooltip"),
            S::chat_install_agent,
        ));
    }
    let installing = matches!(status, ChatAgentStatus::Installing);
    if !installing {
        actions = actions.child(agent_action_button::<S>(
            t,
            "chat-agent-recheck-btn",
            catalog.lookup("chat-agent-recheck"),
            catalog.lookup("chat-agent-recheck-tooltip"),
            S::chat_recheck_agent,
        ));
    }

    let mut detail = col()
        .key("chat-agent-problem-detail")
        .grow(1.0)
        .min_w(0.0)
        .items_start()
        .gap(6.0)
        .child(
            text(catalog.lookup_args(sentence_key, &args))
                .key("chat-agent-problem-text")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_secondary),
        );
    if !installing {
        detail = detail.child(actions);
    }

    Some(
        row()
            .key("chat-agent-problem")
            .w_full()
            .min_w(0.0)
            .items_start()
            .gap(10.0)
            .child(el().w(label_gutter).a11y_hidden())
            .child(detail),
    )
}

/// A quiet button under the agent's status sentence.
fn agent_action_button<S: ChatHost>(
    t: DirectionCTheme,
    key: &'static str,
    label: String,
    tooltip: String,
    action: fn(&mut S),
) -> El {
    el().key(key)
        .role("button")
        .label(label.clone())
        .help(tooltip)
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .fill(t.bg_surface_raised)
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(Spring::NONE)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.instant();
            action(s);
        })
        .child(
            text(label)
                .font(DirectionCTheme::sans(11.5, 500.0))
                .color(t.text_primary),
        )
}

fn agent_status_color(status: &ChatAgentStatus, t: DirectionCTheme) -> Color {
    match status {
        ChatAgentStatus::Checking | ChatAgentStatus::Installing => t.text_muted,
        ChatAgentStatus::Ready => t.status_ok,
        ChatAgentStatus::NotInstalled { .. }
        | ChatAgentStatus::Failed { .. }
        | ChatAgentStatus::NpmMissing
        | ChatAgentStatus::InstallFailed { .. } => t.status_error,
    }
}

/// Thread switcher: one flat row of threads with "new thread" at its end. Absent until a first
/// thread exists, since sending the first prompt creates it.
fn view_thread_bar<S: ChatHost>(s: &S) -> Option<El> {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let chat = s.chat_state();
    let active_id = chat.active_thread().map(|th| th.id.as_str());
    let threads = chat.threads();
    if threads.is_empty() {
        return None;
    }

    let heading = catalog.lookup("chat-threads-heading");
    let new_label = catalog.lookup("chat-new-thread");
    let new_tooltip = catalog.lookup("chat-new-thread-tooltip");
    let untitled = catalog.lookup("chat-thread-untitled");

    let new_thread_btn = el()
        .key("chat-new-thread-btn")
        .role("button")
        .label(new_label.clone())
        .help(new_tooltip)
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .fill(t.bg_canvas)
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.chat_start_new_thread();
        })
        .child(
            text(new_label)
                .font(DirectionCTheme::sans(11.5, 500.0))
                .color(t.text_secondary),
        );

    let mut used_thread_keys = HashSet::new();
    let rows = partition_thread_rows(threads);
    let chips = if rows.len() == 1 {
        let mut chips = row().key("chat-thread-chips").grow(1.0).min_w(0.0);
        if let Some(single_row) = rows.first() {
            for (idx, summary) in single_row.iter().enumerate() {
                let safe_id = disambiguate_element_key(&mut used_thread_keys, &summary.id, idx);
                chips = chips.child(view_thread_chip::<S>(
                    t, active_id, &untitled, summary, safe_id,
                ));
            }
        }
        chips
    } else {
        let mut chips_scroll = col()
            .key("chat-thread-chips")
            .grow(1.0)
            .min_w(0.0)
            .max_h(84.0)
            .scroll(ScrollSpec::default());
        let mut global_idx: usize = 0;
        for (row_idx, chunk) in rows.iter().enumerate() {
            let mut chip_row = row()
                .key(format!("chat-thread-chips-row-{row_idx}"))
                .w_full()
                .min_w(0.0);
            for summary in *chunk {
                let safe_id =
                    disambiguate_element_key(&mut used_thread_keys, &summary.id, global_idx);
                global_idx = global_idx.saturating_add(1);
                chip_row = chip_row.child(view_thread_chip::<S>(
                    t, active_id, &untitled, summary, safe_id,
                ));
            }
            chips_scroll = chips_scroll.child(chip_row);
        }
        chips_scroll
    };

    Some(
        row()
            .key("chat-thread-bar")
            .label(heading)
            .w_full()
            .min_w(0.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
            .items_start()
            .justify_between()
            .gap(8.0)
            .child(chips)
            .child(new_thread_btn),
    )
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
        .min_w(0.0)
        .max_w(200.0)
        .h(24.0)
        .px(8.0)
        .fill(if is_selected {
            t.bg_surface_raised
        } else {
            t.bg_canvas
        })
        .hover_fill(t.bg_surface_hover)
        .items_center()
        .motion(Spring::NONE)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.chat_select_thread(tid_for_click.clone());
        })
        .child(
            text(display_text)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(
                    11.5,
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
        .gap(14.0);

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
    text(hint)
        .key("chat-thread-empty")
        .w_full()
        .min_w(0.0)
        .wrap()
        .font(DirectionCTheme::sans(12.5, 400.0).lh(18.0))
        .color(t.text_muted)
}

/// One conversation turn, read top to bottom: the person's prompt, the tool-call steps the agent
/// took (indented, with any `render_frame` previews), then the agent's reply with its status.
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
    let status_fg = turn_status_color(turn.status, t);

    let prompt_header = row()
        .key(format!("chat-turn-header-{turn_idx}"))
        .w_full()
        .min_w(0.0)
        .child(
            col()
                .key(format!("chat-turn-prompt-{turn_idx}"))
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(you_label)
                        .font(DirectionCTheme::sans(11.0, 600.0))
                        .color(t.accent_blush),
                )
                .child(
                    text(turn.prompt.clone())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(12.5, 400.0).lh(18.0))
                        .color(t.text_primary),
                ),
        );

    let mut turn_col = col()
        .key(format!("chat-turn-{turn_idx}"))
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(prompt_header);

    if !turn.steps.is_empty() {
        let mut count_args = FluentArgs::new();
        count_args.set("count", turn.steps.len() as i64);
        let step_count_label = catalog.lookup_args("chat-step-count", &count_args);

        let mut steps_col = col()
            .key(format!("chat-turn-steps-{turn_idx}"))
            .w_full()
            .min_w(0.0)
            .child(
                text(step_count_label)
                    .w_full()
                    .min_w(0.0)
                    .px(8.0)
                    .pb(2.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.0, 600.0))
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
        turn_col = turn_col.child(steps_col);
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
                    turn_col =
                        turn_col.child(view_preview_card(s, safe_step_id, preview_idx, preview));
                }
            }
        }
    }

    // The status word sits beside the speaker label, so a reply with no text yet needs no body.
    let reply_body = if !turn.assistant_text.is_empty() {
        Some(turn.assistant_text.clone())
    } else {
        turn.error.clone()
    };

    let mut reply = col()
        .key(format!("chat-turn-reply-{turn_idx}"))
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .key(format!("chat-turn-reply-header-{turn_idx}"))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text(assistant_label)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 600.0))
                        .color(t.text_muted),
                )
                .child(
                    el().key(format!(
                        "chat-turn-status-{}-{turn_idx}",
                        turn.status.as_key_str()
                    ))
                    .child(
                        text(status_label)
                            .font(DirectionCTheme::sans(11.0, 500.0))
                            .color(status_fg),
                    ),
                ),
        );
    if let Some(body) = reply_body {
        reply = reply.child(
            text(body)
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(12.5, 400.0).lh(18.0))
                .color(t.text_primary),
        );
    }

    turn_col.child(reply)
}

/// One tool-call step as a quiet row: status word, title, expand control. Expanding it shows
/// the step's input and output in a well, since that is preformatted text.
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
    let status_fg = step_status_color(step.status, t);
    let step_id_for_click = keys.expand_key.clone();

    let header_btn = row()
        .key(format!("chat-step-toggle-{safe_id}"))
        .role("button")
        .label(format!("{} · {}", step.title, toggle_action))
        .focusable(true)
        .focus_selected(is_expanded)
        .w_full()
        .min_w(0.0)
        .h(24.0)
        .px(8.0)
        .fill(t.bg_canvas)
        .hover_fill(t.bg_surface_hover)
        .items_center()
        .justify_between()
        .gap(8.0)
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
                .gap(8.0)
                .child(
                    el().key(format!("chat-step-status-{safe_id}")).child(
                        text(status_label)
                            .font(DirectionCTheme::sans(11.0, 500.0))
                            .color(status_fg),
                    ),
                )
                .child(
                    text(step.title.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.5, 400.0))
                        .color(t.text_primary),
                ),
        )
        .child(
            text(toggle_action)
                .font(DirectionCTheme::sans(11.0, 500.0))
                .color(t.text_secondary),
        );

    let mut card = col()
        .key(format!("chat-step-card-{safe_id}"))
        .w_full()
        .min_w(0.0)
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
            .fill(t.bg_input)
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
                        .font(DirectionCTheme::sans(11.0, 600.0))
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
                        .font(DirectionCTheme::sans(11.0, 600.0))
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

/// A `render_frame` preview: the thumbnail in a media well, with its caption as plain text
/// beside it. Indented to line up with the step rows it came from.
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
            .clip_rounded(0.0)
            .fill(t.bg_input)
            .border(1.0, t.border_strong)
            .pixels_fit(pixels, SurfaceFit::Fit)
    } else if is_failed {
        let unavailable = catalog.lookup("chat-preview-unavailable");
        el().key(format!("chat-preview-error-{safe_step_id}-{preview_idx}"))
            .size(PREVIEW_THUMB_W, 44.0)
            .fill(t.status_error_soft)
            .center()
            .child(
                text(unavailable)
                    .px(6.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.5, 500.0))
                    .color(t.text_primary),
            )
    } else {
        let loading = catalog.lookup("chat-preview-loading");
        el().key(format!("chat-preview-loading-{safe_step_id}-{preview_idx}"))
            .size(PREVIEW_THUMB_W, 44.0)
            .fill(t.bg_input)
            .center()
            .child(
                text(loading)
                    .px(6.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.5, 400.0))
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
        .gap(2.0)
        .child(
            text(heading)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        );

    if let Some(deliv_id) = preview.deliverable_id.as_deref() {
        meta_col = meta_col.child(
            text(deliv_id.to_string())
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(11.0, 400.0))
                .color(t.text_secondary),
        );
    }

    if let Some(dims) = dims_text {
        meta_col = meta_col.child(
            text(dims)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                .color(t.text_muted),
        );
    }

    row()
        .key(format!("chat-preview-card-{safe_step_id}-{preview_idx}"))
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .items_start()
        .gap(10.0)
        .child(media_el)
        .child(meta_col)
}

/// Text color for a turn's status word: teal when done, red when failed, neutral otherwise.
fn turn_status_color(status: ChatTurnStatus, t: DirectionCTheme) -> Color {
    match status {
        ChatTurnStatus::Running => t.text_secondary,
        ChatTurnStatus::Completed => t.status_ok,
        ChatTurnStatus::Cancelled => t.text_muted,
        ChatTurnStatus::Failed => t.status_error,
    }
}

/// Text color for a tool-call step's status word, on the same scale as [`turn_status_color`].
fn step_status_color(status: ChatToolCallStatus, t: DirectionCTheme) -> Color {
    match status {
        ChatToolCallStatus::Pending | ChatToolCallStatus::InProgress => t.text_secondary,
        ChatToolCallStatus::Completed => t.status_ok,
        ChatToolCallStatus::Cancelled => t.text_muted,
        ChatToolCallStatus::Failed => t.status_error,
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

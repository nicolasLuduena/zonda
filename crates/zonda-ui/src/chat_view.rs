use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rune::tok::motion;
use rune::{
    Color, El, FileDialogOptions, Pixels, ScrollSpec, Spring, SurfaceFit, TextEdit, Tx, col, el,
    row, text,
};
use rune_kit_core::{
    CalloutVariant, Collapsible, ComboboxEvent, ComboboxState, ControlSize, Kit, ListRow,
    Markdown, Placement, Popover, PopupItem, PopupList, ScrollBar, SelectState, TextArea,
    TextInput,
};

use zonda_proto::TurnSnapshotLink;

use crate::chat::{
    ChatAgentProfile, ChatAgentStatus, ChatFallbackPermissionPolicy, ChatPaneState,
    ChatPermissionPrompt, ChatPreviewKey, ChatSessionConfigOption, ChatStopReason,
    ChatThreadSummary, ChatToolCallRecord, ChatToolCallStatus, ChatTurn, ChatTurnItem,
    ChatTurnStatus, ProjectAttachableAsset, RenderFramePreviewRef, StagedChatAttachment,
    StepRenderKeys,
    compute_unique_step_keys, disambiguate_element_key, extract_render_frame_previews,
};
use crate::i18n::{FluentArgs, I18nCatalog};
use crate::kit::{
    zonda_button_danger, zonda_button_primary, zonda_button_quiet, zonda_button_secondary,
    zonda_button_toggle_selected,
    zonda_callout_banner, zonda_markdown_style, zonda_scroll_bar_style, zonda_selectable,
};
use crate::theme::DirectionCTheme;
use crate::turn_diff::{build_turn_receipt_view, should_show_turn_receipt};

const PREVIEW_THUMB_W: f32 = 160.0;
/// The height of a preview while it loads, once it has, and when it can't be shown, so that the
/// rows below never move.
const PREVIEW_THUMB_H: f32 = 120.0;
/// The height of a step's row, which is that of the kit's regular disclosure header.
const STEP_ROW_H: f32 = 24.0;
const MAX_INLINE_THREAD_CHIPS: usize = 6;
const MAX_THREADS_PER_OVERFLOW_ROW: usize = 3;
const MAX_NAMED_UNREADABLE_CHATS: usize = 3;
/// What `zondad` saves as the error of a turn it did not live to finish.
const INTERRUPTED_TURN_ERROR: &str = "Zonda stopped before this turn finished";

/// Transient open/search state for the chat composer's overlays (popovers, pickers, search).
#[derive(Default)]
pub(crate) struct ChatComposerUiState {
    pub model_picker: ComboboxState,
    pub effort_picker: SelectState,
    pub mode_picker: SelectState,
    pub attach_popover_open: bool,
    pub attach_asset_picker: ComboboxState,
}

impl ChatComposerUiState {
    pub fn has_open_popover(&self) -> bool {
        self.attach_popover_open
            || self.model_picker.is_open()
            || self.effort_picker.is_open()
            || self.mode_picker.is_open()
            || self.attach_asset_picker.is_open()
    }
}

/// Minimal host trait implemented by `ShellState` so the ACP Chat Pane view builders remain
/// cleanly modularized outside `shell.rs`.
///
/// Every method added for the composer controls has a safe default so the host can be wired in a
/// later step without breaking compilation.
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

    /// Direction C [`Kit`] for `rune-kit-core` components in the chat pane.
    fn chat_kit(&self) -> Kit {
        crate::kit::zonda_kit(&self.chat_theme())
    }

    /// Transient composer overlay state, when the host keeps it.
    fn chat_composer_ui(&self) -> Option<&ChatComposerUiState> {
        None
    }

    /// Mutable transient composer overlay state, when the host keeps it.
    fn chat_composer_ui_mut(&mut self) -> Option<&mut ChatComposerUiState> {
        None
    }

    /// Project-owned Smart Media and Copy Doc assets attachable from the composer.
    fn chat_project_attachable_assets(&self) -> Vec<ProjectAttachableAsset> {
        Vec::new()
    }

    /// Stages local files chosen from the file dialog or dropped on the composer.
    fn chat_stage_local_files(&mut self, paths: &[PathBuf]) {
        let _ = paths;
    }

    /// Stages a project Smart Media or Copy Doc asset chosen from the attach popover.
    fn chat_stage_project_asset(&mut self, asset: ProjectAttachableAsset) {
        let _ = asset;
    }

    /// Removes the staged composer attachment at `index`.
    fn chat_remove_staged_attachment(&mut self, index: usize) {
        let _ = index;
    }

    /// Updates the drag-and-drop hover highlight on the composer.
    fn chat_set_drop_hovered(&mut self, hovered: bool) {
        let _ = hovered;
    }

    /// Picks a model value from the active session configuration.
    fn chat_choose_model(&mut self, value: String) {
        let _ = value;
    }

    /// Picks an effort/thought-level value from the active session configuration.
    fn chat_choose_effort(&mut self, value: String) {
        let _ = value;
    }

    /// Picks an ACP mode value from the active session configuration.
    fn chat_choose_mode(&mut self, value: String) {
        let _ = value;
    }

    /// Picks the fallback permission policy used when the agent advertises no modes.
    fn chat_choose_fallback_policy(&mut self, policy: ChatFallbackPermissionPolicy) {
        let _ = policy;
    }

    /// Returns `true` when the viewport Before/After Compare overlay is active for `(thread_id, turn_id)`.
    fn chat_is_comparing_turn(&self, thread_id: &str, turn_id: &str) -> bool {
        let _ = (thread_id, turn_id);
        false
    }

    /// Toggles the viewport Before/After Compare overlay for a mutating turn.
    fn chat_toggle_compare_turn(
        &mut self,
        thread_id: String,
        turn_id: String,
        link: TurnSnapshotLink,
    ) {
        let _ = (thread_id, turn_id, link);
    }

    /// Triggers 1-click atomic undo of a mutating turn back to its pre-turn Time Travel Snapshot.
    fn chat_undo_turn(&mut self, thread_id: String, turn_id: String) {
        let _ = (thread_id, turn_id);
    }
}

/// Renders the full ACP Chat Pane body (active agent & Skill badges, persisted `.zonda/chats/`
/// thread switcher, streaming conversation turns, collapsible tool-call step cards, and inline
/// `render_frame` visual QA thumbnails).
pub(crate) fn view_acp_chat_body<S: ChatHost>(s: &S) -> El {
    let t = s.chat_theme();
    let kit = s.chat_kit();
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

    if !chat.unreadable_chats().is_empty() {
        body = body.child(zonda_callout_banner(
            "chat-unreadable-notice",
            CalloutVariant::Warning,
            unreadable_chats_notice(catalog, chat),
            &kit,
        ));
    }

    if let Some(err) = chat.chat_error() {
        body = body.child(zonda_callout_banner(
            "chat-error-banner",
            CalloutVariant::Danger,
            err,
            &kit,
        ));
    }

    body = body.child(view_messages(s, catalog, t, &kit));
    body
}

fn unreadable_chats_notice(catalog: &I18nCatalog, chat: &ChatPaneState) -> String {
    let count = chat.unreadable_chat_count();
    let named = chat.unreadable_chats().iter().take(MAX_NAMED_UNREADABLE_CHATS);
    let mut names: Vec<&str> = named.map(|chat| chat.id.as_str()).collect();
    if count > names.len() {
        names.push("…");
    }
    let mut args = FluentArgs::new();
    args.set("count", count);
    args.set("names", names.join(", "));
    catalog.lookup_args("chat-unreadable-notice", &args)
}

/// Renders the interactive ACP Chat composer dock: drop target, staged attachment strip,
/// auto-growing text area, utility controls (attach, model, effort, mode) and Send / Cancel.
pub(crate) fn view_acp_chat_composer<S: ChatHost>(s: &S, overlays: &mut Vec<El>) -> El {
    let t = s.chat_theme();
    let kit = s.chat_kit();
    let catalog = s.chat_catalog();
    let chat = s.chat_state();
    let fallback_ui = ChatComposerUiState::default();
    let ui = s.chat_composer_ui().unwrap_or(&fallback_ui);
    let has_project = s.chat_active_project_dir().is_some();
    let is_running = chat.is_turn_running();
    let placeholder = catalog.lookup("chat-composer-placeholder");
    let config = chat.active_session_config();
    let model_option = config.and_then(|cfg| cfg.model_option());
    let effort_option = config.and_then(|cfg| cfg.effort_option());
    let mode_option = config.and_then(|cfg| cfg.mode_option());
    let fallback_policy = chat.active_fallback_policy();

    let action_btn = if is_running {
        let cancel_label = catalog.lookup("chat-cancel");
        let cancel_tooltip = catalog.lookup("chat-cancel-tooltip");
        zonda_button_danger(cancel_label, &kit)
            .help(cancel_tooltip)
            .control_size(ControlSize::Regular)
            .on_press(|s: &mut S, tx: &mut Tx| {
                tx.instant();
                s.chat_cancel_turn();
            })
            .build(&kit)
            .key("chat-cancel-btn")
    } else {
        let send_label = catalog.lookup("chat-send");
        let send_tooltip = catalog.lookup("chat-send-tooltip");
        let can_send = has_project
            && !s.chat_is_submit_pending()
            && chat.can_submit_prompt(&s.chat_input().text);
        if can_send {
            zonda_button_primary(send_label, &kit)
                .help(send_tooltip)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    let can = s.chat_state().can_submit_prompt(&s.chat_input().text);
                    if can {
                        s.chat_submit_prompt();
                    }
                })
                .build(&kit)
                .key("chat-send-btn")
        } else {
            let send_visible = send_label.clone();
            zonda_button_quiet(send_label, &kit)
                .help(send_tooltip)
                .control_size(ControlSize::Regular)
                .disabled(true)
                .label_with(move |font, _ink| {
                    text(send_visible)
                        .min_w(0.0)
                        .truncate()
                        .font(font)
                        .color(t.text_muted)
                })
                .build(&kit)
                .key("chat-send-btn")
        }
    };

    let attach_label = catalog.lookup("chat-attach-button");
    let attach_label_for_btn = attach_label.clone();
    let attach_tooltip = catalog.lookup("chat-attach-tooltip");
    let attach_btn = zonda_button_quiet(attach_label, &kit)
        .help(attach_tooltip)
        .control_size(ControlSize::Regular)
        .label_with(move |font, ink| {
            text(attach_label_for_btn)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(ink)
        })
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            if let Some(ui) = s.chat_composer_ui_mut() {
                ui.attach_popover_open = !ui.attach_popover_open;
                if ui.attach_popover_open {
                    ui.model_picker.close();
                    ui.effort_picker.close();
                    ui.mode_picker.close();
                } else {
                    ui.attach_asset_picker.close();
                }
            }
        })
        .build(&kit)
        .key("chat-attach-btn")
        .shrink()
        .min_w(0.0);

    let mut left_controls = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(4.0)
        .child(attach_btn);

    if let Some(option) = model_option {
        left_controls = left_controls.child(view_model_picker::<S>(&kit, catalog, option));
    }
    if let Some(option) = effort_option {
        left_controls = left_controls.child(view_effort_picker::<S>(&kit, catalog, option));
    }
    left_controls = left_controls.child(view_mode_picker::<S>(
        &kit,
        &t,
        catalog,
        mode_option,
        fallback_policy,
    ));

    let controls = row()
        .key("chat-composer-controls")
        .w_full()
        .min_w(0.0)
        .items_end()
        .gap(6.0)
        .child(left_controls)
        .child(action_btn.shrink_by(0.0));

    let text_area = TextArea::new(s.chat_input())
        .plain()
        .width(None)
        .auto_grow(1, 6)
        .return_inserts_newline(false)
        .label(placeholder.clone())
        .placeholder(placeholder)
        .on_edit(|s: &mut S| s.chat_input_mut())
        .on_submit(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            let can = s.chat_state().can_submit_prompt(&s.chat_input().text);
            if can {
                s.chat_submit_prompt();
            }
        })
        .build(&kit)
        .key("chat-composer-input");

    let input_well = col()
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(4.0)
        .fill(t.bg_input)
        .child(text_area);

    let mut composer = col()
        .key("chat-composer-bar")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .fill(t.bg_surface)
        .px(8.0)
        .py(8.0);
    if let Some(strip) = view_attachment_strip::<S>(s, t, catalog) {
        composer = composer.child(strip);
    }
    composer = composer.child(input_well).child(controls);

    let mut slot = col()
        .key("slot-chat-composer")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .pb(14.0)
        .gap(8.0)
        .accepts_drag(|_: &S, paths: &[PathBuf]| !paths.is_empty())
        .on_drop_files(|s: &mut S, files, tx: &mut Tx| {
            tx.instant();
            s.chat_set_drop_hovered(false);
            s.chat_stage_local_files(files);
        })
        .on_drop_hover_within(|s: &mut S, over, tx: &mut Tx| {
            tx.instant();
            s.chat_set_drop_hovered(over);
        });

    if chat.drop_hovered() {
        let drop_hint = catalog.lookup("chat-attach-drop-hint");
        slot = slot.child(zonda_callout_banner(
            "chat-attach-drop-hint",
            CalloutVariant::Warning,
            drop_hint,
            &kit,
        ));
    }

    // A question from the agent sits on the composer, where it cannot scroll out of view.
    if let Some(prompt) = chat.current_permission() {
        slot = slot.child(view_permission_prompt::<S>(s, prompt, &kit));
    }
    slot = slot.child(composer);

    // Floating pickers and popovers mount at the window root through `overlays`.
    if let Some(option) = model_option
        && ui.model_picker.is_open()
    {
        push_model_picker_overlay::<S>(&kit, catalog, option, overlays);
    }
    if let Some(option) = effort_option
        && ui.effort_picker.is_open()
    {
        push_effort_picker_overlay::<S>(&kit, catalog, option, overlays);
    }
    if ui.mode_picker.is_open() {
        push_mode_picker_overlay::<S>(
            &kit,
            &t,
            catalog,
            mode_option,
            fallback_policy,
            overlays,
        );
    }
    if ui.attach_popover_open {
        let assets = s.chat_project_attachable_assets();
        let body = view_attach_popover_body::<S>(&kit, &t, catalog, ui, &assets);
        Popover::new("chat-attach")
            .anchor_key("chat-attach-btn")
            .label(catalog.lookup("chat-attach-button"))
            .placement(Placement::TopStart)
            .width(320.0)
            .padding(8.0)
            .open(true)
            .on_close(|s: &mut S| close_attach_popover(s))
            .child(body)
            .build_overlay(&kit, overlays);
    }

    slot
}

fn close_attach_popover<S: ChatHost>(s: &mut S) {
    if let Some(ui) = s.chat_composer_ui_mut() {
        ui.attach_popover_open = false;
        ui.attach_asset_picker.close();
        let search = ui.attach_asset_picker.search_mut();
        search.text.clear();
        search.anchor = 0;
        search.focus = 0;
        search.focused = false;
        search.cancel_composition();
        search.break_history_group();
    }
}

fn view_model_picker<S: ChatHost>(
    kit: &Kit,
    catalog: &I18nCatalog,
    option: &ChatSessionConfigOption,
) -> El {
    let label_key = catalog.lookup("chat-model-label");
    let tooltip = catalog.lookup("chat-model-tooltip");
    let current_name = option
        .options
        .iter()
        .find(|choice| choice.value == option.current_value)
        .map(|choice| choice.name.clone())
        .unwrap_or_else(|| option.current_value.clone());
    let display = format!("{label_key}: {current_name}");
    let display_for_label = display.clone();
    zonda_button_quiet(display, kit)
        .help(tooltip)
        .control_size(ControlSize::Regular)
        .label_with(move |font, ink| {
            text(display_for_label)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(ink)
        })
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            close_attach_popover(s);
            if let Some(ui) = s.chat_composer_ui_mut() {
                let _ = ui.model_picker.step(ComboboxEvent::Toggle { current: None });
                ui.effort_picker.close();
                ui.mode_picker.close();
            }
        })
        .build(kit)
        .key("chat-model-picker-btn")
        .shrink()
        .min_w(0.0)
}

fn push_model_picker_overlay<S: ChatHost>(
    kit: &Kit,
    catalog: &I18nCatalog,
    option: &ChatSessionConfigOption,
    overlays: &mut Vec<El>,
) {
    let label = catalog.lookup("chat-model-label");
    let items: Vec<PopupItem> = option
        .options
        .iter()
        .map(|choice| {
            let mut item = PopupItem::new(choice.value.clone(), choice.name.clone())
                .selected(choice.value == option.current_value);
            if let Some(description) = choice.description.as_deref() {
                item = item.description(description);
            }
            item
        })
        .collect();
    PopupList::<S>::new("chat-model", "chat-model-picker-btn")
        .placement(Placement::TopStart)
        .label(label)
        .width(260.0)
        .max_height(260.0)
        .items(items)
        .on_choose(|s: &mut S, value: &str, tx: &mut Tx| {
            tx.instant();
            if let Some(ui) = s.chat_composer_ui_mut() {
                ui.model_picker.close();
                ui.effort_picker.close();
            }
            s.chat_choose_model(value.to_string());
        })
        .on_close(|s: &mut S| {
            if let Some(ui) = s.chat_composer_ui_mut() {
                ui.model_picker.close();
            }
        })
        .build(kit, overlays);
}

fn view_effort_picker<S: ChatHost>(
    kit: &Kit,
    catalog: &I18nCatalog,
    option: &ChatSessionConfigOption,
) -> El {
    let label_key = catalog.lookup("chat-effort-label");
    let tooltip = catalog.lookup("chat-effort-tooltip");
    let current_name = option
        .options
        .iter()
        .find(|choice| choice.value == option.current_value)
        .map(|choice| choice.name.clone())
        .unwrap_or_else(|| option.current_value.clone());
    let display = format!("{label_key}: {current_name}");
    let display_for_label = display.clone();
    zonda_button_quiet(display, kit)
        .help(tooltip)
        .control_size(ControlSize::Regular)
        .label_with(move |font, ink| {
            text(display_for_label)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(ink)
        })
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            close_attach_popover(s);
            if let Some(ui) = s.chat_composer_ui_mut() {
                ui.effort_picker.toggle();
                ui.model_picker.close();
                ui.mode_picker.close();
            }
        })
        .build(kit)
        .key("chat-effort-picker-btn")
        .shrink()
        .min_w(0.0)
}

fn push_effort_picker_overlay<S: ChatHost>(
    kit: &Kit,
    catalog: &I18nCatalog,
    option: &ChatSessionConfigOption,
    overlays: &mut Vec<El>,
) {
    let label = catalog.lookup("chat-effort-label");
    let items: Vec<PopupItem> = option
        .options
        .iter()
        .map(|choice| {
            let mut item = PopupItem::new(choice.value.clone(), choice.name.clone())
                .selected(choice.value == option.current_value);
            if let Some(description) = choice.description.as_deref() {
                item = item.description(description);
            }
            item
        })
        .collect();
    PopupList::<S>::new("chat-effort", "chat-effort-picker-btn")
        .placement(Placement::TopStart)
        .label(label)
        .width(240.0)
        .max_height(260.0)
        .items(items)
        .on_choose(|s: &mut S, value: &str, tx: &mut Tx| {
            tx.instant();
            if let Some(ui) = s.chat_composer_ui_mut() {
                ui.effort_picker.close();
            }
            s.chat_choose_effort(value.to_string());
        })
        .on_close(|s: &mut S| {
            if let Some(ui) = s.chat_composer_ui_mut() {
                ui.effort_picker.close();
            }
        })
        .build(kit, overlays);
}

fn is_elevated_autonomy_mode(value: &str, name: &str) -> bool {
    let value = value.to_lowercase();
    let name = name.to_lowercase();
    ["auto", "bypass", "yolo", "full", "trust"]
        .iter()
        .any(|needle| value.contains(needle) || name.contains(needle))
}

fn view_mode_picker<S: ChatHost>(
    kit: &Kit,
    t: &DirectionCTheme,
    catalog: &I18nCatalog,
    mode_option: Option<&ChatSessionConfigOption>,
    fallback_policy: ChatFallbackPermissionPolicy,
) -> El {
    let label_key = catalog.lookup("chat-mode-label");
    let tooltip = catalog.lookup("chat-mode-tooltip");
    let (current_name, elevated) = match mode_option {
        Some(option) => {
            let current_choice = option
                .options
                .iter()
                .find(|choice| choice.value == option.current_value);
            let name = current_choice
                .map(|choice| choice.name.clone())
                .unwrap_or_else(|| option.current_value.clone());
            let elevated = current_choice.is_some_and(|choice| {
                is_elevated_autonomy_mode(&choice.value, &choice.name)
            }) || is_elevated_autonomy_mode(&option.current_value, &name);
            (name, elevated)
        }
        None => (
            catalog.lookup(match fallback_policy {
                ChatFallbackPermissionPolicy::Ask => "chat-mode-fallback-ask",
                ChatFallbackPermissionPolicy::AutoApprove => "chat-mode-fallback-auto-approve",
            }),
            fallback_policy == ChatFallbackPermissionPolicy::AutoApprove,
        ),
    };
    let display = format!("{label_key}: {current_name}");
    let display_for_label = display.clone();
    let accent_amber = t.accent_amber;
    let text_secondary = t.text_secondary;
    zonda_button_quiet(display, kit)
        .help(tooltip)
        .control_size(ControlSize::Regular)
        .label_with(move |font, _ink| {
            text(display_for_label.clone())
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if elevated {
                    accent_amber
                } else {
                    text_secondary
                })
        })
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            close_attach_popover(s);
            if let Some(ui) = s.chat_composer_ui_mut() {
                ui.mode_picker.toggle();
                ui.model_picker.close();
                ui.effort_picker.close();
            }
        })
        .build(kit)
        .key("chat-mode-picker-btn")
        .shrink()
        .min_w(0.0)
}

fn push_mode_picker_overlay<S: ChatHost>(
    kit: &Kit,
    t: &DirectionCTheme,
    catalog: &I18nCatalog,
    mode_option: Option<&ChatSessionConfigOption>,
    fallback_policy: ChatFallbackPermissionPolicy,
    overlays: &mut Vec<El>,
) {
    let label = catalog.lookup("chat-mode-label");
    let has_acp_mode = mode_option.is_some();
    let items: Vec<PopupItem> = match mode_option {
        Some(option) => option
            .options
            .iter()
            .map(|choice| {
                let mut item = PopupItem::new(choice.value.clone(), choice.name.clone())
                    .selected(choice.value == option.current_value);
                if let Some(description) = choice.description.as_deref() {
                    item = item.description(description);
                }
                if is_elevated_autonomy_mode(&choice.value, &choice.name) {
                    let accent_amber = t.accent_amber;
                    let choice_label = choice.name.clone();
                    item = item.label_with(
                        text(choice_label)
                            .font(kit.ty.ui_compact)
                            .color(accent_amber)
                            .truncate(),
                    );
                }
                item
            })
            .collect(),
        None => {
            let ask_label = catalog.lookup("chat-mode-fallback-ask");
            let auto_label = catalog.lookup("chat-mode-fallback-auto-approve");
            let accent_amber = t.accent_amber;
            let auto_label_el = auto_label.clone();
            vec![
                PopupItem::new("ask", ask_label)
                    .selected(fallback_policy == ChatFallbackPermissionPolicy::Ask),
                PopupItem::new("auto_approve", auto_label.clone())
                    .selected(fallback_policy == ChatFallbackPermissionPolicy::AutoApprove)
                    .label_with(
                        text(auto_label_el)
                            .font(kit.ty.ui_compact)
                            .color(accent_amber)
                            .truncate(),
                    ),
            ]
        }
    };
    PopupList::<S>::new("chat-mode", "chat-mode-picker-btn")
        .placement(Placement::TopStart)
        .label(label)
        .width(240.0)
        .max_height(260.0)
        .items(items)
        .on_choose(move |s: &mut S, value: &str, tx: &mut Tx| {
            tx.instant();
            if let Some(ui) = s.chat_composer_ui_mut() {
                ui.mode_picker.close();
            }
            if has_acp_mode {
                s.chat_choose_mode(value.to_string());
            } else {
                let policy = if value == "auto_approve" {
                    ChatFallbackPermissionPolicy::AutoApprove
                } else {
                    ChatFallbackPermissionPolicy::Ask
                };
                s.chat_choose_fallback_policy(policy);
            }
        })
        .on_close(|s: &mut S| {
            if let Some(ui) = s.chat_composer_ui_mut() {
                ui.mode_picker.close();
            }
        })
        .build(kit, overlays);
}

fn view_attach_popover_body<S: ChatHost>(
    kit: &Kit,
    t: &DirectionCTheme,
    catalog: &I18nCatalog,
    ui: &ChatComposerUiState,
    assets: &[ProjectAttachableAsset],
) -> El {
    let browse_label = catalog.lookup("chat-attach-browse");
    let browse_click_title = browse_label.clone();
    let browse_btn = zonda_button_secondary(browse_label, kit)
        .control_size(ControlSize::Regular)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.instant();
            close_attach_popover(s);
            let options = FileDialogOptions {
                title: browse_click_title.clone(),
                ..Default::default()
            };
            tx.open_files(options, |s: &mut S, result, _| {
                if let Ok(Some(paths)) = result {
                    s.chat_stage_local_files(&paths);
                }
            });
        })
        .build(kit)
        .key("chat-attach-browse-btn");

    let search_placeholder = catalog.lookup("chat-attach-search-placeholder");
    let search = TextInput::new(ui.attach_asset_picker.search())
        .plain()
        .width(None)
        .placeholder(search_placeholder.clone())
        .label(search_placeholder)
        .on_edit_opt(|s: &mut S| {
            s.chat_composer_ui_mut()
                .map(|ui| ui.attach_asset_picker.search_mut())
        })
        .build(kit)
        .key("chat-attach-asset-picker");
    let search_well = col()
        .w_full()
        .min_w(0.0)
        .fill(t.bg_input)
        .px(4.0)
        .py(2.0)
        .child(search);

    let query = ui.attach_asset_picker.search().text.trim().to_lowercase();
    let matches_query = |haystacks: &[&str]| {
        query.is_empty()
            || haystacks
                .iter()
                .any(|value| value.to_lowercase().contains(&query))
    };

    let mut media_rows: Vec<El> = Vec::new();
    let mut doc_rows: Vec<El> = Vec::new();
    let mut seen_media: HashSet<String> = HashSet::new();
    let mut seen_docs: HashSet<String> = HashSet::new();
    for asset in assets {
        match asset {
            ProjectAttachableAsset::SmartMedia {
                asset_id,
                name,
                kind_label,
            } => {
                if !matches_query(&[asset_id.as_str(), name.as_str(), kind_label.as_str()])
                    || !seen_media.insert(asset_id.clone())
                {
                    continue;
                }
                let asset_for_click = asset.clone();
                let row = ListRow::new(name.clone())
                    .key(format!("chat-attach-smart-media-{asset_id}"))
                    .description(kind_label.clone())
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        tx.instant();
                        close_attach_popover(s);
                        s.chat_stage_project_asset(asset_for_click.clone());
                    })
                    .build(kit);
                media_rows.push(row);
            }
            ProjectAttachableAsset::CopyDoc {
                doc_id,
                title,
                path,
            } => {
                if !matches_query(&[doc_id.as_str(), title.as_str(), path.as_str()])
                    || !seen_docs.insert(doc_id.clone())
                {
                    continue;
                }
                let asset_for_click = asset.clone();
                let display_name = if title.trim().is_empty() {
                    path.clone()
                } else {
                    title.clone()
                };
                let row = ListRow::new(display_name)
                    .key(format!("chat-attach-copy-doc-{doc_id}"))
                    .description(path.clone())
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        tx.instant();
                        close_attach_popover(s);
                        s.chat_stage_project_asset(asset_for_click.clone());
                    })
                    .build(kit);
                doc_rows.push(row);
            }
        }
    }

    let mut rows = col().w_full().min_w(0.0).gap(4.0);
    if media_rows.is_empty() && doc_rows.is_empty() {
        rows = rows.child(
            text(catalog.lookup("chat-attach-empty-project"))
                .key("chat-attach-empty-project")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_muted),
        );
    } else {
        if !media_rows.is_empty() {
            rows = rows
                .child(
                    text(catalog.lookup("chat-attach-project-media"))
                        .key("chat-attach-media-heading")
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 600.0))
                        .color(t.text_muted),
                )
                .children(media_rows);
        }
        if !doc_rows.is_empty() {
            rows = rows
                .child(
                    text(catalog.lookup("chat-attach-project-docs"))
                        .key("chat-attach-docs-heading")
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 600.0))
                        .color(t.text_muted),
                )
                .children(doc_rows);
        }
    }
    let rows = rows
        .key("chat-attach-asset-list")
        .max_h(220.0)
        .scroll(ScrollSpec::default())
        .scroll_bar_styled(zonda_scroll_bar_style(kit, t));

    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(browse_btn)
        .child(search_well)
        .child(rows)
}

fn staged_attachment_kind_label(
    catalog: &I18nCatalog,
    attachment: &StagedChatAttachment,
) -> String {
    match attachment {
        StagedChatAttachment::LocalFile { path, .. } => path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_uppercase())
            .unwrap_or_default(),
        StagedChatAttachment::ProjectSmartMedia { kind_label, .. } => kind_label.clone(),
        StagedChatAttachment::ProjectCopyDoc { .. } => {
            catalog.lookup("chat-attach-chip-copy-doc")
        }
    }
}

fn view_attachment_strip<S: ChatHost>(
    s: &S,
    t: DirectionCTheme,
    catalog: &I18nCatalog,
) -> Option<El> {
    let attachments = s.chat_state().staged_attachments();
    if attachments.is_empty() {
        return None;
    }
    let remove_label = catalog.lookup("chat-attach-remove-tooltip");
    let mut strip = col()
        .key("chat-attachment-strip")
        .w_full()
        .min_w(0.0)
        .gap(4.0);
    for (row_idx, chunk) in attachments.chunks(2).enumerate() {
        let mut chip_row = row()
            .key(format!("chat-attachment-row-{row_idx}"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(6.0);
        for (offset, attachment) in chunk.iter().enumerate() {
            let idx = row_idx.saturating_mul(2).saturating_add(offset);
            let name = attachment.display_name().to_string();
            let kind = staged_attachment_kind_label(catalog, attachment);
            let remove_btn = el()
                .key(format!("chat-attachment-remove-{idx}"))
                .role("button")
                .label(remove_label.clone())
                .help(remove_label.clone())
                .focusable(true)
                .size(24.0, 24.0)
                .hover_fill(t.bg_surface_hover)
                .center()
                .motion(Spring::NONE)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    s.chat_remove_staged_attachment(idx);
                })
                .child(
                    text("×")
                        .font(DirectionCTheme::sans(12.0, 600.0))
                        .color(t.text_secondary),
                );
            let mut chip = row()
                .key(format!("chat-attachment-chip-{idx}"))
                .min_h(24.0)
                .px(6.0)
                .gap(4.0)
                .min_w(0.0)
                .max_w(190.0)
                .items_center()
                .child(
                    text(name)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 500.0))
                        .color(t.text_secondary),
                );
            if !kind.is_empty() {
                chip = chip.child(
                    text(kind)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 400.0))
                        .color(t.text_muted),
                );
            }
            chip = chip.child(remove_btn);
            chip_row = chip_row.child(chip);
        }
        strip = strip.child(chip_row);
    }
    Some(strip)
}

/// Renders a pane-level permission banner when a permission request would otherwise be hidden
/// (because the user is viewing another Chat pane tab or a different thread).
pub fn view_global_permission_banner<S: ChatHost>(
    s: &S,
    on_chat_tab: bool,
    on_jump_to_chat: fn(&mut S),
) -> Option<El> {
    let chat = s.chat_state();
    let kit = s.chat_kit();
    let t = s.chat_theme();
    let catalog = s.chat_catalog();

    if !on_chat_tab && let Some(prompt) = chat.current_permission() {
        return Some(
            el().key("chat-global-permission-banner")
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(8.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
                .child(view_permission_prompt(s, prompt, &kit)),
        );
    }

    let pending = chat.next_pending_permission()?;
    let active_thread_id = chat.active_thread().map(|thread| thread.id.as_str());
    if on_chat_tab && active_thread_id == Some(pending.thread_id.as_str()) {
        // Already rendered inside the active Chat composer.
        return None;
    }

    let target_thread_id = pending.thread_id.clone();
    let heading = catalog.lookup("chat-permission-other-thread");
    let action = pending
        .request
        .title
        .clone()
        .unwrap_or_else(|| catalog.lookup("chat-permission-unnamed-action"));
    let review_label = catalog.lookup("chat-permission-review-button");
    let jump_btn = zonda_button_primary(review_label, &kit)
        .control_size(ControlSize::Regular)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.instant();
            on_jump_to_chat(s);
            s.chat_select_thread(target_thread_id.clone());
        })
        .build(&kit)
        .key("chat-permission-review-btn");

    Some(
        el().key("chat-global-permission-banner")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(8.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
            .child(
                zonda_callout_banner(
                    "chat-permission-other-thread-banner",
                    CalloutVariant::Warning,
                    heading,
                    &kit,
                )
                .child(zonda_selectable(
                    text(action)
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(12.0, 400.0).lh(17.0))
                        .color(t.text_primary),
                    &kit,
                ))
                .child(row().w_full().min_w(0.0).child(jump_btn)),
            ),
    )
}

/// The agent's question: what it wants to do, and one button per answer it offered, in the
/// agent's order. Nothing happens until one is pressed.
fn view_permission_prompt<S: ChatHost>(
    s: &S,
    prompt: &ChatPermissionPrompt,
    kit: &Kit,
) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let request = &prompt.request;

    let mut args = FluentArgs::new();
    args.set(
        "agent",
        catalog.lookup(s.chat_state().active_profile().label_key()),
    );
    let question = catalog.lookup_args("chat-permission-question", &args);
    let prompt_label = question.clone();
    let action = request
        .title
        .clone()
        .unwrap_or_else(|| catalog.lookup("chat-permission-unnamed-action"));

    let primary_index = request.primary_option_index();
    let mut options = row()
        .key("chat-permission-options")
        .w_full()
        .min_w(0.0)
        .flex_wrap()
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
        let button = if is_primary {
            zonda_button_primary(label, kit)
        } else {
            zonda_button_secondary(label, kit)
        };
        let button = button
            .help(tooltip)
            .control_size(ControlSize::Regular)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                tx.instant();
                s.chat_answer_permission(index);
            })
            .build(kit)
            .key(format!("chat-permission-option-{index}"));
        options = options.child(button);
    }

    col()
        .key("chat-permission-prompt")
        .label(prompt_label)
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            zonda_callout_banner(
                "chat-permission-question",
                CalloutVariant::Warning,
                question,
                kit,
            )
            .child(zonda_selectable(
                text(action)
                    .key("chat-permission-action")
                    .w_full()
                    .min_w(0.0)
                    .wrap()
                    .font(DirectionCTheme::sans(12.0, 400.0).lh(17.0))
                    .color(t.text_primary),
                kit,
            ))
            .child(options),
        )
}

/// Two quiet lines above the conversation: which agent answers (the one real choice here), and
/// which Skills it carries. Skills are managed in the sidebar, so here they are only named.
fn view_context_bar<S: ChatHost>(s: &S) -> El {
    /// Shared label gutter so the agent and skills lines align.
    const CONTEXT_LABEL_W: f32 = 72.0;
    let t = s.chat_theme();
    let kit = s.chat_kit();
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
            skill_row = skill_row.child(zonda_selectable(
                text(skill.name.clone())
                    .key(format!("chat-skill-badge-{safe_id}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.5, 400.0))
                    .color(t.text_secondary),
                &kit,
            ));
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
            &kit,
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
    kit: &Kit,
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
        .child(zonda_selectable(
            text(catalog.lookup_args(sentence_key, &args))
                .key("chat-agent-problem-text")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_secondary),
            kit,
        ));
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
    let kit = s.chat_kit();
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
                let has_pending_perm = chat.thread_has_pending_permission(&summary.id);
                chips = chips.child(view_thread_chip::<S>(
                    t,
                    active_id,
                    &untitled,
                    summary,
                    safe_id,
                    has_pending_perm,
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
                let has_pending_perm = chat.thread_has_pending_permission(&summary.id);
                chip_row = chip_row.child(view_thread_chip::<S>(
                    t,
                    active_id,
                    &untitled,
                    summary,
                    safe_id,
                    has_pending_perm,
                ));
            }
            chips_scroll = chips_scroll.child(chip_row);
        }
        chips_scroll.scroll_bar_styled(zonda_scroll_bar_style(&kit, &t))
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
    has_pending_permission: bool,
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
                    if is_selected || has_pending_permission {
                        600.0
                    } else {
                        500.0
                    },
                ))
                .color(if is_selected || has_pending_permission {
                    t.accent_amber
                } else {
                    t.text_secondary
                }),
        )
}

fn view_messages<S: ChatHost>(
    s: &S,
    catalog: &I18nCatalog,
    t: DirectionCTheme,
    kit: &Kit,
) -> El {
    let chat = s.chat_state();
    let mut list = col()
        .key("chat-thread-messages")
        .w_full()
        .min_w(0.0)
        .gap(14.0);

    let Some(thread) = chat.active_thread() else {
        return list.child(view_empty_thread_card(catalog, t, kit));
    };

    if thread.turns.is_empty() {
        return list.child(view_empty_thread_card(catalog, t, kit));
    }

    let step_keys = compute_unique_step_keys(&thread.turns);
    for (turn_idx, turn) in thread.turns.iter().enumerate() {
        let turn_step_keys = step_keys
            .get(turn_idx)
            .map(Vec::as_slice)
            .unwrap_or_default();
        list = list.child(view_turn(s, kit, turn_idx, turn, turn_step_keys));
    }
    list
}

fn view_empty_thread_card(catalog: &I18nCatalog, t: DirectionCTheme, kit: &Kit) -> El {
    let hint = catalog.lookup("chat-empty-thread");
    zonda_selectable(
        text(hint)
            .key("chat-thread-empty")
            .w_full()
            .min_w(0.0)
            .wrap()
            .font(DirectionCTheme::sans(12.5, 400.0).lh(18.0))
            .color(t.text_muted),
        kit,
    )
}

/// One conversation turn, read top to bottom: the person's prompt, then the agent's text and
/// tool-call steps in the order they happened, with the turn's status beside the speaker label.
fn view_turn<S: ChatHost>(
    s: &S,
    kit: &Kit,
    turn_idx: usize,
    turn: &ChatTurn,
    step_keys: &[StepRenderKeys],
) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let you_label = catalog.lookup("chat-turn-you-label");
    let assistant_label = catalog.lookup("chat-turn-assistant-label");
    let (status_key, status_fg) = match (turn.status, turn.stop_reason) {
        (ChatTurnStatus::Completed, Some(ChatStopReason::MaxTokens)) => {
            ("chat-turn-status-max-tokens", t.text_secondary)
        }
        (ChatTurnStatus::Completed, Some(ChatStopReason::Refusal)) => {
            ("chat-turn-status-refusal", t.text_secondary)
        }
        _ => (turn.status.label_key(), turn_status_color(turn.status, t)),
    };
    let status_label = catalog.lookup(status_key);

    let mut prompt_col = col()
        .key(format!("chat-turn-prompt-{turn_idx}"))
        .clip_y()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(you_label)
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.accent_blush),
        )
        .child(zonda_selectable(
            text(turn.prompt.clone())
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(12.5, 400.0).lh(18.0))
                .color(t.text_primary),
            kit,
        ));
    if !turn.attachments.is_empty() {
        let attachment_names = turn
            .attachments
            .iter()
            .map(|attachment| attachment.name.as_str())
            .collect::<Vec<_>>()
            .join(" · ");
        prompt_col = prompt_col.child(zonda_selectable(
            text(single_line(&attachment_names))
                .key(format!("chat-turn-attachments-{turn_idx}"))
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 400.0))
                .color(t.text_muted),
            kit,
        ));
    }
    let prompt_header = row()
        .key(format!("chat-turn-header-{turn_idx}"))
        .w_full()
        .min_w(0.0)
        .child(prompt_col);

    let mut turn_col = col()
        .key(format!("chat-turn-{turn_idx}"))
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .selection_group(true)
        .child(prompt_header);

    // The status word sits beside the speaker label, so a reply with no text yet needs no body.
    let reply_header = col()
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

    // Steps with no text between them share one block; the first text goes under the speaker
    // label. Until there is any, the label closes the turn.
    let mut reply = Some(reply_header);
    let items = turn.ordered_items();
    let blocks = items.chunk_by(|a, b| {
        matches!((a, b), (ChatTurnItem::Step(_), ChatTurnItem::Step(_)))
    });
    for (block_idx, block) in blocks.enumerate() {
        // Counted from the first block of its kind, so that a turn's keys stay put as it grows.
        let suffix = match block_idx / 2 {
            0 => String::new(),
            nth => format!("-{nth}"),
        };
        if let [ChatTurnItem::Text(segment)] = block {
            let body = Markdown::new((*segment).to_string())
                .selectable(true)
                .wrap_anywhere(true)
                .key(format!("chat-turn-markdown-{turn_idx}{suffix}"))
                .style(zonda_markdown_style(kit, &t))
                .build(kit)
                .w_full()
                .min_w(0.0);
            turn_col = turn_col.child(match reply.take() {
                Some(reply) => reply.child(body),
                None => body,
            });
            continue;
        }
        turn_col = turn_col.child(
            view_step_block(s, kit, turn_idx, turn, block, step_keys)
                .key(format!("chat-turn-steps-{turn_idx}{suffix}")),
        );
    }

    let error = turn.error.as_ref().filter(|e| !e.trim().is_empty()).map(|err| {
        let message = if err == INTERRUPTED_TURN_ERROR {
            s.chat_catalog().lookup("chat-turn-interrupted")
        } else {
            err.clone()
        };
        zonda_selectable(
            text(message)
                .key(format!("chat-turn-error-{turn_idx}"))
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(12.5, 400.0).lh(18.0))
                .color(t.status_error),
            kit,
        )
    });
    let mut out = match reply {
        Some(reply) => turn_col.child(reply.children(error)),
        None => turn_col.children(error),
    };
    if should_show_turn_receipt(turn)
        && let Some(link) = turn.snapshot_link.as_ref()
        && let Some(thread_id) = s.chat_state().active_thread().map(|th| th.id.clone())
    {
        out = out.child(view_turn_receipt(
            s,
            kit,
            turn_idx,
            thread_id,
            turn,
            link,
        ));
    }
    out
}

/// Consecutive tool-call steps under their count, each followed by its `render_frame` previews.
fn view_step_block<S: ChatHost>(
    s: &S,
    kit: &Kit,
    turn_idx: usize,
    turn: &ChatTurn,
    block: &[ChatTurnItem<'_>],
    step_keys: &[StepRenderKeys],
) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let mut count_args = FluentArgs::new();
    count_args.set("count", block.len() as i64);
    let step_count_label = catalog.lookup_args("chat-step-count", &count_args);

    let mut steps_col = col().w_full().min_w(0.0).child(
        text(step_count_label)
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .pb(2.0)
            .truncate()
            .font(DirectionCTheme::sans(11.0, 600.0))
            .color(t.text_muted),
    );

    let mut follows_preview = false;
    for item in block {
        let ChatTurnItem::Step(step_idx) = *item else {
            continue;
        };
        let Some(step) = turn.steps.get(step_idx) else {
            continue;
        };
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
        if follows_preview {
            steps_col = steps_col.child(el().h(8.0).a11y_hidden());
        }
        steps_col = steps_col.child(view_step_card(s, kit, step, keys));

        let previews = step
            .raw_output
            .as_ref()
            .map(extract_render_frame_previews)
            .unwrap_or_default();
        follows_preview = !previews.is_empty();
        for (preview_idx, preview) in previews.iter().enumerate() {
            steps_col = steps_col.child(
                view_preview_card(s, kit, &keys.element_key, preview_idx, preview).pt(8.0),
            );
        }
    }
    steps_col
}

/// Longest text shown on a one-line row, in bytes: more than the widest pane has room for.
const MAX_SINGLE_LINE_BYTES: usize = 1_024;

/// `value` on one line, for text from outside. Agents title a step with the whole command it
/// runs, line breaks included, and truncated text still draws every line a break starts, over
/// the rows below.
fn single_line(value: &str) -> String {
    let mut line = String::new();
    for word in value.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        let room = MAX_SINGLE_LINE_BYTES.saturating_sub(line.len());
        if word.len() > room {
            line.push_str(word.get(..word.floor_char_boundary(room)).unwrap_or_default());
            line.push('…');
            break;
        }
        line.push_str(word);
    }
    line
}

/// Compact Turn Receipt strip under a mutating AI turn showing `Rev A → B`, a localized summary
/// of changed items, a **Compare (Before / After)** toggle, and 1-click **Undo turn**.
fn view_turn_receipt<S: ChatHost>(
    s: &S,
    kit: &Kit,
    turn_idx: usize,
    thread_id: String,
    turn: &ChatTurn,
    link: &TurnSnapshotLink,
) -> El {
    let t = s.chat_theme();
    let catalog = s.chat_catalog();
    let is_comparing = s.chat_is_comparing_turn(&thread_id, &turn.turn_id);
    let receipt = build_turn_receipt_view(catalog, link, turn.diff_summary.as_ref(), is_comparing);

    let thread_for_compare = thread_id.clone();
    let turn_for_compare = turn.turn_id.clone();
    let link_for_compare = link.clone();
    let compare_btn = if is_comparing {
        zonda_button_toggle_selected(receipt.compare_label, kit)
    } else {
        zonda_button_secondary(receipt.compare_label, kit)
    }
    .help(receipt.compare_tooltip)
    .control_size(ControlSize::Small)
    .on_press(move |s: &mut S, tx: &mut Tx| {
        tx.instant();
        s.chat_toggle_compare_turn(
            thread_for_compare.clone(),
            turn_for_compare.clone(),
            link_for_compare.clone(),
        );
    })
    .build(kit)
    .key(format!("chat-turn-compare-btn-{turn_idx}"));

    let thread_for_undo = thread_id;
    let turn_for_undo = turn.turn_id.clone();
    let undo_btn = zonda_button_quiet(receipt.undo_label, kit)
        .help(receipt.undo_tooltip)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.chat_undo_turn(thread_for_undo.clone(), turn_for_undo.clone());
        })
        .build(kit)
        .key(format!("chat-turn-undo-btn-{turn_idx}"));

    let meta_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(
            text(receipt.revision_label)
                .key(format!("chat-turn-receipt-rev-{turn_idx}"))
                .shrink_by(0.0)
                .font(DirectionCTheme::mono_tabular(11.0, 600.0))
                .color(t.text_secondary),
        )
        .child(
            text(receipt.summary_text)
                .key(format!("chat-turn-receipt-summary-{turn_idx}"))
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 400.0))
                .color(t.text_secondary),
        );

    let actions_row = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .child(compare_btn)
        .child(undo_btn);

    col()
        .key(format!("chat-turn-receipt-{turn_idx}"))
        .w_full()
        .min_w(0.0)
        .pt(8.0)
        .gap(6.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .child(meta_row)
        .child(actions_row)
}

/// One tool-call step as a disclosure card: status word, title, expand control. Expanding it
/// shows the step's input and output in a well, since that is preformatted text.
fn view_step_card<S: ChatHost>(
    s: &S,
    kit: &Kit,
    step: &ChatToolCallRecord,
    keys: &StepRenderKeys,
) -> El {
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
    let click_key = keys.expand_key.clone();
    let title = single_line(&step.title);
    let accessible_title = format!("{title} · {toggle_action}");

    let header_row = row()
        .key(format!("chat-step-toggle-{safe_id}"))
        .w_full()
        // Marks stacked on a letter reach past the line's box. Clipped here rather than on the
        // card, whose focus ring is drawn outside it.
        .h(STEP_ROW_H)
        .clip_y()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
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
                    text(title)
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

    let mut collapsible = Collapsible::new(accessible_title, is_expanded)
        .control_size(ControlSize::Regular)
        // Lets the title shrink to the pane, so a long one truncates before the expand control.
        .grow_header()
        .title_with(move |_, _| header_row)
        .on_toggle_tx(move |s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.chat_toggle_step(click_key.clone());
        });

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
            .gap(4.0)
            .selection_group(true);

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
                .child(zonda_selectable(
                    text(formatted)
                        .key(format!("chat-step-input-{safe_id}"))
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::mono_tabular(9.5, 400.0).lh(13.0))
                        .color(t.text_secondary),
                    kit,
                ));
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
                .child(zonda_selectable(
                    text(formatted)
                        .key(format!("chat-step-output-{safe_id}"))
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::mono_tabular(9.5, 400.0).lh(13.0))
                        .color(t.text_secondary),
                    kit,
                ));
        }

        details = details.scroll_bar_styled(zonda_scroll_bar_style(kit, &t));
        collapsible = collapsible.child(details);
    }

    collapsible
        .build(kit)
        .key(format!("chat-step-card-{safe_id}"))
}

/// A `render_frame` preview: the thumbnail in a media well, with its caption as plain text
/// beside it. Indented to line up with the step rows it came from.
fn view_preview_card<S: ChatHost>(
    s: &S,
    kit: &Kit,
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
            .size(PREVIEW_THUMB_W, PREVIEW_THUMB_H)
            .fill(t.status_error_soft)
            .center()
            .child(zonda_selectable(
                text(unavailable)
                    .px(6.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.5, 500.0))
                    .color(t.text_primary),
                kit,
            ))
    } else {
        let loading = catalog.lookup("chat-preview-loading");
        el().key(format!("chat-preview-loading-{safe_step_id}-{preview_idx}"))
            .size(PREVIEW_THUMB_W, PREVIEW_THUMB_H)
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
        .clip_y()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .selection_group(true)
        .child(
            text(heading)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        );

    if let Some(deliv_id) = preview.deliverable_id.as_deref() {
        meta_col = meta_col.child(zonda_selectable(
            text(single_line(deliv_id))
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(11.0, 400.0))
                .color(t.text_secondary),
            kit,
        ));
    }

    if let Some(dims) = dims_text {
        meta_col = meta_col.child(zonda_selectable(
            text(dims)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                .color(t.text_muted),
            kit,
        ));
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
    use crate::chat::{ChatListing, UnreadableChat};

    /// The daemon writes this text into chat files, and nothing else ties the two together.
    #[test]
    fn the_daemon_ends_abandoned_turns_with_the_error_that_is_translated_here() {
        let daemon = include_str!("../../zondad/src/live_turn.rs");
        assert!(daemon.contains(&format!("\"{INTERRUPTED_TURN_ERROR}\"")));
    }

    #[test]
    fn the_notice_counts_every_unreadable_chat_and_names_a_few() {
        let unreadable = |id: &str| UnreadableChat {
            id: id.to_string(),
            reason: "broken".to_string(),
        };
        let mut chat = ChatPaneState::new(ChatAgentProfile::Mock);
        let mut notice = |ids: &[&str], more_unreadable| {
            chat.set_listing(ChatListing {
                threads: Vec::new(),
                unreadable: ids.iter().map(|id| unreadable(id)).collect(),
                more_unreadable,
            });
            unreadable_chats_notice(&I18nCatalog::bundled().expect("catalog"), &chat)
        };
        let few = notice(&["a", "b"], 0);
        assert!(few.contains('2') && few.contains("a, b") && !few.contains('…'), "{few}");
        let many = notice(&["a", "b", "c", "d"], 38);
        assert!(many.contains("42") && many.contains("a, b, c, …"), "{many}");
    }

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

    #[test]
    fn outside_text_is_one_bounded_line_however_it_is_broken() {
        assert_eq!(
            single_line(" cat <<'EOF'\r\n## What\u{2028}\thappens\u{85}EOF\n"),
            "cat <<'EOF' ## What happens EOF"
        );
        assert_eq!(single_line(" \n"), "");
        let full = "a".repeat(MAX_SINGLE_LINE_BYTES);
        assert_eq!(single_line(&full), full);
        assert_eq!(single_line(&format!("{full}b")), format!("{full}…"));
        // Cut before a character that does not fit whole.
        let cut = single_line(&"✓".repeat(MAX_SINGLE_LINE_BYTES));
        assert_eq!(cut, format!("{}…", "✓".repeat(MAX_SINGLE_LINE_BYTES / 3)));
        assert!(single_line(&"a ".repeat(MAX_SINGLE_LINE_BYTES)).ends_with('…'));
    }
}

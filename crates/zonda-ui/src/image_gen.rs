use rune::{Color, El, ScrollSpec, Spring, Tx, col, el, row, text};
use rune_kit_core::{Button, CalloutVariant, ControlSize, Kit, ScrollBar, TextInput};
use zonda_proto::{
    ImageGenPlacement, ImageGenRequest, MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES,
    MAX_IMAGE_GEN_PROMPT_BYTES, ProtoError,
};

use crate::daemon::MediaToolSummary;
use crate::i18n::I18nCatalog;
use crate::kit::{
    zonda_button_primary, zonda_button_quiet, zonda_button_secondary, zonda_callout_banner,
    zonda_scroll_bar_style,
};
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

/// Canonical aspect ratio presets offered in the Generate Image drawer.
pub const IMAGE_GEN_ASPECT_RATIOS: [&str; 4] = ["1:1", "4:5", "9:16", "16:9"];

const DRAWER_WIDTH: f32 = 440.0;

/// UI state for the Generate Image (`image_gen`) drawer.
///
/// Closed by default so existing desktop snapshots remain untouched.
#[derive(Debug, Clone)]
pub struct ImageGenDrawerState {
    open: bool,
    tools: Vec<MediaToolSummary>,
    selected_tool_id: Option<String>,
    prompt_input: String,
    negative_prompt_input: String,
    aspect_ratio: String,
    place_on_active_page: bool,
    status_message: Option<String>,
    error_message: Option<String>,
}

impl Default for ImageGenDrawerState {
    fn default() -> Self {
        Self {
            open: false,
            tools: Vec::new(),
            selected_tool_id: None,
            prompt_input: String::new(),
            negative_prompt_input: String::new(),
            aspect_ratio: IMAGE_GEN_ASPECT_RATIOS[0].to_string(),
            place_on_active_page: true,
            status_message: None,
            error_message: None,
        }
    }
}

impl ImageGenDrawerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub const fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn toggle(&mut self) -> bool {
        if self.open {
            self.close();
        } else {
            self.open();
        }
        self.open
    }

    pub fn tools(&self) -> &[MediaToolSummary] {
        &self.tools
    }

    /// Replaces the discovered Media Tools list, filtering strictly to `kind == "image_gen"`
    /// and auto-selecting the first configured tool when no valid selection exists.
    pub fn set_tools(&mut self, tools: Vec<MediaToolSummary>) {
        self.tools = tools
            .into_iter()
            .filter(|t| t.kind == "image_gen")
            .collect();
        let still_valid = self
            .selected_tool_id
            .as_deref()
            .is_some_and(|sel| self.tools.iter().any(|t| t.id == sel));
        if !still_valid {
            self.selected_tool_id = self.tools.first().map(|t| t.id.clone());
        }
    }

    pub fn has_configured_tools(&self) -> bool {
        !self.tools.is_empty()
    }

    pub fn selected_tool_id(&self) -> Option<&str> {
        self.selected_tool_id.as_deref()
    }

    pub fn select_tool(&mut self, tool_id: String) {
        if self.tools.iter().any(|t| t.id == tool_id) {
            self.selected_tool_id = Some(tool_id);
        }
    }

    pub fn prompt_input(&self) -> &str {
        &self.prompt_input
    }

    pub fn set_prompt_input(&mut self, prompt: String) {
        self.prompt_input = prompt;
    }

    pub fn negative_prompt_input(&self) -> &str {
        &self.negative_prompt_input
    }

    pub fn set_negative_prompt_input(&mut self, negative_prompt: String) {
        self.negative_prompt_input = negative_prompt;
    }

    pub fn aspect_ratio(&self) -> &str {
        &self.aspect_ratio
    }

    pub fn set_aspect_ratio(&mut self, aspect_ratio: String) {
        self.aspect_ratio = aspect_ratio;
    }

    pub const fn place_on_active_page(&self) -> bool {
        self.place_on_active_page
    }

    pub fn set_place_on_active_page(&mut self, place: bool) {
        self.place_on_active_page = place;
    }

    pub fn status_message(&self) -> Option<&str> {
        self.status_message.as_deref()
    }

    pub fn set_status_message(&mut self, message: Option<String>) {
        self.status_message = message;
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub fn set_error_message(&mut self, message: Option<String>) {
        self.error_message = message;
    }

    /// Clears project-scoped tools, prompt drafts, and transient banners when switching Projects
    /// or disconnecting from `zondad`.
    pub fn clear_for_project_switch(&mut self) {
        self.tools.clear();
        self.selected_tool_id = None;
        self.prompt_input.clear();
        self.negative_prompt_input.clear();
        self.status_message = None;
        self.error_message = None;
    }

    /// Validates the current drawer state and builds a typed [`ImageGenRequest`], returning a
    /// Fluent `.ftl` error key if no tool is configured or any field fails validation.
    pub fn build_request(
        &self,
        active_placement: Option<ImageGenPlacement>,
    ) -> Result<ImageGenRequest, &'static str> {
        let Some(tool_id) = self.selected_tool_id.clone() else {
            return Err("image-gen-err-no-tool");
        };
        if !self.has_configured_tools() {
            return Err("image-gen-err-no-tool");
        }

        let trimmed_prompt = self.prompt_input.trim();
        if trimmed_prompt.is_empty() {
            return Err("image-gen-err-empty-prompt");
        }
        if trimmed_prompt.len() > MAX_IMAGE_GEN_PROMPT_BYTES {
            return Err("image-gen-err-prompt-too-long");
        }

        let neg_trimmed = self.negative_prompt_input.trim();
        if neg_trimmed.len() > MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES {
            return Err("image-gen-err-negative-prompt-too-long");
        }
        let negative_prompt = if neg_trimmed.is_empty() {
            None
        } else {
            Some(neg_trimmed.to_string())
        };

        let ratio_trimmed = self.aspect_ratio.trim();
        let aspect_ratio = if ratio_trimmed.is_empty() {
            None
        } else {
            Some(ratio_trimmed.to_string())
        };

        let placement = if self.place_on_active_page {
            active_placement
        } else {
            None
        };

        let req = ImageGenRequest {
            tool_id: Some(tool_id),
            prompt: trimmed_prompt.to_string(),
            negative_prompt,
            width: None,
            height: None,
            aspect_ratio,
            seed: None,
            reference_asset_ids: Vec::new(),
            placement,
        };
        req.validate().map_err(|err| match err {
            ProtoError::InvalidField {
                field: "image_gen.prompt",
                ..
            } if trimmed_prompt.len() > MAX_IMAGE_GEN_PROMPT_BYTES => {
                "image-gen-err-prompt-too-long"
            }
            ProtoError::InvalidField {
                field: "image_gen.negative_prompt",
                ..
            } if neg_trimmed.len() > MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES => {
                "image-gen-err-negative-prompt-too-long"
            }
            _ => "image-gen-err-invalid-request",
        })?;
        Ok(req)
    }
}

fn ellipsize_button(button: Button, label: String, color: Option<Color>) -> Button {
    button.label_with(move |font, ink| {
        text(label)
            .min_w(0.0)
            .truncate()
            .font(font)
            .color(match color {
                Some(color) => color,
                None => ink,
            })
    })
}

/// Renders the **Generate Image** right-side overlay drawer when open.
///
/// Shows a localized setup hint linking to **Providers & Keys** when no `image_gen` Media Tool is
/// configured, or the prompt/aspect-ratio/placement form when one or more tools are installed.
pub(crate) fn view_image_gen_drawer_with_overlays(
    s: &ShellState,
    kit: &Kit,
    overlays: &mut Vec<El>,
) {
    if !s.image_gen_drawer.is_open() {
        return;
    }

    let t = s.theme;
    let catalog: &I18nCatalog = &s.catalog;
    let title = catalog.lookup("image-gen-drawer-title");
    let close_label = catalog.lookup("image-gen-drawer-close");

    let header = row()
        .key("image-gen-drawer-header")
        .w_full()
        .min_w(0.0)
        .h(44.0)
        .px(16.0)
        .items_center()
        .justify_between()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .child(
            text(title.clone())
                .key("image-gen-drawer-title")
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(13.5, 600.0))
                .color(t.text_primary),
        )
        .child(
            zonda_button_quiet(close_label, kit)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.close_image_gen_drawer();
                })
                .build(kit)
                .key("image-gen-drawer-close-btn")
                .shrink(),
        );

    let mut body = col()
        .key("image-gen-drawer-body")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(16.0)
        .gap(12.0);

    if let Some(err) = s.image_gen_drawer.error_message() {
        body = body.child(zonda_callout_banner(
            "image-gen-error-banner",
            CalloutVariant::Danger,
            err.to_string(),
            kit,
        ));
    } else if let Some(notice) = s.image_gen_drawer.status_message() {
        body = body.child(zonda_callout_banner(
            "image-gen-status-banner",
            CalloutVariant::Success,
            notice.to_string(),
            kit,
        ));
    }

    if !s.image_gen_drawer.has_configured_tools() {
        let hint_title = catalog.lookup("image-gen-setup-hint-title");
        let hint_body = catalog.lookup("image-gen-setup-hint-body");
        let open_providers_label = catalog.lookup("image-gen-open-providers-button");

        let setup_card = col()
            .key("image-gen-setup-hint")
            .w_full()
            .min_w(0.0)
            .gap(10.0)
            .child(
                text(hint_title)
                    .key("image-gen-setup-hint-title")
                    .w_full()
                    .min_w(0.0)
                    .wrap()
                    .font(DirectionCTheme::sans(12.5, 600.0))
                    .color(t.text_primary),
            )
            .child(
                text(hint_body)
                    .key("image-gen-setup-hint-body")
                    .w_full()
                    .min_w(0.0)
                    .wrap()
                    .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                    .color(t.text_secondary),
            )
            .child(
                zonda_button_primary(open_providers_label, kit)
                    .control_size(ControlSize::Regular)
                    .on_press(|s: &mut ShellState, tx: &mut Tx| {
                        tx.instant();
                        s.open_providers_drawer();
                    })
                    .build(kit)
                    .key("btn-image-gen-open-providers")
                    .w_full()
                    .min_w(0.0),
            );
        body = body.child(setup_card);
    } else {
        let tool_label = catalog.lookup("image-gen-tool-label");
        let prompt_label = catalog.lookup("image-gen-prompt-label");
        let prompt_placeholder = catalog.lookup("image-gen-prompt-placeholder");
        let neg_label = catalog.lookup("image-gen-negative-prompt-label");
        let ratio_label = catalog.lookup("image-gen-aspect-ratio-label");
        let place_label = catalog.lookup("image-gen-place-on-page-label");
        let submit_label = catalog.lookup("image-gen-submit-button");

        let mut tool_list = col()
            .key("image-gen-tools-row")
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        for tool in s.image_gen_drawer.tools() {
            let selected = s.image_gen_drawer.selected_tool_id() == Some(tool.id.as_str());
            let tid = tool.id.clone();
            let base = if selected {
                zonda_button_secondary(tool.name.clone(), kit)
            } else {
                zonda_button_quiet(tool.name.clone(), kit)
            };
            let ink = if selected {
                t.accent_amber
            } else {
                t.text_secondary
            };
            let btn = ellipsize_button(base, tool.name.clone(), Some(ink))
                .control_size(ControlSize::Small)
                .pressed(selected)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.image_gen_drawer.select_tool(tid.clone());
                })
                .build(kit)
                .key(format!("image-gen-tool-{}", tool.id))
                .w_full()
                .min_w(0.0);
            tool_list = tool_list.child(btn);
        }

        let prompt_input = TextInput::new(&s.image_gen_prompt_edit)
            .label(prompt_label.clone())
            .placeholder(prompt_placeholder)
            .text_style(DirectionCTheme::sans(12.0, 400.0))
            .height(32.0)
            .width(None)
            .plain()
            .on_edit(|s: &mut ShellState| &mut s.image_gen_prompt_edit)
            .on_submit(|s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_start_image_gen();
            })
            .build(kit)
            .key("image-gen-prompt-input");

        let prompt_box = row()
            .key("image-gen-prompt-box")
            .w_full()
            .min_w(0.0)
            .h(32.0)
            .px(8.0)
            .fill(t.bg_input)
            .items_center()
            .child(prompt_input);

        let neg_input = TextInput::new(&s.image_gen_negative_edit)
            .label(neg_label.clone())
            .placeholder(neg_label.clone())
            .text_style(DirectionCTheme::sans(12.0, 400.0))
            .height(28.0)
            .width(None)
            .plain()
            .on_edit(|s: &mut ShellState| &mut s.image_gen_negative_edit)
            .build(kit)
            .key("image-gen-negative-input");

        let neg_box = row()
            .key("image-gen-negative-box")
            .w_full()
            .min_w(0.0)
            .h(28.0)
            .px(8.0)
            .fill(t.bg_input)
            .items_center()
            .child(neg_input);

        let mut ratios_row = row()
            .key("image-gen-aspect-ratios-row")
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        for ratio in IMAGE_GEN_ASPECT_RATIOS {
            let selected = s.image_gen_drawer.aspect_ratio() == ratio;
            let ratio_owned = ratio.to_string();
            let base = if selected {
                zonda_button_secondary(ratio_owned.clone(), kit)
            } else {
                zonda_button_quiet(ratio_owned.clone(), kit)
            };
            let ink = if selected {
                t.accent_amber
            } else {
                t.text_secondary
            };
            let btn = ellipsize_button(base, ratio_owned.clone(), Some(ink))
                .control_size(ControlSize::Small)
                .pressed(selected)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.image_gen_drawer.set_aspect_ratio(ratio_owned.clone());
                })
                .build(kit)
                .key(format!("image-gen-ratio-{ratio}"))
                .shrink();
            ratios_row = ratios_row.child(btn);
        }

        let place_active = s.image_gen_drawer.place_on_active_page();
        let place_base = if place_active {
            zonda_button_secondary(place_label.clone(), kit)
        } else {
            zonda_button_quiet(place_label.clone(), kit)
        };
        let place_ink = if place_active {
            t.accent_amber
        } else {
            t.text_secondary
        };
        let place_toggle = ellipsize_button(place_base, place_label, Some(place_ink))
            .control_size(ControlSize::Small)
            .pressed(place_active)
            .on_press(|s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                let next = !s.image_gen_drawer.place_on_active_page();
                s.image_gen_drawer.set_place_on_active_page(next);
            })
            .build(kit)
            .key("image-gen-place-toggle")
            .shrink();

        let submit_btn = zonda_button_primary(submit_label, kit)
            .control_size(ControlSize::Large)
            .on_press(|s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_start_image_gen();
            })
            .build(kit)
            .key("btn-image-gen-submit")
            .w_full()
            .min_w(0.0);

        body = body
            .child(
                text(tool_label)
                    .font(DirectionCTheme::sans(11.0, 600.0))
                    .color(t.text_muted),
            )
            .child(tool_list)
            .child(
                text(prompt_label)
                    .font(DirectionCTheme::sans(11.0, 600.0))
                    .color(t.text_muted),
            )
            .child(prompt_box)
            .child(
                text(neg_label)
                    .font(DirectionCTheme::sans(11.0, 600.0))
                    .color(t.text_muted),
            )
            .child(neg_box)
            .child(
                text(ratio_label)
                    .font(DirectionCTheme::sans(11.0, 600.0))
                    .color(t.text_muted),
            )
            .child(ratios_row)
            .child(place_toggle)
            .child(submit_btn);
    }

    let scroll_body = body
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_bar_styled(zonda_scroll_bar_style(kit, &t));

    let drawer = col()
        .key("image-gen-drawer")
        .role("dialog")
        .label(title)
        .w(DRAWER_WIDTH)
        .h_full()
        .fill(t.bg_surface)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border_subtle)
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|_: &mut ShellState| {})
        .child(header)
        .child(scroll_body);

    let backdrop = row()
        .key("image-gen-drawer-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .justify_end()
        .fill(t.bg_canvas.alpha(0.55))
        .raise()
        .modal_trap()
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.close_image_gen_drawer();
        })
        .child(drawer);

    overlays.push(el().key("image-gen-drawer-overlay").child(backdrop));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_gen_drawer_preserves_valid_selection_and_falls_back_when_removed() {
        let mut drawer = ImageGenDrawerState::new();
        drawer.set_tools(vec![
            MediaToolSummary {
                id: "tool.a".to_string(),
                name: "Tool A".to_string(),
                kind: "image_gen".to_string(),
                backend_kind: "subprocess".to_string(),
            },
            MediaToolSummary {
                id: "tool.b".to_string(),
                name: "Tool B".to_string(),
                kind: "image_gen".to_string(),
                backend_kind: "http_async".to_string(),
            },
        ]);
        drawer.select_tool("tool.b".to_string());
        assert_eq!(drawer.selected_tool_id(), Some("tool.b"));

        // Selecting an unknown tool is ignored.
        drawer.select_tool("tool.unknown".to_string());
        assert_eq!(drawer.selected_tool_id(), Some("tool.b"));

        // Refreshing tools with tool.b removed falls back cleanly to tool.a.
        drawer.set_tools(vec![MediaToolSummary {
            id: "tool.a".to_string(),
            name: "Tool A".to_string(),
            kind: "image_gen".to_string(),
            backend_kind: "subprocess".to_string(),
        }]);
        assert_eq!(drawer.selected_tool_id(), Some("tool.a"));

        // Clearing tools clears selection.
        drawer.set_tools(Vec::new());
        assert_eq!(drawer.selected_tool_id(), None);
        assert!(!drawer.has_configured_tools());
    }

    #[test]
    fn negative_prompt_overflow_returns_dedicated_localized_key() {
        let mut drawer = ImageGenDrawerState::new();
        drawer.set_tools(vec![MediaToolSummary {
            id: "tool.a".to_string(),
            name: "Tool A".to_string(),
            kind: "image_gen".to_string(),
            backend_kind: "subprocess".to_string(),
        }]);
        drawer.set_prompt_input("clean studio lighting".to_string());
        drawer.set_negative_prompt_input("x".repeat(MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES + 1));
        assert_eq!(
            drawer.build_request(None),
            Err("image-gen-err-negative-prompt-too-long")
        );

        let catalog = I18nCatalog::bundled().expect("bundled catalog");
        let en = catalog
            .lookup_exact_locale("en", "image-gen-err-negative-prompt-too-long")
            .expect("en key");
        let es = catalog
            .lookup_exact_locale("es", "image-gen-err-negative-prompt-too-long")
            .expect("es key");
        assert_ne!(en, es);
    }

    #[test]
    fn build_request_maps_nul_bad_aspect_ratio_and_bad_placement_to_invalid_request_key() {
        let mut drawer = ImageGenDrawerState::new();
        drawer.set_tools(vec![MediaToolSummary {
            id: "tool.a".to_string(),
            name: "Tool A".to_string(),
            kind: "image_gen".to_string(),
            backend_kind: "subprocess".to_string(),
        }]);

        // NUL byte in prompt -> invalid-request (not empty-prompt or prompt-too-long).
        drawer.set_prompt_input("clean\0prompt".to_string());
        assert_eq!(
            drawer.build_request(None),
            Err("image-gen-err-invalid-request")
        );

        // NUL byte in negative prompt -> invalid-request (not negative-prompt-too-long).
        drawer.set_prompt_input("clean prompt".to_string());
        drawer.set_negative_prompt_input("bad\0neg".to_string());
        assert_eq!(
            drawer.build_request(None),
            Err("image-gen-err-invalid-request")
        );

        // Malformed aspect ratio -> invalid-request.
        drawer.set_negative_prompt_input(String::new());
        drawer.set_aspect_ratio("wide".to_string());
        assert_eq!(
            drawer.build_request(None),
            Err("image-gen-err-invalid-request")
        );

        // Invalid placement -> invalid-request.
        drawer.set_aspect_ratio("16:9".to_string());
        let bad_placement = ImageGenPlacement {
            deliverable_id: "../escape".to_string(),
            page_index: 0,
            layer_name: None,
        };
        assert_eq!(
            drawer.build_request(Some(bad_placement)),
            Err("image-gen-err-invalid-request")
        );

        let catalog = I18nCatalog::bundled().expect("bundled catalog");
        let en = catalog
            .lookup_exact_locale("en", "image-gen-err-invalid-request")
            .expect("en invalid-request key");
        let es = catalog
            .lookup_exact_locale("es", "image-gen-err-invalid-request")
            .expect("es invalid-request key");
        assert_ne!(en, es);

        // clear_for_project_switch wipes tools, drafts, and banners.
        drawer.set_status_message(Some("Started".to_string()));
        drawer.set_error_message(Some("Failed".to_string()));
        drawer.clear_for_project_switch();
        assert!(!drawer.has_configured_tools());
        assert_eq!(drawer.selected_tool_id(), None);
        assert!(drawer.prompt_input().is_empty());
        assert!(drawer.negative_prompt_input().is_empty());
        assert_eq!(drawer.status_message(), None);
        assert_eq!(drawer.error_message(), None);
    }
}

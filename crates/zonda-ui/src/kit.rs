//! Direction C adapter for `rune-kit-core`.
//!
//! Produces a square, borderless, opaque Japan-palette `Kit` from [`DirectionCTheme`] and the
//! shared component style helpers Wave 1 views build with.

use rune::{Color, El, Shadow, col, text};
use rune_kit_core::{
    BadgeMetrics, Button, ButtonMetrics, ButtonSkin, ButtonVariant, CalloutMetrics, CalloutVariant,
    DialogMetrics, Elevation, FieldMetrics, IconButtonMetrics, Kit, KeybindMetrics, MarkdownStyle,
    MenuMetrics, Palette, PopoverMetrics, PopupRowMetrics, ProgressMetrics, RadioLook, Radius,
    ScrollBarStyle, SegmentedMetrics, SelectMetrics, StateColors, SwitchLook, TextAreaMetrics,
    TooltipAppearance, TooltipStyle, Type,
};

use crate::theme::DirectionCTheme;

/// Builds the Direction C [`Kit`] for `rune-kit-core` components.
///
/// Square corners, zero elevations, borderless buttons, opaque Direction C tokens, and square
/// progress bars. Translucent only where a modal scrim is required.
pub fn zonda_kit(theme: &DirectionCTheme) -> Kit {
    let mut kit = Kit::neutral(true);
    kit.dark = true;
    kit.radius = Radius::square();
    kit.blend_over = None;
    kit.ring = None;
    kit.popover_escape = true;

    kit.c = Palette {
        page: theme.bg_canvas,
        bg_base: theme.bg_surface,
        bg_deep: theme.bg_input,
        layer_01: theme.bg_surface_raised,
        layer_02: theme.bg_surface_hover,
        layer_03: theme.bg_surface_hover,
        layer_04: theme.border_subtle,
        bg_inverse: theme.text_primary,
        bg_contrast: theme.accent_amber,
        bg_button_neutral: theme.bg_surface_raised,
        bg_icon_button_contrast: theme.accent_amber,
        bg_accent: theme.accent_amber,
        submit_highlight: Color::TRANSPARENT,
        submit_hover: theme.accent_amber_hover,
        submit_fg: theme.accent_amber_ink,
        submit_icon: theme.accent_amber_ink,
        text_base: theme.text_primary,
        text_muted: theme.text_secondary,
        text_faint: theme.text_muted,
        text_inverse: theme.bg_canvas,
        text_contrast: theme.accent_amber_ink,
        text_accent: theme.accent_amber,
        icon_base: theme.text_primary,
        icon_muted: theme.text_secondary,
        icon_faint: theme.text_muted,
        icon_inverse: theme.bg_canvas,
        icon_contrast: theme.accent_amber_ink,
        icon_accent: theme.accent_amber,
        border_muted: theme.border_subtle,
        border_base: theme.border_subtle,
        border_strong: theme.border_strong,
        border_focus: theme.accent_amber,
        hover: theme.bg_surface_hover,
        pressed: theme.border_subtle,
        contrast_hover: theme.accent_amber_hover,
        contrast_pressed: theme.accent_amber,
        scrim: theme.bg_canvas.alpha(0.68),
        depth_top: theme.text_primary,
        depth_bottom: theme.text_primary,
        white: Color::WHITE,
        black: Color::BLACK,
        knob: theme.text_secondary,
        knob_on: theme.accent_amber_ink,
        success: StateColors {
            bg: theme.status_ok_soft,
            fg: theme.status_ok,
            border: theme.status_ok,
            icon: theme.status_ok,
        },
        warning: StateColors {
            bg: theme.accent_amber_soft,
            fg: theme.accent_amber,
            border: theme.accent_amber,
            icon: theme.accent_amber,
        },
        danger: StateColors {
            bg: theme.status_error_soft,
            fg: theme.status_error,
            border: theme.status_error,
            icon: theme.status_error,
        },
        info: StateColors {
            bg: theme.bg_surface_hover,
            fg: theme.text_secondary,
            border: theme.border_subtle,
            icon: theme.text_secondary,
        },
        surface_base: theme.bg_surface,
        surface_weak: theme.bg_surface_raised,
        surface_hover: theme.bg_surface_hover,
        surface_raised: theme.bg_surface_raised,
        surface_raised_base: theme.bg_surface_raised,
        surface_raised_hover: theme.bg_surface_hover,
        surface_float: theme.bg_surface_raised,
        surface_disabled: theme.bg_input,
        border_weak: theme.border_subtle,
        border_hover: theme.border_strong,
        border_active: theme.accent_amber,
        border_disabled: theme.border_subtle,
        text_strong: theme.text_primary,
        text_weak: theme.text_secondary,
        text_invert_strong: theme.text_primary,
        icon_weaker: theme.text_muted,
        std_border: theme.border_subtle,
        std_icon: theme.text_secondary,
        std_icon_invert: theme.accent_amber_ink,
        std_icon_strong: theme.text_primary,
        std_text: theme.text_primary,
    };

    // Zero shadows on every surface: buttons, inputs, cards and overlays stay flat and square.
    let mut elevation = Elevation::default();
    elevation.button_neutral = Vec::new();
    elevation.button_contrast = Vec::new();
    kit.elevation = elevation.with_input(Vec::new());

    kit.ty = Type {
        ui: DirectionCTheme::sans(12.5, 400.0).lh(18.0),
        ui_medium: DirectionCTheme::sans(12.5, 600.0).lh(18.0),
        ui_compact: DirectionCTheme::sans(12.0, 400.0).lh(16.0),
        small: DirectionCTheme::sans(11.0, 400.0).lh(14.0),
        small_medium: DirectionCTheme::sans(11.0, 600.0).lh(14.0),
        body: DirectionCTheme::sans(12.5, 400.0).lh(19.0),
        body_medium: DirectionCTheme::sans(12.5, 600.0).lh(19.0),
        text_small: DirectionCTheme::sans(12.0, 400.0).lh(18.0),
        text_small_medium: DirectionCTheme::sans(12.0, 600.0).lh(18.0),
        text_xsmall: DirectionCTheme::sans(11.5, 400.0).lh(16.0),
        text_xsmall_medium: DirectionCTheme::sans(11.5, 600.0).lh(16.0),
        mono: DirectionCTheme::mono_tabular(10.5, 400.0).lh(16.0),
    };

    // Square, borderless metrics that do not derive their geometry from `kit.radius`.
    kit.metrics.progress = Some(ProgressMetrics {
        track_radius: 0.0,
        fill_radius: 0.0,
        border_width: 0.0,
        ..ProgressMetrics::kit(&kit)
    });
    kit.metrics.badge = Some(BadgeMetrics {
        border_width: 0.0,
        ..BadgeMetrics::kit(&kit)
    });
    kit.metrics.callout = Some(CalloutMetrics {
        radius: 0.0,
        border_width: 0.0,
        ..CalloutMetrics::kit(&kit)
    });
    kit.metrics.dialog = Some(DialogMetrics {
        radius: 0.0,
        fill: Some(theme.bg_surface),
        ..DialogMetrics::kit(&kit)
    });
    kit.metrics.popover = Some(PopoverMetrics {
        border_width: 0.0,
        ..PopoverMetrics::kit(&kit)
    });
    kit.metrics.menu = Some(MenuMetrics {
        standard_inner_border: 0.0,
        border_width: 0.0,
        ..MenuMetrics::kit(&kit)
    });
    kit.metrics.popup_row = Some(PopupRowMetrics {
        radius: 0.0,
        ..PopupRowMetrics::kit(&kit)
    });
    kit.metrics.segmented = Some(SegmentedMetrics {
        radius: 0.0,
        ..SegmentedMetrics::kit(&kit)
    });
    kit.metrics.field = Some(FieldMetrics {
        radius: 0.0,
        ..FieldMetrics::kit(&kit)
    });
    kit.metrics.text_area = Some(TextAreaMetrics::kit(&kit));
    kit.metrics.button = Some(ButtonMetrics::kit(&kit));
    kit.metrics.icon_button = Some(IconButtonMetrics::kit(&kit));
    kit.metrics.keybind = Some(KeybindMetrics {
        border_width: 0.0,
        ..KeybindMetrics::kit(&kit)
    });
    kit.metrics.select = Some(SelectMetrics::kit(&kit));
    kit.metrics.switch_look = Some(SwitchLook::flat(&kit));
    kit.metrics.radio_look = Some(RadioLook::flat(&kit));

    kit
}

/// Square Direction C tooltip styling for Rune's `El::help` tooltips and `rune-kit-core` tooltips.
pub fn zonda_tooltip_style(kit: &Kit, appearance: TooltipAppearance) -> TooltipStyle {
    TooltipStyle::from_kit(kit, appearance)
        .radius(0.0)
        .border(0.0, Color::TRANSPARENT)
        .shadows(Vec::<Shadow>::new())
}

/// Square Direction C Markdown style for ACP assistant messages.
pub fn zonda_markdown_style(kit: &Kit, theme: &DirectionCTheme) -> MarkdownStyle {
    MarkdownStyle::from_kit(kit)
        .text(theme.text_primary)
        .muted(theme.text_muted)
        .link(theme.accent_amber)
        .link_underline(theme.border_strong)
        .body_font(DirectionCTheme::sans(12.5, 400.0).lh(19.0))
        .heading_font(1, DirectionCTheme::sans(16.0, 600.0).lh(22.0))
        .heading_font(2, DirectionCTheme::sans(14.5, 600.0).lh(20.0))
        .heading_font(3, DirectionCTheme::sans(13.0, 600.0).lh(18.0))
        .heading_font(4, DirectionCTheme::sans(12.5, 600.0).lh(18.0))
        .heading_color(theme.text_primary)
        .code_block(theme.bg_input, theme.bg_input)
        .code_block_font(DirectionCTheme::mono_tabular(11.0, 400.0).lh(17.0))
        .code_block_radius(0.0)
        .inline_code_bg(theme.bg_input)
        .inline_code_text(theme.text_primary)
        .quote(theme.border_strong, 2.0, 12.0, theme.text_secondary)
        .rule(theme.border_subtle)
        .table_outline(None)
        .table_rules(theme.border_subtle)
        .selection(kit.selection())
        .strong_weight(600.0)
}

/// Enables native text selection and clipboard copy on a read-only `text(...)` element
/// using the Direction C selection highlight color.
pub fn zonda_selectable(el: El, kit: &Kit) -> El {
    el.selectable(true).selection_color(kit.selection())
}

/// Flat Direction C scroll bar colours and widths.
///
/// The pinned `rune-kit-core` rev exposes no thumb corner-radius setter, so the thumb keeps its
/// built-in pill shape while taking Direction C colours.
pub fn zonda_scroll_bar_style(kit: &Kit, theme: &DirectionCTheme) -> ScrollBarStyle {
    ScrollBarStyle::from_kit(kit)
        .thumb(theme.border_strong)
        .thumb_hover(theme.text_muted)
        .thumb_press(theme.text_secondary)
        .width(6.0)
        .hover_width(10.0)
}

fn zonda_button_skin(
    fill: Color,
    hover: Color,
    pressed: Color,
    ink: Color,
    icon: Color,
) -> ButtonSkin {
    ButtonSkin {
        fill,
        sheen: None,
        shadows: Vec::new(),
        ring: None,
        hover,
        pressed,
        ink,
        icon,
        disabled_opacity: 1.0,
    }
}

/// Primary action: amber fill, weight 600, ink on amber, no border or sheen.
pub fn zonda_button_primary(label: impl Into<String>, kit: &Kit) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .skin(zonda_button_skin(
            kit.c.bg_accent,
            kit.c.submit_hover,
            kit.c.contrast_pressed,
            kit.c.submit_fg,
            kit.c.submit_icon,
        ))
}

/// Secondary action: raised surface fill, hover surface, primary text, no border or sheen.
pub fn zonda_button_secondary(label: impl Into<String>, kit: &Kit) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .skin(zonda_button_skin(
            kit.c.bg_button_neutral,
            kit.c.hover,
            kit.c.pressed,
            kit.c.text_base,
            kit.c.icon_base,
        ))
}

/// Selected toggle/segment action: raised surface fill, hover surface, amber text, no border.
pub fn zonda_button_toggle_selected(label: impl Into<String>, kit: &Kit) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .skin(zonda_button_skin(
            kit.c.bg_button_neutral,
            kit.c.hover,
            kit.c.pressed,
            kit.c.text_accent,
            kit.c.icon_accent,
        ))
}

/// Quiet action: transparent until hovered, secondary text, no border or sheen.
pub fn zonda_button_quiet(label: impl Into<String>, kit: &Kit) -> Button {
    Button::new(label)
        .variant(ButtonVariant::GhostMuted)
        .skin(zonda_button_skin(
            Color::TRANSPARENT,
            kit.c.hover,
            kit.c.pressed,
            kit.c.text_muted,
            kit.c.icon_muted,
        ))
}

/// Destructive secondary action: secondary surface with `status_error` ink, no border or sheen.
pub fn zonda_button_danger(label: impl Into<String>, kit: &Kit) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Danger)
        .skin(zonda_button_skin(
            kit.c.bg_button_neutral,
            kit.c.hover,
            kit.c.pressed,
            kit.c.danger.fg,
            kit.c.danger.icon,
        ))
}

/// Applies a single-line truncating label with an optional ink override to a `rune-kit-core` [`Button`].
pub(crate) fn ellipsize_button(button: Button, label: String, color: Option<Color>) -> Button {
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

/// Status banner: `_soft` fill in the status colour, square, `text_primary` text.
///
/// Direction C allows status soft fills only; `Info`/`Neutral` fall back to the neutral info
/// surface. The returned column accepts additional children (for example action buttons on a
/// permission question).
pub fn zonda_callout_banner(
    key: impl Into<String>,
    variant: CalloutVariant,
    message: impl Into<String>,
    kit: &Kit,
) -> El {
    let key = key.into();
    let fill = match variant {
        CalloutVariant::Success => kit.c.success.bg,
        CalloutVariant::Warning => kit.c.warning.bg,
        CalloutVariant::Danger => kit.c.danger.bg,
        CalloutVariant::Info | CalloutVariant::Neutral => kit.c.info.bg,
    };
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .fill(fill)
        .selection_group(true)
        .child(zonda_selectable(
            text(message.into())
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(kit.ty.ui)
                .color(kit.c.text_base),
            kit,
        ))
}

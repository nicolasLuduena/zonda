use rune::{Color, TextStyle};
use zonda_doc::ColorRgba;

/// Sumi-ink primary background behind panes and the canvas stage.
pub const HEX_BG_CANVAS: &str = "#131112";
/// Raised ink surface for chrome (top bar, sidebar, docks).
pub const HEX_BG_SURFACE: &str = "#1B1819";
/// Amber: the one action and selection color.
pub const HEX_ACCENT_AMBER: &str = "#E7A43B";
/// Teal: healthy / done status, and the Static deliverable kind.
pub const HEX_STATUS_OK: &str = "#8CB8C5";
/// Rose: the Timed deliverable kind.
pub const HEX_ACCENT_ROSE: &str = "#D0839A";
/// Blush: words written by people (the user's prompts, captions).
pub const HEX_ACCENT_BLUSH: &str = "#DDB1B1";
/// Red: errors and destructive actions only.
pub const HEX_STATUS_ERROR: &str = "#E72222";

/// Direction C visual design tokens.
///
/// The five hues are the "Japan" palette; each carries exactly one meaning (see the `HEX_*`
/// constants). Everything else is a warm ink neutral. Every token is opaque: tints are
/// pre-mixed against `bg_surface`, so no surface relies on alpha blending for its color.
#[derive(Clone, Copy, Debug)]
pub struct DirectionCTheme {
    pub bg_canvas: Color,
    pub bg_surface: Color,
    pub bg_surface_raised: Color,
    pub bg_surface_hover: Color,
    pub bg_input: Color,
    pub border_subtle: Color,
    pub border_strong: Color,
    pub accent_amber: Color,
    pub accent_amber_hover: Color,
    pub accent_amber_soft: Color,
    pub accent_amber_ink: Color,
    pub status_ok: Color,
    pub status_ok_soft: Color,
    pub status_error: Color,
    pub status_error_soft: Color,
    pub accent_rose: Color,
    pub accent_rose_soft: Color,
    pub accent_blush: Color,
    pub accent_blush_soft: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
}

impl Default for DirectionCTheme {
    fn default() -> Self {
        Self {
            bg_canvas: Color::srgb(0x131112),
            bg_surface: Color::srgb(0x1B1819),
            bg_surface_raised: Color::srgb(0x262223),
            bg_surface_hover: Color::srgb(0x322D2E),
            bg_input: Color::srgb(0x0F0D0E),
            border_subtle: Color::srgb(0x2E292A),
            border_strong: Color::srgb(0x4A4344),
            accent_amber: Color::srgb(0xE7A43B),
            accent_amber_hover: Color::srgb(0xF0B95E),
            accent_amber_soft: Color::srgb(0x40311F),
            accent_amber_ink: Color::srgb(0x131112),
            status_ok: Color::srgb(0x8CB8C5),
            status_ok_soft: Color::srgb(0x2F3538),
            status_error: Color::srgb(0xE72222),
            status_error_soft: Color::srgb(0x401A1B),
            accent_rose: Color::srgb(0xD0839A),
            accent_rose_soft: Color::srgb(0x3C2B30),
            accent_blush: Color::srgb(0xDDB1B1),
            accent_blush_soft: Color::srgb(0x3E3434),
            text_primary: Color::srgb(0xF3ECEA),
            text_secondary: Color::srgb(0xB5AAAA),
            text_muted: Color::srgb(0x81777A),
        }
    }
}

impl DirectionCTheme {
    /// Sans-serif UI text style (Inter).
    pub const fn sans(size: f32, weight: f32) -> TextStyle {
        TextStyle::new(size, weight)
    }

    /// Monospace tabular numeric text style for precision telemetry, paths, and revisions.
    pub const fn mono_tabular(size: f32, weight: f32) -> TextStyle {
        TextStyle::new(size, weight).mono().features("'tnum' 1")
    }
}

/// Converts a `zonda_doc::ColorRgba` (clamped to `[0.0, 1.0]`) into a Rune sRGB `Color`.
pub(crate) fn doc_color_to_rune(c: ColorRgba) -> Color {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    Color::srgb((r << 16) | (g << 8) | b).alpha(c.a.clamp(0.0, 1.0))
}

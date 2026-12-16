use rune::{Color, TextStyle};
use zonda_doc::ColorRgba;

/// Matte graphite primary canvas background (`docs/design/ui-concept-c-tactile.jpg`).
pub const HEX_BG_CANVAS: &str = "#131315";
/// Elevated matte graphite panel and chrome surface.
pub const HEX_BG_SURFACE: &str = "#1C1C20";
/// Warm amber tactile primary accent and CTA color.
pub const HEX_ACCENT_AMBER: &str = "#F59E0B";
/// Emerald live connection / daemon status color.
pub const HEX_STATUS_EMERALD: &str = "#10B981";

/// Direction C — Tactile Precision Studio visual design tokens.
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
    pub status_emerald: Color,
    pub status_emerald_soft: Color,
    pub status_error: Color,
    pub status_error_soft: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
}

impl Default for DirectionCTheme {
    fn default() -> Self {
        Self {
            bg_canvas: Color::srgb(0x131315),
            bg_surface: Color::srgb(0x1C1C20),
            bg_surface_raised: Color::srgb(0x232329),
            bg_surface_hover: Color::srgb(0x2B2B33),
            bg_input: Color::srgb(0x151519),
            border_subtle: Color::srgb(0x2A2A31),
            border_strong: Color::srgb(0x383842),
            accent_amber: Color::srgb(0xF59E0B),
            accent_amber_hover: Color::srgb(0xFBBF24),
            accent_amber_soft: Color::srgb(0xF59E0B).alpha(0.14),
            accent_amber_ink: Color::srgb(0x131315),
            status_emerald: Color::srgb(0x10B981),
            status_emerald_soft: Color::srgb(0x10B981).alpha(0.14),
            status_error: Color::srgb(0xEF4444),
            status_error_soft: Color::srgb(0xEF4444).alpha(0.14),
            text_primary: Color::srgb(0xF4F4F6),
            text_secondary: Color::srgb(0xA1A1AA),
            text_muted: Color::srgb(0x71717A),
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

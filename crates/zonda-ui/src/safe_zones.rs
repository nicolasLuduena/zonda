use rune::tok::motion;
use rune::{Color, El, Tx, col, el, row, text};
use serde::{Deserialize, Serialize};
use zonda_doc::{MAX_CANVAS_DIMENSION, Project, validate_identifier};
use zonda_render::GuideOverlayConfig;

use crate::i18n::{FluentArgs, I18nCatalog};
use crate::theme::DirectionCTheme;
use crate::viewport::fit_canvas_rect_in_slot_with_zoom;

/// Canonical `Project.ext` namespace prefix for per-composition applied Platform Preset metadata.
pub const PLATFORM_PRESET_EXT_NAMESPACE: &str = "zonda.platform_preset";

/// Stable Rune element key for the viewport toolbar safe-zone guides toggle button.
pub const SAFE_ZONE_TOGGLE_BTN_KEY: &str = "btn-viewport-safe-zones";

/// Stable Rune element key for the active viewport safe-zone guide legend/indicator badge.
pub const SAFE_ZONE_INDICATOR_KEY: &str = "viewport-safe-zone-indicator";

/// Canonical Command Palette action identifier for toggling viewport safe-zone guides.
pub const PALETTE_CMD_TOGGLE_SAFE_ZONES_ID: &str = "view.toggle_safe_zones";

const RECT_EPSILON: f32 = 1e-4;
const MAX_COMPOSITION_ID_BYTES: usize = 128;
const MAX_PRESET_ID_BYTES: usize = 128;
const MAX_LABEL_BYTES: usize = 256;
const MAX_ASPECT_RATIO_BYTES: usize = 32;
const MAX_EXT_METADATA_JSON_BYTES: usize = 64 * 1024;

/// Action-safe guide stroke color matching `zonda_render::GuideOverlayConfig::safe_zones` (`#00E5FF`).
const ACTION_SAFE_SWATCH_HEX: u32 = 0x00E5FF;

/// Title-safe guide stroke color matching `zonda_render::GuideOverlayConfig::safe_zones` (`#FFD54F`).
const TITLE_SAFE_SWATCH_HEX: u32 = 0xFFD54F;

/// Structured error returned when validating or parsing untrusted safe-zone preset metadata.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SafeZoneError {
    #[error("invalid composition id `{composition_id}`: {reason}")]
    InvalidCompositionId {
        composition_id: String,
        reason: &'static str,
    },
    #[error("malformed preset metadata at `{key}`: {reason}")]
    MalformedMetadata { key: String, reason: String },
    #[error("invalid safe-zone rectangle `{field}`: {reason}")]
    InvalidRect {
        field: &'static str,
        reason: &'static str,
    },
    #[error("invalid safe-zone metadata field `{field}`: {reason}")]
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },
}

/// Normalized rectangle `[x, y, width, height]` in `[0.0, 1.0]` relative to canvas dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedSafeRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl NormalizedSafeRect {
    /// Returns `[x, y, width, height]` suitable for `zonda_render::GuideOverlayConfig::safe_zones`.
    pub fn as_array(&self) -> [f32; 4] {
        [self.x, self.y, self.width, self.height]
    }

    /// Validates that coordinates are finite, positive in size, and contained within `[0.0, 1.0]`.
    pub fn validate(&self) -> Result<(), SafeZoneError> {
        self.validate_field("normalized_safe_rect")
    }

    fn validate_field(&self, field: &'static str) -> Result<(), SafeZoneError> {
        let Self {
            x,
            y,
            width,
            height,
        } = *self;
        if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
            return Err(SafeZoneError::InvalidRect {
                field,
                reason: "safe-zone rectangle coordinates must be finite",
            });
        }
        if x < 0.0 || y < 0.0 || width <= 0.0 || height <= 0.0 {
            return Err(SafeZoneError::InvalidRect {
                field,
                reason: "safe-zone rectangle must have non-negative origin and positive dimensions",
            });
        }
        if x + width > 1.0 + RECT_EPSILON || y + height > 1.0 + RECT_EPSILON {
            return Err(SafeZoneError::InvalidRect {
                field,
                reason: "safe-zone rectangle must stay within [0.0, 1.0] canvas bounds",
            });
        }
        Ok(())
    }

    /// Projects this normalized safe-zone rectangle into viewport device pixels relative to
    /// `fitted_canvas_rect = [x, y, width, height]`.
    pub fn to_pixel_rect(&self, fitted_canvas_rect: [f32; 4]) -> Option<[f32; 4]> {
        self.validate().ok()?;
        if !fitted_canvas_rect.iter().all(|v| v.is_finite()) {
            return None;
        }
        let [rx, ry, rw, rh] = fitted_canvas_rect;
        if rw <= 0.0 || rh <= 0.0 {
            return None;
        }
        let px = f64::from(rx) + f64::from(self.x) * f64::from(rw);
        let py = f64::from(ry) + f64::from(self.y) * f64::from(rh);
        let pw = f64::from(self.width) * f64::from(rw);
        let ph = f64::from(self.height) * f64::from(rh);
        if !px.is_finite() || !py.is_finite() || !pw.is_finite() || !ph.is_finite() {
            return None;
        }
        Some([px as f32, py as f32, pw as f32, ph as f32])
    }
}

/// Pair of action-safe (90% standard) and title-safe (80% standard) normalized rectangles.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafeZoneRects {
    pub action_safe: NormalizedSafeRect,
    pub title_safe: NormalizedSafeRect,
}

impl SafeZoneRects {
    /// Canonical P1 90% action-safe and 80% title-safe normalized rectangles.
    pub const fn standard_90_80() -> Self {
        Self {
            action_safe: NormalizedSafeRect {
                x: 0.05,
                y: 0.05,
                width: 0.90,
                height: 0.90,
            },
            title_safe: NormalizedSafeRect {
                x: 0.10,
                y: 0.10,
                width: 0.80,
                height: 0.80,
            },
        }
    }

    /// Validates both action-safe and title-safe rectangles.
    pub fn validate(&self) -> Result<(), SafeZoneError> {
        let Self {
            action_safe,
            title_safe,
        } = self;
        action_safe.validate_field("safe_zones.action_safe")?;
        title_safe.validate_field("safe_zones.title_safe")?;
        Ok(())
    }
}

/// Origin of a resolved safe-zone preset configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafeZoneSource {
    /// Read from validated `Project.ext["zonda.platform_preset.<composition_id>"]` metadata.
    AppliedPreset,
    /// Inferred from the active canvas aspect ratio with P1 standard 90% / 80% safe zones.
    InferredCanvasAspect,
}

/// Resolved Platform Preset safe-zone configuration for the active Composition.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSafeZonePreset {
    pub preset_id: String,
    pub name: Option<String>,
    pub aspect_ratio: String,
    pub width: u32,
    pub height: u32,
    pub safe_zones: SafeZoneRects,
    pub source: SafeZoneSource,
}

/// Viewport pixel-space projections of the fitted canvas and its safe-zone overlay rectangles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaledSafeZoneOverlay {
    pub canvas_rect: [f32; 4],
    pub action_safe_px: [f32; 4],
    pub title_safe_px: [f32; 4],
}

/// Localized Fluent UI copy for the safe-zone toggle button and viewport overlay indicator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeZoneUiCopy {
    pub toggle_label: String,
    pub toggle_tooltip: String,
    pub toggle_aria: String,
    pub indicator_label: String,
    pub action_label: String,
    pub title_label: String,
}

#[derive(Debug, Deserialize)]
struct RawAppliedPresetMetadata {
    preset_id: String,
    #[serde(default)]
    plugin_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    aspect_ratio: String,
    width: u32,
    height: u32,
    safe_zones: SafeZoneRects,
}

fn validate_safe_text(
    value: &str,
    field: &'static str,
    max_bytes: usize,
) -> Result<(), SafeZoneError> {
    if value.trim().is_empty() || value.len() > max_bytes {
        return Err(SafeZoneError::InvalidField {
            field,
            reason: "field must be non-empty and within length bounds",
        });
    }
    if value.bytes().any(|b| b == 0 || (b < 0x20 && b != b'\t')) {
        return Err(SafeZoneError::InvalidField {
            field,
            reason: "field cannot contain NUL or control characters",
        });
    }
    Ok(())
}

fn validate_preset_id(value: &str, field: &'static str) -> Result<(), SafeZoneError> {
    validate_safe_text(value, field, MAX_PRESET_ID_BYTES)?;
    if value.chars().any(char::is_whitespace)
        || value.contains("..")
        || value.contains('/')
        || value.contains('\\')
    {
        return Err(SafeZoneError::InvalidField {
            field,
            reason: "identifier cannot contain whitespace, path separators, or traversal segments",
        });
    }
    Ok(())
}

/// Builds and validates the canonical `Project.ext` key for a composition's applied Platform Preset.
pub fn preset_ext_key(composition_id: &str) -> Result<String, SafeZoneError> {
    if composition_id.is_empty() || composition_id.len() > MAX_COMPOSITION_ID_BYTES {
        return Err(SafeZoneError::InvalidCompositionId {
            composition_id: composition_id.to_string(),
            reason: "composition_id must be non-empty and at most 128 bytes",
        });
    }
    if composition_id.contains('\0')
        || composition_id.chars().any(char::is_whitespace)
        || composition_id.contains("..")
        || composition_id.contains('/')
        || composition_id.contains('\\')
        || composition_id.starts_with('.')
        || composition_id.ends_with('.')
    {
        return Err(SafeZoneError::InvalidCompositionId {
            composition_id: composition_id.to_string(),
            reason: "composition_id cannot contain NUL, whitespace, path separators, or relative dot segments",
        });
    }
    if validate_identifier(composition_id, "composition_id").is_err() {
        return Err(SafeZoneError::InvalidCompositionId {
            composition_id: composition_id.to_string(),
            reason: "composition_id failed identifier validation",
        });
    }
    Ok(format!("{PLATFORM_PRESET_EXT_NAMESPACE}.{composition_id}"))
}

/// Strictly parses and validates `Project.ext["zonda.platform_preset.<composition_id>"]`.
///
/// Returns `Ok(None)` when no preset metadata is stored for `composition_id`, or `Err` when
/// `composition_id` is invalid or the stored JSON payload is malformed/out of bounds.
pub fn parse_applied_preset_metadata(
    project: &Project,
    composition_id: &str,
) -> Result<Option<ResolvedSafeZonePreset>, SafeZoneError> {
    let key = preset_ext_key(composition_id)?;
    let Some(value) = project.ext.get(&key) else {
        return Ok(None);
    };
    if !value.is_object() {
        return Err(SafeZoneError::MalformedMetadata {
            key,
            reason: "preset metadata must be a JSON object".to_string(),
        });
    }

    let serialized_len = serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .map_err(|err| SafeZoneError::MalformedMetadata {
            key: key.clone(),
            reason: err.to_string(),
        })?;
    if serialized_len > MAX_EXT_METADATA_JSON_BYTES {
        return Err(SafeZoneError::MalformedMetadata {
            key,
            reason: "preset metadata exceeds maximum allowed size".to_string(),
        });
    }

    let raw: RawAppliedPresetMetadata =
        serde_json::from_value(value.clone()).map_err(|err| SafeZoneError::MalformedMetadata {
            key: key.clone(),
            reason: err.to_string(),
        })?;

    let RawAppliedPresetMetadata {
        preset_id,
        plugin_id,
        name,
        aspect_ratio,
        width,
        height,
        safe_zones,
    } = raw;

    validate_preset_id(&preset_id, "applied_preset.preset_id")?;
    if let Some(ref pid) = plugin_id {
        validate_preset_id(pid, "applied_preset.plugin_id")?;
    }
    if let Some(ref label) = name {
        validate_safe_text(label, "applied_preset.name", MAX_LABEL_BYTES)?;
    }
    validate_safe_text(
        &aspect_ratio,
        "applied_preset.aspect_ratio",
        MAX_ASPECT_RATIO_BYTES,
    )?;
    if width == 0
        || height == 0
        || width > MAX_CANVAS_DIMENSION
        || height > MAX_CANVAS_DIMENSION
    {
        return Err(SafeZoneError::InvalidField {
            field: "applied_preset.dimensions",
            reason: "dimensions must be in 1..=MAX_CANVAS_DIMENSION",
        });
    }
    safe_zones.validate()?;

    Ok(Some(ResolvedSafeZonePreset {
        preset_id,
        name,
        aspect_ratio,
        width,
        height,
        safe_zones,
        source: SafeZoneSource::AppliedPreset,
    }))
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

/// Infers a canonical aspect-ratio preset (`9:16`, `4:5`, `1:1`, `16:9`, or reduced `w:h`)
/// with standard 90% action-safe and 80% title-safe rectangles from canvas pixel dimensions.
pub fn infer_preset_from_dimensions(
    canvas_width: u32,
    canvas_height: u32,
) -> Option<ResolvedSafeZonePreset> {
    if canvas_width == 0 || canvas_height == 0 {
        return None;
    }
    let g = gcd_u32(canvas_width, canvas_height);
    let rw = canvas_width / g;
    let rh = canvas_height / g;
    let aspect_ratio = match (rw, rh) {
        (9, 16) => "9:16".to_string(),
        (4, 5) => "4:5".to_string(),
        (1, 1) => "1:1".to_string(),
        (16, 9) => "16:9".to_string(),
        _ => format!("{rw}:{rh}"),
    };
    Some(ResolvedSafeZonePreset {
        preset_id: aspect_ratio.clone(),
        name: None,
        aspect_ratio,
        width: canvas_width,
        height: canvas_height,
        safe_zones: SafeZoneRects::standard_90_80(),
        source: SafeZoneSource::InferredCanvasAspect,
    })
}

/// Resolves the active safe-zone preset for `composition_id`, preferring validated
/// `Project.ext["zonda.platform_preset.<composition_id>"]` metadata and falling back safely to
/// aspect-inferred standard 90% / 80% safe zones when absent or tampered.
pub fn resolve_composition_safe_zones(
    project: &Project,
    composition_id: &str,
    canvas_width: u32,
    canvas_height: u32,
) -> Option<ResolvedSafeZonePreset> {
    if let Ok(Some(applied)) = parse_applied_preset_metadata(project, composition_id) {
        return Some(applied);
    }
    infer_preset_from_dimensions(canvas_width, canvas_height)
}

/// Converts the UI toggle flag and resolved preset into a validated `zonda_render::GuideOverlayConfig`.
///
/// Returns `None` when guides are disabled, no preset is active, or the preset fails validation.
pub fn build_guide_overlay_config(
    enabled: bool,
    preset: Option<&ResolvedSafeZonePreset>,
) -> Option<GuideOverlayConfig> {
    if !enabled {
        return None;
    }
    let preset = preset?;
    preset.safe_zones.validate().ok()?;
    Some(GuideOverlayConfig::safe_zones(
        preset.safe_zones.action_safe.as_array(),
        preset.safe_zones.title_safe.as_array(),
    ))
}

/// Projects the fitted canvas rectangle and its action-safe / title-safe rectangles into viewport
/// device pixels for a given `slot_rect`, canvas size, and `zoom` factor.
pub fn compute_scaled_safe_zones(
    slot_rect: [f32; 4],
    canvas_width: u32,
    canvas_height: u32,
    zoom: f32,
    safe_zones: &SafeZoneRects,
) -> Option<ScaledSafeZoneOverlay> {
    safe_zones.validate().ok()?;
    let canvas_rect = fit_canvas_rect_in_slot_with_zoom(slot_rect, canvas_width, canvas_height, zoom)?;
    let action_safe_px = safe_zones.action_safe.to_pixel_rect(canvas_rect)?;
    let title_safe_px = safe_zones.title_safe.to_pixel_rect(canvas_rect)?;
    Some(ScaledSafeZoneOverlay {
        canvas_rect,
        action_safe_px,
        title_safe_px,
    })
}

/// Resolves all user-facing Fluent strings for the safe-zone toggle and viewport indicator badge.
pub fn resolve_safe_zone_ui_copy(
    catalog: &I18nCatalog,
    preset: Option<&ResolvedSafeZonePreset>,
) -> SafeZoneUiCopy {
    let toggle_label = catalog.lookup("viewport-safe-zones-toggle");
    let toggle_tooltip = catalog.lookup("viewport-safe-zones-toggle-tooltip");
    let toggle_aria = catalog.lookup("viewport-safe-zones-toggle-aria");
    let action_label = catalog.lookup("viewport-safe-zones-action-label");
    let title_label = catalog.lookup("viewport-safe-zones-title-label");

    let preset_tag = preset
        .map(|p| p.aspect_ratio.as_str())
        .unwrap_or("16:9");
    let mut preset_args = FluentArgs::new();
    preset_args.set("preset", preset_tag);
    let indicator_label = catalog.lookup_args("viewport-safe-zones-indicator", &preset_args);

    SafeZoneUiCopy {
        toggle_label,
        toggle_tooltip,
        toggle_aria,
        indicator_label,
        action_label,
        title_label,
    }
}

/// Renders the localized viewport toolbar button that toggles safe-zone overlay guides on/off.
pub fn view_safe_zone_toggle_button<S: 'static>(
    theme: DirectionCTheme,
    catalog: &I18nCatalog,
    preset: Option<&ResolvedSafeZonePreset>,
    enabled: bool,
    on_toggle: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let copy = resolve_safe_zone_ui_copy(catalog, preset);
    let dot_color = if enabled {
        Color::srgb(ACTION_SAFE_SWATCH_HEX)
    } else {
        theme.text_muted
    };

    row()
        .key(SAFE_ZONE_TOGGLE_BTN_KEY)
        .role("button")
        .label(copy.toggle_aria)
        .help(copy.toggle_tooltip)
        .focusable(true)
        .focus_selected(enabled)
        .h(22.0)
        .px(7.0)
        .radius(4.0)
        .fill(if enabled {
            theme.accent_amber_soft
        } else {
            theme.bg_canvas
        })
        .hover_fill(theme.bg_surface_hover)
        .border(
            1.0,
            if enabled {
                theme.accent_amber.alpha(0.55)
            } else {
                theme.border_subtle
            },
        )
        .items_center()
        .gap(5.0)
        .motion(motion::SNAPPY)
        .on_press(on_toggle)
        .child(
            el().key("viewport-safe-zones-dot")
                .size(5.0, 5.0)
                .radius(3.0)
                .fill(dot_color)
                .a11y_hidden(),
        )
        .child(
            text(copy.toggle_label)
                .font(DirectionCTheme::mono_tabular(
                    9.5,
                    if enabled { 700.0 } else { 500.0 },
                ))
                .color(if enabled {
                    theme.accent_amber
                } else {
                    theme.text_secondary
                }),
        )
}

/// Renders the compact localized HUD indicator badge shown while safe-zone guides are enabled.
pub fn view_safe_zone_indicator(
    theme: DirectionCTheme,
    catalog: &I18nCatalog,
    preset: Option<&ResolvedSafeZonePreset>,
) -> El {
    let copy = resolve_safe_zone_ui_copy(catalog, preset);
    let action_color = Color::srgb(ACTION_SAFE_SWATCH_HEX);
    let title_color = Color::srgb(TITLE_SAFE_SWATCH_HEX);

    col()
        .key(SAFE_ZONE_INDICATOR_KEY)
        .px(8.0)
        .py(5.0)
        .radius(6.0)
        .fill(Color::srgb(0x131315).alpha(0.86))
        .border(1.0, theme.border_strong)
        .gap(3.0)
        .child(
            text(copy.indicator_label)
                .key("viewport-safe-zone-preset-label")
                .font(DirectionCTheme::mono_tabular(9.5, 700.0))
                .color(theme.text_primary),
        )
        .child(
            row()
                .key("viewport-safe-zone-legend-row")
                .items_center()
                .gap(8.0)
                .child(
                    row()
                        .key("viewport-safe-zone-action-legend")
                        .items_center()
                        .gap(4.0)
                        .child(
                            el().key("viewport-safe-zone-action-swatch")
                                .size(6.0, 6.0)
                                .radius(3.0)
                                .fill(action_color)
                                .a11y_hidden(),
                        )
                        .child(
                            text(copy.action_label)
                                .font(DirectionCTheme::mono_tabular(9.0, 600.0))
                                .color(action_color),
                        ),
                )
                .child(
                    row()
                        .key("viewport-safe-zone-title-legend")
                        .items_center()
                        .gap(4.0)
                        .child(
                            el().key("viewport-safe-zone-title-swatch")
                                .size(6.0, 6.0)
                                .radius(3.0)
                                .fill(title_color)
                                .a11y_hidden(),
                        )
                        .child(
                            text(copy.title_label)
                                .font(DirectionCTheme::mono_tabular(9.0, 600.0))
                                .color(title_color),
                        ),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gcd_reduces_p1_and_custom_dimensions_cleanly() {
        assert_eq!(
            infer_preset_from_dimensions(1080, 1920).map(|p| p.aspect_ratio),
            Some("9:16".to_string())
        );
        assert_eq!(
            infer_preset_from_dimensions(1080, 1350).map(|p| p.aspect_ratio),
            Some("4:5".to_string())
        );
        assert_eq!(
            infer_preset_from_dimensions(1080, 1080).map(|p| p.aspect_ratio),
            Some("1:1".to_string())
        );
        assert_eq!(
            infer_preset_from_dimensions(1920, 1080).map(|p| p.aspect_ratio),
            Some("16:9".to_string())
        );
        assert_eq!(
            infer_preset_from_dimensions(640, 480).map(|p| p.aspect_ratio),
            Some("4:3".to_string())
        );
        assert!(infer_preset_from_dimensions(0, 100).is_none());
    }

    #[test]
    fn normalized_safe_rect_rejects_out_of_bounds_and_projects_exact_pixels() {
        let std_zones = SafeZoneRects::standard_90_80();
        assert!(std_zones.validate().is_ok());

        let px = std_zones
            .action_safe
            .to_pixel_rect([100.0, 50.0, 200.0, 400.0])
            .expect("valid pixel rect");
        assert!((px[0] - 110.0).abs() < 1e-4);
        assert!((px[1] - 70.0).abs() < 1e-4);
        assert!((px[2] - 180.0).abs() < 1e-4);
        assert!((px[3] - 360.0).abs() < 1e-4);

        let oob = NormalizedSafeRect {
            x: 0.6,
            y: 0.1,
            width: 0.5,
            height: 0.8,
        };
        assert!(oob.validate().is_err());
        assert!(oob.to_pixel_rect([0.0, 0.0, 200.0, 200.0]).is_none());
    }
}

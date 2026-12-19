use std::io;

use rune::{Color, El, Spring, Tx, el, row, text};
use rune_kit_core::{ControlSize, Kit, Tooltip, TooltipAppearance};
use serde::{Deserialize, Serialize};
use zonda_doc::{
    DEFAULT_MAX_JSON_DEPTH, ExportFormat, MAX_CANVAS_DIMENSION, Project, validate_identifier,
    validate_json_value_depth,
};
use zonda_render::GuideOverlayConfig;
use zonda_time::FrameRate;

use crate::i18n::{FluentArgs, I18nCatalog};
use crate::kit::{zonda_button_quiet, zonda_kit, zonda_tooltip_style};
use crate::theme::DirectionCTheme;
use crate::viewport::fit_canvas_rect_in_slot_with_zoom;

/// Canonical `Project.ext` namespace prefix for per-composition applied Platform Preset metadata.
pub const PLATFORM_PRESET_EXT_NAMESPACE: &str = "zonda.platform_preset";

/// Stable Rune element key for the viewport toolbar safe-zone guides toggle button.
pub const SAFE_ZONE_TOGGLE_BTN_KEY: &str = "btn-viewport-safe-zones";

/// Stable Rune element key for the active viewport safe-zone guide legend/indicator badge.
pub const SAFE_ZONE_INDICATOR_KEY: &str = "viewport-safe-zone-indicator";
/// Height of the safe-zone legend caption; equal to the viewport stage's top margin.
pub const SAFE_ZONE_INDICATOR_H: f32 = 12.0;

/// Canonical Command Palette action identifier for toggling viewport safe-zone guides.
pub const PALETTE_CMD_TOGGLE_SAFE_ZONES_ID: &str = "view.toggle_safe_zones";

const RECT_EPSILON: f32 = 1e-4;
const MAX_COMPOSITION_ID_BYTES: usize = 128;
const MAX_PRESET_ID_BYTES: usize = 128;
const MAX_LABEL_BYTES: usize = 256;
const MAX_ASPECT_RATIO_BYTES: usize = 32;
const MAX_PLATFORMS_PER_PRESET: usize = 32;
const MAX_EXT_METADATA_JSON_BYTES: usize = 64 * 1024;
const MAX_EXT_METADATA_NODES: usize = 4096;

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
        let out = [px as f32, py as f32, pw as f32, ph as f32];
        if !out.iter().all(|v| v.is_finite() && v.abs() <= 1e18_f32)
            || out[2] <= 0.0
            || out[3] <= 0.0
        {
            return None;
        }
        Some(out)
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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExportDefaults {
    format: ExportFormat,
    frame_rate: FrameRate,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAppliedPresetMetadata {
    preset_id: String,
    plugin_id: String,
    name: String,
    aspect_ratio: String,
    width: u32,
    height: u32,
    platforms: Vec<String>,
    export_defaults: RawExportDefaults,
    safe_zones: SafeZoneRects,
}

struct BoundedJsonBuffer {
    buf: Vec<u8>,
    limit: usize,
}

impl BoundedJsonBuffer {
    fn new(limit: usize) -> Self {
        Self {
            buf: Vec::new(),
            limit,
        }
    }
}

impl io::Write for BoundedJsonBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let next_len = self.buf.len().saturating_add(data.len());
        if next_len > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "preset metadata exceeds maximum allowed size",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn ensure_json_value_within_node_budget(
    value: &serde_json::Value,
    max_nodes: usize,
) -> Result<(), &'static str> {
    if max_nodes == 0 {
        return Err("preset metadata exceeds maximum JSON node budget");
    }
    let mut budget = max_nodes - 1;
    let mut stack = vec![value];
    while let Some(node) = stack.pop() {
        match node {
            serde_json::Value::Array(items) => {
                if items.len() > budget {
                    return Err("preset metadata exceeds maximum JSON node budget");
                }
                budget -= items.len();
                stack.extend(items.iter());
            }
            serde_json::Value::Object(map) => {
                if map.len() > budget {
                    return Err("preset metadata exceeds maximum JSON node budget");
                }
                budget -= map.len();
                stack.extend(map.values());
            }
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
    }
    Ok(())
}

fn is_forbidden_text_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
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
    if value.chars().any(is_forbidden_text_char) {
        return Err(SafeZoneError::InvalidField {
            field,
            reason: "field cannot contain control or Unicode bidirectional override characters",
        });
    }
    Ok(())
}

fn validate_preset_id(value: &str, field: &'static str) -> Result<(), SafeZoneError> {
    validate_safe_text(value, field, MAX_PRESET_ID_BYTES)?;
    if validate_identifier(value, field).is_err()
        || value.chars().any(char::is_whitespace)
        || value.contains("..")
    {
        return Err(SafeZoneError::InvalidField {
            field,
            reason: "identifier failed validation or contains whitespace, path separators, or traversal segments",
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
    if let Err(reason) = ensure_json_value_within_node_budget(value, MAX_EXT_METADATA_NODES) {
        return Err(SafeZoneError::MalformedMetadata {
            key,
            reason: reason.to_string(),
        });
    }
    if let Err(err) = validate_json_value_depth(value, DEFAULT_MAX_JSON_DEPTH) {
        return Err(SafeZoneError::MalformedMetadata {
            key,
            reason: err.to_string(),
        });
    }

    let mut bounded = BoundedJsonBuffer::new(MAX_EXT_METADATA_JSON_BYTES);
    serde_json::to_writer(&mut bounded, value).map_err(|err| SafeZoneError::MalformedMetadata {
        key: key.clone(),
        reason: err.to_string(),
    })?;

    let raw: RawAppliedPresetMetadata =
        serde_json::from_slice(&bounded.buf).map_err(|err| SafeZoneError::MalformedMetadata {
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
        platforms,
        export_defaults,
        safe_zones,
    } = raw;

    validate_preset_id(&preset_id, "applied_preset.preset_id")?;
    validate_preset_id(&plugin_id, "applied_preset.plugin_id")?;
    validate_safe_text(&name, "applied_preset.name", MAX_LABEL_BYTES)?;
    validate_safe_text(
        &aspect_ratio,
        "applied_preset.aspect_ratio",
        MAX_ASPECT_RATIO_BYTES,
    )?;
    if width == 0 || height == 0 || width > MAX_CANVAS_DIMENSION || height > MAX_CANVAS_DIMENSION {
        return Err(SafeZoneError::InvalidField {
            field: "applied_preset.dimensions",
            reason: "dimensions must be in 1..=MAX_CANVAS_DIMENSION",
        });
    }
    if platforms.is_empty() || platforms.len() > MAX_PLATFORMS_PER_PRESET {
        return Err(SafeZoneError::InvalidField {
            field: "applied_preset.platforms",
            reason: "platforms must list between 1 and 32 target platforms",
        });
    }
    for platform in &platforms {
        validate_safe_text(platform, "applied_preset.platforms", MAX_LABEL_BYTES)?;
    }
    let RawExportDefaults { format, frame_rate } = export_defaults;
    match format {
        ExportFormat::Png
        | ExportFormat::Jpg
        | ExportFormat::Webp
        | ExportFormat::Pdf
        | ExportFormat::Mp4 => {}
    }
    if frame_rate.validate().is_err() {
        return Err(SafeZoneError::InvalidField {
            field: "applied_preset.export_defaults.frame_rate",
            reason: "frame_rate numerator and denominator must be strictly positive",
        });
    }
    safe_zones.validate()?;

    Ok(Some(ResolvedSafeZonePreset {
        preset_id,
        name: Some(name),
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
    let aspect_ratio = format!("{rw}:{rh}");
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
/// `Project.ext["zonda.platform_preset.<composition_id>"]` metadata when its dimensions match
/// the active canvas and falling back safely to aspect-inferred standard 90% / 80% safe zones when
/// absent, tampered, or stale after a canvas resize.
pub fn resolve_composition_safe_zones(
    project: &Project,
    composition_id: &str,
    canvas_width: u32,
    canvas_height: u32,
) -> Option<ResolvedSafeZonePreset> {
    if let Ok(Some(applied)) = parse_applied_preset_metadata(project, composition_id)
        && applied.width == canvas_width
        && applied.height == canvas_height
    {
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
    let canvas_rect =
        fit_canvas_rect_in_slot_with_zoom(slot_rect, canvas_width, canvas_height, zoom)?;
    let action_safe_px = safe_zones.action_safe.to_pixel_rect(canvas_rect)?;
    let title_safe_px = safe_zones.title_safe.to_pixel_rect(canvas_rect)?;
    Some(ScaledSafeZoneOverlay {
        canvas_rect,
        action_safe_px,
        title_safe_px,
    })
}

/// Renders the localized viewport toolbar button that toggles safe-zone overlay guides on/off.
pub fn view_safe_zone_toggle_button<S: 'static>(
    theme: DirectionCTheme,
    catalog: &I18nCatalog,
    enabled: bool,
    on_toggle: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let kit = zonda_kit(&theme);
    let mut overlays = Vec::new();
    view_safe_zone_toggle_button_with_overlays(
        theme,
        catalog,
        enabled,
        on_toggle,
        &kit,
        &mut overlays,
        false,
    )
}

/// Renders the localized viewport toolbar safe-zone toggle button onto `rune-kit-core`'s
/// borderless square `Button`, with the shared `Kit` and root overlay layer for Wave 2
/// `shell.rs` wiring.
///
/// Hover tooltips use the kit button's `help` (Rune's `El::help`) for the stateless wrapper; a
/// stateful host that tracks hover/focus can also pass `tooltip_open` to mount the square
/// `rune-kit-core::Tooltip` built from `zonda_tooltip_style(&kit, TooltipAppearance::Compact)`
/// into `overlays`.
pub(crate) fn view_safe_zone_toggle_button_with_overlays<S: 'static>(
    theme: DirectionCTheme,
    catalog: &I18nCatalog,
    enabled: bool,
    on_toggle: impl Fn(&mut S, &mut Tx) + 'static,
    kit: &Kit,
    overlays: &mut Vec<El>,
    tooltip_open: bool,
) -> El {
    let toggle_label = catalog.lookup("viewport-safe-zones-toggle");
    let toggle_tooltip = catalog.lookup("viewport-safe-zones-toggle-tooltip");
    let toggle_aria = catalog.lookup("viewport-safe-zones-toggle-aria");
    let tooltip_text = toggle_tooltip.clone();

    let visible_label = toggle_label.clone();
    let button = zonda_button_quiet(toggle_aria, kit)
        .control_size(ControlSize::Regular)
        .help(toggle_tooltip)
        .skin_with(move |mut skin| {
            skin.fill = if enabled {
                theme.bg_surface_raised
            } else {
                theme.bg_canvas
            };
            skin.hover = theme.bg_surface_hover;
            skin.pressed = theme.bg_surface_hover;
            let ink = if enabled {
                theme.accent_amber
            } else {
                theme.text_secondary
            };
            skin.ink = ink;
            skin.icon = ink;
            skin
        })
        .label_with(move |_font, _ink| {
            text(visible_label.clone())
                .font(DirectionCTheme::sans(
                    11.5,
                    if enabled { 600.0 } else { 500.0 },
                ))
                .color(if enabled {
                    theme.accent_amber
                } else {
                    theme.text_secondary
                })
        })
        .on_press(on_toggle)
        .build(kit)
        .key(SAFE_ZONE_TOGGLE_BTN_KEY)
        .px(8.0)
        .focus_selected(enabled)
        .motion(Spring::NONE);

    if tooltip_open {
        let tooltip_style = zonda_tooltip_style(kit, TooltipAppearance::Compact);
        Tooltip::new("safe-zone-toggle-tooltip")
            .trigger(button)
            .text(kit, tooltip_text)
            .appearance(TooltipAppearance::Compact)
            .open(true)
            .render(&tooltip_style, overlays)
    } else {
        button
    }
}

/// Formats the localized HUD heading for the active safe-zone preset, falling back to the
/// localized generic safe-zones label rather than a hardcoded aspect ratio when `preset` is `None`.
pub fn format_safe_zone_indicator_label(
    catalog: &I18nCatalog,
    preset: Option<&ResolvedSafeZonePreset>,
) -> String {
    match preset {
        Some(p) => {
            let mut preset_args = FluentArgs::new();
            preset_args.set("preset", p.aspect_ratio.as_str());
            catalog.lookup_args("viewport-safe-zones-indicator", &preset_args)
        }
        None => catalog.lookup("viewport-safe-zones-toggle"),
    }
}

/// Renders the compact localized HUD indicator badge shown while safe-zone guides are enabled.
pub fn view_safe_zone_indicator(
    theme: DirectionCTheme,
    catalog: &I18nCatalog,
    preset: Option<&ResolvedSafeZonePreset>,
) -> El {
    let action_label = catalog.lookup("viewport-safe-zones-action-label");
    let title_label = catalog.lookup("viewport-safe-zones-title-label");
    let indicator_label = format_safe_zone_indicator_label(catalog, preset);

    let action_color = Color::srgb(ACTION_SAFE_SWATCH_HEX);
    let title_color = Color::srgb(TITLE_SAFE_SWATCH_HEX);

    // A one-line caption, 12pt tall, sized to sit inside the stage's top margin: the picture
    // never enters that margin, so the legend never covers artwork and toggling it moves nothing.
    row()
        .key(SAFE_ZONE_INDICATOR_KEY)
        .h(SAFE_ZONE_INDICATOR_H)
        .items_center()
        .gap(10.0)
        .child(
            text(indicator_label)
                .key("viewport-safe-zone-preset-label")
                .max_w(120.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(9.0, 600.0).lh(SAFE_ZONE_INDICATOR_H))
                .color(theme.text_secondary),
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
                                .fill(action_color)
                                .a11y_hidden(),
                        )
                        .child(
                            text(action_label)
                                .font(
                                    DirectionCTheme::mono_tabular(9.0, 600.0)
                                        .lh(SAFE_ZONE_INDICATOR_H),
                                )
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
                                .fill(title_color)
                                .a11y_hidden(),
                        )
                        .child(
                            text(title_label)
                                .font(
                                    DirectionCTheme::mono_tabular(9.0, 600.0)
                                        .lh(SAFE_ZONE_INDICATOR_H),
                                )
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
    fn normalized_safe_rect_rejects_out_of_bounds_and_overflowing_f32_rects() {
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

        // Overflowing f64 -> f32 addition must return None rather than infinity.
        assert!(
            std_zones
                .action_safe
                .to_pixel_rect([f32::MAX, 0.0, f32::MAX, 100.0])
                .is_none()
        );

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

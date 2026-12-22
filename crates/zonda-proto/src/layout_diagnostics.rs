use serde::{Deserialize, Serialize};
use zonda_doc::{
    EvaluatedCaptionLayer, EvaluatedFrame, EvaluatedImageLayer, EvaluatedLayer, EvaluatedScene,
    EvaluatedShapeLayer, EvaluatedTextLayer, EvaluatedVideoLayer, EvaluatedVisualSource,
    FontFallback,
    MAX_CANVAS_DIMENSION, MAX_CAPTION_SCALE, MAX_CAPTION_WORDS_PER_LINE, MAX_FONT_FAMILY_BYTES,
    MAX_FONT_SIZE, MAX_FONT_WEIGHT, MAX_TEXT_LAYER_BYTES, MIN_CAPTION_SCALE, MIN_FONT_SIZE,
    MIN_FONT_WEIGHT, TextMeasurement, TextStyle, Transform2D, validate_bcp47_language_tag,
    validate_identifier,
};

use crate::error::ProtoError;

/// Maximum number of [`LayoutDiagnostic`] entries returned in a single [`LayoutDiagnosticReport`].
pub const MAX_LAYOUT_DIAGNOSTICS: usize = 64;

/// Default proportional safe text margin inset from each canvas edge (5%).
pub const DEFAULT_TEXT_SAFE_MARGIN_RATIO: f32 = 0.05;

/// Default minimum intersection-to-smaller-area overlap ratio required to flag a
/// [`LayoutDiagnostic::TextShapeCollision`] between two visible text layers (25%).
pub const DEFAULT_COLLISION_OVERLAP_RATIO: f32 = 0.25;

const ZONE_EPSILON: f32 = 1e-4;
const DIAGNOSTIC_PIXEL_EPSILON: f32 = 1e-3;
const FULL_BLEED_AREA_RATIO: f64 = 0.95;
const MIN_COLLISION_AREA_PX: f64 = 1.0;
const DIRECT_COLLISION_THRESHOLD: usize = 256;
const MAX_COLLISION_PAIR_CHECKS: usize = 65_536;
const MAX_DIAG_LAYER_ID_BYTES: usize = 1_024;
const MAX_TEXT_LINES: usize = 2_048;

/// Canvas boundary edge exceeded by an [`LayoutDiagnostic::OutOfBounds`] layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasEdge {
    Left,
    Right,
    Top,
    Bottom,
}

/// Safe-zone rectangle kind checked for [`LayoutDiagnostic::SafeZoneViolation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeZoneKind {
    ActionSafe,
    TitleSafe,
}

/// Generic normalized rectangle `[x, y, width, height]` in `[0.0, 1.0]` canvas coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedZoneRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl NormalizedZoneRect {
    /// Validates that coordinates are finite, non-negative in origin, positive in size, and within
    /// `[0.0, 1.0]` canvas bounds.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            x,
            y,
            width,
            height,
        } = *self;
        if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
            return Err(ProtoError::InvalidField {
                field: "safe_zone",
                reason: "normalized zone rectangle coordinates must be finite",
            });
        }
        if x < 0.0 || y < 0.0 || width <= 0.0 || height <= 0.0 {
            return Err(ProtoError::InvalidField {
                field: "safe_zone",
                reason: "normalized zone rectangle must have non-negative origin and positive dimensions",
            });
        }
        if x + width > 1.0 + ZONE_EPSILON || y + height > 1.0 + ZONE_EPSILON {
            return Err(ProtoError::InvalidField {
                field: "safe_zone",
                reason: "normalized zone rectangle must remain within [0.0, 1.0] bounds",
            });
        }
        Ok(())
    }
}

/// Generic normalized action-safe and title-safe bounds supplied to the layout diagnostics engine
/// from an active Platform Preset (keeping `zonda-doc` Core free of platform/marketing nouns).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafeZoneBounds {
    pub action_safe: NormalizedZoneRect,
    pub title_safe: NormalizedZoneRect,
}

impl SafeZoneBounds {
    /// Canonical centered 90% action-safe and 80% title-safe normalized rectangles.
    pub const fn standard_90_80() -> Self {
        Self {
            action_safe: NormalizedZoneRect {
                x: 0.05,
                y: 0.05,
                width: 0.90,
                height: 0.90,
            },
            title_safe: NormalizedZoneRect {
                x: 0.10,
                y: 0.10,
                width: 0.80,
                height: 0.80,
            },
        }
    }

    /// Validates both action-safe and title-safe normalized rectangles.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            action_safe,
            title_safe,
        } = self;
        action_safe.validate()?;
        title_safe.validate()?;
        Ok(())
    }
}

/// Deterministic, typed layout diagnostic finding with exact pixel deltas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayoutDiagnostic {
    /// Text rendered in `resolved` because the Project has no usable font named `requested`, or
    /// because that font lacks some of the characters.
    FontFallback {
        layer_id: String,
        requested: String,
        resolved: String,
    },
    TextOverflow {
        layer_id: String,
        overflow_x_px: f32,
        overflow_y_px: f32,
    },
    OutOfBounds {
        layer_id: String,
        edge: CanvasEdge,
        overshoot_px: f32,
    },
    SafeZoneViolation {
        layer_id: String,
        zone_kind: SafeZoneKind,
        overlap_px: f32,
    },
    TextShapeCollision {
        layer_id: String,
        other_layer_id: String,
        overlap_area_px: f32,
        overlap_ratio: f32,
    },
}

impl LayoutDiagnostic {
    /// Returns the primary `layer_id` associated with this diagnostic finding.
    pub fn layer_id(&self) -> &str {
        match self {
            Self::FontFallback { layer_id, .. }
            | Self::TextOverflow { layer_id, .. }
            | Self::OutOfBounds { layer_id, .. }
            | Self::SafeZoneViolation { layer_id, .. }
            | Self::TextShapeCollision { layer_id, .. } => layer_id.as_str(),
        }
    }

    /// Exhaustively validates all identifiers and numeric invariants of this diagnostic.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::FontFallback {
                layer_id,
                requested,
                resolved,
            } => {
                validate_diag_layer_id(layer_id, "layout_diagnostic.layer_id")?;
                for (family, field) in [
                    (requested, "layout_diagnostic.requested"),
                    (resolved, "layout_diagnostic.resolved"),
                ] {
                    if family.trim().is_empty() || family.len() > MAX_FONT_FAMILY_BYTES {
                        return Err(ProtoError::InvalidField {
                            field,
                            reason: "font family must be non-empty and within MAX_FONT_FAMILY_BYTES",
                        });
                    }
                }
                Ok(())
            }
            Self::TextOverflow {
                layer_id,
                overflow_x_px,
                overflow_y_px,
            } => {
                validate_diag_layer_id(layer_id, "layout_diagnostic.layer_id")?;
                if !overflow_x_px.is_finite()
                    || !overflow_y_px.is_finite()
                    || *overflow_x_px < 0.0
                    || *overflow_y_px < 0.0
                {
                    return Err(ProtoError::InvalidField {
                        field: "layout_diagnostic.overflow",
                        reason: "text overflow pixel deltas must be finite and non-negative",
                    });
                }
                if *overflow_x_px <= 0.0 && *overflow_y_px <= 0.0 {
                    return Err(ProtoError::InvalidField {
                        field: "layout_diagnostic.overflow",
                        reason: "text overflow must report at least one strictly positive delta",
                    });
                }
                Ok(())
            }
            Self::OutOfBounds {
                layer_id,
                edge,
                overshoot_px,
            } => {
                validate_diag_layer_id(layer_id, "layout_diagnostic.layer_id")?;
                match edge {
                    CanvasEdge::Left
                    | CanvasEdge::Right
                    | CanvasEdge::Top
                    | CanvasEdge::Bottom => {}
                }
                if !overshoot_px.is_finite() || *overshoot_px <= 0.0 {
                    return Err(ProtoError::InvalidField {
                        field: "layout_diagnostic.overshoot_px",
                        reason: "out-of-bounds overshoot_px must be finite and strictly positive",
                    });
                }
                Ok(())
            }
            Self::SafeZoneViolation {
                layer_id,
                zone_kind,
                overlap_px,
            } => {
                validate_diag_layer_id(layer_id, "layout_diagnostic.layer_id")?;
                match zone_kind {
                    SafeZoneKind::ActionSafe | SafeZoneKind::TitleSafe => {}
                }
                if !overlap_px.is_finite() || *overlap_px <= 0.0 {
                    return Err(ProtoError::InvalidField {
                        field: "layout_diagnostic.overlap_px",
                        reason: "safe-zone overlap_px must be finite and strictly positive",
                    });
                }
                Ok(())
            }
            Self::TextShapeCollision {
                layer_id,
                other_layer_id,
                overlap_area_px,
                overlap_ratio,
            } => {
                validate_diag_layer_id(layer_id, "layout_diagnostic.layer_id")?;
                validate_diag_layer_id(other_layer_id, "layout_diagnostic.other_layer_id")?;
                if layer_id == other_layer_id {
                    return Err(ProtoError::InvalidField {
                        field: "layout_diagnostic.other_layer_id",
                        reason: "collision must reference two distinct layers",
                    });
                }
                if !overlap_area_px.is_finite() || *overlap_area_px <= 0.0 {
                    return Err(ProtoError::InvalidField {
                        field: "layout_diagnostic.overlap_area_px",
                        reason: "collision overlap_area_px must be finite and strictly positive",
                    });
                }
                if !overlap_ratio.is_finite() || *overlap_ratio <= 0.0 || *overlap_ratio > 1.0 {
                    return Err(ProtoError::InvalidField {
                        field: "layout_diagnostic.overlap_ratio",
                        reason: "collision overlap_ratio must be finite and within (0.0, 1.0]",
                    });
                }
                Ok(())
            }
        }
    }
}

/// Bounded, deterministic report of layout diagnostics for a single evaluated Page or timed frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayoutDiagnosticReport {
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub diagnostics: Vec<LayoutDiagnostic>,
    pub truncated: bool,
    pub total_count: usize,
}

impl LayoutDiagnosticReport {
    /// Validates canvas bounds, bounded diagnostic counts, truncation consistency, and every item.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            canvas_width,
            canvas_height,
            diagnostics,
            truncated,
            total_count,
        } = self;

        if *canvas_width == 0
            || *canvas_height == 0
            || *canvas_width > MAX_CANVAS_DIMENSION
            || *canvas_height > MAX_CANVAS_DIMENSION
        {
            return Err(ProtoError::InvalidField {
                field: "layout_diagnostic_report.canvas",
                reason: "canvas dimensions must be within 1..=MAX_CANVAS_DIMENSION",
            });
        }
        if diagnostics.len() > MAX_LAYOUT_DIAGNOSTICS {
            return Err(ProtoError::InvalidField {
                field: "layout_diagnostic_report.diagnostics",
                reason: "diagnostics exceed MAX_LAYOUT_DIAGNOSTICS",
            });
        }
        if *truncated {
            if *total_count < diagnostics.len() {
                return Err(ProtoError::InvalidField {
                    field: "layout_diagnostic_report.total_count",
                    reason: "truncated report must have total_count >= diagnostics.len()",
                });
            }
        } else if *total_count != diagnostics.len() {
            return Err(ProtoError::InvalidField {
                field: "layout_diagnostic_report.total_count",
                reason: "non-truncated report must have total_count == diagnostics.len()",
            });
        }
        for diag in diagnostics {
            diag.validate()?;
        }
        Ok(())
    }

    /// Returns `true` when at least one layout diagnostic was detected.
    pub fn has_errors(&self) -> bool {
        !self.diagnostics.is_empty()
    }
}

/// Configuration controlling safe-zone checks, proportional safe text margin, overlap threshold,
/// and diagnostic count cap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutDiagnosticsConfig {
    pub safe_zones: Option<SafeZoneBounds>,
    pub text_safe_margin_ratio: f32,
    pub collision_overlap_ratio: f32,
    pub max_diagnostics: usize,
}

impl Default for LayoutDiagnosticsConfig {
    fn default() -> Self {
        Self {
            safe_zones: None,
            text_safe_margin_ratio: DEFAULT_TEXT_SAFE_MARGIN_RATIO,
            collision_overlap_ratio: DEFAULT_COLLISION_OVERLAP_RATIO,
            max_diagnostics: MAX_LAYOUT_DIAGNOSTICS,
        }
    }
}

impl LayoutDiagnosticsConfig {
    /// Validates every threshold and bound in this configuration.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            safe_zones,
            text_safe_margin_ratio,
            collision_overlap_ratio,
            max_diagnostics,
        } = *self;

        if let Some(zones) = safe_zones {
            zones.validate()?;
        }
        if !text_safe_margin_ratio.is_finite()
            || text_safe_margin_ratio < 0.0
            || text_safe_margin_ratio >= 0.5
        {
            return Err(ProtoError::InvalidField {
                field: "layout_diagnostics_config.text_safe_margin_ratio",
                reason: "text_safe_margin_ratio must be finite and within [0.0, 0.5)",
            });
        }
        if !collision_overlap_ratio.is_finite()
            || collision_overlap_ratio <= 0.0
            || collision_overlap_ratio > 1.0
        {
            return Err(ProtoError::InvalidField {
                field: "layout_diagnostics_config.collision_overlap_ratio",
                reason: "collision_overlap_ratio must be finite and within (0.0, 1.0]",
            });
        }
        if max_diagnostics == 0 || max_diagnostics > MAX_LAYOUT_DIAGNOSTICS {
            return Err(ProtoError::InvalidField {
                field: "layout_diagnostics_config.max_diagnostics",
                reason: "max_diagnostics must be within 1..=MAX_LAYOUT_DIAGNOSTICS",
            });
        }
        Ok(())
    }
}

/// Purely evaluates deterministic layout diagnostics for a static [`EvaluatedScene`] using an
/// injected `measure_text` callback (e.g., Parley in `zonda-render`).
pub fn evaluate_scene_layout_diagnostics<F>(
    scene: &EvaluatedScene,
    config: &LayoutDiagnosticsConfig,
    measure_text: F,
) -> Result<LayoutDiagnosticReport, ProtoError>
where
    F: FnMut(&str, &str, &TextStyle) -> Result<[f32; 2], ProtoError>,
{
    let mut measure_text = sizes_only(measure_text);
    let mut measurers = LayoutMeasurers {
        measure_text: &mut measure_text,
        measure_caption: None,
    };
    evaluate_layers_layout_diagnostics(
        scene.canvas_width,
        scene.canvas_height,
        &scene.layers,
        config,
        &mut measurers,
    )
}

/// Purely evaluates deterministic layout diagnostics for a static [`EvaluatedScene`] using
/// dedicated `measure_text` and `measure_caption` callbacks.
pub fn evaluate_scene_layout_diagnostics_with_captions<FT, FC>(
    scene: &EvaluatedScene,
    config: &LayoutDiagnosticsConfig,
    mut measure_text: FT,
    mut measure_caption: FC,
) -> Result<LayoutDiagnosticReport, ProtoError>
where
    FT: FnMut(&str, &str, &TextStyle) -> Result<TextMeasurement, ProtoError>,
    FC: FnMut(&EvaluatedCaptionLayer) -> Result<TextMeasurement, ProtoError>,
{
    let mut measurers = LayoutMeasurers {
        measure_text: &mut measure_text,
        measure_caption: Some(&mut measure_caption),
    };
    evaluate_layers_layout_diagnostics(
        scene.canvas_width,
        scene.canvas_height,
        &scene.layers,
        config,
        &mut measurers,
    )
}

/// Purely evaluates deterministic layout diagnostics for a static or timed [`EvaluatedFrame`]
/// using an injected `measure_text` callback (e.g., Parley in `zonda-render`).
pub fn evaluate_frame_layout_diagnostics<F>(
    frame: &EvaluatedFrame,
    config: &LayoutDiagnosticsConfig,
    measure_text: F,
) -> Result<LayoutDiagnosticReport, ProtoError>
where
    F: FnMut(&str, &str, &TextStyle) -> Result<[f32; 2], ProtoError>,
{
    let mut measure_text = sizes_only(measure_text);
    let mut measurers = LayoutMeasurers {
        measure_text: &mut measure_text,
        measure_caption: None,
    };
    evaluate_layers_layout_diagnostics(
        frame.canvas_width,
        frame.canvas_height,
        &frame.layers,
        config,
        &mut measurers,
    )
}

/// Purely evaluates deterministic layout diagnostics for a static or timed [`EvaluatedFrame`]
/// using dedicated `measure_text` and `measure_caption` callbacks so per-word animated caption
/// `scale` and `font_weight` shaping matches the renderer exactly.
pub fn evaluate_frame_layout_diagnostics_with_captions<FT, FC>(
    frame: &EvaluatedFrame,
    config: &LayoutDiagnosticsConfig,
    mut measure_text: FT,
    mut measure_caption: FC,
) -> Result<LayoutDiagnosticReport, ProtoError>
where
    FT: FnMut(&str, &str, &TextStyle) -> Result<TextMeasurement, ProtoError>,
    FC: FnMut(&EvaluatedCaptionLayer) -> Result<TextMeasurement, ProtoError>,
{
    let mut measurers = LayoutMeasurers {
        measure_text: &mut measure_text,
        measure_caption: Some(&mut measure_caption),
    };
    evaluate_layers_layout_diagnostics(
        frame.canvas_width,
        frame.canvas_height,
        &frame.layers,
        config,
        &mut measurers,
    )
}

/// Adapts a callback that cannot tell whether a font family resolved.
fn sizes_only(
    mut measure_text: impl FnMut(&str, &str, &TextStyle) -> Result<[f32; 2], ProtoError>,
) -> impl FnMut(&str, &str, &TextStyle) -> Result<TextMeasurement, ProtoError> {
    move |text, language, style| measure_text(text, language, style).map(TextMeasurement::from)
}

type TextMeasureCallback<'a> =
    dyn FnMut(&str, &str, &TextStyle) -> Result<TextMeasurement, ProtoError> + 'a;
type CaptionMeasureCallback<'a> =
    dyn FnMut(&EvaluatedCaptionLayer) -> Result<TextMeasurement, ProtoError> + 'a;

struct LayoutMeasurers<'a> {
    measure_text: &'a mut TextMeasureCallback<'a>,
    measure_caption: Option<&'a mut CaptionMeasureCallback<'a>>,
}

impl LayoutMeasurers<'_> {
    fn measure_text(
        &mut self,
        text: &str,
        language: &str,
        style: &TextStyle,
    ) -> Result<TextMeasurement, ProtoError> {
        (self.measure_text)(text, language, style)
    }

    fn measure_caption(
        &mut self,
        cap: &EvaluatedCaptionLayer,
    ) -> Result<TextMeasurement, ProtoError> {
        validate_caption_bounds(cap)?;
        match self.measure_caption.as_mut() {
            Some(caption_measurer) => caption_measurer(cap),
            None => {
                let mut measure_size = |text: &str, language: &str, style: &TextStyle| {
                    (self.measure_text)(text, language, style).map(|measured| measured.size)
                };
                let size = measure_caption_via_text_callback(cap, &mut measure_size)?;
                Ok(TextMeasurement {
                    visual_bounds: cap.estimate_visual_bounds(size),
                    ..TextMeasurement::from(size)
                })
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Aabb {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

impl Aabb {
    fn width(&self) -> f64 {
        (self.max_x - self.min_x).max(0.0)
    }

    fn height(&self) -> f64 {
        (self.max_y - self.min_y).max(0.0)
    }

    fn area(&self) -> f64 {
        self.width() * self.height()
    }
}

struct MeasuredTextBox {
    layer_id: String,
    aabb: Aabb,
    transition_group: Option<usize>,
}

struct DiagnosticCollector {
    diagnostics: Vec<LayoutDiagnostic>,
    max_diagnostics: usize,
    total_count: usize,
    truncated: bool,
}

impl DiagnosticCollector {
    fn new(max_diagnostics: usize) -> Self {
        Self {
            diagnostics: Vec::with_capacity(max_diagnostics.min(MAX_LAYOUT_DIAGNOSTICS)),
            max_diagnostics,
            total_count: 0,
            truncated: false,
        }
    }

    fn push(&mut self, diag: LayoutDiagnostic) {
        self.total_count = self.total_count.saturating_add(1);
        if self.diagnostics.len() < self.max_diagnostics {
            self.diagnostics.push(diag);
        } else {
            self.truncated = true;
        }
    }

    fn mark_truncated(&mut self) {
        self.truncated = true;
    }

    fn is_truncated(&self) -> bool {
        self.truncated || self.total_count > self.max_diagnostics
    }
}

struct DiagnosticsEvalContext<'a, 'm> {
    canvas_w: f64,
    canvas_h: f64,
    config: &'a LayoutDiagnosticsConfig,
    measurers: &'a mut LayoutMeasurers<'m>,
    collector: DiagnosticCollector,
    text_boxes: Vec<MeasuredTextBox>,
}

fn evaluate_layers_layout_diagnostics(
    canvas_width: u32,
    canvas_height: u32,
    layers: &[EvaluatedLayer],
    config: &LayoutDiagnosticsConfig,
    measurers: &mut LayoutMeasurers<'_>,
) -> Result<LayoutDiagnosticReport, ProtoError> {
    config.validate()?;
    if canvas_width == 0
        || canvas_height == 0
        || canvas_width > MAX_CANVAS_DIMENSION
        || canvas_height > MAX_CANVAS_DIMENSION
    {
        return Err(ProtoError::InvalidField {
            field: "layout_diagnostics.canvas",
            reason: "canvas dimensions must be within 1..=MAX_CANVAS_DIMENSION",
        });
    }

    let mut ctx = DiagnosticsEvalContext {
        canvas_w: f64::from(canvas_width),
        canvas_h: f64::from(canvas_height),
        config,
        measurers,
        collector: DiagnosticCollector::new(config.max_diagnostics),
        text_boxes: Vec::new(),
    };
    let mut next_transition_group: usize = 0;

    for layer in layers {
        match layer {
            EvaluatedLayer::Audio(_) => {}
            EvaluatedLayer::Image(img) => {
                evaluate_image_layer(img, &mut ctx)?;
            }
            EvaluatedLayer::Video(vid) => {
                evaluate_video_layer(vid, &mut ctx)?;
            }
            EvaluatedLayer::Text(txt) => {
                evaluate_text_layer(txt, &mut ctx, None)?;
            }
            EvaluatedLayer::Caption(cap) => {
                evaluate_caption_layer(cap, &mut ctx, None)?;
            }
            EvaluatedLayer::Shape(shp) => {
                evaluate_shape_layer(shp, &mut ctx)?;
            }
            EvaluatedLayer::Filtered(filtered) => {
                evaluate_visual_source(&filtered.source, &mut ctx, None)?;
            }
            EvaluatedLayer::Transition(tr) => {
                let group = next_transition_group;
                next_transition_group = next_transition_group.saturating_add(1);
                evaluate_visual_source(&tr.from.source, &mut ctx, Some(group))?;
                evaluate_visual_source(&tr.to.source, &mut ctx, Some(group))?;
            }
        }
    }

    // Bounded pairwise text-vs-text substantial overlap heuristic.
    detect_text_shape_collisions(&ctx.text_boxes, ctx.config, &mut ctx.collector);

    let truncated = ctx.collector.is_truncated();
    let total_count = ctx.collector.total_count;
    let report = LayoutDiagnosticReport {
        canvas_width,
        canvas_height,
        diagnostics: ctx.collector.diagnostics,
        truncated,
        total_count,
    };
    report.validate()?;
    Ok(report)
}

fn check_text_box_pair_collision(
    first: &MeasuredTextBox,
    second: &MeasuredTextBox,
    config: &LayoutDiagnosticsConfig,
    collector: &mut DiagnosticCollector,
) {
    if first.layer_id == second.layer_id {
        return;
    }
    if let (Some(ga), Some(gb)) = (first.transition_group, second.transition_group)
        && ga == gb
    {
        return;
    }
    let ix0 = first.aabb.min_x.max(second.aabb.min_x);
    let iy0 = first.aabb.min_y.max(second.aabb.min_y);
    let ix1 = first.aabb.max_x.min(second.aabb.max_x);
    let iy1 = first.aabb.max_y.min(second.aabb.max_y);
    let iw = (ix1 - ix0).max(0.0);
    let ih = (iy1 - iy0).max(0.0);
    let overlap_area = iw * ih;
    let min_area = first.aabb.area().min(second.aabb.area());
    if overlap_area <= MIN_COLLISION_AREA_PX || min_area <= 0.0 {
        return;
    }
    let ratio = (overlap_area / min_area).clamp(0.0, 1.0);
    if ratio + 1e-6 >= f64::from(config.collision_overlap_ratio) {
        let area_f32 = clean_positive(overlap_area);
        let ratio_f32 = (ratio as f32).clamp(f32::MIN_POSITIVE, 1.0);
        if area_f32 > 0.0 && ratio_f32.is_finite() {
            collector.push(LayoutDiagnostic::TextShapeCollision {
                layer_id: first.layer_id.clone(),
                other_layer_id: second.layer_id.clone(),
                overlap_area_px: area_f32,
                overlap_ratio: ratio_f32,
            });
        }
    }
}

fn detect_text_shape_collisions(
    text_boxes: &[MeasuredTextBox],
    config: &LayoutDiagnosticsConfig,
    collector: &mut DiagnosticCollector,
) {
    if text_boxes.len() < 2 || collector.is_truncated() {
        return;
    }

    if text_boxes.len() <= DIRECT_COLLISION_THRESHOLD {
        'direct: for (i, a) in text_boxes.iter().enumerate() {
            let Some(rest) = text_boxes.get(i.saturating_add(1)..) else {
                continue;
            };
            for b in rest {
                check_text_box_pair_collision(a, b, config, collector);
                if collector.is_truncated() {
                    break 'direct;
                }
            }
        }
        return;
    }

    // For large untrusted scenes, sweep-and-prune along the axis with lower average normalized
    // box density and enforce a hard pairwise check budget so crafted inputs cannot cause O(N^2)
    // CPU blowups.
    let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut sum_w, mut sum_h) = (0.0_f64, 0.0_f64);
    for b in text_boxes {
        min_x = min_x.min(b.aabb.min_x);
        max_x = max_x.max(b.aabb.max_x);
        min_y = min_y.min(b.aabb.min_y);
        max_y = max_y.max(b.aabb.max_y);
        sum_w += b.aabb.width();
        sum_h += b.aabb.height();
    }
    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let sweep_y = (sum_h / span_y) < (sum_w / span_x);

    let mut order: Vec<usize> = (0..text_boxes.len()).collect();
    order.sort_by(|&ia, &ib| {
        let key = |idx: usize| -> f64 {
            text_boxes.get(idx).map_or(0.0, |b| {
                if sweep_y { b.aabb.min_y } else { b.aabb.min_x }
            })
        };
        key(ia)
            .total_cmp(&key(ib))
            .then_with(|| ia.cmp(&ib))
    });

    let mut pair_checks: usize = 0;
    'sweep: for (pos, &idx_a) in order.iter().enumerate() {
        let Some(a) = text_boxes.get(idx_a) else {
            continue;
        };
        let a_end = if sweep_y { a.aabb.max_y } else { a.aabb.max_x };
        let Some(rest) = order.get(pos.saturating_add(1)..) else {
            continue;
        };
        for &idx_b in rest {
            let Some(b) = text_boxes.get(idx_b) else {
                continue;
            };
            let b_start = if sweep_y { b.aabb.min_y } else { b.aabb.min_x };
            if b_start >= a_end {
                break;
            }
            if pair_checks >= MAX_COLLISION_PAIR_CHECKS {
                collector.mark_truncated();
                break 'sweep;
            }
            pair_checks = pair_checks.saturating_add(1);
            let (first, second) = if idx_a < idx_b { (a, b) } else { (b, a) };
            check_text_box_pair_collision(first, second, config, collector);
            if collector.is_truncated() {
                break 'sweep;
            }
        }
    }
}

fn evaluate_visual_source(
    source: &EvaluatedVisualSource,
    ctx: &mut DiagnosticsEvalContext<'_, '_>,
    transition_group: Option<usize>,
) -> Result<(), ProtoError> {
    match source {
        EvaluatedVisualSource::Image(img) => evaluate_image_layer(img, ctx),
        EvaluatedVisualSource::Video(vid) => evaluate_video_layer(vid, ctx),
        EvaluatedVisualSource::Text(txt) => evaluate_text_layer(txt, ctx, transition_group),
        EvaluatedVisualSource::Caption(cap) => evaluate_caption_layer(cap, ctx, transition_group),
        EvaluatedVisualSource::Shape(shp) => evaluate_shape_layer(shp, ctx),
    }
}

fn evaluate_shape_layer(
    shp: &EvaluatedShapeLayer,
    ctx: &mut DiagnosticsEvalContext<'_, '_>,
) -> Result<(), ProtoError> {
    if !is_visible_opacity(shp.opacity)? {
        return Ok(());
    }
    validate_diag_layer_id(&shp.layer_id, "shape_layer.layer_id")?;
    shp.shape.geometry.validate().map_err(|_| ProtoError::InvalidField {
        field: "shape_layer.geometry",
        reason: "shape geometry must be finite, positive, and within canvas bounds",
    })?;
    if let Some(stroke) = &shp.shape.stroke {
        stroke.validate().map_err(|_| ProtoError::InvalidField {
            field: "shape_layer.stroke",
            reason: "shape stroke must have a finite, positive, and bounded width and a valid color",
        })?;
    }
    // A horizontal or vertical Line without a stroke has no height or no width.
    let [width, height] = shp.shape.painted_size();
    let aabb = compute_rect_aabb(centered_rect(width, height), shp.transform)?;
    push_out_of_bounds(&shp.layer_id, aabb, ctx);
    push_foreground_safe_zone(&shp.layer_id, aabb, ctx);
    Ok(())
}

fn evaluate_image_layer(
    img: &EvaluatedImageLayer,
    ctx: &mut DiagnosticsEvalContext<'_, '_>,
) -> Result<(), ProtoError> {
    if !is_visible_opacity(img.opacity)? {
        return Ok(());
    }
    validate_diag_layer_id(&img.layer_id, "image_layer.layer_id")?;
    if img.source_width == 0 || img.source_height == 0 {
        return Err(ProtoError::InvalidField {
            field: "image_layer.dimensions",
            reason: "image layer dimensions must be strictly positive",
        });
    }
    let aabb = compute_layer_aabb(
        [img.source_width as f32, img.source_height as f32],
        img.transform,
    )?;
    push_out_of_bounds(&img.layer_id, aabb, ctx);
    push_foreground_safe_zone(&img.layer_id, aabb, ctx);
    Ok(())
}

fn evaluate_video_layer(
    vid: &EvaluatedVideoLayer,
    ctx: &mut DiagnosticsEvalContext<'_, '_>,
) -> Result<(), ProtoError> {
    if !is_visible_opacity(vid.opacity)? {
        return Ok(());
    }
    validate_diag_layer_id(&vid.clip_id, "video_layer.clip_id")?;
    if vid.source_width == 0 || vid.source_height == 0 {
        return Err(ProtoError::InvalidField {
            field: "video_layer.dimensions",
            reason: "video layer dimensions must be strictly positive",
        });
    }
    let aabb = compute_layer_aabb(
        [vid.source_width as f32, vid.source_height as f32],
        vid.transform,
    )?;
    push_out_of_bounds(&vid.clip_id, aabb, ctx);
    push_foreground_safe_zone(&vid.clip_id, aabb, ctx);
    Ok(())
}

fn evaluate_text_layer(
    txt: &EvaluatedTextLayer,
    ctx: &mut DiagnosticsEvalContext<'_, '_>,
    transition_group: Option<usize>,
) -> Result<(), ProtoError> {
    if !is_visible_opacity(txt.opacity)? {
        return Ok(());
    }
    if txt.text.trim().is_empty() {
        return Ok(());
    }
    validate_diag_layer_id(&txt.layer_id, "text_layer.layer_id")?;
    let TextMeasurement {
        size: [mw, mh],
        visual_bounds: _,
        font_fallback,
    } = ctx
        .measurers
        .measure_text(&txt.text, &txt.language, &txt.style)?;
    validate_measured_size([mw, mh])?;
    push_font_fallback(&txt.layer_id, font_fallback, ctx);
    let aabb = compute_layer_aabb([mw, mh], txt.transform)?;

    push_text_overflow(
        &txt.layer_id,
        [mw, mh],
        txt.style.max_width,
        txt.transform,
        aabb,
        ctx,
    );
    push_out_of_bounds(&txt.layer_id, aabb, ctx);
    push_title_safe_zone(&txt.layer_id, aabb, ctx);
    if !ctx.collector.is_truncated() {
        ctx.text_boxes.push(MeasuredTextBox {
            layer_id: txt.layer_id.clone(),
            aabb,
            transition_group,
        });
    }
    Ok(())
}

fn evaluate_caption_layer(
    cap: &EvaluatedCaptionLayer,
    ctx: &mut DiagnosticsEvalContext<'_, '_>,
    transition_group: Option<usize>,
) -> Result<(), ProtoError> {
    if !is_visible_opacity(cap.opacity)? {
        return Ok(());
    }
    if cap.full_text.trim().is_empty() {
        return Ok(());
    }
    let layer_id = cap.active_clip_id.as_deref().unwrap_or(&cap.track_id);
    validate_diag_layer_id(layer_id, "caption_layer.layer_id")?;

    let TextMeasurement {
        size: [mw, mh],
        visual_bounds: [left, top, right, bottom],
        font_fallback,
    } = ctx.measurers.measure_caption(cap)?;
    validate_measured_size([mw, mh])?;
    push_font_fallback(layer_id, font_fallback, ctx);

    // Overflow is about the words. Every other check is about what the viewer sees, which includes
    // the pill, outline and shadow.
    let layout_aabb = compute_layer_aabb([mw, mh], cap.transform)?;
    push_text_overflow(
        layer_id,
        [mw, mh],
        cap.max_width,
        cap.transform,
        layout_aabb,
        ctx,
    );
    let (half_w, half_h) = (0.5 * f64::from(mw), 0.5 * f64::from(mh));
    let aabb = compute_rect_aabb(
        [
            f64::from(left) - half_w,
            f64::from(top) - half_h,
            f64::from(right) - half_w,
            f64::from(bottom) - half_h,
        ],
        cap.transform,
    )?;
    push_out_of_bounds(layer_id, aabb, ctx);
    push_title_safe_zone(layer_id, aabb, ctx);
    if !ctx.collector.is_truncated() {
        ctx.text_boxes.push(MeasuredTextBox {
            layer_id: layer_id.to_string(),
            aabb,
            transition_group,
        });
    }
    Ok(())
}

fn count_explicit_lines(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut lines: usize = 1;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                lines = lines.saturating_add(1);
            }
            '\n' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}' => {
                lines = lines.saturating_add(1);
            }
            _ => {}
        }
    }
    lines
}

fn validate_caption_bounds(cap: &EvaluatedCaptionLayer) -> Result<(), ProtoError> {
    if cap.full_text.len() > MAX_TEXT_LAYER_BYTES || cap.full_text.contains('\0') {
        return Err(ProtoError::InvalidField {
            field: "caption_layer.full_text",
            reason: "caption text must be within MAX_TEXT_LAYER_BYTES and contain no NUL bytes",
        });
    }
    if count_explicit_lines(&cap.full_text) > MAX_TEXT_LINES {
        return Err(ProtoError::InvalidField {
            field: "caption_layer.full_text",
            reason: "caption text exceeds maximum supported line count (MAX_TEXT_LINES)",
        });
    }
    if validate_bcp47_language_tag(&cap.language).is_err() {
        return Err(ProtoError::InvalidField {
            field: "caption_layer.language",
            reason: "caption language must be a valid BCP-47 tag",
        });
    }
    if cap.font_family.trim().is_empty()
        || cap.font_family.len() > MAX_FONT_FAMILY_BYTES
        || cap.font_family.contains('\0')
        || cap.font_family.chars().any(char::is_control)
    {
        return Err(ProtoError::InvalidField {
            field: "caption_layer.font_family",
            reason: "caption font_family is invalid",
        });
    }
    if !cap.font_size.is_finite() || !(MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&cap.font_size) {
        return Err(ProtoError::InvalidField {
            field: "caption_layer.font_size",
            reason: "caption font_size must be finite and within [MIN_FONT_SIZE, MAX_FONT_SIZE]",
        });
    }
    if let Some(mw) = cap.max_width
        && (!mw.is_finite() || mw <= 0.0 || mw > MAX_CANVAS_DIMENSION as f32)
    {
        return Err(ProtoError::InvalidField {
            field: "caption_layer.max_width",
            reason: "caption max_width must be finite, positive, and within canvas bounds",
        });
    }
    if cap.words.len() > usize::from(MAX_CAPTION_WORDS_PER_LINE) {
        return Err(ProtoError::InvalidField {
            field: "caption_layer.words",
            reason: "caption layer exceeds MAX_CAPTION_WORDS_PER_LINE",
        });
    }
    Ok(())
}

fn measure_caption_via_text_callback(
    cap: &EvaluatedCaptionLayer,
    measure_text: &mut impl FnMut(&str, &str, &TextStyle) -> Result<[f32; 2], ProtoError>,
) -> Result<[f32; 2], ProtoError> {
    validate_caption_bounds(cap)?;
    let default_weight = cap.words.first().map_or(700, |w| w.font_weight);
    let mut has_per_word_overrides = false;
    let mut prev_end: usize = 0;

    for word in &cap.words {
        if !word.scale.is_finite() || !(MIN_CAPTION_SCALE..=MAX_CAPTION_SCALE).contains(&word.scale)
        {
            return Err(ProtoError::InvalidField {
                field: "caption_layer.word.scale",
                reason: "caption word scale must be finite and within [MIN_CAPTION_SCALE, MAX_CAPTION_SCALE]",
            });
        }
        if !(MIN_FONT_WEIGHT..=MAX_FONT_WEIGHT).contains(&word.font_weight) {
            return Err(ProtoError::InvalidField {
                field: "caption_layer.word.font_weight",
                reason: "caption word font_weight must be within [MIN_FONT_WEIGHT, MAX_FONT_WEIGHT]",
            });
        }
        if !word.progress.is_finite() || !(0.0..=1.0).contains(&word.progress) {
            return Err(ProtoError::InvalidField {
                field: "caption_layer.word.progress",
                reason: "caption word progress must be finite and within [0.0, 1.0]",
            });
        }
        if word.byte_start >= word.byte_end
            || word.byte_end > cap.full_text.len()
            || !cap.full_text.is_char_boundary(word.byte_start)
            || !cap.full_text.is_char_boundary(word.byte_end)
            || word.byte_start < prev_end
        {
            return Err(ProtoError::InvalidField {
                field: "caption_layer.word.range",
                reason: "caption word byte ranges must be non-empty, valid, sorted, and non-overlapping",
            });
        }
        prev_end = word.byte_end;
        if (word.scale - 1.0).abs() > 1e-6 || word.font_weight != default_weight {
            has_per_word_overrides = true;
        }
    }

    if !has_per_word_overrides {
        let style = TextStyle {
            font_family: cap.font_family.clone(),
            font_size: cap.font_size,
            font_weight: default_weight,
            color: cap.base_color,
            alignment: cap.alignment,
            max_width: cap.max_width,
        };
        return measure_text(&cap.full_text, &cap.language, &style);
    }

    let max_line_limit = cap
        .max_width
        .filter(|mw| mw.is_finite() && *mw > 0.0);

    let mut max_line_w: f32 = 0.0;
    let mut total_h: f32 = 0.0;
    let mut cur_line_w: f32 = 0.0;
    let mut cur_line_h: f32 = 0.0;
    let mut pending_gap_w: f32 = 0.0;
    let mut pending_gap_h: f32 = 0.0;
    let mut cursor: usize = 0;

    let mut push_span = |slice: &str,
                         font_size: f32,
                         font_weight: u16,
                         is_word: bool|
     -> Result<(), ProtoError> {
        if slice.is_empty() {
            return Ok(());
        }
        let span_style = TextStyle {
            font_family: cap.font_family.clone(),
            font_size,
            font_weight,
            color: cap.base_color,
            alignment: cap.alignment,
            max_width: None,
        };
        for (line_idx, segment) in slice.split('\n').enumerate() {
            if line_idx > 0 {
                max_line_w = max_line_w.max(cur_line_w);
                total_h += if cur_line_h > 0.0 {
                    cur_line_h
                } else {
                    cap.font_size
                };
                cur_line_w = 0.0;
                cur_line_h = 0.0;
                pending_gap_w = 0.0;
                pending_gap_h = 0.0;
            }
            if segment.is_empty() {
                continue;
            }
            if !is_word {
                let trimmed_end = segment.trim_end();
                let trailing_ws = segment.get(trimmed_end.len()..).unwrap_or("");
                if !trimmed_end.is_empty() {
                    let [sw, sh] = measure_text(trimmed_end, &cap.language, &span_style)?;
                    validate_measured_size([sw, sh])?;
                    if cur_line_w > 0.0
                        && max_line_limit
                            .is_some_and(|limit| cur_line_w + pending_gap_w + sw > limit)
                    {
                        max_line_w = max_line_w.max(cur_line_w);
                        total_h += cur_line_h;
                        let wrapped = trimmed_end.trim_start();
                        let (next_w, next_h) =
                            if !wrapped.is_empty() && wrapped.len() < trimmed_end.len() {
                                let [ww, wh] =
                                    measure_text(wrapped, &cap.language, &span_style)?;
                                validate_measured_size([ww, wh])?;
                                (ww, wh)
                            } else {
                                (sw, sh)
                            };
                        cur_line_w = next_w;
                        cur_line_h = next_h;
                        pending_gap_w = 0.0;
                        pending_gap_h = 0.0;
                    } else {
                        cur_line_w += pending_gap_w + sw;
                        cur_line_h = cur_line_h.max(pending_gap_h).max(sh);
                        pending_gap_w = 0.0;
                        pending_gap_h = 0.0;
                    }
                }
                if !trailing_ws.is_empty() {
                    let [gw, gh] = measure_text(trailing_ws, &cap.language, &span_style)?;
                    validate_measured_size([gw, gh])?;
                    pending_gap_w += gw;
                    pending_gap_h = pending_gap_h.max(gh);
                }
                continue;
            }
            let [sw, sh] = measure_text(segment, &cap.language, &span_style)?;
            validate_measured_size([sw, sh])?;
            if cur_line_w > 0.0
                && max_line_limit.is_some_and(|limit| cur_line_w + pending_gap_w + sw > limit)
            {
                max_line_w = max_line_w.max(cur_line_w);
                total_h += cur_line_h;
                cur_line_w = sw;
                cur_line_h = sh;
                pending_gap_w = 0.0;
                pending_gap_h = 0.0;
            } else {
                cur_line_w += pending_gap_w + sw;
                cur_line_h = cur_line_h.max(pending_gap_h).max(sh);
                pending_gap_w = 0.0;
                pending_gap_h = 0.0;
            }
        }
        Ok(())
    };

    for word in &cap.words {
        if word.byte_start > cursor
            && let Some(gap) = cap.full_text.get(cursor..word.byte_start)
        {
            push_span(gap, cap.font_size, default_weight, false)?;
        }
        if let Some(word_slice) = cap.full_text.get(word.byte_start..word.byte_end) {
            let word_size = (cap.font_size * word.scale).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
            push_span(word_slice, word_size, word.font_weight, true)?;
        }
        cursor = word.byte_end;
    }
    if cursor < cap.full_text.len()
        && let Some(tail) = cap.full_text.get(cursor..)
    {
        push_span(tail, cap.font_size, default_weight, false)?;
    }

    max_line_w = max_line_w.max(cur_line_w);
    total_h += cur_line_h;

    let final_w = max_line_limit
        .map_or(max_line_w, |mw| mw.max(max_line_w))
        .max(1.0);
    let final_h = total_h.max(1.0);
    Ok([final_w, final_h])
}

fn push_font_fallback(
    layer_id: &str,
    font_fallback: Option<FontFallback>,
    ctx: &mut DiagnosticsEvalContext<'_, '_>,
) {
    if let Some(FontFallback {
        requested,
        resolved,
    }) = font_fallback
    {
        ctx.collector.push(LayoutDiagnostic::FontFallback {
            layer_id: layer_id.to_string(),
            requested,
            resolved,
        });
    }
}

fn push_text_overflow(
    layer_id: &str,
    measured: [f32; 2],
    max_width: Option<f32>,
    transform: Transform2D,
    aabb: Aabb,
    ctx: &mut DiagnosticsEvalContext<'_, '_>,
) {
    let [mw, _mh] = measured;
    let box_overflow_x = match max_width {
        Some(declared_w) if declared_w.is_finite() && declared_w > 0.0 => {
            (f64::from(mw) - f64::from(declared_w)).max(0.0) * f64::from(transform.scale_x.abs())
        }
        _ => 0.0,
    };

    let ratio = f64::from(ctx.config.text_safe_margin_ratio);
    let margin_x = ctx.canvas_w * ratio;
    let margin_y = ctx.canvas_h * ratio;
    let safe_left = margin_x;
    let safe_right = ctx.canvas_w - margin_x;
    let safe_top = margin_y;
    let safe_bottom = ctx.canvas_h - margin_y;

    let margin_overflow_x = (safe_left - aabb.min_x).max(0.0) + (aabb.max_x - safe_right).max(0.0);
    let margin_overflow_y = (safe_top - aabb.min_y).max(0.0) + (aabb.max_y - safe_bottom).max(0.0);

    let overflow_x_px = clean_positive(box_overflow_x.max(margin_overflow_x));
    let overflow_y_px = clean_positive(margin_overflow_y);

    if overflow_x_px > 0.0 || overflow_y_px > 0.0 {
        ctx.collector.push(LayoutDiagnostic::TextOverflow {
            layer_id: layer_id.to_string(),
            overflow_x_px,
            overflow_y_px,
        });
    }
}

fn push_out_of_bounds(layer_id: &str, aabb: Aabb, ctx: &mut DiagnosticsEvalContext<'_, '_>) {
    let edges = [
        (CanvasEdge::Left, -aabb.min_x),
        (CanvasEdge::Right, aabb.max_x - ctx.canvas_w),
        (CanvasEdge::Top, -aabb.min_y),
        (CanvasEdge::Bottom, aabb.max_y - ctx.canvas_h),
    ];
    for (edge, raw_overshoot) in edges {
        let overshoot_px = clean_positive(raw_overshoot);
        if overshoot_px > 0.0 {
            ctx.collector.push(LayoutDiagnostic::OutOfBounds {
                layer_id: layer_id.to_string(),
                edge,
                overshoot_px,
            });
        }
    }
}

fn push_title_safe_zone(layer_id: &str, aabb: Aabb, ctx: &mut DiagnosticsEvalContext<'_, '_>) {
    let Some(zones) = ctx.config.safe_zones else {
        return;
    };
    let overlap_px = zone_protrusion_px(aabb, zones.title_safe, ctx.canvas_w, ctx.canvas_h);
    if overlap_px > 0.0 {
        ctx.collector.push(LayoutDiagnostic::SafeZoneViolation {
            layer_id: layer_id.to_string(),
            zone_kind: SafeZoneKind::TitleSafe,
            overlap_px,
        });
    }
}

fn push_foreground_safe_zone(layer_id: &str, aabb: Aabb, ctx: &mut DiagnosticsEvalContext<'_, '_>) {
    let Some(zones) = ctx.config.safe_zones else {
        return;
    };
    let canvas_area = ctx.canvas_w * ctx.canvas_h;
    if canvas_area > 0.0 && aabb.area() >= canvas_area * FULL_BLEED_AREA_RATIO {
        return;
    }
    let overlap_px = zone_protrusion_px(aabb, zones.action_safe, ctx.canvas_w, ctx.canvas_h);
    if overlap_px > 0.0 {
        ctx.collector.push(LayoutDiagnostic::SafeZoneViolation {
            layer_id: layer_id.to_string(),
            zone_kind: SafeZoneKind::ActionSafe,
            overlap_px,
        });
    }
}

fn zone_protrusion_px(aabb: Aabb, zone: NormalizedZoneRect, canvas_w: f64, canvas_h: f64) -> f32 {
    let z_left = f64::from(zone.x) * canvas_w;
    let z_right = (f64::from(zone.x) + f64::from(zone.width)) * canvas_w;
    let z_top = f64::from(zone.y) * canvas_h;
    let z_bottom = (f64::from(zone.y) + f64::from(zone.height)) * canvas_h;

    let max_protrusion = (z_left - aabb.min_x)
        .max(0.0)
        .max((aabb.max_x - z_right).max(0.0))
        .max((z_top - aabb.min_y).max(0.0))
        .max((aabb.max_y - z_bottom).max(0.0));
    clean_positive(max_protrusion)
}

fn clean_positive(value: f64) -> f32 {
    if !value.is_finite() || value <= f64::from(DIAGNOSTIC_PIXEL_EPSILON) {
        0.0
    } else if value >= f64::from(f32::MAX) {
        f32::MAX
    } else {
        let out = value as f32;
        if out.is_finite() && out > 0.0 {
            out
        } else {
            f32::MAX
        }
    }
}

fn is_visible_opacity(opacity: f32) -> Result<bool, ProtoError> {
    if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
        return Err(ProtoError::InvalidField {
            field: "layer.opacity",
            reason: "layer opacity must be finite and within [0.0, 1.0]",
        });
    }
    Ok(opacity > 0.0)
}

fn validate_measured_size(size: [f32; 2]) -> Result<(), ProtoError> {
    let [mw, mh] = size;
    if !mw.is_finite() || !mh.is_finite() || mw <= 0.0 || mh <= 0.0 {
        return Err(ProtoError::InvalidField {
            field: "text.measured_size",
            reason: "measured text bounds must be finite and strictly positive",
        });
    }
    Ok(())
}

fn validate_diag_layer_id(id: &str, field: &'static str) -> Result<(), ProtoError> {
    if id.len() > MAX_DIAG_LAYER_ID_BYTES
        || id.contains("..")
        || validate_identifier(id, field).is_err()
    {
        return Err(ProtoError::InvalidField {
            field,
            reason: "layer_id must be a valid bounded identifier without path traversal",
        });
    }
    Ok(())
}

fn compute_layer_aabb(natural_size: [f32; 2], transform: Transform2D) -> Result<Aabb, ProtoError> {
    let [nw, nh] = natural_size;
    if !nw.is_finite() || !nh.is_finite() || nw <= 0.0 || nh <= 0.0 {
        return Err(ProtoError::InvalidField {
            field: "layer.natural_size",
            reason: "layer natural dimensions must be finite and strictly positive",
        });
    }
    compute_rect_aabb(centered_rect(nw, nh), transform)
}

fn centered_rect(width: f32, height: f32) -> [f64; 4] {
    let (half_w, half_h) = (0.5 * f64::from(width), 0.5 * f64::from(height));
    [-half_w, -half_h, half_w, half_h]
}

/// Box on the canvas around `[left, top, right, bottom]`, given from the layer's own center.
fn compute_rect_aabb(rect: [f64; 4], transform: Transform2D) -> Result<Aabb, ProtoError> {
    let Transform2D {
        x,
        y,
        scale_x,
        scale_y,
        rotation_deg,
    } = transform;
    if !x.is_finite()
        || !y.is_finite()
        || !scale_x.is_finite()
        || !scale_y.is_finite()
        || !rotation_deg.is_finite()
    {
        return Err(ProtoError::InvalidField {
            field: "layer.transform",
            reason: "layer transform components must be finite",
        });
    }
    if scale_x.abs() <= 0.0 || scale_y.abs() <= 0.0 {
        return Err(ProtoError::InvalidField {
            field: "layer.transform.scale",
            reason: "layer transform scale_x and scale_y must be non-zero",
        });
    }

    let [left, top, right, bottom] = rect;
    let (left, right) = (left * f64::from(scale_x), right * f64::from(scale_x));
    let (top, bottom) = (top * f64::from(scale_y), bottom * f64::from(scale_y));
    let (sin_t, cos_t) = exact_sin_cos_deg(f64::from(rotation_deg));
    let cx = f64::from(x);
    let cy = f64::from(y);

    let local_corners = [
        (left, top),
        (right, top),
        (left, bottom),
        (right, bottom),
    ];

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (lx, ly) in local_corners {
        let px = cx + (lx * cos_t - ly * sin_t);
        let py = cy + (lx * sin_t + ly * cos_t);
        if !px.is_finite() || !py.is_finite() {
            return Err(ProtoError::InvalidField {
                field: "layer.transform",
                reason: "computed layer bounding box is non-finite",
            });
        }
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }

    Ok(Aabb {
        min_x,
        min_y,
        max_x,
        max_y,
    })
}

fn exact_sin_cos_deg(deg: f64) -> (f64, f64) {
    let rem = deg.rem_euclid(360.0);
    if (rem - 0.0).abs() < 1e-9 || (rem - 360.0).abs() < 1e-9 {
        (0.0, 1.0)
    } else if (rem - 90.0).abs() < 1e-9 {
        (1.0, 0.0)
    } else if (rem - 180.0).abs() < 1e-9 {
        (0.0, -1.0)
    } else if (rem - 270.0).abs() < 1e-9 {
        (-1.0, 0.0)
    } else {
        rem.to_radians().sin_cos()
    }
}

#[cfg(test)]
mod tests {
    use zonda_doc::{
        CaptionAnimationMode, CaptionWordState, ColorRgba, EvaluatedCaptionLayer,
        EvaluatedCaptionWord, EvaluatedFilteredLayer, EvaluatedFrame, EvaluatedImageLayer,
        EvaluatedLayer, EvaluatedScene, EvaluatedShaderPass, EvaluatedShapeLayer, EvaluatedTextLayer,
        EvaluatedTransitionInput, EvaluatedTransitionLayer, EvaluatedVisualSource, ShaderKind,
        ShaderSource, ShapeFill, ShapeGeometry, ShapeLayer, ShapeStroke, TextAlignment, TextStyle,
        Transform2D,
    };
    use zonda_time::Ticks;

    use super::*;

    fn sample_style(font_size: f32, max_width: Option<f32>) -> TextStyle {
        TextStyle {
            font_family: "Liberation Sans".to_string(),
            font_size,
            font_weight: 700,
            color: ColorRgba::from_u8(255, 255, 255, 255),
            alignment: TextAlignment::Center,
            max_width,
        }
    }

    fn sample_text(id: &str, text: &str, x: f32, y: f32, max_width: Option<f32>) -> EvaluatedTextLayer {
        EvaluatedTextLayer {
            layer_id: id.to_string(),
            text: text.to_string(),
            language: "en".to_string(),
            style: sample_style(24.0, max_width),
            transform: Transform2D {
                x,
                y,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        }
    }

    #[test]
    fn a_fully_transparent_stroke_does_not_put_a_full_bleed_shape_out_of_bounds() {
        let diagnose = |alpha| {
            let color = ColorRgba::from_u8(255, 255, 255, 255);
            let shape = EvaluatedLayer::Shape(EvaluatedShapeLayer {
                layer_id: "background".to_string(),
                shape: ShapeLayer {
                    geometry: ShapeGeometry::Rect {
                        width: 400.0,
                        height: 300.0,
                        corner_radius: 0.0,
                    },
                    fill: ShapeFill::Solid(color),
                    stroke: Some(ShapeStroke {
                        color: ColorRgba { a: alpha, ..color },
                        width: 8.0,
                    }),
                },
                transform: Transform2D {
                    x: 200.0,
                    y: 150.0,
                    ..Transform2D::identity()
                },
                opacity: 1.0,
            });
            let scene = sample_scene(400, 300, vec![shape]);
            let config = LayoutDiagnosticsConfig::default();
            evaluate_scene_layout_diagnostics(&scene, &config, |_, _, _| Ok([1.0, 1.0]))
                .expect("evaluate diagnostics")
                .diagnostics
                .len()
        };
        assert_eq!(diagnose(0.0), 0);
        assert_eq!(diagnose(1.0), 4);
    }

    fn sample_scene(width: u32, height: u32, layers: Vec<EvaluatedLayer>) -> EvaluatedScene {
        EvaluatedScene {
            time_ticks: 0,
            composition_id: "comp-reg".to_string(),
            page_id: "page-1".to_string(),
            canvas_width: width,
            canvas_height: height,
            output_width: width,
            output_height: height,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers,
        }
    }

    fn dummy_shader(id: &str, kind: ShaderKind) -> EvaluatedShaderPass {
        EvaluatedShaderPass {
            binding_id: format!("bind-{id}"),
            shader_id: id.to_string(),
            kind,
            source: ShaderSource::AssetFile {
                path: format!("plugins/{id}.wgsl"),
            },
            expected_sha256: None,
            uniform_params: [[0.0; 4]; 4],
        }
    }

    #[test]
    fn bounded_collision_cap_handles_thousands_of_overlapping_and_disjoint_text_layers() {
        let config = LayoutDiagnosticsConfig::default();

        // 2,000 overlapping text layers would generate ~2,000,000 pairs if unbounded.
        let overlapping: Vec<EvaluatedLayer> = (0..2_000)
            .map(|i| {
                EvaluatedLayer::Text(sample_text(
                    &format!("overlap-{i:04}"),
                    "Stacked",
                    540.0,
                    540.0,
                    Some(200.0),
                ))
            })
            .collect();
        let report = evaluate_scene_layout_diagnostics(
            &sample_scene(1080, 1080, overlapping),
            &config,
            |_, _, _| Ok([180.0, 40.0]),
        )
        .expect("bounded overlapping evaluation succeeds");
        report.validate().expect("bounded report valid");
        assert_eq!(report.diagnostics.len(), MAX_LAYOUT_DIAGNOSTICS);
        assert!(report.truncated);
        assert!(report.total_count > MAX_LAYOUT_DIAGNOSTICS);

        // 1,000 vertically stacked full-width disjoint layers + 1 colliding pair must still find
        // the exact collision quickly without hitting O(N^2) X-axis overlap blowup.
        let mut stacked: Vec<EvaluatedLayer> = (0..1_000)
            .map(|i| {
                EvaluatedLayer::Text(sample_text(
                    &format!("row-{i:04}"),
                    "Row",
                    540.0,
                    100.0 + (i as f32) * 10.0,
                    Some(800.0),
                ))
            })
            .collect();
        stacked.push(EvaluatedLayer::Text(sample_text(
            "row-collider",
            "Collider",
            540.0,
            100.0 + 500.0 * 10.0,
            Some(800.0),
        )));
        let tall_cfg = LayoutDiagnosticsConfig {
            text_safe_margin_ratio: 0.0,
            ..LayoutDiagnosticsConfig::default()
        };
        let stacked_report = evaluate_scene_layout_diagnostics(
            &sample_scene(1080, 12_000, stacked),
            &tall_cfg,
            |_, _, _| Ok([800.0, 6.0]),
        )
        .expect("disjoint stacked evaluation succeeds");
        stacked_report.validate().expect("stacked report valid");
        assert!(
            stacked_report.diagnostics.iter().any(|d| matches!(
                d,
                LayoutDiagnostic::TextShapeCollision {
                    layer_id,
                    other_layer_id,
                    ..
                } if layer_id == "row-0500" && other_layer_id == "row-collider"
            )),
            "expected collision with row-0500, got: {:?}",
            stacked_report.diagnostics
        );
    }

    #[test]
    fn f64_to_f32_overflow_clamps_to_f32_max_instead_of_silently_suppressing() {
        let config = LayoutDiagnosticsConfig {
            safe_zones: Some(SafeZoneBounds::standard_90_80()),
            ..LayoutDiagnosticsConfig::default()
        };
        let mut huge_a = sample_text("huge-a", "EXTREME", 540.0, 540.0, Some(100.0));
        huge_a.transform.scale_x = 1e38;
        huge_a.transform.scale_y = 1e38;
        let mut huge_b = sample_text("huge-b", "EXTREME", 540.0, 540.0, Some(100.0));
        huge_b.transform.scale_x = 1e38;
        huge_b.transform.scale_y = 1e38;

        let report = evaluate_scene_layout_diagnostics(
            &sample_scene(
                1080,
                1080,
                vec![EvaluatedLayer::Text(huge_a), EvaluatedLayer::Text(huge_b)],
            ),
            &config,
            |_, _, _| Ok([250.0, 80.0]),
        )
        .expect("extreme scale must evaluate without silent suppression");
        report.validate().expect("clamped report must validate");

        assert!(
            report.diagnostics.iter().any(|d| matches!(
                d,
                LayoutDiagnostic::TextOverflow {
                    layer_id,
                    overflow_x_px,
                    overflow_y_px,
                } if layer_id == "huge-a" && *overflow_x_px == f32::MAX && *overflow_y_px == f32::MAX
            )),
            "expected clamped TextOverflow, got: {:?}",
            report.diagnostics
        );
        assert!(
            report.diagnostics.iter().any(|d| matches!(
                d,
                LayoutDiagnostic::OutOfBounds {
                    layer_id,
                    overshoot_px,
                    ..
                } if layer_id == "huge-a" && *overshoot_px == f32::MAX
            )),
            "expected clamped OutOfBounds, got: {:?}",
            report.diagnostics
        );
        assert!(
            report.diagnostics.iter().any(|d| matches!(
                d,
                LayoutDiagnostic::SafeZoneViolation {
                    layer_id,
                    zone_kind: SafeZoneKind::TitleSafe,
                    overlap_px,
                } if layer_id == "huge-a" && *overlap_px == f32::MAX
            )),
            "expected clamped SafeZoneViolation, got: {:?}",
            report.diagnostics
        );
        assert!(
            report.diagnostics.iter().any(|d| matches!(
                d,
                LayoutDiagnostic::TextShapeCollision {
                    layer_id,
                    other_layer_id,
                    overlap_area_px,
                    ..
                } if layer_id == "huge-a" && other_layer_id == "huge-b" && *overlap_area_px == f32::MAX
            )),
            "expected clamped TextShapeCollision, got: {:?}",
            report.diagnostics
        );
    }

    #[test]
    fn valid_zonda_doc_layer_ids_with_spaces_dots_and_long_names_are_accepted() {
        let long_id = "L".repeat(200);
        let config = LayoutDiagnosticsConfig::default();
        let scene = sample_scene(
            1080,
            1080,
            vec![
                EvaluatedLayer::Text(sample_text("Hero Title", "OVERFLOW", 540.0, 200.0, Some(100.0))),
                EvaluatedLayer::Text(sample_text(".dotted.id.", "OVERFLOW", 540.0, 500.0, Some(100.0))),
                EvaluatedLayer::Text(sample_text(&long_id, "OVERFLOW", 540.0, 800.0, Some(100.0))),
            ],
        );
        let report = evaluate_scene_layout_diagnostics(&scene, &config, |_, _, _| Ok([300.0, 40.0]))
            .expect("valid zonda-doc layer IDs must succeed");
        report.validate().expect("report with valid IDs must validate");

        for expected_id in ["Hero Title", ".dotted.id.", long_id.as_str()] {
            assert!(
                report.diagnostics.iter().any(|d| matches!(
                    d,
                    LayoutDiagnostic::TextOverflow { layer_id, .. } if layer_id == expected_id
                )),
                "expected TextOverflow for valid layer_id `{expected_id}`, got: {:?}",
                report.diagnostics
            );
        }

        let oversized_id = "L".repeat(2_048);
        for bad_id in [
            "",
            "   ",
            "../escape",
            "a..b",
            "dir/file",
            "dir\\file",
            "bad\0id",
            oversized_id.as_str(),
        ] {
            let err = evaluate_scene_layout_diagnostics(
                &sample_scene(
                    1080,
                    1080,
                    vec![EvaluatedLayer::Text(sample_text(bad_id, "Hi", 540.0, 540.0, None))],
                ),
                &config,
                |_, _, _| Ok([80.0, 24.0]),
            )
            .expect_err("invalid, traversal, or oversized layer_id must error");
            assert!(matches!(err, ProtoError::InvalidField { .. }));
        }
    }

    #[test]
    fn filtered_and_transition_layers_emit_diagnostics_without_same_transition_false_collision() {
        let config = LayoutDiagnosticsConfig {
            safe_zones: Some(SafeZoneBounds::standard_90_80()),
            ..LayoutDiagnosticsConfig::default()
        };

        let filtered_img = EvaluatedLayer::Filtered(Box::new(EvaluatedFilteredLayer {
            source: EvaluatedVisualSource::Image(EvaluatedImageLayer {
                layer_id: "filtered-badge".to_string(),
                media_id: "media-1".to_string(),
                asset_path: "assets/badge.png".to_string(),
                source_width: 120,
                source_height: 120,
                transform: Transform2D {
                    x: 10.0,
                    y: 540.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            }),
            filters: vec![dummy_shader("glow", ShaderKind::Filter)],
        }));
        let filtered_txt = EvaluatedLayer::Filtered(Box::new(EvaluatedFilteredLayer {
            source: EvaluatedVisualSource::Text(sample_text(
                "filtered-title",
                "Overflowing filtered title",
                540.0,
                300.0,
                Some(120.0),
            )),
            filters: vec![dummy_shader("blur", ShaderKind::Filter)],
        }));

        let tr_layer = EvaluatedLayer::Transition(Box::new(EvaluatedTransitionLayer {
            transition_id: "tr-1".to_string(),
            from: EvaluatedTransitionInput {
                source: EvaluatedVisualSource::Text(sample_text(
                    "tr-from",
                    "From Title",
                    540.0,
                    700.0,
                    Some(240.0),
                )),
                filters: Vec::new(),
            },
            to: EvaluatedTransitionInput {
                source: EvaluatedVisualSource::Text(sample_text(
                    "tr-to",
                    "To Title",
                    540.0,
                    700.0,
                    Some(240.0),
                )),
                filters: Vec::new(),
            },
            shader: dummy_shader("crossfade", ShaderKind::Transition),
            overlap_start: Ticks::ZERO,
            overlap_duration: Ticks::new(100),
            elapsed_ticks: Ticks::new(50),
            progress_bps: 5_000,
            progress: 0.5,
        }));

        let unrelated_collider = EvaluatedLayer::Text(sample_text(
            "unrelated-overlay",
            "Overlapping Third Text",
            540.0,
            700.0,
            Some(240.0),
        ));

        let report = evaluate_scene_layout_diagnostics(
            &sample_scene(
                1080,
                1080,
                vec![filtered_img, filtered_txt, tr_layer, unrelated_collider],
            ),
            &config,
            |_, _, _| Ok([220.0, 50.0]),
        )
        .expect("filtered and transition evaluation succeeds");
        report.validate().expect("report valid");

        // Filtered image OOB + Filtered text overflow detected.
        assert!(report.diagnostics.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::OutOfBounds {
                layer_id,
                edge: CanvasEdge::Left,
                ..
            } if layer_id == "filtered-badge"
        )));
        assert!(report.diagnostics.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::TextOverflow { layer_id, .. } if layer_id == "filtered-title"
        )));

        // Transition inputs must NOT false-positive collide with each other...
        assert!(
            !report.diagnostics.iter().any(|d| matches!(
                d,
                LayoutDiagnostic::TextShapeCollision {
                    layer_id,
                    other_layer_id,
                    ..
                } if (layer_id == "tr-from" && other_layer_id == "tr-to")
                    || (layer_id == "tr-to" && other_layer_id == "tr-from")
            )),
            "same-transition clips must not trigger false TextShapeCollision: {:?}",
            report.diagnostics
        );
        // ...but MUST still collide with an unrelated overlapping text layer.
        assert!(
            report.diagnostics.iter().any(|d| matches!(
                d,
                LayoutDiagnostic::TextShapeCollision {
                    layer_id,
                    other_layer_id,
                    ..
                } if (layer_id == "tr-from" || layer_id == "tr-to")
                    && other_layer_id == "unrelated-overlay"
            )),
            "transitioning clip must still collide with unrelated overlapping layer: {:?}",
            report.diagnostics
        );
    }

    #[test]
    fn animated_caption_per_word_scale_and_weight_affect_overflow_diagnostics() {
        let make_word = |idx: usize, text: &str, start: usize, end: usize, scale: f32, weight: u16| {
            EvaluatedCaptionWord {
                clip_id: format!("w-{idx}"),
                word_index: idx,
                text: text.to_string(),
                byte_start: start,
                byte_end: end,
                state: if scale > 1.0 {
                    CaptionWordState::Active
                } else {
                    CaptionWordState::Upcoming
                },
                timeline_in: Ticks::ZERO,
                duration: Ticks::new(100),
                elapsed_ticks: Ticks::new(50),
                progress_bps: 5_000,
                progress: 0.5,
                scale,
                color: ColorRgba::from_u8(255, 255, 255, 255),
                font_weight: weight,
            }
        };

        let make_caption_frame = |active_scale: f32, active_weight: u16| EvaluatedFrame {
            time: Ticks::new(50),
            composition_id: "comp-cap".to_string(),
            page_id: None,
            canvas_width: 1080,
            canvas_height: 1920,
            output_width: 1080,
            output_height: 1920,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![EvaluatedLayer::Caption(EvaluatedCaptionLayer {
                track_id: "track-cap".to_string(),
                active_clip_id: Some("clip-cap".to_string()),
                active_word_index: Some(1),
                full_text: "Go BIG".to_string(),
                language: "en".to_string(),
                mode: CaptionAnimationMode::Pop,
                font_family: "Liberation Sans".to_string(),
                font_size: 40.0,
                alignment: TextAlignment::Center,
                max_width: Some(165.0),
                base_color: ColorRgba::from_u8(255, 255, 255, 255),
                active_color: ColorRgba::from_u8(255, 220, 0, 255),
                spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
                background_pill: None,
                outline: None,
                shadow: None,
                words: vec![
                    make_word(0, "Go", 0, 2, 1.0, 400),
                    make_word(1, "BIG", 3, 6, active_scale, active_weight),
                ],
                transform: Transform2D {
                    x: 540.0,
                    y: 960.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            })],
        };

        let config = LayoutDiagnosticsConfig::default();
        // Width scales with font_size and weight so uniform 40pt fits inside max_width=180,
        // while active word scaled 2.0x (80pt, 900 weight) overflows 180px!
        let proportional_measure = |text: &str, _lang: &str, style: &TextStyle| {
            let weight_factor = if style.font_weight >= 700 { 1.15 } else { 1.0 };
            let w = (text.chars().count().max(1) as f32) * style.font_size * 0.65 * weight_factor;
            Ok([w, style.font_size * 1.2])
        };

        let unscaled = evaluate_frame_layout_diagnostics(
            &make_caption_frame(1.0, 400),
            &config,
            proportional_measure,
        )
        .expect("unscaled caption eval");
        assert!(
            !unscaled
                .diagnostics
                .iter()
                .any(|d| matches!(d, LayoutDiagnostic::TextOverflow { .. })),
            "unscaled caption should fit inside max_width=180: {:?}",
            unscaled.diagnostics
        );

        let scaled = evaluate_frame_layout_diagnostics(
            &make_caption_frame(2.0, 900),
            &config,
            proportional_measure,
        )
        .expect("scaled caption eval");
        assert!(
            scaled.diagnostics.iter().any(|d| matches!(
                d,
                LayoutDiagnostic::TextOverflow {
                    layer_id,
                    overflow_x_px,
                    ..
                } if layer_id == "clip-cap" && *overflow_x_px > 0.0
            )),
            "per-word 2x scaled caption must detect TextOverflow: {:?}",
            scaled.diagnostics
        );

        // Dedicated caption callback path receives the full EvaluatedCaptionLayer with per-word scales.
        let mut saw_scaled_word = false;
        let with_cb = evaluate_frame_layout_diagnostics_with_captions(
            &make_caption_frame(2.0, 900),
            &config,
            sizes_only(proportional_measure),
            |cap| {
                saw_scaled_word = cap
                    .words
                    .iter()
                    .any(|w| (w.scale - 2.0).abs() < 1e-6 && w.font_weight == 900);
                Ok([240.0, 96.0].into())
            },
        )
        .expect("dedicated caption callback eval");
        assert!(saw_scaled_word);
        assert!(with_cb.diagnostics.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::TextOverflow {
                layer_id,
                overflow_x_px,
                ..
            } if layer_id == "clip-cap" && (*overflow_x_px - 75.0).abs() <= 0.1
        )));
    }

    #[test]
    fn sweep_pair_check_cap_marks_report_truncated_without_dropping_silently() {
        // Construct 400 thin vertical strips + 400 thin horizontal strips forming a non-colliding
        // lattice (crossing area = 16 px^2 vs min box area = 32,000 px^2 -> 0.05% << 25% overlap).
        // Regardless of sweep axis, overlapping sweep intervals exceed MAX_COLLISION_PAIR_CHECKS
        // (65,536) before reaching a genuine colliding pair placed at the far corner.
        let mut layers: Vec<EvaluatedLayer> = Vec::with_capacity(802);
        for i in 0..400 {
            layers.push(EvaluatedLayer::Text(sample_text(
                &format!("tall-{i:04}"),
                "T",
                1000.0 + (i as f32) * 10.0,
                5000.0,
                None,
            )));
            layers.push(EvaluatedLayer::Text(sample_text(
                &format!("wide-{i:04}"),
                "W",
                5000.0,
                1000.0 + (i as f32) * 10.0,
                None,
            )));
        }
        layers.push(EvaluatedLayer::Text(sample_text(
            "late-collide-a",
            "C",
            9500.0,
            9500.0,
            None,
        )));
        layers.push(EvaluatedLayer::Text(sample_text(
            "late-collide-b",
            "C",
            9500.0,
            9500.0,
            None,
        )));

        let config = LayoutDiagnosticsConfig {
            text_safe_margin_ratio: 0.0,
            ..LayoutDiagnosticsConfig::default()
        };
        let report = evaluate_scene_layout_diagnostics(
            &sample_scene(10_000, 10_000, layers),
            &config,
            |text, _, _| match text {
                "T" => Ok([4.0, 8_000.0]),
                "W" => Ok([8_000.0, 4.0]),
                _ => Ok([100.0, 100.0]),
            },
        )
        .expect("pair-cap evaluation must succeed cleanly");
        report
            .validate()
            .expect("pair-cap truncated report must validate cleanly");
        assert!(
            report.truncated,
            "hitting MAX_COLLISION_PAIR_CHECKS must mark report.truncated == true (got diagnostics: {:?})",
            report.diagnostics
        );
    }

    #[test]
    fn caption_fallback_validation_rejects_nan_infinity_out_of_range_and_oversized_word_list() {
        let make_word = |idx: usize, start: usize, end: usize, scale: f32, weight: u16| {
            EvaluatedCaptionWord {
                clip_id: format!("w-{idx}"),
                word_index: idx,
                text: "w".to_string(),
                byte_start: start,
                byte_end: end,
                state: CaptionWordState::Active,
                timeline_in: Ticks::ZERO,
                duration: Ticks::new(100),
                elapsed_ticks: Ticks::new(50),
                progress_bps: 5_000,
                progress: 0.5,
                scale,
                color: ColorRgba::from_u8(255, 255, 255, 255),
                font_weight: weight,
            }
        };

        let base_caption = || EvaluatedCaptionLayer {
            track_id: "track-cap".to_string(),
            active_clip_id: Some("clip-cap".to_string()),
            active_word_index: Some(0),
            full_text: "hello world".to_string(),
            language: "en".to_string(),
            mode: CaptionAnimationMode::Pop,
            font_family: "Liberation Sans".to_string(),
            font_size: 40.0,
            alignment: TextAlignment::Center,
            max_width: Some(400.0),
            base_color: ColorRgba::from_u8(255, 255, 255, 255),
            active_color: ColorRgba::from_u8(255, 220, 0, 255),
            spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
            background_pill: None,
            outline: None,
            shadow: None,
            words: vec![make_word(0, 0, 5, 1.0, 700)],
            transform: Transform2D {
                x: 540.0,
                y: 960.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        };

        let eval_cap = |cap: EvaluatedCaptionLayer| {
            let frame = EvaluatedFrame {
                time: Ticks::new(50),
                composition_id: "comp-cap".to_string(),
                page_id: None,
                canvas_width: 1080,
                canvas_height: 1920,
                output_width: 1080,
                output_height: 1920,
                background: ColorRgba::from_u8(0, 0, 0, 255),
                layers: vec![EvaluatedLayer::Caption(cap)],
            };
            evaluate_frame_layout_diagnostics(
                &frame,
                &LayoutDiagnosticsConfig::default(),
                |_, _, style| {
                    assert!(
                        style.font_size.is_finite()
                            && (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&style.font_size),
                        "callback must never receive invalid font_size: {}",
                        style.font_size
                    );
                    Ok([120.0, 40.0])
                },
            )
        };

        // Non-finite or out-of-range caption font_size must be rejected.
        for bad_font_size in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, MAX_FONT_SIZE + 1.0]
        {
            let mut cap = base_caption();
            cap.font_size = bad_font_size;
            assert!(
                matches!(eval_cap(cap), Err(ProtoError::InvalidField { field: "caption_layer.font_size", .. })),
                "bad font_size {bad_font_size:?} must be rejected"
            );
        }

        // Non-finite or out-of-range word.scale must be rejected.
        for bad_scale in [f32::NAN, f32::INFINITY, 0.0, MIN_CAPTION_SCALE - 0.1, MAX_CAPTION_SCALE + 0.1]
        {
            let mut cap = base_caption();
            cap.words[0].scale = bad_scale;
            assert!(
                matches!(eval_cap(cap), Err(ProtoError::InvalidField { field: "caption_layer.word.scale", .. })),
                "bad word.scale {bad_scale:?} must be rejected"
            );
        }

        // Out-of-range word.font_weight must be rejected.
        for bad_weight in [0u16, MAX_FONT_WEIGHT + 1] {
            let mut cap = base_caption();
            cap.words[0].font_weight = bad_weight;
            assert!(
                matches!(
                    eval_cap(cap),
                    Err(ProtoError::InvalidField {
                        field: "caption_layer.word.font_weight",
                        ..
                    })
                ),
                "bad font_weight {bad_weight} must be rejected"
            );
        }

        // Empty word byte range must be rejected.
        {
            let mut cap = base_caption();
            cap.words[0].byte_start = 2;
            cap.words[0].byte_end = 2;
            assert!(matches!(
                eval_cap(cap),
                Err(ProtoError::InvalidField {
                    field: "caption_layer.word.range",
                    ..
                })
            ));
        }

        // Oversized word list (> MAX_CAPTION_WORDS_PER_LINE) must be rejected.
        {
            let word_count = usize::from(MAX_CAPTION_WORDS_PER_LINE) + 1;
            let full_text = vec!["a"; word_count].join(" ");
            let words: Vec<EvaluatedCaptionWord> = (0..word_count)
                .map(|i| {
                    let start = i * 2;
                    make_word(i, start, start + 1, 1.0, 700)
                })
                .collect();
            let mut cap = base_caption();
            cap.full_text = full_text;
            cap.words = words;
            assert!(matches!(
                eval_cap(cap),
                Err(ProtoError::InvalidField {
                    field: "caption_layer.words",
                    ..
                })
            ));
        }

        // Uncapped newline amplification (`"a\n".repeat(32_768)`) must be rejected BEFORE
        // splitting or invoking `measure_text`.
        {
            let mut cap = base_caption();
            cap.full_text = "a\n".repeat(32_768);
            cap.words = vec![make_word(0, 0, 1, 1.25, 800)];
            let frame = EvaluatedFrame {
                time: Ticks::new(50),
                composition_id: "comp-cap".to_string(),
                page_id: None,
                canvas_width: 1080,
                canvas_height: 1920,
                output_width: 1080,
                output_height: 1920,
                background: ColorRgba::from_u8(0, 0, 0, 255),
                layers: vec![EvaluatedLayer::Caption(cap)],
            };
            let mut measure_calls: usize = 0;
            let err = evaluate_frame_layout_diagnostics(
                &frame,
                &LayoutDiagnosticsConfig::default(),
                |_, _, _| {
                    measure_calls += 1;
                    Ok([10.0, 40.0])
                },
            );
            assert!(
                matches!(
                    err,
                    Err(ProtoError::InvalidField {
                        field: "caption_layer.full_text",
                        ..
                    })
                ),
                "excessive newline caption must be rejected: {err:?}"
            );
            assert_eq!(
                measure_calls, 0,
                "newline-amplification check must reject before invoking measure_text"
            );
        }
    }

    #[test]
    fn caption_fallback_discards_trailing_space_on_wrap_and_preserves_blank_line_height() {
        let make_word = |idx: usize, start: usize, end: usize, scale: f32, weight: u16| {
            EvaluatedCaptionWord {
                clip_id: format!("w-{idx}"),
                word_index: idx,
                text: "w".to_string(),
                byte_start: start,
                byte_end: end,
                state: CaptionWordState::Active,
                timeline_in: Ticks::ZERO,
                duration: Ticks::new(100),
                elapsed_ticks: Ticks::new(50),
                progress_bps: 5_000,
                progress: 0.5,
                scale,
                color: ColorRgba::from_u8(255, 255, 255, 255),
                font_weight: weight,
            }
        };

        // 1. Trailing space after a 95px word in a 100px box wraps cleanly without triggering
        //    a false `TextOverflow`.
        let wrap_cap = EvaluatedCaptionLayer {
            track_id: "track-cap".to_string(),
            active_clip_id: Some("clip-wrap".to_string()),
            active_word_index: Some(0),
            full_text: "ALPHA BETA".to_string(),
            language: "en".to_string(),
            mode: CaptionAnimationMode::Pop,
            font_family: "Liberation Sans".to_string(),
            font_size: 40.0,
            alignment: TextAlignment::Center,
            max_width: Some(100.0),
            base_color: ColorRgba::from_u8(255, 255, 255, 255),
            active_color: ColorRgba::from_u8(255, 220, 0, 255),
            spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
            background_pill: None,
            outline: None,
            shadow: None,
            words: vec![
                make_word(0, 0, 5, 1.2, 800),
                make_word(1, 6, 10, 1.0, 700),
            ],
            transform: Transform2D {
                x: 540.0,
                y: 960.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        };
        let wrap_frame = EvaluatedFrame {
            time: Ticks::new(50),
            composition_id: "comp-cap".to_string(),
            page_id: None,
            canvas_width: 1080,
            canvas_height: 1920,
            output_width: 1080,
            output_height: 1920,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![EvaluatedLayer::Caption(wrap_cap)],
        };
        let wrap_report = evaluate_frame_layout_diagnostics(
            &wrap_frame,
            &LayoutDiagnosticsConfig::default(),
            |text, _, _| match text {
                "ALPHA" => Ok([95.0, 48.0]),
                " " => Ok([10.0, 40.0]),
                "BETA" => Ok([70.0, 40.0]),
                other => panic!("unexpected span `{other}`"),
            },
        )
        .expect("wrap evaluation must succeed");
        assert!(
            wrap_report.diagnostics.is_empty(),
            "trailing space before wrap must NOT cause false TextOverflow: {:?}",
            wrap_report.diagnostics
        );

        // 2. Consecutive `\n` blank line (`"HELLO\n\nWORLD"`) adds fallback line height
        //    (`cap.font_size`) instead of `0.0`.
        let blank_cap = EvaluatedCaptionLayer {
            track_id: "track-cap".to_string(),
            active_clip_id: Some("clip-blank".to_string()),
            active_word_index: Some(0),
            full_text: "HELLO\n\nWORLD".to_string(),
            language: "en".to_string(),
            mode: CaptionAnimationMode::Pop,
            font_family: "Liberation Sans".to_string(),
            font_size: 40.0,
            alignment: TextAlignment::Center,
            max_width: Some(400.0),
            base_color: ColorRgba::from_u8(255, 255, 255, 255),
            active_color: ColorRgba::from_u8(255, 220, 0, 255),
            spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
            background_pill: None,
            outline: None,
            shadow: None,
            words: vec![
                make_word(0, 0, 5, 1.2, 800),
                make_word(1, 7, 12, 1.0, 700),
            ],
            transform: Transform2D {
                x: 540.0,
                y: 960.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        };
        let mut measure_fn = |text: &str, _lang: &str, _style: &TextStyle| -> Result<[f32; 2], ProtoError> {
            match text {
                "HELLO" => Ok([120.0, 48.0]),
                "WORLD" => Ok([120.0, 44.0]),
                other => panic!("unexpected span `{other}`"),
            }
        };
        let [w, h] = measure_caption_via_text_callback(&blank_cap, &mut measure_fn)
            .expect("blank-line caption measurement must succeed");
        assert_eq!(w, 400.0);
        // Expected height: 48.0 ("HELLO") + 40.0 (blank line = cap.font_size) + 44.0 ("WORLD") = 132.0
        assert!(
            (h - 132.0).abs() < 1e-3,
            "expected blank-line total height 132.0, got {h}"
        );
    }

    #[test]
    fn count_explicit_lines_handles_crlf_and_unicode_line_breaks() {
        assert_eq!(count_explicit_lines(""), 0);
        assert_eq!(count_explicit_lines("hello"), 1);
        assert_eq!(count_explicit_lines("a\nb"), 2);
        assert_eq!(count_explicit_lines("a\r\nb"), 2);
        assert_eq!(count_explicit_lines("a\rb"), 2);
        assert_eq!(count_explicit_lines("a\u{2028}b"), 2);
        assert_eq!(count_explicit_lines("a\u{2029}b"), 2);
        assert_eq!(count_explicit_lines("a\n\r"), 3);
        assert_eq!(count_explicit_lines("a\r\r\n"), 3);
        assert_eq!(
            count_explicit_lines(&format!("{}a", "a\r\n".repeat(MAX_TEXT_LINES - 1))),
            MAX_TEXT_LINES
        );
        assert_eq!(
            count_explicit_lines(&"a\r\n".repeat(MAX_TEXT_LINES)),
            MAX_TEXT_LINES + 1
        );
    }

    #[test]
    fn caption_explicit_line_break_amplification_rejected_before_measurement_on_both_paths() {
        let make_frame = |full_text: String| EvaluatedFrame {
            time: Ticks::new(50),
            composition_id: "comp-cap".to_string(),
            page_id: None,
            canvas_width: 1080,
            canvas_height: 1920,
            output_width: 1080,
            output_height: 1920,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![EvaluatedLayer::Caption(EvaluatedCaptionLayer {
                track_id: "track-cap".to_string(),
                active_clip_id: Some("clip-cap".to_string()),
                active_word_index: Some(0),
                full_text,
                language: "en".to_string(),
                mode: CaptionAnimationMode::Pop,
                font_family: "Liberation Sans".to_string(),
                font_size: 40.0,
                alignment: TextAlignment::Center,
                max_width: Some(400.0),
                base_color: ColorRgba::from_u8(255, 255, 255, 255),
                active_color: ColorRgba::from_u8(255, 220, 0, 255),
                spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
                background_pill: None,
                outline: None,
                shadow: None,
                words: vec![EvaluatedCaptionWord {
                    clip_id: "w-0".to_string(),
                    word_index: 0,
                    text: "a".to_string(),
                    byte_start: 0,
                    byte_end: 1,
                    state: CaptionWordState::Active,
                    timeline_in: Ticks::ZERO,
                    duration: Ticks::new(100),
                    elapsed_ticks: Ticks::new(50),
                    progress_bps: 5_000,
                    progress: 0.5,
                    scale: 1.25,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    font_weight: 800,
                }],
                transform: Transform2D {
                    x: 540.0,
                    y: 960.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            })],
        };

        let payloads = [
            ("lf_32768", "a\n".repeat(32_768)),
            ("cr_3000", "a\r".repeat(3_000)),
            ("ls_3000", "a\u{2028}".repeat(3_000)),
            ("ps_3000", "a\u{2029}".repeat(3_000)),
            ("crlf_over_limit", "a\r\n".repeat(MAX_TEXT_LINES)),
        ];

        let config = LayoutDiagnosticsConfig::default();
        for (label, text) in payloads {
            let frame = make_frame(text);

            let mut fallback_calls: usize = 0;
            let fallback_err = evaluate_frame_layout_diagnostics(&frame, &config, |_, _, _| {
                fallback_calls += 1;
                Ok([10.0, 40.0])
            });
            assert!(
                matches!(
                    fallback_err,
                    Err(ProtoError::InvalidField {
                        field: "caption_layer.full_text",
                        ..
                    })
                ),
                "fallback path must reject `{label}`: {fallback_err:?}"
            );
            assert_eq!(
                fallback_calls, 0,
                "fallback path must reject `{label}` before invoking measure_text"
            );

            let mut text_calls: usize = 0;
            let mut caption_calls: usize = 0;
            let dedicated_err = evaluate_frame_layout_diagnostics_with_captions(
                &frame,
                &config,
                |_, _, _| {
                    text_calls += 1;
                    Ok([10.0, 40.0].into())
                },
                |_| {
                    caption_calls += 1;
                    Ok([10.0, 40.0].into())
                },
            );
            assert!(
                matches!(
                    dedicated_err,
                    Err(ProtoError::InvalidField {
                        field: "caption_layer.full_text",
                        ..
                    })
                ),
                "dedicated caption callback path must reject `{label}`: {dedicated_err:?}"
            );
            assert_eq!(
                text_calls, 0,
                "dedicated path must reject `{label}` before invoking measure_text"
            );
            assert_eq!(
                caption_calls, 0,
                "dedicated path must reject `{label}` before invoking measure_caption"
            );
        }

        // Exact MAX_TEXT_LINES via CRLF (`\r\n` counted as a single break) must pass validation.
        let at_limit_frame = make_frame(format!("{}a", "a\r\n".repeat(MAX_TEXT_LINES - 1)));
        let mut caption_calls: usize = 0;
        let ok = evaluate_frame_layout_diagnostics_with_captions(
            &at_limit_frame,
            &config,
            |_, _, _| Ok([10.0, 40.0].into()),
            |_| {
                caption_calls += 1;
                Ok([120.0, 40.0].into())
            },
        );
        assert!(
            ok.is_ok(),
            "exact MAX_TEXT_LINES via CRLF must pass pre-shaping validation: {ok:?}"
        );
        assert_eq!(caption_calls, 1);
    }

    #[test]
    fn caption_fallback_wraps_non_word_gap_span_without_false_overflow() {
        let make_word = |idx: usize, text: &str, start: usize, end: usize, scale: f32, weight: u16| {
            EvaluatedCaptionWord {
                clip_id: format!("w-{idx}"),
                word_index: idx,
                text: text.to_string(),
                byte_start: start,
                byte_end: end,
                state: CaptionWordState::Active,
                timeline_in: Ticks::ZERO,
                duration: Ticks::new(100),
                elapsed_ticks: Ticks::new(50),
                progress_bps: 5_000,
                progress: 0.5,
                scale,
                color: ColorRgba::from_u8(255, 255, 255, 255),
                font_weight: weight,
            }
        };

        // `"ALPHA (BETA)"`: `"ALPHA"` is 90px, non-word gap `" ("` is 15px (90 + 15 > 100),
        // wrapped `"("` is 8px, `"BETA"` is 60px, tail `")"` is 8px -> wraps cleanly with zero
        // false `TextOverflow`.
        let cap = EvaluatedCaptionLayer {
            track_id: "track-cap".to_string(),
            active_clip_id: Some("clip-paren".to_string()),
            active_word_index: Some(0),
            full_text: "ALPHA (BETA)".to_string(),
            language: "en".to_string(),
            mode: CaptionAnimationMode::Pop,
            font_family: "Liberation Sans".to_string(),
            font_size: 40.0,
            alignment: TextAlignment::Center,
            max_width: Some(100.0),
            base_color: ColorRgba::from_u8(255, 255, 255, 255),
            active_color: ColorRgba::from_u8(255, 220, 0, 255),
            spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
            background_pill: None,
            outline: None,
            shadow: None,
            words: vec![
                make_word(0, "ALPHA", 0, 5, 1.2, 800),
                make_word(1, "BETA", 7, 11, 1.0, 700),
            ],
            transform: Transform2D {
                x: 540.0,
                y: 960.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        };
        let frame = EvaluatedFrame {
            time: Ticks::new(50),
            composition_id: "comp-cap".to_string(),
            page_id: None,
            canvas_width: 1080,
            canvas_height: 1920,
            output_width: 1080,
            output_height: 1920,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![EvaluatedLayer::Caption(cap)],
        };

        let report = evaluate_frame_layout_diagnostics(
            &frame,
            &LayoutDiagnosticsConfig::default(),
            |text, _, _| match text {
                "ALPHA" => Ok([90.0, 48.0]),
                " (" => Ok([15.0, 40.0]),
                "(" => Ok([8.0, 40.0]),
                "BETA" => Ok([60.0, 40.0]),
                ")" => Ok([8.0, 40.0]),
                other => panic!("unexpected span `{other}`"),
            },
        )
        .expect("non-word gap wrap evaluation must succeed");
        assert!(
            !report
                .diagnostics
                .iter()
                .any(|d| matches!(d, LayoutDiagnostic::TextOverflow { .. })),
            "wrapping non-word gap span `\" (\"` must NOT cause false TextOverflow: {:?}",
            report.diagnostics
        );
    }

    #[test]
    fn caption_decorations_count_without_a_caption_measurer() {
        use zonda_doc::{CaptionPillScope, CaptionPillStyle};

        let caption = |pill_scope: CaptionPillScope, active_word_index: Option<usize>| {
            EvaluatedLayer::Caption(EvaluatedCaptionLayer {
                track_id: "captions".to_string(),
                active_clip_id: None,
                active_word_index,
                full_text: "Hi".to_string(),
                language: "en".to_string(),
                mode: CaptionAnimationMode::Pop,
                font_family: "Liberation Sans".to_string(),
                font_size: 40.0,
                alignment: TextAlignment::Center,
                max_width: None,
                base_color: ColorRgba::from_u8(255, 255, 255, 255),
                active_color: ColorRgba::from_u8(255, 255, 255, 255),
                spoken_color: ColorRgba::from_u8(255, 255, 255, 255),
                background_pill: Some(CaptionPillStyle {
                    scope: pill_scope,
                    color: ColorRgba::from_u8(0, 0, 0, 255),
                    padding_x: 30.0,
                    padding_y: 4.0,
                    corner_radius: 0.0,
                }),
                outline: None,
                shadow: None,
                words: Vec::new(),
                // The 100 px wide layout box ends 20 px before the right edge.
                transform: Transform2D {
                    x: 930.0,
                    y: 500.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            })
        };
        let overshoot = |layer: EvaluatedLayer| {
            let frame = EvaluatedFrame {
                composition_id: "comp".to_string(),
                page_id: None,
                time: Ticks::ZERO,
                canvas_width: 1000,
                canvas_height: 1000,
                output_width: 1000,
                output_height: 1000,
                background: ColorRgba::from_u8(0, 0, 0, 255),
                layers: vec![layer],
            };
            let config = LayoutDiagnosticsConfig::default();
            evaluate_frame_layout_diagnostics(&frame, &config, |_, _, _| Ok([100.0, 50.0]))
                .expect("diagnostics")
                .diagnostics
                .into_iter()
                .find_map(|d| match d {
                    LayoutDiagnostic::OutOfBounds { overshoot_px, .. } => Some(overshoot_px),
                    _ => None,
                })
        };

        assert_eq!(overshoot(caption(CaptionPillScope::Phrase, None)), Some(10.0));
        assert_eq!(overshoot(caption(CaptionPillScope::ActiveWord, Some(0))), Some(10.0));
        assert_eq!(overshoot(caption(CaptionPillScope::ActiveWord, None)), None);
        assert_eq!(overshoot(caption(CaptionPillScope::None, None)), None);
    }
}

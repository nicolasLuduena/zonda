use serde::{Deserialize, Serialize};
use zonda_doc::{
    EvaluatedCaptionLayer, EvaluatedFrame, EvaluatedImageLayer, EvaluatedLayer, EvaluatedScene,
    EvaluatedTextLayer, EvaluatedVideoLayer, EvaluatedVisualSource, MAX_CANVAS_DIMENSION,
    TextStyle, Transform2D, validate_identifier,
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
            Self::TextOverflow { layer_id, .. }
            | Self::OutOfBounds { layer_id, .. }
            | Self::SafeZoneViolation { layer_id, .. }
            | Self::TextShapeCollision { layer_id, .. } => layer_id.as_str(),
        }
    }

    /// Exhaustively validates all identifiers and numeric invariants of this diagnostic.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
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
            if *total_count <= diagnostics.len() {
                return Err(ProtoError::InvalidField {
                    field: "layout_diagnostic_report.total_count",
                    reason: "truncated report must have total_count > diagnostics.len()",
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
    evaluate_layers_layout_diagnostics(
        scene.canvas_width,
        scene.canvas_height,
        &scene.layers,
        config,
        measure_text,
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
    evaluate_layers_layout_diagnostics(
        frame.canvas_width,
        frame.canvas_height,
        &frame.layers,
        config,
        measure_text,
    )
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
}

fn evaluate_layers_layout_diagnostics<F>(
    canvas_width: u32,
    canvas_height: u32,
    layers: &[EvaluatedLayer],
    config: &LayoutDiagnosticsConfig,
    mut measure_text: F,
) -> Result<LayoutDiagnosticReport, ProtoError>
where
    F: FnMut(&str, &str, &TextStyle) -> Result<[f32; 2], ProtoError>,
{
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

    let canvas_w = f64::from(canvas_width);
    let canvas_h = f64::from(canvas_height);
    let mut diagnostics = Vec::new();
    let mut text_boxes: Vec<MeasuredTextBox> = Vec::new();

    for layer in layers {
        match layer {
            EvaluatedLayer::Audio(_) => {}
            EvaluatedLayer::Image(img) => {
                evaluate_image_layer(img, canvas_w, canvas_h, config, &mut diagnostics)?;
            }
            EvaluatedLayer::Video(vid) => {
                evaluate_video_layer(vid, canvas_w, canvas_h, config, &mut diagnostics)?;
            }
            EvaluatedLayer::Text(txt) => {
                evaluate_text_layer(
                    txt,
                    canvas_w,
                    canvas_h,
                    config,
                    &mut measure_text,
                    &mut diagnostics,
                    &mut text_boxes,
                )?;
            }
            EvaluatedLayer::Caption(cap) => {
                evaluate_caption_layer(
                    cap,
                    canvas_w,
                    canvas_h,
                    config,
                    &mut measure_text,
                    &mut diagnostics,
                    &mut text_boxes,
                )?;
            }
            EvaluatedLayer::Filtered(filtered) => {
                evaluate_visual_source(
                    &filtered.source,
                    canvas_w,
                    canvas_h,
                    config,
                    &mut measure_text,
                    &mut diagnostics,
                    &mut text_boxes,
                )?;
            }
            EvaluatedLayer::Transition(tr) => {
                evaluate_visual_source(
                    &tr.from.source,
                    canvas_w,
                    canvas_h,
                    config,
                    &mut measure_text,
                    &mut diagnostics,
                    &mut text_boxes,
                )?;
                evaluate_visual_source(
                    &tr.to.source,
                    canvas_w,
                    canvas_h,
                    config,
                    &mut measure_text,
                    &mut diagnostics,
                    &mut text_boxes,
                )?;
            }
        }
    }

    // Pairwise text-vs-text substantial overlap heuristic.
    for (i, a) in text_boxes.iter().enumerate() {
        let Some(rest) = text_boxes.get(i.saturating_add(1)..) else {
            continue;
        };
        for b in rest {
            if a.layer_id == b.layer_id {
                continue;
            }
            let ix0 = a.aabb.min_x.max(b.aabb.min_x);
            let iy0 = a.aabb.min_y.max(b.aabb.min_y);
            let ix1 = a.aabb.max_x.min(b.aabb.max_x);
            let iy1 = a.aabb.max_y.min(b.aabb.max_y);
            let iw = (ix1 - ix0).max(0.0);
            let ih = (iy1 - iy0).max(0.0);
            let overlap_area = iw * ih;
            let min_area = a.aabb.area().min(b.aabb.area());
            if overlap_area <= MIN_COLLISION_AREA_PX || min_area <= 0.0 {
                continue;
            }
            let ratio = (overlap_area / min_area).clamp(0.0, 1.0);
            if ratio + 1e-6 >= f64::from(config.collision_overlap_ratio) {
                let area_f32 = overlap_area as f32;
                let ratio_f32 = (ratio as f32).clamp(f32::MIN_POSITIVE, 1.0);
                if area_f32.is_finite() && ratio_f32.is_finite() {
                    diagnostics.push(LayoutDiagnostic::TextShapeCollision {
                        layer_id: a.layer_id.clone(),
                        other_layer_id: b.layer_id.clone(),
                        overlap_area_px: area_f32,
                        overlap_ratio: ratio_f32,
                    });
                }
            }
        }
    }

    let total_count = diagnostics.len();
    let truncated = total_count > config.max_diagnostics;
    if truncated {
        diagnostics.truncate(config.max_diagnostics);
    }

    let report = LayoutDiagnosticReport {
        canvas_width,
        canvas_height,
        diagnostics,
        truncated,
        total_count,
    };
    report.validate()?;
    Ok(report)
}

fn evaluate_visual_source<F>(
    source: &EvaluatedVisualSource,
    canvas_w: f64,
    canvas_h: f64,
    config: &LayoutDiagnosticsConfig,
    measure_text: &mut F,
    diagnostics: &mut Vec<LayoutDiagnostic>,
    text_boxes: &mut Vec<MeasuredTextBox>,
) -> Result<(), ProtoError>
where
    F: FnMut(&str, &str, &TextStyle) -> Result<[f32; 2], ProtoError>,
{
    match source {
        EvaluatedVisualSource::Image(img) => {
            evaluate_image_layer(img, canvas_w, canvas_h, config, diagnostics)
        }
        EvaluatedVisualSource::Video(vid) => {
            evaluate_video_layer(vid, canvas_w, canvas_h, config, diagnostics)
        }
        EvaluatedVisualSource::Text(txt) => {
            evaluate_text_layer(txt, canvas_w, canvas_h, config, measure_text, diagnostics, text_boxes)
        }
        EvaluatedVisualSource::Caption(cap) => {
            evaluate_caption_layer(cap, canvas_w, canvas_h, config, measure_text, diagnostics, text_boxes)
        }
    }
}

fn evaluate_image_layer(
    img: &EvaluatedImageLayer,
    canvas_w: f64,
    canvas_h: f64,
    config: &LayoutDiagnosticsConfig,
    diagnostics: &mut Vec<LayoutDiagnostic>,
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
    push_out_of_bounds(&img.layer_id, aabb, canvas_w, canvas_h, diagnostics);
    push_foreground_safe_zone(&img.layer_id, aabb, canvas_w, canvas_h, config, diagnostics);
    Ok(())
}

fn evaluate_video_layer(
    vid: &EvaluatedVideoLayer,
    canvas_w: f64,
    canvas_h: f64,
    config: &LayoutDiagnosticsConfig,
    diagnostics: &mut Vec<LayoutDiagnostic>,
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
    push_out_of_bounds(&vid.clip_id, aabb, canvas_w, canvas_h, diagnostics);
    push_foreground_safe_zone(&vid.clip_id, aabb, canvas_w, canvas_h, config, diagnostics);
    Ok(())
}

fn evaluate_text_layer<F>(
    txt: &EvaluatedTextLayer,
    canvas_w: f64,
    canvas_h: f64,
    config: &LayoutDiagnosticsConfig,
    measure_text: &mut F,
    diagnostics: &mut Vec<LayoutDiagnostic>,
    text_boxes: &mut Vec<MeasuredTextBox>,
) -> Result<(), ProtoError>
where
    F: FnMut(&str, &str, &TextStyle) -> Result<[f32; 2], ProtoError>,
{
    if !is_visible_opacity(txt.opacity)? {
        return Ok(());
    }
    if txt.text.trim().is_empty() {
        return Ok(());
    }
    validate_diag_layer_id(&txt.layer_id, "text_layer.layer_id")?;
    let [mw, mh] = measure_text(&txt.text, &txt.language, &txt.style)?;
    validate_measured_size([mw, mh])?;
    let aabb = compute_layer_aabb([mw, mh], txt.transform)?;

    push_text_overflow(
        &txt.layer_id,
        [mw, mh],
        txt.style.max_width,
        txt.transform,
        aabb,
        canvas_w,
        canvas_h,
        config,
        diagnostics,
    );
    push_out_of_bounds(&txt.layer_id, aabb, canvas_w, canvas_h, diagnostics);
    push_title_safe_zone(&txt.layer_id, aabb, canvas_w, canvas_h, config, diagnostics);
    text_boxes.push(MeasuredTextBox {
        layer_id: txt.layer_id.clone(),
        aabb,
    });
    Ok(())
}

fn evaluate_caption_layer<F>(
    cap: &EvaluatedCaptionLayer,
    canvas_w: f64,
    canvas_h: f64,
    config: &LayoutDiagnosticsConfig,
    measure_text: &mut F,
    diagnostics: &mut Vec<LayoutDiagnostic>,
    text_boxes: &mut Vec<MeasuredTextBox>,
) -> Result<(), ProtoError>
where
    F: FnMut(&str, &str, &TextStyle) -> Result<[f32; 2], ProtoError>,
{
    if !is_visible_opacity(cap.opacity)? {
        return Ok(());
    }
    if cap.full_text.trim().is_empty() {
        return Ok(());
    }
    let layer_id = cap.active_clip_id.as_deref().unwrap_or(&cap.track_id);
    validate_diag_layer_id(layer_id, "caption_layer.layer_id")?;

    let font_weight = cap.words.first().map_or(700, |w| w.font_weight);
    let style = TextStyle {
        font_family: cap.font_family.clone(),
        font_size: cap.font_size,
        font_weight,
        color: cap.base_color,
        alignment: cap.alignment,
        max_width: cap.max_width,
    };
    let [mw, mh] = measure_text(&cap.full_text, &cap.language, &style)?;
    validate_measured_size([mw, mh])?;
    let aabb = compute_layer_aabb([mw, mh], cap.transform)?;

    push_text_overflow(
        layer_id,
        [mw, mh],
        cap.max_width,
        cap.transform,
        aabb,
        canvas_w,
        canvas_h,
        config,
        diagnostics,
    );
    push_out_of_bounds(layer_id, aabb, canvas_w, canvas_h, diagnostics);
    push_title_safe_zone(layer_id, aabb, canvas_w, canvas_h, config, diagnostics);
    text_boxes.push(MeasuredTextBox {
        layer_id: layer_id.to_string(),
        aabb,
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_text_overflow(
    layer_id: &str,
    measured: [f32; 2],
    max_width: Option<f32>,
    transform: Transform2D,
    aabb: Aabb,
    canvas_w: f64,
    canvas_h: f64,
    config: &LayoutDiagnosticsConfig,
    diagnostics: &mut Vec<LayoutDiagnostic>,
) {
    let [mw, _mh] = measured;
    let box_overflow_x = match max_width {
        Some(declared_w) if declared_w.is_finite() && declared_w > 0.0 => {
            (f64::from(mw) - f64::from(declared_w)).max(0.0) * f64::from(transform.scale_x.abs())
        }
        _ => 0.0,
    };

    let ratio = f64::from(config.text_safe_margin_ratio);
    let margin_x = canvas_w * ratio;
    let margin_y = canvas_h * ratio;
    let safe_left = margin_x;
    let safe_right = canvas_w - margin_x;
    let safe_top = margin_y;
    let safe_bottom = canvas_h - margin_y;

    let margin_overflow_x = (safe_left - aabb.min_x).max(0.0) + (aabb.max_x - safe_right).max(0.0);
    let margin_overflow_y = (safe_top - aabb.min_y).max(0.0) + (aabb.max_y - safe_bottom).max(0.0);

    let overflow_x_px = clean_positive(box_overflow_x.max(margin_overflow_x));
    let overflow_y_px = clean_positive(margin_overflow_y);

    if overflow_x_px > 0.0 || overflow_y_px > 0.0 {
        diagnostics.push(LayoutDiagnostic::TextOverflow {
            layer_id: layer_id.to_string(),
            overflow_x_px,
            overflow_y_px,
        });
    }
}

fn push_out_of_bounds(
    layer_id: &str,
    aabb: Aabb,
    canvas_w: f64,
    canvas_h: f64,
    diagnostics: &mut Vec<LayoutDiagnostic>,
) {
    let edges = [
        (CanvasEdge::Left, -aabb.min_x),
        (CanvasEdge::Right, aabb.max_x - canvas_w),
        (CanvasEdge::Top, -aabb.min_y),
        (CanvasEdge::Bottom, aabb.max_y - canvas_h),
    ];
    for (edge, raw_overshoot) in edges {
        let overshoot_px = clean_positive(raw_overshoot);
        if overshoot_px > 0.0 {
            diagnostics.push(LayoutDiagnostic::OutOfBounds {
                layer_id: layer_id.to_string(),
                edge,
                overshoot_px,
            });
        }
    }
}

fn push_title_safe_zone(
    layer_id: &str,
    aabb: Aabb,
    canvas_w: f64,
    canvas_h: f64,
    config: &LayoutDiagnosticsConfig,
    diagnostics: &mut Vec<LayoutDiagnostic>,
) {
    let Some(zones) = config.safe_zones else {
        return;
    };
    let overlap_px = zone_protrusion_px(aabb, zones.title_safe, canvas_w, canvas_h);
    if overlap_px > 0.0 {
        diagnostics.push(LayoutDiagnostic::SafeZoneViolation {
            layer_id: layer_id.to_string(),
            zone_kind: SafeZoneKind::TitleSafe,
            overlap_px,
        });
    }
}

fn push_foreground_safe_zone(
    layer_id: &str,
    aabb: Aabb,
    canvas_w: f64,
    canvas_h: f64,
    config: &LayoutDiagnosticsConfig,
    diagnostics: &mut Vec<LayoutDiagnostic>,
) {
    let Some(zones) = config.safe_zones else {
        return;
    };
    let canvas_area = canvas_w * canvas_h;
    if canvas_area > 0.0 && aabb.area() >= canvas_area * FULL_BLEED_AREA_RATIO {
        return;
    }
    let overlap_px = zone_protrusion_px(aabb, zones.action_safe, canvas_w, canvas_h);
    if overlap_px > 0.0 {
        diagnostics.push(LayoutDiagnostic::SafeZoneViolation {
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
    } else {
        let out = value as f32;
        if out.is_finite() && out > 0.0 {
            out
        } else {
            0.0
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
    if id.is_empty()
        || id.len() > 128
        || id.contains('\0')
        || id.contains("..")
        || id.contains('/')
        || id.contains('\\')
        || id.starts_with('.')
        || id.ends_with('.')
        || id.chars().any(|c| c.is_whitespace() || c.is_control())
        || validate_identifier(id, field).is_err()
    {
        return Err(ProtoError::InvalidField {
            field,
            reason: "layer_id must be a valid identifier without path traversal or whitespace",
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

    let half_w = 0.5 * f64::from(nw) * f64::from(scale_x.abs());
    let half_h = 0.5 * f64::from(nh) * f64::from(scale_y.abs());
    let (sin_t, cos_t) = exact_sin_cos_deg(f64::from(rotation_deg));
    let cx = f64::from(x);
    let cy = f64::from(y);

    let local_corners = [
        (-half_w, -half_h),
        (half_w, -half_h),
        (-half_w, half_h),
        (half_w, half_h),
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

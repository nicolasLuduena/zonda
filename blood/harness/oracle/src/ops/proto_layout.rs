//! `zonda-proto` D9 operation: pure layout diagnostics (`proto.layout_report`).
//!
//! Supports three modes:
//! - `"project"`: evaluates a `Project` (F7 fixture or generated) via `zonda-doc` and runs
//!   `evaluate_{scene,frame}_layout_diagnostics[_with_captions]` with recorded/deterministic measurements.
//! - `"direct"`: builds an `EvaluatedScene` or `EvaluatedFrame` directly from JSON descriptors
//!   (including non-finite floats and compact grid patterns for >256-box sweep-and-prune testing)
//!   and runs layout diagnostics directly.
//! - `"decode_report"` / `"decode_diagnostic"` / `"decode_safe_zones"`: strict `serde_json` decode
//!   + `.validate()` + canonical JSON re-serialization.

use serde_json::Value;
use zonda_doc::{
    CaptionAnimationMode, CaptionOutlineStyle, CaptionPillScope, CaptionPillStyle,
    CaptionShadowStyle, CaptionWordState, ColorRgba, EvaluatedAudioLayer, EvaluatedCaptionLayer,
    EvaluatedCaptionWord, EvaluatedFilteredLayer, EvaluatedFrame, EvaluatedImageLayer,
    EvaluatedLayer, EvaluatedScene, EvaluatedShaderPass, EvaluatedShapeLayer, EvaluatedTextLayer,
    EvaluatedTransitionInput, EvaluatedTransitionLayer, EvaluatedVideoLayer, EvaluatedVisualSource,
    FontFallback, MediaStorage, Project, ShaderKind, ShaderSource, ShapeFill, ShapeGeometry,
    ShapeLayer, ShapeStroke, TextAlignment, TextMeasurement, TextStyle, Transform2D, eval,
    eval_deliverable, eval_deliverable_at, eval_static_composition, eval_static_composition_pages,
};
use zonda_proto::{
    LayoutDiagnostic, LayoutDiagnosticReport, LayoutDiagnosticsConfig, NormalizedZoneRect,
    ProtoError, SafeZoneBounds, evaluate_frame_layout_diagnostics,
    evaluate_frame_layout_diagnostics_with_captions, evaluate_scene_layout_diagnostics,
    evaluate_scene_layout_diagnostics_with_captions,
};
use zonda_time::{Rational, Ticks};

use super::{Table, answer, bad, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[("proto.layout_report", layout_report)];

fn layout_report(a: &Args) -> Answer {
    let mode = text(a, "mode")?;
    match mode {
        "project" => run_project_mode(a),
        "direct" => run_direct_mode(a),
        "decode_report" => {
            let raw = text(a, "text")?;
            let res: Result<LayoutDiagnosticReport, ProtoError> = (|| {
                let report: LayoutDiagnosticReport =
                    serde_json::from_str(raw).map_err(|source| ProtoError::MalformedJson { source })?;
                report.validate()?;
                Ok(report)
            })();
            answer(res)
        }
        "decode_diagnostic" => {
            let raw = text(a, "text")?;
            let res: Result<LayoutDiagnostic, ProtoError> = (|| {
                let diag: LayoutDiagnostic =
                    serde_json::from_str(raw).map_err(|source| ProtoError::MalformedJson { source })?;
                diag.validate()?;
                Ok(diag)
            })();
            answer(res)
        }
        "decode_safe_zones" => {
            let raw = text(a, "text")?;
            let res: Result<SafeZoneBounds, ProtoError> = (|| {
                let zones: SafeZoneBounds =
                    serde_json::from_str(raw).map_err(|source| ProtoError::MalformedJson { source })?;
                zones.validate()?;
                Ok(zones)
            })();
            answer(res)
        }
        other => bad(format!("unknown proto.layout_report mode `{other}`")),
    }
}

fn parse_f32_ext(v: &Value, what: &str) -> Result<f32, Fail> {
    if let Some(n) = v.as_f64() {
        return Ok(n as f32);
    }
    if let Some(s) = v.as_str() {
        return match s {
            "nan" => Ok(f32::NAN),
            "inf" => Ok(f32::INFINITY),
            "-inf" => Ok(f32::NEG_INFINITY),
            "max" => Ok(f32::MAX),
            other => bad(format!("invalid float sentinel `{other}` for {what}")),
        };
    }
    bad(format!("expected number or float sentinel for {what}"))
}

fn field_f32_ext(obj: &Value, key: &str, default: f32) -> Result<f32, Fail> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => parse_f32_ext(v, key),
    }
}

fn field_opt_f32_ext(obj: &Value, key: &str) -> Result<Option<f32>, Fail> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => Ok(Some(parse_f32_ext(v, key)?)),
    }
}

fn field_str<'a>(obj: &'a Value, key: &str, default: &'a str) -> Result<&'a str, Fail> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_str().ok_or_else(|| Fail::BadRequest(format!("expected string for `{key}`"))),
    }
}

fn field_u64(obj: &Value, key: &str, default: u64) -> Result<u64, Fail> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_u64().ok_or_else(|| Fail::BadRequest(format!("expected u64 for `{key}`"))),
    }
}

fn field_bool(obj: &Value, key: &str, default: bool) -> Result<bool, Fail> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_bool().ok_or_else(|| Fail::BadRequest(format!("expected bool for `{key}`"))),
    }
}

fn parse_zone_rect(v: &Value) -> Result<NormalizedZoneRect, Fail> {
    Ok(NormalizedZoneRect {
        x: field_f32_ext(v, "x", 0.0)?,
        y: field_f32_ext(v, "y", 0.0)?,
        width: field_f32_ext(v, "width", 1.0)?,
        height: field_f32_ext(v, "height", 1.0)?,
    })
}

fn parse_config(a: &Args) -> Result<LayoutDiagnosticsConfig, Fail> {
    let mut cfg = LayoutDiagnosticsConfig::default();
    let Some(v) = a.get("config") else {
        return Ok(cfg);
    };
    if v.is_null() {
        return Ok(cfg);
    }
    if let Some(sz) = v.get("safe_zones") {
        if sz.is_null() {
            cfg.safe_zones = None;
        } else if sz.as_str() == Some("standard_90_80") {
            cfg.safe_zones = Some(SafeZoneBounds::standard_90_80());
        } else {
            let action_safe = sz
                .get("action_safe")
                .ok_or_else(|| Fail::BadRequest("missing action_safe".to_string()))?;
            let title_safe = sz
                .get("title_safe")
                .ok_or_else(|| Fail::BadRequest("missing title_safe".to_string()))?;
            cfg.safe_zones = Some(SafeZoneBounds {
                action_safe: parse_zone_rect(action_safe)?,
                title_safe: parse_zone_rect(title_safe)?,
            });
        }
    }
    if v.get("text_safe_margin_ratio").is_some() {
        cfg.text_safe_margin_ratio = field_f32_ext(v, "text_safe_margin_ratio", cfg.text_safe_margin_ratio)?;
    }
    if v.get("collision_overlap_ratio").is_some() {
        cfg.collision_overlap_ratio = field_f32_ext(v, "collision_overlap_ratio", cfg.collision_overlap_ratio)?;
    }
    if v.get("max_diagnostics").is_some() {
        cfg.max_diagnostics = field_u64(v, "max_diagnostics", cfg.max_diagnostics as u64)? as usize;
    }
    Ok(cfg)
}

#[derive(Clone)]
struct RecordedEntry {
    key: String,
    size: [f32; 2],
    visual_bounds: Option<[f32; 4]>,
    font_fallback: Option<FontFallback>,
}

struct MeasureTable {
    texts: Vec<RecordedEntry>,
    captions: Vec<RecordedEntry>,
    proportional: bool,
    fixed_size: [f32; 2],
    default_fallback: Option<FontFallback>,
}

impl MeasureTable {
    fn parse(a: &Args) -> Result<Self, Fail> {
        let mut table = Self {
            texts: Vec::new(),
            captions: Vec::new(),
            proportional: true,
            fixed_size: [120.0, 40.0],
            default_fallback: None,
        };
        let Some(m) = a.get("measurements") else {
            return Ok(table);
        };
        if m.is_null() {
            return Ok(table);
        }
        table.proportional = field_str(m, "formula", "proportional")? == "proportional";
        if let Some(arr) = m.get("fixed_size").and_then(Value::as_array) {
            if arr.len() != 2 {
                return bad("fixed_size must have 2 elements".to_string());
            }
            table.fixed_size = [
                parse_f32_ext(&arr[0], "fixed_size[0]")?,
                parse_f32_ext(&arr[1], "fixed_size[1]")?,
            ];
        }
        if let Some(fb) = m.get("default_fallback")
            && !fb.is_null()
        {
            table.default_fallback = Some(FontFallback {
                requested: field_str(fb, "requested", "Missing")?.to_string(),
                resolved: field_str(fb, "resolved", "Liberation Sans")?.to_string(),
            });
        }
        if let Some(entries) = m.get("texts").and_then(Value::as_array) {
            for e in entries {
                table.texts.push(parse_recorded_entry(e, "match")?);
            }
        }
        if let Some(entries) = m.get("captions").and_then(Value::as_array) {
            for e in entries {
                table.captions.push(parse_recorded_entry(e, "layer_id")?);
            }
        }
        Ok(table)
    }

    fn measure_text(&self, text: &str, _lang: &str, style: &TextStyle) -> TextMeasurement {
        for entry in &self.texts {
            if entry.key == text {
                let mut m = TextMeasurement::from(entry.size);
                if let Some(vb) = entry.visual_bounds {
                    m.visual_bounds = vb;
                }
                m.font_fallback = entry.font_fallback.clone();
                return m;
            }
        }
        let size = if self.proportional {
            let weight_factor = if style.font_weight >= 700 { 1.15_f32 } else { 1.0_f32 };
            let chars = text.chars().count().max(1) as f32;
            let raw_w = chars * style.font_size * 0.6_f32 * weight_factor;
            match style.max_width {
                Some(mw) if mw.is_finite() && mw > 0.0 && raw_w > mw => {
                    let lines = (raw_w / mw).ceil().max(1.0);
                    [mw, lines * style.font_size * 1.2_f32]
                }
                _ => [raw_w, style.font_size * 1.2_f32],
            }
        } else {
            self.fixed_size
        };
        let mut m = TextMeasurement::from(size);
        m.font_fallback = self.default_fallback.clone();
        m
    }

    fn measure_caption(&self, cap: &EvaluatedCaptionLayer) -> TextMeasurement {
        let id = cap.active_clip_id.as_deref().unwrap_or(&cap.track_id);
        for entry in &self.captions {
            if entry.key == id {
                let mut m = TextMeasurement::from(entry.size);
                m.visual_bounds = entry
                    .visual_bounds
                    .unwrap_or_else(|| cap.estimate_visual_bounds(entry.size));
                m.font_fallback = entry.font_fallback.clone();
                return m;
            }
        }
        let default_weight = cap.words.first().map_or(700, |w| w.font_weight);
        let max_scale = cap
            .words
            .iter()
            .fold(1.0_f32, |acc, w| acc.max(w.scale));
        let style = TextStyle {
            font_family: cap.font_family.clone(),
            font_size: (cap.font_size * max_scale).clamp(1.0, 1024.0),
            font_weight: default_weight,
            color: cap.base_color,
            alignment: cap.alignment,
            max_width: cap.max_width,
        };
        let mut m = self.measure_text(&cap.full_text, &cap.language, &style);
        m.visual_bounds = cap.estimate_visual_bounds(m.size);
        m
    }
}

fn parse_recorded_entry(e: &Value, key_field: &str) -> Result<RecordedEntry, Fail> {
    let key = field_str(e, key_field, "")?.to_string();
    let sz_arr = e
        .get("size")
        .and_then(Value::as_array)
        .ok_or_else(|| Fail::BadRequest("measurement entry missing `size`".to_string()))?;
    if sz_arr.len() != 2 {
        return bad("measurement `size` must have 2 elements".to_string());
    }
    let size = [
        parse_f32_ext(&sz_arr[0], "size[0]")?,
        parse_f32_ext(&sz_arr[1], "size[1]")?,
    ];
    let visual_bounds = if let Some(vb) = e.get("visual_bounds")
        && !vb.is_null()
    {
        let arr = vb
            .as_array()
            .ok_or_else(|| Fail::BadRequest("visual_bounds must be an array".to_string()))?;
        if arr.len() != 4 {
            return bad("visual_bounds must have 4 elements".to_string());
        }
        Some([
            parse_f32_ext(&arr[0], "visual_bounds[0]")?,
            parse_f32_ext(&arr[1], "visual_bounds[1]")?,
            parse_f32_ext(&arr[2], "visual_bounds[2]")?,
            parse_f32_ext(&arr[3], "visual_bounds[3]")?,
        ])
    } else {
        None
    };
    let font_fallback = if let Some(fb) = e.get("font_fallback")
        && !fb.is_null()
    {
        Some(FontFallback {
            requested: field_str(fb, "requested", "Missing")?.to_string(),
            resolved: field_str(fb, "resolved", "Liberation Sans")?.to_string(),
        })
    } else {
        None
    };
    Ok(RecordedEntry {
        key,
        size,
        visual_bounds,
        font_fallback,
    })
}

fn run_project_mode(a: &Args) -> Answer {
    let project_raw = text(a, "project")?;
    let target = text(a, "target")?;
    let id = text(a, "id")?;
    let page_idx = match a.get("page") {
        None | Some(Value::Null) => 0usize,
        Some(v) => v
            .as_u64()
            .ok_or_else(|| Fail::BadRequest("invalid `page`".to_string()))? as usize,
    };
    let t = match a.get("t") {
        None | Some(Value::Null) => Ticks::ZERO,
        Some(v) => Ticks::new(
            v.as_i64()
                .ok_or_else(|| Fail::BadRequest("invalid `t`".to_string()))?,
        ),
    };
    let config = parse_config(a)?;
    let with_captions = match a.get("with_captions") {
        None | Some(Value::Null) => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| Fail::BadRequest("invalid `with_captions`".to_string()))?,
    };
    let table = MeasureTable::parse(a)?;

    let project: Project = serde_json::from_str(project_raw)
        .map_err(|e| Fail::BadRequest(format!("fixture project parse failed: {e}")))?;

    let report: Result<LayoutDiagnosticReport, ProtoError> = match target {
        "static_composition" => {
            let scene = eval_static_composition(&project, id)
                .map_err(|e| Fail::BadRequest(format!("fixture eval failed: {e}")))?;
            eval_scene_with_table(&scene, &config, with_captions, &table)
        }
        "static_page" => {
            let pages = eval_static_composition_pages(&project, id)
                .map_err(|e| Fail::BadRequest(format!("fixture eval pages failed: {e}")))?;
            let scene = pages
                .get(page_idx)
                .ok_or_else(|| Fail::BadRequest(format!("page index {page_idx} out of range")))?;
            eval_scene_with_table(scene, &config, with_captions, &table)
        }
        "deliverable" => {
            let scene = eval_deliverable(&project, id)
                .map_err(|e| Fail::BadRequest(format!("fixture eval deliverable failed: {e}")))?;
            eval_scene_with_table(&scene, &config, with_captions, &table)
        }
        "frame" => {
            let frame = eval(&project, id, t)
                .map_err(|e| Fail::BadRequest(format!("fixture eval frame failed: {e}")))?;
            eval_frame_with_table(&frame, &config, with_captions, &table)
        }
        "deliverable_at" => {
            let frame = eval_deliverable_at(&project, id, t)
                .map_err(|e| Fail::BadRequest(format!("fixture eval deliverable_at failed: {e}")))?;
            eval_frame_with_table(&frame, &config, with_captions, &table)
        }
        other => return bad(format!("unknown target `{other}`")),
    };
    answer(report)
}

fn eval_scene_with_table(
    scene: &EvaluatedScene,
    config: &LayoutDiagnosticsConfig,
    with_captions: bool,
    table: &MeasureTable,
) -> Result<LayoutDiagnosticReport, ProtoError> {
    if with_captions {
        evaluate_scene_layout_diagnostics_with_captions(
            scene,
            config,
            |t, l, s| Ok(table.measure_text(t, l, s)),
            |c| Ok(table.measure_caption(c)),
        )
    } else {
        evaluate_scene_layout_diagnostics(scene, config, |t, l, s| {
            Ok(table.measure_text(t, l, s).size)
        })
    }
}

fn eval_frame_with_table(
    frame: &EvaluatedFrame,
    config: &LayoutDiagnosticsConfig,
    with_captions: bool,
    table: &MeasureTable,
) -> Result<LayoutDiagnosticReport, ProtoError> {
    if with_captions {
        evaluate_frame_layout_diagnostics_with_captions(
            frame,
            config,
            |t, l, s| Ok(table.measure_text(t, l, s)),
            |c| Ok(table.measure_caption(c)),
        )
    } else {
        evaluate_frame_layout_diagnostics(frame, config, |t, l, s| {
            Ok(table.measure_text(t, l, s).size)
        })
    }
}

fn run_direct_mode(a: &Args) -> Answer {
    let kind = match a.get("kind").and_then(Value::as_str) {
        Some(k) => k,
        None => "scene",
    };
    let canvas_width = match a.get("canvas_width").and_then(Value::as_u64) {
        Some(v) => v as u32,
        None => 1080,
    };
    let canvas_height = match a.get("canvas_height").and_then(Value::as_u64) {
        Some(v) => v as u32,
        None => 1080,
    };
    let config = parse_config(a)?;
    let with_captions = match a.get("with_captions") {
        None | Some(Value::Null) => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| Fail::BadRequest("invalid `with_captions`".to_string()))?,
    };
    let table = MeasureTable::parse(a)?;

    let mut layers: Vec<EvaluatedLayer> = Vec::new();
    if let Some(arr) = a.get("layers").and_then(Value::as_array) {
        for item in arr {
            layers.push(parse_direct_layer(item)?);
        }
    }
    if let Some(grid) = a.get("repeat_grid")
        && !grid.is_null()
    {
        append_repeat_grid(grid, &mut layers)?;
    }

    let report = match kind {
        "scene" => {
            let scene = EvaluatedScene {
                time_ticks: 0,
                composition_id: "comp-direct".to_string(),
                page_id: "page-1".to_string(),
                canvas_width,
                canvas_height,
                output_width: canvas_width,
                output_height: canvas_height,
                background: ColorRgba::from_u8(0, 0, 0, 255),
                layers,
            };
            eval_scene_with_table(&scene, &config, with_captions, &table)
        }
        "frame" => {
            let frame = EvaluatedFrame {
                time: Ticks::ZERO,
                composition_id: "comp-direct".to_string(),
                page_id: None,
                canvas_width,
                canvas_height,
                output_width: canvas_width,
                output_height: canvas_height,
                background: ColorRgba::from_u8(0, 0, 0, 255),
                layers,
            };
            eval_frame_with_table(&frame, &config, with_captions, &table)
        }
        other => return bad(format!("unknown direct kind `{other}`")),
    };
    answer(report)
}

fn parse_transform(v: &Value) -> Result<Transform2D, Fail> {
    let Some(tr) = v.get("transform") else {
        return Ok(Transform2D {
            x: 540.0,
            y: 540.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        });
    };
    Ok(Transform2D {
        x: field_f32_ext(tr, "x", 540.0)?,
        y: field_f32_ext(tr, "y", 540.0)?,
        scale_x: field_f32_ext(tr, "scale_x", 1.0)?,
        scale_y: field_f32_ext(tr, "scale_y", 1.0)?,
        rotation_deg: field_f32_ext(tr, "rotation_deg", 0.0)?,
    })
}

fn parse_color(v: Option<&Value>, default: ColorRgba) -> Result<ColorRgba, Fail> {
    let Some(c) = v else { return Ok(default) };
    if c.is_null() {
        return Ok(default);
    }
    Ok(ColorRgba {
        r: field_f32_ext(c, "r", default.r)?,
        g: field_f32_ext(c, "g", default.g)?,
        b: field_f32_ext(c, "b", default.b)?,
        a: field_f32_ext(c, "a", default.a)?,
    })
}

fn parse_direct_visual_source(v: &Value) -> Result<EvaluatedVisualSource, Fail> {
    let kind = field_str(v, "kind", "text")?;
    let transform = parse_transform(v)?;
    let opacity = field_f32_ext(v, "opacity", 1.0)?;
    let white = ColorRgba::from_u8(255, 255, 255, 255);
    match kind {
        "text" => {
            let layer_id = field_str(v, "id", "txt-1")?.to_string();
            let text = field_str(v, "text", "Hello")?.to_string();
            let language = field_str(v, "language", "en")?.to_string();
            let font_family = field_str(v, "font_family", "Liberation Sans")?.to_string();
            let font_size = field_f32_ext(v, "font_size", 24.0)?;
            let font_weight = field_u64(v, "font_weight", 700)? as u16;
            let max_width = field_opt_f32_ext(v, "max_width")?;
            Ok(EvaluatedVisualSource::Text(EvaluatedTextLayer {
                layer_id,
                text,
                language,
                style: TextStyle {
                    font_family,
                    font_size,
                    font_weight,
                    color: white,
                    alignment: TextAlignment::Center,
                    max_width,
                },
                transform,
                opacity,
            }))
        }
        "image" => Ok(EvaluatedVisualSource::Image(EvaluatedImageLayer {
            layer_id: field_str(v, "id", "img-1")?.to_string(),
            media_id: "m-1".to_string(),
            asset_path: "assets/img.png".to_string(),
            source_width: field_u64(v, "width", 200)? as u32,
            source_height: field_u64(v, "height", 100)? as u32,
            transform,
            opacity,
        })),
        "video" => Ok(EvaluatedVisualSource::Video(EvaluatedVideoLayer {
            track_id: "tr-v".to_string(),
            clip_id: field_str(v, "id", "vid-1")?.to_string(),
            media_id: "m-v".to_string(),
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/v.mp4".to_string(),
            source_time: Ticks::ZERO,
            source_width: field_u64(v, "width", 400)? as u32,
            source_height: field_u64(v, "height", 300)? as u32,
            transform,
            opacity,
        })),
        "shape" => {
            let primitive = field_str(v, "primitive", "rect")?;
            let geometry = match primitive {
                "rect" => ShapeGeometry::Rect {
                    width: field_f32_ext(v, "width", 100.0)?,
                    height: field_f32_ext(v, "height", 60.0)?,
                    corner_radius: field_f32_ext(v, "corner_radius", 0.0)?,
                },
                "ellipse" => ShapeGeometry::Ellipse {
                    width: field_f32_ext(v, "width", 100.0)?,
                    height: field_f32_ext(v, "height", 60.0)?,
                },
                "line" => ShapeGeometry::Line {
                    x2: field_f32_ext(v, "x2", 100.0)?,
                    y2: field_f32_ext(v, "y2", 0.0)?,
                },
                other => return bad(format!("unknown shape primitive `{other}`")),
            };
            let stroke = if let Some(sw) = field_opt_f32_ext(v, "stroke_width")? {
                let sa = field_f32_ext(v, "stroke_alpha", 1.0)?;
                Some(ShapeStroke {
                    color: ColorRgba { a: sa, ..white },
                    width: sw,
                })
            } else {
                None
            };
            Ok(EvaluatedVisualSource::Shape(EvaluatedShapeLayer {
                layer_id: field_str(v, "id", "shp-1")?.to_string(),
                shape: ShapeLayer {
                    geometry,
                    fill: ShapeFill::Solid(white),
                    stroke,
                },
                transform,
                opacity,
            }))
        }
        "caption" => {
            let track_id = field_str(v, "track_id", "track-cap")?.to_string();
            let active_clip_id = match v.get("active_clip_id") {
                None => Some(field_str(v, "id", "clip-cap")?.to_string()),
                Some(Value::Null) => None,
                Some(s) => Some(
                    s.as_str()
                        .ok_or_else(|| Fail::BadRequest("invalid active_clip_id".to_string()))?
                        .to_string(),
                ),
            };
            let active_word_index = match v.get("active_word_index") {
                None | Some(Value::Null) => None,
                Some(n) => Some(
                    n.as_u64()
                        .ok_or_else(|| Fail::BadRequest("invalid active_word_index".to_string()))?
                        as usize,
                ),
            };
            let full_text = if let Some(rep) = v.get("repeat_text") {
                let pat = field_str(rep, "pattern", "a\n")?;
                let cnt = field_u64(rep, "count", 1)? as usize;
                let suffix = field_str(rep, "suffix", "")?;
                let mut s = pat.repeat(cnt);
                s.push_str(suffix);
                s
            } else {
                field_str(v, "full_text", "Hello world")?.to_string()
            };
            let language = field_str(v, "language", "en")?.to_string();
            let font_family = field_str(v, "font_family", "Liberation Sans")?.to_string();
            let font_size = field_f32_ext(v, "font_size", 40.0)?;
            let max_width = field_opt_f32_ext(v, "max_width")?;
            let background_pill = if let Some(p) = v.get("pill")
                && !p.is_null()
            {
                let scope = match field_str(p, "scope", "phrase")? {
                    "none" => CaptionPillScope::None,
                    "active_word" => CaptionPillScope::ActiveWord,
                    "phrase" => CaptionPillScope::Phrase,
                    other => return bad(format!("unknown pill scope `{other}`")),
                };
                Some(CaptionPillStyle {
                    scope,
                    color: parse_color(p.get("color"), ColorRgba::from_u8(0, 0, 0, 255))?,
                    padding_x: field_f32_ext(p, "padding_x", 16.0)?,
                    padding_y: field_f32_ext(p, "padding_y", 8.0)?,
                    corner_radius: field_f32_ext(p, "corner_radius", 4.0)?,
                })
            } else {
                None
            };
            let outline = if let Some(o) = v.get("outline")
                && !o.is_null()
            {
                Some(CaptionOutlineStyle {
                    color: parse_color(o.get("color"), ColorRgba::from_u8(0, 0, 0, 255))?,
                    width_px: field_f32_ext(o, "width_px", 2.0)?,
                })
            } else {
                None
            };
            let shadow = if let Some(s) = v.get("shadow")
                && !s.is_null()
            {
                Some(CaptionShadowStyle {
                    color: parse_color(s.get("color"), ColorRgba::from_u8(0, 0, 0, 255))?,
                    offset_x: field_f32_ext(s, "offset_x", 4.0)?,
                    offset_y: field_f32_ext(s, "offset_y", 4.0)?,
                    blur_px: field_f32_ext(s, "blur_px", 2.0)?,
                })
            } else {
                None
            };
            let mut words = Vec::new();
            if let Some(arr) = v.get("words").and_then(Value::as_array) {
                for (i, w) in arr.iter().enumerate() {
                    let scale = field_f32_ext(w, "scale", 1.0)?;
                    words.push(EvaluatedCaptionWord {
                        clip_id: format!("w-{i}"),
                        word_index: i,
                        text: field_str(w, "text", "w")?.to_string(),
                        byte_start: field_u64(w, "byte_start", 0)? as usize,
                        byte_end: field_u64(w, "byte_end", 1)? as usize,
                        state: if scale > 1.0 {
                            CaptionWordState::Active
                        } else {
                            CaptionWordState::Upcoming
                        },
                        timeline_in: Ticks::ZERO,
                        duration: Ticks::new(100),
                        elapsed_ticks: Ticks::new(50),
                        progress_bps: 5_000,
                        progress: field_f32_ext(w, "progress", 0.5)?,
                        scale,
                        color: white,
                        font_weight: field_u64(w, "font_weight", 700)? as u16,
                    });
                }
            }
            Ok(EvaluatedVisualSource::Caption(EvaluatedCaptionLayer {
                track_id,
                active_clip_id,
                active_word_index,
                full_text,
                language,
                mode: CaptionAnimationMode::Pop,
                font_family,
                font_size,
                alignment: TextAlignment::Center,
                max_width,
                base_color: white,
                active_color: white,
                spoken_color: white,
                background_pill,
                outline,
                shadow,
                words,
                transform,
                opacity,
            }))
        }
        other => bad(format!("unknown visual source kind `{other}`")),
    }
}

fn dummy_shader(id: &str, kind: ShaderKind) -> EvaluatedShaderPass {
    EvaluatedShaderPass {
        binding_id: format!("bind-{id}"),
        shader_id: id.to_string(),
        kind,
        source: ShaderSource::Inline {
            wgsl: String::new(),
        },
        expected_sha256: None,
        uniform_params: [[0.0; 4]; 4],
    }
}

fn parse_direct_layer(v: &Value) -> Result<EvaluatedLayer, Fail> {
    let kind = field_str(v, "kind", "text")?;
    match kind {
        "audio" => Ok(EvaluatedLayer::Audio(EvaluatedAudioLayer {
            track_id: "track-a".to_string(),
            clip_id: field_str(v, "id", "clip-a")?.to_string(),
            media_id: "media-a".to_string(),
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/a.wav".to_string(),
            source_time: Ticks::ZERO,
            timeline_in: Ticks::ZERO,
            duration: Ticks::new(1000),
            source_in: Ticks::ZERO,
            playback_rate: Rational::ONE,
            effective_gain: 1.0,
        })),
        "filtered" => {
            let src = v
                .get("source")
                .ok_or_else(|| Fail::BadRequest("filtered layer missing `source`".to_string()))?;
            Ok(EvaluatedLayer::Filtered(Box::new(EvaluatedFilteredLayer {
                source: parse_direct_visual_source(src)?,
                filters: vec![dummy_shader("fx", ShaderKind::Filter)],
            })))
        }
        "transition" => {
            let from = v
                .get("from")
                .ok_or_else(|| Fail::BadRequest("transition layer missing `from`".to_string()))?;
            let to = v
                .get("to")
                .ok_or_else(|| Fail::BadRequest("transition layer missing `to`".to_string()))?;
            Ok(EvaluatedLayer::Transition(Box::new(EvaluatedTransitionLayer {
                transition_id: field_str(v, "id", "tr-1")?.to_string(),
                from: EvaluatedTransitionInput {
                    source: parse_direct_visual_source(from)?,
                    filters: Vec::new(),
                },
                to: EvaluatedTransitionInput {
                    source: parse_direct_visual_source(to)?,
                    filters: Vec::new(),
                },
                shader: dummy_shader("xfade", ShaderKind::Transition),
                overlap_start: Ticks::ZERO,
                overlap_duration: Ticks::new(100),
                elapsed_ticks: Ticks::new(50),
                progress_bps: 5_000,
                progress: 0.5,
            })))
        }
        _ => match parse_direct_visual_source(v)? {
            EvaluatedVisualSource::Image(x) => Ok(EvaluatedLayer::Image(x)),
            EvaluatedVisualSource::Video(x) => Ok(EvaluatedLayer::Video(x)),
            EvaluatedVisualSource::Text(x) => Ok(EvaluatedLayer::Text(x)),
            EvaluatedVisualSource::Caption(x) => Ok(EvaluatedLayer::Caption(x)),
            EvaluatedVisualSource::Shape(x) => Ok(EvaluatedLayer::Shape(x)),
        },
    }
}

fn make_grid_text(id: String, text: &str, x: f32, y: f32, max_width: Option<f32>) -> EvaluatedLayer {
    EvaluatedLayer::Text(EvaluatedTextLayer {
        layer_id: id,
        text: text.to_string(),
        language: "en".to_string(),
        style: TextStyle {
            font_family: "Liberation Sans".to_string(),
            font_size: 24.0,
            font_weight: 700,
            color: ColorRgba::from_u8(255, 255, 255, 255),
            alignment: TextAlignment::Center,
            max_width,
        },
        transform: Transform2D {
            x,
            y,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        opacity: 1.0,
    })
}

fn append_repeat_grid(grid: &Value, layers: &mut Vec<EvaluatedLayer>) -> Result<(), Fail> {
    let pattern = field_str(grid, "pattern", "overlapping")?;
    let count = field_u64(grid, "count", 260)? as usize;
    let collide_at = field_u64(grid, "collide_at", 120)? as usize;
    match pattern {
        "overlapping" => {
            for i in 0..count {
                layers.push(make_grid_text(format!("ov-{i}"), "O", 540.0, 540.0, Some(200.0)));
            }
        }
        "stacked_rows" => {
            for i in 0..count {
                layers.push(make_grid_text(
                    format!("row-{i}"),
                    "R",
                    540.0,
                    100.0 + (i as f32) * 10.0,
                    Some(800.0),
                ));
            }
            layers.push(make_grid_text(
                "row-collider".to_string(),
                "R",
                540.0,
                100.0 + (collide_at as f32) * 10.0,
                Some(800.0),
            ));
        }
        "stacked_cols" => {
            for i in 0..count {
                layers.push(make_grid_text(
                    format!("col-{i}"),
                    "C",
                    100.0 + (i as f32) * 10.0,
                    540.0,
                    None,
                ));
            }
            layers.push(make_grid_text(
                "col-collider".to_string(),
                "C",
                100.0 + (collide_at as f32) * 10.0,
                540.0,
                None,
            ));
        }
        "lattice" => {
            for i in 0..count {
                layers.push(make_grid_text(
                    format!("tall-{i}"),
                    "T",
                    1000.0 + (i as f32) * 10.0,
                    5000.0,
                    None,
                ));
                layers.push(make_grid_text(
                    format!("wide-{i}"),
                    "W",
                    5000.0,
                    1000.0 + (i as f32) * 10.0,
                    None,
                ));
            }
            layers.push(make_grid_text("late-a".to_string(), "L", 9500.0, 9500.0, None));
            layers.push(make_grid_text("late-b".to_string(), "L", 9500.0, 9500.0, None));
        }
        other => return bad(format!("unknown repeat_grid pattern `{other}`")),
    }
    Ok(())
}

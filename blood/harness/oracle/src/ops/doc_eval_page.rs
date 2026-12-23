//! `zonda-doc` D7 operations: static page and deliverable evaluation (`doc.eval_page`).
//!
//! Serializes `EvaluatedScene` / `EvaluatedFrame` in the exact F7 `scene_json.rs` wire schema
//! so both the comparison harness and F7 reference pictures pin down the exact same JSON format.

use serde::Serialize;
use serde_json::Value;
use zonda_doc::{
    CaptionAnimationMode, CaptionOutlineStyle, CaptionPillStyle, CaptionShadowStyle,
    CaptionWordState, ColorRgba, DocError, EvaluatedAudioLayer, EvaluatedCaptionLayer,
    EvaluatedCaptionWord, EvaluatedFilteredLayer, EvaluatedFrame, EvaluatedImageLayer,
    EvaluatedLayer, EvaluatedScene, EvaluatedShaderPass, EvaluatedShapeLayer, EvaluatedTextLayer,
    EvaluatedTransitionInput, EvaluatedTransitionLayer, EvaluatedVideoLayer, EvaluatedVisualSource,
    MediaStorage, Project, ShaderKind, ShaderSource, ShapeLayer, TextAlignment, TextStyle,
    Transform2D, eval, eval_deliverable, eval_deliverable_at, eval_deliverable_pages,
    eval_static_composition, eval_static_composition_pages,
};
use zonda_time::{Rational, Ticks};

use super::{Table, answer, bad, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[("doc.eval_page", eval_page)];

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PictureJson {
    Scene(SceneJson),
    Frame(FrameJson),
}

#[derive(Serialize)]
pub struct PagesReplyJson {
    pub scenes: Vec<PictureJson>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum EvalPageReply {
    Picture(PictureJson),
    Pages(PagesReplyJson),
}

#[derive(Serialize)]
pub struct SceneJson {
    pub time_ticks: i64,
    pub composition_id: String,
    pub page_id: String,
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub background: ColorRgba,
    pub layers: Vec<LayerJson>,
}

#[derive(Serialize)]
pub struct FrameJson {
    pub time: Ticks,
    pub composition_id: String,
    pub page_id: Option<String>,
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub background: ColorRgba,
    pub layers: Vec<LayerJson>,
}

#[derive(Serialize)]
#[serde(tag = "layer_kind", rename_all = "snake_case")]
pub enum LayerJson {
    Image(ImageLayerJson),
    Video(VideoLayerJson),
    Text(TextLayerJson),
    Audio(AudioLayerJson),
    Caption(CaptionLayerJson),
    Shape(ShapeLayerJson),
    Filtered(FilteredLayerJson),
    Transition(TransitionLayerJson),
}

#[derive(Serialize)]
pub struct ImageLayerJson {
    pub layer_id: String,
    pub media_id: String,
    pub asset_path: String,
    pub source_width: u32,
    pub source_height: u32,
    pub transform: Transform2D,
    pub opacity: f32,
}

#[derive(Serialize)]
pub struct VideoLayerJson {
    pub track_id: String,
    pub clip_id: String,
    pub media_id: String,
    pub storage: MediaStorage,
    pub asset_path: String,
    pub source_time: Ticks,
    pub source_width: u32,
    pub source_height: u32,
    pub transform: Transform2D,
    pub opacity: f32,
}

#[derive(Serialize)]
pub struct TextLayerJson {
    pub layer_id: String,
    pub text: String,
    pub language: String,
    pub style: TextStyle,
    pub transform: Transform2D,
    pub opacity: f32,
}

#[derive(Serialize)]
pub struct AudioLayerJson {
    pub track_id: String,
    pub clip_id: String,
    pub media_id: String,
    pub storage: MediaStorage,
    pub asset_path: String,
    pub source_time: Ticks,
    pub timeline_in: Ticks,
    pub duration: Ticks,
    pub source_in: Ticks,
    pub playback_rate: Rational,
    pub effective_gain: f32,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionWordStateJson {
    Upcoming,
    Active,
    Spoken,
}

#[derive(Serialize)]
pub struct CaptionWordJson {
    pub clip_id: String,
    pub word_index: usize,
    pub text: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub state: CaptionWordStateJson,
    pub timeline_in: Ticks,
    pub duration: Ticks,
    pub elapsed_ticks: Ticks,
    pub progress_bps: u16,
    pub progress: f32,
    pub scale: f32,
    pub color: ColorRgba,
    pub font_weight: u16,
}

#[derive(Serialize)]
pub struct CaptionLayerJson {
    pub track_id: String,
    pub active_clip_id: Option<String>,
    pub active_word_index: Option<usize>,
    pub full_text: String,
    pub language: String,
    pub mode: CaptionAnimationMode,
    pub font_family: String,
    pub font_size: f32,
    pub alignment: TextAlignment,
    pub max_width: Option<f32>,
    pub base_color: ColorRgba,
    pub active_color: ColorRgba,
    pub spoken_color: ColorRgba,
    pub background_pill: Option<CaptionPillStyle>,
    pub outline: Option<CaptionOutlineStyle>,
    pub shadow: Option<CaptionShadowStyle>,
    pub words: Vec<CaptionWordJson>,
    pub transform: Transform2D,
    pub opacity: f32,
}

#[derive(Serialize)]
pub struct ShapeLayerJson {
    pub layer_id: String,
    pub shape: ShapeLayer,
    pub transform: Transform2D,
    pub opacity: f32,
}

#[derive(Serialize)]
#[serde(tag = "source_kind", rename_all = "snake_case")]
pub enum VisualSourceJson {
    Image(ImageLayerJson),
    Video(VideoLayerJson),
    Text(TextLayerJson),
    Caption(CaptionLayerJson),
    Shape(ShapeLayerJson),
}

#[derive(Serialize)]
pub struct ShaderPassJson {
    pub binding_id: String,
    pub shader_id: String,
    pub kind: ShaderKind,
    pub source: ShaderSource,
    pub expected_sha256: Option<String>,
    pub uniform_params: [[f32; 4]; 4],
}

#[derive(Serialize)]
pub struct FilteredLayerJson {
    pub source: VisualSourceJson,
    pub filters: Vec<ShaderPassJson>,
}

#[derive(Serialize)]
pub struct TransitionInputJson {
    pub source: VisualSourceJson,
    pub filters: Vec<ShaderPassJson>,
}

#[derive(Serialize)]
pub struct TransitionLayerJson {
    pub transition_id: String,
    pub from: TransitionInputJson,
    pub to: TransitionInputJson,
    pub shader: ShaderPassJson,
    pub overlap_start: Ticks,
    pub overlap_duration: Ticks,
    pub elapsed_ticks: Ticks,
    pub progress_bps: u16,
    pub progress: f32,
}

impl From<&EvaluatedScene> for SceneJson {
    fn from(s: &EvaluatedScene) -> Self {
        Self {
            time_ticks: s.time_ticks,
            composition_id: s.composition_id.clone(),
            page_id: s.page_id.clone(),
            canvas_width: s.canvas_width,
            canvas_height: s.canvas_height,
            output_width: s.output_width,
            output_height: s.output_height,
            background: s.background,
            layers: s.layers.iter().map(LayerJson::from).collect(),
        }
    }
}

impl From<&EvaluatedFrame> for FrameJson {
    fn from(f: &EvaluatedFrame) -> Self {
        Self {
            time: f.time,
            composition_id: f.composition_id.clone(),
            page_id: f.page_id.clone(),
            canvas_width: f.canvas_width,
            canvas_height: f.canvas_height,
            output_width: f.output_width,
            output_height: f.output_height,
            background: f.background,
            layers: f.layers.iter().map(LayerJson::from).collect(),
        }
    }
}

impl From<&EvaluatedLayer> for LayerJson {
    fn from(l: &EvaluatedLayer) -> Self {
        match l {
            EvaluatedLayer::Image(v) => Self::Image(ImageLayerJson::from(v)),
            EvaluatedLayer::Video(v) => Self::Video(VideoLayerJson::from(v)),
            EvaluatedLayer::Text(v) => Self::Text(TextLayerJson::from(v)),
            EvaluatedLayer::Audio(v) => Self::Audio(AudioLayerJson::from(v)),
            EvaluatedLayer::Caption(v) => Self::Caption(CaptionLayerJson::from(v)),
            EvaluatedLayer::Shape(v) => Self::Shape(ShapeLayerJson::from(v)),
            EvaluatedLayer::Filtered(v) => Self::Filtered(FilteredLayerJson::from(&**v)),
            EvaluatedLayer::Transition(v) => Self::Transition(TransitionLayerJson::from(&**v)),
        }
    }
}

impl From<&EvaluatedImageLayer> for ImageLayerJson {
    fn from(v: &EvaluatedImageLayer) -> Self {
        Self {
            layer_id: v.layer_id.clone(),
            media_id: v.media_id.clone(),
            asset_path: v.asset_path.clone(),
            source_width: v.source_width,
            source_height: v.source_height,
            transform: v.transform,
            opacity: v.opacity,
        }
    }
}

impl From<&EvaluatedVideoLayer> for VideoLayerJson {
    fn from(v: &EvaluatedVideoLayer) -> Self {
        Self {
            track_id: v.track_id.clone(),
            clip_id: v.clip_id.clone(),
            media_id: v.media_id.clone(),
            storage: v.storage,
            asset_path: v.asset_path.clone(),
            source_time: v.source_time,
            source_width: v.source_width,
            source_height: v.source_height,
            transform: v.transform,
            opacity: v.opacity,
        }
    }
}

impl From<&EvaluatedTextLayer> for TextLayerJson {
    fn from(v: &EvaluatedTextLayer) -> Self {
        Self {
            layer_id: v.layer_id.clone(),
            text: v.text.clone(),
            language: v.language.clone(),
            style: v.style.clone(),
            transform: v.transform,
            opacity: v.opacity,
        }
    }
}

impl From<&EvaluatedAudioLayer> for AudioLayerJson {
    fn from(v: &EvaluatedAudioLayer) -> Self {
        Self {
            track_id: v.track_id.clone(),
            clip_id: v.clip_id.clone(),
            media_id: v.media_id.clone(),
            storage: v.storage,
            asset_path: v.asset_path.clone(),
            source_time: v.source_time,
            timeline_in: v.timeline_in,
            duration: v.duration,
            source_in: v.source_in,
            playback_rate: v.playback_rate,
            effective_gain: v.effective_gain,
        }
    }
}

impl From<&EvaluatedCaptionWord> for CaptionWordJson {
    fn from(w: &EvaluatedCaptionWord) -> Self {
        Self {
            clip_id: w.clip_id.clone(),
            word_index: w.word_index,
            text: w.text.clone(),
            byte_start: w.byte_start,
            byte_end: w.byte_end,
            state: match w.state {
                CaptionWordState::Upcoming => CaptionWordStateJson::Upcoming,
                CaptionWordState::Active => CaptionWordStateJson::Active,
                CaptionWordState::Spoken => CaptionWordStateJson::Spoken,
            },
            timeline_in: w.timeline_in,
            duration: w.duration,
            elapsed_ticks: w.elapsed_ticks,
            progress_bps: w.progress_bps,
            progress: w.progress,
            scale: w.scale,
            color: w.color,
            font_weight: w.font_weight,
        }
    }
}

impl From<&EvaluatedCaptionLayer> for CaptionLayerJson {
    fn from(v: &EvaluatedCaptionLayer) -> Self {
        Self {
            track_id: v.track_id.clone(),
            active_clip_id: v.active_clip_id.clone(),
            active_word_index: v.active_word_index,
            full_text: v.full_text.clone(),
            language: v.language.clone(),
            mode: v.mode,
            font_family: v.font_family.clone(),
            font_size: v.font_size,
            alignment: v.alignment,
            max_width: v.max_width,
            base_color: v.base_color,
            active_color: v.active_color,
            spoken_color: v.spoken_color,
            background_pill: v.background_pill,
            outline: v.outline,
            shadow: v.shadow,
            words: v.words.iter().map(CaptionWordJson::from).collect(),
            transform: v.transform,
            opacity: v.opacity,
        }
    }
}

impl From<&EvaluatedShapeLayer> for ShapeLayerJson {
    fn from(v: &EvaluatedShapeLayer) -> Self {
        Self {
            layer_id: v.layer_id.clone(),
            shape: v.shape.clone(),
            transform: v.transform,
            opacity: v.opacity,
        }
    }
}

impl From<&EvaluatedVisualSource> for VisualSourceJson {
    fn from(v: &EvaluatedVisualSource) -> Self {
        match v {
            EvaluatedVisualSource::Image(x) => Self::Image(ImageLayerJson::from(x)),
            EvaluatedVisualSource::Video(x) => Self::Video(VideoLayerJson::from(x)),
            EvaluatedVisualSource::Text(x) => Self::Text(TextLayerJson::from(x)),
            EvaluatedVisualSource::Caption(x) => Self::Caption(CaptionLayerJson::from(x)),
            EvaluatedVisualSource::Shape(x) => Self::Shape(ShapeLayerJson::from(x)),
        }
    }
}

impl From<&EvaluatedShaderPass> for ShaderPassJson {
    fn from(v: &EvaluatedShaderPass) -> Self {
        Self {
            binding_id: v.binding_id.clone(),
            shader_id: v.shader_id.clone(),
            kind: v.kind,
            source: v.source.clone(),
            expected_sha256: v.expected_sha256.clone(),
            uniform_params: v.uniform_params,
        }
    }
}

impl From<&EvaluatedFilteredLayer> for FilteredLayerJson {
    fn from(v: &EvaluatedFilteredLayer) -> Self {
        Self {
            source: VisualSourceJson::from(&v.source),
            filters: v.filters.iter().map(ShaderPassJson::from).collect(),
        }
    }
}

impl From<&EvaluatedTransitionInput> for TransitionInputJson {
    fn from(v: &EvaluatedTransitionInput) -> Self {
        Self {
            source: VisualSourceJson::from(&v.source),
            filters: v.filters.iter().map(ShaderPassJson::from).collect(),
        }
    }
}

impl From<&EvaluatedTransitionLayer> for TransitionLayerJson {
    fn from(v: &EvaluatedTransitionLayer) -> Self {
        Self {
            transition_id: v.transition_id.clone(),
            from: TransitionInputJson::from(&v.from),
            to: TransitionInputJson::from(&v.to),
            shader: ShaderPassJson::from(&v.shader),
            overlap_start: v.overlap_start,
            overlap_duration: v.overlap_duration,
            elapsed_ticks: v.elapsed_ticks,
            progress_bps: v.progress_bps,
            progress: v.progress,
        }
    }
}

fn opt_t(a: &Args) -> Result<Ticks, Fail> {
    match a.get("t") {
        None | Some(Value::Null) => Ok(Ticks::ZERO),
        Some(v) => v
            .as_i64()
            .map(Ticks::new)
            .ok_or_else(|| Fail::BadRequest("missing or wrong argument `t`".to_string())),
    }
}

fn eval_page(a: &Args) -> Answer {
    let project_raw = text(a, "project")?;
    let mode = text(a, "mode")?;
    let id = text(a, "id")?;
    let t = opt_t(a)?;

    match mode {
        "static_composition"
        | "static_composition_pages"
        | "deliverable"
        | "deliverable_pages"
        | "eval"
        | "eval_deliverable_at" => {}
        other => return bad(format!("unknown eval_page mode `{other}`")),
    }

    let res: Result<EvalPageReply, DocError> = (|| {
        let project: Project =
            serde_json::from_str(project_raw).map_err(|source| DocError::MalformedJson { source })?;
        match mode {
            "static_composition" => {
                let scene = eval_static_composition(&project, id)?;
                Ok(EvalPageReply::Picture(PictureJson::Scene(SceneJson::from(&scene))))
            }
            "static_composition_pages" => {
                let scenes = eval_static_composition_pages(&project, id)?;
                Ok(EvalPageReply::Pages(PagesReplyJson {
                    scenes: scenes
                        .iter()
                        .map(|s| PictureJson::Scene(SceneJson::from(s)))
                        .collect(),
                }))
            }
            "deliverable" => {
                let scene = eval_deliverable(&project, id)?;
                Ok(EvalPageReply::Picture(PictureJson::Scene(SceneJson::from(&scene))))
            }
            "deliverable_pages" => {
                let scenes = eval_deliverable_pages(&project, id)?;
                Ok(EvalPageReply::Pages(PagesReplyJson {
                    scenes: scenes
                        .iter()
                        .map(|s| PictureJson::Scene(SceneJson::from(s)))
                        .collect(),
                }))
            }
            "eval" => {
                let frame = eval(&project, id, t)?;
                Ok(EvalPageReply::Picture(PictureJson::Frame(FrameJson::from(&frame))))
            }
            "eval_deliverable_at" => {
                let frame = eval_deliverable_at(&project, id, t)?;
                Ok(EvalPageReply::Picture(PictureJson::Frame(FrameJson::from(&frame))))
            }
            _ => unreachable!(),
        }
    })();
    answer(res)
}

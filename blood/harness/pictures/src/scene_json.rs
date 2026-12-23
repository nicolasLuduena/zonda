//! JSON form of evaluated scenes/frames and audio plans.
//!
//! The frozen `Evaluated*` types have no serde impls, so this module mirrors every field of every
//! evaluated type. Floats use serde_json's `f32` serializer (shortest decimal that parses back to
//! the same `f32` bits); ticks are integer `i64` values and rationals are `{num, den}` integer
//! pairs, as `zonda-time` stores them.

use serde::{Deserialize, Serialize};
use zonda_doc::{
    CaptionAnimationMode, CaptionOutlineStyle, CaptionPillStyle, CaptionShadowStyle, ColorRgba,
    EvaluatedAudioLayer, EvaluatedAudioPlan, EvaluatedAudioSpan, EvaluatedCaptionLayer,
    EvaluatedCaptionWord, EvaluatedFilteredLayer, EvaluatedFrame, EvaluatedImageLayer,
    EvaluatedLayer, EvaluatedScene, EvaluatedShaderPass, EvaluatedShapeLayer, EvaluatedTextLayer,
    EvaluatedTransitionInput, EvaluatedTransitionLayer, EvaluatedVideoLayer, EvaluatedVisualSource,
    MediaStorage, ShaderKind, ShaderSource, ShapeLayer, TextAlignment, TextStyle, Transform2D,
};
use zonda_time::{Rational, Ticks};

/// A evaluated static scene or timed frame. The `kind` tag says which.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Picture {
    Scene(SceneJson),
    Frame(FrameJson),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "layer_kind", rename_all = "snake_case", deny_unknown_fields)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageLayerJson {
    pub layer_id: String,
    pub media_id: String,
    pub asset_path: String,
    pub source_width: u32,
    pub source_height: u32,
    pub transform: Transform2D,
    pub opacity: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextLayerJson {
    pub layer_id: String,
    pub text: String,
    pub language: String,
    pub style: TextStyle,
    pub transform: Transform2D,
    pub opacity: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionWordStateJson {
    Upcoming,
    Active,
    Spoken,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeLayerJson {
    pub layer_id: String,
    pub shape: ShapeLayer,
    pub transform: Transform2D,
    pub opacity: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilteredLayerJson {
    pub source: VisualSourceJson,
    pub filters: Vec<ShaderPassJson>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source_kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VisualSourceJson {
    Image(ImageLayerJson),
    Video(VideoLayerJson),
    Text(TextLayerJson),
    Caption(CaptionLayerJson),
    Shape(ShapeLayerJson),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderPassJson {
    pub binding_id: String,
    pub shader_id: String,
    pub kind: ShaderKind,
    pub source: ShaderSource,
    pub expected_sha256: Option<String>,
    pub uniform_params: [[f32; 4]; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransitionInputJson {
    pub source: VisualSourceJson,
    pub filters: Vec<ShaderPassJson>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioSpanJson {
    pub track_id: String,
    pub clip_id: String,
    pub media_id: String,
    pub storage: MediaStorage,
    pub asset_path: String,
    pub timeline_in: Ticks,
    pub duration: Ticks,
    pub source_in: Ticks,
    pub playback_rate: Rational,
    pub effective_gain: f32,
    pub optional_video_audio: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioPlanJson {
    pub composition_id: String,
    pub duration: Ticks,
    pub has_explicit_audio_tracks: bool,
    pub spans: Vec<AudioSpanJson>,
}

impl From<&EvaluatedScene> for SceneJson {
    fn from(scene: &EvaluatedScene) -> Self {
        Self {
            time_ticks: scene.time_ticks,
            composition_id: scene.composition_id.clone(),
            page_id: scene.page_id.clone(),
            canvas_width: scene.canvas_width,
            canvas_height: scene.canvas_height,
            output_width: scene.output_width,
            output_height: scene.output_height,
            background: scene.background,
            layers: scene.layers.iter().map(LayerJson::from).collect(),
        }
    }
}

impl From<SceneJson> for EvaluatedScene {
    fn from(scene: SceneJson) -> Self {
        Self {
            time_ticks: scene.time_ticks,
            composition_id: scene.composition_id,
            page_id: scene.page_id,
            canvas_width: scene.canvas_width,
            canvas_height: scene.canvas_height,
            output_width: scene.output_width,
            output_height: scene.output_height,
            background: scene.background,
            layers: scene.layers.into_iter().map(EvaluatedLayer::from).collect(),
        }
    }
}

impl From<&EvaluatedFrame> for FrameJson {
    fn from(frame: &EvaluatedFrame) -> Self {
        Self {
            time: frame.time,
            composition_id: frame.composition_id.clone(),
            page_id: frame.page_id.clone(),
            canvas_width: frame.canvas_width,
            canvas_height: frame.canvas_height,
            output_width: frame.output_width,
            output_height: frame.output_height,
            background: frame.background,
            layers: frame.layers.iter().map(LayerJson::from).collect(),
        }
    }
}

impl From<FrameJson> for EvaluatedFrame {
    fn from(frame: FrameJson) -> Self {
        Self {
            time: frame.time,
            composition_id: frame.composition_id,
            page_id: frame.page_id,
            canvas_width: frame.canvas_width,
            canvas_height: frame.canvas_height,
            output_width: frame.output_width,
            output_height: frame.output_height,
            background: frame.background,
            layers: frame.layers.into_iter().map(EvaluatedLayer::from).collect(),
        }
    }
}

impl Picture {
    pub fn from_scene(scene: &EvaluatedScene) -> Self {
        Self::Scene(SceneJson::from(scene))
    }

    pub fn from_frame(frame: &EvaluatedFrame) -> Self {
        Self::Frame(FrameJson::from(frame))
    }
}

impl From<&EvaluatedLayer> for LayerJson {
    fn from(layer: &EvaluatedLayer) -> Self {
        match layer {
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

impl From<LayerJson> for EvaluatedLayer {
    fn from(layer: LayerJson) -> Self {
        match layer {
            LayerJson::Image(v) => Self::Image(v.into()),
            LayerJson::Video(v) => Self::Video(v.into()),
            LayerJson::Text(v) => Self::Text(v.into()),
            LayerJson::Audio(v) => Self::Audio(v.into()),
            LayerJson::Caption(v) => Self::Caption(v.into()),
            LayerJson::Shape(v) => Self::Shape(v.into()),
            LayerJson::Filtered(v) => Self::Filtered(Box::new(v.into())),
            LayerJson::Transition(v) => Self::Transition(Box::new(v.into())),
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

impl From<ImageLayerJson> for EvaluatedImageLayer {
    fn from(v: ImageLayerJson) -> Self {
        Self {
            layer_id: v.layer_id,
            media_id: v.media_id,
            asset_path: v.asset_path,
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

impl From<VideoLayerJson> for EvaluatedVideoLayer {
    fn from(v: VideoLayerJson) -> Self {
        Self {
            track_id: v.track_id,
            clip_id: v.clip_id,
            media_id: v.media_id,
            storage: v.storage,
            asset_path: v.asset_path,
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

impl From<TextLayerJson> for EvaluatedTextLayer {
    fn from(v: TextLayerJson) -> Self {
        Self {
            layer_id: v.layer_id,
            text: v.text,
            language: v.language,
            style: v.style,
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

impl From<AudioLayerJson> for EvaluatedAudioLayer {
    fn from(v: AudioLayerJson) -> Self {
        Self {
            track_id: v.track_id,
            clip_id: v.clip_id,
            media_id: v.media_id,
            storage: v.storage,
            asset_path: v.asset_path,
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
                zonda_doc::CaptionWordState::Upcoming => CaptionWordStateJson::Upcoming,
                zonda_doc::CaptionWordState::Active => CaptionWordStateJson::Active,
                zonda_doc::CaptionWordState::Spoken => CaptionWordStateJson::Spoken,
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

impl From<CaptionWordJson> for EvaluatedCaptionWord {
    fn from(w: CaptionWordJson) -> Self {
        Self {
            clip_id: w.clip_id,
            word_index: w.word_index,
            text: w.text,
            byte_start: w.byte_start,
            byte_end: w.byte_end,
            state: match w.state {
                CaptionWordStateJson::Upcoming => zonda_doc::CaptionWordState::Upcoming,
                CaptionWordStateJson::Active => zonda_doc::CaptionWordState::Active,
                CaptionWordStateJson::Spoken => zonda_doc::CaptionWordState::Spoken,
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

impl From<CaptionLayerJson> for EvaluatedCaptionLayer {
    fn from(v: CaptionLayerJson) -> Self {
        Self {
            track_id: v.track_id,
            active_clip_id: v.active_clip_id,
            active_word_index: v.active_word_index,
            full_text: v.full_text,
            language: v.language,
            mode: v.mode,
            font_family: v.font_family,
            font_size: v.font_size,
            alignment: v.alignment,
            max_width: v.max_width,
            base_color: v.base_color,
            active_color: v.active_color,
            spoken_color: v.spoken_color,
            background_pill: v.background_pill,
            outline: v.outline,
            shadow: v.shadow,
            words: v
                .words
                .into_iter()
                .map(EvaluatedCaptionWord::from)
                .collect(),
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

impl From<ShapeLayerJson> for EvaluatedShapeLayer {
    fn from(v: ShapeLayerJson) -> Self {
        Self {
            layer_id: v.layer_id,
            shape: v.shape,
            transform: v.transform,
            opacity: v.opacity,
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

impl From<ShaderPassJson> for EvaluatedShaderPass {
    fn from(v: ShaderPassJson) -> Self {
        Self {
            binding_id: v.binding_id,
            shader_id: v.shader_id,
            kind: v.kind,
            source: v.source,
            expected_sha256: v.expected_sha256,
            uniform_params: v.uniform_params,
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

impl From<VisualSourceJson> for EvaluatedVisualSource {
    fn from(v: VisualSourceJson) -> Self {
        match v {
            VisualSourceJson::Image(x) => Self::Image(x.into()),
            VisualSourceJson::Video(x) => Self::Video(x.into()),
            VisualSourceJson::Text(x) => Self::Text(x.into()),
            VisualSourceJson::Caption(x) => Self::Caption(x.into()),
            VisualSourceJson::Shape(x) => Self::Shape(x.into()),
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

impl From<FilteredLayerJson> for EvaluatedFilteredLayer {
    fn from(v: FilteredLayerJson) -> Self {
        Self {
            source: v.source.into(),
            filters: v
                .filters
                .into_iter()
                .map(EvaluatedShaderPass::from)
                .collect(),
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

impl From<TransitionInputJson> for EvaluatedTransitionInput {
    fn from(v: TransitionInputJson) -> Self {
        Self {
            source: v.source.into(),
            filters: v
                .filters
                .into_iter()
                .map(EvaluatedShaderPass::from)
                .collect(),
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

impl From<TransitionLayerJson> for EvaluatedTransitionLayer {
    fn from(v: TransitionLayerJson) -> Self {
        Self {
            transition_id: v.transition_id,
            from: v.from.into(),
            to: v.to.into(),
            shader: v.shader.into(),
            overlap_start: v.overlap_start,
            overlap_duration: v.overlap_duration,
            elapsed_ticks: v.elapsed_ticks,
            progress_bps: v.progress_bps,
            progress: v.progress,
        }
    }
}

impl From<&EvaluatedAudioSpan> for AudioSpanJson {
    fn from(v: &EvaluatedAudioSpan) -> Self {
        Self {
            track_id: v.track_id.clone(),
            clip_id: v.clip_id.clone(),
            media_id: v.media_id.clone(),
            storage: v.storage,
            asset_path: v.asset_path.clone(),
            timeline_in: v.timeline_in,
            duration: v.duration,
            source_in: v.source_in,
            playback_rate: v.playback_rate,
            effective_gain: v.effective_gain,
            optional_video_audio: v.optional_video_audio,
        }
    }
}

impl From<&EvaluatedAudioPlan> for AudioPlanJson {
    fn from(v: &EvaluatedAudioPlan) -> Self {
        Self {
            composition_id: v.composition_id.clone(),
            duration: v.duration,
            has_explicit_audio_tracks: v.has_explicit_audio_tracks,
            spans: v.spans.iter().map(AudioSpanJson::from).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zonda_doc::{TextAlignment, TextStyle, Transform2D};

    #[test]
    fn scene_numbers_round_trip_to_the_same_bits() {
        let color = ColorRgba {
            r: f32::from_bits(0x3e4ccccd),
            g: f32::from_bits(0x3f666666),
            b: f32::from_bits(0x3e19999a),
            a: 1.0,
        };
        let transform = Transform2D {
            x: 120.0,
            y: f32::from_bits(0x42bc0001),
            scale_x: -1.0,
            scale_y: f32::from_bits(0x3f800001),
            rotation_deg: -33.25,
        };
        let picture = Picture::Scene(SceneJson {
            time_ticks: -123_456_789,
            composition_id: "comp".to_string(),
            page_id: "page".to_string(),
            canvas_width: 320,
            canvas_height: 240,
            output_width: 320,
            output_height: 240,
            background: color,
            layers: vec![LayerJson::Text(TextLayerJson {
                layer_id: "text".to_string(),
                text: "Zonda\nEspañol".to_string(),
                language: "es-419".to_string(),
                style: TextStyle {
                    font_family: "sans-serif".to_string(),
                    font_size: 17.3,
                    font_weight: 700,
                    color,
                    alignment: TextAlignment::Center,
                    max_width: Some(f32::from_bits(0x4326e979)),
                },
                transform,
                opacity: f32::from_bits(0x3f4ccccd),
            })],
        });
        let json = serde_json::to_string(&picture).expect("serialize");
        let parsed: Picture = serde_json::from_str(&json).expect("parse");
        let Picture::Scene(scene) = parsed else {
            panic!("expected scene");
        };
        assert_eq!(scene.time_ticks, -123_456_789);
        assert_eq!(scene.background.r.to_bits(), color.r.to_bits());
        assert_eq!(scene.background.g.to_bits(), color.g.to_bits());
        assert_eq!(scene.background.b.to_bits(), color.b.to_bits());
        let LayerJson::Text(layer) = &scene.layers[0] else {
            panic!("expected text");
        };
        assert_eq!(layer.transform.x.to_bits(), transform.x.to_bits());
        assert_eq!(layer.transform.y.to_bits(), transform.y.to_bits());
        assert_eq!(
            layer.transform.scale_x.to_bits(),
            transform.scale_x.to_bits()
        );
        assert_eq!(
            layer.transform.scale_y.to_bits(),
            transform.scale_y.to_bits()
        );
        assert_eq!(
            layer.transform.rotation_deg.to_bits(),
            transform.rotation_deg.to_bits()
        );
        assert_eq!(layer.style.font_size.to_bits(), 17.3f32.to_bits());
        assert_eq!(
            layer.style.max_width.expect("width").to_bits(),
            f32::from_bits(0x4326e979).to_bits()
        );
        assert_eq!(
            layer.opacity.to_bits(),
            f32::from_bits(0x3f4ccccd).to_bits()
        );
        assert_eq!(
            serde_json::to_string(&Picture::Scene(scene)).expect("re-serialize"),
            json
        );
    }

    #[test]
    fn rational_and_ticks_keep_integer_form() {
        let picture = Picture::Frame(FrameJson {
            time: Ticks::new(705_600_001),
            composition_id: "comp".to_string(),
            page_id: None,
            canvas_width: 64,
            canvas_height: 64,
            output_width: 64,
            output_height: 64,
            background: ColorRgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            layers: vec![LayerJson::Audio(AudioLayerJson {
                track_id: "track".to_string(),
                clip_id: "clip".to_string(),
                media_id: "media".to_string(),
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/a.mp3".to_string(),
                source_time: Ticks::new(17),
                timeline_in: Ticks::new(3),
                duration: Ticks::new(100),
                source_in: Ticks::new(5),
                playback_rate: Rational::new(3, 2).expect("3/2"),
                effective_gain: 0.4,
            })],
        });
        let json = serde_json::to_string(&picture).expect("serialize");
        assert!(json.contains("\"playback_rate\":{\"num\":3,\"den\":2}"));
        assert!(json.contains("\"time\":705600001"));
        let parsed: Picture = serde_json::from_str(&json).expect("parse");
        assert_eq!(parsed, picture);
    }
}

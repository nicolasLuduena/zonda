use std::collections::{BTreeMap, BTreeSet};

use zonda_time::{Rational, Ticks};

use crate::audio::{AudioClip, AudioTrack};
use crate::caption::{
    CaptionStyle, CaptionTrackStyle, CaptionWordState, DEFAULT_CAPTION_MAX_GAP_TICKS,
    EvaluatedCaptionLayer, EvaluatedCaptionWord, progress_bps_from_ticks, progress_f32_from_ticks,
    read_caption_styles_ext,
};
use crate::document::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, Layer, LayerKind, MAX_FONT_SIZE,
    MAX_TEXT_LAYER_BYTES, MIN_FONT_SIZE, MediaStorage, Page, SmartMedia, TextAlignment, TextStyle,
    Timeline, Track, TrackKind, Transform2D,
};
use crate::error::DocError;
use crate::project::Project;
use crate::shader::{
    ClipTransitionBinding, EvaluatedFilteredLayer, EvaluatedTransitionInput,
    EvaluatedTransitionLayer, EvaluatedVisualSource, read_shader_effects_ext,
};
use crate::shape::{EvaluatedShapeLayer, ShapeFill, TimedShapeLayer};
use crate::variables::{LayerProperty, VariableType, VariableValue};

/// Pure evaluated image draw call emitted by static Composition evaluation at `t = 0`.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedImageLayer {
    pub layer_id: String,
    pub media_id: String,
    pub asset_path: String,
    pub source_width: u32,
    pub source_height: u32,
    pub transform: Transform2D,
    pub opacity: f32,
}

/// Pure evaluated video clip draw call resolved at an exact `zonda-time` source timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedVideoLayer {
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

/// Pure evaluated multilingual text draw call emitted by static Composition evaluation at `t = 0`.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedTextLayer {
    pub layer_id: String,
    pub text: String,
    pub language: String,
    pub style: TextStyle,
    pub transform: Transform2D,
    pub opacity: f32,
}

/// Pure evaluated audio clip active at an exact `zonda-time` tick `t`.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedAudioLayer {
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

/// Unified evaluated layer emitted by pure evaluation in back-to-front painter's order.
#[derive(Debug, Clone, PartialEq)]
pub enum EvaluatedLayer {
    Image(EvaluatedImageLayer),
    Video(EvaluatedVideoLayer),
    Text(EvaluatedTextLayer),
    Audio(EvaluatedAudioLayer),
    Caption(EvaluatedCaptionLayer),
    Shape(EvaluatedShapeLayer),
    /// A visual layer/clip wrapped with one or more validated runtime `.wgsl` filter passes.
    Filtered(Box<EvaluatedFilteredLayer>),
    /// Two overlapping visual clips composited through a validated runtime `.wgsl` transition pass.
    Transition(Box<EvaluatedTransitionLayer>),
}

/// Pure evaluated audio clip span across a timed Composition's Timeline for deterministic mixing.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedAudioSpan {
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
    /// `true` for attached audio from a visible `TrackKind::Video` clip (optional if video-only);
    /// `false` for explicit [`AudioTrack`] clips (which require a decodable audio stream).
    pub optional_video_audio: bool,
}

/// Pure, deterministic timeline audio mix plan emitted by [`eval_audio_plan`].
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedAudioPlan {
    pub composition_id: String,
    pub duration: Ticks,
    pub has_explicit_audio_tracks: bool,
    pub spans: Vec<EvaluatedAudioSpan>,
}

/// Pure, deterministic evaluated scene produced for static Compositions at `t = 0`.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedScene {
    /// Always `0` for static Compositions.
    pub time_ticks: i64,
    pub composition_id: String,
    pub page_id: String,
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub background: ColorRgba,
    /// Visible layers ordered back-to-front (painter's order).
    pub layers: Vec<EvaluatedLayer>,
}

/// Pure, deterministic evaluated frame emitted by [`eval`] for both static (`t = 0` fast path)
/// and timed (`Timeline`/`Track`/`Clip`) Compositions without depending on `zonda-engine` or SQLite.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedFrame {
    pub time: Ticks,
    pub composition_id: String,
    pub page_id: Option<String>,
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub background: ColorRgba,
    /// Visible layers or active clips ordered back-to-front (painter's order).
    pub layers: Vec<EvaluatedLayer>,
}

impl EvaluatedFrame {
    /// Returns every active [`EvaluatedVideoLayer`] referenced by this frame, including video
    /// clips wrapped inside runtime `.wgsl` filters or participating in clip-to-clip transitions.
    pub fn video_layers(&self) -> Vec<&EvaluatedVideoLayer> {
        let mut out = Vec::new();
        for layer in &self.layers {
            match layer {
                EvaluatedLayer::Video(v) => out.push(v),
                EvaluatedLayer::Filtered(filtered) => {
                    if let EvaluatedVisualSource::Video(v) = &filtered.source {
                        out.push(v);
                    }
                }
                EvaluatedLayer::Transition(tr) => {
                    if let EvaluatedVisualSource::Video(v) = &tr.from.source {
                        out.push(v);
                    }
                    if let EvaluatedVisualSource::Video(v) = &tr.to.source {
                        out.push(v);
                    }
                }
                EvaluatedLayer::Image(_)
                | EvaluatedLayer::Text(_)
                | EvaluatedLayer::Audio(_)
                | EvaluatedLayer::Caption(_)
                | EvaluatedLayer::Shape(_) => {}
            }
        }
        out
    }
}

// TRUSTED: plain field-by-field conversion from an evaluated scene to its frame view, with no security boundary logic; acceptance eval tests exercise it.
impl From<&EvaluatedScene> for EvaluatedFrame {
    fn from(scene: &EvaluatedScene) -> Self {
        let EvaluatedScene {
            time_ticks,
            composition_id,
            page_id,
            canvas_width,
            canvas_height,
            output_width,
            output_height,
            background,
            layers,
        } = scene;
        Self {
            time: Ticks::new(*time_ticks),
            composition_id: composition_id.clone(),
            page_id: Some(page_id.clone()),
            canvas_width: *canvas_width,
            canvas_height: *canvas_height,
            output_width: *output_width,
            output_height: *output_height,
            background: *background,
            layers: layers.clone(),
        }
    }
}

/// Purely evaluates any static (`t = 0` fast path) or timed [`Composition`] at exact tick `t`.
pub fn eval(
    project: &Project,
    composition_id: &str,
    t: Ticks,
) -> Result<EvaluatedFrame, DocError> {
    project.validate()?;
    let composition =
        project
            .compositions
            .get(composition_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "composition",
                id: composition_id.to_string(),
            })?;

    eval_composition_at_inner(project, composition, t, None)
}

/// Purely evaluates a [`Deliverable`] referencing any static or timed [`Composition`] at tick `t`.
pub fn eval_deliverable_at(
    project: &Project,
    deliverable_id: &str,
    t: Ticks,
) -> Result<EvaluatedFrame, DocError> {
    project.validate()?;
    let deliverable =
        project
            .deliverables
            .get(deliverable_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "deliverable",
                id: deliverable_id.to_string(),
            })?;

    let Deliverable {
        id: _,
        name: _,
        composition_id,
        format: _,
        width,
        height,
        copy_docs: _,
    } = deliverable;

    let composition =
        project
            .compositions
            .get(composition_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "composition",
                id: composition_id.clone(),
            })?;

    eval_composition_at_inner(project, composition, t, Some((*width, *height)))
}

/// Purely evaluates the deterministic audio mix plan for a timed [`Composition`], including
/// attached audio spans from visible [`TrackKind::Video`] clips and unmuted [`AudioTrack`] clips.
pub fn eval_audio_plan(
    project: &Project,
    composition_id: &str,
) -> Result<EvaluatedAudioPlan, DocError> {
    project.validate()?;
    let composition =
        project
            .compositions
            .get(composition_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "composition",
                id: composition_id.to_string(),
            })?;

    let timeline = match &composition.body {
        CompositionKind::Timed { timeline } => timeline,
        CompositionKind::Static { pages: _ } => {
            return Err(DocError::InvalidField {
                field: "composition.body",
                reason: "audio plan evaluation requires a timed composition",
            });
        }
    };

    let mut spans = Vec::new();

    // 1. Visible Video tracks may carry attached audio streams (`optional_video_audio = true`).
    for track in &timeline.tracks {
        let Track {
            id: track_id,
            name: _,
            kind,
            visible,
            clips,
        } = track;

        if !*visible {
            continue;
        }
        match kind {
            TrackKind::Video => {
                for clip in clips {
                    let Clip {
                        id: clip_id,
                        name: _,
                        media_id,
                        timeline_in,
                        duration,
                        source_in,
                        playback_rate,
                        opacity: _,
                        transform: _,
                    } = clip;
                    let media =
                        project
                            .media
                            .get(media_id)
                            .ok_or_else(|| DocError::MissingReference {
                                kind: "smart_media",
                                id: media_id.clone(),
                            })?;
                    spans.push(EvaluatedAudioSpan {
                        track_id: track_id.clone(),
                        clip_id: clip_id.clone(),
                        media_id: media.id.clone(),
                        storage: media.storage,
                        asset_path: media.asset_path.clone(),
                        timeline_in: *timeline_in,
                        duration: *duration,
                        source_in: *source_in,
                        playback_rate: *playback_rate,
                        effective_gain: 1.0,
                        optional_video_audio: true,
                    });
                }
            }
            TrackKind::Overlay | TrackKind::Caption => {}
        }
    }

    // 2. Explicit AudioTracks attached to this timed Composition.
    let explicit_tracks = project.audio_tracks(composition_id);
    for audio_track in explicit_tracks {
        let AudioTrack {
            id: track_id,
            name: _,
            gain: track_gain,
            muted: track_muted,
            clips,
        } = audio_track;

        if *track_muted {
            continue;
        }

        for clip in clips {
            let AudioClip {
                id: clip_id,
                name: _,
                media_id,
                timeline_in,
                duration,
                source_in,
                playback_rate,
                gain: clip_gain,
                muted: clip_muted,
            } = clip;

            if *clip_muted {
                continue;
            }

            let effective_gain = track_gain * clip_gain;
            if !effective_gain.is_finite() || effective_gain < 0.0 {
                return Err(DocError::InvalidField {
                    field: "audio_clip.gain",
                    reason: "effective audio gain must be finite and non-negative",
                });
            }

            let media =
                project
                    .media
                    .get(media_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "smart_media",
                        id: media_id.clone(),
                    })?;

            spans.push(EvaluatedAudioSpan {
                track_id: track_id.clone(),
                clip_id: clip_id.clone(),
                media_id: media.id.clone(),
                storage: media.storage,
                asset_path: media.asset_path.clone(),
                timeline_in: *timeline_in,
                duration: *duration,
                source_in: *source_in,
                playback_rate: *playback_rate,
                effective_gain,
                optional_video_audio: false,
            });
        }
    }

    Ok(EvaluatedAudioPlan {
        composition_id: composition_id.to_string(),
        duration: timeline.duration,
        has_explicit_audio_tracks: !explicit_tracks.is_empty(),
        spans,
    })
}

/// Purely evaluates page 0 of a static [`Composition`] at `t = 0` without I/O or timeline overhead.
pub fn eval_static_composition(
    project: &Project,
    composition_id: &str,
) -> Result<EvaluatedScene, DocError> {
    let pages = eval_static_composition_pages(project, composition_id)?;
    pages.into_iter().next().ok_or(DocError::InvalidField {
        field: "composition.pages",
        reason: "static composition is missing page 0",
    })
}

/// Purely evaluates all ordered [`Page`]s of a static [`Composition`] at `t = 0` without I/O or
/// timeline overhead.
pub fn eval_static_composition_pages(
    project: &Project,
    composition_id: &str,
) -> Result<Vec<EvaluatedScene>, DocError> {
    project.validate()?;
    let composition =
        project
            .compositions
            .get(composition_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "composition",
                id: composition_id.to_string(),
            })?;

    eval_composition_pages_inner(project, composition, None)
}

/// Purely evaluates page 0 of a [`Deliverable`] referencing a static [`Composition`] at `t = 0`.
pub fn eval_deliverable(
    project: &Project,
    deliverable_id: &str,
) -> Result<EvaluatedScene, DocError> {
    let pages = eval_deliverable_pages(project, deliverable_id)?;
    pages.into_iter().next().ok_or(DocError::InvalidField {
        field: "composition.pages",
        reason: "static composition is missing page 0",
    })
}

/// Purely evaluates all ordered [`Page`]s of a [`Deliverable`] referencing a static [`Composition`]
/// at `t = 0`.
///
/// When all pages share identical canvas dimensions, the deliverable's `(width, height)` determines
/// each page's `(output_width, output_height)`. When pages have heterogeneous dimensions, each page
/// preserves its own `(page.width, page.height)` so multi-page exports (including PDF) match per-page
/// dimensions without distortion.
pub fn eval_deliverable_pages(
    project: &Project,
    deliverable_id: &str,
) -> Result<Vec<EvaluatedScene>, DocError> {
    project.validate()?;
    let deliverable =
        project
            .deliverables
            .get(deliverable_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "deliverable",
                id: deliverable_id.to_string(),
            })?;

    let Deliverable {
        id: _,
        name: _,
        composition_id,
        format: _,
        width,
        height,
        copy_docs: _,
    } = deliverable;

    let composition =
        project
            .compositions
            .get(composition_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "composition",
                id: composition_id.clone(),
            })?;

    let uniform_page_dims = match &composition.body {
        CompositionKind::Static { pages } => pages.first().is_some_and(|first| {
            pages
                .iter()
                .all(|p| p.width == first.width && p.height == first.height)
        }),
        CompositionKind::Timed { .. } => {
            return Err(DocError::InvalidField {
                field: "composition.body",
                reason: "timed compositions must be evaluated with eval(doc, id, t)",
            });
        }
    };
    let output_override = if uniform_page_dims {
        Some((*width, *height))
    } else {
        None
    };

    eval_composition_pages_inner(project, composition, output_override)
}

fn eval_composition_at_inner(
    project: &Project,
    composition: &Composition,
    t: Ticks,
    output_override: Option<(u32, u32)>,
) -> Result<EvaluatedFrame, DocError> {
    if t < Ticks::ZERO {
        return Err(DocError::InvalidField {
            field: "time",
            reason: "evaluation time cannot be negative",
        });
    }

    let Composition {
        id: composition_id,
        name: _,
        body,
    } = composition;

    match body {
        CompositionKind::Static { pages } => {
            // Static Composition fast path: evaluate page 0 at `t = 0` without timeline overhead.
            let page = pages.first().ok_or(DocError::InvalidField {
                field: "composition.pages",
                reason: "static composition is missing page 0",
            })?;
            let scene = eval_page_inner(project, composition_id, page, output_override)?;
            Ok(EvaluatedFrame::from(&scene))
        }
        CompositionKind::Timed { timeline } => {
            eval_timed_timeline(project, composition_id, timeline, t, output_override)
        }
    }
}

fn eval_timed_timeline(
    project: &Project,
    composition_id: &str,
    timeline: &Timeline,
    t: Ticks,
    output_override: Option<(u32, u32)>,
) -> Result<EvaluatedFrame, DocError> {
    let Timeline {
        width: canvas_width,
        height: canvas_height,
        background,
        frame_rate: _,
        duration: _,
        tracks,
    } = timeline;

    let (output_width, output_height) = output_override.unwrap_or((*canvas_width, *canvas_height));
    let caption_styles_ext = read_caption_styles_ext(project)?;
    let shader_effects_ext = read_shader_effects_ext(project)?;
    let mut evaluated_layers = Vec::new();

    // Collect active clip-to-clip transitions at tick `t` (both tracks must be visible).
    struct ActiveTransition<'a> {
        binding: &'a ClipTransitionBinding,
        from_track: &'a Track,
        from_clip: &'a Clip,
        to_track: &'a Track,
        to_clip: &'a Clip,
        overlap_start: Ticks,
        overlap_duration: Ticks,
        elapsed_ticks: Ticks,
    }
    let mut transition_emit_map: BTreeMap<(&str, &str), ActiveTransition<'_>> = BTreeMap::new();
    let mut transition_skip_set: BTreeSet<(&str, &str)> = BTreeSet::new();

    if let Some(shader_ext) = shader_effects_ext.as_ref()
        && let Some(comp_transitions) = shader_ext.transitions.get(composition_id)
    {
        for tr in comp_transitions {
            if !tr.enabled {
                continue;
            }
            let Some((from_idx, from_track)) = tracks
                .iter()
                .enumerate()
                .find(|(_, track)| track.id == tr.from_track_id)
            else {
                continue;
            };
            let Some((to_idx, to_track)) = tracks
                .iter()
                .enumerate()
                .find(|(_, track)| track.id == tr.to_track_id)
            else {
                continue;
            };
            if !from_track.visible || !to_track.visible {
                continue;
            }
            if !matches!(from_track.kind, TrackKind::Video | TrackKind::Overlay)
                || !matches!(to_track.kind, TrackKind::Video | TrackKind::Overlay)
            {
                continue;
            }
            let Some(from_clip) = from_track.clips.iter().find(|c| c.id == tr.from_clip_id) else {
                continue;
            };
            let Some(to_clip) = to_track.clips.iter().find(|c| c.id == tr.to_clip_id) else {
                continue;
            };
            let Ok(overlap) = ClipTransitionBinding::overlap_range(from_clip, to_clip) else {
                continue;
            };
            if !overlap.contains(t) {
                continue;
            }
            let from_key = (from_track.id.as_str(), from_clip.id.as_str());
            let to_key = (to_track.id.as_str(), to_clip.id.as_str());
            if transition_skip_set.contains(&from_key)
                || transition_skip_set.contains(&to_key)
                || transition_emit_map.contains_key(&from_key)
                || transition_emit_map.contains_key(&to_key)
            {
                continue;
            }
            let elapsed_ticks = t.checked_sub(overlap.start)?;
            let overlap_duration = overlap.end.checked_sub(overlap.start)?;
            let (emit_key, skip_key) = if to_idx >= from_idx {
                (to_key, from_key)
            } else {
                (from_key, to_key)
            };
            transition_skip_set.insert(skip_key);
            transition_emit_map.insert(
                emit_key,
                ActiveTransition {
                    binding: tr,
                    from_track,
                    from_clip,
                    to_track,
                    to_clip,
                    overlap_start: overlap.start,
                    overlap_duration,
                    elapsed_ticks,
                },
            );
        }
    }

    for track in tracks {
        let Track {
            id: track_id,
            name: _,
            kind,
            visible,
            clips,
        } = track;

        if !*visible {
            continue;
        }

        if *kind == TrackKind::Caption
            && let Some(track_binding) = caption_styles_ext
                .as_ref()
                .and_then(|ext| ext.track_style(composition_id, track_id))
            && (track_binding.track_style.is_some() || !track_binding.clip_styles.is_empty())
        {
            if let Some(layer) = eval_styled_caption_track(
                project,
                track_id,
                clips,
                track_binding,
                t,
                *canvas_width,
                *canvas_height,
            )? {
                evaluated_layers.push(layer);
            }
            continue;
        }

        for clip in clips {
            let range = clip.timeline_range()?;
            if !range.contains(t) {
                continue;
            }

            let clip_key = (track_id.as_str(), clip.id.as_str());
            if transition_skip_set.contains(&clip_key) {
                continue;
            }

            if let Some(active_tr) = transition_emit_map.get(&clip_key)
                && let Some(shader_ext) = shader_effects_ext.as_ref()
            {
                let from_source = eval_timed_clip_visual_source(
                    project,
                    &active_tr.from_track.id,
                    active_tr.from_track.kind,
                    active_tr.from_clip,
                    t,
                    *canvas_width,
                    *canvas_height,
                )?;
                let to_source = eval_timed_clip_visual_source(
                    project,
                    &active_tr.to_track.id,
                    active_tr.to_track.kind,
                    active_tr.to_clip,
                    t,
                    *canvas_width,
                    *canvas_height,
                )?;
                let from_filters = shader_ext.evaluate_clip_filters(
                    composition_id,
                    &active_tr.from_track.id,
                    &active_tr.from_clip.id,
                )?;
                let to_filters = shader_ext.evaluate_clip_filters(
                    composition_id,
                    &active_tr.to_track.id,
                    &active_tr.to_clip.id,
                )?;
                let shader_pass = shader_ext.evaluate_transition_pass(active_tr.binding)?;
                let progress_bps =
                    progress_bps_from_ticks(active_tr.elapsed_ticks, active_tr.overlap_duration);
                let progress =
                    progress_f32_from_ticks(active_tr.elapsed_ticks, active_tr.overlap_duration);

                evaluated_layers.push(EvaluatedLayer::Transition(Box::new(
                    EvaluatedTransitionLayer {
                        transition_id: active_tr.binding.id.clone(),
                        from: EvaluatedTransitionInput {
                            source: from_source,
                            filters: from_filters,
                        },
                        to: EvaluatedTransitionInput {
                            source: to_source,
                            filters: to_filters,
                        },
                        shader: shader_pass,
                        overlap_start: active_tr.overlap_start,
                        overlap_duration: active_tr.overlap_duration,
                        elapsed_ticks: active_tr.elapsed_ticks,
                        progress_bps,
                        progress,
                    },
                )));
                continue;
            }

            let source = eval_timed_clip_visual_source(
                project,
                track_id,
                *kind,
                clip,
                t,
                *canvas_width,
                *canvas_height,
            )?;

            let filters = match shader_effects_ext.as_ref() {
                Some(ext) => ext.evaluate_clip_filters(composition_id, track_id, &clip.id)?,
                None => Vec::new(),
            };
            evaluated_layers.push(wrap_visual_source_with_filters(source, filters));
        }
    }

    // Evaluate active visible timed Shape overlays in author order on top of tracks.
    for timed_shape in project.timed_shapes(composition_id) {
        let TimedShapeLayer {
            id: shape_id,
            name: _,
            timeline_in: _,
            duration: _,
            visible,
            locked: _,
            opacity,
            transform,
            shape,
            fill_variable,
            stroke_variable,
        } = timed_shape;

        if !*visible {
            continue;
        }
        let range = timed_shape.timeline_range()?;
        if !range.contains(t) {
            continue;
        }

        let mut resolved_shape = shape.clone();
        if let Some(fill_var_id) = fill_variable {
            let color = resolve_color_variable_by_id(project, fill_var_id)?;
            resolved_shape.fill = ShapeFill::Solid(color);
        }
        if let Some(stroke_var_id) = stroke_variable {
            let color = resolve_color_variable_by_id(project, stroke_var_id)?;
            if let Some(stroke) = &mut resolved_shape.stroke {
                stroke.color = color;
            }
        }
        resolved_shape.validate()?;

        evaluated_layers.push(EvaluatedLayer::Shape(EvaluatedShapeLayer {
            layer_id: shape_id.clone(),
            shape: resolved_shape,
            transform: *transform,
            opacity: *opacity,
        }));
    }

    // Evaluate active unmuted audio clips on explicit AudioTracks for this timed Composition.
    for audio_track in project.audio_tracks(composition_id) {
        let AudioTrack {
            id: track_id,
            name: _,
            gain: track_gain,
            muted: track_muted,
            clips,
        } = audio_track;

        if *track_muted {
            continue;
        }

        for clip in clips {
            let AudioClip {
                id: clip_id,
                name: _,
                media_id,
                timeline_in,
                duration,
                source_in,
                playback_rate,
                gain: clip_gain,
                muted: clip_muted,
            } = clip;

            if *clip_muted {
                continue;
            }

            let range = clip.timeline_range()?;
            if !range.contains(t) {
                continue;
            }

            let offset = t.checked_sub(*timeline_in)?;
            let scaled_offset = offset.checked_mul_rational(*playback_rate)?;
            let source_time = source_in.checked_add(scaled_offset)?;

            let effective_gain = track_gain * clip_gain;
            if !effective_gain.is_finite() || effective_gain < 0.0 {
                return Err(DocError::InvalidField {
                    field: "audio_clip.gain",
                    reason: "effective audio gain must be finite and non-negative",
                });
            }

            let media: &SmartMedia =
                project
                    .media
                    .get(media_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "smart_media",
                        id: media_id.clone(),
                    })?;

            evaluated_layers.push(EvaluatedLayer::Audio(EvaluatedAudioLayer {
                track_id: track_id.clone(),
                clip_id: clip_id.clone(),
                media_id: media.id.clone(),
                storage: media.storage,
                asset_path: media.asset_path.clone(),
                source_time,
                timeline_in: *timeline_in,
                duration: *duration,
                source_in: *source_in,
                playback_rate: *playback_rate,
                effective_gain,
            }));
        }
    }

    Ok(EvaluatedFrame {
        time: t,
        composition_id: composition_id.to_string(),
        page_id: None,
        canvas_width: *canvas_width,
        canvas_height: *canvas_height,
        output_width,
        output_height,
        background: *background,
        layers: evaluated_layers,
    })
}

fn eval_styled_caption_track(
    project: &Project,
    track_id: &str,
    clips: &[Clip],
    track_binding: &CaptionTrackStyle,
    t: Ticks,
    canvas_width: u32,
    canvas_height: u32,
) -> Result<Option<EvaluatedLayer>, DocError> {
    if clips.is_empty() {
        return Ok(None);
    }

    // Sort references deterministically by exact timeline_in (with clip id tie-breaker).
    let mut ordered: Vec<&Clip> = clips.iter().collect();
    ordered.sort_by(|a, b| a.timeline_in.cmp(&b.timeline_in).then_with(|| a.id.cmp(&b.id)));

    // First check whether an exact clip contains `t`.
    let mut active_pos: Option<usize> = None;
    for (idx, clip) in ordered.iter().enumerate() {
        let range = clip.timeline_range()?;
        if range.contains(t) {
            active_pos = Some(idx);
            break;
        }
    }

    if let Some(pos) = active_pos {
        let Some(&active_clip) = ordered.get(pos) else {
            return Ok(None);
        };
        let Some(active_style) = track_binding.style_for_clip(&active_clip.id) else {
            // Track has only clip-level overrides for other clips; preserve unstyled Text fallback.
            let transcript =
                project
                    .transcripts
                    .get(&active_clip.media_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "transcript",
                        id: active_clip.media_id.clone(),
                    })?;
            let font_size = ((canvas_height as f32) * 0.045).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
            let max_width = ((canvas_width as f32) * 0.90).clamp(1.0, canvas_width as f32);
            return Ok(Some(EvaluatedLayer::Text(EvaluatedTextLayer {
                layer_id: active_clip.id.clone(),
                text: active_clip.name.clone(),
                language: transcript.language.clone(),
                style: TextStyle {
                    font_family: "Liberation Sans".to_string(),
                    font_size,
                    font_weight: 700,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: TextAlignment::Center,
                    max_width: Some(max_width),
                },
                transform: active_clip.transform,
                opacity: active_clip.opacity,
            })));
        };

        let groups = partition_caption_phrase_groups(&ordered, track_binding)?;
        let Some((group_start, group_end, group_style)) = groups
            .into_iter()
            .find(|(start, end, _)| pos >= *start && pos < *end)
        else {
            return Ok(None);
        };
        let _ = active_style;
        let Some(slice) = ordered.get(group_start..group_end) else {
            return Ok(None);
        };
        let layer = build_evaluated_caption_layer(
            project,
            track_id,
            slice,
            group_style,
            Some(pos.saturating_sub(group_start)),
            t,
            canvas_width,
            canvas_height,
        )?;
        return Ok(Some(EvaluatedLayer::Caption(layer)));
    }

    // No clip directly contains `t`; keep the phrase visible without flicker during short
    // inter-word gaps (<= max_gap_ticks) inside an already-partitioned styled phrase.
    let groups = partition_caption_phrase_groups(&ordered, track_binding)?;
    for (group_start, group_end, group_style) in groups {
        let Some(slice) = ordered.get(group_start..group_end) else {
            continue;
        };
        let (Some(&first), Some(&last)) = (slice.first(), slice.last()) else {
            continue;
        };
        let last_end = last.timeline_range()?.end;
        if t >= first.timeline_in && t < last_end {
            let layer = build_evaluated_caption_layer(
                project,
                track_id,
                slice,
                group_style,
                None,
                t,
                canvas_width,
                canvas_height,
            )?;
            return Ok(Some(EvaluatedLayer::Caption(layer)));
        }
    }

    Ok(None)
}

fn partition_caption_phrase_groups<'a>(
    ordered: &[&'a Clip],
    track_binding: &'a CaptionTrackStyle,
) -> Result<Vec<(usize, usize, &'a CaptionStyle)>, DocError> {
    let mut groups: Vec<(usize, usize, &'a CaptionStyle)> = Vec::new();
    let mut idx = 0usize;

    while idx < ordered.len() {
        let Some(&first_clip) = ordered.get(idx) else {
            break;
        };
        let Some(style) = track_binding.style_for_clip(&first_clip.id) else {
            idx = idx.saturating_add(1);
            continue;
        };

        let max_words = usize::from(style.max_words_per_line.max(1));
        let max_gap = style.max_gap_ticks.unwrap_or(DEFAULT_CAPTION_MAX_GAP_TICKS);
        let group_start = idx;
        let mut prev_end = first_clip.timeline_range()?.end;
        let group_media_id = first_clip.media_id.as_str();
        idx = idx.saturating_add(1);

        while idx < ordered.len() && (idx.saturating_sub(group_start)) < max_words {
            let Some(&next_clip) = ordered.get(idx) else {
                break;
            };
            if next_clip.media_id != group_media_id {
                break;
            }
            if track_binding.style_for_clip(&next_clip.id) != Some(style) {
                break;
            }
            let gap = next_clip.timeline_in.checked_sub(prev_end)?;
            if gap > max_gap {
                break;
            }
            prev_end = next_clip.timeline_range()?.end;
            idx = idx.saturating_add(1);
        }

        groups.push((group_start, idx, style));
    }

    Ok(groups)
}

#[allow(clippy::too_many_arguments)]
fn build_evaluated_caption_layer(
    project: &Project,
    track_id: &str,
    phrase_clips: &[&Clip],
    style: &CaptionStyle,
    active_word_index: Option<usize>,
    t: Ticks,
    canvas_width: u32,
    canvas_height: u32,
) -> Result<EvaluatedCaptionLayer, DocError> {
    let Some(&anchor_clip) = active_word_index
        .and_then(|i| phrase_clips.get(i))
        .or_else(|| phrase_clips.first())
    else {
        return Err(DocError::InvalidField {
            field: "track.clips",
            reason: "caption phrase group cannot be empty",
        });
    };

    let transcript =
        project
            .transcripts
            .get(&anchor_clip.media_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "transcript",
                id: anchor_clip.media_id.clone(),
            })?;

    let mut full_text = String::new();
    let mut words = Vec::with_capacity(phrase_clips.len());

    for (word_idx, &clip) in phrase_clips.iter().enumerate() {
        if word_idx > 0 {
            full_text.push(' ');
        }
        let byte_start = full_text.len();
        full_text.push_str(&clip.name);
        let byte_end = full_text.len();

        if full_text.len() > MAX_TEXT_LAYER_BYTES {
            return Err(DocError::TextTooLong {
                actual: full_text.len(),
                max: MAX_TEXT_LAYER_BYTES,
            });
        }

        let clip_range = clip.timeline_range()?;
        let (state, elapsed_ticks, progress_bps, progress, scale, color, font_weight) =
            if active_word_index == Some(word_idx) {
                let elapsed = t.checked_sub(clip.timeline_in)?;
                let bps = progress_bps_from_ticks(elapsed, clip.duration);
                let prog = progress_f32_from_ticks(elapsed, clip.duration);
                let sc = style.scale_curve.evaluate(prog);
                (
                    CaptionWordState::Active,
                    elapsed,
                    bps,
                    prog,
                    sc,
                    style.active_color,
                    style.active_font_weight,
                )
            } else if t >= clip_range.end {
                (
                    CaptionWordState::Spoken,
                    clip.duration,
                    10_000,
                    1.0,
                    style.scale_curve.base_scale,
                    style.spoken_color,
                    style.font_weight,
                )
            } else {
                (
                    CaptionWordState::Upcoming,
                    Ticks::ZERO,
                    0,
                    0.0,
                    style.scale_curve.base_scale,
                    style.base_color,
                    style.font_weight,
                )
            };

        words.push(EvaluatedCaptionWord {
            clip_id: clip.id.clone(),
            word_index: word_idx,
            text: clip.name.clone(),
            byte_start,
            byte_end,
            state,
            timeline_in: clip.timeline_in,
            duration: clip.duration,
            elapsed_ticks,
            progress_bps,
            progress,
            scale,
            color,
            font_weight,
        });
    }

    let font_size = style
        .font_size
        .unwrap_or_else(|| ((canvas_height as f32) * 0.055).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE));
    let max_width = style
        .max_width
        .or_else(|| Some(((canvas_width as f32) * 0.88).clamp(1.0, canvas_width as f32)));

    Ok(EvaluatedCaptionLayer {
        track_id: track_id.to_string(),
        active_clip_id: active_word_index.map(|_| anchor_clip.id.clone()),
        active_word_index,
        full_text,
        language: transcript.language.clone(),
        mode: style.mode,
        font_family: style.font_family.clone(),
        font_size,
        alignment: style.alignment,
        max_width,
        base_color: style.base_color,
        active_color: style.active_color,
        spoken_color: style.spoken_color,
        background_pill: style.background_pill,
        outline: style.outline,
        shadow: style.shadow,
        words,
        transform: anchor_clip.transform,
        opacity: anchor_clip.opacity,
    })
}

fn eval_composition_pages_inner(
    project: &Project,
    composition: &Composition,
    output_override: Option<(u32, u32)>,
) -> Result<Vec<EvaluatedScene>, DocError> {
    let Composition {
        id: composition_id,
        name: _,
        body,
    } = composition;

    let pages = match body {
        CompositionKind::Static { pages } => {
            if pages.is_empty() {
                return Err(DocError::InvalidField {
                    field: "composition.pages",
                    reason: "static composition must contain at least 1 page",
                });
            }
            pages
        }
        CompositionKind::Timed { .. } => {
            return Err(DocError::InvalidField {
                field: "composition.body",
                reason: "timed compositions must be evaluated with eval(doc, id, t)",
            });
        }
    };

    let mut evaluated = Vec::with_capacity(pages.len());
    for page in pages {
        evaluated.push(eval_page_inner(
            project,
            composition_id,
            page,
            output_override,
        )?);
    }
    Ok(evaluated)
}

fn eval_page_inner(
    project: &Project,
    composition_id: &str,
    page: &Page,
    output_override: Option<(u32, u32)>,
) -> Result<EvaluatedScene, DocError> {
    let Page {
        id: page_id,
        name: _,
        width: canvas_width,
        height: canvas_height,
        background,
        layers,
    } = page;

    let (output_width, output_height) = output_override.unwrap_or((*canvas_width, *canvas_height));
    let shader_effects_ext = read_shader_effects_ext(project)?;
    let mut evaluated_layers = Vec::with_capacity(layers.len());

    for layer in layers {
        let Layer {
            id: layer_id,
            name: _,
            visible,
            locked: _,
            opacity,
            transform,
            content,
        } = layer;

        if !*visible {
            continue;
        }

        let resolved_opacity = resolve_bound_scalar(
            project,
            composition_id,
            page_id,
            layer_id,
            LayerProperty::Opacity,
        )?
        .unwrap_or(*opacity);

        let visual_source = match content {
            LayerKind::Image { media_id } => {
                let media: &SmartMedia =
                    project
                        .media
                        .get(media_id)
                        .ok_or_else(|| DocError::MissingReference {
                            kind: "smart_media",
                            id: media_id.clone(),
                        })?;
                EvaluatedVisualSource::Image(EvaluatedImageLayer {
                    layer_id: layer_id.clone(),
                    media_id: media.id.clone(),
                    asset_path: media.asset_path.clone(),
                    source_width: media.width,
                    source_height: media.height,
                    transform: *transform,
                    opacity: resolved_opacity,
                })
            }
            LayerKind::Text {
                text,
                language,
                style,
            } => {
                let resolved_text = resolve_bound_string(
                    project,
                    composition_id,
                    page_id,
                    layer_id,
                    LayerProperty::TextContent,
                )?
                .unwrap_or_else(|| text.clone());

                let mut resolved_style = style.clone();
                if let Some(bound_color) = resolve_bound_color(
                    project,
                    composition_id,
                    page_id,
                    layer_id,
                    LayerProperty::TextColor,
                )? {
                    resolved_style.color = bound_color;
                }
                if let Some(bound_font) = resolve_bound_font(
                    project,
                    composition_id,
                    page_id,
                    layer_id,
                    LayerProperty::TextFontFamily,
                )? {
                    resolved_style.font_family = bound_font;
                }
                if let Some(bound_size) = resolve_bound_scalar(
                    project,
                    composition_id,
                    page_id,
                    layer_id,
                    LayerProperty::TextFontSize,
                )? {
                    resolved_style.font_size = bound_size;
                }
                resolved_style.validate()?;

                EvaluatedVisualSource::Text(EvaluatedTextLayer {
                    layer_id: layer_id.clone(),
                    text: resolved_text,
                    language: language.clone(),
                    style: resolved_style,
                    transform: *transform,
                    opacity: resolved_opacity,
                })
            }
            LayerKind::Shape(shape) => {
                let mut resolved_shape = shape.clone();
                if let Some(bound_fill) = resolve_bound_color(
                    project,
                    composition_id,
                    page_id,
                    layer_id,
                    LayerProperty::ShapeFillColor,
                )? {
                    resolved_shape.fill = ShapeFill::Solid(bound_fill);
                }
                if let Some(bound_stroke) = resolve_bound_color(
                    project,
                    composition_id,
                    page_id,
                    layer_id,
                    LayerProperty::ShapeStrokeColor,
                )? && let Some(stroke) = &mut resolved_shape.stroke
                {
                    stroke.color = bound_stroke;
                }
                resolved_shape.validate()?;

                EvaluatedVisualSource::Shape(EvaluatedShapeLayer {
                    layer_id: layer_id.clone(),
                    shape: resolved_shape,
                    transform: *transform,
                    opacity: resolved_opacity,
                })
            }
        };

        let filters = match shader_effects_ext.as_ref() {
            Some(ext) => ext.evaluate_layer_filters(composition_id, page_id, layer_id)?,
            None => Vec::new(),
        };
        evaluated_layers.push(wrap_visual_source_with_filters(visual_source, filters));
    }

    Ok(EvaluatedScene {
        time_ticks: 0,
        composition_id: composition_id.to_string(),
        page_id: page_id.clone(),
        canvas_width: *canvas_width,
        canvas_height: *canvas_height,
        output_width,
        output_height,
        background: *background,
        layers: evaluated_layers,
    })
}

fn resolve_bound_value<'a>(
    project: &'a Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    property: LayerProperty,
) -> Result<Option<(&'a str, &'a VariableValue)>, DocError> {
    let Some(var_id) = project.layer_binding(composition_id, page_id, layer_id, property) else {
        return Ok(None);
    };
    let Some(variable) = project.variables.get(var_id) else {
        return Err(DocError::MissingReference {
            kind: "variable",
            id: var_id.as_str().to_string(),
        });
    };
    Ok(Some((var_id.as_str(), &variable.value)))
}

fn resolve_color_variable_by_id(
    project: &Project,
    var_id: &crate::variables::VariableId,
) -> Result<ColorRgba, DocError> {
    let Some(variable) = project.variables.get(var_id) else {
        return Err(DocError::MissingReference {
            kind: "variable",
            id: var_id.as_str().to_string(),
        });
    };
    match &variable.value {
        VariableValue::Color(color) => Ok(*color),
        other => Err(DocError::VariableTypeMismatch {
            variable_id: var_id.as_str().to_string(),
            expected: VariableType::Color,
            actual: other.value_type(),
        }),
    }
}

fn resolve_bound_color(
    project: &Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    property: LayerProperty,
) -> Result<Option<ColorRgba>, DocError> {
    let Some((var_id, value)) =
        resolve_bound_value(project, composition_id, page_id, layer_id, property)?
    else {
        return Ok(None);
    };
    match value {
        VariableValue::Color(color) => Ok(Some(*color)),
        other => Err(DocError::VariableTypeMismatch {
            variable_id: var_id.to_string(),
            expected: VariableType::Color,
            actual: other.value_type(),
        }),
    }
}

fn resolve_bound_font(
    project: &Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    property: LayerProperty,
) -> Result<Option<String>, DocError> {
    let Some((var_id, value)) =
        resolve_bound_value(project, composition_id, page_id, layer_id, property)?
    else {
        return Ok(None);
    };
    match value {
        VariableValue::Font(family) => Ok(Some(family.clone())),
        other => Err(DocError::VariableTypeMismatch {
            variable_id: var_id.to_string(),
            expected: VariableType::Font,
            actual: other.value_type(),
        }),
    }
}

fn resolve_bound_string(
    project: &Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    property: LayerProperty,
) -> Result<Option<String>, DocError> {
    let Some((var_id, value)) =
        resolve_bound_value(project, composition_id, page_id, layer_id, property)?
    else {
        return Ok(None);
    };
    match value {
        VariableValue::String(text) => Ok(Some(text.clone())),
        other => Err(DocError::VariableTypeMismatch {
            variable_id: var_id.to_string(),
            expected: VariableType::String,
            actual: other.value_type(),
        }),
    }
}

fn resolve_bound_scalar(
    project: &Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    property: LayerProperty,
) -> Result<Option<f32>, DocError> {
    let Some((var_id, value)) =
        resolve_bound_value(project, composition_id, page_id, layer_id, property)?
    else {
        return Ok(None);
    };
    match value {
        VariableValue::Scalar(scalar) => Ok(Some(*scalar)),
        other => Err(DocError::VariableTypeMismatch {
            variable_id: var_id.to_string(),
            expected: VariableType::Scalar,
            actual: other.value_type(),
        }),
    }
}

fn eval_timed_clip_visual_source(
    project: &Project,
    track_id: &str,
    kind: TrackKind,
    clip: &Clip,
    t: Ticks,
    canvas_width: u32,
    canvas_height: u32,
) -> Result<EvaluatedVisualSource, DocError> {
    let Clip {
        id: clip_id,
        name: clip_name,
        media_id,
        timeline_in,
        duration: _,
        source_in,
        playback_rate,
        opacity,
        transform,
    } = clip;

    let offset = t.checked_sub(*timeline_in)?;
    let scaled_offset = offset.checked_mul_rational(*playback_rate)?;
    let source_time = source_in.checked_add(scaled_offset)?;

    match kind {
        TrackKind::Video => {
            let media: &SmartMedia =
                project
                    .media
                    .get(media_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "smart_media",
                        id: media_id.clone(),
                    })?;
            Ok(EvaluatedVisualSource::Video(EvaluatedVideoLayer {
                track_id: track_id.to_string(),
                clip_id: clip_id.clone(),
                media_id: media.id.clone(),
                storage: media.storage,
                asset_path: media.asset_path.clone(),
                source_time,
                source_width: media.width,
                source_height: media.height,
                transform: *transform,
                opacity: *opacity,
            }))
        }
        TrackKind::Overlay => {
            let media: &SmartMedia =
                project
                    .media
                    .get(media_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "smart_media",
                        id: media_id.clone(),
                    })?;
            Ok(EvaluatedVisualSource::Image(EvaluatedImageLayer {
                layer_id: clip_id.clone(),
                media_id: media.id.clone(),
                asset_path: media.asset_path.clone(),
                source_width: media.width,
                source_height: media.height,
                transform: *transform,
                opacity: *opacity,
            }))
        }
        TrackKind::Caption => {
            let transcript =
                project
                    .transcripts
                    .get(media_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "transcript",
                        id: media_id.clone(),
                    })?;
            let font_size = ((canvas_height as f32) * 0.045).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
            let max_width = ((canvas_width as f32) * 0.90).clamp(1.0, canvas_width as f32);
            Ok(EvaluatedVisualSource::Text(EvaluatedTextLayer {
                layer_id: clip_id.clone(),
                text: clip_name.clone(),
                language: transcript.language.clone(),
                style: TextStyle {
                    font_family: "Liberation Sans".to_string(),
                    font_size,
                    font_weight: 700,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: TextAlignment::Center,
                    max_width: Some(max_width),
                },
                transform: *transform,
                opacity: *opacity,
            }))
        }
    }
}

fn wrap_visual_source_with_filters(
    source: EvaluatedVisualSource,
    filters: Vec<crate::shader::EvaluatedShaderPass>,
) -> EvaluatedLayer {
    if filters.is_empty() {
        match source {
            EvaluatedVisualSource::Image(img) => EvaluatedLayer::Image(img),
            EvaluatedVisualSource::Video(vid) => EvaluatedLayer::Video(vid),
            EvaluatedVisualSource::Text(txt) => EvaluatedLayer::Text(txt),
            EvaluatedVisualSource::Caption(cap) => EvaluatedLayer::Caption(cap),
            EvaluatedVisualSource::Shape(shp) => EvaluatedLayer::Shape(shp),
        }
    } else {
        EvaluatedLayer::Filtered(Box::new(EvaluatedFilteredLayer { source, filters }))
    }
}

use zonda_time::{Rational, Ticks};

use crate::audio::{AudioClip, AudioTrack};
use crate::document::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, Layer, LayerKind, MAX_FONT_SIZE,
    MIN_FONT_SIZE, MediaStorage, Page, SmartMedia, TextAlignment, TextStyle, Timeline, Track,
    TrackKind, Transform2D,
};
use crate::error::DocError;
use crate::project::Project;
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
    let mut evaluated_layers = Vec::new();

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

        for clip in clips {
            let range = clip.timeline_range()?;
            if !range.contains(t) {
                continue;
            }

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
                    evaluated_layers.push(EvaluatedLayer::Video(EvaluatedVideoLayer {
                        track_id: track_id.clone(),
                        clip_id: clip_id.clone(),
                        media_id: media.id.clone(),
                        storage: media.storage,
                        asset_path: media.asset_path.clone(),
                        source_time,
                        source_width: media.width,
                        source_height: media.height,
                        transform: *transform,
                        opacity: *opacity,
                    }));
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
                    evaluated_layers.push(EvaluatedLayer::Image(EvaluatedImageLayer {
                        layer_id: clip_id.clone(),
                        media_id: media.id.clone(),
                        asset_path: media.asset_path.clone(),
                        source_width: media.width,
                        source_height: media.height,
                        transform: *transform,
                        opacity: *opacity,
                    }));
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
                    let font_size =
                        ((*canvas_height as f32) * 0.045).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                    let max_width = ((*canvas_width as f32) * 0.90).clamp(1.0, *canvas_width as f32);
                    evaluated_layers.push(EvaluatedLayer::Text(EvaluatedTextLayer {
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
                    }));
                }
            }
        }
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

        match content {
            LayerKind::Image { media_id } => {
                let media: &SmartMedia =
                    project
                        .media
                        .get(media_id)
                        .ok_or_else(|| DocError::MissingReference {
                            kind: "smart_media",
                            id: media_id.clone(),
                        })?;
                evaluated_layers.push(EvaluatedLayer::Image(EvaluatedImageLayer {
                    layer_id: layer_id.clone(),
                    media_id: media.id.clone(),
                    asset_path: media.asset_path.clone(),
                    source_width: media.width,
                    source_height: media.height,
                    transform: *transform,
                    opacity: resolved_opacity,
                }));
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

                evaluated_layers.push(EvaluatedLayer::Text(EvaluatedTextLayer {
                    layer_id: layer_id.clone(),
                    text: resolved_text,
                    language: language.clone(),
                    style: resolved_style,
                    transform: *transform,
                    opacity: resolved_opacity,
                }));
            }
        }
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

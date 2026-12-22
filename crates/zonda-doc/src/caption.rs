use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zonda_time::{TICKS_PER_SECOND, Ticks};

use crate::document::{
    ColorRgba, MAX_CANVAS_DIMENSION, MAX_FONT_FAMILY_BYTES, MAX_FONT_SIZE, MAX_FONT_WEIGHT,
    MIN_FONT_SIZE, MIN_FONT_WEIGHT, TextAlignment, Transform2D, validate_identifier,
};
use crate::error::DocError;
use crate::project::Project;

/// Namespaced key under `Project.ext` storing applied animated caption style definitions per track/clip.
pub const CAPTION_STYLE_EXT_NAMESPACE: &str = "zonda.caption_styles";

/// Current schema version for `Project.ext["zonda.caption_styles"]`.
pub const CAPTION_STYLE_EXT_SCHEMA_VERSION: u32 = 1;

/// Minimum number of words grouped into a single visible caption phrase.
pub const MIN_CAPTION_WORDS_PER_LINE: u8 = 1;

/// Maximum number of words grouped into a single visible caption phrase.
pub const MAX_CAPTION_WORDS_PER_LINE: u8 = 32;

/// Minimum active/base scale factor accepted on a [`CaptionScaleCurve`].
pub const MIN_CAPTION_SCALE: f32 = 0.25;

/// Maximum active/base scale factor accepted on a [`CaptionScaleCurve`].
pub const MAX_CAPTION_SCALE: f32 = 4.0;

/// Maximum horizontal/vertical padding in canvas pixels for a [`CaptionPillStyle`].
pub const MAX_CAPTION_PILL_PADDING_PX: f32 = 128.0;

/// Maximum corner radius in canvas pixels for a [`CaptionPillStyle`].
pub const MAX_CAPTION_PILL_RADIUS_PX: f32 = 128.0;

/// Maximum glyph outline thickness in canvas pixels for a [`CaptionOutlineStyle`].
pub const MAX_CAPTION_OUTLINE_WIDTH_PX: f32 = 16.0;

/// Maximum absolute drop-shadow offset in canvas pixels for a [`CaptionShadowStyle`].
pub const MAX_CAPTION_SHADOW_OFFSET_PX: f32 = 128.0;

/// Maximum drop-shadow blur radius in canvas pixels for a [`CaptionShadowStyle`].
pub const MAX_CAPTION_SHADOW_BLUR_PX: f32 = 32.0;

/// Maximum number of caption tracks that may carry style bindings inside one Project.
pub const MAX_CAPTION_TRACK_STYLES: usize = 256;

/// Maximum number of per-clip style overrides permitted on a single caption track.
pub const MAX_CAPTION_CLIP_OVERRIDES_PER_TRACK: usize = 4_096;

/// Default inter-word silence threshold (1.5 s in exact `zonda-time` ticks) that starts a new phrase.
pub const DEFAULT_CAPTION_MAX_GAP_TICKS: Ticks =
    Ticks::new(TICKS_PER_SECOND + (TICKS_PER_SECOND / 2));

const MAX_STYLE_REF_ID_BYTES: usize = 128;

/// Animation mode governing how active, spoken, and upcoming words in a caption phrase are rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionAnimationMode {
    /// Progressive left-to-right active-word fill sweep while already-spoken words remain emphasized.
    Karaoke,
    /// Highlights the active word via emphasis color and/or an active-word background pill.
    WordHighlight,
    /// Emphasizes the active word with a scale-pop curve, bold weight, outline, and shadow.
    Pop,
}

/// Deterministic polynomial easing curve applied to active-word caption scale animations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionEasing {
    Linear,
    EaseOutCubic,
    EaseOutBack,
    SpringPop,
}

/// Deterministic active-word scale animation curve evaluated purely from exact `zonda-time` progress.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptionScaleCurve {
    /// Scale factor for inactive words (typically `1.0`, valid in `[0.25, 4.0]`).
    pub base_scale: f32,
    /// Peak scale factor reached at `peak_at` (valid in `[0.25, 4.0]`).
    pub peak_scale: f32,
    /// Settled scale factor approached by the end of the active word (valid in `[0.25, 4.0]`).
    pub settle_scale: f32,
    /// Normalized active-word progress in `(0.0, 1.0]` where `peak_scale` is reached.
    pub peak_at: f32,
    /// Curve shape used to interpolate between `base_scale`, `peak_scale`, and `settle_scale`.
    pub easing: CaptionEasing,
}

impl CaptionScaleCurve {
    /// Validates all scale curve parameters exhaustively.
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            base_scale,
            peak_scale,
            settle_scale,
            peak_at,
            easing,
        } = *self;

        for (val, field) in [
            (base_scale, "caption_style.scale_curve.base_scale"),
            (peak_scale, "caption_style.scale_curve.peak_scale"),
            (settle_scale, "caption_style.scale_curve.settle_scale"),
        ] {
            if !val.is_finite() || !(MIN_CAPTION_SCALE..=MAX_CAPTION_SCALE).contains(&val) {
                return Err(DocError::InvalidField {
                    field,
                    reason: "scale factor must be finite and within [0.25, 4.0]",
                });
            }
        }

        if !peak_at.is_finite() || peak_at <= 0.0 || peak_at > 1.0 {
            return Err(DocError::InvalidField {
                field: "caption_style.scale_curve.peak_at",
                reason: "peak_at must be finite and within (0.0, 1.0]",
            });
        }

        match easing {
            CaptionEasing::Linear
            | CaptionEasing::EaseOutCubic
            | CaptionEasing::EaseOutBack
            | CaptionEasing::SpringPop => {}
        }

        Ok(())
    }

    /// Evaluates the deterministic scale factor for normalized active-word `progress` in `[0.0, 1.0]`.
    ///
    /// Uses pure polynomial arithmetic (no platform-dependent transcendental calls) so results are
    /// deterministic across operating systems and CPU architectures.
    pub fn evaluate(&self, progress: f32) -> f32 {
        let t = progress.clamp(0.0, 1.0);
        if t <= 0.0 {
            return self.base_scale.clamp(MIN_CAPTION_SCALE, MAX_CAPTION_SCALE);
        }

        let peak_at = self.peak_at.clamp(f32::EPSILON, 1.0);
        let raw = if t <= peak_at {
            let u = (t / peak_at).clamp(0.0, 1.0);
            let eased = match self.easing {
                CaptionEasing::Linear => u,
                CaptionEasing::EaseOutCubic | CaptionEasing::SpringPop => ease_out_cubic(u),
                CaptionEasing::EaseOutBack => ease_out_back(u),
            };
            self.base_scale + (self.peak_scale - self.base_scale) * eased
        } else if peak_at >= 1.0 {
            self.peak_scale
        } else {
            let u = ((t - peak_at) / (1.0 - peak_at)).clamp(0.0, 1.0);
            let eased = match self.easing {
                CaptionEasing::Linear => u,
                CaptionEasing::EaseOutCubic | CaptionEasing::EaseOutBack => ease_out_cubic(u),
                CaptionEasing::SpringPop => {
                    // Smooth S-curve settle with slight elastic bounce polynomial.
                    let inv = 1.0 - u;
                    let smooth = 1.0 - inv * inv * (3.0 - 2.0 * inv);
                    let dip = -0.18 * u * inv * inv;
                    (smooth + dip).clamp(0.0, 1.0)
                }
            };
            self.peak_scale + (self.settle_scale - self.peak_scale) * eased
        };

        raw.clamp(MIN_CAPTION_SCALE, MAX_CAPTION_SCALE)
    }
}

fn ease_out_cubic(u: f32) -> f32 {
    let inv = 1.0 - u;
    1.0 - inv * inv * inv
}

fn ease_out_back(u: f32) -> f32 {
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    let x = u - 1.0;
    1.0 + C3 * x * x * x + C1 * x * x
}

/// Scope determining whether a background pill is drawn behind the active word or full caption phrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionPillScope {
    None,
    ActiveWord,
    Phrase,
}

/// Rounded-rectangle background pill parameters for animated captions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptionPillStyle {
    pub scope: CaptionPillScope,
    pub color: ColorRgba,
    /// Horizontal padding in canvas pixels (`[0.0, 128.0]`).
    pub padding_x: f32,
    /// Vertical padding in canvas pixels (`[0.0, 128.0]`).
    pub padding_y: f32,
    /// Corner radius in canvas pixels (`[0.0, 128.0]`).
    pub corner_radius: f32,
}

impl CaptionPillStyle {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            scope,
            color,
            padding_x,
            padding_y,
            corner_radius,
        } = *self;

        match scope {
            CaptionPillScope::None | CaptionPillScope::ActiveWord | CaptionPillScope::Phrase => {}
        }
        color.validate()?;
        if !padding_x.is_finite() || !(0.0..=MAX_CAPTION_PILL_PADDING_PX).contains(&padding_x) {
            return Err(DocError::InvalidField {
                field: "caption_style.background_pill.padding_x",
                reason: "pill padding_x must be finite and within [0.0, 128.0]",
            });
        }
        if !padding_y.is_finite() || !(0.0..=MAX_CAPTION_PILL_PADDING_PX).contains(&padding_y) {
            return Err(DocError::InvalidField {
                field: "caption_style.background_pill.padding_y",
                reason: "pill padding_y must be finite and within [0.0, 128.0]",
            });
        }
        if !corner_radius.is_finite()
            || !(0.0..=MAX_CAPTION_PILL_RADIUS_PX).contains(&corner_radius)
        {
            return Err(DocError::InvalidField {
                field: "caption_style.background_pill.corner_radius",
                reason: "pill corner_radius must be finite and within [0.0, 128.0]",
            });
        }
        Ok(())
    }
}

/// Glyph outline/stroke parameters for animated captions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptionOutlineStyle {
    pub color: ColorRgba,
    /// Outline thickness in canvas pixels (`[0.0, 16.0]`; `0.0` disables drawing).
    pub width_px: f32,
}

impl CaptionOutlineStyle {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self { color, width_px } = *self;
        color.validate()?;
        if !width_px.is_finite() || !(0.0..=MAX_CAPTION_OUTLINE_WIDTH_PX).contains(&width_px) {
            return Err(DocError::InvalidField {
                field: "caption_style.outline.width_px",
                reason: "outline width_px must be finite and within [0.0, 16.0]",
            });
        }
        Ok(())
    }
}

/// Glyph drop-shadow parameters for animated captions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptionShadowStyle {
    pub color: ColorRgba,
    /// Horizontal offset in canvas pixels (`[-128.0, 128.0]`).
    pub offset_x: f32,
    /// Vertical offset in canvas pixels (`[-128.0, 128.0]`).
    pub offset_y: f32,
    /// Box-blur radius in canvas pixels (`[0.0, 32.0]`; `0.0` produces a crisp offset shadow).
    pub blur_px: f32,
}

impl CaptionShadowStyle {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            color,
            offset_x,
            offset_y,
            blur_px,
        } = *self;
        color.validate()?;
        if !offset_x.is_finite()
            || !(-MAX_CAPTION_SHADOW_OFFSET_PX..=MAX_CAPTION_SHADOW_OFFSET_PX).contains(&offset_x)
        {
            return Err(DocError::InvalidField {
                field: "caption_style.shadow.offset_x",
                reason: "shadow offset_x must be finite and within [-128.0, 128.0]",
            });
        }
        if !offset_y.is_finite()
            || !(-MAX_CAPTION_SHADOW_OFFSET_PX..=MAX_CAPTION_SHADOW_OFFSET_PX).contains(&offset_y)
        {
            return Err(DocError::InvalidField {
                field: "caption_style.shadow.offset_y",
                reason: "shadow offset_y must be finite and within [-128.0, 128.0]",
            });
        }
        if !blur_px.is_finite() || !(0.0..=MAX_CAPTION_SHADOW_BLUR_PX).contains(&blur_px) {
            return Err(DocError::InvalidField {
                field: "caption_style.shadow.blur_px",
                reason: "shadow blur_px must be finite and within [0.0, 32.0]",
            });
        }
        Ok(())
    }
}

/// Generic Core animated caption styling parameters evaluated purely by `zonda-doc::eval` and
/// rasterized by `zonda-render`'s Parley text renderer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptionStyle {
    pub mode: CaptionAnimationMode,
    pub font_family: String,
    /// Optional explicit font size in canvas pixels; when `None`, scaled from canvas height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// OpenType/CSS font weight for inactive words (`1..=1000`).
    pub font_weight: u16,
    /// OpenType/CSS font weight for the active word (`1..=1000`).
    pub active_font_weight: u16,
    pub alignment: TextAlignment,
    /// Optional maximum caption line width in canvas pixels; when `None`, derived from canvas width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f32>,
    /// Maximum words grouped into a single visible caption phrase (`1..=32`).
    pub max_words_per_line: u8,
    /// Optional inter-word silence gap threshold in exact `zonda-time` ticks starting a new phrase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_gap_ticks: Option<Ticks>,
    /// Base color of upcoming/inactive words.
    pub base_color: ColorRgba,
    /// Emphasis color of the active word.
    pub active_color: ColorRgba,
    /// Color of already-spoken words (e.g. filled gold in `karaoke`).
    pub spoken_color: ColorRgba,
    /// Deterministic active-word scale pop curve.
    pub scale_curve: CaptionScaleCurve,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_pill: Option<CaptionPillStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<CaptionOutlineStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<CaptionShadowStyle>,
}

impl CaptionStyle {
    /// Validates every field and bound of this [`CaptionStyle`] exhaustively.
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            mode,
            font_family,
            font_size,
            font_weight,
            active_font_weight,
            alignment,
            max_width,
            max_words_per_line,
            max_gap_ticks,
            base_color,
            active_color,
            spoken_color,
            scale_curve,
            background_pill,
            outline,
            shadow,
        } = self;

        match mode {
            CaptionAnimationMode::Karaoke
            | CaptionAnimationMode::WordHighlight
            | CaptionAnimationMode::Pop => {}
        }

        if font_family.trim().is_empty() {
            return Err(DocError::InvalidField {
                field: "caption_style.font_family",
                reason: "font family cannot be empty or whitespace",
            });
        }
        if font_family.len() > MAX_FONT_FAMILY_BYTES {
            return Err(DocError::InvalidField {
                field: "caption_style.font_family",
                reason: "font family exceeds maximum length",
            });
        }
        if font_family.contains('\0') || font_family.chars().any(char::is_control) {
            return Err(DocError::InvalidField {
                field: "caption_style.font_family",
                reason: "font family cannot contain NUL or control characters",
            });
        }

        if let Some(size) = font_size
            && (!size.is_finite() || *size < MIN_FONT_SIZE || *size > MAX_FONT_SIZE)
        {
            return Err(DocError::InvalidField {
                field: "caption_style.font_size",
                reason: "font size must be finite and within [1.0, 1024.0]",
            });
        }

        if *font_weight < MIN_FONT_WEIGHT || *font_weight > MAX_FONT_WEIGHT {
            return Err(DocError::InvalidField {
                field: "caption_style.font_weight",
                reason: "font weight must be within [1, 1000]",
            });
        }
        if *active_font_weight < MIN_FONT_WEIGHT || *active_font_weight > MAX_FONT_WEIGHT {
            return Err(DocError::InvalidField {
                field: "caption_style.active_font_weight",
                reason: "active_font_weight must be within [1, 1000]",
            });
        }

        match alignment {
            TextAlignment::Start
            | TextAlignment::Center
            | TextAlignment::End
            | TextAlignment::Left
            | TextAlignment::Right => {}
        }

        if let Some(width) = max_width
            && (!width.is_finite() || *width <= 0.0 || *width > MAX_CANVAS_DIMENSION as f32)
        {
            return Err(DocError::InvalidField {
                field: "caption_style.max_width",
                reason: "max_width must be finite, positive, and within maximum canvas width",
            });
        }

        if *max_words_per_line < MIN_CAPTION_WORDS_PER_LINE
            || *max_words_per_line > MAX_CAPTION_WORDS_PER_LINE
        {
            return Err(DocError::InvalidField {
                field: "caption_style.max_words_per_line",
                reason: "max_words_per_line must be within 1..=32",
            });
        }

        if let Some(gap) = max_gap_ticks
            && *gap < Ticks::ZERO
        {
            return Err(DocError::InvalidField {
                field: "caption_style.max_gap_ticks",
                reason: "max_gap_ticks cannot be negative",
            });
        }

        base_color.validate()?;
        active_color.validate()?;
        spoken_color.validate()?;
        scale_curve.validate()?;

        if let Some(pill) = background_pill {
            pill.validate()?;
        }
        if let Some(stroke) = outline {
            stroke.validate()?;
        }
        if let Some(drop_shadow) = shadow {
            drop_shadow.validate()?;
        }

        Ok(())
    }
}

/// Concrete resolved caption style persisted inside `Project.ext["zonda.caption_styles"]` along with
/// optional provenance metadata (`preset_id`, `plugin_id`) for inspection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedCaptionStyleRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    pub style: CaptionStyle,
}

impl AppliedCaptionStyleRef {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            preset_id,
            plugin_id,
            style,
        } = self;

        if let Some(pid) = preset_id {
            validate_style_ref_id(pid, "caption_styles.preset_id")?;
        }
        if let Some(plid) = plugin_id {
            validate_style_ref_id(plid, "caption_styles.plugin_id")?;
        }
        style.validate()?;
        Ok(())
    }
}

fn validate_style_ref_id(value: &str, field: &'static str) -> Result<(), DocError> {
    if value.is_empty()
        || value.len() > MAX_STYLE_REF_ID_BYTES
        || value.contains("..")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(DocError::InvalidField {
            field,
            reason: "style reference identifier must be non-empty ASCII [A-Za-z0-9._:-] without '..'",
        });
    }
    Ok(())
}

/// Per-track animated caption style binding supporting a track-wide style and optional per-clip overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptionTrackStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_style: Option<AppliedCaptionStyleRef>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clip_styles: BTreeMap<String, AppliedCaptionStyleRef>,
}

impl CaptionTrackStyle {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            track_style,
            clip_styles,
        } = self;

        if let Some(ts) = track_style {
            ts.validate()?;
        }
        if clip_styles.len() > MAX_CAPTION_CLIP_OVERRIDES_PER_TRACK {
            return Err(DocError::InvalidField {
                field: "caption_styles.clip_styles",
                reason: "caption track exceeds maximum allowed per-clip style overrides",
            });
        }
        for (clip_id, style_ref) in clip_styles {
            validate_identifier(clip_id, "caption_styles.clip_id")?;
            style_ref.validate()?;
        }
        Ok(())
    }

    /// Resolves the effective [`CaptionStyle`] for `clip_id` (clip override takes precedence over track style).
    pub fn style_for_clip(&self, clip_id: &str) -> Option<&CaptionStyle> {
        self.clip_styles
            .get(clip_id)
            .or(self.track_style.as_ref())
            .map(|entry| &entry.style)
    }
}

/// Namespaced document payload stored under `Project.ext["zonda.caption_styles"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedCaptionStylesExt {
    pub schema_version: u32,
    /// Map of `composition_id` -> `track_id` -> [`CaptionTrackStyle`].
    #[serde(default)]
    pub tracks: BTreeMap<String, BTreeMap<String, CaptionTrackStyle>>,
}

impl Default for AppliedCaptionStylesExt {
    fn default() -> Self {
        Self {
            schema_version: CAPTION_STYLE_EXT_SCHEMA_VERSION,
            tracks: BTreeMap::new(),
        }
    }
}

impl AppliedCaptionStylesExt {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            schema_version,
            tracks,
        } = self;

        if *schema_version != CAPTION_STYLE_EXT_SCHEMA_VERSION {
            return Err(DocError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: CAPTION_STYLE_EXT_SCHEMA_VERSION,
            });
        }

        let mut total_tracks: usize = 0;
        for (comp_id, comp_tracks) in tracks {
            validate_identifier(comp_id, "caption_styles.composition_id")?;
            for (track_id, track_style) in comp_tracks {
                validate_identifier(track_id, "caption_styles.track_id")?;
                total_tracks = total_tracks.saturating_add(1);
                if total_tracks > MAX_CAPTION_TRACK_STYLES {
                    return Err(DocError::InvalidField {
                        field: "caption_styles.tracks",
                        reason: "project exceeds maximum allowed styled caption tracks",
                    });
                }
                track_style.validate()?;
            }
        }

        Ok(())
    }

    /// Looks up the [`CaptionTrackStyle`] assigned to `(composition_id, track_id)`.
    pub fn track_style(&self, composition_id: &str, track_id: &str) -> Option<&CaptionTrackStyle> {
        self.tracks
            .get(composition_id)
            .and_then(|comp_tracks| comp_tracks.get(track_id))
    }
}

/// Reads and validates `Project.ext["zonda.caption_styles"]` if present.
pub fn read_caption_styles_ext(
    project: &Project,
) -> Result<Option<AppliedCaptionStylesExt>, DocError> {
    let Some(raw) = project.ext.get(CAPTION_STYLE_EXT_NAMESPACE) else {
        return Ok(None);
    };
    let parsed: AppliedCaptionStylesExt = serde_json::from_value(raw.clone())
        .map_err(|source| DocError::MalformedJson { source })?;
    parsed.validate()?;
    Ok(Some(parsed))
}

/// Validates and stores `ext` into `Project.ext["zonda.caption_styles"]`.
pub fn write_caption_styles_ext(
    project: &mut Project,
    ext: &AppliedCaptionStylesExt,
) -> Result<(), DocError> {
    ext.validate()?;
    let json = serde_json::to_string(ext).map_err(|source| DocError::MalformedJson { source })?;
    let value: serde_json::Value =
        serde_json::from_str(&json).map_err(|source| DocError::MalformedJson { source })?;
    project
        .ext
        .insert(CAPTION_STYLE_EXT_NAMESPACE.to_string(), value);
    Ok(())
}

/// Playback state of an individual word within an [`EvaluatedCaptionLayer`] at exact tick `t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptionWordState {
    Upcoming,
    Active,
    Spoken,
}

/// Pure, deterministically evaluated word state inside an [`EvaluatedCaptionLayer`].
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedCaptionWord {
    pub clip_id: String,
    pub word_index: usize,
    pub text: String,
    /// UTF-8 byte start offset of this word inside [`EvaluatedCaptionLayer::full_text`].
    pub byte_start: usize,
    /// UTF-8 byte end offset (exclusive) of this word inside [`EvaluatedCaptionLayer::full_text`].
    pub byte_end: usize,
    pub state: CaptionWordState,
    pub timeline_in: Ticks,
    pub duration: Ticks,
    /// Exact elapsed `zonda-time` ticks within `[0, duration]`.
    pub elapsed_ticks: Ticks,
    /// Exact deterministic progress in integer basis points (`0..=10_000`).
    pub progress_bps: u16,
    /// Normalized progress in `[0.0, 1.0]` derived deterministically from exact ticks.
    pub progress: f32,
    /// Resolved active/inactive scale factor from [`CaptionScaleCurve`].
    pub scale: f32,
    /// Resolved fill color for this word.
    pub color: ColorRgba,
    /// Resolved OpenType/CSS font weight for this word.
    pub font_weight: u16,
}

/// Pure, deterministically evaluated animated caption layer emitted by [`crate::eval`] at exact
/// `zonda-time` tick `t` for styled `TrackKind::Caption` tracks.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedCaptionLayer {
    pub track_id: String,
    pub active_clip_id: Option<String>,
    pub active_word_index: Option<usize>,
    /// Joined phrase text (words separated by a single ASCII space).
    pub full_text: String,
    /// Generic BCP-47 language tag (e.g. `"en"`, `"es"`, `"es-419"`).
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
    pub words: Vec<EvaluatedCaptionWord>,
    pub transform: Transform2D,
    pub opacity: f32,
}

impl EvaluatedCaptionLayer {
    /// Pixel box `[left, top, right, bottom]` of the background pill, or `None` when no pill is
    /// painted.
    ///
    /// `phrase` is the box of all the words, and `active_word` the box of the word being spoken.
    pub fn pill_rect(&self, phrase: [i32; 4], active_word: Option<[i32; 4]>) -> Option<[i32; 4]> {
        let pill = self.background_pill.filter(|pill| pill.color.a > 0.0)?;
        let words = match pill.scope {
            CaptionPillScope::None => return None,
            CaptionPillScope::Phrase => phrase,
            CaptionPillScope::ActiveWord => active_word?,
        };
        let pad_x = pill.padding_x.round() as i32;
        let pad_y = pill.padding_y.round() as i32;
        Some(grow_rect(words, pad_x, pad_y))
    }

    /// Grows `bounds` to cover the background pill, outline and shadow painted around the words.
    ///
    /// The boxes are the ones of [`Self::pill_rect`], and `bounds` has the same form.
    pub fn cover_decorations(
        &self,
        bounds: [i32; 4],
        phrase: [i32; 4],
        active_word: Option<[i32; 4]>,
    ) -> [i32; 4] {
        let outline = self.painted_outline().map(|outline| {
            let width = outline.width_px.ceil() as i32;
            grow_rect(phrase, width, width)
        });
        let shadow = self.painted_shadow().map(|shadow| {
            let dx = shadow.offset_x.round() as i32;
            let dy = shadow.offset_y.round() as i32;
            let blur = shadow.blur_px.ceil() as i32;
            let [left, top, right, bottom] = grow_rect(phrase, blur, blur);
            [
                left.saturating_add(dx),
                top.saturating_add(dy),
                right.saturating_add(dx),
                bottom.saturating_add(dy),
            ]
        });
        [self.pill_rect(phrase, active_word), outline, shadow]
            .into_iter()
            .flatten()
            .fold(bounds, |a, b| {
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ]
            })
    }

    /// Estimates [`TextMeasurement::visual_bounds`](crate::TextMeasurement::visual_bounds) from the
    /// size of the layout box alone, for when the boxes of the drawn words are not known.
    ///
    /// Takes the whole layout box for the words, so a decoration usually comes out too large.
    pub fn estimate_visual_bounds(&self, size: [f32; 2]) -> [f32; 4] {
        let [width, height] = size;
        if !self.has_decorations() {
            return [0.0, 0.0, width, height];
        }
        let layout_box = [0, 0, width.ceil() as i32, height.ceil() as i32];
        let active_word = self.active_word_index.map(|_| layout_box);
        self.cover_decorations(layout_box, layout_box, active_word)
            .map(|edge| edge as f32)
    }

    /// Whether anything is painted around the words: a pill, an outline or a shadow.
    pub fn has_decorations(&self) -> bool {
        self.pill_rect([0; 4], Some([0; 4])).is_some()
            || self.painted_outline().is_some()
            || self.painted_shadow().is_some()
    }

    /// The outline, unless it is too thin or too transparent to be seen.
    pub fn painted_outline(&self) -> Option<CaptionOutlineStyle> {
        self.outline
            .filter(|outline| outline.width_px > 0.0 && outline.color.a > 0.0)
    }

    /// The shadow, unless it is fully transparent.
    pub fn painted_shadow(&self) -> Option<CaptionShadowStyle> {
        self.shadow.filter(|shadow| shadow.color.a > 0.0)
    }
}

fn grow_rect(rect: [i32; 4], by_x: i32, by_y: i32) -> [i32; 4] {
    let [left, top, right, bottom] = rect;
    [
        left.saturating_sub(by_x),
        top.saturating_sub(by_y),
        right.saturating_add(by_x),
        bottom.saturating_add(by_y),
    ]
}

/// Computes exact integer basis-point progress (`0..=10_000`) from exact `zonda-time` ticks using
/// `i128` arithmetic (zero floating-point timestamp accumulation).
pub fn progress_bps_from_ticks(elapsed: Ticks, duration: Ticks) -> u16 {
    if duration <= Ticks::ZERO || elapsed <= Ticks::ZERO {
        return 0;
    }
    if elapsed >= duration {
        return 10_000;
    }
    let num = i128::from(elapsed.as_i64()).saturating_mul(10_000);
    let den = i128::from(duration.as_i64());
    let bps = (num / den).clamp(0, 10_000);
    bps as u16
}

/// Computes deterministic normalized progress in `[0.0, 1.0]` directly from exact `zonda-time` ticks.
pub fn progress_f32_from_ticks(elapsed: Ticks, duration: Ticks) -> f32 {
    if duration <= Ticks::ZERO || elapsed <= Ticks::ZERO {
        return 0.0;
    }
    if elapsed >= duration {
        return 1.0;
    }
    let ratio = (i128::from(elapsed.as_i64()) as f64) / (i128::from(duration.as_i64()) as f64);
    (ratio as f32).clamp(0.0, 1.0)
}

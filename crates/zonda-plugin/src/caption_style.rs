use std::collections::BTreeSet;

use serde::{Deserialize, Deserializer, Serialize};
use zonda_doc::{
    AppliedCaptionStyleRef, AppliedCaptionStylesExt, CAPTION_STYLE_EXT_NAMESPACE,
    CaptionAnimationMode, CaptionOutlineStyle, CaptionPillScope, CaptionPillStyle,
    CaptionScaleCurve, CaptionShadowStyle, CaptionStyle, CompositionKind, DocError,
    MAX_CAPTION_CLIP_OVERRIDES_PER_TRACK, Project, TextAlignment, TrackKind,
    read_caption_styles_ext, validate_identifier, validate_json_depth, validate_label,
};
use zonda_proto::{Command, Transaction};
use zonda_time::Ticks;

use crate::brand_kit::parse_hex_color;
use crate::error::PluginError;
use crate::manifest::{
    PLUGIN_MANIFEST_SCHEMA_VERSION, PluginParseLimits, validate_plugin_identifier,
};

/// Standard manifest filename inside an Animated Caption Style Pack subdirectory
/// (`<plugins>/<pack>/caption-styles.json`).
pub const CAPTION_STYLE_MANIFEST_FILE_NAME: &str = "caption-styles.json";

/// Maximum number of caption style presets allowed inside a single pack manifest.
pub const MAX_CAPTION_STYLES_PER_MANIFEST: usize = 64;

/// Maximum UTF-8 byte length allowed for a caption style preset or manifest description.
pub const MAX_CAPTION_STYLE_DESCRIPTION_BYTES: usize = 2_048;

/// Target options when applying a declarative [`CaptionStylePreset`] onto a timed Composition's
/// caption track or specific caption clips via `zonda-proto::Command`s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyCaptionStyleOptions {
    pub composition_id: String,
    pub track_id: String,
    /// Optional subset of caption clip IDs on `track_id` to style.
    /// When `None`, applies the style to the entire caption track (`track_style`).
    /// When `Some(ids)`, applies per-clip overrides (`clip_styles`) to each listed clip ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_ids: Option<Vec<String>>,
}

impl ApplyCaptionStyleOptions {
    /// Validates all target identifiers and bounds statically.
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            composition_id,
            track_id,
            clip_ids,
        } = self;

        validate_identifier(composition_id, "apply_caption_style.composition_id")?;
        validate_identifier(track_id, "apply_caption_style.track_id")?;

        if let Some(ids) = clip_ids {
            if ids.is_empty() {
                return Err(PluginError::InvalidField {
                    field: "apply_caption_style.clip_ids",
                    reason: "clip_ids cannot be empty when specified (omit to target whole track)",
                });
            }
            if ids.len() > MAX_CAPTION_CLIP_OVERRIDES_PER_TRACK {
                return Err(PluginError::InvalidField {
                    field: "apply_caption_style.clip_ids",
                    reason: "clip_ids exceeds maximum allowed clip overrides per track",
                });
            }
            let mut seen = BTreeSet::new();
            for cid in ids {
                validate_identifier(cid, "apply_caption_style.clip_ids")?;
                if !seen.insert(cid.as_str()) {
                    return Err(PluginError::InvalidField {
                        field: "apply_caption_style.clip_ids",
                        reason: "duplicate clip_id in clip_ids",
                    });
                }
            }
        }

        Ok(())
    }
}

/// A single declarative animated caption style preset (for example `karaoke`, `word-highlight`,
/// or `pop`) loaded strictly inside `zonda-plugin` (ADR-0001).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptionStylePreset {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(deserialize_with = "deserialize_caption_style_flexible")]
    pub style: CaptionStyle,
}

impl CaptionStylePreset {
    /// Validates all fields and Core [`CaptionStyle`] bounds exhaustively.
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            id,
            name,
            description,
            style,
        } = self;

        validate_plugin_identifier(id, "caption_style.id")?;
        validate_label(name, "caption_style.name")?;
        if let Some(desc) = description {
            if desc.len() > MAX_CAPTION_STYLE_DESCRIPTION_BYTES {
                return Err(PluginError::InvalidField {
                    field: "caption_style.description",
                    reason: "description exceeds maximum byte length",
                });
            }
            if desc.contains('\0') {
                return Err(PluginError::InvalidField {
                    field: "caption_style.description",
                    reason: "description cannot contain NUL bytes",
                });
            }
        }
        style.validate()?;
        Ok(())
    }

    /// Emits typed `zonda-proto::Command`s applying this caption style preset to the targeted
    /// caption track or caption clips in `project` without mutating `project` directly (ADR-0001).
    pub fn apply_commands(
        &self,
        plugin_id: &str,
        project: &Project,
        options: &ApplyCaptionStyleOptions,
    ) -> Result<Vec<Command>, PluginError> {
        self.validate()?;
        validate_plugin_identifier(plugin_id, "plugin.id")?;
        options.validate()?;

        let composition = project.compositions.get(&options.composition_id).ok_or_else(|| {
            PluginError::Doc(DocError::MissingReference {
                kind: "composition",
                id: options.composition_id.clone(),
            })
        })?;
        let timeline = match &composition.body {
            CompositionKind::Timed { timeline } => timeline,
            CompositionKind::Static { pages: _ } => {
                return Err(PluginError::InvalidField {
                    field: "apply_caption_style.composition_id",
                    reason: "caption styles can only be applied to timed compositions",
                });
            }
        };

        let track = timeline
            .tracks
            .iter()
            .find(|t| t.id == options.track_id)
            .ok_or_else(|| {
                PluginError::Doc(DocError::MissingReference {
                    kind: "track",
                    id: options.track_id.clone(),
                })
            })?;
        if track.kind != TrackKind::Caption {
            return Err(PluginError::InvalidField {
                field: "apply_caption_style.track_id",
                reason: "target track must have TrackKind::Caption",
            });
        }

        if let Some(clip_ids) = &options.clip_ids {
            let existing_clip_ids: BTreeSet<&str> =
                track.clips.iter().map(|c| c.id.as_str()).collect();
            for clip_id in clip_ids {
                if !existing_clip_ids.contains(clip_id.as_str()) {
                    return Err(PluginError::Doc(DocError::MissingReference {
                        kind: "clip",
                        id: clip_id.clone(),
                    }));
                }
            }
        }

        let mut ext_state = read_caption_styles_ext(project)?.unwrap_or_default();
        let entry = ext_state
            .tracks
            .entry(options.composition_id.clone())
            .or_default()
            .entry(options.track_id.clone())
            .or_default();

        let style_ref = AppliedCaptionStyleRef {
            preset_id: Some(self.id.clone()),
            plugin_id: Some(plugin_id.to_string()),
            style: self.style.clone(),
        };
        style_ref.validate()?;

        match &options.clip_ids {
            None => {
                entry.track_style = Some(style_ref);
            }
            Some(clip_ids) => {
                for clip_id in clip_ids {
                    entry.clip_styles.insert(clip_id.clone(), style_ref.clone());
                }
            }
        }

        ext_state.validate()?;
        let ext_json = serde_json::to_string(&ext_state)
            .map_err(|source| PluginError::MalformedJson { source })?;
        let ext_value: serde_json::Value = serde_json::from_str(&ext_json)
            .map_err(|source| PluginError::MalformedJson { source })?;

        let cmd = Command::SetProjectExt {
            namespace: CAPTION_STYLE_EXT_NAMESPACE.to_string(),
            value: Some(ext_value),
        };
        cmd.validate()?;
        Ok(vec![cmd])
    }

    /// Builds a validated atomic `zonda-proto::Transaction` applying this caption style preset.
    pub fn build_apply_transaction(
        &self,
        plugin_id: &str,
        project: &Project,
        options: &ApplyCaptionStyleOptions,
    ) -> Result<Transaction, PluginError> {
        let commands = self.apply_commands(plugin_id, project, options)?;
        let label = format!("Apply Caption Style {} to {}", self.id, options.track_id);
        let tx = Transaction::new(label, commands)?;
        Ok(tx)
    }
}

/// Declarative Animated Caption Style Pack plugin manifest (`caption-styles.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptionStylePackManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub caption_styles: Vec<CaptionStylePreset>,
}

impl CaptionStylePackManifest {
    /// Validates all manifest fields, bounds, and unique preset IDs exhaustively.
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            schema_version,
            id,
            name,
            version,
            description,
            caption_styles,
        } = self;

        if *schema_version != PLUGIN_MANIFEST_SCHEMA_VERSION {
            return Err(PluginError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: PLUGIN_MANIFEST_SCHEMA_VERSION,
            });
        }
        validate_plugin_identifier(id, "caption_style_pack.id")?;
        validate_label(name, "caption_style_pack.name")?;
        validate_label(version, "caption_style_pack.version")?;
        if let Some(desc) = description {
            if desc.len() > MAX_CAPTION_STYLE_DESCRIPTION_BYTES {
                return Err(PluginError::InvalidField {
                    field: "caption_style_pack.description",
                    reason: "description exceeds maximum byte length",
                });
            }
            if desc.contains('\0') {
                return Err(PluginError::InvalidField {
                    field: "caption_style_pack.description",
                    reason: "description cannot contain NUL bytes",
                });
            }
        }
        if caption_styles.is_empty() {
            return Err(PluginError::InvalidField {
                field: "caption_style_pack.caption_styles",
                reason: "caption style pack must define at least one preset",
            });
        }
        if caption_styles.len() > MAX_CAPTION_STYLES_PER_MANIFEST {
            return Err(PluginError::InvalidField {
                field: "caption_style_pack.caption_styles",
                reason: "caption style pack exceeds maximum preset count",
            });
        }

        let mut seen_ids = BTreeSet::new();
        for preset in caption_styles {
            preset.validate()?;
            if !seen_ids.insert(preset.id.as_str()) {
                return Err(PluginError::InvalidField {
                    field: "caption_style_pack.caption_styles",
                    reason: "duplicate caption style preset id within manifest",
                });
            }
        }

        Ok(())
    }

    /// Parses and validates an untrusted caption style pack manifest using [`PluginParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, PluginError> {
        Self::from_json_bytes_with_limits(bytes, PluginParseLimits::default())
    }

    /// Parses and validates an untrusted caption style pack manifest with explicit pre-decode
    /// byte-size and JSON nesting-depth bounds.
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: PluginParseLimits,
    ) -> Result<Self, PluginError> {
        if bytes.len() > limits.max_bytes {
            return Err(PluginError::ManifestTooLarge {
                actual: bytes.len() as u64,
                max: limits.max_bytes,
            });
        }
        if let Err(err) = validate_json_depth(bytes, limits.max_depth) {
            return match err {
                DocError::NestingTooDeep { max_depth } => {
                    Err(PluginError::NestingTooDeep { max_depth })
                }
                other => Err(PluginError::Doc(other)),
            };
        }
        let text =
            std::str::from_utf8(bytes).map_err(|source| PluginError::InvalidUtf8 { source })?;
        let manifest: Self =
            serde_json::from_str(text).map_err(|source| PluginError::MalformedJson { source })?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parses and validates an untrusted UTF-8 caption style pack JSON string.
    pub fn from_json_str(input: &str) -> Result<Self, PluginError> {
        Self::from_json_bytes(input.as_bytes())
    }
}

/// Reads and validates applied caption style bindings persisted in `Project.ext["zonda.caption_styles"]`.
pub fn read_applied_caption_styles(
    project: &Project,
) -> Result<Option<AppliedCaptionStylesExt>, PluginError> {
    Ok(read_caption_styles_ext(project)?)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ColorOrHex {
    Hex(String),
    Rgba(zonda_doc::ColorRgba),
}

impl ColorOrHex {
    fn into_rgba(self) -> Result<zonda_doc::ColorRgba, String> {
        match self {
            Self::Hex(raw) => parse_hex_color(&raw).map_err(|err| err.to_string()),
            Self::Rgba(rgba) => Ok(rgba),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCaptionPillStyle {
    scope: CaptionPillScope,
    color: ColorOrHex,
    padding_x: f32,
    padding_y: f32,
    corner_radius: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCaptionOutlineStyle {
    color: ColorOrHex,
    width_px: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCaptionShadowStyle {
    color: ColorOrHex,
    offset_x: f32,
    offset_y: f32,
    blur_px: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCaptionStyle {
    mode: CaptionAnimationMode,
    font_family: String,
    #[serde(default)]
    font_size: Option<f32>,
    font_weight: u16,
    active_font_weight: u16,
    alignment: TextAlignment,
    #[serde(default)]
    max_width: Option<f32>,
    max_words_per_line: u8,
    #[serde(default)]
    max_gap_ticks: Option<Ticks>,
    base_color: ColorOrHex,
    active_color: ColorOrHex,
    spoken_color: ColorOrHex,
    scale_curve: CaptionScaleCurve,
    #[serde(default)]
    background_pill: Option<RawCaptionPillStyle>,
    #[serde(default)]
    outline: Option<RawCaptionOutlineStyle>,
    #[serde(default)]
    shadow: Option<RawCaptionShadowStyle>,
}

fn deserialize_caption_style_flexible<'de, D>(deserializer: D) -> Result<CaptionStyle, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = RawCaptionStyle::deserialize(deserializer)?;
    let base_color = raw
        .base_color
        .into_rgba()
        .map_err(serde::de::Error::custom)?;
    let active_color = raw
        .active_color
        .into_rgba()
        .map_err(serde::de::Error::custom)?;
    let spoken_color = raw
        .spoken_color
        .into_rgba()
        .map_err(serde::de::Error::custom)?;

    let background_pill = match raw.background_pill {
        Some(pill) => Some(CaptionPillStyle {
            scope: pill.scope,
            color: pill.color.into_rgba().map_err(serde::de::Error::custom)?,
            padding_x: pill.padding_x,
            padding_y: pill.padding_y,
            corner_radius: pill.corner_radius,
        }),
        None => None,
    };

    let outline = match raw.outline {
        Some(stroke) => Some(CaptionOutlineStyle {
            color: stroke.color.into_rgba().map_err(serde::de::Error::custom)?,
            width_px: stroke.width_px,
        }),
        None => None,
    };

    let shadow = match raw.shadow {
        Some(drop_shadow) => Some(CaptionShadowStyle {
            color: drop_shadow
                .color
                .into_rgba()
                .map_err(serde::de::Error::custom)?,
            offset_x: drop_shadow.offset_x,
            offset_y: drop_shadow.offset_y,
            blur_px: drop_shadow.blur_px,
        }),
        None => None,
    };

    Ok(CaptionStyle {
        mode: raw.mode,
        font_family: raw.font_family,
        font_size: raw.font_size,
        font_weight: raw.font_weight,
        active_font_weight: raw.active_font_weight,
        alignment: raw.alignment,
        max_width: raw.max_width,
        max_words_per_line: raw.max_words_per_line,
        max_gap_ticks: raw.max_gap_ticks,
        base_color,
        active_color,
        spoken_color,
        scale_curve: raw.scale_curve,
        background_pill,
        outline,
        shadow,
    })
}

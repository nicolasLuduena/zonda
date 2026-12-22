use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_time::{Ticks, TimeRange};

use crate::bounds::{ParseLimits, read_bounded_file};
use crate::caption::EvaluatedCaptionLayer;
use crate::document::{
    Clip, ColorRgba, CompositionKind, TrackKind, validate_identifier, validate_label,
};
use crate::error::DocError;
use crate::eval::{EvaluatedImageLayer, EvaluatedTextLayer, EvaluatedVideoLayer};
use crate::media::{ASSETS_DIR_NAME, sha256_bytes};
use crate::paths::{validate_no_traversal, verify_existing_child_within_root};
use crate::project::Project;
use crate::shape::EvaluatedShapeLayer;

/// Namespaced key under `Project.ext` storing validated runtime `.wgsl` shader assets,
/// per-Layer/per-Clip filter bindings, and clip-to-clip transition bindings.
pub const SHADER_EFFECTS_EXT_NAMESPACE: &str = "zonda.shader_effects";

/// Current schema version for `Project.ext["zonda.shader_effects"]`.
pub const SHADER_EFFECTS_EXT_SCHEMA_VERSION: u32 = 1;

/// Strict pre-parse byte-size limit for untrusted runtime `.wgsl` shader files (64 KiB).
pub const MAX_WGSL_SHADER_BYTES: usize = 64 * 1024;

/// Maximum line count accepted for untrusted runtime `.wgsl` shader source before parsing.
pub const MAX_WGSL_SHADER_LINES: usize = 2_048;

/// Maximum delimiter nesting depth (`()`, `{}`, `[]`) accepted before parsing untrusted `.wgsl`.
pub const MAX_WGSL_NESTING_DEPTH: usize = 64;

/// Post-parse `naga` AST limit on declared types.
pub const MAX_WGSL_AST_TYPES: usize = 256;

/// Post-parse `naga` AST limit on declared constants.
pub const MAX_WGSL_AST_CONSTANTS: usize = 256;

/// Post-parse `naga` AST limit on global variables.
pub const MAX_WGSL_AST_GLOBALS: usize = 32;

/// Post-parse `naga` AST limit on helper functions.
pub const MAX_WGSL_AST_FUNCTIONS: usize = 64;

/// Post-parse `naga` AST limit on total expressions across all functions and entry points.
pub const MAX_WGSL_AST_EXPRESSIONS: usize = 4_096;

/// Post-parse `naga` AST limit on total statements across all functions and entry points.
pub const MAX_WGSL_AST_STATEMENTS: usize = 2_048;

/// Required fragment entry-point name for single-input `.wgsl` filter shaders.
pub const SHADER_FILTER_ENTRY_POINT: &str = "fs_filter";

/// Required fragment entry-point name for two-input `.wgsl` clip-to-clip transition shaders.
pub const SHADER_TRANSITION_ENTRY_POINT: &str = "fs_transition";

/// Fixed uniform buffer payload size in bytes exposed at `@group(0) @binding(0)` (`6 x vec4<f32>`).
pub const SHADER_EFFECT_UNIFORM_BYTES: u32 = 96;

/// Maximum number of runtime [`ShaderAsset`] definitions allowed in a single Project.
pub const MAX_SHADER_ASSETS: usize = 128;

/// Maximum number of typed uniform parameters allowed per [`ShaderAsset`].
pub const MAX_SHADER_PARAMS: usize = 16;

/// Maximum number of chained filter bindings allowed on a single Layer or Clip.
pub const MAX_FILTERS_PER_TARGET: usize = 8;

/// Maximum number of distinct filtered Layer/Clip targets allowed inside a single Project.
pub const MAX_FILTER_TARGETS: usize = 512;

/// Maximum number of clip-to-clip transition bindings allowed per Composition.
pub const MAX_TRANSITIONS_PER_COMPOSITION: usize = 256;

/// Allowed plugin subdirectory prefix for project-local `.wgsl` asset paths.
pub const PLUGINS_SHADER_ROOT_NAME: &str = "plugins";

const MAX_SHADER_PATH_BYTES: usize = 512;
const MAX_SHADER_PARAM_NAME_BYTES: usize = 64;
const UNIFORM_VEC4_SLOTS: usize = 4;

/// Classification of a runtime `.wgsl` shader pass.
///
/// The input textures of both kinds hold straight sRGB color. Both return premultiplied color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShaderKind {
    /// Single-input visual filter pass (`@group(1) @binding(0)` texture + `@binding(1)` sampler,
    /// fragment entry point `fs_filter`).
    Filter,
    /// Two-input clip-to-clip transition pass (`@group(1) @binding(0)` from_tex +
    /// `@binding(1)` to_tex + `@binding(2)` sampler, fragment entry point `fs_transition`).
    Transition,
}

impl ShaderKind {
    /// Returns the required WGSL fragment entry-point name for this shader kind.
    pub const fn entry_point(self) -> &'static str {
        match self {
            Self::Filter => SHADER_FILTER_ENTRY_POINT,
            Self::Transition => SHADER_TRANSITION_ENTRY_POINT,
        }
    }
}

/// Source location for a runtime `.wgsl` shader asset.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "storage", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShaderSource {
    /// Project-relative POSIX path strictly inside `<project>/assets/` or `<project>/plugins/`,
    /// ending with `.wgsl`.
    AssetFile { path: String },
    /// Bounded UTF-8 WGSL source stored inline inside the Project document (used when declarative
    /// plugins apply shaders via pure `proto::Command`s without mutating disk directly).
    Inline { wgsl: String },
}

impl ShaderSource {
    pub fn validate(&self) -> Result<(), DocError> {
        match self {
            Self::AssetFile { path } => {
                let _ = validate_relative_shader_path(path)?;
                Ok(())
            }
            Self::Inline { wgsl } => validate_wgsl_text_bounds(wgsl, MAX_WGSL_SHADER_BYTES),
        }
    }
}

/// Typed uniform parameter value supplied to a runtime `.wgsl` shader.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShaderParamValue {
    Float(f32),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    Color(ColorRgba),
}

impl ShaderParamValue {
    /// Number of scalar `f32` lanes occupied inside a `vec4<f32>` uniform slot (`1..=4`).
    pub const fn component_count(&self) -> u8 {
        match self {
            Self::Float(_) => 1,
            Self::Vec2(_) => 2,
            Self::Vec3(_) => 3,
            Self::Vec4(_) | Self::Color(_) => 4,
        }
    }

    /// Returns `true` if `other` has the exact same parameter variant.
    pub const fn matches_kind(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (Self::Float(_), Self::Float(_))
                | (Self::Vec2(_), Self::Vec2(_))
                | (Self::Vec3(_), Self::Vec3(_))
                | (Self::Vec4(_), Self::Vec4(_))
                | (Self::Color(_), Self::Color(_))
        )
    }

    /// Validates finiteness (and `[0.0, 1.0]` channel bounds for `Color`) plus optional `[min, max]`.
    pub fn validate(&self, min: Option<f32>, max: Option<f32>) -> Result<(), DocError> {
        let components: &[f32] = match self {
            Self::Float(v) => std::slice::from_ref(v),
            Self::Vec2(v) => v.as_slice(),
            Self::Vec3(v) => v.as_slice(),
            Self::Vec4(v) => v.as_slice(),
            Self::Color(c) => {
                c.validate()?;
                return check_range(&[c.r, c.g, c.b, c.a], min, max);
            }
        };
        for &c in components {
            if !c.is_finite() {
                return Err(DocError::InvalidField {
                    field: "shader.param.value",
                    reason: "shader uniform parameter component must be finite",
                });
            }
        }
        check_range(components, min, max)
    }

    fn write_into_slot(&self, slot: &mut [f32; 4], component: u8) -> Result<(), DocError> {
        let start = usize::from(component);
        let values: &[f32] = match self {
            Self::Float(v) => std::slice::from_ref(v),
            Self::Vec2(v) => v.as_slice(),
            Self::Vec3(v) => v.as_slice(),
            Self::Vec4(v) => v.as_slice(),
            Self::Color(c) => {
                let arr = [c.r, c.g, c.b, c.a];
                if start != 0 {
                    return Err(DocError::InvalidField {
                        field: "shader.param.component",
                        reason: "color shader parameter must start at component 0",
                    });
                }
                *slot = arr;
                return Ok(());
            }
        };
        for (offset, &val) in values.iter().enumerate() {
            let Some(dst) = slot.get_mut(start.saturating_add(offset)) else {
                return Err(DocError::InvalidField {
                    field: "shader.param.component",
                    reason: "shader parameter exceeds 4-component vec4 uniform slot",
                });
            };
            *dst = val;
        }
        Ok(())
    }
}

fn check_range(values: &[f32], min: Option<f32>, max: Option<f32>) -> Result<(), DocError> {
    for &v in values {
        if let Some(lo) = min
            && v < lo
        {
            return Err(DocError::InvalidField {
                field: "shader.param.value",
                reason: "shader uniform parameter value is below declared minimum",
            });
        }
        if let Some(hi) = max
            && v > hi
        {
            return Err(DocError::InvalidField {
                field: "shader.param.value",
                reason: "shader uniform parameter value exceeds declared maximum",
            });
        }
    }
    Ok(())
}

/// Typed uniform parameter schema entry declared by a [`ShaderAsset`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderParamSpec {
    pub name: String,
    /// Target `vec4<f32>` uniform slot in `p0..=p3` (`0..=3`).
    pub slot: u8,
    /// Starting scalar component inside `p{slot}` (`0..=3`; must fit `component_count()`).
    #[serde(default)]
    pub component: u8,
    /// Typed default value used when a binding omits this parameter.
    pub default: ShaderParamValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
}

impl ShaderParamSpec {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            name,
            slot,
            component,
            default,
            min,
            max,
        } = self;

        validate_identifier(name, "shader.param.name")?;
        if name.len() > MAX_SHADER_PARAM_NAME_BYTES {
            return Err(DocError::InvalidField {
                field: "shader.param.name",
                reason: "shader parameter name exceeds maximum byte length",
            });
        }
        if usize::from(*slot) >= UNIFORM_VEC4_SLOTS {
            return Err(DocError::InvalidField {
                field: "shader.param.slot",
                reason: "shader parameter slot must be within 0..=3 (p0..p3)",
            });
        }
        let end = component.saturating_add(default.component_count());
        if end > 4 {
            return Err(DocError::InvalidField {
                field: "shader.param.component",
                reason: "shader parameter overflows its 4-component vec4 slot",
            });
        }
        if let Some(lo) = min
            && !lo.is_finite()
        {
            return Err(DocError::InvalidField {
                field: "shader.param.min",
                reason: "shader parameter min bound must be finite",
            });
        }
        if let Some(hi) = max
            && !hi.is_finite()
        {
            return Err(DocError::InvalidField {
                field: "shader.param.max",
                reason: "shader parameter max bound must be finite",
            });
        }
        if let (Some(lo), Some(hi)) = (min, max)
            && lo > hi
        {
            return Err(DocError::InvalidField {
                field: "shader.param.min",
                reason: "shader parameter min bound cannot exceed max bound",
            });
        }
        default.validate(*min, *max)?;
        Ok(())
    }
}

/// Validated runtime `.wgsl` shader asset registered in a Project document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderAsset {
    pub id: String,
    pub name: String,
    pub kind: ShaderKind,
    pub source: ShaderSource,
    /// Optional expected lowercase 64-character SHA-256 hex digest of the `.wgsl` source bytes.
    /// Verified statically for `Inline` shaders and at bounded load time for `AssetFile` shaders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Typed uniform parameter specifications mapped deterministically into `p0..p3`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ShaderParamSpec>,
}

impl ShaderAsset {
    /// Validates identifier, label, source bounds/path, SHA-256 integrity, and non-overlapping
    /// uniform parameter slots exhaustively.
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            id,
            name,
            kind,
            source,
            sha256,
            params,
        } = self;

        validate_identifier(id, "shader.id")?;
        validate_label(name, "shader.name")?;
        match kind {
            ShaderKind::Filter | ShaderKind::Transition => {}
        }
        source.validate()?;

        if let Some(digest) = sha256 {
            validate_sha256_hex(digest, "shader.sha256")?;
            if let ShaderSource::Inline { wgsl } = source {
                let actual = sha256_bytes(wgsl.as_bytes());
                if actual != *digest {
                    return Err(DocError::InvalidField {
                        field: "shader.sha256",
                        reason: "inline WGSL sha256 does not match source bytes",
                    });
                }
            }
        }

        if params.len() > MAX_SHADER_PARAMS {
            return Err(DocError::InvalidField {
                field: "shader.params",
                reason: "shader exceeds maximum allowed uniform parameter specs",
            });
        }

        let mut seen_names = BTreeSet::new();
        let mut occupied = [[false; 4]; UNIFORM_VEC4_SLOTS];
        for spec in params {
            spec.validate()?;
            if !seen_names.insert(spec.name.as_str()) {
                return Err(DocError::InvalidField {
                    field: "shader.params",
                    reason: "duplicate shader parameter name",
                });
            }
            let slot_idx = usize::from(spec.slot);
            let start = usize::from(spec.component);
            let count = usize::from(spec.default.component_count());
            let Some(slot_arr) = occupied.get_mut(slot_idx) else {
                return Err(DocError::InvalidField {
                    field: "shader.param.slot",
                    reason: "shader parameter slot out of bounds",
                });
            };
            for lane in start..start.saturating_add(count) {
                let Some(used) = slot_arr.get_mut(lane) else {
                    return Err(DocError::InvalidField {
                        field: "shader.param.component",
                        reason: "shader parameter component out of bounds",
                    });
                };
                if *used {
                    return Err(DocError::InvalidField {
                        field: "shader.params",
                        reason: "overlapping shader uniform parameter slot/component",
                    });
                }
                *used = true;
            }
        }

        Ok(())
    }

    /// Validates parameter overrides against `self.params` and deterministically packs defaults
    /// and overrides into `[p0, p1, p2, p3]`.
    pub fn resolve_uniform_params(
        &self,
        overrides: &BTreeMap<String, ShaderParamValue>,
    ) -> Result<[[f32; 4]; 4], DocError> {
        if overrides.len() > MAX_SHADER_PARAMS {
            return Err(DocError::InvalidField {
                field: "shader_binding.params",
                reason: "binding exceeds maximum allowed shader parameter overrides",
            });
        }

        let mut packed = [[0.0f32; 4]; UNIFORM_VEC4_SLOTS];
        let mut specs_by_name: BTreeMap<&str, &ShaderParamSpec> = BTreeMap::new();

        for spec in &self.params {
            specs_by_name.insert(spec.name.as_str(), spec);
            let Some(slot) = packed.get_mut(usize::from(spec.slot)) else {
                return Err(DocError::InvalidField {
                    field: "shader.param.slot",
                    reason: "shader parameter slot out of bounds",
                });
            };
            spec.default.write_into_slot(slot, spec.component)?;
        }

        for (name, value) in overrides {
            let Some(spec) = specs_by_name.get(name.as_str()) else {
                return Err(DocError::InvalidField {
                    field: "shader_binding.params",
                    reason: "override references undeclared shader parameter",
                });
            };
            if !value.matches_kind(&spec.default) {
                return Err(DocError::InvalidField {
                    field: "shader_binding.params",
                    reason: "shader parameter override type does not match parameter spec",
                });
            }
            value.validate(spec.min, spec.max)?;
            let Some(slot) = packed.get_mut(usize::from(spec.slot)) else {
                return Err(DocError::InvalidField {
                    field: "shader.param.slot",
                    reason: "shader parameter slot out of bounds",
                });
            };
            value.write_into_slot(slot, spec.component)?;
        }

        Ok(packed)
    }
}

/// Binding attaching a validated runtime `.wgsl` filter shader and typed parameter overrides to a
/// static Page [`crate::Layer`] or timed Track [`Clip`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderFilterBinding {
    pub id: String,
    pub shader_id: String,
    #[serde(default = "default_enabled_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ShaderParamValue>,
}

const fn default_enabled_true() -> bool {
    true
}

impl ShaderFilterBinding {
    pub fn validate(&self, shaders: &BTreeMap<String, ShaderAsset>) -> Result<(), DocError> {
        let Self {
            id,
            shader_id,
            enabled,
            params,
        } = self;

        let _ = enabled;
        validate_identifier(id, "shader_filter.id")?;
        validate_identifier(shader_id, "shader_filter.shader_id")?;

        let Some(asset) = shaders.get(shader_id) else {
            return Err(DocError::MissingReference {
                kind: "shader",
                id: shader_id.clone(),
            });
        };
        if asset.kind != ShaderKind::Filter {
            return Err(DocError::InvalidField {
                field: "shader_filter.shader_id",
                reason: "filter binding must reference a shader with kind `filter`",
            });
        }
        let _ = asset.resolve_uniform_params(params)?;
        Ok(())
    }
}

/// Binding attaching a validated runtime `.wgsl` two-input transition shader between two
/// overlapping visual [`Clip`]s inside a timed [`crate::Composition`].
///
/// Normalized transition progress `0.0..=1.0` is computed deterministically from the exact
/// `zonda-time` tick overlap `[max(from.start, to.start), min(from.end, to.end))`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipTransitionBinding {
    pub id: String,
    pub from_track_id: String,
    pub from_clip_id: String,
    pub to_track_id: String,
    pub to_clip_id: String,
    pub shader_id: String,
    #[serde(default = "default_enabled_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ShaderParamValue>,
}

impl ClipTransitionBinding {
    pub fn validate_structure(&self) -> Result<(), DocError> {
        let Self {
            id,
            from_track_id,
            from_clip_id,
            to_track_id,
            to_clip_id,
            shader_id,
            enabled,
            params: _,
        } = self;

        let _ = enabled;
        validate_identifier(id, "shader_transition.id")?;
        validate_identifier(from_track_id, "shader_transition.from_track_id")?;
        validate_identifier(from_clip_id, "shader_transition.from_clip_id")?;
        validate_identifier(to_track_id, "shader_transition.to_track_id")?;
        validate_identifier(to_clip_id, "shader_transition.to_clip_id")?;
        validate_identifier(shader_id, "shader_transition.shader_id")?;

        if from_track_id == to_track_id && from_clip_id == to_clip_id {
            return Err(DocError::InvalidField {
                field: "shader_transition.to_clip_id",
                reason: "transition cannot connect a clip to itself",
            });
        }
        Ok(())
    }

    /// Computes the exact half-open `zonda-time` overlap [`TimeRange`] between `from_clip` and
    /// `to_clip`, rejecting non-overlapping pairs.
    pub fn overlap_range(from_clip: &Clip, to_clip: &Clip) -> Result<TimeRange, DocError> {
        let from_range = from_clip.timeline_range()?;
        let to_range = to_clip.timeline_range()?;
        let start = from_range.start.max(to_range.start);
        let end = from_range.end.min(to_range.end);
        if start >= end {
            return Err(DocError::InvalidField {
                field: "shader_transition",
                reason: "transition clips must have a strictly positive zonda-time overlap",
            });
        }
        Ok(TimeRange::new(start, end)?)
    }
}

/// Serialized payload stored under `Project.ext["zonda.shader_effects"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedShaderEffectsExt {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shaders: BTreeMap<String, ShaderAsset>,
    /// `composition_id -> page_id -> layer_id -> ordered filter bindings`
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub layer_filters:
        BTreeMap<String, BTreeMap<String, BTreeMap<String, Vec<ShaderFilterBinding>>>>,
    /// `composition_id -> track_id -> clip_id -> ordered filter bindings`
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clip_filters:
        BTreeMap<String, BTreeMap<String, BTreeMap<String, Vec<ShaderFilterBinding>>>>,
    /// `composition_id -> clip-to-clip transitions`
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub transitions: BTreeMap<String, Vec<ClipTransitionBinding>>,
}

impl Default for AppliedShaderEffectsExt {
    fn default() -> Self {
        Self {
            schema_version: SHADER_EFFECTS_EXT_SCHEMA_VERSION,
            shaders: BTreeMap::new(),
            layer_filters: BTreeMap::new(),
            clip_filters: BTreeMap::new(),
            transitions: BTreeMap::new(),
        }
    }
}

impl AppliedShaderEffectsExt {
    /// Validates all shader assets and filter/transition structure without requiring a Project.
    pub fn validate_structure(&self) -> Result<(), DocError> {
        let Self {
            schema_version,
            shaders,
            layer_filters,
            clip_filters,
            transitions,
        } = self;

        if *schema_version != SHADER_EFFECTS_EXT_SCHEMA_VERSION {
            return Err(DocError::InvalidField {
                field: "ext.zonda.shader_effects.schema_version",
                reason: "unsupported shader_effects extension schema_version",
            });
        }
        if shaders.len() > MAX_SHADER_ASSETS {
            return Err(DocError::InvalidField {
                field: "ext.zonda.shader_effects.shaders",
                reason: "project exceeds maximum allowed runtime shader assets",
            });
        }
        for (key, asset) in shaders {
            if key != &asset.id {
                return Err(DocError::InvalidField {
                    field: "ext.zonda.shader_effects.shaders",
                    reason: "shaders map key must match ShaderAsset.id",
                });
            }
            asset.validate()?;
        }

        let mut total_targets = 0usize;
        for (comp_id, pages) in layer_filters {
            validate_identifier(comp_id, "shader_filter.composition_id")?;
            for (page_id, layers) in pages {
                validate_identifier(page_id, "shader_filter.page_id")?;
                for (layer_id, bindings) in layers {
                    validate_identifier(layer_id, "shader_filter.layer_id")?;
                    total_targets = total_targets.saturating_add(1);
                    if total_targets > MAX_FILTER_TARGETS {
                        return Err(DocError::InvalidField {
                            field: "ext.zonda.shader_effects.layer_filters",
                            reason: "project exceeds maximum allowed filtered targets",
                        });
                    }
                    validate_filter_chain(bindings, shaders)?;
                }
            }
        }

        for (comp_id, tracks) in clip_filters {
            validate_identifier(comp_id, "shader_filter.composition_id")?;
            for (track_id, clips) in tracks {
                validate_identifier(track_id, "shader_filter.track_id")?;
                for (clip_id, bindings) in clips {
                    validate_identifier(clip_id, "shader_filter.clip_id")?;
                    total_targets = total_targets.saturating_add(1);
                    if total_targets > MAX_FILTER_TARGETS {
                        return Err(DocError::InvalidField {
                            field: "ext.zonda.shader_effects.clip_filters",
                            reason: "project exceeds maximum allowed filtered targets",
                        });
                    }
                    validate_filter_chain(bindings, shaders)?;
                }
            }
        }

        for (comp_id, list) in transitions {
            validate_identifier(comp_id, "shader_transition.composition_id")?;
            if list.len() > MAX_TRANSITIONS_PER_COMPOSITION {
                return Err(DocError::InvalidField {
                    field: "ext.zonda.shader_effects.transitions",
                    reason: "composition exceeds maximum allowed clip transitions",
                });
            }
            let mut seen_ids = BTreeSet::new();
            for tr in list {
                tr.validate_structure()?;
                if !seen_ids.insert(tr.id.as_str()) {
                    return Err(DocError::InvalidField {
                        field: "ext.zonda.shader_effects.transitions",
                        reason: "duplicate transition id within composition",
                    });
                }
                let Some(asset) = shaders.get(&tr.shader_id) else {
                    return Err(DocError::MissingReference {
                        kind: "shader",
                        id: tr.shader_id.clone(),
                    });
                };
                if asset.kind != ShaderKind::Transition {
                    return Err(DocError::InvalidField {
                        field: "shader_transition.shader_id",
                        reason: "transition binding must reference a shader with kind `transition`",
                    });
                }
                let _ = asset.resolve_uniform_params(&tr.params)?;
            }
        }

        Ok(())
    }

    /// Validates every shader asset, filter target, and clip transition overlap against `project`.
    pub fn validate_for_project(&self, project: &Project) -> Result<(), DocError> {
        self.validate_structure()?;

        for (comp_id, pages) in &self.layer_filters {
            let Some(comp) = project.compositions.get(comp_id) else {
                return Err(DocError::MissingReference {
                    kind: "composition",
                    id: comp_id.clone(),
                });
            };
            let comp_pages = match &comp.body {
                CompositionKind::Static { pages } => pages,
                CompositionKind::Timed { timeline: _ } => {
                    return Err(DocError::InvalidField {
                        field: "ext.zonda.shader_effects.layer_filters",
                        reason: "layer filter bindings require a static composition",
                    });
                }
            };
            for (page_id, layers) in pages {
                let Some(page) = comp_pages.iter().find(|p| &p.id == page_id) else {
                    return Err(DocError::MissingReference {
                        kind: "page",
                        id: page_id.clone(),
                    });
                };
                for layer_id in layers.keys() {
                    if !page.layers.iter().any(|l| &l.id == layer_id) {
                        return Err(DocError::MissingReference {
                            kind: "layer",
                            id: layer_id.clone(),
                        });
                    }
                }
            }
        }

        for (comp_id, tracks) in &self.clip_filters {
            let Some(comp) = project.compositions.get(comp_id) else {
                return Err(DocError::MissingReference {
                    kind: "composition",
                    id: comp_id.clone(),
                });
            };
            let timeline = match &comp.body {
                CompositionKind::Timed { timeline } => timeline,
                CompositionKind::Static { pages: _ } => {
                    return Err(DocError::InvalidField {
                        field: "ext.zonda.shader_effects.clip_filters",
                        reason: "clip filter bindings require a timed composition",
                    });
                }
            };
            for (track_id, clips) in tracks {
                let Some(track) = timeline.tracks.iter().find(|t| &t.id == track_id) else {
                    return Err(DocError::MissingReference {
                        kind: "track",
                        id: track_id.clone(),
                    });
                };
                for clip_id in clips.keys() {
                    if !track.clips.iter().any(|c| &c.id == clip_id) {
                        return Err(DocError::MissingReference {
                            kind: "clip",
                            id: clip_id.clone(),
                        });
                    }
                }
            }
        }

        for (comp_id, list) in &self.transitions {
            let Some(comp) = project.compositions.get(comp_id) else {
                return Err(DocError::MissingReference {
                    kind: "composition",
                    id: comp_id.clone(),
                });
            };
            let timeline = match &comp.body {
                CompositionKind::Timed { timeline } => timeline,
                CompositionKind::Static { pages: _ } => {
                    return Err(DocError::InvalidField {
                        field: "ext.zonda.shader_effects.transitions",
                        reason: "clip transitions require a timed composition",
                    });
                }
            };

            let mut active_clip_windows: BTreeMap<(&str, &str), Vec<TimeRange>> = BTreeMap::new();
            for tr in list {
                let from_track = timeline
                    .tracks
                    .iter()
                    .find(|t| t.id == tr.from_track_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "track",
                        id: tr.from_track_id.clone(),
                    })?;
                let to_track = timeline
                    .tracks
                    .iter()
                    .find(|t| t.id == tr.to_track_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "track",
                        id: tr.to_track_id.clone(),
                    })?;

                for track in [from_track, to_track] {
                    match track.kind {
                        TrackKind::Video | TrackKind::Overlay => {}
                        TrackKind::Caption => {
                            return Err(DocError::InvalidField {
                                field: "shader_transition",
                                reason: "clip transitions require video or overlay visual tracks",
                            });
                        }
                    }
                }

                let from_clip = from_track
                    .clips
                    .iter()
                    .find(|c| c.id == tr.from_clip_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "clip",
                        id: tr.from_clip_id.clone(),
                    })?;
                let to_clip = to_track
                    .clips
                    .iter()
                    .find(|c| c.id == tr.to_clip_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "clip",
                        id: tr.to_clip_id.clone(),
                    })?;

                let overlap = ClipTransitionBinding::overlap_range(from_clip, to_clip)?;
                if tr.enabled {
                    for clip_key in [
                        (tr.from_track_id.as_str(), tr.from_clip_id.as_str()),
                        (tr.to_track_id.as_str(), tr.to_clip_id.as_str()),
                    ] {
                        let windows = active_clip_windows.entry(clip_key).or_default();
                        if windows.iter().any(|existing| existing.intersects(overlap)) {
                            return Err(DocError::InvalidField {
                                field: "ext.zonda.shader_effects.transitions",
                                reason: "conflicting overlapping transitions reference the same clip",
                            });
                        }
                        windows.push(overlap);
                    }
                }
            }
        }

        Ok(())
    }

    /// Evaluates enabled filter passes for a static Page layer, returning an empty `Vec` if none.
    pub fn evaluate_layer_filters(
        &self,
        composition_id: &str,
        page_id: &str,
        layer_id: &str,
    ) -> Result<Vec<EvaluatedShaderPass>, DocError> {
        let Some(bindings) = self
            .layer_filters
            .get(composition_id)
            .and_then(|p| p.get(page_id))
            .and_then(|l| l.get(layer_id))
        else {
            return Ok(Vec::new());
        };
        evaluate_filter_bindings(bindings, &self.shaders)
    }

    /// Evaluates enabled filter passes for a timed Track clip, returning an empty `Vec` if none.
    pub fn evaluate_clip_filters(
        &self,
        composition_id: &str,
        track_id: &str,
        clip_id: &str,
    ) -> Result<Vec<EvaluatedShaderPass>, DocError> {
        let Some(bindings) = self
            .clip_filters
            .get(composition_id)
            .and_then(|t| t.get(track_id))
            .and_then(|c| c.get(clip_id))
        else {
            return Ok(Vec::new());
        };
        evaluate_filter_bindings(bindings, &self.shaders)
    }

    /// Evaluates a single [`ClipTransitionBinding`]'s shader pass payload.
    pub fn evaluate_transition_pass(
        &self,
        binding: &ClipTransitionBinding,
    ) -> Result<EvaluatedShaderPass, DocError> {
        let Some(asset) = self.shaders.get(&binding.shader_id) else {
            return Err(DocError::MissingReference {
                kind: "shader",
                id: binding.shader_id.clone(),
            });
        };
        if asset.kind != ShaderKind::Transition {
            return Err(DocError::InvalidField {
                field: "shader_transition.shader_id",
                reason: "transition binding must reference a shader with kind `transition`",
            });
        }
        let uniform_params = asset.resolve_uniform_params(&binding.params)?;
        Ok(EvaluatedShaderPass {
            binding_id: binding.id.clone(),
            shader_id: asset.id.clone(),
            kind: asset.kind,
            source: asset.source.clone(),
            expected_sha256: asset.sha256.clone(),
            uniform_params,
        })
    }
}

fn validate_filter_chain(
    bindings: &[ShaderFilterBinding],
    shaders: &BTreeMap<String, ShaderAsset>,
) -> Result<(), DocError> {
    if bindings.len() > MAX_FILTERS_PER_TARGET {
        return Err(DocError::InvalidField {
            field: "shader_filter",
            reason: "target exceeds maximum allowed chained shader filters",
        });
    }
    let mut seen_ids = BTreeSet::new();
    for binding in bindings {
        binding.validate(shaders)?;
        if !seen_ids.insert(binding.id.as_str()) {
            return Err(DocError::InvalidField {
                field: "shader_filter",
                reason: "duplicate filter binding id on target",
            });
        }
    }
    Ok(())
}

fn evaluate_filter_bindings(
    bindings: &[ShaderFilterBinding],
    shaders: &BTreeMap<String, ShaderAsset>,
) -> Result<Vec<EvaluatedShaderPass>, DocError> {
    let mut out = Vec::new();
    for binding in bindings {
        if !binding.enabled {
            continue;
        }
        let Some(asset) = shaders.get(&binding.shader_id) else {
            return Err(DocError::MissingReference {
                kind: "shader",
                id: binding.shader_id.clone(),
            });
        };
        if asset.kind != ShaderKind::Filter {
            return Err(DocError::InvalidField {
                field: "shader_filter.shader_id",
                reason: "filter binding must reference a shader with kind `filter`",
            });
        }
        let uniform_params = asset.resolve_uniform_params(&binding.params)?;
        out.push(EvaluatedShaderPass {
            binding_id: binding.id.clone(),
            shader_id: asset.id.clone(),
            kind: asset.kind,
            source: asset.source.clone(),
            expected_sha256: asset.sha256.clone(),
            uniform_params,
        });
    }
    Ok(out)
}

/// Reads and structurally validates `Project.ext["zonda.shader_effects"]`, if present.
///
/// Validates schema version, shader asset bounds/hashes/params, filter/transition structure, and
/// shader-kind integrity without requiring every previously-bound layer/clip/overlap to still
/// exist (so timeline edits like `MoveClip`, `TrimClip`, and `RippleDelete` remain valid).
/// Call [`AppliedShaderEffectsExt::validate_for_project`] when authoring or applying new bindings.
pub fn read_shader_effects_ext(
    project: &Project,
) -> Result<Option<AppliedShaderEffectsExt>, DocError> {
    let Some(raw) = project.ext.get(SHADER_EFFECTS_EXT_NAMESPACE) else {
        return Ok(None);
    };
    let parsed: AppliedShaderEffectsExt =
        serde_json::from_value(raw.clone()).map_err(|_| DocError::InvalidField {
            field: "ext.zonda.shader_effects",
            reason: "malformed shader_effects extension payload",
        })?;
    parsed.validate_structure()?;
    Ok(Some(parsed))
}

/// Validates and writes `ext` into `Project.ext["zonda.shader_effects"]` deterministically.
pub fn write_shader_effects_ext(
    project: &mut Project,
    ext: &AppliedShaderEffectsExt,
) -> Result<(), DocError> {
    ext.validate_for_project(project)?;
    let value = serde_json::to_value(ext).map_err(|source| DocError::MalformedJson { source })?;
    project
        .ext
        .insert(SHADER_EFFECTS_EXT_NAMESPACE.to_string(), value);
    Ok(())
}

/// Pure evaluated visual source payload that can feed a runtime `.wgsl` filter or transition pass.
#[derive(Debug, Clone, PartialEq)]
pub enum EvaluatedVisualSource {
    Image(EvaluatedImageLayer),
    Video(EvaluatedVideoLayer),
    Text(EvaluatedTextLayer),
    Caption(EvaluatedCaptionLayer),
    Shape(EvaluatedShapeLayer),
}

/// Pure evaluated runtime `.wgsl` shader pass carrying its validated source and packed `p0..p3`
/// uniform parameter array.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedShaderPass {
    pub binding_id: String,
    pub shader_id: String,
    pub kind: ShaderKind,
    pub source: ShaderSource,
    pub expected_sha256: Option<String>,
    pub uniform_params: [[f32; 4]; 4],
}

/// Pure evaluated visual layer/clip wrapped with one or more ordered runtime `.wgsl` filter passes.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedFilteredLayer {
    pub source: EvaluatedVisualSource,
    pub filters: Vec<EvaluatedShaderPass>,
}

/// One side (`from` or `to`) of an evaluated clip-to-clip transition pass, including any per-clip
/// filters that run before the transition.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedTransitionInput {
    pub source: EvaluatedVisualSource,
    pub filters: Vec<EvaluatedShaderPass>,
}

/// Pure evaluated two-input clip-to-clip transition pass driven by exact `zonda-time` overlap ticks.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedTransitionLayer {
    pub transition_id: String,
    pub from: EvaluatedTransitionInput,
    pub to: EvaluatedTransitionInput,
    pub shader: EvaluatedShaderPass,
    pub overlap_start: Ticks,
    pub overlap_duration: Ticks,
    pub elapsed_ticks: Ticks,
    /// Exact normalized progress in basis points (`0..=10_000`) computed via integer `i128` math.
    pub progress_bps: u16,
    /// Normalized progress in `0.0..=1.0` computed from exact `zonda-time` overlap ticks.
    pub progress: f32,
}

/// Validates a project-relative POSIX shader path strictly inside `assets/` or `plugins/` ending
/// with `.wgsl` (rejecting traversal, backslashes, NUL bytes, and absolute paths).
pub fn validate_relative_shader_path(rel_path: &str) -> Result<PathBuf, DocError> {
    if rel_path.is_empty()
        || rel_path.len() > MAX_SHADER_PATH_BYTES
        || rel_path.contains('\0')
        || rel_path.contains('\\')
        || rel_path.starts_with('/')
    {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(rel_path),
        });
    }
    if !rel_path.ends_with(".wgsl") {
        return Err(DocError::InvalidField {
            field: "shader.source.path",
            reason: "runtime shader asset path must end with `.wgsl`",
        });
    }

    let path = Path::new(rel_path);
    validate_no_traversal(path)?;

    let mut components = path.components();
    let Some(Component::Normal(first)) = components.next() else {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    };
    let first_str = first.to_string_lossy();
    if first_str != ASSETS_DIR_NAME && first_str != PLUGINS_SHADER_ROOT_NAME {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    let mut normal_count = 0usize;
    for comp in components {
        match comp {
            Component::Normal(seg) => {
                let seg_str = seg.to_string_lossy();
                if seg_str.trim().is_empty() || seg_str.chars().any(char::is_control) {
                    return Err(DocError::PathTraversal {
                        path: path.to_path_buf(),
                    });
                }
                normal_count = normal_count.saturating_add(1);
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(DocError::PathTraversal {
                    path: path.to_path_buf(),
                });
            }
        }
    }
    if normal_count == 0 {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    Ok(path.to_path_buf())
}

/// Resolves a validated project-relative `.wgsl` shader path against `project_dir`, rejecting
/// symlink escapes and verifying the canonical file remains strictly inside `<project>/assets/` or
/// `<project>/plugins/`.
pub fn resolve_project_shader_path(project_dir: &Path, rel_path: &str) -> Result<PathBuf, DocError> {
    validate_no_traversal(project_dir)?;
    let validated_rel = validate_relative_shader_path(rel_path)?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }

    let mut current = canonical_project.clone();
    let mut allowed_root: Option<PathBuf> = None;
    for (idx, comp) in validated_rel.components().enumerate() {
        let Component::Normal(seg) = comp else {
            return Err(DocError::PathTraversal {
                path: PathBuf::from(rel_path),
            });
        };
        let Some(seg_str) = seg.to_str() else {
            return Err(DocError::PathTraversal {
                path: PathBuf::from(rel_path),
            });
        };
        let Some(next) = verify_existing_child_within_root(&current, seg_str)? else {
            return Err(DocError::Io {
                path: current.join(seg),
                source: std::io::Error::new(std::io::ErrorKind::NotFound, "shader file not found"),
            });
        };
        if idx == 0 {
            allowed_root = Some(next.clone());
        }
        current = next;
    }

    let Some(root) = allowed_root else {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(rel_path),
        });
    };
    if !current.starts_with(&root) || !current.is_file() {
        return Err(DocError::PathTraversal { path: current });
    }

    Ok(current)
}

/// Enforces pre-parse byte-size, non-empty, NUL-byte, line-count, and delimiter-nesting bounds on
/// untrusted WGSL text before passing it to `naga`.
pub fn validate_wgsl_text_bounds(source: &str, max_bytes: usize) -> Result<(), DocError> {
    let bytes = source.as_bytes();
    if bytes.len() > max_bytes {
        return Err(DocError::FileTooLarge {
            actual: bytes.len() as u64,
            max: max_bytes,
        });
    }
    if bytes.is_empty() || source.trim().is_empty() {
        return Err(DocError::InvalidField {
            field: "shader.wgsl",
            reason: "WGSL shader source cannot be empty",
        });
    }
    if bytes.contains(&0) {
        return Err(DocError::InvalidField {
            field: "shader.wgsl",
            reason: "WGSL shader source cannot contain NUL bytes",
        });
    }
    let line_count = bytes.iter().filter(|&&b| b == b'\n').count().saturating_add(1);
    if line_count > MAX_WGSL_SHADER_LINES {
        return Err(DocError::InvalidField {
            field: "shader.wgsl",
            reason: "WGSL shader source exceeds maximum line count",
        });
    }

    let mut depth: usize = 0;
    for &b in bytes {
        match b {
            b'(' | b'{' | b'[' => {
                depth = depth.saturating_add(1);
                if depth > MAX_WGSL_NESTING_DEPTH {
                    return Err(DocError::NestingTooDeep {
                        max_depth: MAX_WGSL_NESTING_DEPTH,
                    });
                }
            }
            b')' | b'}' | b']' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }

    Ok(())
}

/// Reads a `.wgsl` file from disk enforcing `max_bytes` BEFORE reading its contents into memory,
/// then verifies UTF-8 and pre-parse WGSL text bounds.
pub fn read_bounded_wgsl_file(path: &Path, max_bytes: usize) -> Result<String, DocError> {
    let limits = ParseLimits {
        max_bytes,
        max_depth: MAX_WGSL_NESTING_DEPTH,
    };
    let bytes = read_bounded_file(path, limits)?;
    let text = String::from_utf8(bytes).map_err(|err| DocError::InvalidUtf8 {
        source: err.utf8_error(),
    })?;
    validate_wgsl_text_bounds(&text, max_bytes)?;
    Ok(text)
}

fn validate_sha256_hex(digest: &str, field: &'static str) -> Result<(), DocError> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(DocError::InvalidField {
            field,
            reason: "sha256 must be a 64-character lowercase hex digest",
        });
    }
    Ok(())
}

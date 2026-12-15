use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    AppliedShaderEffectsExt, ClipTransitionBinding, CompositionKind, DocError,
    MAX_FILTERS_PER_TARGET, MAX_SHADER_PARAMS, MAX_WGSL_SHADER_BYTES, Project,
    SHADER_EFFECTS_EXT_NAMESPACE, ShaderAsset, ShaderFilterBinding, ShaderKind, ShaderParamSpec,
    ShaderParamValue, ShaderSource, TrackKind, read_bounded_wgsl_file, read_shader_effects_ext,
    validate_identifier, validate_json_depth, validate_label, verify_existing_child_within_root,
};
use zonda_proto::{Command, Transaction};

use crate::error::PluginError;
use crate::manifest::{
    PLUGIN_MANIFEST_SCHEMA_VERSION, PluginParseLimits, validate_plugin_identifier,
};
use crate::wgsl_validate::validate_wgsl_shader_source;

/// Standard manifest filename inside a WGSL Shader Pack subdirectory
/// (`<plugins>/<pack>/shaders.json`).
pub const SHADER_PACK_MANIFEST_FILE_NAME: &str = "shaders.json";

/// Maximum number of shader definitions allowed inside a single `shaders.json` pack manifest.
pub const MAX_SHADERS_PER_MANIFEST: usize = 64;

/// Maximum UTF-8 byte length allowed for a shader pack or shader entry description.
pub const MAX_SHADER_DESCRIPTION_BYTES: usize = 2_048;

const MAX_WGSL_FILE_NAME_BYTES: usize = 256;

/// Target selector when applying a runtime `.wgsl` filter shader onto a static Page Layer or
/// timed Track Clip via pure `zonda-proto::Command`s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "target_kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShaderFilterTarget {
    /// Applies the filter to a visible/existing Layer on a static Composition Page.
    PageLayer {
        composition_id: String,
        page_id: String,
        layer_id: String,
    },
    /// Applies the filter to an existing Clip on a timed Composition Track.
    TrackClip {
        composition_id: String,
        track_id: String,
        clip_id: String,
    },
}

/// Options when applying a runtime `.wgsl` filter shader via `PluginRegistry`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyShaderFilterOptions {
    pub target: ShaderFilterTarget,
    /// Optional explicit filter binding ID (defaults to `filter-{shader_id}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_id: Option<String>,
    /// Optional typed uniform parameter overrides validated against the shader's schema.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ShaderParamValue>,
}

impl ApplyShaderFilterOptions {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            target,
            binding_id,
            params,
        } = self;

        match target {
            ShaderFilterTarget::PageLayer {
                composition_id,
                page_id,
                layer_id,
            } => {
                validate_identifier(composition_id, "apply_shader_filter.composition_id")?;
                validate_identifier(page_id, "apply_shader_filter.page_id")?;
                validate_identifier(layer_id, "apply_shader_filter.layer_id")?;
            }
            ShaderFilterTarget::TrackClip {
                composition_id,
                track_id,
                clip_id,
            } => {
                validate_identifier(composition_id, "apply_shader_filter.composition_id")?;
                validate_identifier(track_id, "apply_shader_filter.track_id")?;
                validate_identifier(clip_id, "apply_shader_filter.clip_id")?;
            }
        }
        if let Some(bid) = binding_id {
            validate_identifier(bid, "apply_shader_filter.binding_id")?;
        }
        if params.len() > MAX_SHADER_PARAMS {
            return Err(PluginError::InvalidField {
                field: "apply_shader_filter.params",
                reason: "too many shader parameter overrides",
            });
        }
        Ok(())
    }
}

/// Options when applying a runtime `.wgsl` clip-to-clip transition via `PluginRegistry`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyClipTransitionOptions {
    pub composition_id: String,
    pub from_track_id: String,
    pub from_clip_id: String,
    pub to_track_id: String,
    pub to_clip_id: String,
    /// Optional explicit transition binding ID (defaults to `transition-{from_clip_id}-{to_clip_id}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ShaderParamValue>,
}

impl ApplyClipTransitionOptions {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            composition_id,
            from_track_id,
            from_clip_id,
            to_track_id,
            to_clip_id,
            transition_id,
            params,
        } = self;

        validate_identifier(composition_id, "apply_clip_transition.composition_id")?;
        validate_identifier(from_track_id, "apply_clip_transition.from_track_id")?;
        validate_identifier(from_clip_id, "apply_clip_transition.from_clip_id")?;
        validate_identifier(to_track_id, "apply_clip_transition.to_track_id")?;
        validate_identifier(to_clip_id, "apply_clip_transition.to_clip_id")?;
        if let Some(tid) = transition_id {
            validate_identifier(tid, "apply_clip_transition.transition_id")?;
        }
        if params.len() > MAX_SHADER_PARAMS {
            return Err(PluginError::InvalidField {
                field: "apply_clip_transition.params",
                reason: "too many shader parameter overrides",
            });
        }
        Ok(())
    }
}

/// Declarative entry inside a `shaders.json` pack manifest referencing either a relative `.wgsl`
/// file inside the pack directory or (for built-in packs) inline WGSL source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderPackEntry {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub kind: ShaderKind,
    /// Relative POSIX path to a `.wgsl` file inside this plugin pack directory (e.g. `"grade.wgsl"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wgsl_file: Option<String>,
    /// Inline WGSL source (used by built-in packs or self-contained manifests).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wgsl_inline: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ShaderParamSpec>,
}

impl ShaderPackEntry {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            id,
            name,
            description,
            kind,
            wgsl_file,
            wgsl_inline,
            params,
        } = self;

        validate_plugin_identifier(id, "shader_pack.shader.id")?;
        validate_label(name, "shader_pack.shader.name")?;
        match kind {
            ShaderKind::Filter | ShaderKind::Transition => {}
        }
        if let Some(desc) = description {
            if desc.len() > MAX_SHADER_DESCRIPTION_BYTES {
                return Err(PluginError::InvalidField {
                    field: "shader_pack.shader.description",
                    reason: "description exceeds maximum byte length",
                });
            }
            if desc.contains('\0') {
                return Err(PluginError::InvalidField {
                    field: "shader_pack.shader.description",
                    reason: "description cannot contain NUL bytes",
                });
            }
        }
        match (wgsl_file, wgsl_inline) {
            (Some(file_rel), None) => {
                let _ = validate_pack_wgsl_rel_path(file_rel)?;
            }
            (None, Some(_)) => {}
            (Some(_), Some(_)) => {
                return Err(PluginError::InvalidField {
                    field: "shader_pack.shader",
                    reason: "specify either `wgsl_file` or `wgsl_inline`, not both",
                });
            }
            (None, None) => {
                return Err(PluginError::InvalidField {
                    field: "shader_pack.shader",
                    reason: "shader entry must specify `wgsl_file` or `wgsl_inline`",
                });
            }
        }
        if params.len() > MAX_SHADER_PARAMS {
            return Err(PluginError::InvalidField {
                field: "shader_pack.shader.params",
                reason: "shader entry exceeds maximum allowed parameters",
            });
        }
        let dummy_asset = ShaderAsset {
            id: id.clone(),
            name: name.clone(),
            kind: *kind,
            source: ShaderSource::Inline {
                wgsl: "// placeholder".to_string(),
            },
            sha256: None,
            params: params.clone(),
        };
        dummy_asset.validate()?;
        Ok(())
    }

    /// Loads (with pre-read byte-size and canonical symlink-escape guards) and validates the WGSL
    /// source via `naga`, returning `(wgsl_source, sha256)`.
    pub fn load_and_validate_wgsl(
        &self,
        pack_dir_canonical: Option<&Path>,
        max_shader_bytes: usize,
    ) -> Result<(String, String), PluginError> {
        self.validate()?;
        let wgsl_text = match (&self.wgsl_file, &self.wgsl_inline) {
            (Some(rel_file), None) => {
                let Some(pack_dir) = pack_dir_canonical else {
                    return Err(PluginError::InvalidField {
                        field: "shader_pack.shader.wgsl_file",
                        reason: "file-backed shader entry requires a canonical plugin pack directory",
                    });
                };
                let resolved = resolve_pack_wgsl_path(pack_dir, rel_file)?;
                match read_bounded_wgsl_file(&resolved, max_shader_bytes.min(MAX_WGSL_SHADER_BYTES))
                {
                    Ok(text) => text,
                    Err(DocError::FileTooLarge { actual, max }) => {
                        return Err(PluginError::ShaderTooLarge { actual, max });
                    }
                    Err(DocError::PathTraversal { path }) => {
                        return Err(PluginError::PathTraversal { path });
                    }
                    Err(err) => {
                        return Err(PluginError::InvalidShader {
                            reason: err.to_string(),
                        });
                    }
                }
            }
            (None, Some(inline)) => inline.clone(),
            _ => {
                return Err(PluginError::InvalidField {
                    field: "shader_pack.shader",
                    reason: "shader entry must specify either `wgsl_file` or `wgsl_inline`",
                });
            }
        };

        let sha256 = validate_wgsl_shader_source(&wgsl_text, self.kind, max_shader_bytes)?;
        Ok((wgsl_text, sha256))
    }
}

/// Declarative WGSL Shader Pack manifest (`shaders.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderPackManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub shaders: Vec<ShaderPackEntry>,
}

impl ShaderPackManifest {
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
        validate_json_depth(bytes, limits.max_depth).map_err(|err| match err {
            DocError::NestingTooDeep { max_depth } => PluginError::NestingTooDeep { max_depth },
            other => PluginError::Doc(other),
        })?;
        let text =
            std::str::from_utf8(bytes).map_err(|source| PluginError::InvalidUtf8 { source })?;
        let manifest: Self =
            serde_json::from_str(text).map_err(|source| PluginError::MalformedJson { source })?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            schema_version,
            id,
            name,
            version,
            description,
            shaders,
        } = self;

        if *schema_version != PLUGIN_MANIFEST_SCHEMA_VERSION {
            return Err(PluginError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: PLUGIN_MANIFEST_SCHEMA_VERSION,
            });
        }
        validate_plugin_identifier(id, "shader_pack.id")?;
        validate_label(name, "shader_pack.name")?;
        validate_label(version, "shader_pack.version")?;
        if let Some(desc) = description {
            if desc.len() > MAX_SHADER_DESCRIPTION_BYTES {
                return Err(PluginError::InvalidField {
                    field: "shader_pack.description",
                    reason: "description exceeds maximum byte length",
                });
            }
            if desc.contains('\0') {
                return Err(PluginError::InvalidField {
                    field: "shader_pack.description",
                    reason: "description cannot contain NUL bytes",
                });
            }
        }
        if shaders.is_empty() {
            return Err(PluginError::InvalidField {
                field: "shader_pack.shaders",
                reason: "shader pack manifest must define at least one shader",
            });
        }
        if shaders.len() > MAX_SHADERS_PER_MANIFEST {
            return Err(PluginError::InvalidField {
                field: "shader_pack.shaders",
                reason: "shader pack manifest exceeds maximum allowed shaders",
            });
        }
        let mut seen = BTreeSet::new();
        for entry in shaders {
            entry.validate()?;
            if !seen.insert(entry.id.as_str()) {
                return Err(PluginError::InvalidField {
                    field: "shader_pack.shaders",
                    reason: "duplicate shader id within shader pack manifest",
                });
            }
        }
        Ok(())
    }
}

/// Builds pure `proto::Command`s applying a validated runtime `.wgsl` filter shader onto a static
/// Page Layer or timed Track Clip without mutating `project` directly.
pub fn build_apply_shader_filter_commands(
    entry: &ShaderPackEntry,
    wgsl_source: &str,
    sha256: &str,
    project: &Project,
    options: &ApplyShaderFilterOptions,
) -> Result<Vec<Command>, PluginError> {
    options.validate()?;
    if entry.kind != ShaderKind::Filter {
        return Err(PluginError::InvalidField {
            field: "shader_id",
            reason: "apply filter requires a shader with kind `filter`",
        });
    }
    let _ = validate_wgsl_shader_source(wgsl_source, ShaderKind::Filter, MAX_WGSL_SHADER_BYTES)?;

    let mut ext_state = read_shader_effects_ext(project)?.unwrap_or_default();
    let asset = ShaderAsset {
        id: entry.id.clone(),
        name: entry.name.clone(),
        kind: ShaderKind::Filter,
        source: ShaderSource::Inline {
            wgsl: wgsl_source.to_string(),
        },
        sha256: Some(sha256.to_string()),
        params: entry.params.clone(),
    };
    asset.validate()?;
    let _ = asset.resolve_uniform_params(&options.params)?;
    ext_state.shaders.insert(asset.id.clone(), asset);

    let binding_id = options
        .binding_id
        .clone()
        .unwrap_or_else(|| format!("filter-{}", entry.id));
    let binding = ShaderFilterBinding {
        id: binding_id,
        shader_id: entry.id.clone(),
        enabled: true,
        params: options.params.clone(),
    };

    match &options.target {
        ShaderFilterTarget::PageLayer {
            composition_id,
            page_id,
            layer_id,
        } => {
            let comp = project.compositions.get(composition_id).ok_or_else(|| {
                PluginError::Doc(DocError::MissingReference {
                    kind: "composition",
                    id: composition_id.clone(),
                })
            })?;
            let pages = match &comp.body {
                CompositionKind::Static { pages } => pages,
                CompositionKind::Timed { timeline: _ } => {
                    return Err(PluginError::InvalidField {
                        field: "apply_shader_filter.target",
                        reason: "page_layer target requires a static composition",
                    });
                }
            };
            let page = pages.iter().find(|p| p.id == *page_id).ok_or_else(|| {
                PluginError::Doc(DocError::MissingReference {
                    kind: "page",
                    id: page_id.clone(),
                })
            })?;
            if !page.layers.iter().any(|l| l.id == *layer_id) {
                return Err(PluginError::Doc(DocError::MissingReference {
                    kind: "layer",
                    id: layer_id.clone(),
                }));
            }
            let chain = ext_state
                .layer_filters
                .entry(composition_id.clone())
                .or_default()
                .entry(page_id.clone())
                .or_default()
                .entry(layer_id.clone())
                .or_default();
            upsert_filter_binding(chain, binding)?;
        }
        ShaderFilterTarget::TrackClip {
            composition_id,
            track_id,
            clip_id,
        } => {
            let comp = project.compositions.get(composition_id).ok_or_else(|| {
                PluginError::Doc(DocError::MissingReference {
                    kind: "composition",
                    id: composition_id.clone(),
                })
            })?;
            let timeline = match &comp.body {
                CompositionKind::Timed { timeline } => timeline,
                CompositionKind::Static { pages: _ } => {
                    return Err(PluginError::InvalidField {
                        field: "apply_shader_filter.target",
                        reason: "track_clip target requires a timed composition",
                    });
                }
            };
            let track = timeline
                .tracks
                .iter()
                .find(|t| t.id == *track_id)
                .ok_or_else(|| {
                    PluginError::Doc(DocError::MissingReference {
                        kind: "track",
                        id: track_id.clone(),
                    })
                })?;
            if !track.clips.iter().any(|c| c.id == *clip_id) {
                return Err(PluginError::Doc(DocError::MissingReference {
                    kind: "clip",
                    id: clip_id.clone(),
                }));
            }
            let chain = ext_state
                .clip_filters
                .entry(composition_id.clone())
                .or_default()
                .entry(track_id.clone())
                .or_default()
                .entry(clip_id.clone())
                .or_default();
            upsert_filter_binding(chain, binding)?;
        }
    }

    ext_state.validate_structure()?;
    build_set_shader_effects_command(&ext_state)
}

/// Builds pure `proto::Command`s applying a validated runtime `.wgsl` clip-to-clip transition
/// between two overlapping visual clips without mutating `project` directly.
pub fn build_apply_clip_transition_commands(
    entry: &ShaderPackEntry,
    wgsl_source: &str,
    sha256: &str,
    project: &Project,
    options: &ApplyClipTransitionOptions,
) -> Result<Vec<Command>, PluginError> {
    options.validate()?;
    if entry.kind != ShaderKind::Transition {
        return Err(PluginError::InvalidField {
            field: "shader_id",
            reason: "apply transition requires a shader with kind `transition`",
        });
    }
    let _ = validate_wgsl_shader_source(wgsl_source, ShaderKind::Transition, MAX_WGSL_SHADER_BYTES)?;

    let comp = project
        .compositions
        .get(&options.composition_id)
        .ok_or_else(|| {
            PluginError::Doc(DocError::MissingReference {
                kind: "composition",
                id: options.composition_id.clone(),
            })
        })?;
    let timeline = match &comp.body {
        CompositionKind::Timed { timeline } => timeline,
        CompositionKind::Static { pages: _ } => {
            return Err(PluginError::InvalidField {
                field: "apply_clip_transition.composition_id",
                reason: "clip transitions require a timed composition",
            });
        }
    };
    let from_track = timeline
        .tracks
        .iter()
        .find(|t| t.id == options.from_track_id)
        .ok_or_else(|| {
            PluginError::Doc(DocError::MissingReference {
                kind: "track",
                id: options.from_track_id.clone(),
            })
        })?;
    let to_track = timeline
        .tracks
        .iter()
        .find(|t| t.id == options.to_track_id)
        .ok_or_else(|| {
            PluginError::Doc(DocError::MissingReference {
                kind: "track",
                id: options.to_track_id.clone(),
            })
        })?;
    for track in [from_track, to_track] {
        match track.kind {
            TrackKind::Video | TrackKind::Overlay => {}
            TrackKind::Caption => {
                return Err(PluginError::InvalidField {
                    field: "apply_clip_transition",
                    reason: "clip transitions require video or overlay tracks",
                });
            }
        }
    }

    let from_clip = from_track
        .clips
        .iter()
        .find(|c| c.id == options.from_clip_id)
        .ok_or_else(|| {
            PluginError::Doc(DocError::MissingReference {
                kind: "clip",
                id: options.from_clip_id.clone(),
            })
        })?;
    let to_clip = to_track
        .clips
        .iter()
        .find(|c| c.id == options.to_clip_id)
        .ok_or_else(|| {
            PluginError::Doc(DocError::MissingReference {
                kind: "clip",
                id: options.to_clip_id.clone(),
            })
        })?;
    let new_overlap = ClipTransitionBinding::overlap_range(from_clip, to_clip)?;

    let mut ext_state = read_shader_effects_ext(project)?.unwrap_or_default();
    let asset = ShaderAsset {
        id: entry.id.clone(),
        name: entry.name.clone(),
        kind: ShaderKind::Transition,
        source: ShaderSource::Inline {
            wgsl: wgsl_source.to_string(),
        },
        sha256: Some(sha256.to_string()),
        params: entry.params.clone(),
    };
    asset.validate()?;
    let _ = asset.resolve_uniform_params(&options.params)?;
    ext_state.shaders.insert(asset.id.clone(), asset);

    let transition_id = options
        .transition_id
        .clone()
        .unwrap_or_else(|| format!("transition-{}-{}", options.from_clip_id, options.to_clip_id));
    let binding = ClipTransitionBinding {
        id: transition_id,
        from_track_id: options.from_track_id.clone(),
        from_clip_id: options.from_clip_id.clone(),
        to_track_id: options.to_track_id.clone(),
        to_clip_id: options.to_clip_id.clone(),
        shader_id: entry.id.clone(),
        enabled: true,
        params: options.params.clone(),
    };
    binding.validate_structure()?;

    let list = ext_state
        .transitions
        .entry(options.composition_id.clone())
        .or_default();

    // Ensure the new/updated transition does not conflict with any other active overlapping
    // transition sharing either endpoint clip.
    for existing in list.iter() {
        if existing.id == binding.id || !existing.enabled {
            continue;
        }
        let shares_endpoint = (existing.from_track_id == binding.from_track_id
            && existing.from_clip_id == binding.from_clip_id)
            || (existing.from_track_id == binding.to_track_id
                && existing.from_clip_id == binding.to_clip_id)
            || (existing.to_track_id == binding.from_track_id
                && existing.to_clip_id == binding.from_clip_id)
            || (existing.to_track_id == binding.to_track_id
                && existing.to_clip_id == binding.to_clip_id);
        if !shares_endpoint {
            continue;
        }
        let existing_from = timeline
            .tracks
            .iter()
            .find(|t| t.id == existing.from_track_id)
            .and_then(|t| t.clips.iter().find(|c| c.id == existing.from_clip_id));
        let existing_to = timeline
            .tracks
            .iter()
            .find(|t| t.id == existing.to_track_id)
            .and_then(|t| t.clips.iter().find(|c| c.id == existing.to_clip_id));
        if let (Some(ef), Some(et)) = (existing_from, existing_to)
            && let Ok(existing_overlap) = ClipTransitionBinding::overlap_range(ef, et)
            && existing_overlap.intersects(new_overlap)
        {
            return Err(PluginError::Doc(DocError::InvalidField {
                field: "ext.zonda.shader_effects.transitions",
                reason: "conflicting overlapping transitions reference the same clip",
            }));
        }
    }

    if let Some(existing) = list.iter_mut().find(|tr| tr.id == binding.id) {
        *existing = binding;
    } else {
        list.push(binding);
    }

    ext_state.validate_structure()?;
    build_set_shader_effects_command(&ext_state)
}

/// Wraps shader effect commands in an atomic validated `zonda-proto::Transaction`.
pub fn build_shader_effects_transaction(
    label: String,
    commands: Vec<Command>,
) -> Result<Transaction, PluginError> {
    Ok(Transaction::new(label, commands)?)
}

fn upsert_filter_binding(
    chain: &mut Vec<ShaderFilterBinding>,
    binding: ShaderFilterBinding,
) -> Result<(), PluginError> {
    if let Some(existing) = chain.iter_mut().find(|b| b.id == binding.id) {
        *existing = binding;
        return Ok(());
    }
    if chain.len() >= MAX_FILTERS_PER_TARGET {
        return Err(PluginError::InvalidField {
            field: "shader_filter",
            reason: "target exceeds maximum allowed chained shader filters",
        });
    }
    chain.push(binding);
    Ok(())
}

fn build_set_shader_effects_command(
    ext_state: &AppliedShaderEffectsExt,
) -> Result<Vec<Command>, PluginError> {
    let ext_json = serde_json::to_string(ext_state)
        .map_err(|source| PluginError::MalformedJson { source })?;
    let ext_value: serde_json::Value = serde_json::from_str(&ext_json)
        .map_err(|source| PluginError::MalformedJson { source })?;
    let cmd = Command::SetProjectExt {
        namespace: SHADER_EFFECTS_EXT_NAMESPACE.to_string(),
        value: Some(ext_value),
    };
    cmd.validate()?;
    Ok(vec![cmd])
}

fn validate_pack_wgsl_rel_path(rel: &str) -> Result<PathBuf, PluginError> {
    if rel.is_empty()
        || rel.len() > MAX_WGSL_FILE_NAME_BYTES
        || rel.contains('\0')
        || rel.contains('\\')
        || rel.starts_with('/')
    {
        return Err(PluginError::PathTraversal {
            path: PathBuf::from(rel),
        });
    }
    if !rel.ends_with(".wgsl") {
        return Err(PluginError::InvalidField {
            field: "shader_pack.shader.wgsl_file",
            reason: "wgsl_file must end with `.wgsl`",
        });
    }
    let path = Path::new(rel);
    let mut normal_count = 0usize;
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.trim().is_empty() || s.chars().any(char::is_control) {
                    return Err(PluginError::PathTraversal {
                        path: path.to_path_buf(),
                    });
                }
                normal_count = normal_count.saturating_add(1);
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(PluginError::PathTraversal {
                    path: path.to_path_buf(),
                });
            }
        }
    }
    if normal_count == 0 {
        return Err(PluginError::PathTraversal {
            path: path.to_path_buf(),
        });
    }
    Ok(path.to_path_buf())
}

fn resolve_pack_wgsl_path(pack_dir_canonical: &Path, rel: &str) -> Result<PathBuf, PluginError> {
    let validated = validate_pack_wgsl_rel_path(rel)?;
    let mut current = pack_dir_canonical.to_path_buf();
    for comp in validated.components() {
        let Component::Normal(seg) = comp else {
            return Err(PluginError::PathTraversal {
                path: PathBuf::from(rel),
            });
        };
        let Some(seg_str) = seg.to_str() else {
            return Err(PluginError::PathTraversal {
                path: PathBuf::from(rel),
            });
        };
        let Some(next) = verify_existing_child_within_root(&current, seg_str)? else {
            return Err(PluginError::Io {
                path: current.join(seg_str),
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "WGSL shader file not found in plugin pack",
                ),
            });
        };
        current = next;
    }
    if !current.starts_with(pack_dir_canonical) || !current.is_file() {
        return Err(PluginError::PathTraversal { path: current });
    }
    Ok(current)
}

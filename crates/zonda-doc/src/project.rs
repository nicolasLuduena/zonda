use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::audio::{AudioTrack, MAX_AUDIO_TRACKS};
use crate::bounds::{
    DEFAULT_MAX_JSON_DEPTH, ParseLimits, read_bounded_file, validate_json_depth,
    validate_json_value_depth,
};
use crate::caption::{CAPTION_STYLE_EXT_NAMESPACE, read_caption_styles_ext};
use crate::document::{Composition, CompositionKind, Deliverable, SmartMedia};
use crate::error::DocError;
use crate::media::{MissingMedia, inspect_missing_media};
use crate::paths::{
    validate_no_traversal, validate_project_name, verify_existing_child_within_root,
};
use crate::shader::{SHADER_EFFECTS_EXT_NAMESPACE, read_shader_effects_ext};
use crate::shape::{MAX_TIMED_SHAPES_PER_COMPOSITION, TimedShapeLayer};
use crate::transcript::TranscriptAsset;
use crate::variables::{
    LayerProperty, LayerVariableBinding, MAX_VARIABLE_BINDINGS, MAX_VARIABLES, Variable, VariableId,
};

/// Current `zonda.json` schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Canonical Git-friendly document filename stored at the root of a Zonda Project.
pub const PROJECT_FILE_NAME: &str = "zonda.json";

/// Gitignored machine-local internals directory stored inside a Zonda Project.
pub const INTERNALS_DIR_NAME: &str = ".zonda";

const GITIGNORE_FILE_NAME: &str = ".gitignore";
const GITIGNORE_INTERNALS_ENTRY: &str = ".zonda/";

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Core metadata, static and timed Compositions, Deliverables, Smart Media records, generic
/// Variables / Tokens, Layer bindings, and namespaced extensions persisted in `zonda.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub schema_version: u32,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub media: BTreeMap<String, SmartMedia>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub transcripts: BTreeMap<String, TranscriptAsset>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<VariableId, Variable>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variable_bindings: Vec<LayerVariableBinding>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub compositions: BTreeMap<String, Composition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub audio_tracks: BTreeMap<String, Vec<AudioTrack>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub timed_shapes: BTreeMap<String, Vec<TimedShapeLayer>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub deliverables: BTreeMap<String, Deliverable>,
    #[serde(default)]
    pub ext: BTreeMap<String, serde_json::Value>,
}

impl Project {
    /// Creates a new `Project` document with `SCHEMA_VERSION` and empty collections.
    pub fn new(title: impl Into<String>, timestamp: impl Into<String>) -> Result<Self, DocError> {
        let title = title.into();
        let ts = timestamp.into();
        let project = Self {
            schema_version: SCHEMA_VERSION,
            title,
            created_at: ts.clone(),
            updated_at: ts,
            media: BTreeMap::new(),
            transcripts: BTreeMap::new(),
            variables: BTreeMap::new(),
            variable_bindings: Vec::new(),
            compositions: BTreeMap::new(),
            audio_tracks: BTreeMap::new(),
            timed_shapes: BTreeMap::new(),
            deliverables: BTreeMap::new(),
            ext: BTreeMap::new(),
        };
        project.validate()?;
        Ok(project)
    }

    /// Returns the ordered [`AudioTrack`] slice attached to `composition_id` (empty if none).
    pub fn audio_tracks(&self, composition_id: &str) -> &[AudioTrack] {
        self.audio_tracks
            .get(composition_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Validates and appends an [`AudioTrack`] to a timed [`Composition`] without mutating the
    /// project on error.
    pub fn add_audio_track(
        &mut self,
        composition_id: impl Into<String>,
        track: AudioTrack,
    ) -> Result<(), DocError> {
        let comp_id = composition_id.into();
        let Some(comp) = self.compositions.get(&comp_id) else {
            return Err(DocError::MissingReference {
                kind: "composition",
                id: comp_id,
            });
        };
        let timeline = match &comp.body {
            CompositionKind::Timed { timeline } => timeline,
            CompositionKind::Static { pages: _ } => {
                return Err(DocError::InvalidField {
                    field: "audio_tracks",
                    reason: "audio tracks require a timed composition",
                });
            }
        };

        track.validate(&self.media, timeline.duration)?;

        let existing_audio = self.audio_tracks.get(&comp_id).map(Vec::as_slice).unwrap_or(&[]);
        if existing_audio.len() >= MAX_AUDIO_TRACKS {
            return Err(DocError::InvalidField {
                field: "audio_tracks",
                reason: "composition exceeds maximum allowed audio tracks",
            });
        }

        let mut seen_track_ids: BTreeSet<&str> = timeline
            .tracks
            .iter()
            .map(|t| t.id.as_str())
            .chain(existing_audio.iter().map(|t| t.id.as_str()))
            .collect();
        if !seen_track_ids.insert(track.id.as_str()) {
            return Err(DocError::InvalidField {
                field: "audio_tracks",
                reason: "duplicate track id within composition",
            });
        }

        let mut seen_clip_ids: BTreeSet<&str> = timeline
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(|c| c.id.as_str()))
            .chain(
                existing_audio
                    .iter()
                    .flat_map(|t| t.clips.iter().map(|c| c.id.as_str())),
            )
            .collect();
        for clip in &track.clips {
            if !seen_clip_ids.insert(clip.id.as_str()) {
                return Err(DocError::InvalidField {
                    field: "audio_tracks",
                    reason: "duplicate clip id across tracks in composition",
                });
            }
        }

        self.audio_tracks.entry(comp_id).or_default().push(track);
        Ok(())
    }

    /// Returns the ordered [`TimedShapeLayer`] slice attached to `composition_id` (empty if none).
    pub fn timed_shapes(&self, composition_id: &str) -> &[TimedShapeLayer] {
        self.timed_shapes
            .get(composition_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Validates and appends a [`TimedShapeLayer`] to a timed [`Composition`] without mutating the
    /// project on error.
    pub fn add_timed_shape(
        &mut self,
        composition_id: impl Into<String>,
        shape: TimedShapeLayer,
    ) -> Result<(), DocError> {
        let comp_id = composition_id.into();
        let Some(comp) = self.compositions.get(&comp_id) else {
            return Err(DocError::MissingReference {
                kind: "composition",
                id: comp_id,
            });
        };
        let timeline = match &comp.body {
            CompositionKind::Timed { timeline } => timeline,
            CompositionKind::Static { pages: _ } => {
                return Err(DocError::InvalidField {
                    field: "timed_shapes",
                    reason: "timed shapes require a timed composition",
                });
            }
        };

        let _ = shape.validate(timeline.duration, &self.variables)?;

        let existing = self
            .timed_shapes
            .get(&comp_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if existing.len() >= MAX_TIMED_SHAPES_PER_COMPOSITION {
            return Err(DocError::InvalidField {
                field: "timed_shapes",
                reason: "composition exceeds maximum allowed timed shape layers",
            });
        }
        if existing.iter().any(|s| s.id == shape.id) {
            return Err(DocError::InvalidField {
                field: "timed_shapes",
                reason: "duplicate timed shape id within composition",
            });
        }

        self.timed_shapes.entry(comp_id).or_default().push(shape);
        Ok(())
    }

    /// Looks up a generic [`Variable`] by its identifier string.
    pub fn variable(&self, id: &str) -> Option<&Variable> {
        self.variables.get(id)
    }

    /// Looks up the [`VariableId`] bound to a specific `(composition_id, page_id, layer_id, property)`.
    pub fn layer_binding(
        &self,
        composition_id: &str,
        page_id: &str,
        layer_id: &str,
        property: LayerProperty,
    ) -> Option<&VariableId> {
        self.variable_bindings
            .iter()
            .find(|binding| {
                binding.composition_id == composition_id
                    && binding.page_id == page_id
                    && binding.layer_id == layer_id
                    && binding.property == property
            })
            .map(|binding| &binding.variable_id)
    }

    /// Sets (when `Some`) or clears (when `None`) a [`LayerVariableBinding`] deterministically,
    /// replacing in-place when updating an existing slot and maintaining sorted order when inserting.
    /// Returns the previously bound [`VariableId`], if any.
    pub fn set_layer_binding(
        &mut self,
        composition_id: String,
        page_id: String,
        layer_id: String,
        property: LayerProperty,
        variable_id: Option<VariableId>,
    ) -> Option<VariableId> {
        if let Some(pos) = self.variable_bindings.iter().position(|binding| {
            binding.composition_id == composition_id
                && binding.page_id == page_id
                && binding.layer_id == layer_id
                && binding.property == property
        }) {
            match variable_id {
                Some(new_id) => {
                    let prev = self
                        .variable_bindings
                        .get_mut(pos)
                        .map(|binding| std::mem::replace(&mut binding.variable_id, new_id));
                    return prev;
                }
                None => {
                    let removed = self.variable_bindings.remove(pos);
                    return Some(removed.variable_id);
                }
            }
        }

        if let Some(new_id) = variable_id {
            let new_binding = LayerVariableBinding {
                composition_id,
                page_id,
                layer_id,
                property,
                variable_id: new_id,
            };
            let insert_at = self
                .variable_bindings
                .iter()
                .position(|existing| existing.target_key() > new_binding.target_key())
                .unwrap_or(self.variable_bindings.len());
            self.variable_bindings.insert(insert_at, new_binding);
        }

        None
    }

    /// Validates all fields of `Project` exhaustively.
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            schema_version,
            title,
            created_at,
            updated_at,
            media,
            transcripts,
            variables,
            variable_bindings,
            compositions,
            audio_tracks,
            timed_shapes,
            deliverables,
            ext,
        } = self;

        if *schema_version != SCHEMA_VERSION {
            return Err(DocError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: SCHEMA_VERSION,
            });
        }

        if title.trim().is_empty() {
            return Err(DocError::InvalidProjectName {
                name: title.clone(),
                reason: "project title cannot be empty or whitespace",
            });
        }

        if title.contains('\0') {
            return Err(DocError::InvalidProjectName {
                name: title.clone(),
                reason: "project title cannot contain NUL bytes",
            });
        }

        if created_at.trim().is_empty() {
            return Err(DocError::InvalidField {
                field: "created_at",
                reason: "timestamp cannot be empty",
            });
        }

        if updated_at.trim().is_empty() {
            return Err(DocError::InvalidField {
                field: "updated_at",
                reason: "timestamp cannot be empty",
            });
        }

        for (key, item) in media {
            if key != &item.id {
                return Err(DocError::InvalidField {
                    field: "media",
                    reason: "media map key must match SmartMedia.id",
                });
            }
            item.validate()?;
        }

        for (key, item) in transcripts {
            if key != &item.id {
                return Err(DocError::InvalidField {
                    field: "transcripts",
                    reason: "transcripts map key must match TranscriptAsset.id",
                });
            }
            item.validate(media)?;
        }

        if variables.len() > MAX_VARIABLES {
            return Err(DocError::InvalidField {
                field: "variables",
                reason: "project exceeds maximum allowed variable definitions",
            });
        }
        for (key, variable) in variables {
            if key != &variable.id {
                return Err(DocError::InvalidField {
                    field: "variables",
                    reason: "variables map key must match Variable.id",
                });
            }
            variable.validate()?;
        }

        for (key, comp) in compositions {
            if key != &comp.id {
                return Err(DocError::InvalidField {
                    field: "compositions",
                    reason: "compositions map key must match Composition.id",
                });
            }
            comp.validate_with_transcripts(media, transcripts)?;
        }

        for (comp_id, tracks) in audio_tracks {
            let Some(comp) = compositions.get(comp_id) else {
                return Err(DocError::MissingReference {
                    kind: "composition",
                    id: comp_id.clone(),
                });
            };
            let timeline = match &comp.body {
                CompositionKind::Timed { timeline } => timeline,
                CompositionKind::Static { pages: _ } => {
                    return Err(DocError::InvalidField {
                        field: "audio_tracks",
                        reason: "audio tracks require a timed composition",
                    });
                }
            };
            if tracks.len() > MAX_AUDIO_TRACKS {
                return Err(DocError::InvalidField {
                    field: "audio_tracks",
                    reason: "composition exceeds maximum allowed audio tracks",
                });
            }
            let mut seen_track_ids: BTreeSet<&str> =
                timeline.tracks.iter().map(|t| t.id.as_str()).collect();
            let mut seen_clip_ids: BTreeSet<&str> = timeline
                .tracks
                .iter()
                .flat_map(|t| t.clips.iter().map(|c| c.id.as_str()))
                .collect();
            for track in tracks {
                track.validate(media, timeline.duration)?;
                if !seen_track_ids.insert(track.id.as_str()) {
                    return Err(DocError::InvalidField {
                        field: "audio_tracks",
                        reason: "duplicate track id within composition",
                    });
                }
                for clip in &track.clips {
                    if !seen_clip_ids.insert(clip.id.as_str()) {
                        return Err(DocError::InvalidField {
                            field: "audio_tracks",
                            reason: "duplicate clip id across tracks in composition",
                        });
                    }
                }
            }
        }

        for (comp_id, shapes) in timed_shapes {
            let Some(comp) = compositions.get(comp_id) else {
                return Err(DocError::MissingReference {
                    kind: "composition",
                    id: comp_id.clone(),
                });
            };
            let timeline = match &comp.body {
                CompositionKind::Timed { timeline } => timeline,
                CompositionKind::Static { pages: _ } => {
                    return Err(DocError::InvalidField {
                        field: "timed_shapes",
                        reason: "timed shapes require a timed composition",
                    });
                }
            };
            if shapes.len() > MAX_TIMED_SHAPES_PER_COMPOSITION {
                return Err(DocError::InvalidField {
                    field: "timed_shapes",
                    reason: "composition exceeds maximum allowed timed shape layers",
                });
            }
            let mut seen_shape_ids = BTreeSet::new();
            for shape in shapes {
                let _ = shape.validate(timeline.duration, variables)?;
                if !seen_shape_ids.insert(shape.id.as_str()) {
                    return Err(DocError::InvalidField {
                        field: "timed_shapes",
                        reason: "duplicate timed shape id within composition",
                    });
                }
            }
        }

        if variable_bindings.len() > MAX_VARIABLE_BINDINGS {
            return Err(DocError::InvalidField {
                field: "variable_bindings",
                reason: "project exceeds maximum allowed variable bindings",
            });
        }
        let mut seen_binding_targets = BTreeSet::new();
        for binding in variable_bindings {
            binding.validate_structure()?;
            if !seen_binding_targets.insert(binding.target_key()) {
                return Err(DocError::InvalidField {
                    field: "variable_bindings",
                    reason: "duplicate variable binding for the same layer property",
                });
            }

            let Some(comp) = compositions.get(&binding.composition_id) else {
                return Err(DocError::MissingReference {
                    kind: "composition",
                    id: binding.composition_id.clone(),
                });
            };
            let pages = match &comp.body {
                CompositionKind::Static { pages } => pages,
                CompositionKind::Timed { timeline: _ } => {
                    return Err(DocError::InvalidField {
                        field: "variable_bindings",
                        reason: "layer variable bindings require a static composition",
                    });
                }
            };
            let Some(page) = pages.iter().find(|p| p.id == binding.page_id) else {
                return Err(DocError::MissingReference {
                    kind: "page",
                    id: binding.page_id.clone(),
                });
            };
            let Some(layer) = page.layers.iter().find(|l| l.id == binding.layer_id) else {
                return Err(DocError::MissingReference {
                    kind: "layer",
                    id: binding.layer_id.clone(),
                });
            };
            let Some(variable) = variables.get(&binding.variable_id) else {
                return Err(DocError::MissingReference {
                    kind: "variable",
                    id: binding.variable_id.as_str().to_string(),
                });
            };
            binding
                .property
                .validate_for_layer(layer, &variable.value, &binding.variable_id)?;
        }

        let mut seen_copy_doc_paths = BTreeSet::new();
        for (key, deliv) in deliverables {
            if key != &deliv.id {
                return Err(DocError::InvalidField {
                    field: "deliverables",
                    reason: "deliverables map key must match Deliverable.id",
                });
            }
            deliv.validate(compositions)?;
            for doc in &deliv.copy_docs {
                if !seen_copy_doc_paths.insert(doc.path.as_str()) {
                    return Err(DocError::InvalidField {
                        field: "deliverables.copy_docs",
                        reason: "duplicate copy doc path across deliverables",
                    });
                }
            }
        }

        for (key, value) in ext {
            if key.trim().is_empty() || key.contains('\0') || key.chars().any(char::is_control) {
                return Err(DocError::InvalidField {
                    field: "ext",
                    reason: "project extension key cannot be empty or contain control characters",
                });
            }
            validate_json_value_depth(value, DEFAULT_MAX_JSON_DEPTH)?;
        }
        if ext.contains_key(CAPTION_STYLE_EXT_NAMESPACE) {
            let _ = read_caption_styles_ext(self)?;
        }
        if ext.contains_key(SHADER_EFFECTS_EXT_NAMESPACE) {
            let _ = read_shader_effects_ext(self)?;
        }
        Ok(())
    }

    /// Serializes this `Project` as pretty-printed JSON with stable key ordering and a trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, DocError> {
        self.validate()?;
        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| DocError::MalformedJson { source })?;
        rendered.push('\n');
        Ok(rendered)
    }

    /// Parses a `Project` from untrusted bytes using [`ParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, DocError> {
        Self::from_json_bytes_with_limits(bytes, ParseLimits::default())
    }

    /// Parses a `Project` from untrusted bytes after enforcing pre-decode size and depth bounds.
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ParseLimits,
    ) -> Result<Self, DocError> {
        if bytes.len() > limits.max_bytes {
            return Err(DocError::FileTooLarge {
                actual: bytes.len() as u64,
                max: limits.max_bytes,
            });
        }

        validate_json_depth(bytes, limits.max_depth)?;

        let text = std::str::from_utf8(bytes).map_err(|source| DocError::InvalidUtf8 { source })?;
        let project: Self =
            serde_json::from_str(text).map_err(|source| DocError::MalformedJson { source })?;
        project.validate()?;
        Ok(project)
    }

    /// Parses a `Project` from an untrusted UTF-8 string using [`ParseLimits::default`].
    pub fn from_json_str(input: &str) -> Result<Self, DocError> {
        Self::from_json_bytes(input.as_bytes())
    }

    /// Parses a `Project` from an untrusted UTF-8 string with explicit [`ParseLimits`].
    pub fn from_json_str_with_limits(input: &str, limits: ParseLimits) -> Result<Self, DocError> {
        Self::from_json_bytes_with_limits(input.as_bytes(), limits)
    }

    /// Inspects every [`SmartMedia`] record against `project_dir` without panicking or mutating
    /// disk state, returning structured [`MissingMedia`] diagnostics for any missing or unsafe file.
    pub fn inspect_missing_media(&self, project_dir: &Path) -> Result<Vec<MissingMedia>, DocError> {
        inspect_missing_media(project_dir, self)
    }
}

/// A Project just written to disk, which is removed again on drop unless [`NewProject::keep`] is
/// called.
///
/// Removing takes away only what creating it made: folders that were there before stay, with
/// everything in them, and an existing `.gitignore` gets its content back.
#[must_use = "the Project is removed again unless it is kept"]
#[derive(Debug)]
pub struct NewProject {
    dir: PathBuf,
    project: Project,
    created: CreatedOnDisk,
}

impl NewProject {
    /// Canonical path of the Project folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Leaves the Project on disk.
    pub fn keep(mut self) -> (PathBuf, Project) {
        self.created.dirs.clear();
        self.created.files.clear();
        (self.dir, self.project)
    }
}

/// What creating a Project has changed on disk so far. Undone on drop.
#[derive(Debug, Default)]
struct CreatedOnDisk {
    /// Folders that did not exist, parents first.
    dirs: Vec<PathBuf>,
    /// Written files with their content before, `None` for a new file.
    files: Vec<(PathBuf, Option<Vec<u8>>)>,
}

impl CreatedOnDisk {
    fn create_dir_all(&mut self, dir: &Path) -> Result<(), DocError> {
        let missing: Vec<&Path> = dir
            .ancestors()
            .take_while(|path| !path.as_os_str().is_empty() && !path.exists())
            .collect();
        for path in missing.into_iter().rev() {
            match fs::create_dir(path) {
                Ok(()) => self.dirs.push(path.to_path_buf()),
                Err(_) if path.is_dir() => {}
                Err(source) => {
                    return Err(DocError::Io {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            }
        }
        Ok(())
    }
}

// TRUSTED: Drop only undoes file system changes, best effort; no verified code holds a CreatedOnDisk or
// relies on what its drop does, and tests cover what it removes and what it keeps.
impl Drop for CreatedOnDisk {
    fn drop(&mut self) {
        // Best effort: whatever made the creation fail is the error to report.
        for (path, before) in self.files.drain(..).rev() {
            let _ = match (
                before,
                path.parent(),
                path.file_name().and_then(|n| n.to_str()),
            ) {
                (Some(bytes), Some(dir), Some(name)) => replace_atomic(dir, name, &bytes).map(drop),
                _ => fs::remove_file(&path).map_err(|source| DocError::Io { path, source }),
            };
        }
        for dir in self.dirs.drain(..).rev() {
            // Fails, as it should, when someone else has put a file in it.
            let _ = fs::remove_dir(dir);
        }
    }
}

/// Initializes a new Zonda Project inside `dir` (creating `dir`, `zonda.json`, `.zonda/`, and
/// `.gitignore`). On error `dir` is as it was before.
pub fn init_project_in_dir(
    dir: &Path,
    title: &str,
    timestamp: &str,
) -> Result<(PathBuf, Project), DocError> {
    create_project_in_dir(dir, title, timestamp).map(NewProject::keep)
}

/// Like [`init_project_in_dir`], for a caller with more steps that can fail.
pub fn create_project_in_dir(
    dir: &Path,
    title: &str,
    timestamp: &str,
) -> Result<NewProject, DocError> {
    create_project(dir, title, timestamp, CreatedOnDisk::default())
}

fn create_project(
    dir: &Path,
    title: &str,
    timestamp: &str,
    mut created: CreatedOnDisk,
) -> Result<NewProject, DocError> {
    validate_no_traversal(dir)?;
    let project = Project::new(title, timestamp)?;

    if dir.exists() && !dir.is_dir() {
        return Err(DocError::NotADirectory {
            path: dir.to_path_buf(),
        });
    }
    created.create_dir_all(dir)?;
    let canonical_dir = fs::canonicalize(dir).map_err(|source| DocError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    if verify_existing_child_within_root(&canonical_dir, PROJECT_FILE_NAME)?.is_some() {
        return Err(DocError::ProjectAlreadyExists {
            path: canonical_dir,
        });
    }

    if ensure_internals_dir(&canonical_dir)? {
        created.dirs.push(canonical_dir.join(INTERNALS_DIR_NAME));
    }
    ensure_gitignore_excludes_internals(&canonical_dir, &mut created)?;
    let project_file = save_project_dir_canonical(&canonical_dir, &project)?;
    created.files.push((project_file, None));

    Ok(NewProject {
        dir: canonical_dir,
        project,
        created,
    })
}

/// Initializes a new Zonda Project named `name` strictly inside `projects_root/<name>`. On error
/// `projects_root` is as it was before.
pub fn init_project_in_root(
    projects_root: &Path,
    name: &str,
    timestamp: &str,
) -> Result<(PathBuf, Project), DocError> {
    create_project_in_root(projects_root, name, timestamp).map(NewProject::keep)
}

/// Like [`init_project_in_root`], for a caller with more steps that can fail.
pub fn create_project_in_root(
    projects_root: &Path,
    name: &str,
    timestamp: &str,
) -> Result<NewProject, DocError> {
    let valid_name = validate_project_name(name)?;
    validate_no_traversal(projects_root)?;

    let mut created = CreatedOnDisk::default();
    created.create_dir_all(projects_root)?;
    let canonical_root = fs::canonicalize(projects_root).map_err(|source| DocError::Io {
        path: projects_root.to_path_buf(),
        source,
    })?;

    // If `<projects_root>/<name>` already exists (e.g. a symlink), reject escape before touching it.
    let _ = verify_existing_child_within_root(&canonical_root, valid_name)?;

    let target_dir = canonical_root.join(valid_name);
    let new_project = create_project(&target_dir, valid_name, timestamp, created)?;
    if !new_project.dir.starts_with(&canonical_root) {
        return Err(DocError::PathTraversal { path: target_dir });
    }

    Ok(new_project)
}

/// Validates, loads, and returns `(canonical_dir, Project)` from an existing project folder
/// using [`ParseLimits::default`].
pub fn load_project_dir(dir: &Path) -> Result<(PathBuf, Project), DocError> {
    load_project_dir_with_limits(dir, ParseLimits::default())
}

/// Validates, loads, and inspects missing Smart Media for an existing project folder using
/// [`ParseLimits::default`], succeeding without panicking even when path-referenced media is missing.
pub fn load_project_dir_with_diagnostics(
    dir: &Path,
) -> Result<(PathBuf, Project, Vec<MissingMedia>), DocError> {
    load_project_dir_with_limits_and_diagnostics(dir, ParseLimits::default())
}

/// Validates, loads, and inspects missing Smart Media for an existing project folder using
/// explicit [`ParseLimits`].
pub fn load_project_dir_with_limits_and_diagnostics(
    dir: &Path,
    limits: ParseLimits,
) -> Result<(PathBuf, Project, Vec<MissingMedia>), DocError> {
    let (canonical_dir, project) = load_project_dir_with_limits(dir, limits)?;
    let missing = inspect_missing_media(&canonical_dir, &project)?;
    Ok((canonical_dir, project, missing))
}

/// Validates, loads, and returns `(canonical_dir, Project)` from an existing project folder
/// using explicit [`ParseLimits`].
pub fn load_project_dir_with_limits(
    dir: &Path,
    limits: ParseLimits,
) -> Result<(PathBuf, Project), DocError> {
    validate_no_traversal(dir)?;

    let canonical_dir = fs::canonicalize(dir).map_err(|source| DocError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    if !canonical_dir.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_dir,
        });
    }

    let Some(json_path) = verify_existing_child_within_root(&canonical_dir, PROJECT_FILE_NAME)?
    else {
        return Err(DocError::MissingProjectFile {
            path: canonical_dir.join(PROJECT_FILE_NAME),
        });
    };
    if !json_path.is_file() {
        return Err(DocError::MissingProjectFile { path: json_path });
    }

    let bytes = read_bounded_file(&json_path, limits)?;
    let project =
        Project::from_json_bytes_with_limits(&bytes, limits).map_err(|err| match err {
            DocError::ClipPastSourceEnd { .. } => DocError::UnusableProjectFile {
                path: json_path,
                source: Box::new(err),
            },
            other => other,
        })?;
    ensure_internals_dir(&canonical_dir)?;

    Ok((canonical_dir, project))
}

/// Atomically saves `project` to `<dir>/zonda.json` without mutating any fields.
pub fn save_project_dir(dir: &Path, project: &Project) -> Result<PathBuf, DocError> {
    validate_no_traversal(dir)?;
    let canonical_dir = fs::canonicalize(dir).map_err(|source| DocError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    if !canonical_dir.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_dir,
        });
    }
    save_project_dir_canonical(&canonical_dir, project)
}

fn save_project_dir_canonical(
    canonical_dir: &Path,
    project: &Project,
) -> Result<PathBuf, DocError> {
    let _ = verify_existing_child_within_root(canonical_dir, PROJECT_FILE_NAME)?;
    let json = project.to_json_pretty()?;
    write_atomic(canonical_dir, PROJECT_FILE_NAME, json.as_bytes())
}

/// Returns whether it created the directory.
fn ensure_internals_dir(canonical_dir: &Path) -> Result<bool, DocError> {
    let internals = canonical_dir.join(INTERNALS_DIR_NAME);
    let created = match fs::create_dir(&internals) {
        Ok(()) => true,
        // Also when another process that opens the same fresh clone was faster.
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(source) => {
            return Err(DocError::Io {
                path: internals,
                source,
            });
        }
    };
    match verify_existing_child_within_root(canonical_dir, INTERNALS_DIR_NAME)? {
        Some(existing) if existing.is_dir() => Ok(created),
        _ => Err(DocError::NotADirectory { path: internals }),
    }
}

fn ensure_gitignore_excludes_internals(
    canonical_dir: &Path,
    created: &mut CreatedOnDisk,
) -> Result<(), DocError> {
    let existing = verify_existing_child_within_root(canonical_dir, GITIGNORE_FILE_NAME)?;
    // `.gitignore` can be a link to a file elsewhere in the folder. Change that file, not the link.
    let target = existing
        .as_deref()
        .and_then(|path| Some((path.parent()?, path.file_name()?.to_str()?)));
    let (dir, file_name) = target.unwrap_or((canonical_dir, GITIGNORE_FILE_NAME));
    let (before, updated_content) = match &existing {
        Some(path) => {
            let raw = read_bounded_file(path, ParseLimits::default())?;
            let text =
                std::str::from_utf8(&raw).map_err(|source| DocError::InvalidUtf8 { source })?;
            if text
                .lines()
                .any(|line| matches!(line.trim(), ".zonda/" | ".zonda"))
            {
                return Ok(());
            }
            let mut content = String::from(text);
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            content.push_str(GITIGNORE_INTERNALS_ENTRY);
            content.push('\n');
            (Some(raw), content)
        }
        None => (None, format!("{GITIGNORE_INTERNALS_ENTRY}\n")),
    };

    let written = if before.is_some() {
        replace_atomic(dir, file_name, updated_content.as_bytes())?
    } else {
        write_atomic(dir, file_name, updated_content.as_bytes())?
    };
    created.files.push((written, before));
    Ok(())
}

/// Like [`write_atomic`], for a file that exists and keeps its permissions.
fn replace_atomic(dir: &Path, file_name: &str, bytes: &[u8]) -> Result<PathBuf, DocError> {
    let path = dir.join(file_name);
    let at_path = |source| DocError::Io {
        path: path.clone(),
        source,
    };
    let permissions = fs::metadata(&path).map_err(at_path)?.permissions();
    let written = write_atomic(dir, file_name, bytes)?;
    fs::set_permissions(&written, permissions).map_err(at_path)?;
    Ok(written)
}

/// Atomically writes `bytes` to `dir/<file_name>` using a unique temporary file and rename.
pub fn write_atomic(dir: &Path, file_name: &str, bytes: &[u8]) -> Result<PathBuf, DocError> {
    let pid = std::process::id();
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".{file_name}.tmp.{pid}.{seq}"));
    let target_path = dir.join(file_name);

    let write_result = (|| -> Result<(), std::io::Error> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(source) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(DocError::Io {
            path: tmp_path,
            source,
        });
    }

    if let Err(source) = fs::rename(&tmp_path, &target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DocError::Io {
            path: target_path,
            source,
        });
    }

    Ok(target_path)
}

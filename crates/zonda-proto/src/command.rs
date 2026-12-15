use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zonda_doc::{
    Deliverable, DocError, ExportFormat, Layer, LayerKind, LayerProperty, MAX_CANVAS_DIMENSION,
    MAX_TEXT_LAYER_BYTES, Project, Track, TranscriptAsset, Transform2D, Variable, VariableId,
    VariableValue, validate_bcp47_language_tag, validate_copy_doc_content, validate_copy_doc_path,
    validate_ext_map, validate_ext_namespace as doc_validate_ext_namespace, validate_identifier,
    validate_json_value_depth as doc_validate_json_value_depth, validate_label,
};

use crate::bounds::{DEFAULT_MAX_PROTO_JSON_DEPTH, ProtoParseLimits, decode_bounded_json};
use crate::error::ProtoError;

/// A single typed, validated intent describing one atomic edit operation against a Zonda document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Creates a new [`Deliverable`] referencing an existing [`zonda_doc::Composition`].
    CreateDeliverable { deliverable: Deliverable },

    /// Renames an existing [`Deliverable`].
    RenameDeliverable {
        deliverable_id: String,
        name: String,
    },

    /// Renames an existing [`zonda_doc::Page`] within a static Composition.
    RenamePage {
        composition_id: String,
        page_id: String,
        name: String,
    },

    /// Adds a new [`Layer`] to a Page (`index: None` appends on top; `Some(i)` inserts at `i`).
    AddLayer {
        composition_id: String,
        page_id: String,
        layer: Layer,
        #[serde(default)]
        index: Option<usize>,
    },

    /// Replaces the 2D affine [`Transform2D`] of an unlocked [`Layer`].
    TransformLayer {
        composition_id: String,
        page_id: String,
        layer_id: String,
        transform: Transform2D,
    },

    /// Moves an unlocked [`Layer`] to `to_index` in the Page's back-to-front layer order.
    ReorderLayer {
        composition_id: String,
        page_id: String,
        layer_id: String,
        to_index: usize,
    },

    /// Sets the visibility flag of a [`Layer`].
    SetLayerVisibility {
        composition_id: String,
        page_id: String,
        layer_id: String,
        visible: bool,
    },

    /// Sets the lock flag of a [`Layer`].
    SetLayerLock {
        composition_id: String,
        page_id: String,
        layer_id: String,
        locked: bool,
    },

    /// Atomically replaces the full [`Project`] document state (used by Time Travel Snapshot restore).
    RestoreDocument { document: Box<Project> },

    /// Resizes all pages of a static [`zonda_doc::Composition`] or the timeline canvas of a timed
    /// [`zonda_doc::Composition`] to `(width, height)`.
    ResizeComposition {
        composition_id: String,
        width: u32,
        height: u32,
    },

    /// Sets or removes a namespaced extension payload under `Project.ext[namespace]`.
    SetProjectExt {
        namespace: String,
        #[serde(default)]
        value: Option<serde_json::Value>,
    },

    /// Defines a new generic [`Variable`] / Token in `Project.variables`.
    DefineVariable { variable: Variable },

    /// Updates the typed [`VariableValue`] (and optionally namespaced `ext` metadata) of an
    /// existing [`Variable`], preserving its [`zonda_doc::VariableType`].
    SetVariable {
        variable_id: VariableId,
        value: VariableValue,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ext: Option<BTreeMap<String, serde_json::Value>>,
    },

    /// Binds (when `Some`) or unbinds (when `None`) a [`LayerProperty`] on an unlocked [`Layer`]
    /// to an existing typed [`Variable`].
    BindLayerVariable {
        composition_id: String,
        page_id: String,
        layer_id: String,
        property: LayerProperty,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variable_id: Option<VariableId>,
    },

    /// Creates or replaces a Markdown Copy Doc strictly under `<project>/docs/*.md`.
    UpsertCopyDoc { path: String, content: String },

    /// Deletes a Markdown Copy Doc strictly under `<project>/docs/*.md`.
    DeleteCopyDoc { path: String },

    /// Registers a persisted [`TranscriptAsset`] under `Project.transcripts`.
    RegisterTranscript { transcript: TranscriptAsset },

    /// Adds a validated [`Track`] (video, overlay, or caption) to a timed Composition's Timeline.
    AddTrack {
        composition_id: String,
        track: Track,
        #[serde(default)]
        index: Option<usize>,
    },
}

impl Command {
    /// Validates all static field invariants of this [`Command`] exhaustively.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::CreateDeliverable { deliverable } => validate_deliverable_static(deliverable),
            Self::RenameDeliverable {
                deliverable_id,
                name,
            } => {
                validate_identifier(deliverable_id, "command.deliverable_id")?;
                validate_label(name, "command.name")?;
                Ok(())
            }
            Self::RenamePage {
                composition_id,
                page_id,
                name,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_label(name, "command.name")?;
                Ok(())
            }
            Self::AddLayer {
                composition_id,
                page_id,
                layer,
                index,
            } => {
                let _ = index;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_layer_static(layer)?;
                Ok(())
            }
            Self::TransformLayer {
                composition_id,
                page_id,
                layer_id,
                transform,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                transform.validate()?;
                Ok(())
            }
            Self::ReorderLayer {
                composition_id,
                page_id,
                layer_id,
                to_index,
            } => {
                let _ = to_index;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                Ok(())
            }
            Self::SetLayerVisibility {
                composition_id,
                page_id,
                layer_id,
                visible,
            } => {
                let _ = visible;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                Ok(())
            }
            Self::SetLayerLock {
                composition_id,
                page_id,
                layer_id,
                locked,
            } => {
                let _ = locked;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                Ok(())
            }
            Self::RestoreDocument { document } => {
                document.validate()?;
                Ok(())
            }
            Self::ResizeComposition {
                composition_id,
                width,
                height,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_canvas_dimensions(*width, *height, "command.dimensions")?;
                Ok(())
            }
            Self::SetProjectExt { namespace, value } => {
                validate_ext_namespace(namespace, "command.namespace")?;
                if let Some(val) = value {
                    validate_json_value_depth(val, DEFAULT_MAX_PROTO_JSON_DEPTH)?;
                }
                Ok(())
            }
            Self::DefineVariable { variable } => {
                validate_variable_proto(variable)?;
                Ok(())
            }
            Self::SetVariable {
                variable_id,
                value,
                ext,
            } => {
                variable_id.validate("command.variable_id")?;
                value.validate()?;
                if let Some(map) = ext {
                    validate_ext_map_proto(map, "command.ext")?;
                }
                Ok(())
            }
            Self::BindLayerVariable {
                composition_id,
                page_id,
                layer_id,
                property,
                variable_id,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                match property {
                    LayerProperty::TextColor
                    | LayerProperty::TextFontFamily
                    | LayerProperty::TextFontSize
                    | LayerProperty::TextContent
                    | LayerProperty::Opacity => {}
                }
                if let Some(var_id) = variable_id {
                    var_id.validate("command.variable_id")?;
                }
                Ok(())
            }
            Self::UpsertCopyDoc { path, content } => {
                let normalized = validate_copy_doc_path(path)?;
                if normalized != *path {
                    return Err(ProtoError::InvalidField {
                        field: "command.path",
                        reason: "Copy Doc path must be normalized POSIX `docs/.../*.md`",
                    });
                }
                validate_copy_doc_content(content)?;
                Ok(())
            }
            Self::DeleteCopyDoc { path } => {
                let normalized = validate_copy_doc_path(path)?;
                if normalized != *path {
                    return Err(ProtoError::InvalidField {
                        field: "command.path",
                        reason: "Copy Doc path must be normalized POSIX `docs/.../*.md`",
                    });
                }
                Ok(())
            }
            Self::RegisterTranscript { transcript } => {
                transcript.validate_structure()?;
                Ok(())
            }
            Self::AddTrack {
                composition_id,
                track,
                index,
            } => {
                let _ = index;
                validate_identifier(composition_id, "command.composition_id")?;
                track.validate_structure()?;
                Ok(())
            }
        }
    }

    /// Serializes this [`Command`] as deterministic pretty-printed JSON with a trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, ProtoError> {
        self.validate()?;
        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| ProtoError::MalformedJson { source })?;
        rendered.push('\n');
        Ok(rendered)
    }

    /// Parses and validates a [`Command`] from untrusted bytes using [`ProtoParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        Self::from_json_bytes_with_limits(bytes, ProtoParseLimits::default())
    }

    /// Parses and validates a [`Command`] from untrusted bytes with explicit [`ProtoParseLimits`].
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ProtoParseLimits,
    ) -> Result<Self, ProtoError> {
        let cmd: Self = decode_bounded_json(bytes, limits)?;
        cmd.validate()?;
        Ok(cmd)
    }

    /// Parses and validates a [`Command`] from an untrusted UTF-8 JSON string.
    pub fn from_json_str(input: &str) -> Result<Self, ProtoError> {
        Self::from_json_bytes(input.as_bytes())
    }
}

/// An atomic, all-or-nothing batch of one or more [`Command`]s executed through `zonda-engine`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transaction {
    pub label: String,
    pub commands: Vec<Command>,
}

impl Transaction {
    /// Constructs and validates a multi-command [`Transaction`] against [`ProtoParseLimits::default`].
    pub fn new(label: impl Into<String>, commands: Vec<Command>) -> Result<Self, ProtoError> {
        let tx = Self {
            label: label.into(),
            commands,
        };
        tx.validate()?;
        Ok(tx)
    }

    /// Constructs and validates a single-command [`Transaction`].
    pub fn single(label: impl Into<String>, command: Command) -> Result<Self, ProtoError> {
        Self::new(label, vec![command])
    }

    /// Validates this [`Transaction`] against [`ProtoParseLimits::default`].
    pub fn validate(&self) -> Result<(), ProtoError> {
        self.validate_with_limits(ProtoParseLimits::default())
    }

    /// Validates this [`Transaction`] exhaustively against explicit [`ProtoParseLimits`].
    pub fn validate_with_limits(&self, limits: ProtoParseLimits) -> Result<(), ProtoError> {
        let Self { label, commands } = self;
        let ProtoParseLimits {
            max_bytes: _,
            max_depth: _,
            max_commands,
        } = limits;

        validate_label(label, "transaction.label")?;
        if commands.is_empty() {
            return Err(ProtoError::EmptyTransaction);
        }
        if commands.len() > max_commands {
            return Err(ProtoError::TooManyCommands {
                actual: commands.len(),
                max: max_commands,
            });
        }
        for cmd in commands {
            cmd.validate()?;
        }
        Ok(())
    }

    /// Serializes this [`Transaction`] as deterministic pretty-printed JSON with a trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, ProtoError> {
        self.validate()?;
        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| ProtoError::MalformedJson { source })?;
        rendered.push('\n');
        Ok(rendered)
    }

    /// Parses and validates a [`Transaction`] from untrusted bytes using [`ProtoParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        Self::from_json_bytes_with_limits(bytes, ProtoParseLimits::default())
    }

    /// Parses and validates a [`Transaction`] from untrusted bytes with explicit [`ProtoParseLimits`].
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ProtoParseLimits,
    ) -> Result<Self, ProtoError> {
        let tx: Self = decode_bounded_json(bytes, limits)?;
        tx.validate_with_limits(limits)?;
        Ok(tx)
    }

    /// Parses and validates a [`Transaction`] from an untrusted UTF-8 JSON string.
    pub fn from_json_str(input: &str) -> Result<Self, ProtoError> {
        Self::from_json_bytes(input.as_bytes())
    }
}

pub(crate) fn validate_canvas_dimensions(
    width: u32,
    height: u32,
    field: &'static str,
) -> Result<(), ProtoError> {
    if width == 0 || height == 0 {
        return Err(ProtoError::InvalidField {
            field,
            reason: "width and height must be greater than zero",
        });
    }
    if width > MAX_CANVAS_DIMENSION || height > MAX_CANVAS_DIMENSION {
        return Err(ProtoError::InvalidField {
            field,
            reason: "dimensions exceed maximum supported canvas size",
        });
    }
    Ok(())
}

pub(crate) fn validate_ext_namespace(
    namespace: &str,
    field: &'static str,
) -> Result<(), ProtoError> {
    doc_validate_ext_namespace(namespace, field).map_err(|err| match err {
        DocError::InvalidField { field, reason } => ProtoError::InvalidField { field, reason },
        other => ProtoError::Doc(other),
    })
}

pub(crate) fn validate_json_value_depth(
    value: &serde_json::Value,
    max_depth: usize,
) -> Result<(), ProtoError> {
    doc_validate_json_value_depth(value, max_depth).map_err(|err| match err {
        DocError::NestingTooDeep { max_depth } => ProtoError::NestingTooDeep { max_depth },
        other => ProtoError::Doc(other),
    })
}

pub(crate) fn validate_ext_map_proto(
    ext: &BTreeMap<String, serde_json::Value>,
    field: &'static str,
) -> Result<(), ProtoError> {
    validate_ext_map(ext, field, DEFAULT_MAX_PROTO_JSON_DEPTH).map_err(|err| match err {
        DocError::NestingTooDeep { max_depth } => ProtoError::NestingTooDeep { max_depth },
        DocError::InvalidField { field, reason } => ProtoError::InvalidField { field, reason },
        other => ProtoError::Doc(other),
    })
}

pub(crate) fn validate_variable_proto(variable: &Variable) -> Result<(), ProtoError> {
    variable
        .validate_with_depth(DEFAULT_MAX_PROTO_JSON_DEPTH)
        .map_err(|err| match err {
            DocError::NestingTooDeep { max_depth } => ProtoError::NestingTooDeep { max_depth },
            other => ProtoError::Doc(other),
        })
}

pub(crate) fn validate_deliverable_static(deliverable: &Deliverable) -> Result<(), ProtoError> {
    let Deliverable {
        id,
        name,
        composition_id,
        format,
        width,
        height,
    } = deliverable;

    validate_identifier(id, "deliverable.id")?;
    validate_label(name, "deliverable.name")?;
    validate_identifier(composition_id, "deliverable.composition_id")?;
    match format {
        ExportFormat::Png
        | ExportFormat::Jpg
        | ExportFormat::Webp
        | ExportFormat::Pdf
        | ExportFormat::Mp4 => {}
    }
    if *width == 0 || *height == 0 {
        return Err(ProtoError::InvalidField {
            field: "deliverable.dimensions",
            reason: "width and height must be greater than zero",
        });
    }
    if *width > MAX_CANVAS_DIMENSION || *height > MAX_CANVAS_DIMENSION {
        return Err(ProtoError::InvalidField {
            field: "deliverable.dimensions",
            reason: "dimensions exceed maximum supported canvas size",
        });
    }
    Ok(())
}

pub(crate) fn validate_layer_static(layer: &Layer) -> Result<(), ProtoError> {
    let Layer {
        id,
        name,
        visible,
        locked,
        opacity,
        transform,
        content,
    } = layer;

    let _ = (visible, locked);
    validate_identifier(id, "layer.id")?;
    validate_label(name, "layer.name")?;
    if !opacity.is_finite() || !(0.0..=1.0).contains(opacity) {
        return Err(ProtoError::InvalidField {
            field: "layer.opacity",
            reason: "opacity must be finite and within [0.0, 1.0]",
        });
    }
    transform.validate()?;
    match content {
        LayerKind::Image { media_id } => {
            validate_identifier(media_id, "layer.content.media_id")?;
        }
        LayerKind::Text {
            text,
            language,
            style,
        } => {
            if text.len() > MAX_TEXT_LAYER_BYTES {
                return Err(ProtoError::Doc(DocError::TextTooLong {
                    actual: text.len(),
                    max: MAX_TEXT_LAYER_BYTES,
                }));
            }
            if text.contains('\0') {
                return Err(ProtoError::InvalidField {
                    field: "layer.content.text",
                    reason: "text layer content cannot contain NUL bytes",
                });
            }
            validate_bcp47_language_tag(language)?;
            style.validate()?;
        }
    }
    Ok(())
}

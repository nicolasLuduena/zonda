use serde::{Deserialize, Serialize};
use zonda_doc::{
    Deliverable, DocError, ExportFormat, Layer, LayerKind, MAX_CANVAS_DIMENSION,
    MAX_TEXT_LAYER_BYTES, Project, Transform2D, validate_bcp47_language_tag, validate_identifier,
    validate_label,
};

use crate::bounds::{DEFAULT_MAX_PROTO_JSON_DEPTH, ProtoParseLimits, decode_bounded_json};
use crate::error::ProtoError;

const MAX_EXT_NAMESPACE_BYTES: usize = 256;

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
    validate_identifier(namespace, field)?;
    if namespace.len() > MAX_EXT_NAMESPACE_BYTES {
        return Err(ProtoError::InvalidField {
            field,
            reason: "extension namespace exceeds maximum length",
        });
    }
    if namespace.chars().any(char::is_whitespace) {
        return Err(ProtoError::InvalidField {
            field,
            reason: "extension namespace cannot contain whitespace",
        });
    }
    let segments: Vec<&str> = namespace.split('.').collect();
    if segments.len() < 2 || segments.iter().any(|seg| seg.is_empty()) {
        return Err(ProtoError::InvalidField {
            field,
            reason: "extension namespace must contain at least two non-empty dot-separated segments",
        });
    }
    Ok(())
}

pub(crate) fn validate_json_value_depth(
    value: &serde_json::Value,
    max_depth: usize,
) -> Result<(), ProtoError> {
    let mut stack: Vec<(&serde_json::Value, usize)> = vec![(value, 0)];
    while let Some((current, depth)) = stack.pop() {
        match current {
            serde_json::Value::Array(items) => {
                let next_depth = depth.saturating_add(1);
                if next_depth > max_depth {
                    return Err(ProtoError::NestingTooDeep { max_depth });
                }
                for item in items {
                    stack.push((item, next_depth));
                }
            }
            serde_json::Value::Object(map) => {
                let next_depth = depth.saturating_add(1);
                if next_depth > max_depth {
                    return Err(ProtoError::NestingTooDeep { max_depth });
                }
                for item in map.values() {
                    stack.push((item, next_depth));
                }
            }
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
    }
    Ok(())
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

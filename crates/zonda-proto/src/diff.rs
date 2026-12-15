use serde::{Deserialize, Serialize};
use zonda_doc::{Deliverable, Layer, Project, Transform2D, validate_identifier, validate_label};

use crate::bounds::{ProtoParseLimits, decode_bounded_json};
use crate::command::{validate_deliverable_static, validate_layer_static};
use crate::error::ProtoError;

/// Classification of the revision transition represented by a [`DocumentDiff`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Commit,
    Undo,
    Redo,
}

/// Concrete reversible document mutation emitted by `zonda-engine` inside a [`DocumentDiff`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DiffOp {
    DeliverableCreated {
        deliverable: Deliverable,
    },
    DeliverableRemoved {
        deliverable_id: String,
    },
    DeliverableRenamed {
        deliverable_id: String,
        old_name: String,
        new_name: String,
    },
    PageRenamed {
        composition_id: String,
        page_id: String,
        old_name: String,
        new_name: String,
    },
    LayerAdded {
        composition_id: String,
        page_id: String,
        index: usize,
        layer: Layer,
    },
    LayerRemoved {
        composition_id: String,
        page_id: String,
        index: usize,
        layer_id: String,
    },
    LayerTransformed {
        composition_id: String,
        page_id: String,
        layer_id: String,
        old_transform: Transform2D,
        new_transform: Transform2D,
    },
    LayerReordered {
        composition_id: String,
        page_id: String,
        layer_id: String,
        from_index: usize,
        to_index: usize,
    },
    LayerVisibilityChanged {
        composition_id: String,
        page_id: String,
        layer_id: String,
        old_visible: bool,
        new_visible: bool,
    },
    LayerLockChanged {
        composition_id: String,
        page_id: String,
        layer_id: String,
        old_locked: bool,
        new_locked: bool,
    },
    DocumentReplaced {
        previous: Box<Project>,
        next: Box<Project>,
    },
}

impl DiffOp {
    /// Validates all static field invariants of this [`DiffOp`] exhaustively.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::DeliverableCreated { deliverable } => validate_deliverable_static(deliverable),
            Self::DeliverableRemoved { deliverable_id } => {
                validate_identifier(deliverable_id, "diff.deliverable_id")?;
                Ok(())
            }
            Self::DeliverableRenamed {
                deliverable_id,
                old_name,
                new_name,
            } => {
                validate_identifier(deliverable_id, "diff.deliverable_id")?;
                validate_label(old_name, "diff.old_name")?;
                validate_label(new_name, "diff.new_name")?;
                Ok(())
            }
            Self::PageRenamed {
                composition_id,
                page_id,
                old_name,
                new_name,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_label(old_name, "diff.old_name")?;
                validate_label(new_name, "diff.new_name")?;
                Ok(())
            }
            Self::LayerAdded {
                composition_id,
                page_id,
                index,
                layer,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_layer_static(layer)?;
                Ok(())
            }
            Self::LayerRemoved {
                composition_id,
                page_id,
                index,
                layer_id,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                Ok(())
            }
            Self::LayerTransformed {
                composition_id,
                page_id,
                layer_id,
                old_transform,
                new_transform,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                old_transform.validate()?;
                new_transform.validate()?;
                Ok(())
            }
            Self::LayerReordered {
                composition_id,
                page_id,
                layer_id,
                from_index,
                to_index,
            } => {
                let _ = (from_index, to_index);
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                Ok(())
            }
            Self::LayerVisibilityChanged {
                composition_id,
                page_id,
                layer_id,
                old_visible,
                new_visible,
            } => {
                let _ = (old_visible, new_visible);
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                Ok(())
            }
            Self::LayerLockChanged {
                composition_id,
                page_id,
                layer_id,
                old_locked,
                new_locked,
            } => {
                let _ = (old_locked, new_locked);
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                Ok(())
            }
            Self::DocumentReplaced { previous, next } => {
                previous.validate()?;
                next.validate()?;
                Ok(())
            }
        }
    }
}

/// Monotonically versioned diff emitted on every committed Transaction, Undo, or Redo (ADR-0002).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentDiff {
    pub base_revision: u64,
    pub revision: u64,
    pub kind: DiffKind,
    pub label: String,
    pub ops: Vec<DiffOp>,
}

impl DocumentDiff {
    /// Validates monotonic revision advancement and all contained [`DiffOp`]s exhaustively
    /// against [`ProtoParseLimits::default`].
    pub fn validate(&self) -> Result<(), ProtoError> {
        self.validate_with_limits(ProtoParseLimits::default())
    }

    /// Validates monotonic revision advancement and all contained [`DiffOp`]s exhaustively
    /// against explicit [`ProtoParseLimits`].
    pub fn validate_with_limits(&self, limits: ProtoParseLimits) -> Result<(), ProtoError> {
        let Self {
            base_revision,
            revision,
            kind,
            label,
            ops,
        } = self;
        let ProtoParseLimits {
            max_bytes: _,
            max_depth: _,
            max_commands,
        } = limits;

        match kind {
            DiffKind::Commit | DiffKind::Undo | DiffKind::Redo => {}
        }
        let expected_rev = base_revision.checked_add(1).ok_or(ProtoError::InvalidField {
            field: "diff.revision",
            reason: "base_revision overflowed u64",
        })?;
        if *revision != expected_rev {
            return Err(ProtoError::InvalidField {
                field: "diff.revision",
                reason: "revision must equal base_revision + 1",
            });
        }
        validate_label(label, "diff.label")?;
        if ops.is_empty() {
            return Err(ProtoError::InvalidField {
                field: "diff.ops",
                reason: "diff must contain at least one operation",
            });
        }
        if ops.len() > max_commands {
            return Err(ProtoError::TooManyCommands {
                actual: ops.len(),
                max: max_commands,
            });
        }
        for op in ops {
            op.validate()?;
        }
        Ok(())
    }

    /// Serializes this [`DocumentDiff`] as deterministic pretty-printed JSON with a trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, ProtoError> {
        self.validate()?;
        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| ProtoError::MalformedJson { source })?;
        rendered.push('\n');
        Ok(rendered)
    }

    /// Parses and validates a [`DocumentDiff`] from untrusted bytes using [`ProtoParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        Self::from_json_bytes_with_limits(bytes, ProtoParseLimits::default())
    }

    /// Parses and validates a [`DocumentDiff`] from untrusted bytes with explicit [`ProtoParseLimits`].
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ProtoParseLimits,
    ) -> Result<Self, ProtoError> {
        let diff: Self = decode_bounded_json(bytes, limits)?;
        diff.validate_with_limits(limits)?;
        Ok(diff)
    }

    /// Parses and validates a [`DocumentDiff`] from an untrusted UTF-8 JSON string.
    pub fn from_json_str(input: &str) -> Result<Self, ProtoError> {
        Self::from_json_bytes(input.as_bytes())
    }
}

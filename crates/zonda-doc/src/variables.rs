use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::bounds::{DEFAULT_MAX_JSON_DEPTH, validate_json_value_depth};
use crate::document::{
    ColorRgba, Layer, LayerKind, MAX_FONT_FAMILY_BYTES, MAX_FONT_SIZE, MAX_TEXT_LAYER_BYTES,
    MIN_FONT_SIZE, validate_identifier, validate_label,
};
use crate::error::DocError;

/// Maximum number of generic [`Variable`] definitions accepted in a single [`crate::Project`].
pub const MAX_VARIABLES: usize = 4_096;

/// Maximum number of [`LayerVariableBinding`] entries accepted in a single [`crate::Project`].
pub const MAX_VARIABLE_BINDINGS: usize = 16_384;

/// Maximum UTF-8 byte length accepted for a [`VariableId`].
pub const MAX_VARIABLE_ID_BYTES: usize = 256;

/// Maximum UTF-8 byte length accepted for a [`VariableValue::String`] payload.
pub const MAX_VARIABLE_STRING_BYTES: usize = MAX_TEXT_LAYER_BYTES;

/// Maximum UTF-8 byte length accepted for a namespaced `ext` metadata key.
pub const MAX_EXT_NAMESPACE_BYTES: usize = 256;

/// Maximum number of namespaced `ext` entries accepted on a single [`Variable`].
pub const MAX_EXT_ENTRIES: usize = 256;

/// Validates a namespaced extension key (`>= 2` non-empty dot-separated segments, bounded length,
/// no whitespace, NUL, control characters, or path separators).
pub fn validate_ext_namespace(namespace: &str, field: &'static str) -> Result<(), DocError> {
    validate_identifier(namespace, field)?;
    if namespace.len() > MAX_EXT_NAMESPACE_BYTES {
        return Err(DocError::InvalidField {
            field,
            reason: "extension namespace exceeds maximum length",
        });
    }
    if namespace.chars().any(char::is_whitespace) {
        return Err(DocError::InvalidField {
            field,
            reason: "extension namespace cannot contain whitespace",
        });
    }
    let segments: Vec<&str> = namespace.split('.').collect();
    if segments.len() < 2 || segments.iter().any(|seg| seg.is_empty()) {
        return Err(DocError::InvalidField {
            field,
            reason: "extension namespace must contain at least two non-empty dot-separated segments",
        });
    }
    Ok(())
}

/// Validates a map of namespaced extension payloads (`ext`), enforcing bounded entry count,
/// valid dot-separated namespaces, and bounded JSON nesting depth.
pub fn validate_ext_map(
    ext: &BTreeMap<String, serde_json::Value>,
    field: &'static str,
    max_depth: usize,
) -> Result<(), DocError> {
    if ext.len() > MAX_EXT_ENTRIES {
        return Err(DocError::InvalidField {
            field,
            reason: "extension metadata map exceeds maximum allowed entry count",
        });
    }
    for (namespace, value) in ext {
        validate_ext_namespace(namespace, field)?;
        validate_json_value_depth(value, max_depth)?;
    }
    Ok(())
}

/// Validated generic identifier for a [`Variable`] / Token (for example `"color.accent"`,
/// `"font.heading"`, or `"spacing.md"`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VariableId(String);

impl VariableId {
    /// Constructs and validates a [`VariableId`].
    pub fn new(id: impl Into<String>) -> Result<Self, DocError> {
        let candidate = Self(id.into());
        candidate.validate("variable.id")?;
        Ok(candidate)
    }

    /// Returns the underlying identifier string slice.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Validates identifier syntax, character restrictions, and byte length bounds.
    pub fn validate(&self, field: &'static str) -> Result<(), DocError> {
        validate_identifier(&self.0, field)?;
        if self.0.len() > MAX_VARIABLE_ID_BYTES {
            return Err(DocError::InvalidField {
                field,
                reason: "variable identifier exceeds maximum length",
            });
        }
        if self.0.chars().any(char::is_whitespace) {
            return Err(DocError::InvalidField {
                field,
                reason: "variable identifier cannot contain whitespace",
            });
        }
        Ok(())
    }
}

impl fmt::Display for VariableId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AsRef<str> for VariableId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for VariableId {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

// TRUSTED: delegates string comparison to `VariableId::as_str` with no security boundary logic; existing variable tests cover equality.
impl PartialEq<str> for VariableId {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

// TRUSTED: delegates string comparison to `VariableId::as_str` with no security boundary logic; existing variable tests cover equality.
impl PartialEq<&str> for VariableId {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

// TRUSTED: delegates string comparison to `VariableId::as_str` with no security boundary logic; existing variable tests cover equality.
impl PartialEq<String> for VariableId {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}

/// Discriminant classifying the typed payload of a generic [`Variable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VariableType {
    Color,
    String,
    Scalar,
    Font,
}

impl fmt::Display for VariableType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Color => f.write_str("color"),
            Self::String => f.write_str("string"),
            Self::Scalar => f.write_str("scalar"),
            Self::Font => f.write_str("font"),
        }
    }
}

/// Typed value payload stored inside a generic [`Variable`] / Token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum VariableValue {
    Color(ColorRgba),
    String(String),
    Scalar(f32),
    Font(String),
}

impl VariableValue {
    /// Returns the [`VariableType`] corresponding to this value variant.
    pub fn value_type(&self) -> VariableType {
        match self {
            Self::Color(_) => VariableType::Color,
            Self::String(_) => VariableType::String,
            Self::Scalar(_) => VariableType::Scalar,
            Self::Font(_) => VariableType::Font,
        }
    }

    /// Validates all domain invariants and resource bounds of this [`VariableValue`] exhaustively.
    pub fn validate(&self) -> Result<(), DocError> {
        match self {
            Self::Color(color) => color.validate(),
            Self::String(text) => {
                if text.len() > MAX_VARIABLE_STRING_BYTES {
                    return Err(DocError::VariableStringTooLong {
                        actual: text.len(),
                        max: MAX_VARIABLE_STRING_BYTES,
                    });
                }
                if text.contains('\0') {
                    return Err(DocError::InvalidField {
                        field: "variable.value",
                        reason: "string variable value cannot contain NUL bytes",
                    });
                }
                Ok(())
            }
            Self::Scalar(value) => {
                if !value.is_finite() {
                    return Err(DocError::InvalidField {
                        field: "variable.value",
                        reason: "scalar variable value must be finite",
                    });
                }
                Ok(())
            }
            Self::Font(family) => {
                if family.trim().is_empty() {
                    return Err(DocError::InvalidField {
                        field: "variable.value",
                        reason: "font variable family cannot be empty or whitespace",
                    });
                }
                if family.len() > MAX_FONT_FAMILY_BYTES {
                    return Err(DocError::InvalidField {
                        field: "variable.value",
                        reason: "font variable family exceeds maximum length",
                    });
                }
                if family.contains('\0') || family.chars().any(char::is_control) {
                    return Err(DocError::InvalidField {
                        field: "variable.value",
                        reason: "font variable family cannot contain NUL or control characters",
                    });
                }
                Ok(())
            }
        }
    }
}

/// Generic reusable Variable / Token stored in `Project.variables`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variable {
    pub id: VariableId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub value: VariableValue,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ext: BTreeMap<String, serde_json::Value>,
}

impl Variable {
    /// Returns the [`VariableType`] of this variable's value.
    pub fn value_type(&self) -> VariableType {
        self.value.value_type()
    }

    /// Validates all fields of this [`Variable`] exhaustively using [`DEFAULT_MAX_JSON_DEPTH`].
    pub fn validate(&self) -> Result<(), DocError> {
        self.validate_with_depth(DEFAULT_MAX_JSON_DEPTH)
    }

    /// Validates all fields of this [`Variable`] exhaustively with an explicit `ext` JSON depth cap.
    pub fn validate_with_depth(&self, max_depth: usize) -> Result<(), DocError> {
        let Self {
            id,
            name,
            value,
            ext,
        } = self;

        id.validate("variable.id")?;
        if let Some(display_name) = name {
            validate_label(display_name, "variable.name")?;
        }
        value.validate()?;
        validate_ext_map(ext, "variable.ext", max_depth)?;
        Ok(())
    }
}

/// Addressable bindable property on a [`Layer`] that can resolve its value from a [`Variable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerProperty {
    /// Text fill color (`LayerKind::Text`, requires [`VariableType::Color`]).
    TextColor,
    /// Text font family (`LayerKind::Text`, requires [`VariableType::Font`]).
    TextFontFamily,
    /// Text font size in canvas pixels (`LayerKind::Text`, requires [`VariableType::Scalar`]).
    TextFontSize,
    /// Text UTF-8 string content (`LayerKind::Text`, requires [`VariableType::String`]).
    TextContent,
    /// Layer opacity in `[0.0, 1.0]` (any [`LayerKind`], requires [`VariableType::Scalar`]).
    Opacity,
    /// Shape fill color (`LayerKind::Shape`, requires [`VariableType::Color`]).
    ShapeFillColor,
    /// Shape stroke color (`LayerKind::Shape`, requires [`VariableType::Color`]).
    ShapeStrokeColor,
}

impl LayerProperty {
    /// Returns the [`VariableType`] required when binding a [`Variable`] to this property.
    pub fn expected_type(self) -> VariableType {
        match self {
            Self::TextColor => VariableType::Color,
            Self::TextFontFamily => VariableType::Font,
            Self::TextFontSize => VariableType::Scalar,
            Self::TextContent => VariableType::String,
            Self::Opacity => VariableType::Scalar,
            Self::ShapeFillColor => VariableType::Color,
            Self::ShapeStrokeColor => VariableType::Color,
        }
    }

    /// Validates that `layer` supports `self` (independent of any bound value).
    pub fn validate_target_layer(self, layer: &Layer) -> Result<(), DocError> {
        match (self, &layer.content) {
            (
                Self::TextColor | Self::TextFontFamily | Self::TextFontSize | Self::TextContent,
                LayerKind::Text {
                    text: _,
                    language: _,
                    style: _,
                },
            ) => Ok(()),
            (
                Self::TextColor | Self::TextFontFamily | Self::TextFontSize | Self::TextContent,
                LayerKind::Image { media_id: _ } | LayerKind::Shape(_),
            ) => Err(DocError::UnsupportedBindingTarget {
                layer_id: layer.id.clone(),
                property: self,
                reason: "text property binding requires a text layer",
            }),
            (Self::ShapeFillColor | Self::ShapeStrokeColor, LayerKind::Shape(_)) => Ok(()),
            (
                Self::ShapeFillColor | Self::ShapeStrokeColor,
                LayerKind::Image { media_id: _ }
                | LayerKind::Text {
                    text: _,
                    language: _,
                    style: _,
                },
            ) => Err(DocError::UnsupportedBindingTarget {
                layer_id: layer.id.clone(),
                property: self,
                reason: "shape color property binding requires a shape layer",
            }),
            (
                Self::Opacity,
                LayerKind::Image { media_id: _ }
                | LayerKind::Text {
                    text: _,
                    language: _,
                    style: _,
                }
                | LayerKind::Shape(_),
            ) => Ok(()),
        }
    }

    /// Validates that `layer` supports `self` and that `value` matches both `expected_type()`
    /// and property-specific domain constraints.
    pub fn validate_for_layer(
        self,
        layer: &Layer,
        value: &VariableValue,
        variable_id: &VariableId,
    ) -> Result<(), DocError> {
        let expected = self.expected_type();
        let actual = value.value_type();
        if actual != expected {
            return Err(DocError::VariableTypeMismatch {
                variable_id: variable_id.as_str().to_string(),
                expected,
                actual,
            });
        }

        value.validate()?;
        self.validate_target_layer(layer)?;

        match self {
            Self::TextColor | Self::ShapeFillColor | Self::ShapeStrokeColor => match value {
                VariableValue::Color(color) => color.validate(),
                VariableValue::String(_) | VariableValue::Scalar(_) | VariableValue::Font(_) => {
                    Err(DocError::VariableTypeMismatch {
                        variable_id: variable_id.as_str().to_string(),
                        expected,
                        actual,
                    })
                }
            },
            Self::TextFontFamily => match value {
                VariableValue::Font(_) => Ok(()),
                VariableValue::Color(_) | VariableValue::String(_) | VariableValue::Scalar(_) => {
                    Err(DocError::VariableTypeMismatch {
                        variable_id: variable_id.as_str().to_string(),
                        expected,
                        actual,
                    })
                }
            },
            Self::TextFontSize => match value {
                VariableValue::Scalar(size) => {
                    if !size.is_finite() || *size < MIN_FONT_SIZE || *size > MAX_FONT_SIZE {
                        return Err(DocError::InvalidField {
                            field: "layer.content.style.font_size",
                            reason: "bound font size variable must be finite and within [1.0, 1024.0]",
                        });
                    }
                    Ok(())
                }
                VariableValue::Color(_) | VariableValue::String(_) | VariableValue::Font(_) => {
                    Err(DocError::VariableTypeMismatch {
                        variable_id: variable_id.as_str().to_string(),
                        expected,
                        actual,
                    })
                }
            },
            Self::TextContent => match value {
                VariableValue::String(text) => {
                    if text.len() > MAX_TEXT_LAYER_BYTES {
                        return Err(DocError::TextTooLong {
                            actual: text.len(),
                            max: MAX_TEXT_LAYER_BYTES,
                        });
                    }
                    if text.contains('\0') {
                        return Err(DocError::InvalidField {
                            field: "layer.content.text",
                            reason: "bound text content variable cannot contain NUL bytes",
                        });
                    }
                    Ok(())
                }
                VariableValue::Color(_) | VariableValue::Scalar(_) | VariableValue::Font(_) => {
                    Err(DocError::VariableTypeMismatch {
                        variable_id: variable_id.as_str().to_string(),
                        expected,
                        actual,
                    })
                }
            },
            Self::Opacity => match value {
                VariableValue::Scalar(opacity) => {
                    if !opacity.is_finite() || !(0.0..=1.0).contains(opacity) {
                        return Err(DocError::InvalidField {
                            field: "layer.opacity",
                            reason: "bound opacity variable must be finite and within [0.0, 1.0]",
                        });
                    }
                    Ok(())
                }
                VariableValue::Color(_) | VariableValue::String(_) | VariableValue::Font(_) => {
                    Err(DocError::VariableTypeMismatch {
                        variable_id: variable_id.as_str().to_string(),
                        expected,
                        actual,
                    })
                }
            },
        }
    }
}

impl fmt::Display for LayerProperty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TextColor => f.write_str("text_color"),
            Self::TextFontFamily => f.write_str("text_font_family"),
            Self::TextFontSize => f.write_str("text_font_size"),
            Self::TextContent => f.write_str("text_content"),
            Self::Opacity => f.write_str("opacity"),
            Self::ShapeFillColor => f.write_str("shape_fill_color"),
            Self::ShapeStrokeColor => f.write_str("shape_stroke_color"),
        }
    }
}

/// Binding linking a specific [`LayerProperty`] on an addressed [`Layer`] to a [`VariableId`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerVariableBinding {
    pub composition_id: String,
    pub page_id: String,
    pub layer_id: String,
    pub property: LayerProperty,
    pub variable_id: VariableId,
}

impl LayerVariableBinding {
    /// Returns the canonical target address tuple identifying this binding slot.
    pub fn target_key(&self) -> (&str, &str, &str, LayerProperty) {
        (
            self.composition_id.as_str(),
            self.page_id.as_str(),
            self.layer_id.as_str(),
            self.property,
        )
    }

    /// Validates all structural identifier invariants of this [`LayerVariableBinding`] exhaustively.
    pub fn validate_structure(&self) -> Result<(), DocError> {
        let Self {
            composition_id,
            page_id,
            layer_id,
            property,
            variable_id,
        } = self;

        validate_identifier(composition_id, "binding.composition_id")?;
        validate_identifier(page_id, "binding.page_id")?;
        validate_identifier(layer_id, "binding.layer_id")?;
        match property {
            LayerProperty::TextColor
            | LayerProperty::TextFontFamily
            | LayerProperty::TextFontSize
            | LayerProperty::TextContent
            | LayerProperty::Opacity
            | LayerProperty::ShapeFillColor
            | LayerProperty::ShapeStrokeColor => {}
        }
        variable_id.validate("binding.variable_id")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_value_json_roundtrip_covers_all_four_variants() {
        let cases = [
            VariableValue::Color(ColorRgba::from_u8(12, 34, 56, 255)),
            VariableValue::String("Generic copy value".to_string()),
            VariableValue::Scalar(42.5),
            VariableValue::Font("Liberation Sans".to_string()),
        ];

        for value in cases {
            value.validate().expect("valid variable value");
            let json = serde_json::to_string(&value).expect("serialize");
            let decoded: VariableValue = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(decoded, value);
        }
    }

    #[test]
    fn variable_ext_map_rejects_excessive_entries_and_deep_nesting() {
        let mut too_many = BTreeMap::new();
        for idx in 0..=MAX_EXT_ENTRIES {
            too_many.insert(format!("org.example.k{idx}"), serde_json::json!(idx));
        }
        assert!(validate_ext_map(&too_many, "variable.ext", DEFAULT_MAX_JSON_DEPTH).is_err());

        let mut deep = serde_json::json!(1);
        for _ in 0..=8 {
            deep = serde_json::json!({ "nested": deep });
        }
        let mut ext = BTreeMap::new();
        ext.insert("org.example.deep".to_string(), deep);
        assert!(matches!(
            validate_ext_map(&ext, "variable.ext", 4),
            Err(DocError::NestingTooDeep { max_depth: 4 })
        ));
    }
}

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zonda_time::{Ticks, TimeRange};

use crate::document::{
    ColorRgba, MAX_CANVAS_DIMENSION, Transform2D, validate_identifier, validate_label,
};
use crate::error::DocError;
use crate::variables::{Variable, VariableId, VariableType, VariableValue};

/// Maximum number of color stops permitted in a [`ShapeFill::LinearGradient`].
pub const MAX_GRADIENT_STOPS: usize = 16;

/// Maximum finite shape dimension or line offset component accepted in canvas pixels.
pub const MAX_SHAPE_DIMENSION: f32 = MAX_CANVAS_DIMENSION as f32;

/// Maximum stroke width in canvas pixels accepted for a [`ShapeStroke`].
pub const MAX_SHAPE_STROKE_WIDTH: f32 = 1_024.0;

/// Maximum number of [`TimedShapeLayer`] overlays permitted per timed [`crate::Composition`].
pub const MAX_TIMED_SHAPES_PER_COMPOSITION: usize = 256;

/// Flat parametric geometric primitive carried by a [`ShapeLayer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "primitive", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShapeGeometry {
    /// Axis-aligned rectangle centered at the layer's local origin with optional corner rounding.
    Rect {
        width: f32,
        height: f32,
        #[serde(default)]
        corner_radius: f32,
    },
    /// Axis-aligned ellipse centered at the layer's local origin.
    Ellipse { width: f32, height: f32 },
    /// Line segment centered at the layer's local origin spanning `(-x2/2, -y2/2)` to `(+x2/2, +y2/2)`.
    Line { x2: f32, y2: f32 },
}

impl ShapeGeometry {
    /// Validates finite, positive, and canvas-bounded geometric dimensions exhaustively.
    pub fn validate(&self) -> Result<(), DocError> {
        match self {
            Self::Rect {
                width,
                height,
                corner_radius,
            } => {
                let (width, height, corner_radius) = (*width, *height, *corner_radius);
                if !width.is_finite() || width <= 0.0 || width > MAX_SHAPE_DIMENSION {
                    return Err(DocError::InvalidField {
                        field: "shape.geometry.width",
                        reason: "rect width must be finite, strictly positive, and within MAX_SHAPE_DIMENSION",
                    });
                }
                if !height.is_finite() || height <= 0.0 || height > MAX_SHAPE_DIMENSION {
                    return Err(DocError::InvalidField {
                        field: "shape.geometry.height",
                        reason: "rect height must be finite, strictly positive, and within MAX_SHAPE_DIMENSION",
                    });
                }
                let max_radius = 0.5 * width.min(height);
                if !corner_radius.is_finite()
                    || corner_radius < 0.0
                    || corner_radius > max_radius
                {
                    return Err(DocError::InvalidField {
                        field: "shape.geometry.corner_radius",
                        reason: "rect corner_radius must be finite and within [0.0, 0.5 * min(width, height)]",
                    });
                }
                Ok(())
            }
            Self::Ellipse { width, height } => {
                let (width, height) = (*width, *height);
                if !width.is_finite() || width <= 0.0 || width > MAX_SHAPE_DIMENSION {
                    return Err(DocError::InvalidField {
                        field: "shape.geometry.width",
                        reason: "ellipse width must be finite, strictly positive, and within MAX_SHAPE_DIMENSION",
                    });
                }
                if !height.is_finite() || height <= 0.0 || height > MAX_SHAPE_DIMENSION {
                    return Err(DocError::InvalidField {
                        field: "shape.geometry.height",
                        reason: "ellipse height must be finite, strictly positive, and within MAX_SHAPE_DIMENSION",
                    });
                }
                Ok(())
            }
            Self::Line { x2, y2 } => {
                let (x2, y2) = (*x2, *y2);
                if !x2.is_finite() || x2.abs() > MAX_SHAPE_DIMENSION {
                    return Err(DocError::InvalidField {
                        field: "shape.geometry.x2",
                        reason: "line x2 must be finite and within [-MAX_SHAPE_DIMENSION, MAX_SHAPE_DIMENSION]",
                    });
                }
                if !y2.is_finite() || y2.abs() > MAX_SHAPE_DIMENSION {
                    return Err(DocError::InvalidField {
                        field: "shape.geometry.y2",
                        reason: "line y2 must be finite and within [-MAX_SHAPE_DIMENSION, MAX_SHAPE_DIMENSION]",
                    });
                }
                let len = x2.hypot(y2);
                if !len.is_finite() || len <= 0.0 {
                    return Err(DocError::InvalidField {
                        field: "shape.geometry",
                        reason: "line segment must have strictly positive length",
                    });
                }
                Ok(())
            }
        }
    }
}

/// One color stop inside a [`ShapeFill::LinearGradient`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GradientStop {
    /// Normalized stop position along the gradient axis in `[0.0, 1.0]`.
    pub offset: f32,
    /// Straight sRGB RGBA color at this stop.
    pub color: ColorRgba,
}

impl GradientStop {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self { offset, color } = *self;
        if !offset.is_finite() || !(0.0..=1.0).contains(&offset) {
            return Err(DocError::InvalidField {
                field: "shape.fill.stops.offset",
                reason: "gradient stop offset must be finite and within [0.0, 1.0]",
            });
        }
        color.validate()?;
        Ok(())
    }
}

/// Interior fill specification for a [`ShapeLayer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShapeFill {
    /// Transparent interior (no fill rendered).
    None,
    /// Uniform solid straight sRGB RGBA color.
    Solid(ColorRgba),
    /// Linear gradient oriented by `angle_deg` (`0°` left-to-right `+x`, `90°` top-to-bottom `+y`).
    LinearGradient {
        angle_deg: f32,
        stops: Vec<GradientStop>,
    },
}

impl ShapeFill {
    pub fn validate(&self) -> Result<(), DocError> {
        match self {
            Self::None => Ok(()),
            Self::Solid(color) => color.validate(),
            Self::LinearGradient { angle_deg, stops } => {
                if !angle_deg.is_finite() {
                    return Err(DocError::InvalidField {
                        field: "shape.fill.angle_deg",
                        reason: "linear gradient angle_deg must be finite",
                    });
                }
                if stops.len() < 2 || stops.len() > MAX_GRADIENT_STOPS {
                    return Err(DocError::InvalidField {
                        field: "shape.fill.stops",
                        reason: "linear gradient must contain between 2 and MAX_GRADIENT_STOPS stops",
                    });
                }
                let mut prev_offset: Option<f32> = None;
                for stop in stops {
                    stop.validate()?;
                    if let Some(prev) = prev_offset
                        && stop.offset < prev
                    {
                        return Err(DocError::InvalidField {
                            field: "shape.fill.stops",
                            reason: "linear gradient stop offsets must be sorted in ascending order",
                        });
                    }
                    prev_offset = Some(stop.offset);
                }
                Ok(())
            }
        }
    }
}

/// Outline stroke specification for a [`ShapeLayer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeStroke {
    /// Straight sRGB RGBA stroke color.
    pub color: ColorRgba,
    /// Stroke width in shape-local canvas pixels (`(0.0, MAX_SHAPE_STROKE_WIDTH]`).
    pub width: f32,
}

impl ShapeStroke {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self { color, width } = self;
        let width = *width;
        color.validate()?;
        if !width.is_finite() || width <= 0.0 || width > MAX_SHAPE_STROKE_WIDTH {
            return Err(DocError::InvalidField {
                field: "shape.stroke.width",
                reason: "stroke width must be finite, strictly positive, and within MAX_SHAPE_STROKE_WIDTH",
            });
        }
        Ok(())
    }
}

/// Flat geometric Shape payload carried by [`crate::LayerKind::Shape`] and [`TimedShapeLayer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeLayer {
    pub geometry: ShapeGeometry,
    pub fill: ShapeFill,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<ShapeStroke>,
}

impl ShapeLayer {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            geometry,
            fill,
            stroke,
        } = self;
        geometry.validate()?;
        fill.validate()?;
        if let Some(s) = stroke {
            s.validate()?;
        }
        Ok(())
    }

    /// `[width, height]` that the Shape paints around its center, before the layer transform.
    ///
    /// The stroke is centered on the outline, so it adds half its width on every side. A fully
    /// transparent stroke adds nothing.
    pub fn painted_size(&self) -> [f32; 2] {
        let painted_stroke = self.stroke.as_ref().filter(|s| s.color.a > 0.0);
        let stroke_width = painted_stroke.map_or(0.0, |s| s.width);
        let (width, height) = match &self.geometry {
            ShapeGeometry::Rect {
                width,
                height,
                corner_radius: _,
            }
            | ShapeGeometry::Ellipse { width, height } => (*width, *height),
            ShapeGeometry::Line { x2, y2 } => (x2.abs(), y2.abs()),
        };
        [width + stroke_width, height + stroke_width]
    }
}

/// A flat geometric Shape overlay placed on a timed [`crate::Composition`] over an exact
/// `zonda-time` half-open interval `[timeline_in, timeline_in + duration)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimedShapeLayer {
    pub id: String,
    pub name: String,
    pub timeline_in: Ticks,
    pub duration: Ticks,
    pub visible: bool,
    #[serde(default)]
    pub locked: bool,
    pub opacity: f32,
    pub transform: Transform2D,
    pub shape: ShapeLayer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill_variable: Option<VariableId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke_variable: Option<VariableId>,
}

impl TimedShapeLayer {
    /// Returns the half-open Timeline interval `[timeline_in, timeline_in + duration)`.
    pub fn timeline_range(&self) -> Result<TimeRange, DocError> {
        Ok(TimeRange::from_start_duration(
            self.timeline_in,
            self.duration,
        )?)
    }

    /// Validates all structural fields without requiring a parent Timeline or Project.
    pub fn validate_structure(&self) -> Result<TimeRange, DocError> {
        let Self {
            id,
            name,
            timeline_in,
            duration,
            visible,
            locked,
            opacity,
            transform,
            shape,
            fill_variable,
            stroke_variable,
        } = self;

        let _ = (visible, locked);
        validate_identifier(id, "timed_shape.id")?;
        validate_label(name, "timed_shape.name")?;

        if *timeline_in < Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "timed_shape.timeline_in",
                reason: "timed shape timeline_in cannot be negative",
            });
        }
        if *duration <= Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "timed_shape.duration",
                reason: "timed shape duration must be strictly positive",
            });
        }
        if !opacity.is_finite() || !(0.0..=1.0).contains(opacity) {
            return Err(DocError::InvalidField {
                field: "timed_shape.opacity",
                reason: "timed shape opacity must be finite and within [0.0, 1.0]",
            });
        }
        transform.validate()?;
        shape.validate()?;
        if let Some(var_id) = fill_variable {
            var_id.validate("timed_shape.fill_variable")?;
        }
        if let Some(var_id) = stroke_variable {
            var_id.validate("timed_shape.stroke_variable")?;
        }
        self.timeline_range()
    }

    /// Validates structural bounds, Timeline span fit, and referenced Color Variables.
    pub fn validate(
        &self,
        timeline_duration: Ticks,
        variables: &BTreeMap<VariableId, Variable>,
    ) -> Result<TimeRange, DocError> {
        let range = self.validate_structure()?;
        if range.end > timeline_duration {
            return Err(DocError::InvalidField {
                field: "timed_shape.duration",
                reason: "timed shape interval exceeds timeline duration",
            });
        }
        for var_id in [&self.fill_variable, &self.stroke_variable]
            .into_iter()
            .flatten()
        {
            let Some(variable) = variables.get(var_id) else {
                return Err(DocError::MissingReference {
                    kind: "variable",
                    id: var_id.as_str().to_string(),
                });
            };
            match &variable.value {
                VariableValue::Color(c) => c.validate()?,
                other => {
                    return Err(DocError::VariableTypeMismatch {
                        variable_id: var_id.as_str().to_string(),
                        expected: VariableType::Color,
                        actual: other.value_type(),
                    });
                }
            }
        }
        Ok(range)
    }
}

/// Pure evaluated geometric Shape draw call emitted by [`crate::eval`] for static Pages and timed
/// Compositions with all Variable color bindings resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedShapeLayer {
    pub layer_id: String,
    pub shape: ShapeLayer,
    pub transform: Transform2D,
    pub opacity: f32,
}

impl EvaluatedShapeLayer {
    /// Validates shape geometry/fill/stroke, transform finiteness, and opacity bounds.
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            layer_id,
            shape,
            transform,
            opacity,
        } = self;
        validate_identifier(layer_id, "evaluated_shape.layer_id")?;
        shape.validate()?;
        transform.validate()?;
        if !opacity.is_finite() || !(0.0..=1.0).contains(opacity) {
            return Err(DocError::InvalidField {
                field: "evaluated_shape.opacity",
                reason: "evaluated shape opacity must be finite and within [0.0, 1.0]",
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_layer_json_roundtrip_and_corner_radius_default() {
        let raw = r#"{
            "geometry": { "primitive": "rect", "width": 100.0, "height": 50.0 },
            "fill": { "kind": "solid", "r": 0.2, "g": 0.4, "b": 0.6, "a": 1.0 }
        }"#;
        let parsed: ShapeLayer = serde_json::from_str(raw).expect("parse rect without corner_radius");
        assert_eq!(
            parsed.geometry,
            ShapeGeometry::Rect {
                width: 100.0,
                height: 50.0,
                corner_radius: 0.0,
            }
        );
        assert!(parsed.validate().is_ok());

        let json = serde_json::to_string(&parsed).expect("serialize");
        let reparsed: ShapeLayer = serde_json::from_str(&json).expect("reparse");
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn corner_radius_boundary_at_exact_half_min_dimension_is_accepted() {
        let pill = ShapeGeometry::Rect {
            width: 120.0,
            height: 40.0,
            corner_radius: 20.0,
        };
        assert!(pill.validate().is_ok());
    }
}

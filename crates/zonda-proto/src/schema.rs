//! Deterministic JSON Schema generator for [`crate::Command`].
//!
//! The schema is generated in Rust with fixed ordering so MCP `describe_commands` responses stay
//! byte-for-byte deterministic and cannot drift from the typed `Command` enum.

use serde_json::{Map, Value, json};

const COMMAND_CATEGORIES: [&str; 12] = [
    "project",
    "deliverable",
    "composition",
    "page",
    "layer",
    "timeline",
    "audio",
    "variable",
    "copy_doc",
    "media",
    "transcript",
    "restore",
];

struct FieldSpec {
    name: &'static str,
    schema: Value,
    required: bool,
    example: Value,
}

struct VariantSpec {
    tag: &'static str,
    title: &'static str,
    category: &'static str,
    description: &'static str,
    fields: Vec<FieldSpec>,
}

impl VariantSpec {
    fn to_schema(&self) -> Value {
        let mut properties = Map::new();
        properties.insert(
            "type".to_string(),
            json!({
                "type": "string",
                "const": self.tag,
                "description": format!("Discriminator tag for `{}`.", self.title),
            }),
        );
        let mut required = vec![Value::String("type".to_string())];
        let mut example = Map::new();
        example.insert("type".to_string(), Value::String(self.tag.to_string()));
        for field in &self.fields {
            properties.insert(field.name.to_string(), field.schema.clone());
            if field.required {
                required.push(Value::String(field.name.to_string()));
                example.insert(field.name.to_string(), field.example.clone());
            }
        }
        let example_value = Value::Object(example);
        json!({
            "title": self.title,
            "description": self.description,
            "type": "object",
            "properties": Value::Object(properties),
            "required": Value::Array(required),
            "additionalProperties": false,
            "examples": Value::Array(vec![example_value]),
        })
    }
}

struct Fields(Vec<FieldSpec>);

impl Fields {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn req(mut self, name: &'static str, schema: Value, example: Value) -> Self {
        self.0.push(FieldSpec {
            name,
            schema,
            required: true,
            example,
        });
        self
    }

    fn opt(mut self, name: &'static str, schema: Value, example: Value) -> Self {
        self.0.push(FieldSpec {
            name,
            schema,
            required: false,
            example,
        });
        self
    }
}

fn spec(
    tag: &'static str,
    title: &'static str,
    category: &'static str,
    description: &'static str,
    fields: Fields,
) -> VariantSpec {
    VariantSpec {
        tag,
        title,
        category,
        description,
        fields: fields.0,
    }
}

fn id_schema(description: &'static str) -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "description": description,
    })
}

fn label_schema(description: &'static str) -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "description": description,
    })
}

fn string_schema(description: &'static str) -> Value {
    json!({
        "type": "string",
        "description": description,
    })
}

fn bool_schema(description: &'static str) -> Value {
    json!({
        "type": "boolean",
        "description": description,
    })
}

fn integer_schema(description: &'static str) -> Value {
    json!({
        "type": "integer",
        "description": description,
    })
}

fn ticks_schema() -> Value {
    json!({
        "type": "integer",
        "description": "Exact integer zonda-time Ticks at 705_600_000 ticks per second (never floating-point).",
    })
}

fn rational_schema() -> Value {
    json!({
        "type": "object",
        "description": "Exact Rational { num, den } with strictly positive numerator and denominator (canonicalized).",
        "properties": {
            "num": {
                "type": "integer",
                "description": "Numerator (strictly positive for rates).",
            },
            "den": {
                "type": "integer",
                "description": "Denominator (strictly positive).",
            },
        },
        "required": ["num", "den"],
        "additionalProperties": false,
    })
}

fn frame_rate_schema() -> Value {
    json!({
        "type": "object",
        "description": "Strictly positive rational frame rate (frames per second).",
        "properties": {
            "num": {
                "type": "integer",
                "minimum": 1,
                "description": "Frames-per-second numerator.",
            },
            "den": {
                "type": "integer",
                "minimum": 1,
                "description": "Frames-per-second denominator.",
            },
        },
        "required": ["num", "den"],
        "additionalProperties": false,
    })
}

fn color_schema() -> Value {
    json!({
        "type": "object",
        "description": "Straight sRGB ColorRgba with finite channels within [0.0, 1.0].",
        "properties": {
            "r": {"type": "number", "minimum": 0.0, "maximum": 1.0},
            "g": {"type": "number", "minimum": 0.0, "maximum": 1.0},
            "b": {"type": "number", "minimum": 0.0, "maximum": 1.0},
            "a": {"type": "number", "minimum": 0.0, "maximum": 1.0},
        },
        "required": ["r", "g", "b", "a"],
        "additionalProperties": false,
    })
}

fn opacity_schema() -> Value {
    json!({
        "type": "number",
        "minimum": 0.0,
        "maximum": 1.0,
        "description": "Finite opacity multiplier within [0.0, 1.0].",
    })
}

fn gain_schema() -> Value {
    json!({
        "type": "number",
        "minimum": 0.0,
        "maximum": 4.0,
        "description": "Finite linear amplitude gain within [0.0, MAX_AUDIO_GAIN (4.0)].",
    })
}

fn transform_schema() -> Value {
    json!({
        "type": "object",
        "description": "2D affine Transform2D with finite components (+x right, +y down, clockwise rotation in degrees).",
        "properties": {
            "x": {"type": "number"},
            "y": {"type": "number"},
            "scale_x": {"type": "number"},
            "scale_y": {"type": "number"},
            "rotation_deg": {"type": "number"},
        },
        "required": ["x", "y", "scale_x", "scale_y", "rotation_deg"],
        "additionalProperties": false,
    })
}

fn text_style_schema() -> Value {
    json!({
        "type": "object",
        "description": "TextStyle typography configuration (font size 1.0..=1024.0, weight 1..=1000).",
        "properties": {
            "font_family": {
                "type": "string",
                "minLength": 1,
                "description": "Bundled family (`Liberation Sans`, `Liberation Serif`, `Liberation Mono`), a CSS name for one (`sans-serif`, `serif`, `monospace`, `system-ui`, `ui-sans-serif`, `ui-serif`, `ui-monospace`), or the family name of an imported font. Any other name renders in Liberation Sans and reports `font_fallback`.",
            },
            "font_size": {"type": "number", "minimum": 1.0, "maximum": 1024.0},
            "font_weight": {"type": "integer", "minimum": 1, "maximum": 1000},
            "color": color_schema(),
            "alignment": {
                "type": "string",
                "enum": ["start", "center", "end", "left", "right"],
            },
            "max_width": {"type": "number"},
        },
        "required": ["font_family", "font_size", "font_weight", "color", "alignment"],
        "additionalProperties": false,
    })
}

fn shape_geometry_schema() -> Value {
    let rect = json!({
        "type": "object",
        "description": "Centered rectangle with optional corner_radius in [0, 0.5 * min(width, height)].",
        "properties": {
            "primitive": {"const": "rect"},
            "width": {"type": "number", "exclusiveMinimum": 0.0},
            "height": {"type": "number", "exclusiveMinimum": 0.0},
            "corner_radius": {"type": "number", "minimum": 0.0},
        },
        "required": ["primitive", "width", "height"],
        "additionalProperties": false,
    });
    let ellipse = json!({
        "type": "object",
        "description": "Centered ellipse with positive width and height.",
        "properties": {
            "primitive": {"const": "ellipse"},
            "width": {"type": "number", "exclusiveMinimum": 0.0},
            "height": {"type": "number", "exclusiveMinimum": 0.0},
        },
        "required": ["primitive", "width", "height"],
        "additionalProperties": false,
    });
    let line = json!({
        "type": "object",
        "description": "Centered line segment spanning (-x2/2, -y2/2) to (+x2/2, +y2/2).",
        "properties": {
            "primitive": {"const": "line"},
            "x2": {"type": "number"},
            "y2": {"type": "number"},
        },
        "required": ["primitive", "x2", "y2"],
        "additionalProperties": false,
    });
    json!({
        "description": "Geometric ShapeGeometry primitive (rect, ellipse, or line).",
        "oneOf": [rect, ellipse, line],
    })
}

fn gradient_stop_schema() -> Value {
    json!({
        "type": "object",
        "description": "Color stop inside a linear gradient with offset in [0.0, 1.0].",
        "properties": {
            "offset": {"type": "number", "minimum": 0.0, "maximum": 1.0},
            "color": color_schema(),
        },
        "required": ["offset", "color"],
        "additionalProperties": false,
    })
}

fn shape_fill_schema() -> Value {
    let none = json!({
        "type": "object",
        "description": "Transparent interior (no fill).",
        "properties": {
            "kind": {"const": "none"},
        },
        "required": ["kind"],
        "additionalProperties": false,
    });
    let solid = json!({
        "type": "object",
        "description": "Solid straight sRGB RGBA fill.",
        "properties": {
            "kind": {"const": "solid"},
            "r": {"type": "number", "minimum": 0.0, "maximum": 1.0},
            "g": {"type": "number", "minimum": 0.0, "maximum": 1.0},
            "b": {"type": "number", "minimum": 0.0, "maximum": 1.0},
            "a": {"type": "number", "minimum": 0.0, "maximum": 1.0},
        },
        "required": ["kind", "r", "g", "b", "a"],
        "additionalProperties": false,
    });
    let linear_gradient = json!({
        "type": "object",
        "description": "Linear gradient fill with angle_deg (0 deg = left->right, 90 deg = top->bottom) and 2..=16 sorted stops.",
        "properties": {
            "kind": {"const": "linear_gradient"},
            "angle_deg": {"type": "number"},
            "stops": {
                "type": "array",
                "items": gradient_stop_schema(),
                "minItems": 2,
                "maxItems": 16,
            },
        },
        "required": ["kind", "angle_deg", "stops"],
        "additionalProperties": false,
    });
    json!({
        "description": "ShapeFill specification (none, solid, or linear_gradient).",
        "oneOf": [none, solid, linear_gradient],
    })
}

fn shape_stroke_schema() -> Value {
    json!({
        "type": "object",
        "description": "Shape outline stroke with ColorRgba and strictly positive width.",
        "properties": {
            "color": color_schema(),
            "width": {"type": "number", "exclusiveMinimum": 0.0, "maximum": 1024.0},
        },
        "required": ["color", "width"],
        "additionalProperties": false,
    })
}

fn shape_stroke_update_schema() -> Value {
    let set = json!({
        "type": "object",
        "description": "Set or replace the shape stroke.",
        "properties": {
            "action": {"const": "set"},
            "stroke": shape_stroke_schema(),
        },
        "required": ["action", "stroke"],
        "additionalProperties": false,
    });
    let clear = json!({
        "type": "object",
        "description": "Remove the shape stroke.",
        "properties": {
            "action": {"const": "clear"},
        },
        "required": ["action"],
        "additionalProperties": false,
    });
    json!({
        "description": "Explicit stroke update action (set or clear).",
        "oneOf": [set, clear],
    })
}

fn variable_binding_update_schema() -> Value {
    let set = json!({
        "type": "object",
        "description": "Bind a Color Variable identifier.",
        "properties": {
            "action": {"const": "set"},
            "variable_id": id_schema("Target Color Variable identifier."),
        },
        "required": ["action", "variable_id"],
        "additionalProperties": false,
    });
    let clear = json!({
        "type": "object",
        "description": "Clear the Variable binding.",
        "properties": {
            "action": {"const": "clear"},
        },
        "required": ["action"],
        "additionalProperties": false,
    });
    json!({
        "description": "Explicit Variable binding update action (set or clear).",
        "oneOf": [set, clear],
    })
}

fn shape_layer_schema() -> Value {
    json!({
        "type": "object",
        "description": "Flat geometric ShapeLayer payload (geometry, fill, optional stroke).",
        "properties": {
            "geometry": shape_geometry_schema(),
            "fill": shape_fill_schema(),
            "stroke": shape_stroke_schema(),
        },
        "required": ["geometry", "fill"],
        "additionalProperties": false,
    })
}

fn timed_shape_layer_schema() -> Value {
    json!({
        "type": "object",
        "description": "Timed geometric Shape overlay placed on a timed Composition Timeline.",
        "properties": {
            "id": id_schema("Timed shape identifier."),
            "name": label_schema("Human-readable timed shape name."),
            "timeline_in": ticks_schema(),
            "duration": ticks_schema(),
            "visible": bool_schema("Whether the timed shape is visible."),
            "locked": bool_schema("Whether the timed shape is locked."),
            "opacity": opacity_schema(),
            "transform": transform_schema(),
            "shape": shape_layer_schema(),
            "fill_variable": id_schema("Optional Color Variable bound to shape fill."),
            "stroke_variable": id_schema("Optional Color Variable bound to shape stroke."),
        },
        "required": ["id", "name", "timeline_in", "duration", "visible", "opacity", "transform", "shape"],
        "additionalProperties": false,
    })
}

fn shape_example() -> Value {
    json!({
        "geometry": {"primitive": "rect", "width": 240.0, "height": 120.0, "corner_radius": 16.0},
        "fill": {"kind": "solid", "r": 0.905, "g": 0.643, "b": 0.231, "a": 1.0},
        "stroke": {"color": {"r": 1.0, "g": 1.0, "b": 1.0, "a": 1.0}, "width": 2.0},
    })
}

fn timed_shape_example() -> Value {
    json!({
        "id": "tshape-card",
        "name": "Lower Third Card",
        "timeline_in": 0,
        "duration": 705_600_000i64,
        "visible": true,
        "locked": false,
        "opacity": 1.0,
        "transform": transform_example(),
        "shape": shape_example(),
    })
}

fn layer_kind_schema() -> Value {
    let image = json!({
        "type": "object",
        "description": "Image layer referencing SmartMedia by media_id.",
        "properties": {
            "kind": {"const": "image"},
            "media_id": {"type": "string", "minLength": 1},
        },
        "required": ["kind", "media_id"],
        "additionalProperties": false,
    });
    let text = json!({
        "type": "object",
        "description": "Text layer with UTF-8 text, BCP-47 language tag, and TextStyle.",
        "properties": {
            "kind": {"const": "text"},
            "text": {"type": "string"},
            "language": {"type": "string", "description": "BCP-47 language tag such as en, es-419, ja-JP."},
            "style": text_style_schema(),
        },
        "required": ["kind", "text", "language", "style"],
        "additionalProperties": false,
    });
    let shape = json!({
        "type": "object",
        "description": "Flat geometric Shape layer (rect, ellipse, or line) with fill and optional stroke.",
        "properties": {
            "kind": {"const": "shape"},
            "geometry": shape_geometry_schema(),
            "fill": shape_fill_schema(),
            "stroke": shape_stroke_schema(),
        },
        "required": ["kind", "geometry", "fill"],
        "additionalProperties": false,
    });
    json!({
        "description": "Tagged LayerKind payload (image, text, or shape).",
        "oneOf": [image, text, shape],
    })
}

fn layer_schema() -> Value {
    json!({
        "type": "object",
        "description": "Layer within a static Page.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "name": {"type": "string", "minLength": 1},
            "visible": {"type": "boolean"},
            "locked": {"type": "boolean"},
            "opacity": opacity_schema(),
            "transform": transform_schema(),
            "content": layer_kind_schema(),
        },
        "required": ["id", "name", "visible", "opacity", "transform", "content"],
        "additionalProperties": false,
    })
}

fn page_schema() -> Value {
    json!({
        "type": "object",
        "description": "Page within a static Composition.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "name": {"type": "string", "minLength": 1},
            "width": {"type": "integer", "minimum": 1},
            "height": {"type": "integer", "minimum": 1},
            "background": color_schema(),
            "layers": {"type": "array", "items": layer_schema()},
        },
        "required": ["id", "name", "width", "height", "background", "layers"],
        "additionalProperties": false,
    })
}

fn clip_schema() -> Value {
    json!({
        "type": "object",
        "description": "Timed Clip on a video/overlay/caption Track.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "name": {"type": "string", "minLength": 1},
            "media_id": {"type": "string", "minLength": 1},
            "timeline_in": ticks_schema(),
            "duration": ticks_schema(),
            "source_in": ticks_schema(),
            "playback_rate": rational_schema(),
            "opacity": opacity_schema(),
            "transform": transform_schema(),
        },
        "required": [
            "id",
            "name",
            "media_id",
            "timeline_in",
            "duration",
            "source_in",
            "playback_rate",
            "opacity",
            "transform",
        ],
        "additionalProperties": false,
    })
}

fn track_schema() -> Value {
    json!({
        "type": "object",
        "description": "Horizontal Track within a Timeline.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "name": {"type": "string", "minLength": 1},
            "kind": {"type": "string", "enum": ["video", "overlay", "caption"]},
            "visible": {"type": "boolean"},
            "clips": {"type": "array", "items": clip_schema()},
        },
        "required": ["id", "name", "kind", "visible", "clips"],
        "additionalProperties": false,
    })
}

fn timeline_schema() -> Value {
    json!({
        "type": "object",
        "description": "Timeline canvas and ordered Tracks for a timed Composition.",
        "properties": {
            "width": {"type": "integer", "minimum": 1},
            "height": {"type": "integer", "minimum": 1},
            "background": color_schema(),
            "frame_rate": frame_rate_schema(),
            "duration": ticks_schema(),
            "tracks": {"type": "array", "items": track_schema()},
        },
        "required": ["width", "height", "background", "frame_rate", "duration", "tracks"],
        "additionalProperties": false,
    })
}

fn composition_schema() -> Value {
    let static_body = json!({
        "type": "object",
        "description": "Static Composition body with one or more Pages.",
        "properties": {
            "kind": {"const": "static"},
            "pages": {"type": "array", "items": page_schema()},
        },
        "required": ["kind", "pages"],
        "additionalProperties": false,
    });
    let timed_body = json!({
        "type": "object",
        "description": "Timed Composition body with a Timeline.",
        "properties": {
            "kind": {"const": "timed"},
            "timeline": timeline_schema(),
        },
        "required": ["kind", "timeline"],
        "additionalProperties": false,
    });
    json!({
        "type": "object",
        "description": "Static or timed Composition.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "name": {"type": "string", "minLength": 1},
            "body": {"oneOf": [static_body, timed_body]},
        },
        "required": ["id", "name", "body"],
        "additionalProperties": false,
    })
}

fn copy_doc_schema() -> Value {
    json!({
        "type": "object",
        "description": "Attached CopyDoc record pointing at a Markdown file under docs/.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "title": {"type": "string", "minLength": 1},
            "path": {"type": "string", "pattern": "^docs/.+\\.md$"},
            "language": {"type": "string", "description": "Optional BCP-47 language tag."},
        },
        "required": ["id", "title", "path"],
        "additionalProperties": false,
    })
}

fn deliverable_schema() -> Value {
    json!({
        "type": "object",
        "description": "Deliverable binding an export format and dimensions to a Composition.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "name": {"type": "string", "minLength": 1},
            "composition_id": {"type": "string", "minLength": 1},
            "format": {"type": "string", "enum": ["png", "jpg", "webp", "pdf", "mp4"]},
            "width": {"type": "integer", "minimum": 1},
            "height": {"type": "integer", "minimum": 1},
            "copy_docs": {"type": "array", "items": copy_doc_schema()},
        },
        "required": ["id", "name", "composition_id", "format", "width", "height"],
        "additionalProperties": false,
    })
}

fn audio_clip_schema() -> Value {
    json!({
        "type": "object",
        "description": "Timed AudioClip on an AudioTrack referencing audio or video SmartMedia.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "name": {"type": "string", "minLength": 1},
            "media_id": {"type": "string", "minLength": 1},
            "timeline_in": ticks_schema(),
            "duration": ticks_schema(),
            "source_in": ticks_schema(),
            "playback_rate": rational_schema(),
            "gain": gain_schema(),
            "muted": {"type": "boolean"},
        },
        "required": [
            "id",
            "name",
            "media_id",
            "timeline_in",
            "duration",
            "source_in",
            "playback_rate",
            "gain",
        ],
        "additionalProperties": false,
    })
}

fn audio_track_schema() -> Value {
    json!({
        "type": "object",
        "description": "AudioTrack lane with gain, mute, and non-overlapping AudioClips.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "name": {"type": "string", "minLength": 1},
            "gain": gain_schema(),
            "muted": {"type": "boolean"},
            "clips": {"type": "array", "items": audio_clip_schema()},
        },
        "required": ["id", "name", "gain", "clips"],
        "additionalProperties": false,
    })
}

fn smart_media_schema() -> Value {
    json!({
        "type": "object",
        "description": "Non-destructive SmartMedia record in Project.media.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "kind": {"type": "string", "enum": ["image", "video", "audio", "font"]},
            "storage": {"type": "string", "enum": ["copied_asset", "reflinked_asset", "path_reference"]},
            "asset_path": {"type": "string", "minLength": 1},
            "sha256": {"type": "string", "pattern": "^[0-9a-f]{64}$"},
            "size_bytes": {"type": "integer", "minimum": 1},
            "width": {"type": "integer", "minimum": 0},
            "height": {"type": "integer", "minimum": 0},
            "duration": ticks_schema(),
        },
        "required": [
            "id",
            "kind",
            "storage",
            "asset_path",
            "sha256",
            "size_bytes",
            "width",
            "height",
        ],
        "additionalProperties": false,
    })
}

fn transcript_asset_schema() -> Value {
    json!({
        "type": "object",
        "description": "Persisted TranscriptAsset record in Project.transcripts.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "source_media_id": {"type": "string"},
            "language": {"type": "string", "description": "BCP-47 language tag."},
            "asset_path": {"type": "string", "minLength": 1},
            "sha256": {"type": "string", "pattern": "^[0-9a-f]{64}$"},
            "size_bytes": {"type": "integer", "minimum": 1},
            "word_count": {"type": "integer", "minimum": 0},
            "duration": ticks_schema(),
        },
        "required": [
            "id",
            "language",
            "asset_path",
            "sha256",
            "size_bytes",
            "word_count",
            "duration",
        ],
        "additionalProperties": false,
    })
}

fn variable_value_schema() -> Value {
    json!({
        "type": "object",
        "description": "Typed VariableValue payload: { \"type\": \"color\"|\"string\"|\"scalar\"|\"font\", \"value\": ... }.",
        "properties": {
            "type": {"type": "string", "enum": ["color", "string", "scalar", "font"]},
            "value": {
                "description": "ColorRgba object, string, finite scalar number, or font family string.",
                "oneOf": [
                    color_schema(),
                    {"type": "string"},
                    {"type": "number"},
                ],
            },
        },
        "required": ["type", "value"],
        "additionalProperties": false,
    })
}

fn variable_schema() -> Value {
    json!({
        "type": "object",
        "description": "Generic Variable / Token stored in Project.variables.",
        "properties": {
            "id": {"type": "string", "minLength": 1},
            "name": {"type": "string"},
            "value": variable_value_schema(),
            "ext": {"type": "object", "additionalProperties": true},
        },
        "required": ["id", "value"],
        "additionalProperties": false,
    })
}

fn ripple_target_schema() -> Value {
    let clip = json!({
        "type": "object",
        "description": "Remove one clip and shift downstream clips left by its duration.",
        "properties": {
            "mode": {"const": "clip"},
            "track_id": {"type": "string", "minLength": 1},
            "clip_id": {"type": "string", "minLength": 1},
        },
        "required": ["mode", "track_id", "clip_id"],
        "additionalProperties": false,
    });
    let range = json!({
        "type": "object",
        "description": "Remove an exact half-open TimeRange [start, end) and ripple-close gaps.",
        "properties": {
            "mode": {"const": "range"},
            "track_id": {"type": "string", "minLength": 1},
            "range": {
                "type": "object",
                "properties": {
                    "start": ticks_schema(),
                    "end": ticks_schema(),
                },
                "required": ["start", "end"],
                "additionalProperties": false,
            },
        },
        "required": ["mode", "range"],
        "additionalProperties": false,
    });
    json!({
        "description": "Ripple delete target (clip or exact TimeRange).",
        "oneOf": [clip, range],
    })
}

fn transcript_cut_span_schema() -> Value {
    let words = json!({
        "type": "object",
        "description": "Inclusive 0-based word index range [start_index, end_index].",
        "properties": {
            "kind": {"const": "words"},
            "start_index": {"type": "integer", "minimum": 0},
            "end_index": {"type": "integer", "minimum": 0},
        },
        "required": ["kind", "start_index", "end_index"],
        "additionalProperties": false,
    });
    let silence = json!({
        "type": "object",
        "description": "Silence gap after a word index (or leading silence when omitted).",
        "properties": {
            "kind": {"const": "silence"},
            "after_word_index": {"type": "integer", "minimum": 0},
        },
        "required": ["kind"],
        "additionalProperties": false,
    });
    let silences = json!({
        "type": "object",
        "description": "All leading/inter-word silence gaps >= min_duration exact ticks.",
        "properties": {
            "kind": {"const": "silences_over"},
            "min_duration": ticks_schema(),
        },
        "required": ["kind", "min_duration"],
        "additionalProperties": false,
    });
    json!({
        "description": "Exact transcript word index or silence span.",
        "oneOf": [words, silence, silences],
    })
}

fn text_example() -> Value {
    json!({
        "kind": "text",
        "text": "Headline",
        "language": "en",
        "style": {
            "font_family": "sans-serif",
            "font_size": 36.0,
            "font_weight": 700,
            "color": {"r": 0.97, "g": 0.98, "b": 0.99, "a": 1.0},
            "alignment": "center",
        },
    })
}

fn layer_example() -> Value {
    json!({
        "id": "layer-title",
        "name": "Headline Layer",
        "visible": true,
        "locked": false,
        "opacity": 1.0,
        "transform": {"x": 64.0, "y": 48.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
        "content": text_example(),
    })
}

fn page_example() -> Value {
    json!({
        "id": "page-1",
        "name": "Page 1",
        "width": 320,
        "height": 180,
        "background": {"r": 0.04, "g": 0.05, "b": 0.06, "a": 1.0},
        "layers": [],
    })
}

fn transform_example() -> Value {
    json!({"x": 64.0, "y": 48.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0})
}

fn color_example() -> Value {
    json!({"r": 0.08, "g": 0.1, "b": 0.14, "a": 1.0})
}

fn clip_example() -> Value {
    json!({
        "id": "clip-a",
        "name": "Clip A",
        "media_id": "media-video",
        "timeline_in": 0,
        "duration": 705_600_000i64,
        "source_in": 0,
        "playback_rate": {"num": 1, "den": 1},
        "opacity": 1.0,
        "transform": transform_example(),
    })
}

fn track_example() -> Value {
    json!({
        "id": "track-v1",
        "name": "Video 1",
        "kind": "video",
        "visible": true,
        "clips": [],
    })
}

fn audio_clip_example() -> Value {
    json!({
        "id": "audio-clip-a",
        "name": "Audio Clip A",
        "media_id": "media-audio",
        "timeline_in": 0,
        "duration": 705_600_000i64,
        "source_in": 0,
        "playback_rate": {"num": 1, "den": 1},
        "gain": 1.0,
        "muted": false,
    })
}

fn audio_track_example() -> Value {
    json!({
        "id": "audio-1",
        "name": "Audio 1",
        "gain": 1.0,
        "muted": false,
        "clips": [],
    })
}

fn deliverable_example() -> Value {
    json!({
        "id": "deliv-main",
        "name": "Main PNG",
        "composition_id": "comp-static",
        "format": "png",
        "width": 640,
        "height": 360,
    })
}

fn composition_example() -> Value {
    json!({
        "id": "comp-static",
        "name": "Static Poster",
        "body": {
            "kind": "static",
            "pages": [page_example()],
        },
    })
}

fn copy_doc_example() -> Value {
    json!({
        "id": "copy-caption",
        "title": "Caption",
        "path": "docs/caption.md",
        "language": "en",
    })
}

fn smart_media_example() -> Value {
    json!({
        "id": "media-image",
        "kind": "image",
        "storage": "copied_asset",
        "asset_path": "assets/quad.png",
        "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "size_bytes": 120,
        "width": 4,
        "height": 4,
    })
}

fn transcript_asset_example() -> Value {
    json!({
        "id": "transcript-1",
        "source_media_id": "media-video",
        "language": "en",
        "asset_path": "assets/transcripts/transcript-1.json",
        "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "size_bytes": 128,
        "word_count": 1,
        "duration": 705_600_000i64,
    })
}

fn variable_example() -> Value {
    json!({
        "id": "color.primary",
        "name": "Primary",
        "value": {
            "type": "color",
            "value": {"r": 0.9, "g": 0.2, "b": 0.25, "a": 1.0},
        },
    })
}

/// Returns the deterministic JSON Schema for all [`crate::Command`] variants, optionally filtered
/// by exact command tag / PascalCase variant name (case-insensitive) or category name.
pub fn command_json_schema(filter: Option<&str>) -> Value {
    let specs = all_command_specs();
    let selected: Vec<&VariantSpec> = match filter {
        None => specs.iter().collect(),
        Some(raw) => {
            let lowered = raw.to_ascii_lowercase();
            let category_match = COMMAND_CATEGORIES
                .iter()
                .any(|category| category.eq_ignore_ascii_case(lowered.as_str()));
            if category_match {
                specs
                    .iter()
                    .filter(|spec| spec.category.eq_ignore_ascii_case(lowered.as_str()))
                    .collect()
            } else {
                specs
                    .iter()
                    .filter(|spec| {
                        spec.tag.eq_ignore_ascii_case(raw) || spec.title.eq_ignore_ascii_case(raw)
                    })
                    .collect()
            }
        }
    };

    let one_of = selected
        .iter()
        .map(|spec| spec.to_schema())
        .collect::<Vec<Value>>();
    let filter_value = match filter {
        Some(raw) => Value::String(raw.to_string()),
        None => Value::Null,
    };
    let meta = json!({
        "schema_version": 1,
        "ticks_per_second": 705_600_000i64,
        "rational_format": rational_schema(),
        "filter": filter_value,
    });
    json!({
        "title": "Zonda Command",
        "description": "Deterministic JSON Schema for Zonda typed zonda-proto::Command variants. All timed fields use exact integer zonda-time Ticks at 705_600_000 ticks per second (never floating-point timestamps), and playback rates use exact Rational { \"num\": i64, \"den\": i64 } objects with strictly positive numerator and denominator. Commands reject unknown JSON fields.",
        "oneOf": Value::Array(one_of),
        "x-zonda-meta": meta,
    })
}

fn all_command_specs() -> Vec<VariantSpec> {
    vec![
        spec(
            "create_composition",
            "CreateComposition",
            "composition",
            "Creates a new static or timed Composition inside Project.compositions.",
            Fields::new().req(
                "composition",
                composition_schema(),
                composition_example(),
            ),
        ),
        spec(
            "create_deliverable",
            "CreateDeliverable",
            "deliverable",
            "Creates a new Deliverable referencing an existing Composition.",
            Fields::new().req("deliverable", deliverable_schema(), deliverable_example()),
        ),
        spec(
            "rename_deliverable",
            "RenameDeliverable",
            "deliverable",
            "Renames an existing Deliverable.",
            Fields::new()
                .req("deliverable_id", id_schema("Deliverable identifier."), json!("deliv-main"))
                .req("name", label_schema("New deliverable display name."), json!("Final PNG")),
        ),
        spec(
            "rename_page",
            "RenamePage",
            "page",
            "Renames an existing Page within a static Composition.",
            Fields::new()
                .req("composition_id", id_schema("Target Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("name", label_schema("New Page display name."), json!("Cover")),
        ),
        spec(
            "add_page",
            "AddPage",
            "page",
            "Adds a new Page to a static Composition (index omits to append).",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page", page_schema(), page_example())
                .opt("index", integer_schema("Optional 0-based insertion index."), json!(1)),
        ),
        spec(
            "reorder_page",
            "ReorderPage",
            "page",
            "Moves an existing Page to to_index within a static Composition.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Page identifier."), json!("page-1"))
                .req("to_index", integer_schema("Target 0-based page index."), json!(1)),
        ),
        spec(
            "add_layer",
            "AddLayer",
            "layer",
            "Adds a new Layer to a Page (index omits to append on top).",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("layer", layer_schema(), layer_example())
                .opt("index", integer_schema("Optional 0-based layer insertion index."), json!(0)),
        ),
        spec(
            "transform_layer",
            "TransformLayer",
            "layer",
            "Replaces the 2D affine Transform2D of an unlocked Layer.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("layer_id", id_schema("Target Layer identifier."), json!("layer-title"))
                .req("transform", transform_schema(), transform_example()),
        ),
        spec(
            "reorder_layer",
            "ReorderLayer",
            "layer",
            "Moves an unlocked Layer to to_index in the Page back-to-front order.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("layer_id", id_schema("Target Layer identifier."), json!("layer-title"))
                .req("to_index", integer_schema("Target 0-based layer index."), json!(0)),
        ),
        spec(
            "set_layer_visibility",
            "SetLayerVisibility",
            "layer",
            "Sets the visibility flag of a Layer.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("layer_id", id_schema("Target Layer identifier."), json!("layer-title"))
                .req("visible", bool_schema("Whether the layer is visible."), json!(true)),
        ),
        spec(
            "set_layer_lock",
            "SetLayerLock",
            "layer",
            "Sets the lock flag of a Layer.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("layer_id", id_schema("Target Layer identifier."), json!("layer-title"))
                .req("locked", bool_schema("Whether the layer is locked."), json!(true)),
        ),
        spec(
            "restore_document",
            "RestoreDocument",
            "restore",
            "Atomically replaces the full Project document and attached Copy Docs (Time Travel restore).",
            Fields::new()
                .req(
                    "document",
                    json!({"type": "object", "description": "Full validated Project document."}),
                    json!({
                        "schema_version": 1,
                        "title": "Studio Project",
                        "created_at": "2026-12-19T10:00:00Z",
                        "updated_at": "2026-12-19T10:00:00Z",
                    }),
                )
                .opt(
                    "copy_docs",
                    json!({"type": "object", "additionalProperties": {"type": "string"}}),
                    json!({}),
                ),
        ),
        spec(
            "restore_transcript_docs",
            "RestoreTranscriptDocs",
            "restore",
            "Replaces or clears a bounded batch of persisted TranscriptDocuments.",
            Fields::new().req(
                "transcripts",
                json!({
                    "type": "object",
                    "description": "Map from transcript_id to TranscriptDocument or null to remove.",
                    "additionalProperties": {"oneOf": [{"type": "object"}, {"type": "null"}]},
                }),
                json!({"transcript-1": null}),
            ),
        ),
        spec(
            "create_copy_doc",
            "CreateCopyDoc",
            "copy_doc",
            "Creates a new attached Markdown CopyDoc and writes its UTF-8 content under docs/.",
            Fields::new()
                .req("deliverable_id", id_schema("Target Deliverable identifier."), json!("deliv-main"))
                .req("copy_doc", copy_doc_schema(), copy_doc_example())
                .req("content", string_schema("UTF-8 Markdown content."), json!("# Caption\n")),
        ),
        spec(
            "update_copy_doc",
            "UpdateCopyDoc",
            "copy_doc",
            "Updates the UTF-8 Markdown content of an attached CopyDoc.",
            Fields::new()
                .req("deliverable_id", id_schema("Target Deliverable identifier."), json!("deliv-main"))
                .req("copy_doc_id", id_schema("CopyDoc identifier."), json!("copy-caption"))
                .req("content", string_schema("UTF-8 Markdown content."), json!("# Caption\nUpdated\n")),
        ),
        spec(
            "resize_composition",
            "ResizeComposition",
            "composition",
            "Resizes all static pages or the timed timeline canvas of a Composition.",
            Fields::new()
                .req("composition_id", id_schema("Target Composition identifier."), json!("comp-static"))
                .req("width", integer_schema("Positive canvas width in pixels."), json!(1280))
                .req("height", integer_schema("Positive canvas height in pixels."), json!(720)),
        ),
        spec(
            "set_project_ext",
            "SetProjectExt",
            "project",
            "Sets or removes a namespaced extension payload under Project.ext[namespace].",
            Fields::new()
                .req(
                    "namespace",
                    id_schema("Dot-separated extension namespace with at least two segments."),
                    json!("org.example.settings"),
                )
                .opt("value", json!({}), json!({"enabled": true})),
        ),
        spec(
            "define_variable",
            "DefineVariable",
            "variable",
            "Defines a new generic Variable / Token in Project.variables.",
            Fields::new().req("variable", variable_schema(), variable_example()),
        ),
        spec(
            "set_variable",
            "SetVariable",
            "variable",
            "Updates the typed VariableValue (and optional ext) of an existing Variable.",
            Fields::new()
                .req("variable_id", id_schema("Variable identifier."), json!("color.primary"))
                .req(
                    "value",
                    variable_value_schema(),
                    json!({"type": "color", "value": {"r": 0.1, "g": 0.8, "b": 0.4, "a": 1.0}}),
                )
                .opt("ext", json!({"type": "object", "additionalProperties": true}), json!({})),
        ),
        spec(
            "bind_layer_variable",
            "BindLayerVariable",
            "layer",
            "Binds or unbinds a LayerProperty on an unlocked Layer to an existing Variable.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("layer_id", id_schema("Target Layer identifier."), json!("layer-title"))
                .req(
                    "property",
                    json!({
                        "type": "string",
                        "enum": [
                            "text_color",
                            "text_font_family",
                            "text_font_size",
                            "text_content",
                            "opacity",
                            "shape_fill_color",
                            "shape_stroke_color",
                        ],
                    }),
                    json!("text_color"),
                )
                .opt("variable_id", id_schema("Optional bound Variable identifier."), json!("color.primary")),
        ),
        spec(
            "upsert_copy_doc",
            "UpsertCopyDoc",
            "copy_doc",
            "Creates or replaces a Markdown Copy Doc under docs/*.md.",
            Fields::new()
                .req("path", string_schema("Normalized POSIX docs/.../*.md path."), json!("docs/caption.md"))
                .req("content", string_schema("UTF-8 Markdown content."), json!("# Caption\n")),
        ),
        spec(
            "delete_copy_doc",
            "DeleteCopyDoc",
            "copy_doc",
            "Deletes an unattached Markdown Copy Doc under docs/*.md.",
            Fields::new().req(
                "path",
                string_schema("Normalized POSIX docs/.../*.md path."),
                json!("docs/caption.md"),
            ),
        ),
        spec(
            "register_transcript",
            "RegisterTranscript",
            "transcript",
            "Registers a persisted TranscriptAsset under Project.transcripts.",
            Fields::new().req("transcript", transcript_asset_schema(), transcript_asset_example()),
        ),
        spec(
            "add_track",
            "AddTrack",
            "timeline",
            "Adds a validated Track to a timed Composition Timeline.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track", track_schema(), track_example())
                .opt("index", integer_schema("Optional 0-based track insertion index."), json!(0)),
        ),
        spec(
            "trim_clip",
            "TrimClip",
            "timeline",
            "Adjusts a Clip's timeline placement and source in-point with exact ticks.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target Track identifier."), json!("track-v1"))
                .req("clip_id", id_schema("Target Clip identifier."), json!("clip-a"))
                .req("timeline_in", ticks_schema(), json!(0))
                .req("duration", ticks_schema(), json!(705_600_000i64))
                .req("source_in", ticks_schema(), json!(0)),
        ),
        spec(
            "split_clip",
            "SplitClip",
            "timeline",
            "Splits a Clip at an exact Timeline tick with source continuity.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target Track identifier."), json!("track-v1"))
                .req("clip_id", id_schema("Source Clip identifier."), json!("clip-a"))
                .req("split_at", ticks_schema(), json!(352_800_000i64))
                .req("new_clip_id", id_schema("New right-clip identifier."), json!("clip-b"))
                .opt("new_clip_name", label_schema("Optional right-clip name."), json!("Clip B")),
        ),
        spec(
            "move_clip",
            "MoveClip",
            "timeline",
            "Repositions a Clip to an exact Timeline start tick on a compatible Track.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Source Track identifier."), json!("track-v1"))
                .req("clip_id", id_schema("Clip identifier."), json!("clip-a"))
                .opt("target_track_id", id_schema("Optional target Track identifier."), json!("track-v2"))
                .req("new_timeline_in", ticks_schema(), json!(0)),
        ),
        spec(
            "ripple_delete",
            "RippleDelete",
            "timeline",
            "Removes a Clip or exact TimeRange and shifts downstream clips left without drift.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req(
                    "target",
                    ripple_target_schema(),
                    json!({"mode": "clip", "track_id": "track-v1", "clip_id": "clip-a"}),
                ),
        ),
        spec(
            "transcript_cut",
            "TranscriptCut",
            "transcript",
            "Compiles transcript word/silence spans into exact-tick split and ripple cuts.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("transcript_id", id_schema("TranscriptAsset identifier."), json!("transcript-1"))
                .req(
                    "mode",
                    json!({"type": "string", "enum": ["delete_spans", "keep_spans"]}),
                    json!("delete_spans"),
                )
                .req(
                    "spans",
                    json!({"type": "array", "items": transcript_cut_span_schema(), "minItems": 1}),
                    json!([{"kind": "words", "start_index": 0, "end_index": 0}]),
                )
                .opt("timeline_offset", ticks_schema(), json!(0)),
        ),
        spec(
            "add_smart_media",
            "AddSmartMedia",
            "media",
            "Registers a newly imported non-destructive SmartMedia record.",
            Fields::new().req("media", smart_media_schema(), smart_media_example()),
        ),
        spec(
            "update_smart_media",
            "UpdateSmartMedia",
            "media",
            "Updates an existing SmartMedia record preserving its id and MediaKind.",
            Fields::new().req("media", smart_media_schema(), smart_media_example()),
        ),
        spec(
            "update_layer",
            "UpdateLayer",
            "layer",
            "Updates name, opacity, transform, and/or content of an unlocked Layer.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("layer_id", id_schema("Target Layer identifier."), json!("layer-title"))
                .opt("name", label_schema("Optional new layer name."), json!("Headline"))
                .opt("opacity", opacity_schema(), json!(0.75))
                .opt("transform", transform_schema(), transform_example())
                .opt("content", layer_kind_schema(), text_example()),
        ),
        spec(
            "remove_layer",
            "RemoveLayer",
            "layer",
            "Removes an unlocked Layer from a Page and prunes its variable bindings.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("layer_id", id_schema("Target Layer identifier."), json!("layer-title")),
        ),
        spec(
            "remove_page",
            "RemovePage",
            "page",
            "Removes a non-final Page from a static Composition and prunes its bindings.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-2")),
        ),
        spec(
            "set_page_background",
            "SetPageBackground",
            "page",
            "Sets the background ColorRgba of a Page within a static Composition.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("background", color_schema(), color_example()),
        ),
        spec(
            "add_clip",
            "AddClip",
            "timeline",
            "Adds a validated Clip to the end of a timed Track.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target Track identifier."), json!("track-v1"))
                .req("clip", clip_schema(), clip_example()),
        ),
        spec(
            "update_clip",
            "UpdateClip",
            "timeline",
            "Updates mutable properties of an existing timed Clip.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target Track identifier."), json!("track-v1"))
                .req("clip_id", id_schema("Target Clip identifier."), json!("clip-a"))
                .opt("name", label_schema("Optional new clip name."), json!("Renamed Clip"))
                .opt("media_id", id_schema("Optional replacement SmartMedia identifier."), json!("media-video"))
                .opt("timeline_in", ticks_schema(), json!(0))
                .opt("duration", ticks_schema(), json!(705_600_000i64))
                .opt("source_in", ticks_schema(), json!(0))
                .opt("playback_rate", rational_schema(), json!({"num": 3, "den": 2}))
                .opt("opacity", opacity_schema(), json!(0.5))
                .opt("transform", transform_schema(), transform_example()),
        ),
        spec(
            "remove_clip",
            "RemoveClip",
            "timeline",
            "Removes an existing timed Clip from a Track.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target Track identifier."), json!("track-v1"))
                .req("clip_id", id_schema("Target Clip identifier."), json!("clip-a")),
        ),
        spec(
            "remove_track",
            "RemoveTrack",
            "timeline",
            "Removes a Track from a timed Composition Timeline.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target Track identifier."), json!("track-v1")),
        ),
        spec(
            "reorder_track",
            "ReorderTrack",
            "timeline",
            "Reorders a Track within a timed Composition Timeline.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target Track identifier."), json!("track-v1"))
                .req("to_index", integer_schema("Target 0-based track index."), json!(1)),
        ),
        spec(
            "set_track_visibility",
            "SetTrackVisibility",
            "timeline",
            "Sets the visibility flag of a timed Track.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target Track identifier."), json!("track-v1"))
                .req("visible", bool_schema("Whether the track is visible."), json!(false)),
        ),
        spec(
            "update_timeline",
            "UpdateTimeline",
            "timeline",
            "Updates duration, frame rate, and/or background of a timed Timeline.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .opt("duration", ticks_schema(), json!(2_116_800_000i64))
                .opt("frame_rate", frame_rate_schema(), json!({"num": 60, "den": 1}))
                .opt("background", color_schema(), color_example()),
        ),
        spec(
            "add_audio_track",
            "AddAudioTrack",
            "audio",
            "Adds an AudioTrack to a timed Composition audio_tracks list.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track", audio_track_schema(), audio_track_example())
                .opt("index", integer_schema("Optional 0-based audio track insertion index."), json!(0)),
        ),
        spec(
            "update_audio_track",
            "UpdateAudioTrack",
            "audio",
            "Updates name, gain, and/or mute of an existing AudioTrack.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target AudioTrack identifier."), json!("audio-1"))
                .opt("name", label_schema("Optional new audio track name."), json!("Voice Mix"))
                .opt("gain", gain_schema(), json!(1.5))
                .opt("muted", bool_schema("Whether the track is muted."), json!(true)),
        ),
        spec(
            "remove_audio_track",
            "RemoveAudioTrack",
            "audio",
            "Removes an AudioTrack from a timed Composition audio_tracks list.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target AudioTrack identifier."), json!("audio-1")),
        ),
        spec(
            "add_audio_clip",
            "AddAudioClip",
            "audio",
            "Adds a validated AudioClip to the end of an AudioTrack.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target AudioTrack identifier."), json!("audio-1"))
                .req("clip", audio_clip_schema(), audio_clip_example()),
        ),
        spec(
            "update_audio_clip",
            "UpdateAudioClip",
            "audio",
            "Updates mutable properties of an existing AudioClip.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target AudioTrack identifier."), json!("audio-1"))
                .req("clip_id", id_schema("Target AudioClip identifier."), json!("audio-clip-a"))
                .opt("name", label_schema("Optional new audio clip name."), json!("Intro VO"))
                .opt("media_id", id_schema("Optional replacement SmartMedia identifier."), json!("media-audio"))
                .opt("timeline_in", ticks_schema(), json!(0))
                .opt("duration", ticks_schema(), json!(352_800_000i64))
                .opt("source_in", ticks_schema(), json!(0))
                .opt("playback_rate", rational_schema(), json!({"num": 1, "den": 2}))
                .opt("gain", gain_schema(), json!(2.0))
                .opt("muted", bool_schema("Whether the clip is muted."), json!(false)),
        ),
        spec(
            "remove_audio_clip",
            "RemoveAudioClip",
            "audio",
            "Removes an existing AudioClip from an AudioTrack.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("track_id", id_schema("Target AudioTrack identifier."), json!("audio-1"))
                .req("clip_id", id_schema("Target AudioClip identifier."), json!("audio-clip-a")),
        ),
        spec(
            "set_project_title",
            "SetProjectTitle",
            "project",
            "Sets the top-level Project title.",
            Fields::new().req(
                "title",
                label_schema("Non-empty Project title without NUL bytes."),
                json!("AI-Native Studio Project"),
            ),
        ),
        spec(
            "update_deliverable",
            "UpdateDeliverable",
            "deliverable",
            "Updates mutable properties of an existing Deliverable.",
            Fields::new()
                .req("deliverable_id", id_schema("Target Deliverable identifier."), json!("deliv-main"))
                .opt("name", label_schema("Optional new deliverable name."), json!("Final PNG"))
                .opt(
                    "composition_id",
                    id_schema("Optional replacement Composition identifier."),
                    json!("comp-static"),
                )
                .opt(
                    "format",
                    json!({"type": "string", "enum": ["png", "jpg", "webp", "pdf", "mp4"]}),
                    json!("webp"),
                )
                .opt("width", integer_schema("Optional positive width in pixels."), json!(1280))
                .opt("height", integer_schema("Optional positive height in pixels."), json!(720)),
        ),
        spec(
            "remove_deliverable",
            "RemoveDeliverable",
            "deliverable",
            "Removes an existing Deliverable from the Project.",
            Fields::new().req(
                "deliverable_id",
                id_schema("Target Deliverable identifier."),
                json!("deliv-main"),
            ),
        ),
        spec(
            "remove_composition",
            "RemoveComposition",
            "composition",
            "Removes an unreferenced Composition and cleans up its audio tracks and bindings.",
            Fields::new().req(
                "composition_id",
                id_schema("Target Composition identifier."),
                json!("comp-timed"),
            ),
        ),
        spec(
            "delete_variable",
            "DeleteVariable",
            "variable",
            "Deletes a Variable and prunes Layer bindings referencing it.",
            Fields::new().req(
                "variable_id",
                id_schema("Target Variable identifier."),
                json!("color.primary"),
            ),
        ),
        spec(
            "add_shape_layer",
            "AddShapeLayer",
            "layer",
            "Creates and inserts a new geometric Shape Layer onto a static Page.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("layer_id", id_schema("Unique Layer identifier."), json!("shape-card"))
                .req("name", label_schema("Human-readable Layer name."), json!("Hero Card"))
                .opt("visible", bool_schema("Whether the Shape Layer is visible (defaults to true)."), json!(true))
                .opt("locked", bool_schema("Whether the Shape Layer is locked (defaults to false)."), json!(false))
                .opt("opacity", opacity_schema(), json!(1.0))
                .req("transform", transform_schema(), transform_example())
                .req("shape", shape_layer_schema(), shape_example())
                .opt("index", integer_schema("Optional 0-based painter insertion index."), json!(0)),
        ),
        spec(
            "update_shape_layer",
            "UpdateShapeLayer",
            "layer",
            "Updates geometry, fill, stroke, and/or corner_radius of an unlocked Shape Layer.",
            Fields::new()
                .req("composition_id", id_schema("Target static Composition identifier."), json!("comp-static"))
                .req("page_id", id_schema("Target Page identifier."), json!("page-1"))
                .req("layer_id", id_schema("Target Shape Layer identifier."), json!("shape-card"))
                .opt("geometry", shape_geometry_schema(), json!({"primitive": "rect", "width": 200.0, "height": 100.0, "corner_radius": 12.0}))
                .opt("fill", shape_fill_schema(), json!({"kind": "solid", "r": 0.2, "g": 0.5, "b": 0.9, "a": 1.0}))
                .opt("stroke", shape_stroke_update_schema(), json!({"action": "clear"}))
                .opt("corner_radius", json!({"type": "number", "minimum": 0.0}), json!(16.0)),
        ),
        spec(
            "add_timed_shape",
            "AddTimedShape",
            "timeline",
            "Adds a validated TimedShapeLayer overlay to a timed Composition.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("shape_layer", timed_shape_layer_schema(), timed_shape_example())
                .opt("index", integer_schema("Optional 0-based overlay insertion index."), json!(0)),
        ),
        spec(
            "update_timed_shape",
            "UpdateTimedShape",
            "timeline",
            "Updates mutable timing, transform, styling, or Variable bindings of an unlocked TimedShapeLayer.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("shape_id", id_schema("Target TimedShapeLayer identifier."), json!("tshape-card"))
                .opt("name", label_schema("Optional new timed shape name."), json!("Updated Card"))
                .opt("timeline_in", ticks_schema(), json!(0))
                .opt("duration", ticks_schema(), json!(705_600_000i64))
                .opt("visible", bool_schema("Whether the timed shape is visible."), json!(true))
                .opt("opacity", opacity_schema(), json!(0.9))
                .opt("transform", transform_schema(), transform_example())
                .opt("geometry", shape_geometry_schema(), json!({"primitive": "rect", "width": 200.0, "height": 80.0, "corner_radius": 12.0}))
                .opt("fill", shape_fill_schema(), json!({"kind": "solid", "r": 0.2, "g": 0.5, "b": 0.9, "a": 1.0}))
                .opt("stroke", shape_stroke_update_schema(), json!({"action": "clear"}))
                .opt("corner_radius", json!({"type": "number", "minimum": 0.0}), json!(16.0))
                .opt("fill_variable", variable_binding_update_schema(), json!({"action": "clear"}))
                .opt("stroke_variable", variable_binding_update_schema(), json!({"action": "clear"})),
        ),
        spec(
            "remove_timed_shape",
            "RemoveTimedShape",
            "timeline",
            "Removes an unlocked TimedShapeLayer from a timed Composition.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("shape_id", id_schema("Target TimedShapeLayer identifier."), json!("tshape-card")),
        ),
        spec(
            "set_timed_shape_lock",
            "SetTimedShapeLock",
            "timeline",
            "Locks or unlocks a TimedShapeLayer inside a timed Composition.",
            Fields::new()
                .req("composition_id", id_schema("Target timed Composition identifier."), json!("comp-timed"))
                .req("shape_id", id_schema("Target TimedShapeLayer identifier."), json!("tshape-card"))
                .req("locked", bool_schema("Whether the timed shape is locked against edits."), json!(false)),
        ),
    ]
}

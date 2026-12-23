//! `zonda-doc` D3 operations: variables, variable bindings, and WGSL shader effects.

use serde::Serialize;
use zonda_doc::{
    AppliedShaderEffectsExt, ColorRgba, DEFAULT_MAX_JSON_DEPTH, DocError, Layer, LayerKind,
    LayerVariableBinding, Project, ShapeFill, ShapeGeometry, ShapeLayer, TextAlignment, TextStyle,
    Transform2D, Variable, VariableType, write_shader_effects_ext,
};

use super::{Table, answer, bad, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("doc.variable_binding", variable_binding),
    ("doc.shader_effects", shader_effects),
];

#[derive(Serialize)]
struct VariableBindingAnswer {
    binding: LayerVariableBinding,
    variable: Variable,
    expected_type: VariableType,
    value_type: VariableType,
}

#[derive(Serialize)]
struct ShaderEffectsAnswer {
    ext: AppliedShaderEffectsExt,
    uniforms: Vec<[[f32; 4]; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_json: Option<String>,
}

fn dummy_layer(layer_id: String, layer_kind: &str) -> Result<Layer, Fail> {
    let content = match layer_kind {
        "image" => LayerKind::Image {
            media_id: "media-dummy".to_string(),
        },
        "text" => LayerKind::Text {
            text: "Dummy".to_string(),
            language: "en".to_string(),
            style: TextStyle {
                font_family: "sans-serif".to_string(),
                font_size: 24.0,
                font_weight: 400,
                color: ColorRgba::from_u8(255, 255, 255, 255),
                alignment: TextAlignment::Start,
                max_width: None,
            },
        },
        "shape" => LayerKind::Shape(ShapeLayer {
            geometry: ShapeGeometry::Rect {
                width: 64.0,
                height: 32.0,
                corner_radius: 0.0,
            },
            fill: ShapeFill::Solid(ColorRgba::from_u8(255, 255, 255, 255)),
            stroke: None,
        }),
        other => return bad(format!("unknown layer_kind `{other}`")),
    };
    Ok(Layer {
        id: layer_id,
        name: "Dummy".to_string(),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: Transform2D::identity(),
        content,
    })
}

fn variable_binding(a: &Args) -> Answer {
    let binding_raw = text(a, "binding")?;
    let variable_raw = text(a, "variable")?;
    let layer_kind = text(a, "layer_kind")?;
    let layer_id = text(a, "layer_id")?.to_string();
    let max_depth = match a.get("max_depth") {
        None => DEFAULT_MAX_JSON_DEPTH,
        Some(v) => usize::try_from(v.as_u64().ok_or_else(|| Fail::BadRequest("bad max_depth".into()))?)
            .map_err(|_| Fail::BadRequest("max_depth overflow".into()))?,
    };
    let layer = dummy_layer(layer_id, layer_kind)?;

    let res: Result<VariableBindingAnswer, DocError> = (|| {
        let binding: LayerVariableBinding =
            serde_json::from_str(binding_raw).map_err(|source| DocError::MalformedJson { source })?;
        let variable: Variable =
            serde_json::from_str(variable_raw).map_err(|source| DocError::MalformedJson { source })?;
        binding.validate_structure()?;
        variable.validate_with_depth(max_depth)?;
        binding
            .property
            .validate_for_layer(&layer, &variable.value, &binding.variable_id)?;
        let expected_type = binding.property.expected_type();
        let value_type = variable.value_type();
        Ok(VariableBindingAnswer {
            binding,
            variable,
            expected_type,
            value_type,
        })
    })();
    answer(res)
}

fn collect_uniforms(ext: &AppliedShaderEffectsExt) -> Result<Vec<[[f32; 4]; 4]>, DocError> {
    let mut out = Vec::new();
    for pages in ext.layer_filters.values() {
        for layers in pages.values() {
            for bindings in layers.values() {
                for b in bindings {
                    if let Some(asset) = ext.shaders.get(&b.shader_id) {
                        out.push(asset.resolve_uniform_params(&b.params)?);
                    }
                }
            }
        }
    }
    for tracks in ext.clip_filters.values() {
        for clips in tracks.values() {
            for bindings in clips.values() {
                for b in bindings {
                    if let Some(asset) = ext.shaders.get(&b.shader_id) {
                        out.push(asset.resolve_uniform_params(&b.params)?);
                    }
                }
            }
        }
    }
    for list in ext.transitions.values() {
        for tr in list {
            if let Some(asset) = ext.shaders.get(&tr.shader_id) {
                out.push(asset.resolve_uniform_params(&tr.params)?);
            }
        }
    }
    Ok(out)
}

fn shader_effects(a: &Args) -> Answer {
    let ext_raw = text(a, "text")?;
    let project_raw = match a.get("project") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| Fail::BadRequest("bad `project` argument".into()))?,
        ),
    };

    let res: Result<ShaderEffectsAnswer, DocError> = (|| {
        let ext: AppliedShaderEffectsExt =
            serde_json::from_str(ext_raw).map_err(|source| DocError::MalformedJson { source })?;
        let project_json = match project_raw {
            Some(proj_str) => {
                let mut project = Project::from_json_str(proj_str)?;
                write_shader_effects_ext(&mut project, &ext)?;
                Some(project.to_json_pretty()?)
            }
            None => {
                ext.validate_structure()?;
                None
            }
        };
        let uniforms = collect_uniforms(&ext)?;
        Ok(ShaderEffectsAnswer {
            ext,
            uniforms,
            project_json,
        })
    })();
    answer(res)
}

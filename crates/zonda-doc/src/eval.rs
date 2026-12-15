use crate::document::{
    ColorRgba, Composition, CompositionKind, Deliverable, Layer, LayerKind, Page, SmartMedia,
    Transform2D,
};
use crate::error::DocError;
use crate::project::Project;

/// Pure evaluated image draw call emitted by static Composition evaluation at `t = 0`.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedImageLayer {
    pub layer_id: String,
    pub media_id: String,
    pub asset_path: String,
    pub source_width: u32,
    pub source_height: u32,
    pub transform: Transform2D,
    pub opacity: f32,
}

/// Pure, deterministic evaluated scene produced at `t = 0` with zero timeline overhead.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedScene {
    /// Always `0` for static Compositions.
    pub time_ticks: i64,
    pub composition_id: String,
    pub page_id: String,
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub background: ColorRgba,
    /// Visible layers ordered back-to-front (painter's order).
    pub layers: Vec<EvaluatedImageLayer>,
}

/// Purely evaluates a 1-Page static [`Composition`] at `t = 0` without I/O or timeline overhead.
pub fn eval_static_composition(
    project: &Project,
    composition_id: &str,
) -> Result<EvaluatedScene, DocError> {
    project.validate()?;
    let composition =
        project
            .compositions
            .get(composition_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "composition",
                id: composition_id.to_string(),
            })?;

    eval_composition_inner(project, composition, None)
}

/// Purely evaluates a [`Deliverable`] referencing a 1-Page static [`Composition`] at `t = 0`.
pub fn eval_deliverable(
    project: &Project,
    deliverable_id: &str,
) -> Result<EvaluatedScene, DocError> {
    project.validate()?;
    let deliverable =
        project
            .deliverables
            .get(deliverable_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "deliverable",
                id: deliverable_id.to_string(),
            })?;

    let Deliverable {
        id: _,
        name: _,
        composition_id,
        format: _,
        width,
        height,
    } = deliverable;

    let composition =
        project
            .compositions
            .get(composition_id)
            .ok_or_else(|| DocError::MissingReference {
                kind: "composition",
                id: composition_id.clone(),
            })?;

    eval_composition_inner(project, composition, Some((*width, *height)))
}

fn eval_composition_inner(
    project: &Project,
    composition: &Composition,
    output_override: Option<(u32, u32)>,
) -> Result<EvaluatedScene, DocError> {
    let Composition {
        id: composition_id,
        name: _,
        body,
    } = composition;

    let page = match body {
        CompositionKind::Static { pages } => {
            if pages.len() != 1 {
                return Err(DocError::InvalidField {
                    field: "composition.pages",
                    reason: "static composition must contain exactly 1 page in A2",
                });
            }
            pages.first().ok_or(DocError::InvalidField {
                field: "composition.pages",
                reason: "static composition is missing page 0",
            })?
        }
    };

    let Page {
        id: page_id,
        name: _,
        width: canvas_width,
        height: canvas_height,
        background,
        layers,
    } = page;

    let (output_width, output_height) = output_override.unwrap_or((*canvas_width, *canvas_height));
    let mut evaluated_layers = Vec::with_capacity(layers.len());

    for layer in layers {
        let Layer {
            id: layer_id,
            name: _,
            visible,
            opacity,
            transform,
            content,
        } = layer;

        if !*visible {
            continue;
        }

        match content {
            LayerKind::Image { media_id } => {
                let media: &SmartMedia =
                    project
                        .media
                        .get(media_id)
                        .ok_or_else(|| DocError::MissingReference {
                            kind: "smart_media",
                            id: media_id.clone(),
                        })?;
                evaluated_layers.push(EvaluatedImageLayer {
                    layer_id: layer_id.clone(),
                    media_id: media.id.clone(),
                    asset_path: media.asset_path.clone(),
                    source_width: media.width,
                    source_height: media.height,
                    transform: *transform,
                    opacity: *opacity,
                });
            }
        }
    }

    Ok(EvaluatedScene {
        time_ticks: 0,
        composition_id: composition_id.clone(),
        page_id: page_id.clone(),
        canvas_width: *canvas_width,
        canvas_height: *canvas_height,
        output_width,
        output_height,
        background: *background,
        layers: evaluated_layers,
    })
}

//! `zonda.canvas_math` (U4): runs drag scripts through the frozen
//! `crates/zonda-ui/src/canvas_transform.rs` state machine and shell drag math,
//! returning exact serialized `Transaction`s, overlays, and coordinate mappings.

use serde::Serialize;
use serde_json::Value;
use zonda_doc::{
    CompositionKind, EvaluatedLayer, EvaluatedVisualSource, Project, Transform2D,
    eval_static_composition_pages,
};

use crate::canvas_transform::{
    CanvasManipulationState, CanvasViewportTransform, DEFAULT_HANDLE_HIT_RADIUS, DragCommitOutcome,
    ScaleHandle, SelectedLayerOverlay, apply_preview_transform_to_scene, compute_layer_bounds,
    compute_selected_layer_overlay, hit_test_scale_handle, layer_natural_size_for_page,
};
use super::{Table, bad, ok, part, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[("canvas.drag", drag_op)];

#[derive(Serialize)]
struct DragScriptReply {
    viewport_valid: bool,
    fitted_rect: Option<[f32; 4]>,
    results: Vec<ActionResult>,
}

#[derive(Serialize)]
struct OverlayOut {
    layer_id: String,
    layer_name: String,
    transform: Transform2D,
    bounds_slot_local: [f32; 4],
    oriented_rect_slot_local: [f32; 4],
    handles: [[f32; 2]; 4],
}

#[derive(Serialize)]
struct ViewportProbeOut {
    viewport_to_canvas: Option<[f32; 2]>,
    canvas_to_viewport: Option<[f32; 2]>,
    slot_local_to_canvas: Option<[f32; 2]>,
    canvas_to_slot_local: Option<[f32; 2]>,
    pass_device_to_canvas: Option<[f32; 2]>,
    canvas_to_pass_device: Option<[f32; 2]>,
    viewport_delta_to_canvas: Option<[f32; 2]>,
}

#[derive(Serialize)]
struct ActionResult {
    kind: String,
    selected_layer_id: Option<String>,
    outcome: String,
    layer_id: Option<String>,
    transform: Option<Transform2D>,
    tx_json: Option<String>,
    preview_transforms: Vec<(String, Transform2D)>,
    overlay: Option<OverlayOut>,
    probe: Option<ViewportProbeOut>,
}

fn f32_val(v: &Value, label: &str) -> Result<f32, Fail> {
    v.as_f64()
        .map(|n| n as f32)
        .ok_or_else(|| Fail::BadRequest(format!("expected number for `{label}`")))
}

fn vec2_field(obj: &Value, key: &str) -> Result<[f32; 2], Fail> {
    let arr = obj
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| Fail::BadRequest(format!("missing array `{key}`")))?;
    if arr.len() != 2 {
        return bad(format!("`{key}` must have length 2"));
    }
    Ok([f32_val(&arr[0], key)?, f32_val(&arr[1], key)?])
}

fn vec4_field(obj: &Value, key: &str) -> Result<[f32; 4], Fail> {
    let arr = obj
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| Fail::BadRequest(format!("missing array `{key}`")))?;
    if arr.len() != 4 {
        return bad(format!("`{key}` must have length 4"));
    }
    Ok([
        f32_val(&arr[0], key)?,
        f32_val(&arr[1], key)?,
        f32_val(&arr[2], key)?,
        f32_val(&arr[3], key)?,
    ])
}

fn parse_handle(raw: &str) -> Result<ScaleHandle, Fail> {
    match raw {
        "top_left" => Ok(ScaleHandle::TopLeft),
        "top_right" => Ok(ScaleHandle::TopRight),
        "bottom_left" => Ok(ScaleHandle::BottomLeft),
        "bottom_right" => Ok(ScaleHandle::BottomRight),
        _ => bad(format!("unknown handle `{raw}`")),
    }
}

fn overlay_out(ov: SelectedLayerOverlay) -> OverlayOut {
    OverlayOut {
        layer_id: ov.layer_id,
        layer_name: ov.layer_name,
        transform: ov.transform,
        bounds_slot_local: ov.bounds_slot_local,
        oriented_rect_slot_local: ov.oriented_rect_slot_local,
        handles: [
            ov.handle_centers_slot_local[0].1,
            ov.handle_centers_slot_local[1].1,
            ov.handle_centers_slot_local[2].1,
            ov.handle_centers_slot_local[3].1,
        ],
    }
}

fn collect_scene_transforms(scene: &zonda_doc::EvaluatedScene) -> Vec<(String, Transform2D)> {
    let mut out = Vec::new();
    for layer in &scene.layers {
        match layer {
            EvaluatedLayer::Image(img) => out.push((img.layer_id.clone(), img.transform)),
            EvaluatedLayer::Text(txt) => out.push((txt.layer_id.clone(), txt.transform)),
            EvaluatedLayer::Shape(sh) => out.push((sh.layer_id.clone(), sh.transform)),
            EvaluatedLayer::Filtered(f) => match &f.source {
                EvaluatedVisualSource::Image(img) => out.push((img.layer_id.clone(), img.transform)),
                EvaluatedVisualSource::Text(txt) => out.push((txt.layer_id.clone(), txt.transform)),
                EvaluatedVisualSource::Shape(sh) => out.push((sh.layer_id.clone(), sh.transform)),
                _ => {}
            },
            _ => {}
        }
    }
    out
}

fn drag_op(a: &Args) -> Answer {
    let project_raw = text(a, "project")?;
    let comp_id = text(a, "composition_id")?;
    let page_index = a
        .get("page_index")
        .and_then(Value::as_u64)
        .ok_or_else(|| Fail::BadRequest("missing `page_index`".to_string()))?
        as usize;
    let vp_json = part(a, "viewport")?;
    let slot_rect = vec4_field(vp_json, "slot_rect")?;
    let zoom = f32_val(
        vp_json
            .get("zoom")
            .ok_or_else(|| Fail::BadRequest("missing `viewport.zoom`".to_string()))?,
        "viewport.zoom",
    )?;
    let pan = vec2_field(vp_json, "pan")?;
    let pass_origin = vec2_field(vp_json, "pass_origin")?;
    let scale = f32_val(
        vp_json
            .get("scale")
            .ok_or_else(|| Fail::BadRequest("missing `viewport.scale`".to_string()))?,
        "viewport.scale",
    )?;
    let actions = part(a, "actions")?
        .as_array()
        .ok_or_else(|| Fail::BadRequest("`actions` must be an array".to_string()))?;

    let project = super::domain(Project::from_json_str(project_raw))?;
    let comp = project
        .compositions
        .get(comp_id)
        .ok_or_else(|| Fail::BadRequest(format!("missing composition `{comp_id}`")))?;
    let pages = match &comp.body {
        CompositionKind::Static { pages } => pages,
        CompositionKind::Timed { .. } => {
            return bad("composition must be static".to_string());
        }
    };
    let page = pages
        .get(page_index)
        .ok_or_else(|| Fail::BadRequest("page_index out of range".to_string()))?;

    let vp_opt = CanvasViewportTransform::new(
        slot_rect,
        page.width,
        page.height,
        zoom,
        pan,
        pass_origin,
        scale,
    );
    let Some(vp) = vp_opt else {
        return ok(DragScriptReply {
            viewport_valid: false,
            fitted_rect: None,
            results: Vec::new(),
        });
    };

    let base_scene = super::domain(eval_static_composition_pages(&project, comp_id))?
        .into_iter()
        .nth(page_index)
        .ok_or_else(|| Fail::BadRequest("evaluated scene missing".to_string()))?;

    let mut manip = CanvasManipulationState::new();
    let mut results = Vec::new();

    for action in actions {
        let kind = action
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| Fail::BadRequest("action missing `kind`".to_string()))?;
        match kind {
            "select_layer" => {
                let lid = action
                    .get("layer_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Fail::BadRequest("select_layer missing `layer_id`".to_string()))?;
                let selected = manip.select_layer(page, lid);
                let ov = manip
                    .selected_layer_id()
                    .and_then(|id| compute_selected_layer_overlay(&project, page, id, None, &vp))
                    .map(overlay_out);
                results.push(ActionResult {
                    kind: kind.to_string(),
                    selected_layer_id: manip.selected_layer_id.clone(),
                    outcome: if selected { "selected" } else { "rejected" }.to_string(),
                    layer_id: None,
                    transform: None,
                    tx_json: None,
                    preview_transforms: Vec::new(),
                    overlay: ov,
                    probe: None,
                });
            }
            "clear_selection" => {
                manip.clear_selection();
                results.push(ActionResult {
                    kind: kind.to_string(),
                    selected_layer_id: None,
                    outcome: "cleared".to_string(),
                    layer_id: None,
                    transform: None,
                    tx_json: None,
                    preview_transforms: Vec::new(),
                    overlay: None,
                    probe: None,
                });
            }
            "probe_viewport" => {
                let pt = vec2_field(action, "point")?;
                results.push(ActionResult {
                    kind: kind.to_string(),
                    selected_layer_id: manip.selected_layer_id.clone(),
                    outcome: "probed".to_string(),
                    layer_id: None,
                    transform: None,
                    tx_json: None,
                    preview_transforms: Vec::new(),
                    overlay: None,
                    probe: Some(ViewportProbeOut {
                        viewport_to_canvas: vp.viewport_to_canvas(pt),
                        canvas_to_viewport: vp.canvas_to_viewport(pt),
                        slot_local_to_canvas: vp.slot_local_to_canvas(pt),
                        canvas_to_slot_local: vp.canvas_to_slot_local(pt),
                        pass_device_to_canvas: vp.pass_device_to_canvas(pt),
                        canvas_to_pass_device: vp.canvas_to_pass_device(pt),
                        viewport_delta_to_canvas: vp.viewport_delta_to_canvas(pt),
                    }),
                });
            }
            "viewport_drag" | "handle_drag" => {
                let deltas_arr = action
                    .get("deltas")
                    .and_then(Value::as_array)
                    .ok_or_else(|| Fail::BadRequest("drag missing `deltas`".to_string()))?;
                let cancel = action
                    .get("cancel")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let tx_label = action
                    .get("tx_label")
                    .and_then(Value::as_str)
                    .unwrap_or("Move layer")
                    .to_string();

                if kind == "viewport_drag" {
                    let start_local = vec2_field(action, "start_local")?;
                    if let Some(canvas_pt) = vp.slot_local_to_canvas(start_local) {
                        let hit_handle = manip.selected_layer_id().and_then(|sel_id| {
                            let layer = page.layers.iter().find(|l| l.id == sel_id)?;
                            if !layer.visible || layer.locked {
                                return None;
                            }
                            let nat = layer_natural_size_for_page(
                                &project,
                                Some(comp_id),
                                &page.id,
                                layer,
                            )?;
                            let bounds = compute_layer_bounds(nat, layer.transform)?;
                            let handle = hit_test_scale_handle(
                                &bounds,
                                &vp,
                                start_local,
                                DEFAULT_HANDLE_HIT_RADIUS,
                            )?;
                            Some((sel_id.to_string(), handle))
                        });
                        if let Some((sel_id, handle)) = hit_handle {
                            let _ = manip.begin_scale_handle_drag(
                                &project, comp_id, page, &sel_id, handle, canvas_pt,
                            );
                        } else {
                            let _ = manip.pointer_down(&project, comp_id, page, canvas_pt);
                        }
                    }
                } else {
                    let handle_str = action
                        .get("handle")
                        .and_then(Value::as_str)
                        .ok_or_else(|| Fail::BadRequest("handle_drag missing `handle`".to_string()))?;
                    let handle = parse_handle(handle_str)?;
                    if let Some(sel_id) = manip.selected_layer_id().map(str::to_string)
                        && let Some(layer) = page.layers.iter().find(|l| l.id == sel_id)
                        && let Some(nat) =
                            layer_natural_size_for_page(&project, Some(comp_id), &page.id, layer)
                        && let Some(bounds) = compute_layer_bounds(nat, layer.transform)
                        && let Some(&corner_pt) = bounds.corners.get(handle.corner_index())
                    {
                        let _ = manip.begin_scale_handle_drag(
                            &project, comp_id, page, &sel_id, handle, corner_pt,
                        );
                    }
                }

                let mut preview_scene = base_scene.clone();
                for d in deltas_arr {
                    let pair = d
                        .as_array()
                        .ok_or_else(|| Fail::BadRequest("delta must be [dx, dy]".to_string()))?;
                    if pair.len() != 2 {
                        return bad("delta must have length 2".to_string());
                    }
                    let delta_logical = [f32_val(&pair[0], "dx")?, f32_val(&pair[1], "dy")?];
                    if let Some(delta_canvas) = vp.viewport_delta_to_canvas(delta_logical)
                        && let Some((lid, start_pt)) = manip
                            .active_drag()
                            .map(|drag| (drag.layer_id.clone(), drag.start_canvas_point))
                    {
                        let next_pt = [start_pt[0] + delta_canvas[0], start_pt[1] + delta_canvas[1]];
                        if let Some(preview) = manip.pointer_move(next_pt) {
                            preview_scene =
                                apply_preview_transform_to_scene(&base_scene, &lid, preview);
                        }
                    }
                }

                let outcome = if cancel {
                    preview_scene = base_scene.clone();
                    manip.cancel_drag()
                } else {
                    manip.pointer_up(tx_label)
                };

                let (outcome_str, out_lid, out_tr, out_tx, ov) = match outcome {
                    DragCommitOutcome::Commit {
                        layer_id,
                        transform,
                        transaction,
                    } => {
                        let tx_str = transaction
                            .to_json_pretty()
                            .map_err(|e| Fail::BadRequest(e.to_string()))?;
                        let ov = compute_selected_layer_overlay(
                            &project,
                            page,
                            &layer_id,
                            Some(transform),
                            &vp,
                        )
                        .map(overlay_out);
                        ("commit".to_string(), Some(layer_id), Some(transform), Some(tx_str), ov)
                    }
                    DragCommitOutcome::NoOp => {
                        preview_scene = base_scene.clone();
                        let ov = manip
                            .selected_layer_id()
                            .and_then(|id| {
                                compute_selected_layer_overlay(&project, page, id, None, &vp)
                            })
                            .map(overlay_out);
                        ("noop".to_string(), None, None, None, ov)
                    }
                    DragCommitOutcome::Cancelled => {
                        preview_scene = base_scene.clone();
                        let ov = manip
                            .selected_layer_id()
                            .and_then(|id| {
                                compute_selected_layer_overlay(&project, page, id, None, &vp)
                            })
                            .map(overlay_out);
                        ("cancelled".to_string(), None, None, None, ov)
                    }
                };

                results.push(ActionResult {
                    kind: kind.to_string(),
                    selected_layer_id: manip.selected_layer_id.clone(),
                    outcome: outcome_str,
                    layer_id: out_lid,
                    transform: out_tr,
                    tx_json: out_tx,
                    preview_transforms: collect_scene_transforms(&preview_scene),
                    overlay: ov,
                    probe: None,
                });
            }
            _ => return bad(format!("unknown canvas action `{kind}`")),
        }
    }

    ok(DragScriptReply {
        viewport_valid: true,
        fitted_rect: Some(vp.fitted_rect),
        results,
    })
}

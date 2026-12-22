use rune::{El, Spring, Tx, col, el, row, text};
use zonda_doc::{
    ColorRgba, CompositionKind, GradientStop, Layer, LayerKind, LayerProperty, MAX_FONT_SIZE,
    MIN_FONT_SIZE, Page, Project, ShapeFill, ShapeGeometry, ShapeLayer, ShapeStroke, TextStyle,
    Transform2D, VariableValue,
};
use zonda_proto::{Command, MatteApplyMode, MatteSegmentRequest, ShapeStrokeUpdate, Transaction};
use zonda_render::ProjectFonts;

use crate::canvas_transform::{
    MAX_LAYER_SCALE, MIN_LAYER_SCALE, StaticTextMeasurements, evaluate_single_text_layer_overflow,
};
use crate::daemon::ReadOnlyMirror;
use crate::i18n::FluentArgs;
use crate::playback::{format_frame_rate, format_timecode};
use crate::shell::{ShellState, display_project_path_for_inspector};
use crate::theme::{DirectionCTheme, doc_color_to_rune};
use crate::timeline::{TimelineLaneKind, build_timeline_snapshot, resolve_selected_clip};

/// Stable Rune element key for the Inspector text-overflow warning badge.
pub const INSPECTOR_TEXT_OVERFLOW_BADGE_KEY: &str = "inspector-text-overflow-badge";

/// Compact pixel overflow summary surfaced in the Inspector for an overflowing Text layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextOverflowSummary {
    pub overflow_x_px: f32,
    pub overflow_y_px: f32,
}

/// Evaluates whether `layer` (with `effective_transform`) currently triggers a `TextOverflow`
/// diagnostic on `page`, resolving any bound `Project` Variables.
pub fn detect_text_layer_overflow(
    project: &Project,
    page: &Page,
    layer: &Layer,
    effective_transform: Transform2D,
) -> Option<TextOverflowSummary> {
    let measured = evaluate_single_text_layer_overflow(
        project,
        None,
        page,
        layer,
        effective_transform,
        &ProjectFonts::already_loaded(project),
    )?;
    let (overflow_x_px, overflow_y_px) = measured.overflow?;
    Some(TextOverflowSummary {
        overflow_x_px,
        overflow_y_px,
    })
}

const STEP_POS_PX: f32 = 10.0;
const STEP_SCALE_DELTA: f32 = 0.10;
const STEP_ROT_DEG: f32 = 15.0;
const STEP_OPACITY_DELTA: f32 = 0.10;
const STEP_FONT_SIZE_PT: f32 = 4.0;
const STEP_STROKE_WIDTH_PX: f32 = 1.0;
const STEP_CORNER_RADIUS_PX: f32 = 4.0;

/// Why the Inspector's "Remove Background" (`matte_segment`) action is currently unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveBackgroundDisabledReason {
    NotImageLayer,
    LayerLocked,
    NoToolConfigured,
    JobInProgress,
}

/// Pure UI state describing whether "Remove Background" is visible, enabled, and which Fluent hint
/// key to render when disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoveBackgroundActionState {
    pub visible: bool,
    pub enabled: bool,
    pub disabled_reason: Option<RemoveBackgroundDisabledReason>,
}

impl RemoveBackgroundActionState {
    /// Returns the Fluent `.ftl` hint key describing why the action is disabled, if applicable.
    pub const fn hint_key(&self) -> Option<&'static str> {
        match self.disabled_reason {
            None | Some(RemoveBackgroundDisabledReason::NotImageLayer) => None,
            Some(RemoveBackgroundDisabledReason::LayerLocked) => {
                Some("inspector-layer-locked-hint")
            }
            Some(RemoveBackgroundDisabledReason::NoToolConfigured) => {
                Some("matte-segment-setup-hint")
            }
            Some(RemoveBackgroundDisabledReason::JobInProgress) => {
                Some("matte-segment-running-hint")
            }
        }
    }
}

/// Evaluates availability of the Layer Inspector "Remove Background" trigger for `layer`.
pub fn evaluate_remove_background_action(
    layer: &Layer,
    has_matte_segment_tool: bool,
    has_active_matte_job: bool,
) -> RemoveBackgroundActionState {
    match &layer.content {
        LayerKind::Image { media_id: _ } => {}
        LayerKind::Text {
            text: _,
            style: _,
            language: _,
        }
        | LayerKind::Shape(_) => {
            return RemoveBackgroundActionState {
                visible: false,
                enabled: false,
                disabled_reason: Some(RemoveBackgroundDisabledReason::NotImageLayer),
            };
        }
    }
    if layer.locked {
        return RemoveBackgroundActionState {
            visible: true,
            enabled: false,
            disabled_reason: Some(RemoveBackgroundDisabledReason::LayerLocked),
        };
    }
    if !has_matte_segment_tool {
        return RemoveBackgroundActionState {
            visible: true,
            enabled: false,
            disabled_reason: Some(RemoveBackgroundDisabledReason::NoToolConfigured),
        };
    }
    if has_active_matte_job {
        return RemoveBackgroundActionState {
            visible: true,
            enabled: false,
            disabled_reason: Some(RemoveBackgroundDisabledReason::JobInProgress),
        };
    }
    RemoveBackgroundActionState {
        visible: true,
        enabled: true,
        disabled_reason: None,
    }
}

/// Builds a validated [`MatteSegmentRequest`] for an Image Layer from the Inspector.
///
/// Returns `None` for non-Image layers, when `apply_mode` is `ReplaceLayerAsset` on a locked layer,
/// or if any identifier fails protocol validation.
pub fn build_inspector_matte_segment_request(
    composition_id: &str,
    page_id: &str,
    layer: &Layer,
    apply_mode: MatteApplyMode,
    tool_id: Option<String>,
) -> Option<MatteSegmentRequest> {
    let LayerKind::Image { media_id } = &layer.content else {
        return None;
    };
    if apply_mode == MatteApplyMode::ReplaceLayerAsset && layer.locked {
        return None;
    }
    let req = MatteSegmentRequest {
        asset_id: Some(media_id.clone()),
        composition_id: Some(composition_id.to_string()),
        page_id: Some(page_id.to_string()),
        layer_id: Some(layer.id.clone()),
        tool_id,
        foreground_hint: None,
        apply_mode,
    };
    req.validate().ok()?;
    Some(req)
}

/// Builds a validated `Command::TransformLayer` transaction for a static page layer.
///
/// The scales are kept as given, sign included, so an edit of one axis never rewrites the other.
pub fn build_inspector_transform_tx(
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    transform: Transform2D,
    tx_label: String,
) -> Option<Transaction> {
    if !transform.x.is_finite()
        || !transform.y.is_finite()
        || !transform.scale_x.is_finite()
        || !transform.scale_y.is_finite()
        || !transform.rotation_deg.is_finite()
    {
        return None;
    }
    let sanitized = Transform2D {
        x: transform.x,
        y: transform.y,
        scale_x: transform.scale_x,
        scale_y: transform.scale_y,
        rotation_deg: normalize_rotation_deg(transform.rotation_deg),
    };
    Transaction::single(
        tx_label,
        Command::TransformLayer {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            transform: sanitized,
        },
    )
    .ok()
}

/// Builds a validated `Command::UpdateLayer` transaction updating `opacity` in `[0.0, 1.0]`.
pub fn build_inspector_layer_opacity_tx(
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    opacity: f32,
    tx_label: String,
) -> Option<Transaction> {
    if !opacity.is_finite() {
        return None;
    }
    let clamped = (opacity.clamp(0.0, 1.0) * 100.0).round() / 100.0;
    Transaction::single(
        tx_label,
        Command::UpdateLayer {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            name: None,
            opacity: Some(clamped),
            transform: None,
            content: None,
        },
    )
    .ok()
}

/// Builds a validated `Command::UpdateLayer` transaction updating a text layer's font size.
#[allow(clippy::too_many_arguments)]
pub fn build_inspector_text_font_size_tx(
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    content_text: &str,
    language: &str,
    mut style: TextStyle,
    next_font_size: f32,
    tx_label: String,
) -> Option<Transaction> {
    if !next_font_size.is_finite() {
        return None;
    }
    style.font_size = next_font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE).round();
    Transaction::single(
        tx_label,
        Command::UpdateLayer {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            name: None,
            opacity: None,
            transform: None,
            content: Some(LayerKind::Text {
                text: content_text.to_string(),
                language: language.to_string(),
                style,
            }),
        },
    )
    .ok()
}

/// Builds a validated `Command::UpdateClip` transaction updating a visual clip's opacity.
pub fn build_inspector_clip_opacity_tx(
    composition_id: &str,
    track_id: &str,
    clip_id: &str,
    opacity: f32,
    tx_label: String,
) -> Option<Transaction> {
    if !opacity.is_finite() {
        return None;
    }
    let clamped = (opacity.clamp(0.0, 1.0) * 100.0).round() / 100.0;
    Transaction::single(
        tx_label,
        Command::UpdateClip {
            composition_id: composition_id.to_string(),
            track_id: track_id.to_string(),
            clip_id: clip_id.to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: None,
            source_in: None,
            playback_rate: None,
            opacity: Some(clamped),
            transform: None,
        },
    )
    .ok()
}

/// Builds a validated `Command::UpdateShapeLayer` transaction updating a Shape layer's fill.
pub fn build_inspector_shape_fill_tx(
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    fill: ShapeFill,
    tx_label: String,
) -> Option<Transaction> {
    if fill.validate().is_err() {
        return None;
    }
    Transaction::single(
        tx_label,
        Command::UpdateShapeLayer {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            geometry: None,
            fill: Some(fill),
            stroke: None,
            corner_radius: None,
        },
    )
    .ok()
}

/// Builds a validated `Command::UpdateShapeLayer` transaction updating or clearing a Shape stroke.
pub fn build_inspector_shape_stroke_tx(
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    stroke: ShapeStrokeUpdate,
    tx_label: String,
) -> Option<Transaction> {
    if let ShapeStrokeUpdate::Set { stroke: ref s } = stroke
        && s.validate().is_err()
    {
        return None;
    }
    Transaction::single(
        tx_label,
        Command::UpdateShapeLayer {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            geometry: None,
            fill: None,
            stroke: Some(stroke),
            corner_radius: None,
        },
    )
    .ok()
}

/// Builds a validated `Command::UpdateShapeLayer` transaction updating a Rect's corner radius.
pub fn build_inspector_shape_corner_radius_tx(
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    corner_radius: f32,
    tx_label: String,
) -> Option<Transaction> {
    if !corner_radius.is_finite() || corner_radius < 0.0 {
        return None;
    }
    Transaction::single(
        tx_label,
        Command::UpdateShapeLayer {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            geometry: None,
            fill: None,
            stroke: None,
            corner_radius: Some(corner_radius),
        },
    )
    .ok()
}

/// Grows (`delta > 0`) or shrinks the size of `scale` within the Layer scale limits, keeping its
/// sign. A scale already outside the limits never moves the opposite way.
fn step_scale(scale: f32, delta: f32) -> f32 {
    let size = scale.abs();
    let next = if delta > 0.0 {
        (size + delta).min(MAX_LAYER_SCALE).max(size)
    } else {
        (size + delta).max(MIN_LAYER_SCALE).min(size)
    };
    next.copysign(scale)
}

fn normalize_rotation_deg(deg: f32) -> f32 {
    let mut r = deg % 360.0;
    if r > 180.0 {
        r -= 360.0;
    } else if r <= -180.0 {
        r += 360.0;
    }
    if r.abs() < 1e-4 { 0.0 } else { r }
}

fn format_hex_rgba(c: ColorRgba) -> String {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Renders the selection-driven Inspector pane, preserving the canonical `active-project-card`
/// summary below the contextual Layer / Clip / Page inspector.
pub(crate) fn view_inspector_pane(
    s: &ShellState,
    mirror: &ReadOnlyMirror,
    text_metrics: &StaticTextMeasurements,
) -> El {
    let t = s.theme;
    let proj = mirror.project();

    let mut root = col()
        .key("inspector-pane-body")
        .w_full()
        .min_w(0.0)
        .gap(14.0);

    if let Some((comp_id, page, layer)) = resolve_selected_static_layer(s) {
        root = root.child(view_layer_inspector(
            s,
            proj,
            comp_id,
            page,
            layer,
            text_metrics,
        ));
    } else if let Some(clip_panel) = view_selected_clip_inspector(s, proj) {
        root = root.child(clip_panel);
    } else if let Some(ctx_panel) = view_active_context_inspector(s, proj) {
        root = root.child(ctx_panel);
    }

    // Preserved project facts card separated by a hairline so frozen test keys remain intact.
    let mut deliv_args = FluentArgs::new();
    deliv_args.set("count", proj.deliverables.len() as i64);
    let deliv_label = s
        .catalog
        .lookup_args("stage-deliverables-count", &deliv_args);
    let mut comp_args = FluentArgs::new();
    comp_args.set("count", proj.compositions.len() as i64);
    let comp_label = s
        .catalog
        .lookup_args("stage-compositions-count", &comp_args);

    let project_card = col()
        .key("active-project-card")
        .w_full()
        .min_w(0.0)
        .pt(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .gap(4.0)
        .child(
            text(proj.title.clone())
                .key("active-project-title")
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(15.0, 600.0))
                .color(t.text_primary),
        )
        .child(
            text(display_project_path_for_inspector(
                mirror.project_dir(),
                s.headless,
            ))
            .key("active-project-path-box")
            .w_full()
            .min_w(0.0)
            .truncate()
            .font(DirectionCTheme::mono_tabular(11.0, 400.0))
            .color(t.text_muted),
        )
        .child(
            text(format!("{deliv_label} · {comp_label}"))
                .key("active-mirror-stats")
                .w_full()
                .min_w(0.0)
                .truncate()
                .pt(4.0)
                .font(DirectionCTheme::sans(12.0, 400.0))
                .color(t.text_secondary),
        );

    root.child(project_card)
}

fn resolve_selected_static_layer(s: &ShellState) -> Option<(&str, &Page, &Layer)> {
    let sel_id = s.selected_static_layer_id()?;
    let (_, active, page) = s.active_static_page_ref()?;
    let layer = page.layers.iter().find(|l| l.id == sel_id)?;
    Some((active.composition_id.as_str(), page, layer))
}

fn view_layer_inspector(
    s: &ShellState,
    proj: &Project,
    comp_id: &str,
    page: &Page,
    layer: &Layer,
    text_metrics: &StaticTextMeasurements,
) -> El {
    let t = s.theme;
    let editable = !layer.locked;
    let effective_transform = s.effective_layer_transform_for_inspector(&layer.id, layer.transform);

    let (kind_label, kind_color) = match &layer.content {
        LayerKind::Image { .. } => (s.catalog.lookup("layers-kind-image"), t.status_ok),
        LayerKind::Text { .. } => (s.catalog.lookup("layers-kind-text"), t.accent_blush),
        LayerKind::Shape(_) => (s.catalog.lookup("layers-kind-shape"), t.text_secondary),
    };

    let cid_vis = comp_id.to_string();
    let pid_vis = page.id.clone();
    let lid_vis = layer.id.clone();
    let vis_label = if layer.visible {
        s.catalog.lookup("layers-action-hide")
    } else {
        s.catalog.lookup("layers-action-show")
    };
    let vis_btn = inspector_small_btn(
        "inspector-layer-vis-btn",
        vis_label,
        true,
        t,
        move |s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_toggle_layer_visibility(cid_vis.clone(), pid_vis.clone(), lid_vis.clone());
        },
    );

    let cid_lock = comp_id.to_string();
    let pid_lock = page.id.clone();
    let lid_lock = layer.id.clone();
    let lock_label = if layer.locked {
        s.catalog.lookup("layers-action-unlock")
    } else {
        s.catalog.lookup("layers-action-lock")
    };
    let lock_btn = inspector_small_btn(
        "inspector-layer-lock-btn",
        lock_label,
        true,
        t,
        move |s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_toggle_layer_lock(cid_lock.clone(), pid_lock.clone(), lid_lock.clone());
        },
    );

    let mut panel = col()
        .key("inspector-layer-section")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(layer.name.clone())
                                .key("inspector-layer-name")
                                .w_full()
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::sans(13.0, 600.0))
                                .color(t.text_primary),
                        )
                        .child(
                            text(kind_label)
                                .font(DirectionCTheme::sans(11.0, 500.0))
                                .color(kind_color),
                        ),
                )
                .child(row().gap(4.0).child(vis_btn).child(lock_btn)),
        );

    if layer.locked {
        panel = panel.child(
            text(s.catalog.lookup("inspector-layer-locked-hint"))
                .key("inspector-layer-locked-hint")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.0, 400.0))
                .color(t.text_muted),
        );
    }

    // Transform section
    let cid_reset = comp_id.to_string();
    let pid_reset = page.id.clone();
    let lid_reset = layer.id.clone();
    let reset_transform_btn = inspector_quiet_btn(
        "inspector-transform-reset-btn",
        s.catalog.lookup("inspector-reset-btn"),
        editable && effective_transform != Transform2D::identity(),
        t,
        move |s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_inspector_layer_transform(
                cid_reset.clone(),
                pid_reset.clone(),
                lid_reset.clone(),
                Transform2D::identity(),
            );
        },
    );

    let mut transform_col = col()
        .key("inspector-transform-group")
        .w_full()
        .min_w(0.0)
        .pt(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(section_heading(
                    s.catalog.lookup("inspector-transform-heading"),
                    t,
                ))
                .child(reset_transform_btn),
        );

    // X stepper
    {
        let (c1, p1, l1) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let (c2, p2, l2) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let tr_dec = Transform2D {
            x: effective_transform.x - STEP_POS_PX,
            ..effective_transform
        };
        let tr_inc = Transform2D {
            x: effective_transform.x + STEP_POS_PX,
            ..effective_transform
        };
        transform_col = transform_col.child(stepper_row(
            "inspector-pos-x",
            s.catalog.lookup("inspector-pos-x-label"),
            format!("{:.0} px", effective_transform.x),
            [editable; 2],
            t,
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_layer_transform(c1.clone(), p1.clone(), l1.clone(), tr_dec);
            },
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_layer_transform(c2.clone(), p2.clone(), l2.clone(), tr_inc);
            },
        ));
    }

    // Y stepper
    {
        let (c1, p1, l1) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let (c2, p2, l2) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let tr_dec = Transform2D {
            y: effective_transform.y - STEP_POS_PX,
            ..effective_transform
        };
        let tr_inc = Transform2D {
            y: effective_transform.y + STEP_POS_PX,
            ..effective_transform
        };
        transform_col = transform_col.child(stepper_row(
            "inspector-pos-y",
            s.catalog.lookup("inspector-pos-y-label"),
            format!("{:.0} px", effective_transform.y),
            [editable; 2],
            t,
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_layer_transform(c1.clone(), p1.clone(), l1.clone(), tr_dec);
            },
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_layer_transform(c2.clone(), p2.clone(), l2.clone(), tr_inc);
            },
        ));
    }

    // Scale stepper (uniform ±10%, larger or smaller also on a mirrored axis)
    {
        let (c1, p1, l1) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let (c2, p2, l2) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let sx_pct = (effective_transform.scale_x * 100.0).round() as i64;
        let sy_pct = (effective_transform.scale_y * 100.0).round() as i64;
        let scale_val = if sx_pct == sy_pct {
            format!("{sx_pct}%")
        } else {
            format!("{sx_pct}% × {sy_pct}%")
        };
        let tr_dec = Transform2D {
            scale_x: step_scale(effective_transform.scale_x, -STEP_SCALE_DELTA),
            scale_y: step_scale(effective_transform.scale_y, -STEP_SCALE_DELTA),
            ..effective_transform
        };
        let tr_inc = Transform2D {
            scale_x: step_scale(effective_transform.scale_x, STEP_SCALE_DELTA),
            scale_y: step_scale(effective_transform.scale_y, STEP_SCALE_DELTA),
            ..effective_transform
        };
        transform_col = transform_col.child(stepper_row(
            "inspector-scale",
            s.catalog.lookup("inspector-scale-label"),
            scale_val,
            [tr_dec, tr_inc].map(|next| editable && next != effective_transform),
            t,
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_layer_transform(c1.clone(), p1.clone(), l1.clone(), tr_dec);
            },
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_layer_transform(c2.clone(), p2.clone(), l2.clone(), tr_inc);
            },
        ));
    }

    // Rotation stepper (±15°)
    {
        let (c1, p1, l1) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let (c2, p2, l2) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let tr_dec = Transform2D {
            rotation_deg: normalize_rotation_deg(effective_transform.rotation_deg - STEP_ROT_DEG),
            ..effective_transform
        };
        let tr_inc = Transform2D {
            rotation_deg: normalize_rotation_deg(effective_transform.rotation_deg + STEP_ROT_DEG),
            ..effective_transform
        };
        transform_col = transform_col.child(stepper_row(
            "inspector-rotation",
            s.catalog.lookup("inspector-rotation-label"),
            format!("{:.0}°", effective_transform.rotation_deg),
            [editable; 2],
            t,
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_layer_transform(c1.clone(), p1.clone(), l1.clone(), tr_dec);
            },
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_layer_transform(c2.clone(), p2.clone(), l2.clone(), tr_inc);
            },
        ));
    }

    // Opacity stepper + visual meter
    {
        let (c1, p1, l1) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let (c2, p2, l2) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let bound = bound_variable(proj, comp_id, &page.id, &layer.id, LayerProperty::Opacity);
        let op = match &bound {
            Some((_, Some(VariableValue::Scalar(opacity)))) => *opacity,
            _ => layer.opacity,
        }
        .clamp(0.0, 1.0);
        let can_edit = editable && bound.is_none();
        let op_dec = (op - STEP_OPACITY_DELTA).max(0.0);
        let op_inc = (op + STEP_OPACITY_DELTA).min(1.0);
        let op_pct = (op * 100.0).round() as i64;
        transform_col = transform_col
            .child(stepper_row(
                "inspector-opacity",
                s.catalog.lookup("inspector-opacity-label"),
                format!("{op_pct}%"),
                [op_dec, op_inc].map(|next| can_edit && next != op),
                t,
                move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.trigger_inspector_layer_opacity(c1.clone(), p1.clone(), l1.clone(), op_dec);
                },
                move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.trigger_inspector_layer_opacity(c2.clone(), p2.clone(), l2.clone(), op_inc);
                },
            ))
            .child(opacity_meter("inspector-layer-opacity-meter", op, t))
            .children(bound_variable_row("inspector-opacity-var-row", s, bound));
    }

    panel = panel.child(transform_col);

    // Layer content details
    match &layer.content {
        LayerKind::Text {
            text: body,
            language,
            style,
        } => {
            let (c1, p1, l1) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
            let (c2, p2, l2) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
            let (b1, lang1, st1) = (body.clone(), language.clone(), style.clone());
            let (b2, lang2, st2) = (body.clone(), language.clone(), style.clone());
            let bound = |property| bound_variable(proj, comp_id, &page.id, &layer.id, property);
            let bound_body = bound(LayerProperty::TextContent);
            let bound_family = bound(LayerProperty::TextFontFamily);
            let bound_size = bound(LayerProperty::TextFontSize);
            let bound_color = bound(LayerProperty::TextColor);
            // Only what is shown comes from Variables. An edit starts from the Layer's own values.
            let shown_body = match &bound_body {
                Some((_, Some(VariableValue::String(text)))) => text,
                _ => body,
            };
            let shown_family = match &bound_family {
                Some((_, Some(VariableValue::Font(family)))) => family,
                _ => &style.font_family,
            };
            let shown_size = match &bound_size {
                Some((_, Some(VariableValue::Scalar(size)))) => *size,
                _ => style.font_size,
            };
            let shown_color = bound_color_value(&bound_color).unwrap_or(style.color);
            let size_is_editable = editable && bound_size.is_none();
            let fs_dec = (style.font_size - STEP_FONT_SIZE_PT).max(MIN_FONT_SIZE);
            let fs_inc = (style.font_size + STEP_FONT_SIZE_PT).min(MAX_FONT_SIZE);
            let swatch_color = doc_color_to_rune(shown_color);
            let overflow_summary = text_metrics
                .get(&layer.id)
                .and_then(|measured| measured.overflow)
                .map(|(overflow_x_px, overflow_y_px)| TextOverflowSummary {
                    overflow_x_px,
                    overflow_y_px,
                });

            let mut text_group = col()
                .key("inspector-text-group")
                .w_full()
                .min_w(0.0)
                .pt(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
                .gap(6.0)
                .child(section_heading(
                    s.catalog.lookup("inspector-text-heading"),
                    t,
                ));

            if let Some(summary) = overflow_summary {
                let mut detail_args = FluentArgs::new();
                detail_args.set("dx", summary.overflow_x_px.ceil() as i64);
                detail_args.set("dy", summary.overflow_y_px.ceil() as i64);
                let badge_title = s.catalog.lookup("inspector-text-overflow-badge");
                let badge_detail = s
                    .catalog
                    .lookup_args("inspector-text-overflow-detail", &detail_args);
                text_group = text_group.child(
                    col()
                        .key(INSPECTOR_TEXT_OVERFLOW_BADGE_KEY)
                        .w_full()
                        .min_w(0.0)
                        .px(8.0)
                        .py(6.0)
                        .fill(t.status_error_soft)
                        .gap(2.0)
                        .child(
                            text(badge_title)
                                .w_full()
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::sans(11.0, 600.0))
                                .color(t.text_primary),
                        )
                        .child(
                            text(badge_detail)
                                .w_full()
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::sans(11.0, 400.0))
                                .color(t.text_primary),
                        ),
                );
            }

            let text_group = text_group
                .child(kv_row(
                    s.catalog.lookup("inspector-font-family-label"),
                    shown_family.clone(),
                    false,
                    t,
                ))
                .children(bound_variable_row(
                    "inspector-font-family-var-row",
                    s,
                    bound_family,
                ))
                .child(stepper_row(
                    "inspector-font-size",
                    s.catalog.lookup("inspector-font-size-label"),
                    format!("{shown_size:.0} pt"),
                    [
                        size_is_editable && style.font_size > MIN_FONT_SIZE,
                        size_is_editable && style.font_size < MAX_FONT_SIZE,
                    ],
                    t,
                    move |s: &mut ShellState, tx: &mut Tx| {
                        tx.instant();
                        s.trigger_inspector_text_font_size(
                            c1.clone(),
                            p1.clone(),
                            l1.clone(),
                            b1.clone(),
                            lang1.clone(),
                            st1.clone(),
                            fs_dec,
                        );
                    },
                    move |s: &mut ShellState, tx: &mut Tx| {
                        tx.instant();
                        s.trigger_inspector_text_font_size(
                            c2.clone(),
                            p2.clone(),
                            l2.clone(),
                            b2.clone(),
                            lang2.clone(),
                            st2.clone(),
                            fs_inc,
                        );
                    },
                ))
                .children(bound_variable_row(
                    "inspector-font-size-var-row",
                    s,
                    bound_size,
                ))
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            text(s.catalog.lookup("inspector-color-label"))
                                .font(DirectionCTheme::sans(11.5, 400.0))
                                .color(t.text_secondary),
                        )
                        .child(
                            row()
                                .items_center()
                                .gap(6.0)
                                .child(
                                    el().size(14.0, 14.0)
                                        .fill(swatch_color)
                                        .border(1.0, t.border_strong)
                                        .a11y_hidden(),
                                )
                                .child(
                                    text(format_hex_rgba(shown_color))
                                        .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                                        .color(t.text_primary),
                                ),
                        ),
                )
                .children(bound_variable_row(
                    "inspector-text-color-var-row",
                    s,
                    bound_color,
                ))
                .child(kv_row(
                    s.catalog.lookup("inspector-language-label"),
                    language.clone(),
                    true,
                    t,
                ))
                .child(
                    el().w_full()
                        .min_w(0.0)
                        .px(8.0)
                        .py(6.0)
                        .fill(t.bg_surface)
                        .child(
                            text(shown_body.clone())
                                .w_full()
                                .min_w(0.0)
                                .wrap()
                                .wrap_anywhere()
                                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                                .color(t.accent_blush),
                        ),
                )
                .children(bound_variable_row(
                    "inspector-text-content-var-row",
                    s,
                    bound_body,
                ));
            panel = panel.child(text_group);
        }
        LayerKind::Image { media_id } => {
            let media_dims = proj.media.get(media_id).and_then(|m| {
                (m.width > 0 && m.height > 0).then(|| format!("{} × {} px", m.width, m.height))
            });
            let mut img_group = col()
                .key("inspector-image-group")
                .w_full()
                .min_w(0.0)
                .pt(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
                .gap(6.0)
                .child(section_heading(
                    s.catalog.lookup("inspector-media-heading"),
                    t,
                ))
                .child(kv_row(
                    s.catalog.lookup("inspector-media-id-label"),
                    media_id.clone(),
                    true,
                    t,
                ));
            if let Some(dims) = media_dims {
                img_group = img_group.child(kv_row(
                    s.catalog.lookup("inspector-dimensions-label"),
                    dims,
                    true,
                    t,
                ));
            }
            let matte_state = evaluate_remove_background_action(
                layer,
                s.has_matte_segment_tool(),
                s.has_active_matte_segment_job(),
            );
            if matte_state.visible {
                let req_opt = build_inspector_matte_segment_request(
                    comp_id,
                    &page.id,
                    layer,
                    MatteApplyMode::ReplaceLayerAsset,
                    None,
                );
                let remove_bg_btn = inspector_small_btn(
                    "inspector-remove-background-btn",
                    s.catalog.lookup("inspector-remove-background-button"),
                    matte_state.enabled && req_opt.is_some(),
                    t,
                    move |s: &mut ShellState, tx: &mut Tx| {
                        tx.instant();
                        if let Some(req) = req_opt.clone() {
                            s.trigger_start_matte_segment(req);
                        }
                    },
                );
                img_group = img_group.child(remove_bg_btn);
                if matte_state.disabled_reason != Some(RemoveBackgroundDisabledReason::LayerLocked)
                    && let Some(hint_key) = matte_state.hint_key()
                {
                    img_group = img_group.child(
                        text(s.catalog.lookup(hint_key))
                            .key("inspector-remove-background-hint")
                            .w_full()
                            .min_w(0.0)
                            .wrap()
                            .font(DirectionCTheme::sans(11.0, 400.0))
                            .color(t.text_muted),
                    );
                }
            }
            panel = panel.child(img_group);
        }
        LayerKind::Shape(shape) => {
            panel = panel.child(view_shape_inspector_group(
                s, proj, comp_id, page, layer, shape, editable,
            ));
        }
    }

    panel
}

fn shape_swatch_palette() -> [(&'static str, ColorRgba); 5] {
    [
        ("amber", ColorRgba::from_u8(231, 164, 59, 255)),
        ("coral", ColorRgba::from_u8(216, 100, 120, 255)),
        ("teal", ColorRgba::from_u8(140, 184, 197, 255)),
        ("cobalt", ColorRgba::from_u8(59, 130, 246, 255)),
        ("ink", ColorRgba::from_u8(245, 245, 250, 255)),
    ]
}

fn format_stroke_width_px(width: f32) -> String {
    if !width.is_finite() {
        return "1 px".to_string();
    }
    if width < 1.0 || (width - width.round()).abs() > 0.05 {
        format!("{width:.1} px")
    } else {
        format!("{width:.0} px")
    }
}

fn decrement_stroke_width_px(width: f32) -> f32 {
    if width > STEP_STROKE_WIDTH_PX {
        (width - STEP_STROKE_WIDTH_PX).max(0.5)
    } else {
        (width * 0.5).max(0.25).min(width)
    }
}

fn next_shape_fill_cycle(current: &ShapeFill) -> ShapeFill {
    match current {
        ShapeFill::None => ShapeFill::Solid(ColorRgba::from_u8(231, 164, 59, 255)),
        ShapeFill::Solid(c) => ShapeFill::LinearGradient {
            angle_deg: 0.0,
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: *c,
                },
                GradientStop {
                    offset: 1.0,
                    color: ColorRgba::from_u8(216, 100, 120, 255),
                },
            ],
        },
        ShapeFill::LinearGradient {
            angle_deg: _,
            stops: _,
        } => ShapeFill::None,
    }
}

/// The Variable that overrides a property of a Layer: its ID, and its value if it still exists.
type BoundVariable<'a> = (&'a str, Option<&'a VariableValue>);

fn bound_variable<'a>(
    proj: &'a Project,
    comp_id: &str,
    page_id: &str,
    layer_id: &str,
    property: LayerProperty,
) -> Option<BoundVariable<'a>> {
    let variable_id = proj.layer_binding(comp_id, page_id, layer_id, property)?;
    let value = proj.variables.get(variable_id).map(|v| &v.value);
    Some((variable_id.as_str(), value))
}

fn bound_color_value(bound: &Option<BoundVariable<'_>>) -> Option<ColorRgba> {
    match bound {
        Some((_, Some(VariableValue::Color(color)))) => Some(*color),
        _ => None,
    }
}

fn view_shape_inspector_group(
    s: &ShellState,
    proj: &Project,
    comp_id: &str,
    page: &Page,
    layer: &Layer,
    shape: &ShapeLayer,
    editable: bool,
) -> El {
    let t = s.theme;

    let (geom_name, geom_dims) = match &shape.geometry {
        ShapeGeometry::Rect {
            width,
            height,
            corner_radius: _,
        } => (
            s.catalog.lookup("inspector-shape-geom-rect"),
            format!("{width:.0} × {height:.0} px"),
        ),
        ShapeGeometry::Ellipse { width, height } => (
            s.catalog.lookup("inspector-shape-geom-ellipse"),
            format!("{width:.0} × {height:.0} px"),
        ),
        ShapeGeometry::Line { x2, y2 } => {
            let len = x2.hypot(*y2);
            (
                s.catalog.lookup("inspector-shape-geom-line"),
                format!("{len:.0} px"),
            )
        }
    };

    let mut shape_group = col()
        .key("inspector-shape-group")
        .w_full()
        .min_w(0.0)
        .pt(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .gap(6.0)
        .child(section_heading(
            s.catalog.lookup("inspector-shape-heading"),
            t,
        ))
        .child(kv_row(
            s.catalog.lookup("inspector-shape-geometry-label"),
            format!("{geom_name} · {geom_dims}"),
            true,
            t,
        ));

    // Fill readout + mode button + curated color swatches & gradient angle stepper (closed shapes).
    let is_line = matches!(shape.geometry, ShapeGeometry::Line { x2: _, y2: _ });
    if !is_line {
        let fill_bound = bound_variable(
            proj,
            comp_id,
            &page.id,
            &layer.id,
            LayerProperty::ShapeFillColor,
        );
        // A bound color replaces the whole fill, whatever its mode, so none of its controls apply.
        let fill_is_editable = editable && fill_bound.is_none();
        let shown_fill =
            bound_color_value(&fill_bound).map_or_else(|| shape.fill.clone(), ShapeFill::Solid);
        let (fill_mode_label, fill_hex, fill_swatch_a, fill_swatch_b) = match &shown_fill {
            ShapeFill::None => (
                s.catalog.lookup("inspector-shape-fill-none"),
                None,
                None,
                None,
            ),
            ShapeFill::Solid(c) => (
                s.catalog.lookup("inspector-shape-fill-solid"),
                Some(format_hex_rgba(*c)),
                Some(doc_color_to_rune(*c)),
                None,
            ),
            ShapeFill::LinearGradient {
                angle_deg: _,
                stops,
            } => {
                let first = stops.first().map(|st| doc_color_to_rune(st.color));
                let last = stops.last().map(|st| doc_color_to_rune(st.color));
                (
                    s.catalog.lookup("inspector-shape-fill-gradient"),
                    None,
                    first,
                    last,
                )
            }
        };

        let mut fill_value_row = row().min_w(0.0).items_center().gap(6.0);
        if let Some(ca) = fill_swatch_a {
            fill_value_row = fill_value_row.child(
                el().size(12.0, 12.0)
                    .fill(ca)
                    .border(1.0, t.border_strong)
                    .a11y_hidden(),
            );
        }
        if let Some(cb) = fill_swatch_b {
            fill_value_row = fill_value_row.child(
                el().size(12.0, 12.0)
                    .fill(cb)
                    .border(1.0, t.border_strong)
                    .a11y_hidden(),
            );
        }
        if let Some(hex) = fill_hex {
            fill_value_row = fill_value_row.child(
                text(hex)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                    .color(t.text_primary),
            );
        }
        let next_fill = next_shape_fill_cycle(&shape.fill);
        let (cf, pf, lf) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        fill_value_row = fill_value_row.child(inspector_small_btn(
            "inspector-shape-fill-cycle",
            fill_mode_label,
            fill_is_editable,
            t,
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_shape_fill(
                    cf.clone(),
                    pf.clone(),
                    lf.clone(),
                    next_fill.clone(),
                );
            },
        ));

        shape_group = shape_group.child(
            row()
                .key("inspector-shape-fill-row")
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(s.catalog.lookup("inspector-shape-fill-label"))
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.5, 400.0))
                        .color(t.text_secondary),
                )
                .child(fill_value_row),
        );

        shape_group = shape_group.children(bound_variable_row(
            "inspector-shape-fill-var-row",
            s,
            fill_bound,
        ));

        // Quick studio fill color swatches (updates Solid color or Gradient start stop).
        let current_fill = shape.fill.clone();
        let (cs, ps, ls) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        shape_group = shape_group.child(color_swatch_row(
            "inspector-shape-fill-swatches",
            "inspector-shape-fill-swatch",
            fill_is_editable,
            t,
            move |s, tx, swatch_color| {
                let target_fill = match &current_fill {
                    ShapeFill::LinearGradient { angle_deg, stops } => {
                        let mut next_stops = stops.clone();
                        if let Some(first) = next_stops.first_mut() {
                            first.color = swatch_color;
                        }
                        ShapeFill::LinearGradient {
                            angle_deg: *angle_deg,
                            stops: next_stops,
                        }
                    }
                    ShapeFill::None | ShapeFill::Solid(_) => ShapeFill::Solid(swatch_color),
                };
                tx.instant();
                if target_fill != current_fill {
                    s.trigger_inspector_shape_fill(cs.clone(), ps.clone(), ls.clone(), target_fill);
                }
            },
        ));

        if let ShapeFill::LinearGradient { angle_deg, stops } = &shown_fill {
            let dec_angle = (*angle_deg - 45.0).rem_euclid(360.0);
            let inc_angle = (*angle_deg + 45.0).rem_euclid(360.0);
            let dec_fill = ShapeFill::LinearGradient {
                angle_deg: dec_angle,
                stops: stops.clone(),
            };
            let inc_fill = ShapeFill::LinearGradient {
                angle_deg: inc_angle,
                stops: stops.clone(),
            };
            let (c1, p1, l1) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
            let (c2, p2, l2) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
            shape_group = shape_group.child(stepper_row(
                "inspector-shape-gradient-angle",
                s.catalog.lookup("inspector-shape-gradient-angle-label"),
                format!("{angle_deg:.0}°"),
                [editable; 2],
                t,
                move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.trigger_inspector_shape_fill(
                        c1.clone(),
                        p1.clone(),
                        l1.clone(),
                        dec_fill.clone(),
                    );
                },
                move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.trigger_inspector_shape_fill(
                        c2.clone(),
                        p2.clone(),
                        l2.clone(),
                        inc_fill.clone(),
                    );
                },
            ));
        }
    }

    // Stroke readout + toggle + color swatches + width stepper.
    let stroke_bound = bound_variable(
        proj,
        comp_id,
        &page.id,
        &layer.id,
        LayerProperty::ShapeStrokeColor,
    );
    let stroke_color_is_editable = editable && stroke_bound.is_none();
    let (stroke_btn_label, next_stroke_toggle, stroke_swatch) = match &shape.stroke {
        Some(st) => {
            let shown_color = bound_color_value(&stroke_bound).unwrap_or(st.color);
            (
                s.catalog.lookup("inspector-shape-stroke-clear"),
                ShapeStrokeUpdate::Clear,
                Some((doc_color_to_rune(shown_color), format_hex_rgba(shown_color))),
            )
        }
        None => (
            s.catalog.lookup("inspector-shape-stroke-add"),
            ShapeStrokeUpdate::Set {
                stroke: ShapeStroke {
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    width: 2.0,
                },
            },
            None,
        ),
    };
    let (cs, ps, ls) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
    let mut stroke_right = row().min_w(0.0).items_center().gap(6.0);
    if let Some((swatch_col, hex)) = stroke_swatch {
        stroke_right = stroke_right
            .child(
                el().size(12.0, 12.0)
                    .fill(swatch_col)
                    .border(1.0, t.border_strong)
                    .a11y_hidden(),
            )
            .child(
                text(hex)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                    .color(t.text_primary),
            );
    } else {
        stroke_right = stroke_right.child(
            text(s.catalog.lookup("inspector-shape-stroke-none"))
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 400.0))
                .color(t.text_muted),
        );
    }
    if !is_line || shape.stroke.is_none() {
        stroke_right = stroke_right.child(inspector_small_btn(
            "inspector-shape-stroke-toggle",
            stroke_btn_label,
            editable,
            t,
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_shape_stroke(
                    cs.clone(),
                    ps.clone(),
                    ls.clone(),
                    next_stroke_toggle.clone(),
                );
            },
        ));
    }

    shape_group = shape_group.child(
        row()
            .key("inspector-shape-stroke-row")
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(
                text(s.catalog.lookup("inspector-shape-stroke-label"))
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.5, 400.0))
                    .color(t.text_secondary),
            )
            .child(stroke_right),
    );

    shape_group = shape_group.children(bound_variable_row(
        "inspector-shape-stroke-var-row",
        s,
        stroke_bound,
    ));

    if let Some(st) = &shape.stroke {
        let stroke_width = st.width;
        let stroke_color = st.color;
        let (cs, ps, ls) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        shape_group = shape_group.child(color_swatch_row(
            "inspector-shape-stroke-swatches",
            "inspector-shape-stroke-swatch",
            stroke_color_is_editable,
            t,
            move |s, tx, swatch_color| {
                tx.instant();
                if swatch_color == stroke_color {
                    return;
                }
                s.trigger_inspector_shape_stroke(
                    cs.clone(),
                    ps.clone(),
                    ls.clone(),
                    ShapeStrokeUpdate::Set {
                        stroke: ShapeStroke {
                            color: swatch_color,
                            width: stroke_width,
                        },
                    },
                );
            },
        ));

        let (c1, p1, l1) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let (c2, p2, l2) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let next_widths = [
            decrement_stroke_width_px(st.width),
            (st.width + STEP_STROKE_WIDTH_PX).min(zonda_doc::MAX_SHAPE_STROKE_WIDTH),
        ];
        let [dec_stroke, inc_stroke] = next_widths.map(|width| ShapeStrokeUpdate::Set {
            stroke: ShapeStroke {
                color: st.color,
                width,
            },
        });
        shape_group = shape_group.child(stepper_row(
            "inspector-shape-stroke-width",
            s.catalog.lookup("inspector-shape-stroke-width-label"),
            format_stroke_width_px(st.width),
            next_widths.map(|next| editable && next != st.width),
            t,
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_shape_stroke(
                    c1.clone(),
                    p1.clone(),
                    l1.clone(),
                    dec_stroke.clone(),
                );
            },
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_shape_stroke(
                    c2.clone(),
                    p2.clone(),
                    l2.clone(),
                    inc_stroke.clone(),
                );
            },
        ));
    }

    // Corner radius stepper for Rect shapes.
    if let ShapeGeometry::Rect {
        width,
        height,
        corner_radius,
    } = &shape.geometry
    {
        let max_radius = (width.min(*height) * 0.5).max(0.0);
        // The renderer stops rounding here, so stepping starts from what is drawn.
        let corner_radius = corner_radius.min(max_radius);
        let dec_r = (corner_radius - STEP_CORNER_RADIUS_PX).max(0.0);
        let inc_r = (corner_radius + STEP_CORNER_RADIUS_PX).min(max_radius);
        let (c1, p1, l1) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        let (c2, p2, l2) = (comp_id.to_string(), page.id.clone(), layer.id.clone());
        shape_group = shape_group.child(stepper_row(
            "inspector-shape-corner-radius",
            s.catalog.lookup("inspector-shape-corner-radius-label"),
            format!("{corner_radius:.0} px"),
            [dec_r, inc_r].map(|next| editable && next != corner_radius),
            t,
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_shape_corner_radius(c1.clone(), p1.clone(), l1.clone(), dec_r);
            },
            move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_inspector_shape_corner_radius(c2.clone(), p2.clone(), l2.clone(), inc_r);
            },
        ));
    }

    shape_group
}

fn view_selected_clip_inspector(s: &ShellState, proj: &Project) -> Option<El> {
    let comp_id = s.active_composition_id()?;
    let comp = proj.compositions.get(&comp_id)?;
    let CompositionKind::Timed { timeline } = &comp.body else {
        return None;
    };
    let snapshot = build_timeline_snapshot(proj, &comp_id)?;
    let resolved = resolve_selected_clip(proj, &comp_id, s.selected_timeline_clip.as_ref())?;
    let (lane, sel) = snapshot.lanes.iter().find_map(|lane| {
        let clip = lane.clips.iter().find(|c| {
            c.track_id == resolved.track_id
                && c.clip_id == resolved.clip_id
                && c.is_audio == resolved.is_audio
        })?;
        Some((lane, clip))
    })?;
    let t = s.theme;

    let lane_kind_color = match sel.lane_kind {
        TimelineLaneKind::Video => t.status_ok,
        TimelineLaneKind::Overlay => t.accent_amber,
        TimelineLaneKind::Audio => t.accent_rose,
        TimelineLaneKind::Captions => t.accent_blush,
    };

    let track_name = lane
        .track_name
        .clone()
        .unwrap_or_else(|| sel.track_id.clone());

    let mut panel = col()
        .key("inspector-clip-section")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(sel.name.clone())
                        .key("inspector-clip-name")
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(13.0, 600.0))
                        .color(t.text_primary),
                )
                .child(
                    text(format!(
                        "{} · {track_name}",
                        s.catalog.lookup(sel.lane_kind.label_key())
                    ))
                    .font(DirectionCTheme::sans(11.0, 500.0))
                    .color(lane_kind_color),
                ),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .pt(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
                .gap(6.0)
                .child(section_heading(
                    s.catalog.lookup("inspector-timing-heading"),
                    t,
                ))
                .child(kv_row(
                    s.catalog.lookup("inspector-clip-in-label"),
                    format_timecode(sel.timeline_in),
                    true,
                    t,
                ))
                .child(kv_row(
                    s.catalog.lookup("inspector-clip-duration-label"),
                    format_timecode(sel.duration),
                    true,
                    t,
                ))
                .child(kv_row(
                    s.catalog.lookup("inspector-clip-source-in-label"),
                    format_timecode(sel.source_in),
                    true,
                    t,
                )),
        );

    if sel.is_audio {
        panel = panel.child(
            text(s.catalog.lookup("inspector-audio-readonly-hint"))
                .key("inspector-audio-readonly-hint")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.0, 400.0))
                .color(t.text_muted),
        );
    } else if let Some(clip) = timeline
        .tracks
        .iter()
        .find(|tr| tr.id == sel.track_id)
        .and_then(|tr| tr.clips.iter().find(|c| c.id == sel.clip_id))
    {
        let op = clip.opacity.clamp(0.0, 1.0);
        let op_dec = (op - STEP_OPACITY_DELTA).max(0.0);
        let op_inc = (op + STEP_OPACITY_DELTA).min(1.0);
        let op_pct = (op * 100.0).round() as i64;
        let (c1, tr1, cl1) = (comp_id.clone(), sel.track_id.clone(), sel.clip_id.clone());
        let (c2, tr2, cl2) = (comp_id, sel.track_id.clone(), sel.clip_id.clone());

        panel = panel
            .child(kv_row(
                s.catalog.lookup("inspector-clip-rate-label"),
                format!("{:.2}×", clip.playback_rate.to_f64()),
                true,
                t,
            ))
            .child(stepper_row(
                "inspector-clip-opacity",
                s.catalog.lookup("inspector-opacity-label"),
                format!("{op_pct}%"),
                [op_dec, op_inc].map(|next| next != op),
                t,
                move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.trigger_inspector_clip_opacity(c1.clone(), tr1.clone(), cl1.clone(), op_dec);
                },
                move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.trigger_inspector_clip_opacity(c2.clone(), tr2.clone(), cl2.clone(), op_inc);
                },
            ))
            .child(opacity_meter("inspector-clip-opacity-meter", op, t));
    }

    Some(panel)
}

fn view_active_context_inspector(s: &ShellState, proj: &Project) -> Option<El> {
    let t = s.theme;
    let deliv = s.active_deliverable_item();
    let comp_id = s.active_composition_id()?;
    let comp = proj.compositions.get(&comp_id)?;

    let mut panel = col()
        .key("inspector-context-section")
        .w_full()
        .min_w(0.0)
        .gap(8.0);

    if let Some(item) = deliv {
        let (kind_label, kind_color) = match item.kind {
            crate::deliverables::DeliverableCompositionKind::Static => {
                (s.catalog.lookup("deliverables-kind-static"), t.status_ok)
            }
            crate::deliverables::DeliverableCompositionKind::Timed => {
                (s.catalog.lookup("deliverables-kind-timed"), t.accent_rose)
            }
        };
        panel = panel.child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(item.name)
                        .key("inspector-deliverable-name")
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(13.0, 600.0))
                        .color(t.text_primary),
                )
                .child(
                    text(kind_label)
                        .font(DirectionCTheme::sans(11.0, 500.0))
                        .color(kind_color),
                ),
        );
    }

    match &comp.body {
        CompositionKind::Static { pages } => {
            if let Some((_, _, page)) = s.active_static_page_ref() {
                let swatch = doc_color_to_rune(page.background);
                panel = panel
                    .child(kv_row(
                        s.catalog.lookup("inspector-page-label"),
                        format!("{} ({}/{})", page.name, s.active_static_page_index() + 1, pages.len()),
                        false,
                        t,
                    ))
                    .child(kv_row(
                        s.catalog.lookup("inspector-dimensions-label"),
                        format!("{} × {} px", page.width, page.height),
                        true,
                        t,
                    ))
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .child(
                                text(s.catalog.lookup("inspector-background-label"))
                                    .font(DirectionCTheme::sans(11.5, 400.0))
                                    .color(t.text_secondary),
                            )
                            .child(
                                row()
                                    .items_center()
                                    .gap(6.0)
                                    .child(
                                        el().size(14.0, 14.0)
                                            .fill(swatch)
                                            .border(1.0, t.border_strong)
                                            .a11y_hidden(),
                                    )
                                    .child(
                                        text(format_hex_rgba(page.background))
                                            .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                                            .color(t.text_primary),
                                    ),
                            ),
                    )
                    .child(
                        text(s.catalog.lookup("inspector-select-layer-hint"))
                            .w_full()
                            .min_w(0.0)
                            .wrap()
                            .font(DirectionCTheme::sans(11.0, 400.0))
                            .color(t.text_muted),
                    );
            }
        }
        CompositionKind::Timed { timeline } => {
            panel = panel
                .child(kv_row(
                    s.catalog.lookup("inspector-dimensions-label"),
                    format!("{} × {} px", timeline.width, timeline.height),
                    true,
                    t,
                ))
                .child(kv_row(
                    s.catalog.lookup("inspector-clip-duration-label"),
                    format_timecode(timeline.duration),
                    true,
                    t,
                ))
                .child(kv_row(
                    s.catalog.lookup("inspector-fps-label"),
                    format_frame_rate(timeline.frame_rate),
                    true,
                    t,
                ));
        }
    }

    Some(panel)
}

fn section_heading(label: String, t: DirectionCTheme) -> El {
    text(label)
        .font(DirectionCTheme::sans(11.0, 600.0))
        .color(t.text_muted)
}

fn kv_row(label: String, value: String, mono: bool, t: DirectionCTheme) -> El {
    let val_font = if mono {
        DirectionCTheme::mono_tabular(10.5, 500.0)
    } else {
        DirectionCTheme::sans(11.5, 500.0)
    };
    row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(label)
                .font(DirectionCTheme::sans(11.5, 400.0))
                .color(t.text_secondary),
        )
        .child(
            text(value)
                .min_w(0.0)
                .truncate()
                .font(val_font)
                .color(t.text_primary),
        )
}

/// A value between "−" and "+" buttons. `enabled` is `[dec, inc]`: a button whose press would
/// change nothing, for example at a limit, should be disabled so it adds no undo step.
fn stepper_row<FDec, FInc>(
    key_prefix: &str,
    label: String,
    value: String,
    enabled: [bool; 2],
    t: DirectionCTheme,
    on_dec: FDec,
    on_inc: FInc,
) -> El
where
    FDec: Fn(&mut ShellState, &mut Tx) + 'static,
    FInc: Fn(&mut ShellState, &mut Tx) + 'static,
{
    let [can_dec, can_inc] = enabled;
    let dec_btn = inspector_small_btn(
        format!("{key_prefix}-dec"),
        "−".to_string(),
        can_dec,
        t,
        on_dec,
    );
    let inc_btn = inspector_small_btn(
        format!("{key_prefix}-inc"),
        "+".to_string(),
        can_inc,
        t,
        on_inc,
    );
    let value_well = el()
        .key(format!("{key_prefix}-value"))
        .min_w(72.0)
        .h(24.0)
        .px(8.0)
        .fill(t.bg_surface)
        .center()
        .child(
            text(value)
                .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                .color(if can_dec || can_inc {
                    t.text_primary
                } else {
                    t.text_muted
                }),
        );

    row()
        .key(format!("{key_prefix}-row"))
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(label)
                .font(DirectionCTheme::sans(11.5, 400.0))
                .color(t.text_secondary),
        )
        .child(
            row()
                .items_center()
                .gap(4.0)
                .child(dec_btn)
                .child(value_well)
                .child(inc_btn),
        )
}

fn opacity_meter(key: &str, opacity: f32, t: DirectionCTheme) -> El {
    let clamped = opacity.clamp(0.0, 1.0);
    let fill_w = (clamped * 200.0).round();
    el().key(key)
        .w(200.0)
        .h(4.0)
        .fill(t.bg_surface)
        .a11y_hidden()
        .child(el().w(fill_w).h(4.0).fill(t.accent_amber))
}

fn inspector_small_btn<F>(
    key: impl Into<String>,
    label: String,
    enabled: bool,
    t: DirectionCTheme,
    on_press: F,
) -> El
where
    F: Fn(&mut ShellState, &mut Tx) + 'static,
{
    let base = el()
        .key(key.into())
        .role("button")
        .label(label.clone())
        .h(24.0)
        .px(8.0)
        .center()
        .motion(Spring::NONE);
    if enabled {
        base.focusable(true)
            .fill(t.bg_surface_raised)
            .hover_fill(t.bg_surface_hover)
            .on_press(on_press)
            .child(
                text(label)
                    .font(DirectionCTheme::sans(11.5, 500.0))
                    .color(t.text_primary),
            )
    } else {
        base.fill(t.bg_canvas).child(
            text(label)
                .font(DirectionCTheme::sans(11.5, 500.0))
                .color(t.text_muted),
        )
    }
}

fn inspector_quiet_btn<F>(
    key: impl Into<String>,
    label: String,
    enabled: bool,
    t: DirectionCTheme,
    on_press: F,
) -> El
where
    F: Fn(&mut ShellState, &mut Tx) + 'static,
{
    let base = el()
        .key(key.into())
        .role("button")
        .label(label.clone())
        .h(24.0)
        .px(6.0)
        .center()
        .motion(Spring::NONE);
    if enabled {
        base.focusable(true)
            .hover_fill(t.bg_surface_hover)
            .on_press(on_press)
            .child(
                text(label)
                    .font(DirectionCTheme::sans(11.0, 500.0))
                    .color(t.text_secondary),
            )
    } else {
        base.child(
            text(label)
                .font(DirectionCTheme::sans(11.0, 500.0))
                .color(t.text_muted),
        )
    }
}

/// Names the Variable that overrides the property shown above, or nothing when none does.
fn bound_variable_row(
    key: &'static str,
    s: &ShellState,
    bound: Option<BoundVariable<'_>>,
) -> Option<El> {
    let t = s.theme;
    let resolved_col = bound_color_value(&bound);
    let (var_id, _) = bound?;
    let mut var_right = row().min_w(0.0).items_center().gap(6.0);
    if let Some(col_rgba) = resolved_col {
        var_right = var_right.child(
            el().size(10.0, 10.0)
                .fill(doc_color_to_rune(col_rgba))
                .border(1.0, t.border_strong)
                .a11y_hidden(),
        );
    }
    var_right = var_right.child(
        text(var_id.to_string())
            .min_w(0.0)
            .truncate()
            .font(DirectionCTheme::mono_tabular(10.5, 500.0))
            .color(t.text_secondary),
    );
    let bound_row = row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(s.catalog.lookup("inspector-shape-var-bound-label"))
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 400.0))
                .color(t.text_muted),
        )
        .child(var_right);
    Some(bound_row)
}

fn color_swatch_row<F>(
    row_key: &'static str,
    swatch_key_prefix: &'static str,
    enabled: bool,
    t: DirectionCTheme,
    on_pick: F,
) -> El
where
    F: Fn(&mut ShellState, &mut Tx, ColorRgba) + Clone + 'static,
{
    let mut swatches = row()
        .key(row_key)
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_end()
        .gap(6.0);
    for (swatch_name, swatch_color) in shape_swatch_palette() {
        let mut swatch_el = el()
            .key(format!("{swatch_key_prefix}-{swatch_name}"))
            .role("button")
            .label(format_hex_rgba(swatch_color))
            .focusable(enabled)
            .size(16.0, 16.0)
            .fill(doc_color_to_rune(swatch_color))
            .border(
                1.0,
                if enabled {
                    t.border_strong
                } else {
                    t.border_subtle
                },
            );
        if enabled {
            let pick = on_pick.clone();
            swatch_el = swatch_el.on_press(move |s: &mut ShellState, tx: &mut Tx| {
                pick(s, tx, swatch_color);
            });
        }
        swatches = swatches.child(swatch_el);
    }
    swatches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_tx_builders_clamp_and_reject_non_finite_values() {
        assert!(
            build_inspector_transform_tx(
                "comp-1",
                "page-1",
                "layer-1",
                Transform2D {
                    x: f32::NAN,
                    ..Transform2D::identity()
                },
                "Transform".to_string(),
            )
            .is_none()
        );

        let tx = build_inspector_transform_tx(
            "comp-1",
            "page-1",
            "layer-1",
            Transform2D {
                x: 40.0,
                y: -20.0,
                scale_x: -0.001,
                scale_y: 999.0,
                rotation_deg: 270.0,
            },
            "Transform".to_string(),
        )
        .expect("valid transform tx");
        match tx.commands.first() {
            Some(Command::TransformLayer { transform, .. }) => {
                assert_eq!((transform.scale_x, transform.scale_y), (-0.001, 999.0));
                assert!((transform.rotation_deg - (-90.0)).abs() < 1e-6);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        assert!(
            build_inspector_layer_opacity_tx(
                "comp-1",
                "page-1",
                "layer-1",
                f32::INFINITY,
                "Opacity".to_string(),
            )
            .is_none()
        );
        let op_tx = build_inspector_layer_opacity_tx(
            "comp-1",
            "page-1",
            "layer-1",
            1.4,
            "Opacity".to_string(),
        )
        .expect("clamped opacity tx");
        match op_tx.commands.first() {
            Some(Command::UpdateLayer { opacity, .. }) => assert_eq!(*opacity, Some(1.0)),
            other => panic!("unexpected command: {other:?}"),
        }

        let clip_tx = build_inspector_clip_opacity_tx(
            "comp-1",
            "track-1",
            "clip-1",
            -0.5,
            "Clip opacity".to_string(),
        )
        .expect("clamped clip opacity tx");
        match clip_tx.commands.first() {
            Some(Command::UpdateClip { opacity, .. }) => assert_eq!(*opacity, Some(0.0)),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn stepping_a_scale_keeps_its_sign_and_never_moves_the_wrong_way() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
        assert!(near(step_scale(1.0, 0.1), 1.1));
        assert!(near(step_scale(-1.0, 0.1), -1.1));
        assert!(near(step_scale(-1.0, -0.1), -0.9));
        // Stops at the limits without crossing zero.
        assert_eq!(step_scale(-0.1, -0.1), -MIN_LAYER_SCALE);
        assert_eq!(step_scale(63.95, 0.1), MAX_LAYER_SCALE);
        assert_eq!(step_scale(-MAX_LAYER_SCALE, 0.1), -MAX_LAYER_SCALE);
        // Already past a limit: stays, or comes back towards it.
        assert_eq!(step_scale(-0.01, -0.1), -0.01);
        assert_eq!(step_scale(100.0, 0.1), 100.0);
        assert!(near(step_scale(100.0, -0.1), 99.9));
        assert!(near(step_scale(-0.01, 0.1), -0.11));
    }

    #[test]
    fn subpixel_stroke_width_formats_accurately_and_decrements_monotonically() {
        assert_eq!(format_stroke_width_px(0.5), "0.5 px");
        assert_eq!(format_stroke_width_px(2.5), "2.5 px");
        assert_eq!(format_stroke_width_px(3.0), "3 px");
        let dec = decrement_stroke_width_px(0.5);
        assert!(dec > 0.0 && dec <= 0.5, "decrement must never increase sub-pixel width: {dec}");
        assert!((decrement_stroke_width_px(3.0) - 2.0).abs() < 1e-6);
    }
}

use std::collections::BTreeMap;

use zonda_doc::{
    ColorRgba, CompositionKind, EvaluatedLayer, EvaluatedScene, EvaluatedTextLayer,
    EvaluatedVisualSource, Layer, LayerKind, LayerProperty, Page, Project, ShapeFill,
    ShapeGeometry, ShapeLayer, TextMeasurement, TextStyle, Transform2D, VariableValue,
};
use zonda_proto::{
    Command, LayoutDiagnostic, LayoutDiagnosticsConfig, Transaction,
    evaluate_scene_layout_diagnostics,
};
use zonda_render::ProjectFonts;

use crate::viewport::{
    MAX_VIEWPORT_ZOOM, MIN_VIEWPORT_ZOOM, fit_canvas_rect_in_slot_with_zoom_and_pan,
};

/// Minimum allowed absolute layer scale factor along either axis during interactive scaling.
pub const MIN_LAYER_SCALE: f32 = 0.05;
/// Maximum allowed absolute layer scale factor along either axis during interactive scaling.
pub const MAX_LAYER_SCALE: f32 = 64.0;
/// Default pointer hit radius (in logical points) around a selected Layer's corner scale handles.
pub const DEFAULT_HANDLE_HIT_RADIUS: f32 = 12.0;
/// Minimum transform delta required on pointer release to commit a `TransformLayer` Transaction.
pub const DRAG_COMMIT_EPSILON: f32 = 1e-3;

/// How far (in canvas pixels) from a thin line or outline a click still picks it.
const SHAPE_PICK_HALO_PX: f64 = 4.0;

/// Visual square size (in logical points) of each rendered corner scale handle.
pub const SELECTION_HANDLE_SIZE: f32 = 10.0;

/// Stable Rune element keys for the active Layer selection overlay.
pub const SELECTION_BOUNDS_KEY: &str = "canvas-selection-bounds";
pub const SELECTION_READOUT_KEY: &str = "canvas-selection-readout";

/// Stable Rune element key prefix for dynamic scaling text safe-margin frames.
pub const TEXT_SAFE_MARGIN_FRAME_KEY_PREFIX: &str = "canvas-text-safe-margin-";
/// Stable Rune element key prefix for text-overflow warning badges on the canvas.
pub const TEXT_SAFE_MARGIN_BADGE_KEY_PREFIX: &str = "canvas-text-overflow-badge-";
/// Proportional safe-margin pad around a Text layer as a fraction of its font size.
pub const TEXT_SAFE_MARGIN_FONT_RATIO: f32 = 0.25;
/// Minimum safe-margin frame pad in canvas pixels on either axis.
pub const MIN_TEXT_SAFE_MARGIN_CANVAS_PX: f32 = 6.0;

/// Returns the deterministic Rune element key for a Text layer's safe-margin indicator frame.
pub fn text_safe_margin_frame_key(layer_id: &str) -> String {
    format!("{TEXT_SAFE_MARGIN_FRAME_KEY_PREFIX}{layer_id}")
}

/// Returns the deterministic Rune element key for a Text layer's canvas overflow warning badge.
pub fn text_overflow_badge_key(layer_id: &str) -> String {
    format!("{TEXT_SAFE_MARGIN_BADGE_KEY_PREFIX}{layer_id}")
}

/// Visual status of a Text layer's dynamic scaling safe-margin frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextSafeMarginStatus {
    Normal,
    OverflowWarning,
}

/// Slot-local and canvas-space geometry for a Text layer's proportional safe-margin frame and
/// overflow warning state.
#[derive(Clone, Debug, PartialEq)]
pub struct TextSafeMarginOverlay {
    pub layer_id: String,
    pub layer_name: String,
    pub text_bounds_canvas: [f32; 4],
    pub safe_margin_canvas: [f32; 4],
    pub frame_slot_local: [f32; 4],
    pub rotation_deg: f32,
    pub status: TextSafeMarginStatus,
    pub overflow_x_px: f32,
    pub overflow_y_px: f32,
}

/// Corner scale handle of a selected [`Layer`] bounding box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScaleHandle {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ScaleHandle {
    /// Canonical corner ordering matching [`LayerBounds::corners`].
    pub const ALL: [Self; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    /// Index into [`LayerBounds::corners`].
    pub const fn corner_index(self) -> usize {
        match self {
            Self::TopLeft => 0,
            Self::TopRight => 1,
            Self::BottomLeft => 2,
            Self::BottomRight => 3,
        }
    }

    /// Signed local-axis direction `(+1/-1, +1/-1)` from layer center to this corner.
    pub const fn axis_signs(self) -> (f64, f64) {
        match self {
            Self::TopLeft => (-1.0, -1.0),
            Self::TopRight => (1.0, -1.0),
            Self::BottomLeft => (-1.0, 1.0),
            Self::BottomRight => (1.0, 1.0),
        }
    }

    /// Stable Rune element key for this corner handle.
    pub const fn element_key(self) -> &'static str {
        match self {
            Self::TopLeft => "canvas-handle-top-left",
            Self::TopRight => "canvas-handle-top-right",
            Self::BottomLeft => "canvas-handle-bottom-left",
            Self::BottomRight => "canvas-handle-bottom-right",
        }
    }

    /// Fluent `.ftl` key for this corner handle's accessible label.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::TopLeft => "canvas-handle-top-left-label",
            Self::TopRight => "canvas-handle-top-right-label",
            Self::BottomLeft => "canvas-handle-bottom-left-label",
            Self::BottomRight => "canvas-handle-bottom-right-label",
        }
    }
}

/// Active direct-manipulation gesture mode on the static GPU canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragMode {
    Move,
    Scale(ScaleHandle),
}

/// Snapshot of Rune's live `EffectSite` pass origin and scale captured during GPU compositing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportEffectSiteMetrics {
    pub pass_origin: [f32; 2],
    pub scale: f32,
}

/// Bidirectional coordinate transform mapping between viewport window logical space, slot-local
/// logical space, isolated render-pass device pixels (`EffectSite::origin` + `scale`), and
/// Composition canvas space, accounting for letterboxing, zoom, and pan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasViewportTransform {
    pub slot_rect: [f32; 4],
    pub fitted_rect: [f32; 4],
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub zoom: f32,
    pub pan: [f32; 2],
    pub pass_origin: [f32; 2],
    pub scale: f32,
}

impl CanvasViewportTransform {
    /// Builds a default 1× fit-to-viewport transform (`zoom = 1.0`, `pan = [0, 0]`,
    /// `pass_origin = [0, 0]`, `scale = 1.0`) matching [`fit_canvas_rect_in_slot`].
    pub fn fit(slot_rect: [f32; 4], canvas_width: u32, canvas_height: u32) -> Option<Self> {
        Self::new(
            slot_rect,
            canvas_width,
            canvas_height,
            1.0,
            [0.0, 0.0],
            [0.0, 0.0],
            1.0,
        )
    }

    /// Builds a full viewport coordinate transform with explicit zoom, pan, isolated render-pass
    /// `EffectSite::origin` (`pass_origin`), and display `scale` (device pixels per logical point).
    pub fn new(
        slot_rect: [f32; 4],
        canvas_width: u32,
        canvas_height: u32,
        zoom: f32,
        pan: [f32; 2],
        pass_origin: [f32; 2],
        scale: f32,
    ) -> Option<Self> {
        if !zoom.is_finite() || zoom <= 0.0 {
            return None;
        }
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let [pan_x, pan_y] = pan;
        let [orig_x, orig_y] = pass_origin;
        if !pan_x.is_finite() || !pan_y.is_finite() || !orig_x.is_finite() || !orig_y.is_finite() {
            return None;
        }

        let clamped_zoom = zoom.clamp(MIN_VIEWPORT_ZOOM, MAX_VIEWPORT_ZOOM);
        let fitted_rect = fit_canvas_rect_in_slot_with_zoom_and_pan(
            slot_rect,
            canvas_width,
            canvas_height,
            clamped_zoom,
            pan,
        )?;

        Some(Self {
            slot_rect,
            fitted_rect,
            canvas_width,
            canvas_height,
            zoom: clamped_zoom,
            pan,
            pass_origin,
            scale,
        })
    }

    /// Maps a point in window logical points into Composition canvas pixel coordinates.
    pub fn viewport_to_canvas(&self, point: [f32; 2]) -> Option<[f32; 2]> {
        let [px, py] = point;
        if !px.is_finite() || !py.is_finite() {
            return None;
        }
        let [fx, fy, fw, fh] = self.fitted_rect;
        if fw <= 0.0 || fh <= 0.0 || self.canvas_width == 0 || self.canvas_height == 0 {
            return None;
        }
        let cx = ((f64::from(px) - f64::from(fx)) / f64::from(fw)) * f64::from(self.canvas_width);
        let cy = ((f64::from(py) - f64::from(fy)) / f64::from(fh)) * f64::from(self.canvas_height);
        let cx = cx as f32;
        let cy = cy as f32;
        if !cx.is_finite() || !cy.is_finite() {
            return None;
        }
        Some([cx, cy])
    }

    /// Maps a Composition canvas pixel coordinate into window logical points.
    pub fn canvas_to_viewport(&self, point: [f32; 2]) -> Option<[f32; 2]> {
        let [cx, cy] = point;
        if !cx.is_finite() || !cy.is_finite() {
            return None;
        }
        if self.canvas_width == 0 || self.canvas_height == 0 {
            return None;
        }
        let [fx, fy, fw, fh] = self.fitted_rect;
        let vx = f64::from(fx) + (f64::from(cx) / f64::from(self.canvas_width)) * f64::from(fw);
        let vy = f64::from(fy) + (f64::from(cy) / f64::from(self.canvas_height)) * f64::from(fh);
        let vx = vx as f32;
        let vy = vy as f32;
        if !vx.is_finite() || !vy.is_finite() {
            return None;
        }
        Some([vx, vy])
    }

    /// Maps a slot-local logical point (`Drag::x`, `Drag::y`) into Composition canvas pixels.
    pub fn slot_local_to_canvas(&self, local_point: [f32; 2]) -> Option<[f32; 2]> {
        let [lx, ly] = local_point;
        if !lx.is_finite() || !ly.is_finite() {
            return None;
        }
        let [sx, sy, _, _] = self.slot_rect;
        self.viewport_to_canvas([sx + lx, sy + ly])
    }

    /// Maps a Composition canvas pixel coordinate into slot-local logical points.
    pub fn canvas_to_slot_local(&self, canvas_point: [f32; 2]) -> Option<[f32; 2]> {
        let [vx, vy] = self.canvas_to_viewport(canvas_point)?;
        let [sx, sy, _, _] = self.slot_rect;
        let lx = vx - sx;
        let ly = vy - sy;
        if !lx.is_finite() || !ly.is_finite() {
            return None;
        }
        Some([lx, ly])
    }

    /// Maps an isolated render-pass device pixel point (accounting for `EffectSite::origin` and
    /// `EffectSite::scale`) into Composition canvas pixel coordinates.
    pub fn pass_device_to_canvas(&self, pass_point: [f32; 2]) -> Option<[f32; 2]> {
        let [px, py] = pass_point;
        if !px.is_finite() || !py.is_finite() || !self.scale.is_finite() || self.scale <= 0.0 {
            return None;
        }
        let [ox, oy] = self.pass_origin;
        let vx = ((f64::from(px) + f64::from(ox)) / f64::from(self.scale)) as f32;
        let vy = ((f64::from(py) + f64::from(oy)) / f64::from(self.scale)) as f32;
        self.viewport_to_canvas([vx, vy])
    }

    /// Maps a Composition canvas pixel coordinate into isolated render-pass device pixels
    /// (accounting for `EffectSite::origin` and `EffectSite::scale`).
    pub fn canvas_to_pass_device(&self, canvas_point: [f32; 2]) -> Option<[f32; 2]> {
        let [vx, vy] = self.canvas_to_viewport(canvas_point)?;
        let [ox, oy] = self.pass_origin;
        let px = (f64::from(vx) * f64::from(self.scale) - f64::from(ox)) as f32;
        let py = (f64::from(vy) * f64::from(self.scale) - f64::from(oy)) as f32;
        if !px.is_finite() || !py.is_finite() {
            return None;
        }
        Some([px, py])
    }

    /// Converts a logical viewport pointer delta (`Drag::dx`, `Drag::dy`) into a Composition
    /// canvas pixel delta.
    pub fn viewport_delta_to_canvas(&self, delta: [f32; 2]) -> Option<[f32; 2]> {
        let [dx, dy] = delta;
        if !dx.is_finite() || !dy.is_finite() {
            return None;
        }
        let [_, _, fw, fh] = self.fitted_rect;
        if fw <= 0.0 || fh <= 0.0 || self.canvas_width == 0 || self.canvas_height == 0 {
            return None;
        }
        let dcx = (f64::from(dx) / f64::from(fw)) * f64::from(self.canvas_width);
        let dcy = (f64::from(dy) / f64::from(fh)) * f64::from(self.canvas_height);
        let dcx = dcx as f32;
        let dcy = dcy as f32;
        if !dcx.is_finite() || !dcy.is_finite() {
            return None;
        }
        Some([dcx, dcy])
    }

    /// Converts a Composition-space rectangle `[x, y, w, h]` into a slot-local logical rectangle.
    pub fn canvas_rect_to_slot_local(&self, canvas_rect: [f32; 4]) -> Option<[f32; 4]> {
        let [x, y, w, h] = canvas_rect;
        if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w < 0.0 || h < 0.0
        {
            return None;
        }
        let [x0, y0] = self.canvas_to_slot_local([x, y])?;
        let [x1, y1] = self.canvas_to_slot_local([x + w, y + h])?;
        let rw = x1 - x0;
        let rh = y1 - y0;
        if !rw.is_finite() || !rh.is_finite() {
            return None;
        }
        Some([x0, y0, rw, rh])
    }
}

/// Oriented corner positions and axis-aligned bounding box of a [`Layer`] in Composition space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerBounds {
    pub natural_width: f32,
    pub natural_height: f32,
    pub aabb: [f32; 4],
    /// Corner positions in Composition space ordered `[TopLeft, TopRight, BottomLeft, BottomRight]`.
    pub corners: [[f32; 2]; 4],
}

/// Live in-flight drag gesture state (Move or Corner Scale) kept locally in `zonda-ui` without
/// committing intermediate daemon Transactions.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveLayerDrag {
    pub composition_id: String,
    pub page_id: String,
    pub layer_id: String,
    pub mode: DragMode,
    pub natural_size: [f32; 2],
    pub start_canvas_point: [f32; 2],
    pub start_transform: Transform2D,
    pub preview_transform: Transform2D,
    pub moved: bool,
}

/// Result produced when an interactive canvas drag gesture ends or cancels.
#[derive(Clone, Debug, PartialEq)]
pub enum DragCommitOutcome {
    Commit {
        layer_id: String,
        transform: Transform2D,
        transaction: Transaction,
    },
    NoOp,
    Cancelled,
}

/// State machine coordinating Layer selection, live drag-move/scale previews, and single-commit
/// atomic `Transaction` generation on pointer release.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasManipulationState {
    pub selected_layer_id: Option<String>,
    pub active_drag: Option<ActiveLayerDrag>,
}

impl CanvasManipulationState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn selected_layer_id(&self) -> Option<&str> {
        self.selected_layer_id.as_deref()
    }

    pub fn is_dragging(&self) -> bool {
        self.active_drag.is_some()
    }

    pub fn active_drag(&self) -> Option<&ActiveLayerDrag> {
        self.active_drag.as_ref()
    }

    pub fn preview_transform_for(&self, layer_id: &str) -> Option<Transform2D> {
        let drag = self.active_drag.as_ref()?;
        if drag.layer_id == layer_id {
            Some(drag.preview_transform)
        } else {
            None
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected_layer_id = None;
        self.active_drag = None;
    }

    /// Selects a visible, unlocked [`Layer`] by ID on `page` (for example from the Left Sidebar
    /// Layers tree), cancelling any in-flight drag. Clears selection and returns `false` when the
    /// target Layer is missing, hidden, locked, or carries an invalid transform.
    pub fn select_layer(&mut self, page: &Page, layer_id: &str) -> bool {
        self.active_drag = None;
        let valid = page
            .layers
            .iter()
            .find(|layer| layer.id == layer_id)
            .is_some_and(|layer| {
                layer.visible && !layer.locked && layer.transform.validate().is_ok()
            });
        if valid {
            self.selected_layer_id = Some(layer_id.to_string());
            true
        } else {
            self.selected_layer_id = None;
            false
        }
    }

    /// Reconciles selection and active drag state against an updated [`Page`] mirror snapshot,
    /// clearing selection whenever the Layer is removed, hidden, or locked.
    pub fn sync_with_page(&mut self, page: &Page) {
        if let Some(sel_id) = self.selected_layer_id.as_deref() {
            let valid = page
                .layers
                .iter()
                .find(|layer| layer.id == sel_id)
                .is_some_and(|layer| layer.visible && !layer.locked);
            if !valid {
                self.selected_layer_id = None;
                self.active_drag = None;
            }
        }
        if let Some(drag) = self.active_drag.as_ref() {
            let valid = drag.page_id == page.id
                && page
                    .layers
                    .iter()
                    .find(|layer| layer.id == drag.layer_id)
                    .is_some_and(|layer| layer.visible && !layer.locked);
            if !valid {
                self.active_drag = None;
            }
        }
    }

    /// Handles a primary pointer press in Composition space: hit-tests visible, unlocked Layers
    /// back-to-front (topmost first), updates selection, and arms a `DragMode::Move` gesture.
    ///
    /// Clicking empty canvas or a locked/hidden region clears selection and starts no drag.
    pub fn pointer_down(
        &mut self,
        project: &Project,
        composition_id: &str,
        page: &Page,
        canvas_point: [f32; 2],
    ) -> Option<String> {
        self.active_drag = None;
        let [px, py] = canvas_point;
        if !px.is_finite() || !py.is_finite() {
            self.selected_layer_id = None;
            return None;
        }

        let Some(hit_id) = hit_test_layer_at_canvas_point_in_composition(
            project,
            Some(composition_id),
            page,
            canvas_point,
        ) else {
            self.selected_layer_id = None;
            return None;
        };

        let Some(layer) = page.layers.iter().find(|l| l.id == hit_id) else {
            self.selected_layer_id = None;
            return None;
        };
        if !layer.visible || layer.locked || layer.transform.validate().is_err() {
            self.selected_layer_id = None;
            return None;
        }
        let Some(natural_size) =
            layer_natural_size_for_page(project, Some(composition_id), &page.id, layer)
        else {
            self.selected_layer_id = None;
            return None;
        };

        self.selected_layer_id = Some(hit_id.clone());
        self.active_drag = Some(ActiveLayerDrag {
            composition_id: composition_id.to_string(),
            page_id: page.id.clone(),
            layer_id: hit_id.clone(),
            mode: DragMode::Move,
            natural_size,
            start_canvas_point: canvas_point,
            start_transform: layer.transform,
            preview_transform: layer.transform,
            moved: false,
        });
        Some(hit_id)
    }

    /// Begins an interactive corner-handle scale gesture for `layer_id`, strictly rejecting
    /// missing, hidden, locked, or invalid Layers.
    pub fn begin_scale_handle_drag(
        &mut self,
        project: &Project,
        composition_id: &str,
        page: &Page,
        layer_id: &str,
        handle: ScaleHandle,
        canvas_point: [f32; 2],
    ) -> bool {
        let [px, py] = canvas_point;
        if !px.is_finite() || !py.is_finite() {
            return false;
        }
        let Some(layer) = page.layers.iter().find(|l| l.id == layer_id) else {
            return false;
        };
        if !layer.visible || layer.locked || layer.transform.validate().is_err() {
            return false;
        }
        let Some(natural_size) =
            layer_natural_size_for_page(project, Some(composition_id), &page.id, layer)
        else {
            return false;
        };

        self.selected_layer_id = Some(layer.id.clone());
        self.active_drag = Some(ActiveLayerDrag {
            composition_id: composition_id.to_string(),
            page_id: page.id.clone(),
            layer_id: layer.id.clone(),
            mode: DragMode::Scale(handle),
            natural_size,
            start_canvas_point: canvas_point,
            start_transform: layer.transform,
            preview_transform: layer.transform,
            moved: false,
        });
        true
    }

    /// Updates the live preview [`Transform2D`] for the active drag gesture without emitting any
    /// daemon Transaction. Non-finite coordinates are safely ignored without corrupting state.
    pub fn pointer_move(&mut self, canvas_point: [f32; 2]) -> Option<Transform2D> {
        let [px, py] = canvas_point;
        if !px.is_finite() || !py.is_finite() {
            return None;
        }
        let drag = self.active_drag.as_mut()?;
        let delta = [
            px - drag.start_canvas_point[0],
            py - drag.start_canvas_point[1],
        ];
        let next = match drag.mode {
            DragMode::Move => compute_moved_transform(drag.start_transform, delta)?,
            DragMode::Scale(handle) => {
                compute_scaled_transform(drag.start_transform, drag.natural_size, handle, delta)?
            }
        };
        drag.preview_transform = next;
        drag.moved = transform_exceeds_epsilon(drag.start_transform, next);
        Some(next)
    }

    /// Completes the active drag gesture, emitting exactly one atomic `TransformLayer`
    /// [`Transaction`] if and only if the final transform differs from the pre-drag transform
    /// beyond [`DRAG_COMMIT_EPSILON`].
    pub fn pointer_up(&mut self, tx_label: String) -> DragCommitOutcome {
        let Some(drag) = self.active_drag.take() else {
            return DragCommitOutcome::NoOp;
        };
        if !transform_exceeds_epsilon(drag.start_transform, drag.preview_transform) {
            return DragCommitOutcome::NoOp;
        }
        let Some(transaction) = build_transform_layer_transaction(
            &drag.composition_id,
            &drag.page_id,
            &drag.layer_id,
            drag.preview_transform,
            tx_label,
        ) else {
            return DragCommitOutcome::NoOp;
        };
        DragCommitOutcome::Commit {
            layer_id: drag.layer_id,
            transform: drag.preview_transform,
            transaction,
        }
    }

    /// Cancels an active drag (e.g. on Escape or focus loss), reverting live preview state and
    /// committing zero Transactions.
    pub fn cancel_drag(&mut self) -> DragCommitOutcome {
        if self.active_drag.take().is_some() {
            DragCommitOutcome::Cancelled
        } else {
            DragCommitOutcome::NoOp
        }
    }
}

/// Overlay geometry computed in slot-local logical points for rendering the active Layer's
/// selection frame, 4 corner scale handles, and coordinate/scale readout.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectedLayerOverlay {
    pub layer_id: String,
    pub layer_name: String,
    pub transform: Transform2D,
    pub bounds_slot_local: [f32; 4],
    pub oriented_rect_slot_local: [f32; 4],
    pub handle_centers_slot_local: [(ScaleHandle, [f32; 2]); 4],
}

/// Computes the slot-local logical overlay geometry for the currently selected visible, unlocked
/// [`Layer`] (incorporating any live drag preview or pending commit transform override).
pub fn compute_selected_layer_overlay(
    project: &Project,
    page: &Page,
    selected_layer_id: &str,
    transform_override: Option<Transform2D>,
    viewport: &CanvasViewportTransform,
) -> Option<SelectedLayerOverlay> {
    compute_selected_layer_overlay_with_size(
        project,
        page,
        selected_layer_id,
        transform_override,
        viewport,
        None,
    )
}

pub(crate) fn compute_selected_layer_overlay_with_size(
    project: &Project,
    page: &Page,
    selected_layer_id: &str,
    transform_override: Option<Transform2D>,
    viewport: &CanvasViewportTransform,
    precomputed_natural_size: Option<[f32; 2]>,
) -> Option<SelectedLayerOverlay> {
    let layer = page.layers.iter().find(|l| l.id == selected_layer_id)?;
    if !layer.visible || layer.locked {
        return None;
    }
    let effective_transform = transform_override.unwrap_or(layer.transform);
    let natural_size = precomputed_natural_size.or_else(|| {
        let comp_id = find_composition_id_for_page(project, page);
        layer_natural_size_for_page(project, comp_id, &page.id, layer)
    })?;
    let bounds = compute_layer_bounds(natural_size, effective_transform)?;
    let bounds_slot_local = viewport.canvas_rect_to_slot_local(bounds.aabb)?;

    let [nat_w, nat_h] = natural_size;
    let half_w = 0.5 * f64::from(nat_w) * f64::from(effective_transform.scale_x.abs());
    let half_h = 0.5 * f64::from(nat_h) * f64::from(effective_transform.scale_y.abs());
    let cx = f64::from(effective_transform.x);
    let cy = f64::from(effective_transform.y);
    let min_x = cx - half_w;
    let min_y = cy - half_h;
    let max_x = cx + half_w;
    let max_y = cy + half_h;
    let unrotated_canvas_rect = [
        min_x as f32,
        min_y as f32,
        (max_x - min_x) as f32,
        (max_y - min_y) as f32,
    ];
    let oriented_rect_slot_local = viewport.canvas_rect_to_slot_local(unrotated_canvas_rect)?;

    let [c_tl, c_tr, c_bl, c_br] = bounds.corners;
    let p_tl = viewport.canvas_to_slot_local(c_tl)?;
    let p_tr = viewport.canvas_to_slot_local(c_tr)?;
    let p_bl = viewport.canvas_to_slot_local(c_bl)?;
    let p_br = viewport.canvas_to_slot_local(c_br)?;

    Some(SelectedLayerOverlay {
        layer_id: layer.id.clone(),
        layer_name: layer.name.clone(),
        transform: effective_transform,
        bounds_slot_local,
        oriented_rect_slot_local,
        handle_centers_slot_local: [
            (ScaleHandle::TopLeft, p_tl),
            (ScaleHandle::TopRight, p_tr),
            (ScaleHandle::BottomLeft, p_bl),
            (ScaleHandle::BottomRight, p_br),
        ],
    })
}

/// Cached single-pass Parley measurement and overflow evaluation for a visible static Text layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EvaluatedTextMeasurement {
    pub natural_size: [f32; 2],
    pub resolved_font_size: f32,
    pub overflow: Option<(f32, f32)>,
}

/// Per-frame map of visible Text layer measurements keyed by `layer_id`, computed once per
/// `view()` rebuild and shared across safe-margin overlays, selection bounds, and the Inspector.
pub(crate) type StaticTextMeasurements = BTreeMap<String, EvaluatedTextMeasurement>;

struct ResolvedTextLayer {
    text: String,
    language: String,
    style: TextStyle,
    opacity: f32,
}

fn find_composition_id_for_page<'a>(project: &'a Project, page: &Page) -> Option<&'a str> {
    for (comp_id, comp) in &project.compositions {
        if let CompositionKind::Static { pages } = &comp.body
            && pages.iter().any(|p| std::ptr::eq(p, page))
        {
            return Some(comp_id.as_str());
        }
    }
    let mut exact_match: Option<&'a str> = None;
    for (comp_id, comp) in &project.compositions {
        if let CompositionKind::Static { pages } = &comp.body
            && pages.iter().any(|p| p == page)
        {
            if exact_match.is_some() {
                return None;
            }
            exact_match = Some(comp_id.as_str());
        }
    }
    if exact_match.is_some() {
        return exact_match;
    }

    let mut id_match: Option<&'a str> = None;
    for (comp_id, comp) in &project.compositions {
        if let CompositionKind::Static { pages } = &comp.body
            && pages.iter().any(|p| p.id == page.id)
        {
            if id_match.is_some() {
                return None;
            }
            id_match = Some(comp_id.as_str());
        }
    }
    id_match
}

fn resolve_text_layer_with_bindings(
    project: &Project,
    composition_id: Option<&str>,
    page_id: &str,
    layer: &Layer,
) -> Option<ResolvedTextLayer> {
    if !layer.visible {
        return None;
    }
    let LayerKind::Text {
        text,
        language,
        style,
    } = &layer.content
    else {
        return None;
    };

    let mut resolved_opacity = layer.opacity;
    let mut resolved_text = text.clone();
    let mut resolved_style = style.clone();

    if let Some(comp_id) = composition_id {
        if let Some(var_id) =
            project.layer_binding(comp_id, page_id, &layer.id, LayerProperty::Opacity)
            && let Some(var) = project.variables.get(var_id)
            && let VariableValue::Scalar(op) = var.value
        {
            resolved_opacity = op;
        }
        if let Some(var_id) =
            project.layer_binding(comp_id, page_id, &layer.id, LayerProperty::TextContent)
            && let Some(var) = project.variables.get(var_id)
            && let VariableValue::String(ref bound_text) = var.value
        {
            resolved_text = bound_text.clone();
        }
        if let Some(var_id) =
            project.layer_binding(comp_id, page_id, &layer.id, LayerProperty::TextFontFamily)
            && let Some(var) = project.variables.get(var_id)
            && let VariableValue::Font(ref bound_family) = var.value
        {
            resolved_style.font_family = bound_family.clone();
        }
        if let Some(var_id) =
            project.layer_binding(comp_id, page_id, &layer.id, LayerProperty::TextFontSize)
            && let Some(var) = project.variables.get(var_id)
            && let VariableValue::Scalar(bound_size) = var.value
        {
            resolved_style.font_size = bound_size;
        }
    }

    if !resolved_opacity.is_finite() || resolved_opacity <= 0.0 || resolved_opacity > 1.0 {
        return None;
    }
    if resolved_style.validate().is_err() {
        return None;
    }

    Some(ResolvedTextLayer {
        text: resolved_text,
        language: language.clone(),
        style: resolved_style,
        opacity: resolved_opacity,
    })
}

fn estimate_text_natural_size_fallback(text: &str, style: &TextStyle) -> Option<[f32; 2]> {
    if !style.font_size.is_finite() || style.font_size <= 0.0 {
        return None;
    }
    let font_size = style.font_size;
    let char_advance = font_size * 0.6;
    let line_height = font_size * 1.25;

    let chars_per_line = match style.max_width {
        Some(max_w) if max_w.is_finite() && max_w > 0.0 => {
            Some((max_w / char_advance).floor().max(1.0) as usize)
        }
        _ => None,
    };

    let mut max_chars: usize = 1;
    let mut explicit_line_count: usize = 0;
    let mut wrapped_lines: usize = 0;
    for line in text.lines() {
        let char_count = line.chars().count();
        max_chars = max_chars.max(char_count);
        explicit_line_count += 1;
        if let Some(cpl) = chars_per_line {
            wrapped_lines += char_count.max(1).div_ceil(cpl).max(1);
        }
    }
    if explicit_line_count == 0 {
        explicit_line_count = 1;
        if chars_per_line.is_some() {
            wrapped_lines = 1;
        }
    }

    let raw_width = (max_chars as f32 * char_advance).max(font_size);
    let (width, total_lines) = match style.max_width {
        Some(max_w) if max_w.is_finite() && max_w > 0.0 => {
            (raw_width.min(max_w).max(font_size), wrapped_lines.max(1))
        }
        _ => (raw_width, explicit_line_count),
    };
    let height = (total_lines as f32 * line_height).max(font_size);
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some([width, height])
}

fn measure_resolved_text_natural_size(
    text: &str,
    language: &str,
    style: &TextStyle,
    fonts: &ProjectFonts,
) -> Option<[f32; 2]> {
    if !style.font_size.is_finite() || style.font_size <= 0.0 {
        return None;
    }
    // Only the size matters here: agents get the fallback from the layout diagnostics.
    if let Ok(TextMeasurement {
        size: [w, h],
        visual_bounds: _,
        font_fallback: _,
    }) = zonda_render::measure_text(text, language, style, fonts)
        && w.is_finite()
        && h.is_finite()
        && w > 0.0
        && h > 0.0
    {
        if text.trim().is_empty() {
            return Some([w.max(1.0), h.max(1.0)]);
        }
        return Some([w, h]);
    }
    estimate_text_natural_size_fallback(text, style)
}

pub(crate) fn layer_natural_size_for_page(
    project: &Project,
    composition_id: Option<&str>,
    page_id: &str,
    layer: &Layer,
) -> Option<[f32; 2]> {
    let fonts = ProjectFonts::already_loaded(project);
    natural_size_with_fonts(project, composition_id, page_id, layer, &fonts)
}

/// [`layer_natural_size_for_page`] for callers that measure several layers.
fn natural_size_with_fonts(
    project: &Project,
    composition_id: Option<&str>,
    page_id: &str,
    layer: &Layer,
    fonts: &ProjectFonts,
) -> Option<[f32; 2]> {
    match &layer.content {
        LayerKind::Image { media_id } => {
            let media = project.media.get(media_id)?;
            if media.width == 0 || media.height == 0 {
                return None;
            }
            Some([media.width as f32, media.height as f32])
        }
        LayerKind::Shape(_) => layer_natural_size(project, layer),
        LayerKind::Text { .. } => {
            let resolved =
                resolve_text_layer_with_bindings(project, composition_id, page_id, layer)?;
            measure_resolved_text_natural_size(
                &resolved.text,
                &resolved.language,
                &resolved.style,
                fonts,
            )
        }
    }
}

/// Evaluates deterministic Parley-backed natural bounds and text overflow deltas
/// `(overflow_x_px, overflow_y_px)` for a single visible Text [`Layer`] on `page`, resolving any
/// bound `Project` Variables and shaping with Parley at most once.
pub(crate) fn evaluate_single_text_layer_overflow(
    project: &Project,
    composition_id: Option<&str>,
    page: &Page,
    layer: &Layer,
    effective_transform: Transform2D,
    fonts: &ProjectFonts,
) -> Option<EvaluatedTextMeasurement> {
    if effective_transform.validate().is_err()
        || effective_transform.scale_x.abs() <= 0.0
        || effective_transform.scale_y.abs() <= 0.0
    {
        return None;
    }
    let comp_id = composition_id.or_else(|| find_composition_id_for_page(project, page));
    let resolved = resolve_text_layer_with_bindings(project, comp_id, &page.id, layer)?;
    let resolved_font_size = resolved.style.font_size;

    if resolved.text.trim().is_empty() {
        let natural_size = measure_resolved_text_natural_size(
            &resolved.text,
            &resolved.language,
            &resolved.style,
            fonts,
        )?;
        return Some(EvaluatedTextMeasurement {
            natural_size,
            resolved_font_size,
            overflow: None,
        });
    }

    let measured_result = zonda_render::measure_text(
        &resolved.text,
        &resolved.language,
        &resolved.style,
        fonts,
    );
    let (natural_size, parley_ok) = match measured_result {
        Ok(TextMeasurement {
            size: [w, h],
            visual_bounds: _,
            font_fallback: _,
        }) if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 =>
        {
            ([w, h], true)
        }
        _ => (
            estimate_text_natural_size_fallback(&resolved.text, &resolved.style)?,
            false,
        ),
    };

    let overflow = if parley_ok {
        let scene = EvaluatedScene {
            time_ticks: 0,
            composition_id: comp_id.unwrap_or("ui-preview").to_string(),
            page_id: page.id.clone(),
            canvas_width: page.width,
            canvas_height: page.height,
            output_width: page.width,
            output_height: page.height,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![EvaluatedLayer::Text(EvaluatedTextLayer {
                layer_id: layer.id.clone(),
                text: resolved.text,
                language: resolved.language,
                style: resolved.style,
                transform: effective_transform,
                opacity: resolved.opacity,
            })],
        };
        let config = LayoutDiagnosticsConfig::default();
        evaluate_scene_layout_diagnostics(&scene, &config, |_, _, _| Ok(natural_size))
            .ok()
            .and_then(|report| {
                report.diagnostics.into_iter().find_map(|diag| match diag {
                    LayoutDiagnostic::TextOverflow {
                        layer_id,
                        overflow_x_px,
                        overflow_y_px,
                    } if layer_id == layer.id => Some((overflow_x_px, overflow_y_px)),
                    LayoutDiagnostic::TextOverflow { .. }
                    | LayoutDiagnostic::OutOfBounds { .. }
                    | LayoutDiagnostic::SafeZoneViolation { .. }
                    | LayoutDiagnostic::TextShapeCollision { .. }
                    | LayoutDiagnostic::FontFallback { .. } => None,
                })
            })
    } else {
        None
    };

    Some(EvaluatedTextMeasurement {
        natural_size,
        resolved_font_size,
        overflow,
    })
}

/// Measures every visible Text [`Layer`] on `page` once (resolving `Project` Variable bindings)
/// so canvas overlays, selection bounds, and the Inspector reuse a single Parley shaping pass.
pub(crate) fn measure_page_text_layers(
    project: &Project,
    composition_id: Option<&str>,
    page: &Page,
    transform_override: Option<(&str, Transform2D)>,
) -> StaticTextMeasurements {
    let comp_id = composition_id.or_else(|| find_composition_id_for_page(project, page));
    let fonts = ProjectFonts::already_loaded(project);
    let mut measurements = StaticTextMeasurements::new();
    for layer in &page.layers {
        if !matches!(layer.content, LayerKind::Text { .. }) {
            continue;
        }
        let effective_transform = transform_override
            .and_then(|(id, tr)| (id == layer.id).then_some(tr))
            .unwrap_or(layer.transform);
        if let Some(m) = evaluate_single_text_layer_overflow(
            project,
            comp_id,
            page,
            layer,
            effective_transform,
            &fonts,
        ) {
            measurements.insert(layer.id.clone(), m);
        }
    }
    measurements
}

pub(crate) fn compute_text_safe_margin_overlays_from_measurements(
    page: &Page,
    selected_layer_id: Option<&str>,
    transform_override: Option<(&str, Transform2D)>,
    viewport: &CanvasViewportTransform,
    measurements: &StaticTextMeasurements,
) -> Vec<TextSafeMarginOverlay> {
    let mut overlays = Vec::new();
    for layer in &page.layers {
        let Some(measured) = measurements.get(&layer.id) else {
            continue;
        };
        let effective_transform = transform_override
            .and_then(|(id, tr)| (id == layer.id).then_some(tr))
            .unwrap_or(layer.transform);
        if effective_transform.validate().is_err()
            || effective_transform.scale_x.abs() <= 0.0
            || effective_transform.scale_y.abs() <= 0.0
        {
            continue;
        }

        let is_selected = selected_layer_id == Some(layer.id.as_str());
        if !is_selected && measured.overflow.is_none() {
            continue;
        }

        let [nat_w, nat_h] = measured.natural_size;
        let half_w = 0.5 * f64::from(nat_w) * f64::from(effective_transform.scale_x.abs());
        let half_h = 0.5 * f64::from(nat_h) * f64::from(effective_transform.scale_y.abs());
        let cx = f64::from(effective_transform.x);
        let cy = f64::from(effective_transform.y);
        let text_bounds_canvas = [
            (cx - half_w) as f32,
            (cy - half_h) as f32,
            (2.0 * half_w) as f32,
            (2.0 * half_h) as f32,
        ];
        if !text_bounds_canvas.iter().all(|v| v.is_finite()) {
            continue;
        }

        let pad_x = (measured.resolved_font_size
            * TEXT_SAFE_MARGIN_FONT_RATIO
            * effective_transform.scale_x.abs())
        .max(MIN_TEXT_SAFE_MARGIN_CANVAS_PX);
        let pad_y = (measured.resolved_font_size
            * TEXT_SAFE_MARGIN_FONT_RATIO
            * effective_transform.scale_y.abs())
        .max(MIN_TEXT_SAFE_MARGIN_CANVAS_PX);
        let safe_margin_canvas = [
            text_bounds_canvas[0] - pad_x,
            text_bounds_canvas[1] - pad_y,
            text_bounds_canvas[2] + 2.0 * pad_x,
            text_bounds_canvas[3] + 2.0 * pad_y,
        ];
        let Some(frame_slot_local) = viewport.canvas_rect_to_slot_local(safe_margin_canvas) else {
            continue;
        };

        let (status, overflow_x_px, overflow_y_px) = match measured.overflow {
            Some((dx, dy)) => (TextSafeMarginStatus::OverflowWarning, dx, dy),
            None => (TextSafeMarginStatus::Normal, 0.0, 0.0),
        };

        overlays.push(TextSafeMarginOverlay {
            layer_id: layer.id.clone(),
            layer_name: layer.name.clone(),
            text_bounds_canvas,
            safe_margin_canvas,
            frame_slot_local,
            rotation_deg: effective_transform.rotation_deg,
            status,
            overflow_x_px,
            overflow_y_px,
        });
    }
    overlays
}

/// Computes dynamic scaling text safe-margin indicator overlays in slot-local logical points for
/// every visible Text [`Layer`] on `page` that is either currently selected or actively
/// overflowing its text box / safe text margin.
pub fn compute_text_safe_margin_overlays(
    project: &Project,
    page: &Page,
    selected_layer_id: Option<&str>,
    transform_override: Option<(&str, Transform2D)>,
    viewport: &CanvasViewportTransform,
) -> Vec<TextSafeMarginOverlay> {
    let measurements = measure_page_text_layers(project, None, page, transform_override);
    compute_text_safe_margin_overlays_from_measurements(
        page,
        selected_layer_id,
        transform_override,
        viewport,
        &measurements,
    )
}

/// Resolves the unscaled natural width and height (in Composition pixels) of a [`Layer`].
pub fn layer_natural_size(project: &Project, layer: &Layer) -> Option<[f32; 2]> {
    match &layer.content {
        LayerKind::Image { media_id } => {
            let media = project.media.get(media_id)?;
            if media.width == 0 || media.height == 0 {
                return None;
            }
            Some([media.width as f32, media.height as f32])
        }
        LayerKind::Shape(shape) => match &shape.geometry {
            ShapeGeometry::Rect {
                width,
                height,
                corner_radius: _,
            }
            | ShapeGeometry::Ellipse { width, height } => {
                if width.is_finite() && height.is_finite() && *width > 0.0 && *height > 0.0 {
                    Some([*width, *height])
                } else {
                    None
                }
            }
            ShapeGeometry::Line { x2, y2 } => {
                if !x2.is_finite() || !y2.is_finite() || (*x2 == 0.0 && *y2 == 0.0) {
                    return None;
                }
                let pad = shape
                    .stroke
                    .as_ref()
                    .map(|s| s.width)
                    .filter(|w| w.is_finite() && *w > 0.0)
                    .unwrap_or(8.0)
                    .max(8.0);
                Some([x2.abs().max(pad), y2.abs().max(pad)])
            }
        },
        LayerKind::Text {
            text,
            language,
            style,
        } => measure_resolved_text_natural_size(
            text,
            language,
            style,
            &ProjectFonts::already_loaded(project),
        ),
    }
}

/// Computes the oriented corner coordinates and axis-aligned bounding box of a Layer in
/// Composition space using the exact same transform convention as `zonda-render`.
pub fn compute_layer_bounds(natural_size: [f32; 2], transform: Transform2D) -> Option<LayerBounds> {
    let [nw, nh] = natural_size;
    if !nw.is_finite() || !nh.is_finite() || nw <= 0.0 || nh <= 0.0 {
        return None;
    }
    transform.validate().ok()?;

    let Transform2D {
        x,
        y,
        scale_x,
        scale_y,
        rotation_deg,
    } = transform;

    let half_w = 0.5 * f64::from(nw) * f64::from(scale_x.abs());
    let half_h = 0.5 * f64::from(nh) * f64::from(scale_y.abs());
    if !half_w.is_finite() || !half_h.is_finite() {
        return None;
    }

    let (sin_t, cos_t) = exact_sin_cos_deg(f64::from(rotation_deg));
    let cx = f64::from(x);
    let cy = f64::from(y);

    let local_corners = [
        (-half_w, -half_h),
        (half_w, -half_h),
        (-half_w, half_h),
        (half_w, half_h),
    ];

    let mut corners = [[0.0_f32; 2]; 4];
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for (dst, (lx, ly)) in corners.iter_mut().zip(local_corners) {
        let px = cx + (lx * cos_t - ly * sin_t);
        let py = cy + (lx * sin_t + ly * cos_t);
        let px_f32 = px as f32;
        let py_f32 = py as f32;
        if !px.is_finite() || !py.is_finite() || !px_f32.is_finite() || !py_f32.is_finite() {
            return None;
        }
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
        *dst = [px_f32, py_f32];
    }

    let aabb = [
        min_x as f32,
        min_y as f32,
        (max_x - min_x) as f32,
        (max_y - min_y) as f32,
    ];
    if !aabb.iter().all(|v| v.is_finite()) {
        return None;
    }

    Some(LayerBounds {
        natural_width: nw,
        natural_height: nh,
        aabb,
        corners,
    })
}

/// Hit-tests all [`Layer`]s on `page` in front-to-back order (topmost painter order first),
/// strictly skipping hidden (`!layer.visible`) and locked (`layer.locked`) Layers.
pub fn hit_test_layer_at_canvas_point(
    project: &Project,
    page: &Page,
    canvas_point: [f32; 2],
) -> Option<String> {
    let comp_id = find_composition_id_for_page(project, page);
    hit_test_layer_at_canvas_point_in_composition(project, comp_id, page, canvas_point)
}

fn hit_test_layer_at_canvas_point_in_composition(
    project: &Project,
    composition_id: Option<&str>,
    page: &Page,
    canvas_point: [f32; 2],
) -> Option<String> {
    let [px, py] = canvas_point;
    if !px.is_finite() || !py.is_finite() {
        return None;
    }

    let fonts = ProjectFonts::already_loaded(project);
    for layer in page.layers.iter().rev() {
        if !layer.visible || layer.locked {
            continue;
        }
        if layer.transform.validate().is_err() {
            continue;
        }
        let Some([nw, nh]) =
            natural_size_with_fonts(project, composition_id, &page.id, layer, &fonts)
        else {
            continue;
        };
        let Transform2D {
            x,
            y,
            scale_x,
            scale_y,
            rotation_deg,
        } = layer.transform;
        let half_w = 0.5 * f64::from(nw) * f64::from(scale_x.abs());
        let half_h = 0.5 * f64::from(nh) * f64::from(scale_y.abs());
        if !half_w.is_finite() || !half_h.is_finite() || half_w <= 0.0 || half_h <= 0.0 {
            continue;
        }

        let dx = f64::from(px) - f64::from(x);
        let dy = f64::from(py) - f64::from(y);
        let (sin_t, cos_t) = exact_sin_cos_deg(f64::from(rotation_deg));
        // Inverse rotate by -rotation_deg into layer-local space
        let lx = dx * cos_t + dy * sin_t;
        let ly = -dx * sin_t + dy * cos_t;

        if let LayerKind::Shape(shape) = &layer.content
            && let ShapeGeometry::Line { x2, y2 } = &shape.geometry
        {
            // Evaluate local-space point-to-segment distance against the rendered stroke capsule
            // (matching `shape.wgsl`) plus a small canvas-space pick halo for thin lines so
            // anisotropic scaling never inflates the hit target perpendicular to the segment.
            let sx = f64::from(scale_x);
            let sy = f64::from(scale_y);
            let ux = lx / sx;
            let uy = ly / sy;
            let half_x = 0.5 * f64::from(*x2);
            let half_y = 0.5 * f64::from(*y2);
            let pax = ux + half_x;
            let pay = uy + half_y;
            let bax = f64::from(*x2);
            let bay = f64::from(*y2);
            let denom = (bax * bax + bay * bay).max(1e-6);
            let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
            let local_dist = (pax - bax * h).hypot(pay - bay * h);
            let stroke_half = shape
                .stroke
                .as_ref()
                .map(|s| 0.5 * f64::from(s.width))
                .filter(|w| w.is_finite() && *w > 0.0)
                .unwrap_or(0.0);
            if local_dist <= stroke_half {
                return Some(layer.id.clone());
            }
            let ax = -half_x * sx;
            let ay = -half_y * sy;
            let wbax = bax * sx;
            let wbay = bay * sy;
            let wdenom = (wbax * wbax + wbay * wbay).max(1e-6);
            let wh = (((lx - ax) * wbax + (ly - ay) * wbay) / wdenom).clamp(0.0, 1.0);
            let world_dist = ((lx - ax) - wbax * wh).hypot((ly - ay) - wbay * wh);
            if world_dist <= SHAPE_PICK_HALO_PX {
                return Some(layer.id.clone());
            }
            continue;
        }

        let hit = match &layer.content {
            LayerKind::Shape(shape) => {
                let fill_is_bound = composition_id.is_some_and(|comp_id| {
                    project
                        .layer_binding(comp_id, &page.id, &layer.id, LayerProperty::ShapeFillColor)
                        .is_some()
                });
                closed_shape_is_hit(shape, fill_is_bound, [lx, ly], [scale_x, scale_y])
            }
            LayerKind::Image { .. } | LayerKind::Text { .. } => {
                lx.abs() <= half_w && ly.abs() <= half_h
            }
        };
        if hit {
            return Some(layer.id.clone());
        }
    }

    None
}

/// Whether a Rect or Ellipse is drawn at `point`, given in canvas pixels from the Layer's center
/// with its rotation undone. Uses the distance functions of `shape.wgsl`, so a click lands on what
/// the renderer draws, stroke included.
///
/// Without a fill the middle is transparent and clicks fall through it. Like for a thin line, the
/// first [`SHAPE_PICK_HALO_PX`] inside an outline count too, so that it can be grabbed.
fn closed_shape_is_hit(
    shape: &ShapeLayer,
    fill_is_bound: bool,
    point: [f64; 2],
    scale: [f32; 2],
) -> bool {
    let (sx, sy) = (f64::from(scale[0]), f64::from(scale[1]));
    let (x, y) = (point[0] / sx, point[1] / sy);
    let distance = match shape.geometry {
        ShapeGeometry::Rect {
            width,
            height,
            corner_radius,
        } => {
            let (half_w, half_h) = (0.5 * f64::from(width), 0.5 * f64::from(height));
            let radius = f64::from(corner_radius).min(half_w.min(half_h)).max(0.0);
            let (qx, qy) = (x.abs() - (half_w - radius), y.abs() - (half_h - radius));
            qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
        }
        ShapeGeometry::Ellipse { width, height } => {
            let a = (0.5 * f64::from(width)).max(1e-4);
            let b = (0.5 * f64::from(height)).max(1e-4);
            let k0 = (x / a).hypot(y / b);
            if k0 < 1e-6 {
                -a.min(b)
            } else {
                k0 * (k0 - 1.0) / (x / (a * a)).hypot(y / (b * b)).max(1e-6)
            }
        }
        ShapeGeometry::Line { .. } => return false,
    };
    if !distance.is_finite() {
        return false;
    }
    let stroke_half = shape
        .stroke
        .as_ref()
        .map_or(0.0, |stroke| 0.5 * f64::from(stroke.width).max(0.0));
    let has_fill = fill_is_bound || !matches!(shape.fill, ShapeFill::None);
    if has_fill {
        return distance <= stroke_half;
    }
    stroke_half > 0.0
        && distance <= stroke_half
        && (-distance <= stroke_half
            || -distance * sx.abs().max(sy.abs()) <= SHAPE_PICK_HALO_PX)
}

/// Hit-tests the four corner scale handles of `bounds` in slot-local logical points, returning
/// the closest handle within `hit_radius_logical`.
pub fn hit_test_scale_handle(
    bounds: &LayerBounds,
    viewport: &CanvasViewportTransform,
    pointer_slot_local: [f32; 2],
    hit_radius_logical: f32,
) -> Option<ScaleHandle> {
    let [px, py] = pointer_slot_local;
    if !px.is_finite()
        || !py.is_finite()
        || !hit_radius_logical.is_finite()
        || hit_radius_logical <= 0.0
    {
        return None;
    }
    let radius_sq = f64::from(hit_radius_logical) * f64::from(hit_radius_logical);
    let mut best: Option<(ScaleHandle, f64)> = None;

    for (handle, corner) in ScaleHandle::ALL.into_iter().zip(bounds.corners) {
        let Some([cx, cy]) = viewport.canvas_to_slot_local(corner) else {
            continue;
        };
        let dx = f64::from(px) - f64::from(cx);
        let dy = f64::from(py) - f64::from(cy);
        let dist_sq = dx * dx + dy * dy;
        if dist_sq <= radius_sq && best.is_none_or(|(_, prev)| dist_sq < prev) {
            best = Some((handle, dist_sq));
        }
    }

    best.map(|(handle, _)| handle)
}

/// Builds a validated single-command atomic `Command::TransformLayer` [`Transaction`].
pub fn build_transform_layer_transaction(
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    transform: Transform2D,
    tx_label: String,
) -> Option<Transaction> {
    transform.validate().ok()?;
    Transaction::single(
        tx_label,
        Command::TransformLayer {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            transform,
        },
    )
    .ok()
}

/// Produces a preview copy of `scene` with `layer_id`'s [`Transform2D`] overridden without
/// mutating the daemon or the read-only `Project` mirror.
pub fn apply_preview_transform_to_scene(
    scene: &EvaluatedScene,
    layer_id: &str,
    transform: Transform2D,
) -> EvaluatedScene {
    let mut out = scene.clone();
    if transform.validate().is_err() {
        return out;
    }
    for layer in &mut out.layers {
        match layer {
            EvaluatedLayer::Image(img) if img.layer_id == layer_id => {
                img.transform = transform;
            }
            EvaluatedLayer::Text(txt) if txt.layer_id == layer_id => {
                txt.transform = transform;
            }
            EvaluatedLayer::Shape(shape) if shape.layer_id == layer_id => {
                shape.transform = transform;
            }
            EvaluatedLayer::Filtered(filtered) => match &mut filtered.source {
                EvaluatedVisualSource::Image(img) if img.layer_id == layer_id => {
                    img.transform = transform;
                }
                EvaluatedVisualSource::Text(txt) if txt.layer_id == layer_id => {
                    txt.transform = transform;
                }
                EvaluatedVisualSource::Shape(shape) if shape.layer_id == layer_id => {
                    shape.transform = transform;
                }
                EvaluatedVisualSource::Image(_)
                | EvaluatedVisualSource::Text(_)
                | EvaluatedVisualSource::Shape(_)
                | EvaluatedVisualSource::Video(_)
                | EvaluatedVisualSource::Caption(_) => {}
            },
            EvaluatedLayer::Image(_)
            | EvaluatedLayer::Text(_)
            | EvaluatedLayer::Shape(_)
            | EvaluatedLayer::Video(_)
            | EvaluatedLayer::Audio(_)
            | EvaluatedLayer::Caption(_)
            | EvaluatedLayer::Transition(_) => {}
        }
    }
    out
}

fn compute_moved_transform(start: Transform2D, delta_canvas: [f32; 2]) -> Option<Transform2D> {
    let [dx, dy] = delta_canvas;
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    let next = Transform2D {
        x: start.x + dx,
        y: start.y + dy,
        scale_x: start.scale_x,
        scale_y: start.scale_y,
        rotation_deg: start.rotation_deg,
    };
    next.validate().ok()?;
    Some(next)
}

fn compute_scaled_transform(
    start: Transform2D,
    natural_size: [f32; 2],
    handle: ScaleHandle,
    delta_canvas: [f32; 2],
) -> Option<Transform2D> {
    let [nw_f32, nh_f32] = natural_size;
    let [dx_f32, dy_f32] = delta_canvas;
    if !nw_f32.is_finite()
        || !nh_f32.is_finite()
        || nw_f32 <= 0.0
        || nh_f32 <= 0.0
        || !dx_f32.is_finite()
        || !dy_f32.is_finite()
    {
        return None;
    }
    start.validate().ok()?;

    let nw = f64::from(nw_f32);
    let nh = f64::from(nh_f32);
    let (sx_sign, sy_sign) = handle.axis_signs();
    let orig_sign_x = if start.scale_x < 0.0 { -1.0_f64 } else { 1.0_f64 };
    let orig_sign_y = if start.scale_y < 0.0 { -1.0_f64 } else { 1.0_f64 };

    let hw0 = 0.5 * nw * f64::from(start.scale_x.abs());
    let hh0 = 0.5 * nh * f64::from(start.scale_y.abs());

    let (sin_t, cos_t) = exact_sin_cos_deg(f64::from(start.rotation_deg));
    // Project canvas drag delta into the layer's rotated local frame (-rotation_deg)
    let dlx = f64::from(dx_f32) * cos_t + f64::from(dy_f32) * sin_t;
    let dly = -f64::from(dx_f32) * sin_t + f64::from(dy_f32) * cos_t;

    let raw_w = 2.0 * hw0 + sx_sign * dlx;
    let raw_h = 2.0 * hh0 + sy_sign * dly;

    // A Layer that already lies outside the limits keeps its scale until the drag changes it.
    let limited = |scale: f64, start_scale: f32| {
        let start_scale = f64::from(start_scale.abs());
        scale.clamp(
            f64::from(MIN_LAYER_SCALE).min(start_scale),
            f64::from(MAX_LAYER_SCALE).max(start_scale),
        )
    };
    let new_abs_sx = limited(raw_w / nw, start.scale_x);
    let new_abs_sy = limited(raw_h / nh, start.scale_y);

    let hw1 = 0.5 * nw * new_abs_sx;
    let hh1 = 0.5 * nh * new_abs_sy;

    // Keep the opposite corner anchored in layer-local space, then rotate shift back to canvas space
    let shift_lx = sx_sign * (hw1 - hw0);
    let shift_ly = sy_sign * (hh1 - hh0);
    let new_x = f64::from(start.x) + (shift_lx * cos_t - shift_ly * sin_t);
    let new_y = f64::from(start.y) + (shift_lx * sin_t + shift_ly * cos_t);

    let next = Transform2D {
        x: new_x as f32,
        y: new_y as f32,
        scale_x: (orig_sign_x * new_abs_sx) as f32,
        scale_y: (orig_sign_y * new_abs_sy) as f32,
        rotation_deg: start.rotation_deg,
    };
    next.validate().ok()?;
    Some(next)
}

fn transform_exceeds_epsilon(a: Transform2D, b: Transform2D) -> bool {
    (a.x - b.x).abs() > DRAG_COMMIT_EPSILON
        || (a.y - b.y).abs() > DRAG_COMMIT_EPSILON
        || (a.scale_x - b.scale_x).abs() > DRAG_COMMIT_EPSILON
        || (a.scale_y - b.scale_y).abs() > DRAG_COMMIT_EPSILON
        || (a.rotation_deg - b.rotation_deg).abs() > DRAG_COMMIT_EPSILON
}

fn exact_sin_cos_deg(deg: f64) -> (f64, f64) {
    let norm = deg.rem_euclid(360.0);
    if norm == 0.0 {
        (0.0, 1.0)
    } else if (norm - 90.0).abs() <= 1e-12 {
        (1.0, 0.0)
    } else if (norm - 180.0).abs() <= 1e-12 {
        (0.0, -1.0)
    } else if (norm - 270.0).abs() <= 1e-12 {
        (-1.0, 0.0)
    } else {
        norm.to_radians().sin_cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_corner_scale_anchors_opposite_corner_accurately() {
        let start = Transform2D {
            x: 200.0,
            y: 150.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 90.0,
        };
        let initial_bounds = compute_layer_bounds([100.0, 80.0], start).expect("initial bounds");
        let scaled = compute_scaled_transform(start, [100.0, 80.0], ScaleHandle::BottomRight, [-20.0, 40.0])
            .expect("scaled rotated");
        let new_bounds = compute_layer_bounds([100.0, 80.0], scaled).expect("new bounds");
        // Opposite corner (TopLeft, index 0) remains anchored after 90-degree rotated scale
        assert!((new_bounds.corners[0][0] - initial_bounds.corners[0][0]).abs() < 1e-3);
        assert!((new_bounds.corners[0][1] - initial_bounds.corners[0][1]).abs() < 1e-3);
    }

    #[test]
    fn pressing_a_scale_handle_without_moving_keeps_a_scale_outside_the_drag_limits() {
        let start = Transform2D {
            x: 200.0,
            y: 150.0,
            scale_x: -100.0,
            scale_y: 0.01,
            rotation_deg: 30.0,
        };
        for handle in ScaleHandle::ALL {
            let pressed = compute_scaled_transform(start, [100.0, 80.0], handle, [0.0, 0.0])
                .expect("pressed");
            assert!((pressed.scale_x + 100.0).abs() < 1e-3, "{pressed:?}");
            assert!((pressed.scale_y - 0.01).abs() < 1e-6, "{pressed:?}");
        }
    }

    #[test]
    fn clicks_fall_through_a_hollow_shape_but_a_thin_outline_is_easy_to_grab() {
        let ring = ShapeLayer {
            geometry: ShapeGeometry::Ellipse {
                width: 100.0,
                height: 100.0,
            },
            fill: ShapeFill::None,
            stroke: Some(zonda_doc::ShapeStroke {
                color: ColorRgba::from_u8(255, 255, 255, 255),
                width: 1.0,
            }),
        };
        // The ring is drawn 100 px from the center, because the Layer is scaled by two.
        let hit = |distance: f64| closed_shape_is_hit(&ring, false, [-distance, 0.0], [2.0, -2.0]);
        assert_eq!(
            [0.0, 90.0, 97.0, 100.0, 102.0].map(hit),
            [false, false, true, true, false]
        );
        assert!(closed_shape_is_hit(&ring, true, [0.0, 0.0], [2.0, -2.0]));
    }

    #[test]
    fn compute_layer_bounds_rejects_f32_narrowing_overflow() {
        let overflow_transform = Transform2D {
            x: 3.4e38,
            y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        };
        assert!(compute_layer_bounds([1e38, 100.0], overflow_transform).is_none());
    }

    #[test]
    fn handle_metadata_keys_are_distinct_and_stable() {
        let keys: Vec<&str> = ScaleHandle::ALL.iter().map(|h| h.element_key()).collect();
        assert_eq!(
            keys,
            vec![
                "canvas-handle-top-left",
                "canvas-handle-top-right",
                "canvas-handle-bottom-left",
                "canvas-handle-bottom-right",
            ]
        );
    }

    #[test]
    fn selected_layer_overlay_oriented_rect_matches_unrotated_and_stays_compact_when_rotated() {
        use zonda_doc::{ColorRgba, MediaKind, MediaStorage, SmartMedia};

        let mut project =
            Project::new("Overlay Test", "2026-01-01T00:00:00Z").expect("valid test project");
        project.media.insert(
            "media-box".to_string(),
            SmartMedia {
                id: "media-box".to_string(),
                kind: MediaKind::Image,
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/box.png".to_string(),
                sha256: "0".repeat(64),
                size_bytes: 128,
                width: 100,
                height: 80,
                duration: None,
            },
        );

        let page = Page {
            id: "page-1".to_string(),
            name: "Page 1".to_string(),
            width: 320,
            height: 240,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![
                Layer {
                    id: "layer-upright".to_string(),
                    name: "Upright".to_string(),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D {
                        x: 160.0,
                        y: 120.0,
                        scale_x: 1.2,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                    content: LayerKind::Image {
                        media_id: "media-box".to_string(),
                    },
                },
                Layer {
                    id: "layer-rotated".to_string(),
                    name: "Rotated".to_string(),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D {
                        x: 160.0,
                        y: 120.0,
                        scale_x: 1.2,
                        scale_y: 1.0,
                        rotation_deg: 45.0,
                    },
                    content: LayerKind::Image {
                        media_id: "media-box".to_string(),
                    },
                },
            ],
        };

        let vp = CanvasViewportTransform::fit([40.0, 20.0, 640.0, 480.0], 320, 240)
            .expect("viewport transform");

        let upright = compute_selected_layer_overlay(&project, &page, "layer-upright", None, &vp)
            .expect("upright overlay");
        assert_eq!(upright.oriented_rect_slot_local, upright.bounds_slot_local);

        let rotated = compute_selected_layer_overlay(&project, &page, "layer-rotated", None, &vp)
            .expect("rotated overlay");
        let [ox, oy, ow, oh] = rotated.oriented_rect_slot_local;
        let [_, _, aabb_w, aabb_h] = rotated.bounds_slot_local;
        let expected_center = vp
            .canvas_to_slot_local([160.0, 120.0])
            .expect("rotated center");
        let expected_w = 100.0 * 1.2 * (vp.fitted_rect[2] / vp.canvas_width as f32);
        let expected_h = 80.0 * 1.0 * (vp.fitted_rect[3] / vp.canvas_height as f32);

        assert!((ow - expected_w).abs() < 1e-4);
        assert!((oh - expected_h).abs() < 1e-4);
        assert!(((ox + 0.5 * ow) - expected_center[0]).abs() < 1e-4);
        assert!(((oy + 0.5 * oh) - expected_center[1]).abs() < 1e-4);
        assert!(
            ow < aabb_w && oh < aabb_h,
            "oriented rect ({ow}x{oh}) must stay smaller than 45-deg expanded AABB ({aabb_w}x{aabb_h})"
        );
    }

    #[test]
    fn text_layer_natural_size_uses_parley_glyph_metrics() {
        use zonda_doc::{ColorRgba, TextAlignment, TextStyle};

        let project =
            Project::new("Text Metrics Test", "2026-01-01T00:00:00Z").expect("valid test project");
        let style = TextStyle {
            font_family: "sans-serif".to_string(),
            font_size: 48.0,
            font_weight: 400,
            color: ColorRgba::from_u8(255, 255, 255, 255),
            alignment: TextAlignment::Left,
            max_width: None,
        };
        let make_text_layer = |id: &str, text: &str| Layer {
            id: id.to_string(),
            name: id.to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x: 100.0,
                y: 100.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: LayerKind::Text {
                text: text.to_string(),
                language: "en".to_string(),
                style: style.clone(),
            },
        };

        let narrow = make_text_layer("narrow", "iiiiii");
        let wide = make_text_layer("wide", "WWWWWW");

        let [narrow_w, narrow_h] =
            layer_natural_size(&project, &narrow).expect("narrow text natural size");
        let [wide_w, wide_h] = layer_natural_size(&project, &wide).expect("wide text natural size");

        assert!(narrow_w > 0.0 && narrow_h > 0.0);
        assert!(wide_w > 0.0 && wide_h > 0.0);
        assert!(
            wide_w > narrow_w * 2.0,
            "Parley metrics must measure wide glyphs ({wide_w}) significantly wider than narrow glyphs ({narrow_w}) at equal char count"
        );
    }

    #[test]
    fn ui_text_safe_margin_overlays_and_inspector_respect_variable_bindings_and_spaced_layer_ids() {
        use zonda_doc::{
            ColorRgba, Composition, CompositionKind, LayerProperty, LayerVariableBinding,
            TextAlignment, TextStyle, Variable, VariableId, VariableValue,
        };

        use crate::inspector_view::detect_text_layer_overflow;

        let mut project = Project::new("Variable Binding Overflow Test", "2026-01-01T00:00:00Z")
            .expect("valid project");

        let var_long_text = VariableId::new("brand.headline").expect("var id");
        let var_large_size = VariableId::new("brand.size").expect("var id");
        let var_zero_opacity = VariableId::new("brand.hidden").expect("var id");

        project.variables.insert(
            var_long_text.clone(),
            Variable {
                id: var_long_text.clone(),
                name: Some("Headline".to_string()),
                value: VariableValue::String(
                    "SUPERLONGVARIABLEBOUNDHEADLINETHATOVERFLOWSBOX".to_string(),
                ),
                ext: BTreeMap::new(),
            },
        );
        project.variables.insert(
            var_large_size.clone(),
            Variable {
                id: var_large_size.clone(),
                name: Some("Big Font Size".to_string()),
                value: VariableValue::Scalar(96.0),
                ext: BTreeMap::new(),
            },
        );
        project.variables.insert(
            var_zero_opacity.clone(),
            Variable {
                id: var_zero_opacity.clone(),
                name: Some("Zero Opacity".to_string()),
                value: VariableValue::Scalar(0.0),
                ext: BTreeMap::new(),
            },
        );

        let base_style = TextStyle {
            font_family: "Liberation Sans".to_string(),
            font_size: 28.0,
            font_weight: 700,
            color: ColorRgba::from_u8(255, 255, 255, 255),
            alignment: TextAlignment::Center,
            max_width: Some(140.0),
        };

        // Layer 1: raw text "Hi" fits easily, but Variable binding substitutes long overflowing text,
        // AND uses a valid zonda-doc layer_id containing spaces ("Hero Title").
        let bound_content_layer = Layer {
            id: "Hero Title".to_string(),
            name: "Hero Title".to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x: 400.0,
                y: 200.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: LayerKind::Text {
                text: "Hi".to_string(),
                language: "en".to_string(),
                style: base_style.clone(),
            },
        };

        // Layer 2: raw font_size 28 fits "Headline", but Variable binding raises font_size to 96.
        let bound_size_layer = Layer {
            id: "layer-size-bound".to_string(),
            name: "Size Bound".to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x: 400.0,
                y: 350.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: LayerKind::Text {
                text: "Headline".to_string(),
                language: "en".to_string(),
                style: base_style.clone(),
            },
        };

        // Layer 3: raw text overflows, but Variable binding sets Opacity = 0.0 -> must be silent!
        let bound_hidden_layer = Layer {
            id: "layer-opacity-zero".to_string(),
            name: "Opacity Zero".to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x: 400.0,
                y: 480.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: LayerKind::Text {
                text: "UNBREAKABLEOVERFLOWBUTBOUNDOPACITYZERO".to_string(),
                language: "en".to_string(),
                style: base_style,
            },
        };

        project.compositions.insert(
            "comp-var".to_string(),
            Composition {
                id: "comp-var".to_string(),
                name: "Variable Comp".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Page 1".to_string(),
                        width: 800,
                        height: 600,
                        background: ColorRgba::from_u8(15, 20, 30, 255),
                        layers: vec![bound_content_layer, bound_size_layer, bound_hidden_layer],
                    }],
                },
            },
        );

        project.variable_bindings = vec![
            LayerVariableBinding {
                composition_id: "comp-var".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "Hero Title".to_string(),
                property: LayerProperty::TextContent,
                variable_id: var_long_text,
            },
            LayerVariableBinding {
                composition_id: "comp-var".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-size-bound".to_string(),
                property: LayerProperty::TextFontSize,
                variable_id: var_large_size,
            },
            LayerVariableBinding {
                composition_id: "comp-var".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-opacity-zero".to_string(),
                property: LayerProperty::Opacity,
                variable_id: var_zero_opacity,
            },
        ];

        let page = match &project.compositions["comp-var"].body {
            CompositionKind::Static { pages } => &pages[0],
            CompositionKind::Timed { .. } => panic!("expected static"),
        };
        let vp = CanvasViewportTransform::fit([0.0, 0.0, 800.0, 600.0], 800, 600).expect("vp");

        let overlays = compute_text_safe_margin_overlays(&project, page, None, None, &vp);
        assert_eq!(
            overlays.len(),
            2,
            "expected overlays for both variable-bound overflowing layers and none for 0-opacity layer: {overlays:?}"
        );
        assert!(overlays.iter().any(|o| {
            o.layer_id == "Hero Title"
                && o.status == TextSafeMarginStatus::OverflowWarning
                && o.overflow_x_px > 50.0
        }));
        assert!(overlays.iter().any(|o| {
            o.layer_id == "layer-size-bound"
                && o.status == TextSafeMarginStatus::OverflowWarning
                && o.overflow_x_px > 50.0
        }));
        assert!(
            !overlays.iter().any(|o| o.layer_id == "layer-opacity-zero"),
            "0-opacity variable-bound layer must not emit safe-margin overlay"
        );

        let hero_layer = &page.layers[0];
        let size_layer = &page.layers[1];
        let zero_layer = &page.layers[2];
        assert!(
            detect_text_layer_overflow(&project, page, hero_layer, hero_layer.transform)
                .is_some_and(|s| s.overflow_x_px > 50.0),
            "Inspector must detect overflow on variable-bound TextContent with spaced layer_id"
        );
        assert!(
            detect_text_layer_overflow(&project, page, size_layer, size_layer.transform)
                .is_some_and(|s| s.overflow_x_px > 50.0),
            "Inspector must detect overflow on variable-bound TextFontSize"
        );
        assert_eq!(
            detect_text_layer_overflow(&project, page, zero_layer, zero_layer.transform),
            None,
            "Inspector must suppress overflow on variable-bound 0-opacity layer"
        );
    }

    #[test]
    fn variable_bound_text_layer_hit_test_and_corner_scaling_sync_with_rendered_overlay() {
        use zonda_doc::{
            ColorRgba, Composition, CompositionKind, LayerProperty, LayerVariableBinding,
            TextAlignment, TextStyle, Variable, VariableId, VariableValue,
        };

        let mut project = Project::new("Variable HitTest & Scale Test", "2026-01-01T00:00:00Z")
            .expect("valid project");

        let var_text = VariableId::new("brand.wide_title").expect("var id");
        let var_size = VariableId::new("brand.big_size").expect("var id");

        project.variables.insert(
            var_text.clone(),
            Variable {
                id: var_text.clone(),
                name: Some("Wide Title".to_string()),
                value: VariableValue::String("SUPERWIDE VARIABLE BOUND HEADLINE".to_string()),
                ext: BTreeMap::new(),
            },
        );
        project.variables.insert(
            var_size.clone(),
            Variable {
                id: var_size.clone(),
                name: Some("Big Size".to_string()),
                value: VariableValue::Scalar(64.0),
                ext: BTreeMap::new(),
            },
        );

        let text_layer = Layer {
            id: "layer-bound-text".to_string(),
            name: "Bound Headline".to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x: 600.0,
                y: 400.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: LayerKind::Text {
                text: "Hi".to_string(),
                language: "en".to_string(),
                style: TextStyle {
                    font_family: "Liberation Sans".to_string(),
                    font_size: 24.0,
                    font_weight: 700,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: TextAlignment::Center,
                    max_width: None,
                },
            },
        };

        project.compositions.insert(
            "comp-var-drag".to_string(),
            Composition {
                id: "comp-var-drag".to_string(),
                name: "Variable Drag Comp".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Page 1".to_string(),
                        width: 1200,
                        height: 800,
                        background: ColorRgba::from_u8(15, 20, 30, 255),
                        layers: vec![text_layer],
                    }],
                },
            },
        );

        project.variable_bindings = vec![
            LayerVariableBinding {
                composition_id: "comp-var-drag".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-bound-text".to_string(),
                property: LayerProperty::TextContent,
                variable_id: var_text,
            },
            LayerVariableBinding {
                composition_id: "comp-var-drag".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-bound-text".to_string(),
                property: LayerProperty::TextFontSize,
                variable_id: var_size,
            },
        ];

        let page = match &project.compositions["comp-var-drag"].body {
            CompositionKind::Static { pages } => &pages[0],
            CompositionKind::Timed { .. } => panic!("expected static"),
        };
        let layer = &page.layers[0];
        let raw_size = layer_natural_size(&project, layer).expect("raw size");
        let bound_size =
            layer_natural_size_for_page(&project, Some("comp-var-drag"), &page.id, layer)
                .expect("bound size");
        assert!(
            bound_size[0] > raw_size[0] * 4.0,
            "bound text width ({}) must be much wider than raw text width ({})",
            bound_size[0],
            raw_size[0]
        );

        // Point well outside raw "Hi" bounds, but cleanly inside the variable-bound text box.
        let probe_x = layer.transform.x + raw_size[0] * 0.5 + 80.0;
        assert!(
            probe_x < layer.transform.x + bound_size[0] * 0.5,
            "probe_x ({probe_x}) must lie inside bound text bounds"
        );
        let probe_pt = [probe_x, layer.transform.y];

        assert_eq!(
            hit_test_layer_at_canvas_point(&project, page, probe_pt),
            Some("layer-bound-text".to_string()),
            "hit_test_layer_at_canvas_point must resolve variable-bound text dimensions"
        );

        let mut manip = CanvasManipulationState::new();
        assert_eq!(
            manip.pointer_down(&project, "comp-var-drag", page, probe_pt),
            Some("layer-bound-text".to_string())
        );
        assert_eq!(
            manip.active_drag().expect("active drag").natural_size,
            bound_size,
            "pointer_down must capture variable-bound natural size"
        );
        let _ = manip.cancel_drag();

        // Rendered selection overlay corner handles must align with hit_test_scale_handle and scale drag.
        let vp = CanvasViewportTransform::fit([0.0, 0.0, 1200.0, 800.0], 1200, 800).expect("vp");
        let overlay =
            compute_selected_layer_overlay(&project, page, "layer-bound-text", None, &vp)
                .expect("rendered overlay");
        let (_, br_slot_pt) = overlay
            .handle_centers_slot_local
            .iter()
            .copied()
            .find(|(h, _)| *h == ScaleHandle::BottomRight)
            .expect("bottom-right handle");

        let bound_bounds = compute_layer_bounds(bound_size, layer.transform).expect("bound bounds");
        assert_eq!(
            hit_test_scale_handle(&bound_bounds, &vp, br_slot_pt, DEFAULT_HANDLE_HIT_RADIUS),
            Some(ScaleHandle::BottomRight),
            "handle hit-test must match rendered selection overlay corner"
        );

        let br_canvas = bound_bounds.corners[ScaleHandle::BottomRight.corner_index()];
        assert!(manip.begin_scale_handle_drag(
            &project,
            "comp-var-drag",
            page,
            "layer-bound-text",
            ScaleHandle::BottomRight,
            br_canvas,
        ));

        // Dragging bottom-right corner outward by 0.5 * bound_size must scale by 1.5x (not ~15x from raw "Hi").
        let moved = manip
            .pointer_move([
                br_canvas[0] + bound_size[0] * 0.5,
                br_canvas[1] + bound_size[1] * 0.5,
            ])
            .expect("scaled transform");
        assert!(
            (moved.scale_x - 1.5).abs() < 1e-3 && (moved.scale_y - 1.5).abs() < 1e-3,
            "expected ~1.5x uniform scale using bound natural size, got ({}, {})",
            moved.scale_x,
            moved.scale_y
        );
        assert!(matches!(
            manip.pointer_up("Scale bound text".to_string()),
            DragCommitOutcome::Commit { .. }
        ));
    }

    #[test]
    fn variable_bound_zero_opacity_or_invalid_font_size_returns_none_and_skips_hit_test() {
        use std::collections::BTreeMap;
        use zonda_doc::{
            ColorRgba, Composition, CompositionKind, Layer, LayerKind, LayerProperty,
            LayerVariableBinding, Page, Project, TextAlignment, TextStyle, Variable, VariableId,
            VariableValue,
        };

        let mut project = Project::new("Zero Opacity & Invalid Bound Style", "2026-12-20T00:00:00Z")
            .expect("project");
        let var_zero_opacity = VariableId::new("var_zero_opacity").expect("var id");
        let var_zero_font = VariableId::new("var_zero_font").expect("var id");
        let var_nan_font = VariableId::new("var_nan_font").expect("var id");
        project.variables.insert(
            var_zero_opacity.clone(),
            Variable {
                id: var_zero_opacity.clone(),
                name: Some("Zero Opacity".to_string()),
                value: VariableValue::Scalar(0.0),
                ext: BTreeMap::new(),
            },
        );
        project.variables.insert(
            var_zero_font.clone(),
            Variable {
                id: var_zero_font.clone(),
                name: Some("Zero Font Size".to_string()),
                value: VariableValue::Scalar(0.0),
                ext: BTreeMap::new(),
            },
        );
        project.variables.insert(
            var_nan_font.clone(),
            Variable {
                id: var_nan_font.clone(),
                name: Some("NaN Font Size".to_string()),
                value: VariableValue::Scalar(f32::NAN),
                ext: BTreeMap::new(),
            },
        );

        let make_text_layer = |id: &str| Layer {
            id: id.to_string(),
            name: id.to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x: 400.0,
                y: 300.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: LayerKind::Text {
                text: "Visible Fallback".to_string(),
                language: "en".to_string(),
                style: TextStyle {
                    font_family: "Liberation Sans".to_string(),
                    font_size: 36.0,
                    font_weight: 700,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: TextAlignment::Center,
                    max_width: None,
                },
            },
        };

        let bottom_layer = make_text_layer("layer-bottom-ok");
        let zero_opacity_layer = make_text_layer("layer-zero-opacity");
        let zero_font_layer = make_text_layer("layer-zero-font");
        let nan_font_layer = make_text_layer("layer-nan-font");

        project.compositions.insert(
            "comp-1".to_string(),
            Composition {
                id: "comp-1".to_string(),
                name: "Comp 1".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Page 1".to_string(),
                        width: 800,
                        height: 600,
                        background: ColorRgba::from_u8(10, 10, 10, 255),
                        layers: vec![
                            bottom_layer,
                            zero_opacity_layer,
                            zero_font_layer,
                            nan_font_layer,
                        ],
                    }],
                },
            },
        );

        project.variable_bindings = vec![
            LayerVariableBinding {
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-zero-opacity".to_string(),
                property: LayerProperty::Opacity,
                variable_id: var_zero_opacity,
            },
            LayerVariableBinding {
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-zero-font".to_string(),
                property: LayerProperty::TextFontSize,
                variable_id: var_zero_font,
            },
            LayerVariableBinding {
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-nan-font".to_string(),
                property: LayerProperty::TextFontSize,
                variable_id: var_nan_font,
            },
        ];

        let page = match &project.compositions["comp-1"].body {
            CompositionKind::Static { pages } => &pages[0],
            CompositionKind::Timed { .. } => panic!("expected static"),
        };

        assert!(
            layer_natural_size_for_page(&project, Some("comp-1"), &page.id, &page.layers[1])
                .is_none(),
            "Opacity = 0.0 variable binding must return None"
        );
        assert!(
            layer_natural_size_for_page(&project, Some("comp-1"), &page.id, &page.layers[2])
                .is_none(),
            "TextFontSize = 0.0 variable binding must return None"
        );
        assert!(
            layer_natural_size_for_page(&project, Some("comp-1"), &page.id, &page.layers[3])
                .is_none(),
            "TextFontSize = NaN variable binding must return None"
        );

        // Topmost invalid/zero-opacity layers must NOT intercept hits aimed at the layer beneath.
        let center = [400.0, 300.0];
        assert_eq!(
            hit_test_layer_at_canvas_point(&project, page, center),
            Some("layer-bottom-ok".to_string())
        );

        let mut manip = CanvasManipulationState::new();
        assert_eq!(
            manip.pointer_down(&project, "comp-1", page, center),
            Some("layer-bottom-ok".to_string())
        );
    }

    #[test]
    fn pointer_down_uses_explicit_composition_id_on_duplicated_pages_and_find_rejects_ambiguity() {
        use std::collections::BTreeMap;
        use zonda_doc::{
            ColorRgba, Composition, CompositionKind, Layer, LayerKind, LayerProperty,
            LayerVariableBinding, Page, Project, TextAlignment, TextStyle, Variable, VariableId,
            VariableValue,
        };

        let mut project = Project::new("Duplicated Pages", "2026-12-20T00:00:00Z").expect("project");
        let var_wide = VariableId::new("var_wide").expect("var id");
        project.variables.insert(
            var_wide.clone(),
            Variable {
                id: var_wide.clone(),
                name: Some("Wide Headline".to_string()),
                value: VariableValue::String("EXTRAORDINARILY WIDE BOUND HEADLINE".to_string()),
                ext: BTreeMap::new(),
            },
        );

        let template_page = Page {
            id: "page-1".to_string(),
            name: "Shared Page".to_string(),
            width: 1200,
            height: 800,
            background: ColorRgba::from_u8(15, 20, 30, 255),
            layers: vec![Layer {
                id: "layer-title".to_string(),
                name: "Title".to_string(),
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D {
                    x: 600.0,
                    y: 400.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                content: LayerKind::Text {
                    text: "Hi".to_string(),
                    language: "en".to_string(),
                    style: TextStyle {
                        font_family: "Liberation Sans".to_string(),
                        font_size: 40.0,
                        font_weight: 700,
                        color: ColorRgba::from_u8(255, 255, 255, 255),
                        alignment: TextAlignment::Center,
                        max_width: None,
                    },
                },
            }],
        };

        project.compositions.insert(
            "comp-a".to_string(),
            Composition {
                id: "comp-a".to_string(),
                name: "Comp A".to_string(),
                body: CompositionKind::Static {
                    pages: vec![template_page.clone()],
                },
            },
        );
        project.compositions.insert(
            "comp-b".to_string(),
            Composition {
                id: "comp-b".to_string(),
                name: "Comp B".to_string(),
                body: CompositionKind::Static {
                    pages: vec![template_page.clone()],
                },
            },
        );

        // Only `comp-a` binds `TextContent` to the wide string.
        project.variable_bindings.push(LayerVariableBinding {
            composition_id: "comp-a".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-title".to_string(),
            property: LayerProperty::TextContent,
            variable_id: var_wide,
        });

        let cloned_page = template_page.clone();
        // Ambiguous clone matches both comp-a and comp-b identically -> must return None.
        assert_eq!(find_composition_id_for_page(&project, &cloned_page), None);

        let layer = &cloned_page.layers[0];
        let raw_size = layer_natural_size(&project, layer).expect("raw size");
        let bound_size =
            layer_natural_size_for_page(&project, Some("comp-a"), &cloned_page.id, layer)
                .expect("bound size");
        assert!(bound_size[0] > raw_size[0] * 4.0);

        let wide_pt = [layer.transform.x + raw_size[0] * 0.5 + 80.0, layer.transform.y];
        assert!(wide_pt[0] < layer.transform.x + bound_size[0] * 0.5);

        // `pointer_down` receives `composition_id` explicitly, so `comp-a` hits the wide bound box
        // even with a cloned page, whereas `comp-b` (unbound "Hi") misses at `wide_pt`.
        let mut manip = CanvasManipulationState::new();
        assert_eq!(
            manip.pointer_down(&project, "comp-a", &cloned_page, wide_pt),
            Some("layer-title".to_string())
        );
        assert_eq!(
            manip.active_drag().expect("comp-a active drag").natural_size,
            bound_size
        );
        let _ = manip.cancel_drag();

        assert_eq!(
            manip.pointer_down(&project, "comp-b", &cloned_page, wide_pt),
            None
        );

        // Mutating comp-b's page name makes exact match uniquely identify comp-a's clone!
        if let CompositionKind::Static { pages } = &mut project
            .compositions
            .get_mut("comp-b")
            .expect("comp-b")
            .body
        {
            pages[0].name = "Different Page Name".to_string();
        }
        assert_eq!(
            find_composition_id_for_page(&project, &cloned_page),
            Some("comp-a")
        );
    }

    #[test]
    fn diagonal_line_shape_hit_tests_along_segment_and_misses_empty_bbox_corners() {
        use zonda_doc::{ColorRgba, ShapeFill, ShapeGeometry, ShapeLayer, ShapeStroke};

        let project = Project::new("LineHit", "2026-12-20T18:00:00Z").expect("project");
        let page = Page {
            id: "page-1".to_string(),
            name: "Page 1".to_string(),
            width: 300,
            height: 300,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![Layer {
                id: "diag-line".to_string(),
                name: "Diagonal".to_string(),
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D {
                    x: 150.0,
                    y: 150.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                content: LayerKind::Shape(ShapeLayer {
                    geometry: ShapeGeometry::Line {
                        x2: 100.0,
                        y2: 100.0,
                    },
                    fill: ShapeFill::None,
                    stroke: Some(ShapeStroke {
                        color: ColorRgba::from_u8(255, 220, 80, 255),
                        width: 4.0,
                    }),
                }),
            }],
        };

        assert_eq!(
            hit_test_layer_at_canvas_point(&project, &page, [150.0, 150.0]).as_deref(),
            Some("diag-line")
        );
        assert_eq!(
            hit_test_layer_at_canvas_point(&project, &page, [180.0, 180.0]).as_deref(),
            Some("diag-line")
        );
        assert_eq!(
            hit_test_layer_at_canvas_point(&project, &page, [190.0, 110.0]),
            None,
            "empty corner of diagonal line bounding box must not register a hit"
        );

        // Anisotropic scale (scale_x = 10.0, scale_y = 1.0) on a horizontal line of stroke 2px:
        // rendered stroke thickness perpendicular to the line is 2px (half-thickness 1px), so a
        // point 12px off the line must NOT hit (old scale_max halo would have inflated it to 10px+).
        let aniso_page = Page {
            id: "p2".to_string(),
            name: "Aniso".to_string(),
            width: 400,
            height: 400,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![Layer {
                id: "aniso-line".to_string(),
                name: "Stretched Line".to_string(),
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D {
                    x: 200.0,
                    y: 200.0,
                    scale_x: 10.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                content: LayerKind::Shape(ShapeLayer {
                    geometry: ShapeGeometry::Line { x2: 20.0, y2: 0.0 },
                    fill: ShapeFill::None,
                    stroke: Some(ShapeStroke {
                        color: ColorRgba::from_u8(255, 220, 80, 255),
                        width: 2.0,
                    }),
                }),
            }],
        };
        assert_eq!(
            hit_test_layer_at_canvas_point(&project, &aniso_page, [200.0, 200.0]).as_deref(),
            Some("aniso-line")
        );
        assert_eq!(
            hit_test_layer_at_canvas_point(&project, &aniso_page, [200.0, 208.0]),
            None,
            "anisotropic scale along line axis must not inflate perpendicular hit halo"
        );
    }
}

use std::path::{Path, PathBuf};

use rune::shape::{LineCap, Shape};
use rune::{El, Spring, TextEdit, Tx, canvas, col, el, row, text};
use rune_kit_core::{ControlSize, TextInput};
use zonda_doc::{CompositionKind, LayerKind, Project};
use zonda_proto::{
    InpaintApplyMode, InpaintBrushStroke, InpaintEditRequest, InpaintMask,
    MAX_INPAINT_BRUSH_STROKES, MAX_INPAINT_MASK_RECTS, MAX_INPAINT_PROMPT_BYTES,
    MAX_INPAINT_STROKE_POINTS, MAX_INPAINT_TOTAL_BRUSH_POINTS, NormalizedMaskPoint,
    NormalizedMaskRect,
};

use crate::canvas_transform::{CanvasViewportTransform, layer_natural_size};
use crate::kit::{zonda_button_primary, zonda_button_quiet};
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

/// Command Palette item ID for entering Mask Overlay Mode on the selected Image Layer.
pub const PALETTE_CMD_INPAINT_MASK_OVERLAY_ID: &str = "inpaint.mask_overlay";

/// Default normalized brush radius relative to `min(image_width, image_height)`.
pub const DEFAULT_MASK_BRUSH_RADIUS: f32 = 0.06;

/// Minimum allowed normalized brush radius in Mask Overlay Mode.
pub const MIN_MASK_BRUSH_RADIUS: f32 = 0.01;

/// Maximum allowed normalized brush radius in Mask Overlay Mode.
pub const MAX_MASK_BRUSH_RADIUS: f32 = 0.25;

/// Stable Rune element keys for Mask Overlay Mode.
pub const INPAINT_MASK_OVERLAY_KEY: &str = "inpaint-mask-overlay";
pub const INPAINT_MASK_TOOLBAR_KEY: &str = "inpaint-mask-toolbar";
pub const INPAINT_MASK_TOOL_RECT_BTN_KEY: &str = "inpaint-mask-tool-rect-btn";
pub const INPAINT_MASK_TOOL_BRUSH_BTN_KEY: &str = "inpaint-mask-tool-brush-btn";
pub const INPAINT_MASK_CLEAR_BTN_KEY: &str = "inpaint-mask-clear-btn";
pub const INPAINT_MASK_PROMPT_INPUT_KEY: &str = "inpaint-mask-prompt-input";
pub const INPAINT_MASK_ERASE_BTN_KEY: &str = "inpaint-mask-erase-btn";
pub const INPAINT_MASK_FILL_BTN_KEY: &str = "inpaint-mask-fill-btn";
pub const INPAINT_MASK_CANCEL_BTN_KEY: &str = "inpaint-mask-cancel-btn";
pub const INPAINT_MASK_REGION_PREFIX: &str = "inpaint-mask-region-";

const MIN_RECT_EXTENT: f32 = 1e-4;

/// Tint of masked regions.
const REGION_RGB: [u8; 3] = [235, 87, 115];
const REGION_ALPHA: u8 = 82;

/// Longest side, in points, of a stroke drawing that is scaled unevenly.
const MAX_STRETCHED_DRAWING: f32 = 2048.0;

/// Active drawing tool inside Mask Overlay Mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MaskToolKind {
    #[default]
    Rect,
    Brush,
}

/// Localized validation error returned by [`InpaintMaskOverlayState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InpaintMaskOverlayError {
    NoSelectedLayer,
    LayerNotFound,
    NotImageLayer,
    LayerLocked,
    LayerHidden,
    EmptyMask,
    PromptTooLong,
    InvalidRequest,
}

impl InpaintMaskOverlayError {
    /// Returns the Fluent `.ftl` key describing this validation failure.
    pub const fn message_key(self) -> &'static str {
        match self {
            Self::NoSelectedLayer => "inpaint-mask-err-no-selected-layer",
            Self::LayerNotFound => "inpaint-mask-err-layer-not-found",
            Self::NotImageLayer => "inpaint-mask-err-not-image-layer",
            Self::LayerLocked => "inpaint-mask-err-layer-locked",
            Self::LayerHidden => "inpaint-mask-err-layer-hidden",
            Self::EmptyMask => "inpaint-mask-err-empty-mask",
            Self::PromptTooLong => "inpaint-mask-err-prompt-too-long",
            Self::InvalidRequest => "inpaint-mask-err-invalid-request",
        }
    }
}

/// Non-destructive local UI state for Mask Overlay Mode on a selected Image Layer.
///
/// Inactive by default so all existing canvas and workspace golden snapshots remain pixel-identical.
#[derive(Debug, Clone, PartialEq)]
pub struct InpaintMaskOverlayState {
    active: bool,
    composition_id: Option<String>,
    page_id: Option<String>,
    layer_id: Option<String>,
    asset_id: Option<String>,
    /// Content hash of the asset: relinking puts another file behind the same ID.
    asset_sha256: Option<String>,
    tool: MaskToolKind,
    brush_radius: f32,
    rects: Vec<NormalizedMaskRect>,
    strokes: Vec<InpaintBrushStroke>,
    active_rect_origin: Option<NormalizedMaskPoint>,
    active_rect_current: Option<NormalizedMaskPoint>,
    active_stroke: Option<Vec<NormalizedMaskPoint>>,
    prompt: String,
    apply_mode: InpaintApplyMode,
    submission: Option<InpaintSubmission>,
}

/// Where a submitted mask was sent, and whether the daemon still has to answer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InpaintSubmission {
    project_dir: PathBuf,
    /// `None` once the submission failed.
    waiting_for: Option<u64>,
}

impl Default for InpaintMaskOverlayState {
    fn default() -> Self {
        Self::new()
    }
}

impl InpaintMaskOverlayState {
    pub fn new() -> Self {
        Self {
            active: false,
            composition_id: None,
            page_id: None,
            layer_id: None,
            asset_id: None,
            asset_sha256: None,
            tool: MaskToolKind::Rect,
            brush_radius: DEFAULT_MASK_BRUSH_RADIUS,
            rects: Vec::new(),
            strokes: Vec::new(),
            active_rect_origin: None,
            active_rect_current: None,
            active_stroke: None,
            prompt: String::new(),
            apply_mode: InpaintApplyMode::ReplaceLayerAsset,
            submission: None,
        }
    }

    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Whether this mask was submitted and the daemon has not answered yet. It cannot be edited or
    /// submitted again until then.
    pub(crate) fn is_waiting(&self) -> bool {
        self.submission
            .as_ref()
            .is_some_and(|sent| sent.waiting_for.is_some())
    }

    pub(crate) fn is_waiting_for(&self, request_id: u64) -> bool {
        self.submission
            .as_ref()
            .is_some_and(|sent| sent.waiting_for == Some(request_id))
    }

    pub(crate) fn mark_submitted(&mut self, project_dir: PathBuf, request_id: u64) {
        // Drops what is being drawn: it is not part of the request.
        self.set_tool(self.tool);
        self.submission = Some(InpaintSubmission {
            project_dir,
            waiting_for: Some(request_id),
        });
    }

    pub(crate) fn mark_submission_failed(&mut self) {
        if let Some(sent) = self.submission.as_mut() {
            sent.waiting_for = None;
        }
    }

    fn was_submitted_in(&self, project_dir: &Path) -> bool {
        self.submission
            .as_ref()
            .is_some_and(|sent| sent.project_dir == project_dir)
    }

    fn target_layer<'a>(&self, project: &'a Project) -> Option<&'a zonda_doc::Layer> {
        self.find_target_layer(
            project,
            self.composition_id.as_deref()?,
            self.page_id.as_deref()?,
        )
    }

    /// Whether the target Layer still shows the image this mask was drawn on.
    fn image_is_unchanged(&self, project: &Project) -> bool {
        self.target_layer(project).is_some_and(|layer| {
            matches!(&layer.content, LayerKind::Image { media_id }
                if self.asset_id.as_ref() == Some(media_id)
                    && self.asset_sha256 == media_sha256(project, media_id))
        })
    }

    /// Whether this mask can be shown over its Layer: visible, unlocked, and the same image.
    pub(crate) fn target_is_editable(&self, project: &Project) -> bool {
        self.image_is_unchanged(project)
            && self
                .target_layer(project)
                .is_some_and(|layer| layer.visible && !layer.locked)
    }

    pub fn has_mask(&self) -> bool {
        !self.rects.is_empty() || !self.strokes.is_empty()
    }

    pub const fn tool(&self) -> MaskToolKind {
        self.tool
    }

    pub fn set_tool(&mut self, tool: MaskToolKind) {
        self.tool = tool;
        self.active_rect_origin = None;
        self.active_rect_current = None;
        self.active_stroke = None;
    }

    pub const fn brush_radius(&self) -> f32 {
        self.brush_radius
    }

    pub fn set_brush_radius(&mut self, radius: f32) {
        if !radius.is_finite() {
            return;
        }
        self.brush_radius = radius.clamp(MIN_MASK_BRUSH_RADIUS, MAX_MASK_BRUSH_RADIUS);
    }

    pub fn target_composition_id(&self) -> Option<&str> {
        self.composition_id.as_deref()
    }

    pub fn target_page_id(&self) -> Option<&str> {
        self.page_id.as_deref()
    }

    pub fn target_layer_id(&self) -> Option<&str> {
        self.layer_id.as_deref()
    }

    pub fn target_asset_id(&self) -> Option<&str> {
        self.asset_id.as_deref()
    }

    pub const fn apply_mode(&self) -> InpaintApplyMode {
        self.apply_mode
    }

    pub fn set_apply_mode(&mut self, mode: InpaintApplyMode) {
        self.apply_mode = mode;
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn set_prompt(&mut self, prompt: String) {
        self.prompt = prompt;
    }

    pub fn rects(&self) -> &[NormalizedMaskRect] {
        &self.rects
    }

    pub fn strokes(&self) -> &[InpaintBrushStroke] {
        &self.strokes
    }

    pub fn total_brush_points(&self) -> usize {
        let committed: usize = self.strokes.iter().map(|s| s.points.len()).sum();
        let active = self.active_stroke.as_ref().map_or(0, Vec::len);
        committed.saturating_add(active)
    }

    pub fn active_rect_preview(&self) -> Option<NormalizedMaskRect> {
        let a = self.active_rect_origin?;
        let b = self.active_rect_current?;
        rect_from_two_uv_points(a, b)
    }

    pub fn active_stroke_preview(&self) -> Option<&[NormalizedMaskPoint]> {
        self.active_stroke.as_deref()
    }

    fn find_layer<'a>(
        project: &'a Project,
        composition_id: &str,
        page_id: &str,
        layer_id: &str,
    ) -> Option<&'a zonda_doc::Layer> {
        let comp = project.compositions.get(composition_id)?;
        let CompositionKind::Static { pages } = &comp.body else {
            return None;
        };
        let page = pages.iter().find(|p| p.id == page_id)?;
        page.layers.iter().find(|l| l.id == layer_id)
    }

    fn find_target_layer<'a>(
        &self,
        project: &'a Project,
        composition_id: &str,
        page_id: &str,
    ) -> Option<&'a zonda_doc::Layer> {
        let layer_id = self.layer_id.as_deref()?;
        Self::find_layer(project, composition_id, page_id, layer_id)
    }

    /// Validates that `(composition_id, page_id, layer_id)` identifies an unlocked Image Layer in
    /// `project`, then enters Mask Overlay Mode without mutating `project`.
    pub fn enter_for_selected_layer(
        &mut self,
        project: &Project,
        composition_id: &str,
        page_id: &str,
        layer_id: &str,
    ) -> Result<(), InpaintMaskOverlayError> {
        let layer = Self::find_layer(project, composition_id, page_id, layer_id)
            .ok_or(InpaintMaskOverlayError::LayerNotFound)?;
        if layer.locked {
            return Err(InpaintMaskOverlayError::LayerLocked);
        }
        if !layer.visible {
            return Err(InpaintMaskOverlayError::LayerHidden);
        }
        let media_id = match &layer.content {
            LayerKind::Image { media_id } => media_id.clone(),
            LayerKind::Text {
                text: _,
                style: _,
                language: _,
            }
            | LayerKind::Shape(_) => return Err(InpaintMaskOverlayError::NotImageLayer),
        };

        self.active = true;
        self.composition_id = Some(composition_id.to_string());
        self.page_id = Some(page_id.to_string());
        self.layer_id = Some(layer_id.to_string());
        self.asset_sha256 = media_sha256(project, &media_id);
        self.asset_id = Some(media_id);
        self.rects.clear();
        self.strokes.clear();
        self.active_rect_origin = None;
        self.active_rect_current = None;
        self.active_stroke = None;
        self.prompt.clear();
        self.apply_mode = InpaintApplyMode::ReplaceLayerAsset;
        self.submission = None;
        Ok(())
    }

    /// Maps a Composition canvas pixel coordinate into the target Image Layer's clamped
    /// `[0.0, 1.0] × [0.0, 1.0]` normalized UV space, accounting for `Transform2D`.
    pub fn canvas_point_to_layer_uv(
        &self,
        project: &Project,
        composition_id: &str,
        page_id: &str,
        canvas_point: [f32; 2],
    ) -> Option<NormalizedMaskPoint> {
        let [cx, cy] = canvas_point;
        if !cx.is_finite() || !cy.is_finite() {
            return None;
        }
        let layer = self.find_target_layer(project, composition_id, page_id)?;
        let [nat_w, nat_h] = layer_natural_size(project, layer)?;
        if nat_w <= 0.0 || nat_h <= 0.0 {
            return None;
        }

        let t = layer.transform;
        if !t.scale_x.is_finite()
            || !t.scale_y.is_finite()
            || t.scale_x.abs() < 1e-6
            || t.scale_y.abs() < 1e-6
        {
            return None;
        }
        let dx = f64::from(cx) - f64::from(t.x);
        let dy = f64::from(cy) - f64::from(t.y);
        let rad = -f64::from(t.rotation_deg).to_radians();
        let (sin_r, cos_r) = rad.sin_cos();
        let rx = dx * cos_r - dy * sin_r;
        let ry = dx * sin_r + dy * cos_r;
        let lx = rx / f64::from(t.scale_x);
        let ly = ry / f64::from(t.scale_y);

        let u = (lx / f64::from(nat_w) + 0.5).clamp(0.0, 1.0) as f32;
        let v = (ly / f64::from(nat_h) + 0.5).clamp(0.0, 1.0) as f32;
        if !u.is_finite() || !v.is_finite() {
            return None;
        }
        Some(NormalizedMaskPoint { x: u, y: v })
    }

    /// Maps a normalized `[0.0, 1.0]` UV point on the target Image Layer back into Composition
    /// canvas pixel coordinates.
    pub fn layer_uv_to_canvas_point(
        &self,
        project: &Project,
        composition_id: &str,
        page_id: &str,
        uv: NormalizedMaskPoint,
    ) -> Option<[f32; 2]> {
        if !uv.x.is_finite() || !uv.y.is_finite() {
            return None;
        }
        let layer = self.find_target_layer(project, composition_id, page_id)?;
        let [nat_w, nat_h] = layer_natural_size(project, layer)?;
        let t = layer.transform;
        let lx = (f64::from(uv.x) - 0.5) * f64::from(nat_w) * f64::from(t.scale_x);
        let ly = (f64::from(uv.y) - 0.5) * f64::from(nat_h) * f64::from(t.scale_y);
        let rad = f64::from(t.rotation_deg).to_radians();
        let (sin_r, cos_r) = rad.sin_cos();
        let cx = f64::from(t.x) + (lx * cos_r - ly * sin_r);
        let cy = f64::from(t.y) + (lx * sin_r + ly * cos_r);
        let (cx, cy) = (cx as f32, cy as f32);
        if !cx.is_finite() || !cy.is_finite() {
            return None;
        }
        Some([cx, cy])
    }

    pub fn begin_drag(&mut self, uv: NormalizedMaskPoint) {
        if !self.active || self.is_waiting() {
            return;
        }
        let Some(clamped) = clamp_uv(uv) else {
            return;
        };
        match self.tool {
            MaskToolKind::Rect => {
                // `InpaintMask` submits a single geometry mode; clear any prior brush strokes so
                // what is visible on canvas always matches what gets submitted.
                self.strokes.clear();
                self.active_rect_origin = Some(clamped);
                self.active_rect_current = Some(clamped);
                self.active_stroke = None;
            }
            MaskToolKind::Brush => {
                self.rects.clear();
                self.active_rect_origin = None;
                self.active_rect_current = None;
                let committed_points: usize = self.strokes.iter().map(|s| s.points.len()).sum();
                if self.strokes.len() < MAX_INPAINT_BRUSH_STROKES
                    && committed_points < MAX_INPAINT_TOTAL_BRUSH_POINTS
                {
                    self.active_stroke = Some(vec![clamped]);
                } else {
                    self.active_stroke = None;
                }
            }
        }
    }

    pub fn update_drag(&mut self, uv: NormalizedMaskPoint) {
        if !self.active {
            return;
        }
        let Some(clamped) = clamp_uv(uv) else {
            return;
        };
        match self.tool {
            MaskToolKind::Rect => {
                if self.active_rect_origin.is_some() {
                    self.active_rect_current = Some(clamped);
                }
            }
            MaskToolKind::Brush => {
                let committed_points: usize = self.strokes.iter().map(|s| s.points.len()).sum();
                if let Some(points) = self.active_stroke.as_mut()
                    && points.last().copied() != Some(clamped)
                    && points.len() < MAX_INPAINT_STROKE_POINTS
                    && committed_points.saturating_add(points.len())
                        < MAX_INPAINT_TOTAL_BRUSH_POINTS
                {
                    points.push(clamped);
                }
            }
        }
    }

    pub fn end_drag(&mut self) {
        if !self.active {
            return;
        }
        match self.tool {
            MaskToolKind::Rect => {
                if let Some(rect) = self.active_rect_preview()
                    && self.rects.len() < MAX_INPAINT_MASK_RECTS
                {
                    self.rects.push(rect);
                }
                self.active_rect_origin = None;
                self.active_rect_current = None;
            }
            MaskToolKind::Brush => {
                let committed_points: usize = self.strokes.iter().map(|s| s.points.len()).sum();
                if let Some(points) = self.active_stroke.take()
                    && !points.is_empty()
                    && self.strokes.len() < MAX_INPAINT_BRUSH_STROKES
                    && committed_points.saturating_add(points.len())
                        <= MAX_INPAINT_TOTAL_BRUSH_POINTS
                {
                    self.strokes.push(InpaintBrushStroke {
                        points,
                        radius: self.brush_radius,
                    });
                }
            }
        }
    }

    pub fn clear_mask(&mut self) {
        self.rects.clear();
        self.strokes.clear();
        self.active_rect_origin = None;
        self.active_rect_current = None;
        self.active_stroke = None;
    }

    pub fn cancel(&mut self) {
        self.active = false;
        self.composition_id = None;
        self.page_id = None;
        self.layer_id = None;
        self.asset_id = None;
        self.asset_sha256 = None;
        self.clear_mask();
        self.prompt.clear();
        self.submission = None;
    }

    fn build_mask(&self) -> Result<InpaintMask, InpaintMaskOverlayError> {
        match self.tool {
            MaskToolKind::Rect => {
                if !self.rects.is_empty() {
                    Ok(InpaintMask::NormalizedRects {
                        rects: self.rects.clone(),
                    })
                } else if !self.strokes.is_empty() {
                    Ok(InpaintMask::BrushStrokes {
                        strokes: self.strokes.clone(),
                    })
                } else {
                    Err(InpaintMaskOverlayError::EmptyMask)
                }
            }
            MaskToolKind::Brush => {
                if !self.strokes.is_empty() {
                    Ok(InpaintMask::BrushStrokes {
                        strokes: self.strokes.clone(),
                    })
                } else if !self.rects.is_empty() {
                    Ok(InpaintMask::NormalizedRects {
                        rects: self.rects.clone(),
                    })
                } else {
                    Err(InpaintMaskOverlayError::EmptyMask)
                }
            }
        }
    }

    /// Builds a validated Magic Erase (`prompt: None`) [`InpaintEditRequest`].
    pub fn build_erase_request(
        &self,
        tool_id: Option<String>,
    ) -> Result<InpaintEditRequest, InpaintMaskOverlayError> {
        if !self.active {
            return Err(InpaintMaskOverlayError::NoSelectedLayer);
        }
        let mask = self.build_mask()?;
        let request = InpaintEditRequest {
            asset_id: self.asset_id.clone(),
            composition_id: self.composition_id.clone(),
            page_id: self.page_id.clone(),
            layer_id: self.layer_id.clone(),
            tool_id,
            mask,
            prompt: None,
            seed: None,
            apply_mode: self.apply_mode,
        };
        request
            .validate()
            .map_err(|_| InpaintMaskOverlayError::InvalidRequest)?;
        Ok(request)
    }

    /// Builds a validated Generative Fill [`InpaintEditRequest`] using the current prompt.
    pub fn build_fill_request(
        &self,
        tool_id: Option<String>,
    ) -> Result<InpaintEditRequest, InpaintMaskOverlayError> {
        if !self.active {
            return Err(InpaintMaskOverlayError::NoSelectedLayer);
        }
        if self.prompt.len() > MAX_INPAINT_PROMPT_BYTES || self.prompt.contains('\0') {
            return Err(InpaintMaskOverlayError::PromptTooLong);
        }
        let mask = self.build_mask()?;
        let trimmed = self.prompt.trim();
        let prompt = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        let request = InpaintEditRequest {
            asset_id: self.asset_id.clone(),
            composition_id: self.composition_id.clone(),
            page_id: self.page_id.clone(),
            layer_id: self.layer_id.clone(),
            tool_id,
            mask,
            prompt,
            seed: None,
            apply_mode: self.apply_mode,
        };
        request
            .validate()
            .map_err(|_| InpaintMaskOverlayError::InvalidRequest)?;
        Ok(request)
    }
}

fn media_sha256(project: &Project, media_id: &str) -> Option<String> {
    project.media.get(media_id).map(|media| media.sha256.clone())
}

/// Submitted masks that are not on screen, because the user went elsewhere before the daemon started
/// the job. Each stays with its Project, Page and image until its submission succeeds.
#[derive(Debug, Default)]
pub(crate) struct KeptInpaintMasks(Vec<InpaintMaskOverlayState>);

impl KeptInpaintMasks {
    /// Closes the overlay. Keeps its mask and prompt if they were submitted without success so far.
    pub(crate) fn close(&mut self, overlay: &mut InpaintMaskOverlayState, prompt: &mut TextEdit) {
        if overlay.active && overlay.has_mask() && overlay.submission.is_some() {
            overlay.set_prompt(prompt.text.clone());
            // Drops what is being drawn: only finished regions are submitted.
            overlay.set_tool(overlay.tool);
            self.0.push(overlay.clone());
        }
        overlay.cancel();
        prompt.clear();
    }

    /// Applies the answer to `request_id`: forgets the mask when the job `started`, otherwise makes
    /// it editable again. Returns whether a mask was made editable.
    pub(crate) fn settle(&mut self, request_id: u64, started: bool) -> bool {
        if started {
            self.0.retain(|mask| !mask.is_waiting_for(request_id));
            return false;
        }
        let failed = self
            .0
            .iter_mut()
            .find(|mask| mask.is_waiting_for(request_id));
        failed.map(|mask| mask.mark_submission_failed()).is_some()
    }

    pub(crate) fn has_mask_of(&self, project_dir: &Path) -> bool {
        self.0.iter().any(|mask| mask.was_submitted_in(project_dir))
    }

    /// Takes the mask of `layer_id` on this Page, or of any of its Layers without one. Only a mask
    /// whose Layer can be edited and still shows the same image is returned.
    pub(crate) fn take(
        &mut self,
        project_dir: &Path,
        project: &Project,
        composition_id: &str,
        page_id: &str,
        layer_id: Option<&str>,
    ) -> Option<InpaintMaskOverlayState> {
        let idx = self.0.iter().position(|mask| {
            mask.was_submitted_in(project_dir)
                && mask.target_composition_id() == Some(composition_id)
                && mask.target_page_id() == Some(page_id)
                && layer_id.is_none_or(|id| mask.target_layer_id() == Some(id))
                && mask.target_is_editable(project)
        })?;
        Some(self.0.remove(idx))
    }
}

fn clamp_uv(uv: NormalizedMaskPoint) -> Option<NormalizedMaskPoint> {
    if !uv.x.is_finite() || !uv.y.is_finite() {
        return None;
    }
    Some(NormalizedMaskPoint {
        x: uv.x.clamp(0.0, 1.0),
        y: uv.y.clamp(0.0, 1.0),
    })
}

fn rect_from_two_uv_points(
    a: NormalizedMaskPoint,
    b: NormalizedMaskPoint,
) -> Option<NormalizedMaskRect> {
    let x0 = a.x.min(b.x).clamp(0.0, 1.0);
    let y0 = a.y.min(b.y).clamp(0.0, 1.0);
    let x1 = a.x.max(b.x).clamp(0.0, 1.0);
    let y1 = a.y.max(b.y).clamp(0.0, 1.0);
    let width = (x1 - x0).min(1.0 - x0);
    let height = (y1 - y0).min(1.0 - y0);
    if !width.is_finite()
        || !height.is_finite()
        || width < MIN_RECT_EXTENT
        || height < MIN_RECT_EXTENT
    {
        return None;
    }
    Some(NormalizedMaskRect {
        x: x0,
        y: y0,
        width,
        height,
    })
}

/// Computes an oriented slot-local rectangle (`[x, y, w, h]` centered at the rotated box's
/// slot-local center, paired with `rotation_rad`) so rotated Image Layers render aligned overlays.
fn oriented_slot_rect_for_uv_box(
    state: &InpaintMaskOverlayState,
    project: &Project,
    comp_id: &str,
    page_id: &str,
    vp: &CanvasViewportTransform,
    uv_rect: NormalizedMaskRect,
) -> Option<([f32; 4], f32)> {
    let layer = state.find_target_layer(project, comp_id, page_id)?;
    let [nat_w, nat_h] = layer_natural_size(project, layer)?;
    let t = layer.transform;
    let center_uv = NormalizedMaskPoint {
        x: uv_rect.x + uv_rect.width * 0.5,
        y: uv_rect.y + uv_rect.height * 0.5,
    };
    let center_canvas = state.layer_uv_to_canvas_point(project, comp_id, page_id, center_uv)?;
    let [cx, cy] = vp.canvas_to_slot_local(center_canvas)?;

    let scale_x = vp.fitted_rect[2] / (vp.canvas_width as f32).max(1.0);
    let scale_y = vp.fitted_rect[3] / (vp.canvas_height as f32).max(1.0);
    let w = (uv_rect.width * nat_w * t.scale_x.abs() * scale_x).max(2.0);
    let h = (uv_rect.height * nat_h * t.scale_y.abs() * scale_y).max(2.0);
    let x = cx - w * 0.5;
    let y = cy - h * 0.5;
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
        return None;
    }
    Some(([x, y, w, h], t.rotation_deg.to_radians()))
}

/// Renders the lightweight non-destructive Mask Overlay Mode visual elements (bounding highlight,
/// drawn rect/brush preview regions, and docked floating toolbar) over `viewport_layer`.
pub(crate) fn append_inpaint_mask_overlay_children(
    mut viewport_layer: El,
    s: &ShellState,
    project: &Project,
    comp_id: &str,
    page_id: &str,
    vp: &CanvasViewportTransform,
) -> El {
    if !s.inpaint_mask.is_active() {
        return viewport_layer;
    }
    let t = s.theme;

    // 1. Target layer overlay frame + drawn mask preview regions (honoring layer rotation).
    if let Some(([ox, oy, ow, oh], rot_rad)) = oriented_slot_rect_for_uv_box(
        &s.inpaint_mask,
        project,
        comp_id,
        page_id,
        vp,
        NormalizedMaskRect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        },
    ) {
        let overlay_label = s.catalog.lookup("inpaint-mask-overlay-title");
        viewport_layer = viewport_layer.child(
            el().key(INPAINT_MASK_OVERLAY_KEY)
                .label(overlay_label)
                .absolute(ox, oy)
                .size(ow, oh)
                .border(2.0, t.accent_rose)
                .rotate(rot_rad)
                .motion(Spring::NONE),
        );
    }

    let mut region_index = 0usize;
    let [r, g, b] = REGION_RGB;
    let region_fill = rune::Color::srgba_u8(r, g, b, REGION_ALPHA);

    for &rect in s.inpaint_mask.rects() {
        if let Some(([rx, ry, rw, rh], rot_rad)) =
            oriented_slot_rect_for_uv_box(&s.inpaint_mask, project, comp_id, page_id, vp, rect)
        {
            viewport_layer = viewport_layer.child(
                el().key(format!("{INPAINT_MASK_REGION_PREFIX}{region_index}"))
                    .absolute(rx, ry)
                    .size(rw, rh)
                    .fill(region_fill)
                    .border(1.5, t.accent_rose)
                    .rotate(rot_rad)
                    .motion(Spring::NONE),
            );
            region_index = region_index.saturating_add(1);
        }
    }

    if let Some(live_rect) = s.inpaint_mask.active_rect_preview()
        && let Some(([rx, ry, rw, rh], rot_rad)) = oriented_slot_rect_for_uv_box(
            &s.inpaint_mask,
            project,
            comp_id,
            page_id,
            vp,
            live_rect,
        )
    {
        viewport_layer = viewport_layer.child(
            el().key(format!("{INPAINT_MASK_REGION_PREFIX}{region_index}"))
                .absolute(rx, ry)
                .size(rw, rh)
                .fill(region_fill)
                .border(1.5, t.accent_amber)
                .rotate(rot_rad)
                .motion(Spring::NONE),
        );
        region_index = region_index.saturating_add(1);
    }

    viewport_layer = viewport_layer.children(brush_strokes_overlay(
        &s.inpaint_mask,
        project,
        comp_id,
        page_id,
        vp,
        region_index,
    ));

    // 2. Compact two-row floating toolbar strictly within `vp.slot_rect` so both wide
    // `editor-first` and narrow `chat-first` canvases (including Spanish copy) render with
    // zero horizontal overflow warnings and zero canvas layout shift.
    let slot_w = vp.slot_rect[2].max(0.0);
    let slot_h = vp.slot_rect[3].max(0.0);
    let max_bar_w = (slot_w - 16.0).max(0.0);
    let bar_w = max_bar_w.min(560.0);
    let bar_h = 98.0;
    let bar_x = ((slot_w - bar_w) * 0.5).max(8.0);
    let bar_y = (slot_h - bar_h - 8.0).max(8.0);

    let kit = &s.kit;
    let rect_label = s.catalog.lookup("inpaint-mask-tool-rect");
    let brush_label = s.catalog.lookup("inpaint-mask-tool-brush");
    let clear_label = s.catalog.lookup("inpaint-mask-clear");
    let erase_label = s.catalog.lookup("inpaint-mask-erase");
    let fill_label = s.catalog.lookup("inpaint-mask-fill");
    let cancel_label = s.catalog.lookup("inpaint-mask-cancel");
    let prompt_placeholder = s.catalog.lookup("inpaint-mask-prompt-placeholder");
    let is_waiting = s.inpaint_mask.is_waiting();
    let hint_text = s.catalog.lookup(if is_waiting {
        "inpaint-mask-sending-hint"
    } else {
        "inpaint-mask-hint"
    });

    let rect_active = s.inpaint_mask.tool() == MaskToolKind::Rect;
    let brush_active = s.inpaint_mask.tool() == MaskToolKind::Brush;
    let has_mask = s.inpaint_mask.has_mask();
    let has_prompt = !s.inpaint_prompt_edit.text.trim().is_empty();

    let rect_btn = if rect_active {
        zonda_button_primary(rect_label, kit)
    } else {
        zonda_button_quiet(rect_label, kit)
    }
    .control_size(ControlSize::Small)
    .disabled(is_waiting)
    .on_press(|s: &mut ShellState, tx: &mut Tx| {
        tx.instant();
        s.inpaint_mask.set_tool(MaskToolKind::Rect);
    })
    .build(kit)
    .key(INPAINT_MASK_TOOL_RECT_BTN_KEY);

    let brush_btn = if brush_active {
        zonda_button_primary(brush_label, kit)
    } else {
        zonda_button_quiet(brush_label, kit)
    }
    .control_size(ControlSize::Small)
    .disabled(is_waiting)
    .on_press(|s: &mut ShellState, tx: &mut Tx| {
        tx.instant();
        s.inpaint_mask.set_tool(MaskToolKind::Brush);
    })
    .build(kit)
    .key(INPAINT_MASK_TOOL_BRUSH_BTN_KEY);

    let clear_btn = zonda_button_quiet(clear_label, kit)
        .control_size(ControlSize::Small)
        .disabled(!has_mask || is_waiting)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.inpaint_mask.clear_mask();
        })
        .build(kit)
        .key(INPAINT_MASK_CLEAR_BTN_KEY);

    let erase_btn = zonda_button_primary(erase_label, kit)
        .control_size(ControlSize::Small)
        .disabled(!has_mask || is_waiting)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.submit_inpaint_mask_edit(false);
        })
        .build(kit)
        .key(INPAINT_MASK_ERASE_BTN_KEY);

    let fill_btn = zonda_button_quiet(fill_label, kit)
        .control_size(ControlSize::Small)
        .disabled(!has_mask || !has_prompt || is_waiting)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.submit_inpaint_mask_edit(true);
        })
        .build(kit)
        .key(INPAINT_MASK_FILL_BTN_KEY);

    let cancel_btn = zonda_button_quiet(cancel_label, kit)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.discard_inpaint_mask_overlay();
        })
        .build(kit)
        .key(INPAINT_MASK_CANCEL_BTN_KEY);

    let prompt_input = TextInput::new(&s.inpaint_prompt_edit)
        .label(prompt_placeholder.clone())
        .placeholder(prompt_placeholder)
        .text_style(DirectionCTheme::sans(11.5, 400.0))
        .height(26.0)
        .width(None)
        .disabled(is_waiting)
        .on_edit(|s: &mut ShellState| &mut s.inpaint_prompt_edit)
        .on_submit(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            let use_prompt = !s.inpaint_prompt_edit.text.trim().is_empty();
            s.submit_inpaint_mask_edit(use_prompt);
        })
        .build(kit)
        .key(INPAINT_MASK_PROMPT_INPUT_KEY)
        .grow(1.0)
        .min_w(60.0);

    let tools_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            row()
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .child(rect_btn)
                .child(brush_btn)
                .child(clear_btn),
        )
        .child(cancel_btn);

    let actions_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .child(prompt_input)
        .child(erase_btn)
        .child(fill_btn);

    let hint_row = text(hint_text)
        .w_full()
        .min_w(0.0)
        .truncate()
        .font(DirectionCTheme::sans(10.5, 400.0))
        .color(t.text_muted);

    let toolbar = col()
        .key(INPAINT_MASK_TOOLBAR_KEY)
        .absolute(bar_x, bar_y)
        .w(bar_w)
        .px(10.0)
        .py(8.0)
        .gap(6.0)
        .fill(t.bg_surface_raised)
        .border(1.0, t.border_strong)
        .radius(6.0)
        .child(tools_row)
        .child(actions_row)
        .child(hint_row);

    viewport_layer.child(toolbar)
}

/// How large to draw strokes of an `image`, in points per image pixel, and how to scale the drawing
/// per axis so that it fills an image shown at `stretch` points per image pixel.
///
/// Strokes are round in image pixels, so an unevenly stretched image needs an uneven scale. Rune
/// draws that through a texture and drops the scale when the texture gets too large.
fn stroke_drawing_scale(image: [f32; 2], stretch: [f32; 2]) -> (f32, [f32; 2]) {
    let [x, y] = stretch;
    let larger = x.max(y);
    if (x - y).abs() <= larger * 1e-4 {
        return (larger, [1.0, 1.0]);
    }
    let scale = larger.min(MAX_STRETCHED_DRAWING / image[0].max(image[1]));
    (scale, [x / scale, y / scale])
}

/// Draws every brush stroke, also the one in progress, as the capsules the daemon rasterizes: the
/// radius is in image pixels, so it stretches, mirrors and turns with the Layer.
///
/// The strokes are opaque inside one translucent group cut at the image's edges. So the tint is even
/// where strokes overlap, and it costs the same few layers however many strokes there are.
fn brush_strokes_overlay(
    state: &InpaintMaskOverlayState,
    project: &Project,
    comp_id: &str,
    page_id: &str,
    vp: &CanvasViewportTransform,
    first_region_index: usize,
) -> Option<El> {
    let live = state
        .active_stroke_preview()
        .map(|points| (points, state.brush_radius()));
    let mut strokes = state
        .strokes()
        .iter()
        .map(|stroke| (stroke.points.as_slice(), stroke.radius))
        .chain(live)
        .peekable();
    strokes.peek()?;

    let layer = state.find_target_layer(project, comp_id, page_id)?;
    let [image_w, image_h] = layer_natural_size(project, layer)?;
    let whole_image = NormalizedMaskRect {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };
    let ([x, y, w, h], rotation) =
        oriented_slot_rect_for_uv_box(state, project, comp_id, page_id, vp, whole_image)?;

    let (scale, squeeze) = stroke_drawing_scale([image_w, image_h], [w / image_w, h / image_h]);
    let [draw_w, draw_h] = [image_w * scale, image_h * scale];
    let mut drawing = el()
        .absolute((w - draw_w) * 0.5, (h - draw_h) * 0.5)
        .size(draw_w, draw_h)
        .scale_xy(squeeze[0], squeeze[1])
        .motion(Spring::NONE);
    let [r, g, b] = REGION_RGB;
    let color = rune::Color::srgba_u8(r, g, b, 255);
    let flip_x = layer.transform.scale_x < 0.0;
    let flip_y = layer.transform.scale_y < 0.0;
    for (index, (points, radius)) in strokes.enumerate() {
        let mut path: Vec<[f32; 2]> = points
            .iter()
            .map(|point| {
                let x = if flip_x { 1.0 - point.x } else { point.x };
                let y = if flip_y { 1.0 - point.y } else { point.y };
                [x * draw_w, y * draw_h]
            })
            .collect();
        if let [dot] = path[..] {
            path.push(dot);
        }
        let radius_px = (radius * image_w.min(image_h)).max(1.0);
        let shape =
            Shape::new().stroke_with(path, false, 2.0 * radius_px * scale, LineCap::Round, color);
        drawing = drawing.child(
            canvas(shape)
                .key(format!(
                    "{INPAINT_MASK_REGION_PREFIX}{}",
                    first_region_index.saturating_add(index)
                ))
                .absolute(0.0, 0.0)
                .size(draw_w, draw_h)
                .motion(Spring::NONE),
        );
    }
    Some(
        el().key("inpaint-mask-strokes")
            .absolute(x, y)
            .size(w, h)
            .clip_rounded(0.0)
            .opacity(f32::from(REGION_ALPHA) / 255.0)
            .rotate(rotation)
            .motion(Spring::NONE)
            .child(drawing),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stroke_drawing_is_scaled_only_when_uneven_and_never_too_large() {
        let image = [240.0, 80.0];
        assert_eq!(
            stroke_drawing_scale(image, [150.0, 150.0]),
            (150.0, [1.0, 1.0])
        );
        for stretch in [[2.0, 3.0], [150.0, 2.0], [0.1, 150.0]] {
            let (scale, squeeze) = stroke_drawing_scale(image, stretch);
            assert!(240.0 * scale <= MAX_STRETCHED_DRAWING + 0.1, "{stretch:?}");
            for axis in [0, 1] {
                let shown = scale * squeeze[axis];
                assert!((shown / stretch[axis] - 1.0).abs() < 1e-5, "{stretch:?}");
            }
        }
    }
}

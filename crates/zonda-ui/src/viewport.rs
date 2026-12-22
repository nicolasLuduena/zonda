use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rune::compose::{Compositor, Frame};
use rune::wgpu;
use zonda_doc::{
    ColorRgba, CompositionKind, EvaluatedFrame, EvaluatedLayer, EvaluatedScene, MAX_STATIC_PAGES,
    Page, Project, eval_static_composition_pages,
};
use zonda_media::{ColorRange, ColorSpace, VideoFrame};
use zonda_proto::{Command, Transaction};
use zonda_render::{
    DeviceKey as RenderDeviceKey, GuideOverlayConfig, ProjectFonts, SceneRenderer, ViewportDrawParams,
    Yuv420pPlaneData, YuvColorRange, YuvColorSpace, clamp_scissor,
};

use crate::canvas_transform::ViewportEffectSiteMetrics;
use crate::playback::{ActiveVideoViewportSnapshot, VideoStreamSource};

/// Stable `El::effect` slot mark reserving the main static GPU canvas viewport inside `zonda-ui`.
pub const CANVAS_VIEWPORT_SLOT: u32 = 1;

/// Minimum finite viewport zoom multiplier permitted for GPU canvas/guide projection.
pub const MIN_VIEWPORT_ZOOM: f32 = 0.05;

/// Maximum finite viewport zoom multiplier permitted for GPU canvas/guide projection.
pub const MAX_VIEWPORT_ZOOM: f32 = 64.0;

const MAX_FITTED_RECT_COORD: f32 = 1e18;
const DEFAULT_NEW_PAGE_WIDTH: u32 = 1080;
const DEFAULT_NEW_PAGE_HEIGHT: u32 = 1080;

/// Cached pure evaluation of the active static [`Page`] at `t = 0` ready for GPU compositing.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveStaticCanvas {
    pub project_dir: PathBuf,
    pub composition_id: String,
    pub composition_name: String,
    pub page_id: String,
    pub page_name: String,
    pub page_index: usize,
    pub page_count: usize,
    pub revision: u64,
    pub scene: EvaluatedScene,
    /// Fonts the Project's text layers can use by name.
    pub fonts: ProjectFonts,
}

/// Host state contract exposing the evaluated active static canvas or timed video viewport
/// to [`ViewportCompositor`].
pub trait ViewportHost: 'static {
    fn active_static_canvas(&self) -> Option<&ActiveStaticCanvas>;

    fn active_video_viewport(&self) -> Option<ActiveVideoViewportSnapshot> {
        None
    }

    fn active_guide_overlay(&self) -> Option<GuideOverlayConfig> {
        None
    }

    fn viewport_zoom(&self) -> f32 {
        1.0
    }

    fn viewport_pan(&self) -> [f32; 2] {
        [0.0, 0.0]
    }

    fn viewport_site_metrics_slot(&self) -> Option<Arc<Mutex<Option<ViewportEffectSiteMetrics>>>> {
        None
    }

    fn has_pending_deferred_work(&self) -> bool {
        false
    }
}

/// Resolves the active static [`zonda_doc::Composition`] from `project` if one is active.
///
/// Priority:
/// 1. `selected_deliverable_id`'s composition (if present and static)
/// 2. `selected_composition_id` (if present and static)
/// 3. First deliverable's composition (if present)
/// 4. First composition in `project.compositions`
///
/// Returns `None` if the resolved composition is timed or the project has no compositions.
pub fn resolve_active_static_composition<'a>(
    project: &'a Project,
    selected_deliverable_id: Option<&str>,
    selected_composition_id: Option<&str>,
) -> Option<(&'a str, &'a str, &'a [Page])> {
    let comp_id = selected_deliverable_id
        .and_then(|deliv_id| project.deliverables.get(deliv_id))
        .map(|deliv| deliv.composition_id.as_str())
        .or_else(|| {
            selected_composition_id.filter(|cid| project.compositions.contains_key(*cid))
        })
        .or_else(|| {
            project
                .deliverables
                .values()
                .next()
                .map(|deliv| deliv.composition_id.as_str())
        })
        .or_else(|| project.compositions.keys().next().map(String::as_str))?;

    let comp = project.compositions.get(comp_id)?;
    match &comp.body {
        CompositionKind::Static { pages } => {
            Some((comp.id.as_str(), comp.name.as_str(), pages.as_slice()))
        }
        CompositionKind::Timed { timeline: _ } => None,
    }
}

/// Purely evaluates the active [`Page`] of the active static [`zonda_doc::Composition`] at `t = 0`.
pub fn evaluate_active_static_canvas(
    project_dir: &Path,
    project: &Project,
    revision: u64,
    selected_deliverable_id: Option<&str>,
    selected_composition_id: Option<&str>,
    selected_page_id: Option<&str>,
) -> Option<ActiveStaticCanvas> {
    let (comp_id, comp_name, pages) =
        resolve_active_static_composition(project, selected_deliverable_id, selected_composition_id)?;
    if pages.is_empty() {
        return None;
    }

    let page_index = selected_page_id
        .and_then(|pid| pages.iter().position(|p| p.id == pid))
        .unwrap_or(0);
    let page = pages.get(page_index)?;
    let evaluated_pages = eval_static_composition_pages(project, comp_id).ok()?;
    let scene = evaluated_pages.get(page_index)?.clone();

    Some(ActiveStaticCanvas {
        project_dir: project_dir.to_path_buf(),
        composition_id: comp_id.to_string(),
        composition_name: comp_name.to_string(),
        page_id: page.id.clone(),
        page_name: page.name.clone(),
        page_index,
        page_count: pages.len(),
        revision,
        scene,
        fonts: ProjectFonts::load(project_dir, project),
    })
}

/// Computes an integer-snapped, centered, aspect-ratio-preserving destination rectangle `[x, y, w, h]`
/// in device pixels for a `canvas_width x canvas_height` canvas fitted inside `slot_rect`.
pub fn fit_canvas_rect_in_slot(
    slot_rect: [f32; 4],
    canvas_width: u32,
    canvas_height: u32,
) -> Option<[f32; 4]> {
    fit_canvas_rect_in_slot_with_zoom(slot_rect, canvas_width, canvas_height, 1.0)
}

/// Computes an aspect-ratio-preserving destination rectangle `[x, y, w, h]` for a
/// `canvas_width x canvas_height` canvas fitted inside `slot_rect`, scaled by `zoom`
/// (`zoom == 1.0` matches [`fit_canvas_rect_in_slot`] identically) and centered in `slot_rect`.
pub fn fit_canvas_rect_in_slot_with_zoom(
    slot_rect: [f32; 4],
    canvas_width: u32,
    canvas_height: u32,
    zoom: f32,
) -> Option<[f32; 4]> {
    fit_canvas_rect_in_slot_with_zoom_and_pan(slot_rect, canvas_width, canvas_height, zoom, [0.0, 0.0])
}

/// Single-source viewport fit math shared by both GPU compositing and interactive hit-testing:
/// computes the destination rectangle `[x, y, w, h]` for a `canvas_width x canvas_height` canvas
/// fitted inside `slot_rect`, scaled by `zoom` (clamped to [`MIN_VIEWPORT_ZOOM`]..=[`MAX_VIEWPORT_ZOOM`]),
/// and translated by `pan` (in the same coordinate units as `slot_rect`).
///
/// At `zoom == 1.0` and `pan == [0.0, 0.0]`, this returns the exact integer-snapped fit of
/// [`fit_canvas_rect_in_slot`]. Scaling the base fit directly guarantees 0.0px drift between
/// `zonda-render` drawing and [`crate::canvas_transform::CanvasViewportTransform`].
pub fn fit_canvas_rect_in_slot_with_zoom_and_pan(
    slot_rect: [f32; 4],
    canvas_width: u32,
    canvas_height: u32,
    zoom: f32,
    pan: [f32; 2],
) -> Option<[f32; 4]> {
    if !zoom.is_finite() || zoom <= 0.0 {
        return None;
    }
    let [pan_x, pan_y] = pan;
    if !pan_x.is_finite() || !pan_y.is_finite() {
        return None;
    }
    if canvas_width == 0 || canvas_height == 0 {
        return None;
    }
    if !slot_rect.iter().all(|v| v.is_finite()) {
        return None;
    }
    let [slot_x, slot_y, slot_w, slot_h] = slot_rect;
    if slot_w <= 0.0 || slot_h <= 0.0 {
        return None;
    }

    let cw = f64::from(canvas_width);
    let ch = f64::from(canvas_height);
    let sw = f64::from(slot_w);
    let sh = f64::from(slot_h);
    let base_scale = (sw / cw).min(sh / ch);
    if !base_scale.is_finite() || base_scale <= 0.0 {
        return None;
    }

    let base_w = (cw * base_scale).floor().max(1.0).min(sw.floor().max(1.0));
    let base_h = (ch * base_scale).floor().max(1.0).min(sh.floor().max(1.0));
    let base_x = (f64::from(slot_x) + (sw - base_w) * 0.5).floor();
    let base_y = (f64::from(slot_y) + (sh - base_h) * 0.5).floor();

    let clamped_zoom = zoom.clamp(MIN_VIEWPORT_ZOOM, MAX_VIEWPORT_ZOOM);
    let is_unit_zoom = (clamped_zoom - 1.0).abs() <= f32::EPSILON;

    let out = if is_unit_zoom && pan_x == 0.0 && pan_y == 0.0 {
        [base_x as f32, base_y as f32, base_w as f32, base_h as f32]
    } else {
        let z = f64::from(clamped_zoom);
        let fit_w = (base_w * z) as f32;
        let fit_h = (base_h * z) as f32;
        let fit_x = (base_x + base_w * 0.5 - f64::from(fit_w) * 0.5 + f64::from(pan_x)) as f32;
        let fit_y = (base_y + base_h * 0.5 - f64::from(fit_h) * 0.5 + f64::from(pan_y)) as f32;
        [fit_x, fit_y, fit_w, fit_h]
    };

    if !out
        .iter()
        .all(|v| v.is_finite() && v.abs() <= MAX_FITTED_RECT_COORD)
        || out[2] <= 0.0
        || out[3] <= 0.0
    {
        return None;
    }
    Some(out)
}

/// Converts Rune's `EffectSite` metrics into `zonda-render`'s plain, Rune-free [`ViewportDrawParams`].
///
/// Preserves isolated layer `origin`, `size`, `format`, `scissor`, `srgb_blend`, and `opacity`,
/// returning `None` if the slot has non-positive bounds or is completely clipped by `scissor`.
#[allow(clippy::too_many_arguments)]
pub fn build_viewport_draw_params(
    slot_rect: [f32; 4],
    origin: [f32; 2],
    target_size: [u32; 2],
    scissor: [u32; 4],
    format: wgpu::TextureFormat,
    srgb_blend: bool,
    opacity: f32,
    canvas_width: u32,
    canvas_height: u32,
) -> Option<ViewportDrawParams> {
    build_viewport_draw_params_with_zoom(
        slot_rect,
        origin,
        target_size,
        scissor,
        format,
        srgb_blend,
        opacity,
        canvas_width,
        canvas_height,
        1.0,
    )
}

/// Converts Rune's `EffectSite` metrics into `zonda-render`'s plain, Rune-free [`ViewportDrawParams`]
/// using an explicit viewport `zoom` multiplier (`1.0` = fit-to-slot).
#[allow(clippy::too_many_arguments)]
pub fn build_viewport_draw_params_with_zoom(
    slot_rect: [f32; 4],
    origin: [f32; 2],
    target_size: [u32; 2],
    scissor: [u32; 4],
    format: wgpu::TextureFormat,
    srgb_blend: bool,
    opacity: f32,
    canvas_width: u32,
    canvas_height: u32,
    zoom: f32,
) -> Option<ViewportDrawParams> {
    build_viewport_draw_params_with_zoom_and_pan(
        slot_rect,
        origin,
        target_size,
        scissor,
        format,
        srgb_blend,
        opacity,
        canvas_width,
        canvas_height,
        zoom,
        [0.0, 0.0],
    )
}

/// Converts Rune's `EffectSite` metrics into `zonda-render`'s plain, Rune-free [`ViewportDrawParams`]
/// using explicit viewport `zoom` and `pan` (in device pixels matching `slot_rect`).
#[allow(clippy::too_many_arguments)]
pub fn build_viewport_draw_params_with_zoom_and_pan(
    slot_rect: [f32; 4],
    origin: [f32; 2],
    target_size: [u32; 2],
    scissor: [u32; 4],
    format: wgpu::TextureFormat,
    srgb_blend: bool,
    opacity: f32,
    canvas_width: u32,
    canvas_height: u32,
    zoom: f32,
    pan: [f32; 2],
) -> Option<ViewportDrawParams> {
    if !origin[0].is_finite() || !origin[1].is_finite() || !opacity.is_finite() {
        return None;
    }
    if target_size[0] == 0 || target_size[1] == 0 {
        return None;
    }
    let _clamped = clamp_scissor(scissor, target_size)?;
    let fitted = fit_canvas_rect_in_slot_with_zoom_and_pan(
        slot_rect,
        canvas_width,
        canvas_height,
        zoom,
        pan,
    )?;
    Some(ViewportDrawParams {
        rect: fitted,
        origin,
        size: target_size,
        scissor,
        format,
        srgb_blend,
        opacity: opacity.clamp(0.0, 1.0),
    })
}

/// Generates the next deterministic, collision-free page identifier (`page-<n>`) for a static Composition.
pub fn next_unique_page_id(existing_pages: &[Page]) -> String {
    let mut n = existing_pages.len().saturating_add(1).max(1);
    loop {
        let candidate = format!("page-{n}");
        if !existing_pages.iter().any(|p| p.id == candidate) {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

/// Builds an atomic `Command::AddPage` [`Transaction`] appending a new [`Page`] to `composition_id`.
///
/// Returns the new page's deterministic identifier alongside the validated [`Transaction`].
pub fn build_add_page_transaction(
    composition_id: &str,
    existing_pages: &[Page],
    active_page_index: usize,
    new_page_name: String,
    tx_label: String,
) -> Option<(String, Transaction)> {
    if existing_pages.len() >= MAX_STATIC_PAGES {
        return None;
    }
    let reference = existing_pages
        .get(active_page_index)
        .or_else(|| existing_pages.first());
    let (width, height) = reference.map_or(
        (DEFAULT_NEW_PAGE_WIDTH, DEFAULT_NEW_PAGE_HEIGHT),
        |p| (p.width, p.height),
    );
    let page_id = next_unique_page_id(existing_pages);
    let page = Page {
        id: page_id.clone(),
        name: new_page_name,
        width,
        height,
        background: ColorRgba::from_u8(30, 32, 40, 255),
        layers: Vec::new(),
    };
    let tx = Transaction::single(
        tx_label,
        Command::AddPage {
            composition_id: composition_id.to_string(),
            page,
            index: None,
        },
    )
    .ok()?;
    Some((page_id, tx))
}

/// Builds an atomic `Command::ReorderPage` [`Transaction`] moving `page_id` to `to_index`.
pub fn build_reorder_page_transaction(
    composition_id: &str,
    existing_pages: &[Page],
    page_id: &str,
    to_index: usize,
    tx_label: String,
) -> Option<Transaction> {
    let from_index = existing_pages.iter().position(|p| p.id == page_id)?;
    if to_index >= existing_pages.len() || from_index == to_index {
        return None;
    }
    Transaction::single(
        tx_label,
        Command::ReorderPage {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            to_index,
        },
    )
    .ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreparedSceneKey {
    project_dir: PathBuf,
    composition_id: String,
    page_id: String,
    revision: u64,
}

fn yuv_frame_to_plane_data(frame: &VideoFrame) -> Yuv420pPlaneData<'_> {
    let color_space = match frame.color_space {
        ColorSpace::Bt709 => YuvColorSpace::Bt709,
        ColorSpace::Bt601 => YuvColorSpace::Bt601,
    };
    let color_range = match frame.color_range {
        ColorRange::Limited => YuvColorRange::Limited,
        ColorRange::Full => YuvColorRange::Full,
    };
    Yuv420pPlaneData {
        width: frame.width,
        height: frame.height,
        y_plane: &frame.y_plane,
        u_plane: &frame.u_plane,
        v_plane: &frame.v_plane,
        y_stride: frame.y_stride,
        uv_stride: frame.uv_stride,
        color_space,
        color_range,
    }
}

fn frame_has_non_video_visual_layers(frame: &EvaluatedFrame) -> bool {
    frame.layers.iter().any(|layer| {
        matches!(
            layer,
            EvaluatedLayer::Image(_)
                | EvaluatedLayer::Text(_)
                | EvaluatedLayer::Caption(_)
                | EvaluatedLayer::Shape(_)
                | EvaluatedLayer::Filtered(_)
                | EvaluatedLayer::Transition(_)
        )
    })
}

fn frame_without_video_layers(frame: &EvaluatedFrame) -> EvaluatedFrame {
    let mut copy = frame.clone();
    copy.layers
        .retain(|layer| !matches!(layer, EvaluatedLayer::Video(_)));
    copy
}

fn split_yuv_layer_cache_key(cache_key: &str) -> Option<(String, String)> {
    let (track_id, clip_id) = cache_key.split_once('/')?;
    if track_id.is_empty() || clip_id.is_empty() {
        return None;
    }
    Some((track_id.to_string(), clip_id.to_string()))
}

fn frame_with_aliased_primary_video_key(
    frame: &EvaluatedFrame,
    target_cache_key: &str,
    prev_track_id: &str,
    prev_clip_id: &str,
) -> EvaluatedFrame {
    let mut copy = frame.clone();
    for layer in &mut copy.layers {
        if let EvaluatedLayer::Video(vid) = layer
            && zonda_render::yuv_layer_cache_key(&vid.track_id, &vid.clip_id) == target_cache_key
        {
            vid.track_id = prev_track_id.to_string();
            vid.clip_id = prev_clip_id.to_string();
            break;
        }
    }
    copy
}

/// Rune [`Compositor`] bridging `El::effect(CANVAS_VIEWPORT_SLOT)` into `zonda-render`'s
/// [`SceneRenderer`] for both static canvases and 120Hz planar `YUV420P` video playback.
pub struct ViewportCompositor {
    renderer: SceneRenderer,
    prepared: Option<PreparedSceneKey>,
    uploaded_video_stream: Option<u64>,
    uploaded_video_seq: u64,
    uploaded_video_key: Option<(String, String)>,
    has_uploaded_video_frame: bool,
    is_playing: bool,
    has_deferred_work: bool,
    last_drew_own: bool,
}

impl Default for ViewportCompositor {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewportCompositor {
    /// Creates an idle compositor with zero GPU resources allocated until the first viewport frame.
    pub fn new() -> Self {
        Self {
            renderer: SceneRenderer::new(),
            prepared: None,
            uploaded_video_stream: None,
            uploaded_video_seq: 0,
            uploaded_video_key: None,
            has_uploaded_video_frame: false,
            is_playing: false,
            has_deferred_work: false,
            last_drew_own: false,
        }
    }

    /// Returns the currently bound `zonda-render` [`RenderDeviceKey`], if GPU resources exist.
    pub fn device_key(&self) -> Option<RenderDeviceKey> {
        self.renderer.device_key()
    }

    /// Returns `true` when GPU pipelines/buffers/textures are currently allocated.
    pub fn has_gpu_resources(&self) -> bool {
        self.renderer.has_gpu_resources()
    }

    /// Returns the number of cached per-format `wgpu::RenderPipeline`s in the underlying renderer.
    pub fn cached_pipeline_count(&self) -> usize {
        self.renderer.cached_pipeline_count()
    }

    /// Returns `true` if a `wgpu::RenderPipeline` is cached for `format`.
    pub fn pipeline_cached_for(&self, format: wgpu::TextureFormat) -> bool {
        self.renderer.pipeline_cached_for(format)
    }

    /// Returns `true` if a planar `YUV420P` `wgpu::RenderPipeline` is cached for `format`.
    pub fn yuv_pipeline_cached_for(&self, format: wgpu::TextureFormat) -> bool {
        self.renderer.yuv_pipeline_cached_for(format)
    }

    /// Returns the monotonic video frame sequence last uploaded to GPU `R8Unorm` Y/U/V textures.
    pub fn uploaded_video_seq(&self) -> u64 {
        self.uploaded_video_seq
    }

    /// Ensures the internal [`SceneRenderer`] is bound to `device_key`, rebuilding GPU resources
    /// and invalidating cached scene/video upload state when `device_key` changes.
    pub fn ensure_device(&mut self, device_key: RenderDeviceKey, device: &wgpu::Device) -> bool {
        let rebuilt = self.renderer.ensure_device(device_key, device);
        if rebuilt {
            self.prepared = None;
            self.uploaded_video_stream = None;
            self.uploaded_video_seq = 0;
            self.uploaded_video_key = None;
            self.has_uploaded_video_frame = false;
        }
        rebuilt
    }

    /// Switches the renderer to the Project's fonts. Text drawn with other fonts is dropped, so the
    /// static scene is prepared again.
    fn use_project_fonts(&mut self, fonts: &ProjectFonts) {
        if self.renderer.set_project_fonts(fonts) {
            self.prepared = None;
        }
    }

    /// Drops every `zonda-render` GPU handle and clears cached device/scene/video state (`Compositor::release_gpu`).
    pub fn release_gpu_resources(&mut self) {
        self.renderer.release_gpu();
        self.prepared = None;
        self.uploaded_video_stream = None;
        self.uploaded_video_seq = 0;
        self.uploaded_video_key = None;
        self.has_uploaded_video_frame = false;
        self.is_playing = false;
        self.has_deferred_work = false;
        self.last_drew_own = false;
    }

    /// Returns `true` while timed video playback is actively running or the host has one-frame
    /// deferred work queued; returns `false` when paused and settled or on static canvases so
    /// Rune engages idle/trim tiers.
    pub const fn is_animating(&self) -> bool {
        self.is_playing || self.has_deferred_work
    }

    /// Polls `source.handoff.try_take_newer(uploaded_seq)` non-blockingly and uploads planar
    /// `R8Unorm` Y/U/V textures **only** when a newer video frame sequence arrives, immediately
    /// recycling the consumed `VideoFrame` back into the 3-buffer pool.
    ///
    /// Returns `Ok(true)` if a new GPU texture upload occurred, or `Ok(false)` on skipped ticks
    /// between identical video frames (zero redundant GPU uploads).
    pub fn upload_video_if_newer(
        &mut self,
        device_key: RenderDeviceKey,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &VideoStreamSource,
    ) -> Result<bool, zonda_render::RenderError> {
        self.ensure_device(device_key, device);
        if self.uploaded_video_stream != Some(source.stream_generation) {
            self.uploaded_video_stream = Some(source.stream_generation);
            self.uploaded_video_seq = 0;
            self.uploaded_video_key = None;
            self.has_uploaded_video_frame = false;
        }

        let Some(yuv_frame) = source.handoff.try_take_newer(self.uploaded_video_seq) else {
            source.telemetry.record_skipped_tick();
            return Ok(false);
        };

        let seq = yuv_frame.seq;
        let pts = yuv_frame.pts;
        let width = yuv_frame.width;
        let height = yuv_frame.height;
        let upload_res = self.renderer.upload_yuv420p(
            device,
            queue,
            &source.cache_key,
            yuv_frame_to_plane_data(&yuv_frame),
        );
        // Always return the consumed VideoFrame to the recycled 3-buffer pool immediately.
        source.handoff.recycle(yuv_frame);

        upload_res?;
        self.uploaded_video_seq = seq;
        self.uploaded_video_key = split_yuv_layer_cache_key(&source.cache_key);
        self.has_uploaded_video_frame = true;
        source.telemetry.record_upload(seq, pts, width, height);
        Ok(true)
    }

    fn effective_video_frame_for_draw<'a>(
        &self,
        video: &'a ActiveVideoViewportSnapshot,
    ) -> Cow<'a, EvaluatedFrame> {
        if video.video_source.is_some() && !self.has_uploaded_video_frame {
            return Cow::Owned(frame_without_video_layers(&video.frame));
        }
        if let (Some(source), Some((prev_track, prev_clip))) =
            (&video.video_source, &self.uploaded_video_key)
            && zonda_render::yuv_layer_cache_key(prev_track, prev_clip) != source.cache_key
        {
            return Cow::Owned(frame_with_aliased_primary_video_key(
                &video.frame,
                &source.cache_key,
                prev_track,
                prev_clip,
            ));
        }
        Cow::Borrowed(&video.frame)
    }

    /// Renders an active timed video viewport snapshot into an open `wgpu::RenderPass`
    /// (also directly callable by GPU parity and zero-redundant-upload tests).
    ///
    /// Returns `Ok(true)` if a new YUV420P frame was uploaded on this tick, `Ok(false)` otherwise.
    pub fn render_video_into_pass(
        &mut self,
        device_key: RenderDeviceKey,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        video: &ActiveVideoViewportSnapshot,
        params: &ViewportDrawParams,
    ) -> Result<bool, zonda_render::RenderError> {
        self.render_video_into_pass_with_guides(
            device_key, device, queue, pass, video, params, None,
        )
    }

    /// Renders an active timed video viewport snapshot into an open `wgpu::RenderPass` with
    /// optional safe-zone guide overlays drawn on top of all frame layers.
    #[allow(clippy::too_many_arguments)]
    pub fn render_video_into_pass_with_guides(
        &mut self,
        device_key: RenderDeviceKey,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        video: &ActiveVideoViewportSnapshot,
        params: &ViewportDrawParams,
        guides: Option<&GuideOverlayConfig>,
    ) -> Result<bool, zonda_render::RenderError> {
        self.is_playing = video.is_playing || video.is_scrubbing;
        self.ensure_device(device_key, device);
        self.use_project_fonts(&video.fonts);
        self.renderer.begin_frame();

        let uploaded_now = if let Some(source) = &video.video_source {
            self.upload_video_if_newer(device_key, device, queue, source)?
        } else {
            false
        };

        if frame_has_non_video_visual_layers(&video.frame) {
            self.renderer.prepare_frame_images_from_project(
                device,
                queue,
                &video.project_dir,
                &video.frame,
            )?;
        }

        let draw_frame = self.effective_video_frame_for_draw(video);

        self.renderer.render_frame_into_pass_with_guides(
            device,
            queue,
            pass,
            draw_frame.as_ref(),
            params,
            guides,
        )?;
        Ok(uploaded_now)
    }

    /// Renders a prepared static scene into an open `wgpu::RenderPass` (also usable by parity tests).
    pub fn render_scene_into_pass(
        &mut self,
        device_key: RenderDeviceKey,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        active: &ActiveStaticCanvas,
        params: &ViewportDrawParams,
    ) -> Result<(), zonda_render::RenderError> {
        self.render_scene_into_pass_with_guides(
            device_key, device, queue, pass, active, params, None,
        )
    }

    /// Renders a prepared static scene into an open `wgpu::RenderPass` with optional safe-zone
    /// guide overlays drawn on top of all scene layers.
    #[allow(clippy::too_many_arguments)]
    pub fn render_scene_into_pass_with_guides(
        &mut self,
        device_key: RenderDeviceKey,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        active: &ActiveStaticCanvas,
        params: &ViewportDrawParams,
        guides: Option<&GuideOverlayConfig>,
    ) -> Result<(), zonda_render::RenderError> {
        self.is_playing = false;
        self.ensure_device(device_key, device);
        self.renderer.begin_frame();
        self.prepare_if_changed(device, queue, active)?;
        self.renderer.render_into_pass_with_guides(
            device,
            queue,
            pass,
            &active.scene,
            params,
            guides,
        )
    }

    fn prepare_if_changed(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        active: &ActiveStaticCanvas,
    ) -> Result<(), zonda_render::RenderError> {
        self.use_project_fonts(&active.fonts);
        let key = PreparedSceneKey {
            project_dir: active.project_dir.clone(),
            composition_id: active.composition_id.clone(),
            page_id: active.page_id.clone(),
            revision: active.revision,
        };
        if self.prepared.as_ref() != Some(&key)
            || self.renderer.image_files_changed(&active.scene.layers)
        {
            // A failure can leave the scene half prepared, so it must not count as prepared.
            self.prepared = None;
            self.renderer.prepare_scene_from_project(
                device,
                queue,
                &active.project_dir,
                &active.scene,
            )?;
            self.prepared = Some(key);
        }
        Ok(())
    }
}

impl<S: ViewportHost> Compositor<S> for ViewportCompositor {
    fn render(&mut self, f: &mut Frame<'_, S>) {
        self.has_deferred_work = f.rt.state.has_pending_deferred_work();
        let has_slot = f.effect_slot(CANVAS_VIEWPORT_SLOT).is_some();

        if has_slot && let Some(video) = f.rt.state.active_video_viewport() {
            let active_guides = f.rt.state.active_guide_overlay();
            let zoom = f.rt.state.viewport_zoom();
            let pan = f.rt.state.viewport_pan();
            self.is_playing = video.is_playing || video.is_scrubbing;
            self.last_drew_own = true;
            let render_key = RenderDeviceKey(f.device_key().as_u64());
            self.ensure_device(render_key, f.device);
            self.use_project_fonts(&video.fonts);
            self.renderer.begin_frame();

            if let Some(source) = &video.video_source {
                let _ = self.upload_video_if_newer(render_key, f.device, f.queue, source);
            }

            let defer_frame_prepare = video.video_source.is_none() && self.has_deferred_work;
            let non_video_ok = if defer_frame_prepare {
                true
            } else if frame_has_non_video_visual_layers(&video.frame) {
                self.renderer
                    .prepare_frame_images_from_project(
                        f.device,
                        f.queue,
                        &video.project_dir,
                        &video.frame,
                    )
                    .is_ok()
            } else {
                true
            };

            let (device, queue, clear) = (f.device, f.queue, f.rt.clear_color());
            f.prepare_ui();

            if !non_video_ok {
                f.ui.draw_with(f.encoder, f.target, clear, &mut |_pass, _site| {});
                return;
            }

            let draw_frame = if defer_frame_prepare {
                let mut bg_only = video.frame.clone();
                bg_only.layers.clear();
                Cow::Owned(bg_only)
            } else {
                self.effective_video_frame_for_draw(&video)
            };
            let draw_frame_ref = draw_frame.as_ref();

            let renderer = &mut self.renderer;
            let guides_ref = active_guides.as_ref();
            f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
                if site.mark != CANVAS_VIEWPORT_SLOT {
                    return;
                }
                let device_pan = [pan[0] * site.scale, pan[1] * site.scale];
                let Some(params) = build_viewport_draw_params_with_zoom_and_pan(
                    site.instance.rect,
                    site.origin,
                    site.size,
                    site.scissor,
                    site.format,
                    site.srgb_blend,
                    site.opacity,
                    draw_frame_ref.canvas_width,
                    draw_frame_ref.canvas_height,
                    zoom,
                    device_pan,
                ) else {
                    return;
                };
                let _ = renderer.render_frame_into_pass_with_guides(
                    device,
                    queue,
                    pass,
                    draw_frame_ref,
                    &params,
                    guides_ref,
                );
            });
            return;
        }

        self.is_playing = false;
        let active_canvas = if has_slot {
            f.rt.state.active_static_canvas().cloned()
        } else {
            None
        };

        let Some(active) = active_canvas else {
            self.last_drew_own = false;
            f.draw_ui();
            return;
        };

        let active_guides = f.rt.state.active_guide_overlay();
        let zoom = f.rt.state.viewport_zoom();
        let pan = f.rt.state.viewport_pan();
        self.last_drew_own = true;
        let render_key = RenderDeviceKey(f.device_key().as_u64());
        self.ensure_device(render_key, f.device);
        self.renderer.begin_frame();

        let prepared_ok = self.prepare_if_changed(f.device, f.queue, &active).is_ok();

        let (device, queue, clear) = (f.device, f.queue, f.rt.clear_color());
        f.prepare_ui();

        if !prepared_ok {
            f.ui.draw_with(f.encoder, f.target, clear, &mut |_pass, _site| {});
            return;
        }

        let site_metrics_slot = f.rt.state.viewport_site_metrics_slot();
        let renderer = &mut self.renderer;
        let scene = &active.scene;
        let guides_ref = active_guides.as_ref();
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            if site.mark != CANVAS_VIEWPORT_SLOT {
                return;
            }
            if let Some(slot) = &site_metrics_slot
                && let Ok(mut guard) = slot.lock()
            {
                *guard = Some(ViewportEffectSiteMetrics {
                    pass_origin: site.origin,
                    scale: site.scale,
                });
            }
            let device_pan = [pan[0] * site.scale, pan[1] * site.scale];
            let Some(params) = build_viewport_draw_params_with_zoom_and_pan(
                site.instance.rect,
                site.origin,
                site.size,
                site.scissor,
                site.format,
                site.srgb_blend,
                site.opacity,
                scene.canvas_width,
                scene.canvas_height,
                zoom,
                device_pan,
            ) else {
                return;
            };
            let _ = renderer
                .render_into_pass_with_guides(device, queue, pass, scene, &params, guides_ref);
        });
    }

    fn release_gpu(&mut self) {
        self.release_gpu_resources();
    }

    fn animating(&self) -> bool {
        self.is_animating()
    }

    fn draws_own(&self) -> bool {
        self.last_drew_own
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_canvas_rect_preserves_aspect_ratio_and_centers() {
        let fitted = fit_canvas_rect_in_slot([100.0, 50.0, 800.0, 400.0], 1080, 1080)
            .expect("fit square into wide slot");
        assert_eq!(fitted, [300.0, 50.0, 400.0, 400.0]);

        let fitted_tall = fit_canvas_rect_in_slot([20.0, 40.0, 300.0, 600.0], 1920, 1080)
            .expect("fit 16:9 into tall slot");
        assert_eq!(fitted_tall[0], 20.0);
        assert_eq!(fitted_tall[2], 300.0);
        assert_eq!(fitted_tall[3], 168.0);
        assert_eq!(fitted_tall[1], 256.0);
    }

    #[test]
    fn build_viewport_draw_params_honors_origin_scissor_and_srgb_blend() {
        let params = build_viewport_draw_params(
            [120.0, 80.0, 400.0, 300.0],
            [100.0, 60.0],
            [440, 340],
            [10, 10, 420, 320],
            wgpu::TextureFormat::Rgba16Float,
            true,
            0.85,
            400,
            300,
        )
        .expect("valid params");
        assert_eq!(params.rect, [120.0, 80.0, 400.0, 300.0]);
        assert_eq!(params.origin, [100.0, 60.0]);
        assert_eq!(params.size, [440, 340]);
        assert_eq!(params.scissor, [10, 10, 420, 320]);
        assert_eq!(params.format, wgpu::TextureFormat::Rgba16Float);
        assert!(params.srgb_blend);
        assert!((params.opacity - 0.85).abs() < 1e-6);

        // Fully clipped scissor must return None
        assert!(
            build_viewport_draw_params(
                [0.0, 0.0, 200.0, 200.0],
                [0.0, 0.0],
                [200, 200],
                [250, 0, 50, 50],
                wgpu::TextureFormat::Bgra8Unorm,
                false,
                1.0,
                200,
                200,
            )
            .is_none()
        );
    }

    #[test]
    fn compositor_animating_is_false_at_rest() {
        let comp = ViewportCompositor::new();
        assert!(!comp.is_animating());
        assert!(!comp.has_gpu_resources());
        assert_eq!(comp.device_key(), None);
    }

    #[test]
    fn reused_decoder_cache_key_change_preserves_previous_gpu_frame_and_rejects_stale_seq() {
        use std::sync::Arc;
        use std::time::Duration;
        use zonda_doc::{ColorRgba, EvaluatedVideoLayer, Transform2D};
        use zonda_media::AsyncVideoDecoder;
        use zonda_render::OffscreenGpu;
        use zonda_time::Ticks;

        use crate::playback::VideoUploadTelemetry;

        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("repo root")
            .join("tests")
            .join("fixtures")
            .join("v1_bt709_quads.mp4");

        let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
        let dev_key = RenderDeviceKey(77);
        let mut comp = ViewportCompositor::new();
        let telemetry = Arc::new(VideoUploadTelemetry::new());

        let mut dec1 = AsyncVideoDecoder::open(&fixture, Box::new(|| {})).expect("open decoder 1");
        dec1.request_seek(Ticks::ZERO);
        assert!(dec1.wait_until_settled(Duration::from_secs(3)));
        let handoff1 = dec1.handoff();

        let make_snapshot = |clip_id: &str, stream_generation: u64, h: &Arc<zonda_media::FrameHandoff>| {
            let cache_key = zonda_render::yuv_layer_cache_key("track-v1", clip_id);
            ActiveVideoViewportSnapshot {
                project_dir: PathBuf::from("/tmp/reuse-test"),
                composition_id: "comp-1".to_string(),
                revision: 1,
                is_playing: false,
                is_scrubbing: false,
                frame: EvaluatedFrame {
                    composition_id: "comp-1".to_string(),
                    page_id: None,
                    time: Ticks::ZERO,
                    canvas_width: 128,
                    canvas_height: 96,
                    output_width: 128,
                    output_height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![EvaluatedLayer::Video(EvaluatedVideoLayer {
                        track_id: "track-v1".to_string(),
                        clip_id: clip_id.to_string(),
                        media_id: "media-v1".to_string(),
                        asset_path: "assets/reel.mp4".to_string(),
                        source_width: 128,
                        source_height: 96,
                        source_time: Ticks::ZERO,
                        opacity: 1.0,
                        transform: Transform2D::identity(),
                        storage: zonda_doc::MediaStorage::CopiedAsset,
                    })],
                },
                video_source: Some(VideoStreamSource {
                    cache_key,
                    stream_generation,
                    handoff: Arc::clone(h),
                    telemetry: Arc::clone(&telemetry),
                }),
                fonts: ProjectFonts::default(),
            }
        };

        // 1. Initial upload on clip-v1 (stream_generation = 1)
        let snap1 = make_snapshot("clip-v1", 1, &handoff1);
        assert!(
            comp.upload_video_if_newer(
                dev_key,
                gpu.device(),
                gpu.queue(),
                snap1.video_source.as_ref().expect("src1"),
            )
            .expect("upload initial frame")
        );
        let initial_seq = comp.uploaded_video_seq();
        assert!(initial_seq >= 1);
        assert!(comp.has_uploaded_video_frame);

        // 2. Clip splits into clip-v1-r on the SAME reused decoder (stream_generation = 1):
        //    Before the post-seek frame arrives, the stale pre-seek sequence is rejected,
        //    has_uploaded_video_frame stays true (no blank flicker), and effective_video_frame_for_draw
        //    aliases clip-v1-r to the already-uploaded clip-v1 GPU texture.
        let snap_split = make_snapshot("clip-v1-r", 1, &handoff1);
        assert!(
            !comp
                .upload_video_if_newer(
                    dev_key,
                    gpu.device(),
                    gpu.queue(),
                    snap_split.video_source.as_ref().expect("src split"),
                )
                .expect("stale pre-seek seq must be rejected")
        );
        assert_eq!(comp.uploaded_video_seq(), initial_seq);
        assert!(
            comp.has_uploaded_video_frame,
            "reused-decoder cache_key change must never reset has_uploaded_video_frame to false"
        );
        let aliased = comp.effective_video_frame_for_draw(&snap_split);
        let aliased_video = aliased
            .video_layers()
            .into_iter()
            .next()
            .expect("video layer must remain present without blanking");
        assert_eq!(aliased_video.clip_id, "clip-v1");

        // 3. Strictly newer post-seek frame arrives -> uploads under clip-v1-r and
        //    effective_video_frame_for_draw resolves directly to clip-v1-r without aliasing.
        dec1.request_seek(Ticks::from_millis(500).expect("500ms"));
        assert!(dec1.wait_until_settled(Duration::from_secs(3)));
        assert!(
            comp.upload_video_if_newer(
                dev_key,
                gpu.device(),
                gpu.queue(),
                snap_split.video_source.as_ref().expect("src split 2"),
            )
            .expect("upload newer post-seek frame under clip-v1-r")
        );
        assert!(comp.uploaded_video_seq() > initial_seq);
        let direct = comp.effective_video_frame_for_draw(&snap_split);
        let direct_video = direct
            .video_layers()
            .into_iter()
            .next()
            .expect("direct video layer");
        assert_eq!(direct_video.clip_id, "clip-v1-r");
        dec1.stop();

        // 4. Genuine decoder reopen (stream_generation = 2, fresh FrameHandoff starting at seq = 1)
        //    DOES reset uploaded_video_seq so the new handoff's seq = 1 uploads cleanly.
        let mut dec2 = AsyncVideoDecoder::open(&fixture, Box::new(|| {})).expect("open decoder 2");
        dec2.request_seek(Ticks::ZERO);
        assert!(dec2.wait_until_settled(Duration::from_secs(3)));
        let handoff2 = dec2.handoff();
        let snap_reopen = make_snapshot("clip-v2", 2, &handoff2);
        assert!(
            comp.upload_video_if_newer(
                dev_key,
                gpu.device(),
                gpu.queue(),
                snap_reopen.video_source.as_ref().expect("src reopen"),
            )
            .expect("upload seq1 from newly reopened decoder")
        );
        assert!(comp.uploaded_video_seq() >= 1);
        dec2.stop();
    }

    #[test]
    fn gpu_draw_params_and_canvas_viewport_transform_have_zero_drift_under_zoom_and_pan() {
        let slot = [120.0_f32, 80.0, 600.0, 400.0];
        let zoom = 1.75_f32;
        let pan = [42.5_f32, -18.25];
        let gpu_params = build_viewport_draw_params_with_zoom_and_pan(
            slot,
            [0.0, 0.0],
            [1280, 720],
            [0, 0, 1280, 720],
            wgpu::TextureFormat::Rgba8Unorm,
            true,
            1.0,
            1080,
            1350,
            zoom,
            pan,
        )
        .expect("gpu draw params");
        let hit_transform = crate::canvas_transform::CanvasViewportTransform::new(
            slot,
            1080,
            1350,
            zoom,
            pan,
            [0.0, 0.0],
            1.0,
        )
        .expect("canvas viewport transform");

        assert_eq!(
            gpu_params.rect, hit_transform.fitted_rect,
            "GPU draw rect and CanvasViewportTransform fitted_rect must match bit-for-bit"
        );

        let unit_gpu = fit_canvas_rect_in_slot(slot, 1080, 1350).expect("unit fit");
        let unit_zoom_pan =
            fit_canvas_rect_in_slot_with_zoom_and_pan(slot, 1080, 1350, 1.0, [0.0, 0.0])
                .expect("unit fit with zoom/pan");
        assert_eq!(unit_gpu, unit_zoom_pan);
    }
}

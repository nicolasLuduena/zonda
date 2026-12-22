use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use bytemuck::{Pod, Zeroable};
use zonda_doc::{
    ColorRgba, DocError, EvaluatedCaptionLayer, EvaluatedFrame, EvaluatedImageLayer, EvaluatedLayer,
    EvaluatedScene, EvaluatedShaderPass, EvaluatedShapeLayer, EvaluatedTextLayer,
    EvaluatedTransitionInput, EvaluatedVideoLayer, EvaluatedVisualSource, MAX_CANVAS_DIMENSION,
    SHADER_EFFECT_UNIFORM_BYTES, ShaderKind, ShapeFill, ShapeGeometry, Transform2D,
    resolve_project_asset_path,
};

use crate::error::RenderError;
use crate::file_stamp::FileStamp;
use crate::fonts::ProjectFonts;
use crate::image_io::{decode_image_bytes_bounded, is_cut_off_jpeg, read_image_file_bounded};
use crate::text::{
    RasterizedText, TextCacheKey, TextEngine, TextLayoutMetrics, validate_caption_layer,
    validate_text_layer,
};
use crate::wgsl_runtime::{
    EffectUniforms, MAX_CACHED_RUNTIME_MODULES, MAX_CACHED_RUNTIME_PIPELINES, RuntimePipelineKey,
    RuntimeShaderKey, compile_runtime_module_checked, compile_runtime_pipeline_checked,
    resolve_and_validate_shader_pass, validate_runtime_wgsl,
};

const SHADER_SOURCE: &str = include_str!("shader.wgsl");
const YUV420P_SHADER_SOURCE: &str = include_str!("yuv420p.wgsl");
const EFFECT_VS_SHADER_SOURCE: &str = include_str!("effect_vs.wgsl");
const SHAPE_SHADER_SOURCE: &str = include_str!("shape.wgsl");
const STRAIGHT_ALPHA_SHADER_SOURCE: &str = include_str!("straight_alpha.wgsl");

/// Returns the built-in analytic SDF WGSL shader source used to render geometric Shape layers.
pub fn shape_wgsl_source() -> &'static str {
    SHAPE_SHADER_SOURCE
}

/// Parses and validates the built-in analytic SDF Shape WGSL shader via `naga`.
pub fn validate_shape_wgsl() -> Result<(), RenderError> {
    let module = naga::front::wgsl::parse_str(SHAPE_SHADER_SOURCE).map_err(|err| {
        RenderError::InvalidShaderSyntax {
            message: err.message().to_string(),
        }
    })?;
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    );
    let _info = validator
        .validate(&module)
        .map_err(|err| RenderError::InvalidShaderSyntax {
            message: err.to_string(),
        })?;
    Ok(())
}
const TICKS_PER_SECOND_F64: f64 = 705_600_000.0;
const INITIAL_UNIFORM_SLOTS: u32 = 256;
const MAX_CACHED_TEXT_TEXTURES: usize = 128;
const MAX_TEXT_LAYERS_PER_SCENE: usize = 256;
/// Total GPU memory budget across cached text layer textures (128 MiB).
const MAX_TEXT_CACHE_BYTES: usize = 128 * 1024 * 1024;
const MAX_GUIDE_RECTS: usize = 64;
/// Empty pixels kept around a filtered Shape, both sides together, for its antialiased edge.
const SHAPE_AA_MARGIN: u32 = 6;
const GUIDE_RECT_EPSILON: f32 = 1e-4;

/// Format that effect pre-passes draw premultiplied color into. With 8 bits, the color of nearly
/// transparent pixels would be too coarse to convert back to straight color.
const PREMULTIPLIED_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Format of the straight color that effect shaders read.
const STRAIGHT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Generic normalized rectangular guide overlay drawn on top of a rendered canvas when preview
/// guides are enabled (non-exported by default).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GuideRect {
    /// Normalized left edge in `[0.0, 1.0]` relative to canvas width.
    pub x: f32,
    /// Normalized top edge in `[0.0, 1.0]` relative to canvas height.
    pub y: f32,
    /// Normalized rectangle width in `(0.0, 1.0]`.
    pub width: f32,
    /// Normalized rectangle height in `(0.0, 1.0]`.
    pub height: f32,
    /// Straight sRGB RGBA stroke color.
    pub color: ColorRgba,
    /// Stroke thickness in output pixels (must be finite and strictly positive).
    pub stroke_px: f32,
}

impl GuideRect {
    pub fn validate(&self) -> Result<(), RenderError> {
        let Self {
            x,
            y,
            width,
            height,
            color,
            stroke_px,
        } = *self;
        if !x.is_finite()
            || !y.is_finite()
            || !width.is_finite()
            || !height.is_finite()
            || !stroke_px.is_finite()
        {
            return Err(RenderError::Doc(zonda_doc::DocError::InvalidField {
                field: "guide_rect",
                reason: "guide rectangle geometry and stroke_px must be finite",
            }));
        }
        if x < 0.0 || y < 0.0 || width <= 0.0 || height <= 0.0 || stroke_px <= 0.0 {
            return Err(RenderError::Doc(zonda_doc::DocError::InvalidField {
                field: "guide_rect",
                reason: "guide rectangle must have non-negative origin and strictly positive dimensions/stroke",
            }));
        }
        if x + width > 1.0 + GUIDE_RECT_EPSILON || y + height > 1.0 + GUIDE_RECT_EPSILON {
            return Err(RenderError::Doc(zonda_doc::DocError::InvalidField {
                field: "guide_rect",
                reason: "guide rectangle must stay within [0.0, 1.0] canvas bounds",
            }));
        }
        color.validate()?;
        Ok(())
    }
}

/// Toggleable set of geometric guide overlays rendered on top of the canvas for preview/QA.
/// Disabled by default so standard exports omit guide lines.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuideOverlayConfig {
    pub enabled: bool,
    pub rects: Vec<GuideRect>,
}

impl GuideOverlayConfig {
    /// Returns a disabled guide overlay configuration (zero draws, bit-identical to guides-off).
    pub fn disabled() -> Self {
        Self::default()
    }

    /// Constructs an enabled overlay configuration for action-safe and title-safe normalized
    /// rectangles `[x, y, width, height]` in `[0.0, 1.0]` with visually distinct colors.
    pub fn safe_zones(action_safe: [f32; 4], title_safe: [f32; 4]) -> Self {
        Self {
            enabled: true,
            rects: vec![
                GuideRect {
                    x: action_safe[0],
                    y: action_safe[1],
                    width: action_safe[2],
                    height: action_safe[3],
                    color: ColorRgba::from_u8(0, 229, 255, 220),
                    stroke_px: 2.0,
                },
                GuideRect {
                    x: title_safe[0],
                    y: title_safe[1],
                    width: title_safe[2],
                    height: title_safe[3],
                    color: ColorRgba::from_u8(255, 213, 79, 230),
                    stroke_px: 2.0,
                },
            ],
        }
    }

    pub(crate) fn active_rects(&self) -> Result<&[GuideRect], RenderError> {
        if !self.enabled || self.rects.is_empty() {
            return Ok(&[]);
        }
        if self.rects.len() > MAX_GUIDE_RECTS {
            return Err(RenderError::Doc(zonda_doc::DocError::InvalidField {
                field: "guide_overlay.rects",
                reason: "guide overlay exceeds maximum allowed rectangle count",
            }));
        }
        for rect in &self.rects {
            rect.validate()?;
        }
        Ok(&self.rects)
    }
}

/// Color matrix standard used by the GPU planar `YUV420P` shader pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YuvColorSpace {
    Bt709,
    Bt601,
}

/// Signal range used by the GPU planar `YUV420P` shader pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YuvColorRange {
    Limited,
    Full,
}

/// Plain-data borrowed planar `YUV420P` video frame uploaded as three `R8Unorm` textures.
#[derive(Clone, Copy, Debug)]
pub struct Yuv420pPlaneData<'a> {
    pub width: u32,
    pub height: u32,
    pub y_plane: &'a [u8],
    pub u_plane: &'a [u8],
    pub v_plane: &'a [u8],
    pub y_stride: u32,
    pub uv_stride: u32,
    pub color_space: YuvColorSpace,
    pub color_range: YuvColorRange,
}

/// Opaque device identity key enabling Rune-free device-change detection and GPU resource rebuilds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DeviceKey(pub u64);

/// Plain-data viewport draw descriptor bridging `zonda-ui` (`EffectSite`) or offscreen targets into `zonda-render`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportDrawParams {
    /// Slot rectangle in target device pixels: `[x, y, width, height]`.
    pub rect: [f32; 4],
    /// Render-pass target origin offset in device pixels (non-zero inside isolated layers).
    pub origin: [f32; 2],
    /// Render-pass target dimensions in device pixels (`[width, height]`).
    pub size: [u32; 2],
    /// Clip scissor in target device pixels: `[x, y, width, height]`.
    pub scissor: [u32; 4],
    /// Render-pass color attachment format.
    pub format: wgpu::TextureFormat,
    /// True when host blends premultiplied sRGB directly (Rune default);
    /// false when rendering linear premultiplied RGB (e.g. `*Srgb` or linear targets).
    pub srgb_blend: bool,
    /// Overall slot opacity in `[0.0, 1.0]`.
    pub opacity: f32,
}

impl ViewportDrawParams {
    /// Constructs parameters covering the full `[0, 0, width, height]` offscreen target.
    pub fn full_target(
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        srgb_blend: bool,
    ) -> Self {
        Self {
            rect: [0.0, 0.0, width as f32, height as f32],
            origin: [0.0, 0.0],
            size: [width, height],
            scissor: [0, 0, width, height],
            format,
            srgb_blend,
            opacity: 1.0,
        }
    }
}

/// Builds the unambiguous per-clip YUV texture cache key `"{track_id}/{clip_id}"`.
///
/// `zonda-doc` identifiers cannot contain `'/'`, so this composite key uniquely identifies
/// a video clip instance across tracks and prevents multi-track texture clobbering.
pub fn yuv_layer_cache_key(track_id: &str, clip_id: &str) -> String {
    format!("{track_id}/{clip_id}")
}

/// Clamps a scissor rectangle `[x, y, w, h]` against `target_size = [target_w, target_h]`.
/// Returns `None` when the clamped scissor area is empty.
pub fn clamp_scissor(scissor: [u32; 4], target_size: [u32; 2]) -> Option<[u32; 4]> {
    let sx = scissor[0].min(target_size[0]);
    let sy = scissor[1].min(target_size[1]);
    let sw = scissor[2].min(target_size[0].saturating_sub(sx));
    let sh = scissor[3].min(target_size[1].saturating_sub(sy));
    if sw == 0 || sh == 0 {
        None
    } else {
        Some([sx, sy, sw, sh])
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct LayerUniforms {
    corners: [[f32; 4]; 4],
    tint: [f32; 4],
    flags: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct ShapeUniforms {
    corners: [[f32; 4]; 4],
    header: [f32; 4],
    geom: [f32; 4],
    stroke_color: [f32; 4],
    stroke_grad: [f32; 4],
    solid_color: [f32; 4],
    stop_colors: [[f32; 4]; 16],
    stop_offsets: [[f32; 4]; 4],
}

struct CachedTexture {
    /// The file the pixels were read from, or `None` when the caller uploaded them.
    source: Option<ImageSource>,
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

struct ImageSource {
    /// Not resolved, so a symbolic link that now leads to another file counts as a change.
    path: PathBuf,
    /// The state of the file that needs no further reading: it was drawn, or it cannot be.
    stamp: Option<FileStamp>,
    /// The last state of the file that a failure was logged for. `Some(None)` is a missing file.
    reported: Option<Option<FileStamp>>,
}

struct CachedYuvTexture {
    width: u32,
    height: u32,
    color_space: YuvColorSpace,
    color_range: YuvColorRange,
    y_texture: wgpu::Texture,
    u_texture: wgpu::Texture,
    v_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

struct CachedTextTexture {
    width: u32,
    height: u32,
    size_bytes: usize,
    layout_width: f32,
    layout_height: f32,
    offset_x: f32,
    offset_y: f32,
    is_color: bool,
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

enum CachedTextEntry {
    Empty,
    Texture(CachedTextTexture),
}

impl CachedTextEntry {
    fn size_bytes(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Texture(tex) => tex.size_bytes,
        }
    }
}
struct PreparedFilteredDraw {
    final_shader_hash: String,
    final_params: [[f32; 4]; 4],
    _intermediate_texture: Option<wgpu::Texture>,
    intermediate_bind_group: Option<wgpu::BindGroup>,
    source_width: u32,
    source_height: u32,
    text_box: Option<(f32, f32, f32, f32)>,
    transform: Transform2D,
    opacity: f32,
    direct_media_id: Option<String>,
    is_empty: bool,
}

struct PreparedTransitionDraw {
    shader_hash: String,
    uniform_params: [[f32; 4]; 4],
    progress: f32,
    _from_texture: wgpu::Texture,
    _to_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

struct GpuState {
    shader: wgpu::ShaderModule,
    yuv_shader: wgpu::ShaderModule,
    effect_vs_shader: wgpu::ShaderModule,
    shape_shader: wgpu::ShaderModule,
    uniform_bgl: wgpu::BindGroupLayout,
    texture_bgl: wgpu::BindGroupLayout,
    yuv_bgl: wgpu::BindGroupLayout,
    effect_params_bgl: wgpu::BindGroupLayout,
    transition_texture_bgl: wgpu::BindGroupLayout,
    shape_uniform_bgl: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    yuv_pipeline_layout: wgpu::PipelineLayout,
    effect_filter_pipeline_layout: wgpu::PipelineLayout,
    effect_transition_pipeline_layout: wgpu::PipelineLayout,
    shape_pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    yuv_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    shape_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    straight_alpha_pipeline: Option<wgpu::RenderPipeline>,
    /// Pre-pass targets of the frame being prepared, by size. See [`Self::premultiplied_target`].
    premultiplied_targets: HashMap<(u32, u32), (wgpu::TextureView, wgpu::BindGroup)>,
    runtime_modules: HashMap<RuntimeShaderKey, wgpu::ShaderModule>,
    runtime_pipelines: HashMap<RuntimePipelineKey, wgpu::RenderPipeline>,
    sampler: wgpu::Sampler,
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    uniform_stride: u32,
    uniform_capacity: u32,
    next_uniform_slot: u32,
    effect_uniform_buffer: wgpu::Buffer,
    effect_uniform_bind_group: wgpu::BindGroup,
    effect_uniform_stride: u32,
    effect_uniform_capacity: u32,
    next_effect_uniform_slot: u32,
    shape_uniform_buffer: wgpu::Buffer,
    shape_uniform_bind_group: wgpu::BindGroup,
    shape_uniform_stride: u32,
    shape_uniform_capacity: u32,
    next_shape_uniform_slot: u32,
    white_texture: wgpu::Texture,
    white_uploaded: bool,
    white_bind_group: wgpu::BindGroup,
    textures: HashMap<String, CachedTexture>,
    yuv_textures: HashMap<String, CachedYuvTexture>,
    text_textures: HashMap<TextCacheKey, CachedTextEntry>,
    text_cache_bytes: usize,
    prepared_filtered: HashMap<usize, PreparedFilteredDraw>,
    prepared_transitions: HashMap<usize, PreparedTransitionDraw>,
}

/// Rune-free pure-`wgpu` scene renderer supporting per-format pipeline caching, dynamic uniform
/// offsets, isolated layer `origin`/`scissor`/`srgb_blend`, `DeviceKey` recreation, `release_gpu()`,
/// and deterministic Parley/HarfRust multilingual text shaping and rendering.
pub struct SceneRenderer {
    device_key: Option<DeviceKey>,
    gpu: Option<GpuState>,
    text_engine: TextEngine,
    keep_first_images: bool,
}

impl Default for SceneRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl SceneRenderer {
    /// Creates an uninitialized renderer with zero GPU handles allocated.
    pub fn new() -> Self {
        Self {
            device_key: None,
            gpu: None,
            text_engine: TextEngine::new(),
            keep_first_images: false,
        }
    }

    /// Creates a renderer for one export. It reads each image file only once, so all frames and pages
    /// show the same picture even when the file changes while the export runs.
    pub fn for_export() -> Self {
        Self {
            keep_first_images: true,
            ..Self::new()
        }
    }

    /// Makes `fonts` available to text by family name, next to the bundled faces.
    ///
    /// Call it before rendering each Project. Text textures drawn with other fonts are dropped;
    /// passing the same fonts again does nothing. Returns `true` when the fonts changed, so callers
    /// that skip preparing an unchanged scene know to prepare it again.
    pub fn set_project_fonts(&mut self, fonts: &ProjectFonts) -> bool {
        if self.text_engine.project_fonts() == fonts {
            return false;
        }
        self.text_engine = TextEngine::with_project_fonts(fonts.clone());
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.text_textures.clear();
            gpu.text_cache_bytes = 0;
        }
        true
    }

    /// Returns the currently bound [`DeviceKey`], if GPU resources are initialized.
    pub fn device_key(&self) -> Option<DeviceKey> {
        self.device_key
    }

    /// Returns `true` if GPU pipelines/buffers/textures are currently allocated.
    pub fn has_gpu_resources(&self) -> bool {
        self.gpu.is_some()
    }

    /// Returns the number of cached per-format `wgpu::RenderPipeline` instances.
    pub fn cached_pipeline_count(&self) -> usize {
        self.gpu.as_ref().map_or(0, |gpu| gpu.pipelines.len())
    }

    /// Returns `true` if a `wgpu::RenderPipeline` is currently cached for `format`.
    pub fn pipeline_cached_for(&self, format: wgpu::TextureFormat) -> bool {
        self.gpu
            .as_ref()
            .is_some_and(|gpu| gpu.pipelines.contains_key(&format))
    }

    /// Returns the number of cached per-format planar `YUV420P` pipelines.
    pub fn cached_yuv_pipeline_count(&self) -> usize {
        self.gpu.as_ref().map_or(0, |gpu| gpu.yuv_pipelines.len())
    }

    /// Returns `true` if a planar `YUV420P` `wgpu::RenderPipeline` is cached for `format`.
    pub fn yuv_pipeline_cached_for(&self, format: wgpu::TextureFormat) -> bool {
        self.gpu
            .as_ref()
            .is_some_and(|gpu| gpu.yuv_pipelines.contains_key(&format))
    }

    /// Returns the number of cached runtime `.wgsl` `(shader_hash, kind, TextureFormat)` pipelines.
    pub fn cached_runtime_pipeline_count(&self) -> usize {
        self.gpu
            .as_ref()
            .map_or(0, |gpu| gpu.runtime_pipelines.len())
    }

    /// Returns `true` if a runtime `.wgsl` pipeline is currently cached for `(shader_hash, kind, format)`.
    pub fn runtime_pipeline_cached_for(
        &self,
        shader_hash: &str,
        kind: ShaderKind,
        format: wgpu::TextureFormat,
    ) -> bool {
        self.gpu.as_ref().is_some_and(|gpu| {
            gpu.runtime_pipelines.contains_key(&RuntimePipelineKey {
                shader_hash: shader_hash.to_string(),
                kind,
                format,
            })
        })
    }

    /// Validates an untrusted runtime `.wgsl` shader via `naga` (enforcing pre-parse byte-size,
    /// nesting, AST complexity, entry-point, and bind-group bounds), compiles its GPU module and
    /// pipeline for `format` under `wgpu` error scopes, caches it by `(shader_hash, kind, format)`,
    /// and returns its lowercase 64-character SHA-256 hex digest.
    pub fn validate_and_compile_runtime_shader(
        &mut self,
        device: &wgpu::Device,
        kind: ShaderKind,
        wgsl_source: &str,
        format: wgpu::TextureFormat,
    ) -> Result<String, RenderError> {
        let gpu = self.gpu.as_mut().ok_or(RenderError::DeviceNotInitialized)?;
        let hash = validate_runtime_wgsl(wgsl_source, kind, zonda_doc::MAX_WGSL_SHADER_BYTES)?;
        let mod_key = RuntimeShaderKey {
            shader_hash: hash.clone(),
            kind,
        };
        let mut protected_mods = gpu.prepared_module_keys();
        protected_mods.insert(mod_key.clone());
        if protected_mods.len() > MAX_CACHED_RUNTIME_MODULES {
            // Standalone compile exceeds cap alongside active prepared frame; reserve for the new key.
            let mut single = HashSet::new();
            single.insert(mod_key.clone());
            gpu.reserve_runtime_modules(&single)?;
            gpu.prepared_filtered.clear();
            gpu.prepared_transitions.clear();
        } else {
            gpu.reserve_runtime_modules(&protected_mods)?;
        }
        gpu.ensure_runtime_module(device, &hash, kind, wgsl_source)?;

        let pipe_key = RuntimePipelineKey {
            shader_hash: hash.clone(),
            kind,
            format,
        };
        let mut protected_pipes = HashSet::new();
        protected_pipes.insert(pipe_key);
        gpu.reserve_runtime_pipelines(&protected_pipes)?;
        gpu.ensure_runtime_pipeline(device, &hash, kind, format)?;
        Ok(hash)
    }

    /// Ensures GPU resources are initialized for `device_key`, rebuilding all GPU resources if
    /// `device_key` changed or resources were previously released. Returns `true` when (re)built.
    pub fn ensure_device(&mut self, device_key: DeviceKey, device: &wgpu::Device) -> bool {
        if self.device_key == Some(device_key) && self.gpu.is_some() {
            return false;
        }
        self.gpu = Some(GpuState::new(device));
        self.device_key = Some(device_key);
        true
    }

    /// Drops every GPU handle (pipelines, buffers, textures, sampler) and clears `device_key`.
    pub fn release_gpu(&mut self) {
        self.gpu = None;
        self.device_key = None;
    }

    /// Resets the dynamic uniform buffer slot cursors at the start of a new frame/command submission.
    pub fn begin_frame(&mut self) {
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.next_uniform_slot = 0;
            gpu.next_effect_uniform_slot = 0;
            gpu.next_shape_uniform_slot = 0;
        }
    }

    /// Uploads (or updates) an RGBA8 sRGB image texture keyed by `media_id`.
    pub fn upload_image(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        media_id: &str,
        width: u32,
        height: u32,
        rgba8_srgb: &[u8],
    ) -> Result<(), RenderError> {
        self.upload_image_with_source(
            device,
            queue,
            media_id,
            None,
            (width, height),
            rgba8_srgb,
        )
    }

    fn upload_image_with_source(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        media_id: &str,
        source: Option<ImageSource>,
        (width, height): (u32, u32),
        rgba8_srgb: &[u8],
    ) -> Result<(), RenderError> {
        let gpu = self.gpu.as_mut().ok_or(RenderError::DeviceNotInitialized)?;
        let max_dim = device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_CANVAS_DIMENSION);
        if width == 0 || height == 0 || width > max_dim || height > max_dim {
            return Err(RenderError::InvalidDimensions { width, height });
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(RenderError::InvalidDimensions { width, height })?;
        if rgba8_srgb.len() != expected {
            return Err(RenderError::InvalidBufferLength {
                expected,
                actual: rgba8_srgb.len(),
            });
        }

        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("zonda-render image layer texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba8_srgb,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width.saturating_mul(4)),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("zonda-render image bind group"),
            layout: &gpu.texture_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                },
            ],
        });

        gpu.textures.insert(
            media_id.to_string(),
            CachedTexture {
                source,
                _texture: texture,
                bind_group,
            },
        );

        Ok(())
    }

    /// Uploads (or updates in-place) planar `R8Unorm` Y/U/V textures keyed by `media_id`.
    ///
    /// When `media_id` already has cached textures of matching `(width, height)`, existing GPU
    /// textures and bind groups are reused with zero GPU resource reallocation.
    pub fn upload_yuv420p(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        media_id: &str,
        frame: Yuv420pPlaneData<'_>,
    ) -> Result<(), RenderError> {
        let gpu = self.gpu.as_mut().ok_or(RenderError::DeviceNotInitialized)?;
        let Yuv420pPlaneData {
            width,
            height,
            y_plane,
            u_plane,
            v_plane,
            y_stride,
            uv_stride,
            color_space,
            color_range,
        } = frame;

        let max_dim = device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_CANVAS_DIMENSION);
        if width == 0 || height == 0 || width > max_dim || height > max_dim {
            return Err(RenderError::InvalidDimensions { width, height });
        }

        let uv_w = width.div_ceil(2);
        let uv_h = height.div_ceil(2);

        if y_stride < width {
            return Err(RenderError::InvalidBufferLength {
                expected: width as usize,
                actual: y_stride as usize,
            });
        }
        if uv_stride < uv_w {
            return Err(RenderError::InvalidBufferLength {
                expected: uv_w as usize,
                actual: uv_stride as usize,
            });
        }

        let min_y_len = required_strided_plane_bytes(width, height, y_stride)?;
        if y_plane.len() < min_y_len {
            return Err(RenderError::InvalidBufferLength {
                expected: min_y_len,
                actual: y_plane.len(),
            });
        }
        let min_uv_len = required_strided_plane_bytes(uv_w, uv_h, uv_stride)?;
        if u_plane.len() < min_uv_len {
            return Err(RenderError::InvalidBufferLength {
                expected: min_uv_len,
                actual: u_plane.len(),
            });
        }
        if v_plane.len() < min_uv_len {
            return Err(RenderError::InvalidBufferLength {
                expected: min_uv_len,
                actual: v_plane.len(),
            });
        }

        let needs_alloc = gpu
            .yuv_textures
            .get(media_id)
            .is_none_or(|tex| tex.width != width || tex.height != height);

        if needs_alloc {
            let y_texture = create_r8_plane_texture(device, "zonda-render yuv Y plane", width, height);
            let u_texture = create_r8_plane_texture(device, "zonda-render yuv U plane", uv_w, uv_h);
            let v_texture = create_r8_plane_texture(device, "zonda-render yuv V plane", uv_w, uv_h);

            let y_view = y_texture.create_view(&wgpu::TextureViewDescriptor::default());
            let u_view = u_texture.create_view(&wgpu::TextureViewDescriptor::default());
            let v_view = v_texture.create_view(&wgpu::TextureViewDescriptor::default());

            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("zonda-render yuv420p bind group"),
                layout: &gpu.yuv_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&y_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&u_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&v_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                    },
                ],
            });

            gpu.yuv_textures.insert(
                media_id.to_string(),
                CachedYuvTexture {
                    width,
                    height,
                    color_space,
                    color_range,
                    y_texture,
                    u_texture,
                    v_texture,
                    bind_group,
                },
            );
        }

        let cached = gpu
            .yuv_textures
            .get_mut(media_id)
            .ok_or_else(|| RenderError::MissingUploadedTexture {
                media_id: media_id.to_string(),
            })?;
        cached.color_space = color_space;
        cached.color_range = color_range;

        write_r8_plane(queue, &cached.y_texture, y_plane, width, height, y_stride);
        write_r8_plane(queue, &cached.u_texture, u_plane, uv_w, uv_h, uv_stride);
        write_r8_plane(queue, &cached.v_texture, v_plane, uv_w, uv_h, uv_stride);

        Ok(())
    }

    /// Loads, decodes (bounded), and uploads all static image and text textures required by `frame`
    /// from `<project>/assets/`.
    ///
    /// Video layers (`EvaluatedLayer::Video`) are uploaded by the caller via [`Self::upload_yuv420p`]
    /// so `zonda-render` stays completely decoupled from `zonda-media` and FFmpeg (ADR-0001).
    pub fn prepare_frame_images_from_project(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        project_dir: &Path,
        frame: &EvaluatedFrame,
    ) -> Result<(), RenderError> {
        if self.gpu.is_none() {
            return Err(RenderError::DeviceNotInitialized);
        }

        let max_dim = device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_CANVAS_DIMENSION);

        let frame_text_keys = collect_text_keys(&frame.layers)?;
        for layer in &frame.layers {
            self.prepare_layer_sources(device, queue, project_dir, layer, max_dim, &frame_text_keys)?;
        }
        self.prepare_frame_effects(device, queue, project_dir, frame)?;
        Ok(())
    }

    fn prepare_layer_sources(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        project_dir: &Path,
        layer: &EvaluatedLayer,
        max_dim: u32,
        protected_text_keys: &HashSet<TextCacheKey>,
    ) -> Result<(), RenderError> {
        match layer {
            EvaluatedLayer::Image(img) => {
                self.prepare_single_image_layer(device, queue, project_dir, img, max_dim)?;
            }
            EvaluatedLayer::Video(_) | EvaluatedLayer::Audio(_) => {}
            EvaluatedLayer::Shape(shape_layer) => {
                shape_layer.validate()?;
            }
            EvaluatedLayer::Text(text) => {
                self.prepare_single_text_layer(device, queue, max_dim, text, protected_text_keys)?;
            }
            EvaluatedLayer::Caption(caption) => {
                self.prepare_single_caption_layer(
                    device,
                    queue,
                    max_dim,
                    caption,
                    protected_text_keys,
                )?;
            }
            EvaluatedLayer::Filtered(filtered) => {
                self.prepare_visual_source(
                    device,
                    queue,
                    project_dir,
                    &filtered.source,
                    max_dim,
                    protected_text_keys,
                )?;
            }
            EvaluatedLayer::Transition(tr) => {
                self.prepare_visual_source(
                    device,
                    queue,
                    project_dir,
                    &tr.from.source,
                    max_dim,
                    protected_text_keys,
                )?;
                self.prepare_visual_source(
                    device,
                    queue,
                    project_dir,
                    &tr.to.source,
                    max_dim,
                    protected_text_keys,
                )?;
            }
        }
        Ok(())
    }

    fn prepare_visual_source(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        project_dir: &Path,
        source: &EvaluatedVisualSource,
        max_dim: u32,
        protected_text_keys: &HashSet<TextCacheKey>,
    ) -> Result<(), RenderError> {
        match source {
            EvaluatedVisualSource::Image(img) => {
                self.prepare_single_image_layer(device, queue, project_dir, img, max_dim)
            }
            EvaluatedVisualSource::Video(_) => Ok(()),
            EvaluatedVisualSource::Text(text) => {
                self.prepare_single_text_layer(device, queue, max_dim, text, protected_text_keys)
            }
            EvaluatedVisualSource::Caption(caption) => {
                self.prepare_single_caption_layer(device, queue, max_dim, caption, protected_text_keys)
            }
            EvaluatedVisualSource::Shape(shape_layer) => {
                shape_layer.validate()?;
                Ok(())
            }
        }
    }

    /// Validates, compiles, and prepares all runtime `.wgsl` filter and clip-to-clip transition
    /// shader modules, intermediate offscreen textures (for video/text/chained filters and
    /// canvas-aligned transition inputs), and bind groups required before calling
    /// [`Self::render_frame_into_pass`].
    pub fn prepare_frame_effects(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        project_dir: &Path,
        frame: &EvaluatedFrame,
    ) -> Result<(), RenderError> {
        let gpu = self.gpu.as_mut().ok_or(RenderError::DeviceNotInitialized)?;
        gpu.prepared_filtered.clear();
        gpu.prepared_transitions.clear();
        gpu.premultiplied_targets.clear();

        let has_runtime_effects = frame.layers.iter().any(|l| {
            matches!(
                l,
                EvaluatedLayer::Filtered(_) | EvaluatedLayer::Transition(_)
            )
        });
        if !has_runtime_effects {
            return Ok(());
        }

        if frame.canvas_width == 0 || frame.canvas_height == 0 {
            return Err(RenderError::InvalidDimensions {
                width: frame.canvas_width,
                height: frame.canvas_height,
            });
        }
        let max_dim = device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_CANVAS_DIMENSION);
        if frame.canvas_width > max_dim || frame.canvas_height > max_dim {
            return Err(RenderError::InvalidDimensions {
                width: frame.canvas_width,
                height: frame.canvas_height,
            });
        }

        // Count pre-pass uniform slots up front so buffer growth cannot happen mid-encoder.
        let mut prepass_vertex_slots: u32 = 0;
        let mut prepass_effect_slots: u32 = 0;
        for layer in &frame.layers {
            match layer {
                EvaluatedLayer::Filtered(filtered) => {
                    if filtered.filters.is_empty() {
                        return Err(RenderError::InvalidShaderSyntax {
                            message: "filtered layer must declare at least one filter pass"
                                .to_string(),
                        });
                    }
                    let needs_source_prepass =
                        !matches!(filtered.source, EvaluatedVisualSource::Image(_))
                            || filtered.filters.len() > 1;
                    if needs_source_prepass {
                        let extra_filters = u32::try_from(filtered.filters.len().saturating_sub(1))
                            .unwrap_or(u32::MAX);
                        prepass_vertex_slots = prepass_vertex_slots
                            .saturating_add(1)
                            .saturating_add(extra_filters);
                        prepass_effect_slots = prepass_effect_slots.saturating_add(extra_filters);
                    }
                }
                EvaluatedLayer::Transition(tr) => {
                    let from_f = u32::try_from(tr.from.filters.len()).unwrap_or(u32::MAX);
                    let to_f = u32::try_from(tr.to.filters.len()).unwrap_or(u32::MAX);
                    prepass_vertex_slots = prepass_vertex_slots
                        .saturating_add(2)
                        .saturating_add(from_f)
                        .saturating_add(to_f);
                    prepass_effect_slots = prepass_effect_slots
                        .saturating_add(from_f)
                        .saturating_add(to_f);
                }
                EvaluatedLayer::Image(_)
                | EvaluatedLayer::Video(_)
                | EvaluatedLayer::Text(_)
                | EvaluatedLayer::Caption(_)
                | EvaluatedLayer::Shape(_)
                | EvaluatedLayer::Audio(_) => {}
            }
        }

        let shape_prepass_slots = u32::try_from(
            frame
                .layers
                .iter()
                .filter(|l| match l {
                    EvaluatedLayer::Filtered(f) => {
                        matches!(f.source, EvaluatedVisualSource::Shape(_))
                    }
                    EvaluatedLayer::Transition(tr) => {
                        matches!(tr.from.source, EvaluatedVisualSource::Shape(_))
                            || matches!(tr.to.source, EvaluatedVisualSource::Shape(_))
                    }
                    _ => false,
                })
                .count(),
        )
        .unwrap_or(u32::MAX);
        let req_v = gpu
            .next_uniform_slot
            .saturating_add(prepass_vertex_slots);
        let req_e = gpu
            .next_effect_uniform_slot
            .saturating_add(prepass_effect_slots);
        let req_s = gpu
            .next_shape_uniform_slot
            .saturating_add(shape_prepass_slots.saturating_mul(2));
        gpu.ensure_uniform_slots(device, req_v)?;
        gpu.ensure_effect_uniform_slots(device, req_e)?;
        gpu.ensure_shape_uniform_slots(device, req_s)?;

        // Phase 1: Validate every runtime shader pass across the entire frame up front so we
        // reserve cache capacity ONCE without ever evicting modules/pipelines mid-frame.
        let mut validated_modules: HashMap<RuntimeShaderKey, String> = HashMap::new();
        let mut filtered_hashes: HashMap<usize, Vec<String>> = HashMap::new();
        let mut transition_hashes: HashMap<usize, (String, Vec<String>, Vec<String>)> =
            HashMap::new();
        let mut needed_prepass_pipes: HashSet<RuntimePipelineKey> = HashSet::new();

        for (layer_idx, layer) in frame.layers.iter().enumerate() {
            match layer {
                EvaluatedLayer::Filtered(filtered) => {
                    let mut hashes = Vec::with_capacity(filtered.filters.len());
                    let intermediate_count = filtered.filters.len().saturating_sub(1);
                    for (idx, pass) in filtered.filters.iter().enumerate() {
                        let (wgsl, hash) = resolve_and_validate_shader_pass(project_dir, pass)?;
                        let mod_key = RuntimeShaderKey {
                            shader_hash: hash.clone(),
                            kind: ShaderKind::Filter,
                        };
                        validated_modules.entry(mod_key).or_insert(wgsl);
                        if idx < intermediate_count {
                            needed_prepass_pipes.insert(RuntimePipelineKey {
                                shader_hash: hash.clone(),
                                kind: ShaderKind::Filter,
                                format: PREMULTIPLIED_FORMAT,
                            });
                        }
                        hashes.push(hash);
                    }
                    filtered_hashes.insert(layer_idx, hashes);
                }
                EvaluatedLayer::Transition(tr) => {
                    let (tr_wgsl, tr_hash) =
                        resolve_and_validate_shader_pass(project_dir, &tr.shader)?;
                    validated_modules
                        .entry(RuntimeShaderKey {
                            shader_hash: tr_hash.clone(),
                            kind: ShaderKind::Transition,
                        })
                        .or_insert(tr_wgsl);

                    let mut from_hashes = Vec::with_capacity(tr.from.filters.len());
                    for pass in &tr.from.filters {
                        let (wgsl, hash) = resolve_and_validate_shader_pass(project_dir, pass)?;
                        validated_modules
                            .entry(RuntimeShaderKey {
                                shader_hash: hash.clone(),
                                kind: ShaderKind::Filter,
                            })
                            .or_insert(wgsl);
                        needed_prepass_pipes.insert(RuntimePipelineKey {
                            shader_hash: hash.clone(),
                            kind: ShaderKind::Filter,
                            format: PREMULTIPLIED_FORMAT,
                        });
                        from_hashes.push(hash);
                    }

                    let mut to_hashes = Vec::with_capacity(tr.to.filters.len());
                    for pass in &tr.to.filters {
                        let (wgsl, hash) = resolve_and_validate_shader_pass(project_dir, pass)?;
                        validated_modules
                            .entry(RuntimeShaderKey {
                                shader_hash: hash.clone(),
                                kind: ShaderKind::Filter,
                            })
                            .or_insert(wgsl);
                        needed_prepass_pipes.insert(RuntimePipelineKey {
                            shader_hash: hash.clone(),
                            kind: ShaderKind::Filter,
                            format: PREMULTIPLIED_FORMAT,
                        });
                        to_hashes.push(hash);
                    }

                    transition_hashes.insert(layer_idx, (tr_hash, from_hashes, to_hashes));
                }
                EvaluatedLayer::Image(_)
                | EvaluatedLayer::Video(_)
                | EvaluatedLayer::Text(_)
                | EvaluatedLayer::Caption(_)
                | EvaluatedLayer::Shape(_)
                | EvaluatedLayer::Audio(_) => {}
            }
        }

        let needed_module_keys: HashSet<RuntimeShaderKey> =
            validated_modules.keys().cloned().collect();
        gpu.reserve_runtime_modules(&needed_module_keys)?;
        for (mod_key, wgsl) in &validated_modules {
            gpu.ensure_runtime_module(device, &mod_key.shader_hash, mod_key.kind, wgsl)?;
        }
        gpu.reserve_runtime_pipelines(&needed_prepass_pipes)?;
        for pipe_key in &needed_prepass_pipes {
            gpu.ensure_runtime_pipeline(
                device,
                &pipe_key.shader_hash,
                pipe_key.kind,
                pipe_key.format,
            )?;
        }

        let time_secs = (frame.time.as_i64() as f64 / TICKS_PER_SECOND_F64) as f32;
        let mut pre_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("zonda-render runtime shader prepass encoder"),
        });
        let mut recorded_prepass = false;

        for (layer_idx, layer) in frame.layers.iter().enumerate() {
            match layer {
                EvaluatedLayer::Filtered(filtered) => {
                    let Some(validated_hashes) = filtered_hashes.get(&layer_idx) else {
                        return Err(RenderError::InvalidShaderSyntax {
                            message: "filtered layer missing validated shader hashes".to_string(),
                        });
                    };

                    let Some(final_pass) = filtered.filters.last() else {
                        return Err(RenderError::InvalidShaderSyntax {
                            message: "filtered layer has empty filter chain".to_string(),
                        });
                    };
                    let Some(final_hash) = validated_hashes.last().cloned() else {
                        return Err(RenderError::InvalidShaderSyntax {
                            message: "filtered layer missing validated shader hash".to_string(),
                        });
                    };

                    if filtered.filters.len() == 1
                        && let EvaluatedVisualSource::Image(img) = &filtered.source
                    {
                        if !gpu.textures.contains_key(&img.media_id) {
                            return Err(RenderError::MissingUploadedTexture {
                                media_id: img.media_id.clone(),
                            });
                        }
                        gpu.prepared_filtered.insert(
                            layer_idx,
                            PreparedFilteredDraw {
                                final_shader_hash: final_hash,
                                final_params: final_pass.uniform_params,
                                _intermediate_texture: None,
                                intermediate_bind_group: None,
                                source_width: img.source_width,
                                source_height: img.source_height,
                                text_box: None,
                                transform: img.transform,
                                opacity: img.opacity,
                                direct_media_id: Some(img.media_id.clone()),
                                is_empty: false,
                            },
                        );
                        continue;
                    }

                    // Render source (and filters 0..n-1) into a straight-alpha texture.
                    let source_info = render_source_tight_to_rgba8(
                        gpu,
                        device,
                        queue,
                        &mut pre_encoder,
                        frame,
                        &filtered.source,
                        max_dim,
                    )?;
                    let Some((mut cur_tex, mut cur_bg, src_w, src_h, text_box, transform, opacity)) =
                        source_info
                    else {
                        gpu.prepared_filtered.insert(
                            layer_idx,
                            PreparedFilteredDraw {
                                final_shader_hash: final_hash,
                                final_params: final_pass.uniform_params,
                                _intermediate_texture: None,
                                intermediate_bind_group: None,
                                source_width: 1,
                                source_height: 1,
                                text_box: None,
                                transform: Transform2D::identity(),
                                opacity: 1.0,
                                direct_media_id: None,
                                is_empty: true,
                            },
                        );
                        continue;
                    };
                    recorded_prepass = true;

                    let intermediate_count = filtered.filters.len().saturating_sub(1);
                    for idx in 0..intermediate_count {
                        let Some(pass) = filtered.filters.get(idx) else {
                            continue;
                        };
                        let Some(hash) = validated_hashes.get(idx) else {
                            continue;
                        };
                        let (next_tex, next_bg) = run_intermediate_filter_pass(
                            gpu,
                            device,
                            queue,
                            &mut pre_encoder,
                            &cur_bg,
                            hash,
                            pass,
                            src_w,
                            src_h,
                            time_secs,
                        )?;
                        cur_tex = next_tex;
                        cur_bg = next_bg;
                    }

                    gpu.prepared_filtered.insert(
                        layer_idx,
                        PreparedFilteredDraw {
                            final_shader_hash: final_hash,
                            final_params: final_pass.uniform_params,
                            _intermediate_texture: Some(cur_tex),
                            intermediate_bind_group: Some(cur_bg),
                            source_width: src_w,
                            source_height: src_h,
                            text_box,
                            transform,
                            opacity,
                            direct_media_id: None,
                            is_empty: false,
                        },
                    );
                }
                EvaluatedLayer::Transition(tr) => {
                    let Some((tr_hash, from_hashes, to_hashes)) =
                        transition_hashes.remove(&layer_idx)
                    else {
                        return Err(RenderError::InvalidShaderSyntax {
                            message: "transition layer missing validated shader hashes".to_string(),
                        });
                    };

                    let from_tex = render_transition_input_to_canvas_rgba8(
                        gpu,
                        device,
                        queue,
                        &mut pre_encoder,
                        frame,
                        &tr.from,
                        &from_hashes,
                        time_secs,
                    )?;
                    let to_tex = render_transition_input_to_canvas_rgba8(
                        gpu,
                        device,
                        queue,
                        &mut pre_encoder,
                        frame,
                        &tr.to,
                        &to_hashes,
                        time_secs,
                    )?;
                    recorded_prepass = true;

                    let from_view = from_tex.create_view(&wgpu::TextureViewDescriptor::default());
                    let to_view = to_tex.create_view(&wgpu::TextureViewDescriptor::default());
                    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("zonda-render transition inputs bind group"),
                        layout: &gpu.transition_texture_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&from_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&to_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                            },
                        ],
                    });

                    gpu.prepared_transitions.insert(
                        layer_idx,
                        PreparedTransitionDraw {
                            shader_hash: tr_hash,
                            uniform_params: tr.shader.uniform_params,
                            progress: tr.progress,
                            _from_texture: from_tex,
                            _to_texture: to_tex,
                            bind_group,
                        },
                    );
                }
                EvaluatedLayer::Image(_)
                | EvaluatedLayer::Video(_)
                | EvaluatedLayer::Text(_)
                | EvaluatedLayer::Caption(_)
                | EvaluatedLayer::Shape(_)
                | EvaluatedLayer::Audio(_) => {}
            }
        }

        if recorded_prepass {
            queue.submit(Some(pre_encoder.finish()));
        }
        gpu.premultiplied_targets.clear();

        Ok(())
    }

    fn prepare_single_image_layer(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        project_dir: &Path,
        layer: &EvaluatedImageLayer,
        max_dim: u32,
    ) -> Result<(), RenderError> {
        if layer.source_width == 0
            || layer.source_height == 0
            || layer.source_width > max_dim
            || layer.source_height > max_dim
        {
            return Err(RenderError::InvalidDimensions {
                width: layer.source_width,
                height: layer.source_height,
            });
        }
        let path = project_dir.join(&layer.asset_path);
        let last = self
            .gpu
            .as_ref()
            .and_then(|state| state.textures.get(&layer.media_id))
            .and_then(|tex| tex.source.as_ref())
            .filter(|source| source.path == path);
        let has_picture = last.is_some();
        if has_picture && self.keep_first_images {
            return Ok(());
        }

        let resolved = resolve_project_asset_path(project_dir, &layer.asset_path);
        // Read before the pixels: a file replaced while it is being decoded is then decoded again.
        let stamp = FileStamp::read(&path);
        if resolved.is_ok() && stamp.is_some() && last.is_some_and(|last| last.stamp == stamp) {
            return Ok(());
        }

        let source = ImageSource {
            path,
            stamp: stamp.clone(),
            reported: None,
        };
        let loaded = resolved.map_err(RenderError::from).and_then(|file| {
            let bytes = read_image_file_bounded(&file)?;
            if has_picture && is_cut_off_jpeg(&bytes) {
                return Err(RenderError::ImageDecode {
                    message: "the JPEG ends before its last pixels".to_string(),
                });
            }
            let decoded = decode_image_bytes_bounded(&bytes)?;
            self.upload_image_with_source(
                device,
                queue,
                &layer.media_id,
                Some(source),
                (decoded.width, decoded.height),
                &decoded.pixels,
            )
        });
        match loaded {
            Err(err) if has_picture => {
                self.keep_last_picture(&layer.media_id, stamp, &err);
                Ok(())
            }
            loaded => loaded,
        }
    }

    /// Goes on drawing the last picture of an image whose file, now in the state `stamp`, cannot be
    /// used. Most likely another program is still replacing it.
    fn keep_last_picture(&mut self, media_id: &str, stamp: Option<FileStamp>, err: &RenderError) {
        let Some(source) = self
            .gpu
            .as_mut()
            .and_then(|state| state.textures.get_mut(media_id))
            .and_then(|tex| tex.source.as_mut())
        else {
            return;
        };
        if source.reported.as_ref() != Some(&stamp) {
            eprintln!(
                "zonda-render: still drawing the last picture of `{}`: {err}",
                source.path.display()
            );
            source.reported = Some(stamp.clone());
        }
        // Bad contents stay bad until the file changes. A failed read or a rejected path may work the
        // next time.
        let bad_contents = matches!(
            err,
            RenderError::ImageDecode { .. }
                | RenderError::InvalidDimensions { .. }
                | RenderError::Doc(DocError::AssetTooLarge { .. })
        );
        if stamp.is_some() && bad_contents {
            source.stamp = stamp;
        }
    }

    /// Returns `true` when an image file drawn by `layers` was edited or replaced since it was last
    /// prepared, so callers that skip preparing an unchanged scene know to prepare it again.
    ///
    /// Only looks at file metadata, so it is cheap enough to call on every frame.
    pub fn image_files_changed(&self, layers: &[EvaluatedLayer]) -> bool {
        let Some(gpu) = self.gpu.as_ref() else {
            return false;
        };
        let changed = |img: &EvaluatedImageLayer| {
            gpu.textures
                .get(&img.media_id)
                .and_then(|tex| tex.source.as_ref())
                .is_some_and(|source| {
                    // A file that is gone, maybe only while it is being replaced, keeps its picture.
                    FileStamp::read(&source.path).is_some_and(|now| source.stamp != Some(now))
                })
        };
        let source_changed =
            |source: &EvaluatedVisualSource| matches!(source, EvaluatedVisualSource::Image(img) if changed(img));
        layers.iter().any(|layer| match layer {
            EvaluatedLayer::Image(img) => changed(img),
            EvaluatedLayer::Filtered(filtered) => source_changed(&filtered.source),
            EvaluatedLayer::Transition(tr) => {
                source_changed(&tr.from.source) || source_changed(&tr.to.source)
            }
            EvaluatedLayer::Video(_)
            | EvaluatedLayer::Text(_)
            | EvaluatedLayer::Caption(_)
            | EvaluatedLayer::Shape(_)
            | EvaluatedLayer::Audio(_) => false,
        })
    }

    /// Shapes a styled multilingual text layer via Parley/HarfRust and returns its layout metrics
    /// (wrapped width/height, line count, glyph count, and canonical BCP-47 language tag).
    pub fn shape_text_layer(
        &mut self,
        layer: &EvaluatedTextLayer,
    ) -> Result<TextLayoutMetrics, RenderError> {
        self.text_engine.shape_text_layer(layer)
    }

    /// Shapes an animated multilingual caption layer via Parley/HarfRust and returns its layout
    /// metrics (wrapped width/height, line count, glyph count, and canonical BCP-47 language tag).
    pub fn shape_caption_layer(
        &mut self,
        layer: &EvaluatedCaptionLayer,
    ) -> Result<TextLayoutMetrics, RenderError> {
        self.text_engine.shape_caption_layer(layer)
    }

    /// Shapes, rasterizes, and uploads GPU textures for every text layer in `scene` without
    /// requiring a project directory on disk (useful before direct `render_into_pass` calls).
    pub fn prepare_text_layers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &EvaluatedScene,
    ) -> Result<(), RenderError> {
        if self.gpu.is_none() {
            return Err(RenderError::DeviceNotInitialized);
        }

        let max_dim = device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_CANVAS_DIMENSION);

        let scene_text_keys = collect_text_keys(&scene.layers)?;
        for layer in &scene.layers {
            match layer {
                EvaluatedLayer::Text(text_layer) => {
                    self.prepare_single_text_layer(
                        device,
                        queue,
                        max_dim,
                        text_layer,
                        &scene_text_keys,
                    )?;
                }
                EvaluatedLayer::Caption(caption_layer) => {
                    self.prepare_single_caption_layer(
                        device,
                        queue,
                        max_dim,
                        caption_layer,
                        &scene_text_keys,
                    )?;
                }
                EvaluatedLayer::Image(_)
                | EvaluatedLayer::Video(_)
                | EvaluatedLayer::Shape(_)
                | EvaluatedLayer::Audio(_) => {}
                EvaluatedLayer::Filtered(filtered) => match &filtered.source {
                    EvaluatedVisualSource::Text(text_layer) => {
                        self.prepare_single_text_layer(
                            device,
                            queue,
                            max_dim,
                            text_layer,
                            &scene_text_keys,
                        )?;
                    }
                    EvaluatedVisualSource::Caption(caption_layer) => {
                        self.prepare_single_caption_layer(
                            device,
                            queue,
                            max_dim,
                            caption_layer,
                            &scene_text_keys,
                        )?;
                    }
                    EvaluatedVisualSource::Image(_)
                    | EvaluatedVisualSource::Video(_)
                    | EvaluatedVisualSource::Shape(_) => {}
                },
                EvaluatedLayer::Transition(tr) => {
                    for src in [&tr.from.source, &tr.to.source] {
                        match src {
                            EvaluatedVisualSource::Text(text_layer) => {
                                self.prepare_single_text_layer(
                                    device,
                                    queue,
                                    max_dim,
                                    text_layer,
                                    &scene_text_keys,
                                )?;
                            }
                            EvaluatedVisualSource::Caption(caption_layer) => {
                                self.prepare_single_caption_layer(
                                    device,
                                    queue,
                                    max_dim,
                                    caption_layer,
                                    &scene_text_keys,
                                )?;
                            }
                            EvaluatedVisualSource::Image(_)
                            | EvaluatedVisualSource::Video(_)
                            | EvaluatedVisualSource::Shape(_) => {}
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn prepare_single_text_layer(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        max_dim: u32,
        layer: &EvaluatedTextLayer,
        protected_keys: &HashSet<TextCacheKey>,
    ) -> Result<(), RenderError> {
        let _ = validate_text_layer(layer)?;
        let key = TextCacheKey::from_layer(layer);

        let already_prepared = self
            .gpu
            .as_ref()
            .is_some_and(|gpu| gpu.text_textures.contains_key(&key));
        if already_prepared {
            return Ok(());
        }

        let rasterized = self.text_engine.rasterize_text_layer(layer, max_dim)?;
        self.upload_rasterized_text_entry(device, queue, key, rasterized, protected_keys)
    }

    fn prepare_single_caption_layer(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        max_dim: u32,
        layer: &EvaluatedCaptionLayer,
        protected_keys: &HashSet<TextCacheKey>,
    ) -> Result<(), RenderError> {
        let _ = validate_caption_layer(layer)?;
        let key = TextCacheKey::from_caption_layer(layer);

        let already_prepared = self
            .gpu
            .as_ref()
            .is_some_and(|gpu| gpu.text_textures.contains_key(&key));
        if already_prepared {
            return Ok(());
        }

        let rasterized = self.text_engine.rasterize_caption_layer(layer, max_dim)?;
        self.upload_rasterized_text_entry(device, queue, key, rasterized, protected_keys)
    }

    fn upload_rasterized_text_entry(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: TextCacheKey,
        rasterized: Option<RasterizedText>,
        protected_keys: &HashSet<TextCacheKey>,
    ) -> Result<(), RenderError> {
        let gpu = self.gpu.as_mut().ok_or(RenderError::DeviceNotInitialized)?;

        match rasterized {
            None => {
                if gpu.text_textures.len() >= MAX_CACHED_TEXT_TEXTURES {
                    evict_unprotected_text_cache(gpu, protected_keys);
                }
                gpu.text_textures.insert(key, CachedTextEntry::Empty);
            }
            Some(RasterizedText {
                width,
                height,
                layout_width,
                layout_height,
                offset_x,
                offset_y,
                rgba8,
                is_color,
            }) => {
                let tex_bytes = (width as usize)
                    .checked_mul(height as usize)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or_else(|| RenderError::TextLayoutExceededLimits {
                        reason: "text texture byte size overflow".to_string(),
                    })?;

                if gpu.text_textures.len() >= MAX_CACHED_TEXT_TEXTURES
                    || gpu.text_cache_bytes.saturating_add(tex_bytes) > MAX_TEXT_CACHE_BYTES
                {
                    evict_unprotected_text_cache(gpu, protected_keys);
                }

                if gpu.text_cache_bytes.saturating_add(tex_bytes) > MAX_TEXT_CACHE_BYTES {
                    return Err(RenderError::TextLayoutExceededLimits {
                        reason: format!(
                            "active scene text textures ({} bytes) exceed GPU text cache budget ({MAX_TEXT_CACHE_BYTES} bytes)",
                            gpu.text_cache_bytes.saturating_add(tex_bytes)
                        ),
                    });
                }

                let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
                let val_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("zonda-render text layer texture"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                if let Some(err) = pollster::block_on(val_scope.pop()) {
                    let _ = pollster::block_on(oom_scope.pop());
                    return Err(RenderError::TextLayoutExceededLimits {
                        reason: format!("GPU rejected text texture allocation: {err}"),
                    });
                }
                if let Some(err) = pollster::block_on(oom_scope.pop()) {
                    return Err(RenderError::TextLayoutExceededLimits {
                        reason: format!("GPU out of memory allocating text texture: {err}"),
                    });
                }

                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &rgba8,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width.saturating_mul(4)),
                        rows_per_image: Some(height),
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );

                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("zonda-render text bind group"),
                    layout: &gpu.texture_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                        },
                    ],
                });

                gpu.text_textures.insert(
                    key,
                    CachedTextEntry::Texture(CachedTextTexture {
                        width,
                        height,
                        size_bytes: tex_bytes,
                        layout_width,
                        layout_height,
                        offset_x,
                        offset_y,
                        is_color,
                        _texture: texture,
                        bind_group,
                    }),
                );
                gpu.text_cache_bytes = gpu.text_cache_bytes.saturating_add(tex_bytes);
            }
        }

        Ok(())
    }

    /// Loads, decodes (bounded), and uploads all image and text layer textures required by `scene`
    /// from `<project>/assets/`.
    pub fn prepare_scene_from_project(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        project_dir: &Path,
        scene: &EvaluatedScene,
    ) -> Result<(), RenderError> {
        if self.gpu.is_none() {
            return Err(RenderError::DeviceNotInitialized);
        }

        let max_dim = device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_CANVAS_DIMENSION);

        let scene_text_keys = collect_text_keys(&scene.layers)?;
        for layer in &scene.layers {
            self.prepare_layer_sources(device, queue, project_dir, layer, max_dim, &scene_text_keys)?;
        }
        let frame = EvaluatedFrame::from(scene);
        self.prepare_frame_effects(device, queue, project_dir, &frame)?;

        Ok(())
    }

    /// Renders `scene` into an existing `&mut wgpu::RenderPass<'_>` obeying `params.{rect, origin, size, scissor, format, srgb_blend, opacity}`.
    pub fn render_into_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        scene: &EvaluatedScene,
        params: &ViewportDrawParams,
    ) -> Result<(), RenderError> {
        self.render_into_pass_with_guides(device, queue, pass, scene, params, None)
    }

    /// Renders `scene` into an existing `&mut wgpu::RenderPass<'_>`, optionally drawing toggleable
    /// geometric guide overlays on top when `guides` is enabled.
    pub fn render_into_pass_with_guides(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        scene: &EvaluatedScene,
        params: &ViewportDrawParams,
        guides: Option<&GuideOverlayConfig>,
    ) -> Result<(), RenderError> {
        let frame = EvaluatedFrame::from(scene);
        self.render_frame_into_pass_with_guides(device, queue, pass, &frame, params, guides)
    }

    /// Renders an [`EvaluatedFrame`] (supporting both static RGBA image layers and planar `YUV420P`
    /// video layers via the BT.709/BT.601 WGSL pass) into an existing `&mut wgpu::RenderPass<'_>`.
    pub fn render_frame_into_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        frame: &EvaluatedFrame,
        params: &ViewportDrawParams,
    ) -> Result<(), RenderError> {
        self.render_frame_into_pass_with_guides(device, queue, pass, frame, params, None)
    }

    /// Renders an [`EvaluatedFrame`] into an existing `&mut wgpu::RenderPass<'_>`, optionally
    /// drawing toggleable geometric guide overlays on top when `guides` is enabled.
    pub fn render_frame_into_pass_with_guides(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        frame: &EvaluatedFrame,
        params: &ViewportDrawParams,
        guides: Option<&GuideOverlayConfig>,
    ) -> Result<(), RenderError> {
        let gpu = self.gpu.as_mut().ok_or(RenderError::DeviceNotInitialized)?;

        if frame.canvas_width == 0 || frame.canvas_height == 0 {
            return Err(RenderError::InvalidDimensions {
                width: frame.canvas_width,
                height: frame.canvas_height,
            });
        }
        let active_guides = match guides {
            Some(cfg) => cfg.active_rects()?,
            None => &[],
        };
        if params.size[0] == 0 || params.size[1] == 0 {
            return Ok(());
        }

        let Some([sx, sy, sw, sh]) = clamp_scissor(params.scissor, params.size) else {
            return Ok(());
        };

        // Upload 1x1 white texel once per GPU device lifecycle for solid background and guide quads.
        if !gpu.white_uploaded {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &gpu.white_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &[255u8, 255, 255, 255],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: Some(1),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
            gpu.white_uploaded = true;
        }

        let guide_draws = u32::try_from(active_guides.len())
            .ok()
            .and_then(|n| n.checked_mul(4))
            .ok_or(RenderError::InvalidDimensions {
                width: frame.canvas_width,
                height: frame.canvas_height,
            })?;
        let draws_needed = u32::try_from(frame.layers.len())
            .ok()
            .and_then(|n| n.checked_add(1))
            .and_then(|n| n.checked_add(guide_draws))
            .ok_or(RenderError::InvalidDimensions {
                width: frame.canvas_width,
                height: frame.canvas_height,
            })?;
        let required_slots = gpu
            .next_uniform_slot
            .checked_add(draws_needed)
            .ok_or(RenderError::InvalidDimensions {
                width: frame.canvas_width,
                height: frame.canvas_height,
            })?;
        gpu.ensure_uniform_slots(device, required_slots)?;

        let effect_draws_needed = u32::try_from(
            frame
                .layers
                .iter()
                .filter(|l| {
                    matches!(
                        l,
                        EvaluatedLayer::Filtered(_) | EvaluatedLayer::Transition(_)
                    )
                })
                .count(),
        )
        .unwrap_or(u32::MAX);
        let required_effect_slots = gpu
            .next_effect_uniform_slot
            .checked_add(effect_draws_needed)
            .ok_or(RenderError::InvalidDimensions {
                width: frame.canvas_width,
                height: frame.canvas_height,
            })?;
        gpu.ensure_effect_uniform_slots(device, required_effect_slots)?;

        let shape_draws_needed = u32::try_from(
            frame
                .layers
                .iter()
                .filter(|l| matches!(l, EvaluatedLayer::Shape(_)))
                .count(),
        )
        .unwrap_or(u32::MAX);
        let required_shape_slots = gpu
            .next_shape_uniform_slot
            .checked_add(shape_draws_needed)
            .ok_or(RenderError::InvalidDimensions {
                width: frame.canvas_width,
                height: frame.canvas_height,
            })?;
        gpu.ensure_shape_uniform_slots(device, required_shape_slots)?;

        gpu.ensure_rgba_pipeline(device, params.format);
        // Pre-warm the planar YUV420P and analytic SDF Shape pipelines alongside RGBA on initial
        // render so mid-session switches never stall a 120Hz frame on shader compilation.
        gpu.ensure_yuv_pipeline(device, params.format);
        gpu.ensure_shape_pipeline(device, params.format);

        // Ensure runtime `.wgsl` pipelines for `params.format` are reserved & cached up front
        // without evicting any pipeline needed by the current frame.
        let mut needed_runtime_pipelines: HashSet<RuntimePipelineKey> = HashSet::new();
        for (layer_idx, layer) in frame.layers.iter().enumerate() {
            match layer {
                EvaluatedLayer::Filtered(_) => {
                    let prepared = gpu.prepared_filtered.get(&layer_idx).ok_or_else(|| {
                        RenderError::MissingPreparedShaderEffect {
                            key: format!("filtered_layer[{layer_idx}]"),
                        }
                    })?;
                    if !prepared.is_empty {
                        needed_runtime_pipelines.insert(RuntimePipelineKey {
                            shader_hash: prepared.final_shader_hash.clone(),
                            kind: ShaderKind::Filter,
                            format: params.format,
                        });
                    }
                }
                EvaluatedLayer::Transition(tr) => {
                    let prepared = gpu.prepared_transitions.get(&layer_idx).ok_or_else(|| {
                        RenderError::MissingPreparedShaderEffect {
                            key: format!("transition[{}]", tr.transition_id),
                        }
                    })?;
                    needed_runtime_pipelines.insert(RuntimePipelineKey {
                        shader_hash: prepared.shader_hash.clone(),
                        kind: ShaderKind::Transition,
                        format: params.format,
                    });
                }
                EvaluatedLayer::Image(_)
                | EvaluatedLayer::Video(_)
                | EvaluatedLayer::Text(_)
                | EvaluatedLayer::Caption(_)
                | EvaluatedLayer::Shape(_)
                | EvaluatedLayer::Audio(_) => {}
            }
        }
        gpu.reserve_runtime_pipelines(&needed_runtime_pipelines)?;
        for pipe_key in needed_runtime_pipelines {
            gpu.ensure_runtime_pipeline(
                device,
                &pipe_key.shader_hash,
                pipe_key.kind,
                pipe_key.format,
            )?;
        }

        pass.set_scissor_rect(sx, sy, sw, sh);

        let srgb_flag = if params.srgb_blend { 1.0 } else { 0.0 };
        let slot_opacity = params.opacity.clamp(0.0, 1.0);
        let time_secs = (frame.time.as_i64() as f64 / TICKS_PER_SECOND_F64) as f32;

        // 1. Background quad covering the viewport slot.
        let bg_corners = compute_canvas_quad_ndc(frame.canvas_width, frame.canvas_height, params);
        let bg_uniform = LayerUniforms {
            corners: bg_corners,
            tint: color_to_array(frame.background),
            flags: [slot_opacity, srgb_flag, 0.0, 0.0],
        };
        let bg_offset = gpu.write_uniform_slot(queue, &bg_uniform);
        if let Some(rgba_pipeline) = gpu.pipelines.get(&params.format) {
            pass.set_pipeline(rgba_pipeline);
        }
        pass.set_bind_group(0, &gpu.uniform_bind_group, &[bg_offset]);
        pass.set_bind_group(1, &gpu.white_bind_group, &[]);
        pass.draw(0..6, 0..1);

        // 2. Visible image, video, text, caption, filtered, and transition layers in painter's order.
        for (layer_idx, layer) in frame.layers.iter().enumerate() {
            match layer {
                EvaluatedLayer::Image(img) => {
                    if !gpu.textures.contains_key(&img.media_id) {
                        return Err(RenderError::MissingUploadedTexture {
                            media_id: img.media_id.clone(),
                        });
                    }
                    let corners = compute_quad_ndc(
                        img.transform,
                        img.source_width,
                        img.source_height,
                        frame.canvas_width,
                        frame.canvas_height,
                        params,
                    );
                    let layer_uniform = LayerUniforms {
                        corners,
                        tint: [1.0, 1.0, 1.0, 1.0],
                        flags: [
                            (img.opacity * slot_opacity).clamp(0.0, 1.0),
                            srgb_flag,
                            0.0,
                            0.0,
                        ],
                    };
                    let offset = gpu.write_uniform_slot(queue, &layer_uniform);
                    let cached = gpu.textures.get(&img.media_id).ok_or_else(|| {
                        RenderError::MissingUploadedTexture {
                            media_id: img.media_id.clone(),
                        }
                    })?;
                    if let Some(rgba_pipeline) = gpu.pipelines.get(&params.format) {
                        pass.set_pipeline(rgba_pipeline);
                    }
                    pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
                    pass.set_bind_group(1, &cached.bind_group, &[]);
                    pass.draw(0..6, 0..1);
                }
                EvaluatedLayer::Video(vid) => {
                    let EvaluatedVideoLayer {
                        track_id,
                        clip_id,
                        media_id,
                        storage: _,
                        asset_path: _,
                        source_time: _,
                        source_width,
                        source_height,
                        transform,
                        opacity,
                    } = vid;
                    let cache_key = yuv_layer_cache_key(track_id, clip_id);
                    let lookup_key = if gpu.yuv_textures.contains_key(&cache_key) {
                        cache_key
                    } else {
                        // Allow bare `media_id` lookup ONLY when a caller uploaded a single
                        // shared texture without composite keys and `frame` has exactly one
                        // video layer referencing `media_id`; multi-clip frames or composite-key
                        // uploads must fail cleanly rather than silently aliasing another clip.
                        let has_composite_uploads =
                            gpu.yuv_textures.keys().any(|k| k.contains('/'));
                        let media_video_layer_count = frame
                            .layers
                            .iter()
                            .filter(|l| {
                                matches!(l, EvaluatedLayer::Video(v) if v.media_id == *media_id)
                            })
                            .count();
                        if !has_composite_uploads
                            && media_video_layer_count == 1
                            && gpu.yuv_textures.contains_key(media_id)
                        {
                            media_id.clone()
                        } else {
                            return Err(RenderError::MissingUploadedTexture {
                                media_id: cache_key,
                            });
                        }
                    };
                    let (space_flag, range_flag) = {
                        let cached = gpu.yuv_textures.get(&lookup_key).ok_or_else(|| {
                            RenderError::MissingUploadedTexture {
                                media_id: lookup_key.clone(),
                            }
                        })?;
                        let sf = match cached.color_space {
                            YuvColorSpace::Bt709 => 0.0,
                            YuvColorSpace::Bt601 => 1.0,
                        };
                        let rf = match cached.color_range {
                            YuvColorRange::Limited => 0.0,
                            YuvColorRange::Full => 1.0,
                        };
                        (sf, rf)
                    };
                    let corners = compute_quad_ndc(
                        *transform,
                        *source_width,
                        *source_height,
                        frame.canvas_width,
                        frame.canvas_height,
                        params,
                    );
                    let layer_uniform = LayerUniforms {
                        corners,
                        tint: [1.0, 1.0, 1.0, 1.0],
                        flags: [
                            (*opacity * slot_opacity).clamp(0.0, 1.0),
                            srgb_flag,
                            space_flag,
                            range_flag,
                        ],
                    };
                    let offset = gpu.write_uniform_slot(queue, &layer_uniform);
                    let cached = gpu.yuv_textures.get(&lookup_key).ok_or(
                        RenderError::MissingUploadedTexture {
                            media_id: lookup_key,
                        },
                    )?;
                    if let Some(yuv_pipeline) = gpu.yuv_pipelines.get(&params.format) {
                        pass.set_pipeline(yuv_pipeline);
                    }
                    pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
                    pass.set_bind_group(1, &cached.bind_group, &[]);
                    pass.draw(0..6, 0..1);
                }
                EvaluatedLayer::Text(text) => {
                    let _ = validate_text_layer(text)?;
                    let key = TextCacheKey::from_layer(text);
                    let Some(entry) = gpu.text_textures.get(&key) else {
                        return Err(RenderError::MissingPreparedText {
                            layer_id: text.layer_id.clone(),
                        });
                    };
                    let CachedTextEntry::Texture(cached_meta) = entry else {
                        continue;
                    };
                    let corners = compute_text_quad_ndc(
                        text.transform,
                        cached_meta.layout_width,
                        cached_meta.layout_height,
                        cached_meta.offset_x,
                        cached_meta.offset_y,
                        cached_meta.width,
                        cached_meta.height,
                        frame.canvas_width,
                        frame.canvas_height,
                        params,
                    );
                    let tint = if cached_meta.is_color {
                        [1.0, 1.0, 1.0, 1.0]
                    } else {
                        color_to_array(text.style.color)
                    };
                    let layer_uniform = LayerUniforms {
                        corners,
                        tint,
                        flags: [
                            (text.opacity * slot_opacity).clamp(0.0, 1.0),
                            srgb_flag,
                            0.0,
                            0.0,
                        ],
                    };
                    let offset = gpu.write_uniform_slot(queue, &layer_uniform);
                    let Some(CachedTextEntry::Texture(cached)) = gpu.text_textures.get(&key) else {
                        return Err(RenderError::MissingPreparedText {
                            layer_id: text.layer_id.clone(),
                        });
                    };
                    if let Some(rgba_pipeline) = gpu.pipelines.get(&params.format) {
                        pass.set_pipeline(rgba_pipeline);
                    }
                    pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
                    pass.set_bind_group(1, &cached.bind_group, &[]);
                    pass.draw(0..6, 0..1);
                }
                EvaluatedLayer::Caption(caption) => {
                    let _ = validate_caption_layer(caption)?;
                    let key = TextCacheKey::from_caption_layer(caption);
                    let Some(entry) = gpu.text_textures.get(&key) else {
                        return Err(RenderError::MissingPreparedText {
                            layer_id: caption.track_id.clone(),
                        });
                    };
                    let CachedTextEntry::Texture(cached_meta) = entry else {
                        continue;
                    };
                    let corners = compute_text_quad_ndc(
                        caption.transform,
                        cached_meta.layout_width,
                        cached_meta.layout_height,
                        cached_meta.offset_x,
                        cached_meta.offset_y,
                        cached_meta.width,
                        cached_meta.height,
                        frame.canvas_width,
                        frame.canvas_height,
                        params,
                    );
                    let layer_uniform = LayerUniforms {
                        corners,
                        tint: [1.0, 1.0, 1.0, 1.0],
                        flags: [
                            (caption.opacity * slot_opacity).clamp(0.0, 1.0),
                            srgb_flag,
                            0.0,
                            0.0,
                        ],
                    };
                    let offset = gpu.write_uniform_slot(queue, &layer_uniform);
                    let Some(CachedTextEntry::Texture(cached)) = gpu.text_textures.get(&key) else {
                        return Err(RenderError::MissingPreparedText {
                            layer_id: caption.track_id.clone(),
                        });
                    };
                    if let Some(rgba_pipeline) = gpu.pipelines.get(&params.format) {
                        pass.set_pipeline(rgba_pipeline);
                    }
                    pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
                    pass.set_bind_group(1, &cached.bind_group, &[]);
                    pass.draw(0..6, 0..1);
                }
                EvaluatedLayer::Shape(shape_layer) => {
                    let shape_uniform = build_shape_uniforms(
                        shape_layer,
                        frame.canvas_width,
                        frame.canvas_height,
                        params,
                        slot_opacity,
                        srgb_flag,
                    )?;
                    let offset = gpu.write_shape_uniform_slot(queue, &shape_uniform);
                    if let Some(shape_pipeline) = gpu.shape_pipelines.get(&params.format) {
                        pass.set_pipeline(shape_pipeline);
                    }
                    pass.set_bind_group(0, &gpu.shape_uniform_bind_group, &[offset]);
                    pass.draw(0..6, 0..1);
                }
                EvaluatedLayer::Filtered(_) => {
                    let (
                        final_shader_hash,
                        final_params,
                        source_width,
                        source_height,
                        text_box,
                        transform,
                        opacity,
                        direct_media_id,
                        is_empty,
                    ) = {
                        let prepared = gpu.prepared_filtered.get(&layer_idx).ok_or_else(|| {
                            RenderError::MissingPreparedShaderEffect {
                                key: format!("filtered_layer[{layer_idx}]"),
                            }
                        })?;
                        (
                            prepared.final_shader_hash.clone(),
                            prepared.final_params,
                            prepared.source_width,
                            prepared.source_height,
                            prepared.text_box,
                            prepared.transform,
                            prepared.opacity,
                            prepared.direct_media_id.clone(),
                            prepared.is_empty,
                        )
                    };
                    if is_empty {
                        continue;
                    }

                    let corners = if let Some((lw, lh, ox, oy)) = text_box {
                        compute_text_quad_ndc(
                            transform,
                            lw,
                            lh,
                            ox,
                            oy,
                            source_width,
                            source_height,
                            frame.canvas_width,
                            frame.canvas_height,
                            params,
                        )
                    } else {
                        compute_quad_ndc(
                            transform,
                            source_width,
                            source_height,
                            frame.canvas_width,
                            frame.canvas_height,
                            params,
                        )
                    };

                    let vertex_uniform = LayerUniforms {
                        corners,
                        tint: [1.0, 1.0, 1.0, 1.0],
                        flags: [
                            (opacity * slot_opacity).clamp(0.0, 1.0),
                            srgb_flag,
                            0.0,
                            0.0,
                        ],
                    };
                    let effect_uniform = EffectUniforms {
                        control: [
                            0.0,
                            (opacity * slot_opacity).clamp(0.0, 1.0),
                            srgb_flag,
                            time_secs,
                        ],
                        resolution: [
                            params.size[0] as f32,
                            params.size[1] as f32,
                            source_width as f32,
                            source_height as f32,
                        ],
                        params: final_params,
                    };
                    let vertex_offset = gpu.write_uniform_slot(queue, &vertex_uniform);
                    let effect_offset = gpu.write_effect_uniform_slot(queue, &effect_uniform);

                    let pipeline_key = RuntimePipelineKey {
                        shader_hash: final_shader_hash,
                        kind: ShaderKind::Filter,
                        format: params.format,
                    };
                    let Some(pipeline) = gpu.runtime_pipelines.get(&pipeline_key) else {
                        return Err(RenderError::MissingPreparedShaderEffect {
                            key: format!("filter_pipeline[{layer_idx}]"),
                        });
                    };

                    let source_bg = if let Some(media_id) = direct_media_id.as_deref() {
                        &gpu.textures
                            .get(media_id)
                            .ok_or_else(|| RenderError::MissingUploadedTexture {
                                media_id: media_id.to_string(),
                            })?
                            .bind_group
                    } else {
                        let prepared = gpu.prepared_filtered.get(&layer_idx).ok_or_else(|| {
                            RenderError::MissingPreparedShaderEffect {
                                key: format!("filtered_layer[{layer_idx}]"),
                            }
                        })?;
                        prepared
                            .intermediate_bind_group
                            .as_ref()
                            .ok_or_else(|| RenderError::MissingPreparedShaderEffect {
                                key: format!("filtered_intermediate[{layer_idx}]"),
                            })?
                    };

                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &gpu.effect_uniform_bind_group, &[effect_offset]);
                    pass.set_bind_group(1, source_bg, &[]);
                    pass.set_bind_group(2, &gpu.uniform_bind_group, &[vertex_offset]);
                    pass.draw(0..6, 0..1);
                }
                EvaluatedLayer::Transition(tr) => {
                    let (shader_hash, uniform_params, progress) = {
                        let prepared = gpu.prepared_transitions.get(&layer_idx).ok_or_else(|| {
                            RenderError::MissingPreparedShaderEffect {
                                key: format!("transition[{}]", tr.transition_id),
                            }
                        })?;
                        (
                            prepared.shader_hash.clone(),
                            prepared.uniform_params,
                            prepared.progress,
                        )
                    };

                    let corners =
                        compute_canvas_quad_ndc(frame.canvas_width, frame.canvas_height, params);
                    let vertex_uniform = LayerUniforms {
                        corners,
                        tint: [1.0, 1.0, 1.0, 1.0],
                        flags: [slot_opacity, srgb_flag, 0.0, 0.0],
                    };
                    let effect_uniform = EffectUniforms {
                        control: [progress.clamp(0.0, 1.0), slot_opacity, srgb_flag, time_secs],
                        resolution: [
                            params.size[0] as f32,
                            params.size[1] as f32,
                            frame.canvas_width as f32,
                            frame.canvas_height as f32,
                        ],
                        params: uniform_params,
                    };
                    let vertex_offset = gpu.write_uniform_slot(queue, &vertex_uniform);
                    let effect_offset = gpu.write_effect_uniform_slot(queue, &effect_uniform);

                    let pipeline_key = RuntimePipelineKey {
                        shader_hash,
                        kind: ShaderKind::Transition,
                        format: params.format,
                    };
                    let Some(pipeline) = gpu.runtime_pipelines.get(&pipeline_key) else {
                        return Err(RenderError::MissingPreparedShaderEffect {
                            key: format!("transition_pipeline[{}]", tr.transition_id),
                        });
                    };
                    let prepared = gpu.prepared_transitions.get(&layer_idx).ok_or_else(|| {
                        RenderError::MissingPreparedShaderEffect {
                            key: format!("transition[{}]", tr.transition_id),
                        }
                    })?;

                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &gpu.effect_uniform_bind_group, &[effect_offset]);
                    pass.set_bind_group(1, &prepared.bind_group, &[]);
                    pass.set_bind_group(2, &gpu.uniform_bind_group, &[vertex_offset]);
                    pass.draw(0..6, 0..1);
                }
                EvaluatedLayer::Audio(_) => {}
            }
        }

        // 3. Optional non-exported geometric guide overlays drawn on top of all frame layers.
        if !active_guides.is_empty() {
            if let Some(rgba_pipeline) = gpu.pipelines.get(&params.format) {
                pass.set_pipeline(rgba_pipeline);
            }
            draw_guide_overlays(
                gpu,
                queue,
                pass,
                frame.canvas_width,
                frame.canvas_height,
                params,
                slot_opacity,
                srgb_flag,
                active_guides,
            );
        }

        Ok(())
    }
}

impl GpuState {
    fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("zonda-render layer shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER_SOURCE.into()),
        });
        let yuv_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("zonda-render yuv420p bt709 shader"),
            source: wgpu::ShaderSource::Wgsl(YUV420P_SHADER_SOURCE.into()),
        });
        let effect_vs_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("zonda-render runtime effect vertex shader"),
            source: wgpu::ShaderSource::Wgsl(EFFECT_VS_SHADER_SOURCE.into()),
        });
        let shape_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("zonda-render analytic sdf shape shader"),
            source: wgpu::ShaderSource::Wgsl(SHAPE_SHADER_SOURCE.into()),
        });

        let uniform_min_size = wgpu::BufferSize::new(std::mem::size_of::<LayerUniforms>() as u64);
        let uniform_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("zonda-render dynamic uniform bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: uniform_min_size,
                },
                count: None,
            }],
        });

        let texture_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("zonda-render layer texture bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let yuv_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("zonda-render yuv420p texture bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let effect_params_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("zonda-render runtime effect params bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let transition_texture_bgl =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("zonda-render transition dual texture bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let shape_min_size = wgpu::BufferSize::new(std::mem::size_of::<ShapeUniforms>() as u64);
        let shape_uniform_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("zonda-render shape uniform bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: shape_min_size,
                },
                count: None,
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("zonda-render pipeline layout"),
            bind_group_layouts: &[Some(&uniform_bgl), Some(&texture_bgl)],
            immediate_size: 0,
        });
        let yuv_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("zonda-render yuv420p pipeline layout"),
            bind_group_layouts: &[Some(&uniform_bgl), Some(&yuv_bgl)],
            immediate_size: 0,
        });
        let effect_filter_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("zonda-render runtime filter pipeline layout"),
                bind_group_layouts: &[
                    Some(&effect_params_bgl),
                    Some(&texture_bgl),
                    Some(&uniform_bgl),
                ],
                immediate_size: 0,
            });
        let effect_transition_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("zonda-render runtime transition pipeline layout"),
                bind_group_layouts: &[
                    Some(&effect_params_bgl),
                    Some(&transition_texture_bgl),
                    Some(&uniform_bgl),
                ],
                immediate_size: 0,
            });
        let shape_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("zonda-render analytic sdf shape pipeline layout"),
                bind_group_layouts: &[Some(&shape_uniform_bgl)],
                immediate_size: 0,
            });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("zonda-render linear clamp sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let alignment = device.limits().min_uniform_buffer_offset_alignment.max(16);
        let uniform_stride = align_up_u32(std::mem::size_of::<LayerUniforms>() as u32, alignment);
        let (uniform_buffer, uniform_bind_group) =
            create_uniform_buffer(device, &uniform_bgl, uniform_stride, INITIAL_UNIFORM_SLOTS);
        let effect_uniform_stride = align_up_u32(SHADER_EFFECT_UNIFORM_BYTES, alignment);
        let (effect_uniform_buffer, effect_uniform_bind_group) = create_effect_uniform_buffer(
            device,
            &effect_params_bgl,
            effect_uniform_stride,
            INITIAL_UNIFORM_SLOTS,
        );
        let shape_uniform_stride =
            align_up_u32(std::mem::size_of::<ShapeUniforms>() as u32, alignment);
        let (shape_uniform_buffer, shape_uniform_bind_group) = create_shape_uniform_buffer(
            device,
            &shape_uniform_bgl,
            shape_uniform_stride,
            INITIAL_UNIFORM_SLOTS,
        );

        let white_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("zonda-render 1x1 white texture"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let white_view = white_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let white_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("zonda-render 1x1 white bind group"),
            layout: &texture_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&white_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        Self {
            shader,
            yuv_shader,
            effect_vs_shader,
            shape_shader,
            uniform_bgl,
            texture_bgl,
            yuv_bgl,
            effect_params_bgl,
            transition_texture_bgl,
            shape_uniform_bgl,
            pipeline_layout,
            yuv_pipeline_layout,
            effect_filter_pipeline_layout,
            effect_transition_pipeline_layout,
            shape_pipeline_layout,
            pipelines: HashMap::new(),
            yuv_pipelines: HashMap::new(),
            shape_pipelines: HashMap::new(),
            straight_alpha_pipeline: None,
            premultiplied_targets: HashMap::new(),
            runtime_modules: HashMap::new(),
            runtime_pipelines: HashMap::new(),
            sampler,
            uniform_buffer,
            uniform_bind_group,
            uniform_stride,
            uniform_capacity: INITIAL_UNIFORM_SLOTS,
            next_uniform_slot: 0,
            effect_uniform_buffer,
            effect_uniform_bind_group,
            effect_uniform_stride,
            effect_uniform_capacity: INITIAL_UNIFORM_SLOTS,
            next_effect_uniform_slot: 0,
            shape_uniform_buffer,
            shape_uniform_bind_group,
            shape_uniform_stride,
            shape_uniform_capacity: INITIAL_UNIFORM_SLOTS,
            next_shape_uniform_slot: 0,
            white_texture,
            white_uploaded: false,
            white_bind_group,
            textures: HashMap::new(),
            yuv_textures: HashMap::new(),
            text_textures: HashMap::new(),
            text_cache_bytes: 0,
            prepared_filtered: HashMap::new(),
            prepared_transitions: HashMap::new(),
        }
    }

    /// Returns the texture that pre-passes of this size draw into.
    ///
    /// All of them share it: each one clears it, and its result is copied out by
    /// [`convert_to_straight_alpha`] before the next one starts. Textures live until the whole frame
    /// is submitted, so one per pass would double the memory that long filter chains need.
    fn premultiplied_target(
        &mut self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> (wgpu::TextureView, wgpu::BindGroup) {
        let (texture_bgl, sampler) = (&self.texture_bgl, &self.sampler);
        self.premultiplied_targets
            .entry((width, height))
            .or_insert_with(|| {
                let (_, view, bind_group) = create_intermediate_target(
                    device,
                    texture_bgl,
                    sampler,
                    "zonda-render premultiplied prepass target",
                    PREMULTIPLIED_FORMAT,
                    width,
                    height,
                );
                (view, bind_group)
            })
            .clone()
    }

    fn ensure_uniform_slots(
        &mut self,
        device: &wgpu::Device,
        required_slots: u32,
    ) -> Result<(), RenderError> {
        if required_slots <= self.uniform_capacity {
            return Ok(());
        }
        let mut new_cap = self.uniform_capacity.max(1);
        while new_cap < required_slots {
            new_cap = new_cap
                .checked_mul(2)
                .unwrap_or(required_slots);
        }
        let total_size = u64::from(self.uniform_stride)
            .checked_mul(u64::from(new_cap))
            .ok_or(RenderError::InvalidBufferLength {
                expected: usize::MAX,
                actual: 0,
            })?;
        if total_size > device.limits().max_buffer_size {
            return Err(RenderError::InvalidBufferLength {
                expected: device.limits().max_buffer_size as usize,
                actual: total_size as usize,
            });
        }
        let (buffer, bind_group) =
            create_uniform_buffer(device, &self.uniform_bgl, self.uniform_stride, new_cap);
        self.uniform_buffer = buffer;
        self.uniform_bind_group = bind_group;
        self.uniform_capacity = new_cap;
        self.next_uniform_slot = 0;
        Ok(())
    }

    fn write_uniform_slot(&mut self, queue: &wgpu::Queue, uniforms: &LayerUniforms) -> u32 {
        let slot = self.next_uniform_slot;
        self.next_uniform_slot = self.next_uniform_slot.saturating_add(1);
        let offset = slot.saturating_mul(self.uniform_stride);
        queue.write_buffer(
            &self.uniform_buffer,
            u64::from(offset),
            bytemuck::bytes_of(uniforms),
        );
        offset
    }

    fn ensure_effect_uniform_slots(
        &mut self,
        device: &wgpu::Device,
        required_slots: u32,
    ) -> Result<(), RenderError> {
        if required_slots <= self.effect_uniform_capacity {
            return Ok(());
        }
        let mut new_cap = self.effect_uniform_capacity.max(1);
        while new_cap < required_slots {
            new_cap = new_cap.checked_mul(2).unwrap_or(required_slots);
        }
        let total_size = u64::from(self.effect_uniform_stride)
            .checked_mul(u64::from(new_cap))
            .ok_or(RenderError::InvalidBufferLength {
                expected: usize::MAX,
                actual: 0,
            })?;
        if total_size > device.limits().max_buffer_size {
            return Err(RenderError::InvalidBufferLength {
                expected: device.limits().max_buffer_size as usize,
                actual: total_size as usize,
            });
        }
        let (buffer, bind_group) = create_effect_uniform_buffer(
            device,
            &self.effect_params_bgl,
            self.effect_uniform_stride,
            new_cap,
        );
        self.effect_uniform_buffer = buffer;
        self.effect_uniform_bind_group = bind_group;
        self.effect_uniform_capacity = new_cap;
        self.next_effect_uniform_slot = 0;
        Ok(())
    }

    fn write_effect_uniform_slot(
        &mut self,
        queue: &wgpu::Queue,
        uniforms: &EffectUniforms,
    ) -> u32 {
        let slot = self.next_effect_uniform_slot;
        self.next_effect_uniform_slot = self.next_effect_uniform_slot.saturating_add(1);
        let offset = slot.saturating_mul(self.effect_uniform_stride);
        queue.write_buffer(
            &self.effect_uniform_buffer,
            u64::from(offset),
            bytemuck::bytes_of(uniforms),
        );
        offset
    }

    fn ensure_shape_uniform_slots(
        &mut self,
        device: &wgpu::Device,
        required_slots: u32,
    ) -> Result<(), RenderError> {
        if required_slots <= self.shape_uniform_capacity {
            return Ok(());
        }
        let mut new_cap = self.shape_uniform_capacity.max(1);
        while new_cap < required_slots {
            new_cap = new_cap.checked_mul(2).unwrap_or(required_slots);
        }
        let total_size = u64::from(self.shape_uniform_stride)
            .checked_mul(u64::from(new_cap))
            .ok_or(RenderError::InvalidBufferLength {
                expected: usize::MAX,
                actual: 0,
            })?;
        if total_size > device.limits().max_buffer_size {
            return Err(RenderError::InvalidBufferLength {
                expected: device.limits().max_buffer_size as usize,
                actual: total_size as usize,
            });
        }
        let (buffer, bind_group) = create_shape_uniform_buffer(
            device,
            &self.shape_uniform_bgl,
            self.shape_uniform_stride,
            new_cap,
        );
        self.shape_uniform_buffer = buffer;
        self.shape_uniform_bind_group = bind_group;
        self.shape_uniform_capacity = new_cap;
        self.next_shape_uniform_slot = 0;
        Ok(())
    }

    fn write_shape_uniform_slot(&mut self, queue: &wgpu::Queue, uniforms: &ShapeUniforms) -> u32 {
        let slot = self.next_shape_uniform_slot;
        self.next_shape_uniform_slot = self.next_shape_uniform_slot.saturating_add(1);
        let offset = slot.saturating_mul(self.shape_uniform_stride);
        queue.write_buffer(
            &self.shape_uniform_buffer,
            u64::from(offset),
            bytemuck::bytes_of(uniforms),
        );
        offset
    }

    fn prepared_module_keys(&self) -> HashSet<RuntimeShaderKey> {
        let mut keys = HashSet::new();
        for prepared in self.prepared_filtered.values() {
            if !prepared.is_empty {
                keys.insert(RuntimeShaderKey {
                    shader_hash: prepared.final_shader_hash.clone(),
                    kind: ShaderKind::Filter,
                });
            }
        }
        for prepared in self.prepared_transitions.values() {
            keys.insert(RuntimeShaderKey {
                shader_hash: prepared.shader_hash.clone(),
                kind: ShaderKind::Transition,
            });
        }
        keys
    }

    fn reserve_runtime_modules(
        &mut self,
        needed: &HashSet<RuntimeShaderKey>,
    ) -> Result<(), RenderError> {
        if needed.len() > MAX_CACHED_RUNTIME_MODULES {
            return Err(RenderError::ShaderComplexityExceeded {
                reason: format!(
                    "frame requires {} distinct runtime shader modules (max {MAX_CACHED_RUNTIME_MODULES})",
                    needed.len()
                ),
            });
        }
        let new_needed = needed
            .iter()
            .filter(|k| !self.runtime_modules.contains_key(*k))
            .count();
        if self.runtime_modules.len().saturating_add(new_needed) > MAX_CACHED_RUNTIME_MODULES {
            // Evict only modules NOT required by the active/needed set, and prune their pipelines.
            self.runtime_modules.retain(|k, _| needed.contains(k));
            self.runtime_pipelines.retain(|p, _| {
                let mod_key = RuntimeShaderKey {
                    shader_hash: p.shader_hash.clone(),
                    kind: p.kind,
                };
                self.runtime_modules.contains_key(&mod_key)
            });
        }
        Ok(())
    }

    fn reserve_runtime_pipelines(
        &mut self,
        needed: &HashSet<RuntimePipelineKey>,
    ) -> Result<(), RenderError> {
        if needed.len() > MAX_CACHED_RUNTIME_PIPELINES {
            return Err(RenderError::ShaderComplexityExceeded {
                reason: format!(
                    "frame requires {} distinct runtime shader pipelines (max {MAX_CACHED_RUNTIME_PIPELINES})",
                    needed.len()
                ),
            });
        }
        let new_needed = needed
            .iter()
            .filter(|k| !self.runtime_pipelines.contains_key(*k))
            .count();
        if self.runtime_pipelines.len().saturating_add(new_needed) > MAX_CACHED_RUNTIME_PIPELINES {
            // Evict only pipelines NOT required by the active/needed set.
            self.runtime_pipelines.retain(|k, _| needed.contains(k));
        }
        Ok(())
    }

    fn ensure_runtime_module(
        &mut self,
        device: &wgpu::Device,
        shader_hash: &str,
        kind: ShaderKind,
        wgsl_source: &str,
    ) -> Result<(), RenderError> {
        let key = RuntimeShaderKey {
            shader_hash: shader_hash.to_string(),
            kind,
        };
        if self.runtime_modules.contains_key(&key) {
            return Ok(());
        }
        let module = compile_runtime_module_checked(device, kind, wgsl_source)?;
        self.runtime_modules.insert(key, module);
        Ok(())
    }

    fn ensure_runtime_pipeline(
        &mut self,
        device: &wgpu::Device,
        shader_hash: &str,
        kind: ShaderKind,
        format: wgpu::TextureFormat,
    ) -> Result<(), RenderError> {
        let pipe_key = RuntimePipelineKey {
            shader_hash: shader_hash.to_string(),
            kind,
            format,
        };
        if self.runtime_pipelines.contains_key(&pipe_key) {
            return Ok(());
        }
        let mod_key = RuntimeShaderKey {
            shader_hash: shader_hash.to_string(),
            kind,
        };
        let fragment_module = self.runtime_modules.get(&mod_key).ok_or_else(|| {
            RenderError::MissingPreparedShaderEffect {
                key: format!("shader_module[{shader_hash}]"),
            }
        })?;
        let layout = match kind {
            ShaderKind::Filter => &self.effect_filter_pipeline_layout,
            ShaderKind::Transition => &self.effect_transition_pipeline_layout,
        };
        let pipeline = compile_runtime_pipeline_checked(
            device,
            layout,
            &self.effect_vs_shader,
            fragment_module,
            kind,
            format,
        )?;
        self.runtime_pipelines.insert(pipe_key, pipeline);
        Ok(())
    }

    fn ensure_rgba_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        let _ = self.pipeline_for_format(device, format);
    }

    fn ensure_shape_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        let shader = &self.shape_shader;
        let layout = &self.shape_pipeline_layout;
        let _ = self.shape_pipelines.entry(format).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("zonda-render analytic sdf shape pipeline"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });
    }

    fn ensure_yuv_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        let shader = &self.yuv_shader;
        let layout = &self.yuv_pipeline_layout;
        let _ = self.yuv_pipelines.entry(format).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("zonda-render yuv420p bt709 pipeline"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });
    }

    fn pipeline_for_format(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> &wgpu::RenderPipeline {
        let shader = &self.shader;
        let layout = &self.pipeline_layout;
        self.pipelines.entry(format).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("zonda-render layer pipeline"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        })
    }
}

fn create_effect_uniform_buffer(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    stride: u32,
    slots: u32,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let total_size = u64::from(stride).saturating_mul(u64::from(slots));
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("zonda-render runtime effect uniform buffer"),
        size: total_size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("zonda-render runtime effect uniform bind group"),
        layout: bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: wgpu::BufferSize::new(u64::from(SHADER_EFFECT_UNIFORM_BYTES)),
            }),
        }],
    });
    (buffer, bind_group)
}

fn create_intermediate_target(
    device: &wgpu::Device,
    texture_bgl: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    label: &str,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::TextureView, wgpu::BindGroup) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("zonda-render intermediate bind group"),
        layout: texture_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    (texture, view, bind_group)
}

type TightSourceRender = (
    wgpu::Texture,
    wgpu::BindGroup,
    u32,
    u32,
    Option<(f32, f32, f32, f32)>,
    Transform2D,
    f32,
);

fn resolve_yuv_lookup_key(
    gpu: &GpuState,
    frame: &EvaluatedFrame,
    vid: &EvaluatedVideoLayer,
) -> Result<String, RenderError> {
    let cache_key = yuv_layer_cache_key(&vid.track_id, &vid.clip_id);
    if gpu.yuv_textures.contains_key(&cache_key) {
        return Ok(cache_key);
    }
    let has_composite_uploads = gpu.yuv_textures.keys().any(|k| k.contains('/'));
    let media_video_layer_count = frame
        .video_layers()
        .into_iter()
        .filter(|v| v.media_id == vid.media_id)
        .count();
    if !has_composite_uploads
        && media_video_layer_count == 1
        && gpu.yuv_textures.contains_key(&vid.media_id)
    {
        Ok(vid.media_id.clone())
    } else {
        Err(RenderError::MissingUploadedTexture {
            media_id: cache_key,
        })
    }
}

/// Draws `source` alone into a straight-alpha texture of its own size, ready for a filter shader.
fn render_source_tight_to_rgba8(
    gpu: &mut GpuState,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    frame: &EvaluatedFrame,
    source: &EvaluatedVisualSource,
    max_dim: u32,
) -> Result<Option<TightSourceRender>, RenderError> {
    let full_quad: [[f32; 4]; 4] = [
        [-1.0, 1.0, 0.0, 0.0],
        [1.0, 1.0, 1.0, 0.0],
        [-1.0, -1.0, 0.0, 1.0],
        [1.0, -1.0, 1.0, 1.0],
    ];
    let target_fmt = PREMULTIPLIED_FORMAT;

    match source {
        EvaluatedVisualSource::Image(img) => {
            if img.source_width == 0
                || img.source_height == 0
                || img.source_width > max_dim
                || img.source_height > max_dim
            {
                return Err(RenderError::InvalidDimensions {
                    width: img.source_width,
                    height: img.source_height,
                });
            }
            if !gpu.textures.contains_key(&img.media_id) {
                return Err(RenderError::MissingUploadedTexture {
                    media_id: img.media_id.clone(),
                });
            }
            gpu.ensure_rgba_pipeline(device, target_fmt);
            let (view, premultiplied) =
                gpu.premultiplied_target(device, img.source_width, img.source_height);
            let uniform = LayerUniforms {
                corners: full_quad,
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: [1.0, 1.0, 0.0, 0.0],
            };
            let offset = gpu.write_uniform_slot(queue, &uniform);
            {
                let mut pass =
                    begin_clear_pass(encoder, &view, "zonda-render filtered image prepass");
                if let Some(pipeline) = gpu.pipelines.get(&target_fmt) {
                    pass.set_pipeline(pipeline);
                }
                let src_bg = &gpu
                    .textures
                    .get(&img.media_id)
                    .ok_or_else(|| RenderError::MissingUploadedTexture {
                        media_id: img.media_id.clone(),
                    })?
                    .bind_group;
                pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
                pass.set_bind_group(1, src_bg, &[]);
                pass.draw(0..6, 0..1);
            }
            let (tex, bg) = convert_to_straight_alpha(
                gpu,
                device,
                encoder,
                &premultiplied,
                img.source_width,
                img.source_height,
            );
            Ok(Some((
                tex,
                bg,
                img.source_width,
                img.source_height,
                None,
                img.transform,
                img.opacity,
            )))
        }
        EvaluatedVisualSource::Video(vid) => {
            if vid.source_width == 0
                || vid.source_height == 0
                || vid.source_width > max_dim
                || vid.source_height > max_dim
            {
                return Err(RenderError::InvalidDimensions {
                    width: vid.source_width,
                    height: vid.source_height,
                });
            }
            let lookup_key = resolve_yuv_lookup_key(gpu, frame, vid)?;
            let (space_flag, range_flag) = {
                let cached = gpu.yuv_textures.get(&lookup_key).ok_or_else(|| {
                    RenderError::MissingUploadedTexture {
                        media_id: lookup_key.clone(),
                    }
                })?;
                let sf = match cached.color_space {
                    YuvColorSpace::Bt709 => 0.0,
                    YuvColorSpace::Bt601 => 1.0,
                };
                let rf = match cached.color_range {
                    YuvColorRange::Limited => 0.0,
                    YuvColorRange::Full => 1.0,
                };
                (sf, rf)
            };
            gpu.ensure_yuv_pipeline(device, STRAIGHT_FORMAT);
            // Drawn opaque, so its premultiplied color is also its straight color.
            let (tex, view, bg) = create_intermediate_target(
                device,
                &gpu.texture_bgl,
                &gpu.sampler,
                "zonda-render filtered video yuv->rgba intermediate",
                STRAIGHT_FORMAT,
                vid.source_width,
                vid.source_height,
            );
            let uniform = LayerUniforms {
                corners: full_quad,
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: [1.0, 1.0, space_flag, range_flag],
            };
            let offset = gpu.write_uniform_slot(queue, &uniform);
            {
                let mut pass =
                    begin_clear_pass(encoder, &view, "zonda-render filtered video yuv->rgba prepass");
                if let Some(pipeline) = gpu.yuv_pipelines.get(&STRAIGHT_FORMAT) {
                    pass.set_pipeline(pipeline);
                }
                let src_bg = &gpu
                    .yuv_textures
                    .get(&lookup_key)
                    .ok_or_else(|| RenderError::MissingUploadedTexture {
                        media_id: lookup_key.clone(),
                    })?
                    .bind_group;
                pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
                pass.set_bind_group(1, src_bg, &[]);
                pass.draw(0..6, 0..1);
            }
            Ok(Some((
                tex,
                bg,
                vid.source_width,
                vid.source_height,
                None,
                vid.transform,
                vid.opacity,
            )))
        }
        EvaluatedVisualSource::Text(text) => {
            let _ = validate_text_layer(text)?;
            let key = TextCacheKey::from_layer(text);
            let (w, h, lw, lh, ox, oy, tint) = {
                let Some(entry) = gpu.text_textures.get(&key) else {
                    return Err(RenderError::MissingPreparedText {
                        layer_id: text.layer_id.clone(),
                    });
                };
                let CachedTextEntry::Texture(meta) = entry else {
                    return Ok(None);
                };
                let tint = if meta.is_color {
                    [1.0, 1.0, 1.0, 1.0]
                } else {
                    color_to_array(text.style.color)
                };
                (
                    meta.width,
                    meta.height,
                    meta.layout_width,
                    meta.layout_height,
                    meta.offset_x,
                    meta.offset_y,
                    tint,
                )
            };
            gpu.ensure_rgba_pipeline(device, target_fmt);
            let (view, premultiplied) = gpu.premultiplied_target(device, w, h);
            let uniform = LayerUniforms {
                corners: full_quad,
                tint,
                flags: [1.0, 1.0, 0.0, 0.0],
            };
            let offset = gpu.write_uniform_slot(queue, &uniform);
            {
                let mut pass =
                    begin_clear_pass(encoder, &view, "zonda-render filtered text prepass");
                if let Some(pipeline) = gpu.pipelines.get(&target_fmt) {
                    pass.set_pipeline(pipeline);
                }
                let Some(CachedTextEntry::Texture(cached)) = gpu.text_textures.get(&key) else {
                    return Err(RenderError::MissingPreparedText {
                        layer_id: text.layer_id.clone(),
                    });
                };
                pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
                pass.set_bind_group(1, &cached.bind_group, &[]);
                pass.draw(0..6, 0..1);
            }
            let (tex, bg) = convert_to_straight_alpha(gpu, device, encoder, &premultiplied, w, h);
            Ok(Some((
                tex,
                bg,
                w,
                h,
                Some((lw, lh, ox, oy)),
                text.transform,
                text.opacity,
            )))
        }
        EvaluatedVisualSource::Caption(caption) => {
            let _ = validate_caption_layer(caption)?;
            let key = TextCacheKey::from_caption_layer(caption);
            let (w, h, lw, lh, ox, oy) = {
                let Some(entry) = gpu.text_textures.get(&key) else {
                    return Err(RenderError::MissingPreparedText {
                        layer_id: caption.track_id.clone(),
                    });
                };
                let CachedTextEntry::Texture(meta) = entry else {
                    return Ok(None);
                };
                (
                    meta.width,
                    meta.height,
                    meta.layout_width,
                    meta.layout_height,
                    meta.offset_x,
                    meta.offset_y,
                )
            };
            gpu.ensure_rgba_pipeline(device, target_fmt);
            let (view, premultiplied) = gpu.premultiplied_target(device, w, h);
            let uniform = LayerUniforms {
                corners: full_quad,
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: [1.0, 1.0, 0.0, 0.0],
            };
            let offset = gpu.write_uniform_slot(queue, &uniform);
            {
                let mut pass =
                    begin_clear_pass(encoder, &view, "zonda-render filtered caption prepass");
                if let Some(pipeline) = gpu.pipelines.get(&target_fmt) {
                    pass.set_pipeline(pipeline);
                }
                let Some(CachedTextEntry::Texture(cached)) = gpu.text_textures.get(&key) else {
                    return Err(RenderError::MissingPreparedText {
                        layer_id: caption.track_id.clone(),
                    });
                };
                pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
                pass.set_bind_group(1, &cached.bind_group, &[]);
                pass.draw(0..6, 0..1);
            }
            let (tex, bg) = convert_to_straight_alpha(gpu, device, encoder, &premultiplied, w, h);
            Ok(Some((
                tex,
                bg,
                w,
                h,
                Some((lw, lh, ox, oy)),
                caption.transform,
                caption.opacity,
            )))
        }
        EvaluatedVisualSource::Shape(shape_layer) => {
            shape_layer.validate()?;
            let [width, height] = shape_layer
                .shape
                .painted_size()
                .map(|side| side.ceil().max(1.0) as u32);
            if width > max_dim || height > max_dim {
                return Err(RenderError::InvalidDimensions { width, height });
            }
            // Only the empty margin around the Shape may be cut to fit the largest texture.
            let w = width.saturating_add(SHAPE_AA_MARGIN).min(max_dim);
            let h = height.saturating_add(SHAPE_AA_MARGIN).min(max_dim);
            gpu.ensure_shape_pipeline(device, target_fmt);
            let (view, premultiplied) = gpu.premultiplied_target(device, w, h);
            let centered_shape = EvaluatedShapeLayer {
                layer_id: shape_layer.layer_id.clone(),
                shape: shape_layer.shape.clone(),
                transform: Transform2D {
                    x: (w as f32) * 0.5,
                    y: (h as f32) * 0.5,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            };
            let tight_params = ViewportDrawParams::full_target(w, h, target_fmt, true);
            let shape_uniform =
                build_shape_uniforms(&centered_shape, w, h, &tight_params, 1.0, 1.0)?;
            let offset = gpu.write_shape_uniform_slot(queue, &shape_uniform);
            {
                let mut pass =
                    begin_clear_pass(encoder, &view, "zonda-render filtered shape prepass");
                if let Some(pipeline) = gpu.shape_pipelines.get(&target_fmt) {
                    pass.set_pipeline(pipeline);
                }
                pass.set_bind_group(0, &gpu.shape_uniform_bind_group, &[offset]);
                pass.draw(0..6, 0..1);
            }
            let (tex, bg) = convert_to_straight_alpha(gpu, device, encoder, &premultiplied, w, h);
            Ok(Some((
                tex,
                bg,
                w,
                h,
                None,
                shape_layer.transform,
                shape_layer.opacity,
            )))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_intermediate_filter_pass(
    gpu: &mut GpuState,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    input_bg: &wgpu::BindGroup,
    shader_hash: &str,
    pass_spec: &EvaluatedShaderPass,
    width: u32,
    height: u32,
    time_secs: f32,
) -> Result<(wgpu::Texture, wgpu::BindGroup), RenderError> {
    let target_fmt = PREMULTIPLIED_FORMAT;
    gpu.ensure_runtime_pipeline(device, shader_hash, ShaderKind::Filter, target_fmt)?;
    let (out_view, out_bg) = gpu.premultiplied_target(device, width, height);
    let full_quad: [[f32; 4]; 4] = [
        [-1.0, 1.0, 0.0, 0.0],
        [1.0, 1.0, 1.0, 0.0],
        [-1.0, -1.0, 0.0, 1.0],
        [1.0, -1.0, 1.0, 1.0],
    ];
    let v_uniform = LayerUniforms {
        corners: full_quad,
        tint: [1.0, 1.0, 1.0, 1.0],
        flags: [1.0, 1.0, 0.0, 0.0],
    };
    let e_uniform = EffectUniforms {
        control: [0.0, 1.0, 1.0, time_secs],
        resolution: [width as f32, height as f32, width as f32, height as f32],
        params: pass_spec.uniform_params,
    };
    let v_offset = gpu.write_uniform_slot(queue, &v_uniform);
    let e_offset = gpu.write_effect_uniform_slot(queue, &e_uniform);
    let pipe_key = RuntimePipelineKey {
        shader_hash: shader_hash.to_string(),
        kind: ShaderKind::Filter,
        format: target_fmt,
    };
    {
        let mut pass = begin_clear_pass(encoder, &out_view, "zonda-render chained filter prepass");
        let Some(pipeline) = gpu.runtime_pipelines.get(&pipe_key) else {
            return Err(RenderError::MissingPreparedShaderEffect {
                key: format!("intermediate_filter[{shader_hash}]"),
            });
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &gpu.effect_uniform_bind_group, &[e_offset]);
        pass.set_bind_group(1, input_bg, &[]);
        pass.set_bind_group(2, &gpu.uniform_bind_group, &[v_offset]);
        pass.draw(0..6, 0..1);
    }
    Ok(convert_to_straight_alpha(
        gpu, device, encoder, &out_bg, width, height,
    ))
}

/// Copies a premultiplied `width` x `height` texture into a straight-alpha one.
///
/// Every pre-pass blends premultiplied color, but runtime `.wgsl` shaders sample straight color, as
/// they do from an image, and premultiply it themselves. Each pre-pass target goes through here
/// before a shader samples it.
fn convert_to_straight_alpha(
    gpu: &mut GpuState,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    premultiplied: &wgpu::BindGroup,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let (tex, view, bg) = create_intermediate_target(
        device,
        &gpu.texture_bgl,
        &gpu.sampler,
        "zonda-render straight alpha intermediate",
        STRAIGHT_FORMAT,
        width,
        height,
    );
    let pipeline = gpu
        .straight_alpha_pipeline
        .get_or_insert_with(|| create_straight_alpha_pipeline(device, &gpu.texture_bgl));
    {
        let mut pass = begin_clear_pass(encoder, &view, "zonda-render straight alpha prepass");
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, premultiplied, &[]);
        pass.draw(0..3, 0..1);
    }
    (tex, bg)
}

fn create_straight_alpha_pipeline(
    device: &wgpu::Device,
    texture_bgl: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("zonda-render straight alpha shader"),
        source: wgpu::ShaderSource::Wgsl(STRAIGHT_ALPHA_SHADER_SOURCE.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("zonda-render straight alpha pipeline layout"),
        bind_group_layouts: &[Some(texture_bgl)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("zonda-render straight alpha pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: STRAIGHT_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Starts a pass that clears `view` to transparent.
fn begin_clear_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    label: &str,
) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// Draws a transition input, with its filters, into a straight-alpha texture the size of the canvas.
#[allow(clippy::too_many_arguments)]
fn render_transition_input_to_canvas_rgba8(
    gpu: &mut GpuState,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    frame: &EvaluatedFrame,
    input: &EvaluatedTransitionInput,
    filter_hashes: &[String],
    time_secs: f32,
) -> Result<wgpu::Texture, RenderError> {
    let cw = frame.canvas_width;
    let ch = frame.canvas_height;
    let target_fmt = PREMULTIPLIED_FORMAT;
    let canvas_params = ViewportDrawParams::full_target(cw, ch, target_fmt, true);

    let (view, premultiplied) = gpu.premultiplied_target(device, cw, ch);

    match &input.source {
        EvaluatedVisualSource::Image(img) => {
            if !gpu.textures.contains_key(&img.media_id) {
                return Err(RenderError::MissingUploadedTexture {
                    media_id: img.media_id.clone(),
                });
            }
            gpu.ensure_rgba_pipeline(device, target_fmt);
            let corners = compute_quad_ndc(
                img.transform,
                img.source_width,
                img.source_height,
                cw,
                ch,
                &canvas_params,
            );
            let uniform = LayerUniforms {
                corners,
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: [img.opacity.clamp(0.0, 1.0), 1.0, 0.0, 0.0],
            };
            let offset = gpu.write_uniform_slot(queue, &uniform);
            {
                let mut pass =
                    begin_clear_pass(encoder, &view, "zonda-render transition image input prepass");
                if let Some(pipeline) = gpu.pipelines.get(&target_fmt) {
                    pass.set_pipeline(pipeline);
                }
                let src_bg = &gpu
                    .textures
                    .get(&img.media_id)
                    .ok_or_else(|| RenderError::MissingUploadedTexture {
                        media_id: img.media_id.clone(),
                    })?
                    .bind_group;
                pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
                pass.set_bind_group(1, src_bg, &[]);
                pass.draw(0..6, 0..1);
            }
        }
        EvaluatedVisualSource::Video(vid) => {
            let lookup_key = resolve_yuv_lookup_key(gpu, frame, vid)?;
            let (space_flag, range_flag) = {
                let cached = gpu.yuv_textures.get(&lookup_key).ok_or_else(|| {
                    RenderError::MissingUploadedTexture {
                        media_id: lookup_key.clone(),
                    }
                })?;
                let sf = match cached.color_space {
                    YuvColorSpace::Bt709 => 0.0,
                    YuvColorSpace::Bt601 => 1.0,
                };
                let rf = match cached.color_range {
                    YuvColorRange::Limited => 0.0,
                    YuvColorRange::Full => 1.0,
                };
                (sf, rf)
            };
            gpu.ensure_yuv_pipeline(device, target_fmt);
            let corners = compute_quad_ndc(
                vid.transform,
                vid.source_width,
                vid.source_height,
                cw,
                ch,
                &canvas_params,
            );
            let uniform = LayerUniforms {
                corners,
                tint: [1.0, 1.0, 1.0, 1.0],
                flags: [vid.opacity.clamp(0.0, 1.0), 1.0, space_flag, range_flag],
            };
            let offset = gpu.write_uniform_slot(queue, &uniform);
            {
                let mut pass =
                    begin_clear_pass(encoder, &view, "zonda-render transition video input prepass");
                if let Some(pipeline) = gpu.yuv_pipelines.get(&target_fmt) {
                    pass.set_pipeline(pipeline);
                }
                let src_bg = &gpu
                    .yuv_textures
                    .get(&lookup_key)
                    .ok_or_else(|| RenderError::MissingUploadedTexture {
                        media_id: lookup_key.clone(),
                    })?
                    .bind_group;
                pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
                pass.set_bind_group(1, src_bg, &[]);
                pass.draw(0..6, 0..1);
            }
        }
        EvaluatedVisualSource::Shape(shape_layer) => {
            shape_layer.validate()?;
            gpu.ensure_shape_pipeline(device, target_fmt);
            let shape_uniform =
                build_shape_uniforms(shape_layer, cw, ch, &canvas_params, 1.0, 1.0)?;
            let offset = gpu.write_shape_uniform_slot(queue, &shape_uniform);
            {
                let mut pass =
                    begin_clear_pass(encoder, &view, "zonda-render transition shape input prepass");
                if let Some(pipeline) = gpu.shape_pipelines.get(&target_fmt) {
                    pass.set_pipeline(pipeline);
                }
                pass.set_bind_group(0, &gpu.shape_uniform_bind_group, &[offset]);
                pass.draw(0..6, 0..1);
            }
        }
        EvaluatedVisualSource::Text(text) => {
            let _ = validate_text_layer(text)?;
            let label = PreparedLabel {
                key: TextCacheKey::from_layer(text),
                layer_id: &text.layer_id,
                color: text.style.color,
                transform: text.transform,
                opacity: text.opacity,
            };
            draw_label_on_canvas(gpu, device, queue, encoder, &view, &label, [cw, ch])?;
        }
        EvaluatedVisualSource::Caption(caption) => {
            let _ = validate_caption_layer(caption)?;
            let label = PreparedLabel {
                key: TextCacheKey::from_caption_layer(caption),
                layer_id: &caption.track_id,
                color: caption.base_color,
                transform: caption.transform,
                opacity: caption.opacity,
            };
            draw_label_on_canvas(gpu, device, queue, encoder, &view, &label, [cw, ch])?;
        }
    }

    let (mut cur_tex, mut cur_bg) =
        convert_to_straight_alpha(gpu, device, encoder, &premultiplied, cw, ch);
    for (filter_pass, hash) in input.filters.iter().zip(filter_hashes.iter()) {
        let (next_tex, next_bg) = run_intermediate_filter_pass(
            gpu,
            device,
            queue,
            encoder,
            &cur_bg,
            hash,
            filter_pass,
            cw,
            ch,
            time_secs,
        )?;
        cur_tex = next_tex;
        cur_bg = next_bg;
    }

    Ok(cur_tex)
}

/// A Text or Caption layer whose texture is in the text cache.
struct PreparedLabel<'a> {
    key: TextCacheKey,
    layer_id: &'a str,
    /// Used when the texture is a mask. Captions carry their colors in the texture.
    color: ColorRgba,
    transform: Transform2D,
    opacity: f32,
}

/// Clears `view` and draws `label` where the plain layer would be on a canvas of `canvas` pixels.
fn draw_label_on_canvas(
    gpu: &mut GpuState,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    label: &PreparedLabel<'_>,
    canvas: [u32; 2],
) -> Result<(), RenderError> {
    let target_fmt = PREMULTIPLIED_FORMAT;
    let [canvas_width, canvas_height] = canvas;
    gpu.ensure_rgba_pipeline(device, target_fmt);
    let missing = || RenderError::MissingPreparedText {
        layer_id: label.layer_id.to_string(),
    };

    let uniform = match gpu.text_textures.get(&label.key).ok_or_else(missing)? {
        CachedTextEntry::Empty => None,
        CachedTextEntry::Texture(tex) => Some(LayerUniforms {
            corners: compute_text_quad_ndc(
                label.transform,
                tex.layout_width,
                tex.layout_height,
                tex.offset_x,
                tex.offset_y,
                tex.width,
                tex.height,
                canvas_width,
                canvas_height,
                &ViewportDrawParams::full_target(canvas_width, canvas_height, target_fmt, true),
            ),
            tint: if tex.is_color {
                [1.0, 1.0, 1.0, 1.0]
            } else {
                color_to_array(label.color)
            },
            flags: [label.opacity.clamp(0.0, 1.0), 1.0, 0.0, 0.0],
        }),
    };
    let offset = uniform.map(|uniform| gpu.write_uniform_slot(queue, &uniform));

    let mut pass = begin_clear_pass(encoder, view, "zonda-render transition text input prepass");
    if let Some(offset) = offset
        && let Some(CachedTextEntry::Texture(tex)) = gpu.text_textures.get(&label.key)
        && let Some(pipeline) = gpu.pipelines.get(&target_fmt)
    {
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
        pass.set_bind_group(1, &tex.bind_group, &[]);
        pass.draw(0..6, 0..1);
    }
    Ok(())
}

fn create_uniform_buffer(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    stride: u32,
    slots: u32,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let total_size = u64::from(stride).saturating_mul(u64::from(slots));
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("zonda-render dynamic uniform buffer"),
        size: total_size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("zonda-render dynamic uniform bind group"),
        layout: bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: wgpu::BufferSize::new(std::mem::size_of::<LayerUniforms>() as u64),
            }),
        }],
    });
    (buffer, bind_group)
}

fn create_shape_uniform_buffer(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    stride: u32,
    slots: u32,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let total_size = u64::from(stride).saturating_mul(u64::from(slots));
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("zonda-render shape uniform buffer"),
        size: total_size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("zonda-render shape uniform bind group"),
        layout: bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: wgpu::BufferSize::new(std::mem::size_of::<ShapeUniforms>() as u64),
            }),
        }],
    });
    (buffer, bind_group)
}

fn build_shape_uniforms(
    shape_layer: &EvaluatedShapeLayer,
    canvas_width: u32,
    canvas_height: u32,
    params: &ViewportDrawParams,
    slot_opacity: f32,
    srgb_flag: f32,
) -> Result<ShapeUniforms, RenderError> {
    shape_layer.validate()?;
    let (shape_kind, geom_x, geom_y, corner_radius, bbox_half_w, bbox_half_h) =
        match shape_layer.shape.geometry {
            ShapeGeometry::Rect {
                width,
                height,
                corner_radius,
            } => (
                0.0_f32,
                width * 0.5,
                height * 0.5,
                corner_radius,
                width * 0.5,
                height * 0.5,
            ),
            ShapeGeometry::Ellipse { width, height } => (
                1.0_f32,
                width * 0.5,
                height * 0.5,
                0.0_f32,
                width * 0.5,
                height * 0.5,
            ),
            ShapeGeometry::Line { x2, y2 } => (
                2.0_f32,
                x2 * 0.5,
                y2 * 0.5,
                0.0_f32,
                (x2 * 0.5).abs(),
                (y2 * 0.5).abs(),
            ),
        };

    let (stroke_color, stroke_width) = match &shape_layer.shape.stroke {
        Some(s) => (color_to_array(s.color), s.width),
        None => ([0.0, 0.0, 0.0, 0.0], 0.0_f32),
    };

    let mut fill_kind = 0.0_f32;
    let mut stop_count = 0.0_f32;
    let mut solid_color = [0.0_f32; 4];
    let mut stop_colors = [[0.0_f32; 4]; 16];
    let mut stop_offsets = [[0.0_f32; 4]; 4];
    let mut grad_dir_x = 1.0_f32;
    let mut grad_dir_y = 0.0_f32;
    let mut grad_half_extent = bbox_half_w.max(1e-4);

    match &shape_layer.shape.fill {
        ShapeFill::None => {}
        ShapeFill::Solid(c) => {
            fill_kind = 1.0;
            solid_color = color_to_array(*c);
        }
        ShapeFill::LinearGradient { angle_deg, stops } => {
            fill_kind = 2.0;
            stop_count = stops.len() as f32;
            let (sin_a, cos_a) = exact_sin_cos_deg(f64::from(*angle_deg));
            grad_dir_x = cos_a as f32;
            grad_dir_y = sin_a as f32;
            grad_half_extent =
                (bbox_half_w * grad_dir_x.abs() + bbox_half_h * grad_dir_y.abs()).max(1e-4);
            for (idx, stop) in stops.iter().enumerate() {
                if let Some(dst_col) = stop_colors.get_mut(idx) {
                    *dst_col = color_to_array(stop.color);
                }
                if let Some(vec_slot) = stop_offsets.get_mut(idx / 4)
                    && let Some(lane) = vec_slot.get_mut(idx % 4)
                {
                    *lane = stop.offset;
                }
            }
        }
    }

    let Transform2D {
        x,
        y,
        scale_x,
        scale_y,
        rotation_deg,
    } = shape_layer.transform;

    let stroke_half = stroke_width * 0.5;
    let pad_x = (3.0 / scale_x.abs().max(0.05)).clamp(3.0, 64.0);
    let pad_y = (3.0 / scale_y.abs().max(0.05)).clamp(3.0, 64.0);
    let quad_half_w = f64::from(bbox_half_w + stroke_half + pad_x);
    let quad_half_h = f64::from(bbox_half_h + stroke_half + pad_y);

    let (sin_t, cos_t) = exact_sin_cos_deg(f64::from(rotation_deg));
    let cx = f64::from(x);
    let cy = f64::from(y);
    let sx = f64::from(scale_x);
    let sy = f64::from(scale_y);

    let corner_locals = [
        (-quad_half_w, -quad_half_h),
        (quad_half_w, -quad_half_h),
        (-quad_half_w, quad_half_h),
        (quad_half_w, quad_half_h),
    ];

    let mut corners = [[0.0_f32; 4]; 4];
    for (dst, (lx, ly)) in corners.iter_mut().zip(corner_locals) {
        let scaled_x = lx * sx;
        let scaled_y = ly * sy;
        let rx = scaled_x * cos_t - scaled_y * sin_t;
        let ry = scaled_x * sin_t + scaled_y * cos_t;
        let ndc = canvas_point_to_ndc(cx + rx, cy + ry, canvas_width, canvas_height, params);
        *dst = [ndc[0], ndc[1], lx as f32, ly as f32];
    }

    let effective_opacity = (shape_layer.opacity * slot_opacity).clamp(0.0, 1.0);
    Ok(ShapeUniforms {
        corners,
        header: [shape_kind, fill_kind, stop_count, srgb_flag],
        geom: [geom_x, geom_y, corner_radius, effective_opacity],
        stroke_color,
        stroke_grad: [stroke_width, grad_dir_x, grad_dir_y, grad_half_extent],
        solid_color,
        stop_colors,
        stop_offsets,
    })
}

fn evict_unprotected_text_cache(gpu: &mut GpuState, protected_keys: &HashSet<TextCacheKey>) {
    gpu.text_textures
        .retain(|existing_key, _| protected_keys.contains(existing_key));
    gpu.text_cache_bytes = gpu
        .text_textures
        .values()
        .fold(0usize, |acc, entry| acc.saturating_add(entry.size_bytes()));
}

fn collect_text_keys(layers: &[EvaluatedLayer]) -> Result<HashSet<TextCacheKey>, RenderError> {
    let mut keys = HashSet::new();
    let mut push_key = |k: TextCacheKey| -> Result<(), RenderError> {
        keys.insert(k);
        if keys.len() > MAX_TEXT_LAYERS_PER_SCENE {
            return Err(RenderError::TextLayoutExceededLimits {
                reason: format!(
                    "scene exceeds maximum supported distinct text layers ({MAX_TEXT_LAYERS_PER_SCENE})"
                ),
            });
        }
        Ok(())
    };
    for layer in layers {
        match layer {
            EvaluatedLayer::Text(text) => push_key(TextCacheKey::from_layer(text))?,
            EvaluatedLayer::Caption(caption) => {
                push_key(TextCacheKey::from_caption_layer(caption))?;
            }
            EvaluatedLayer::Filtered(filtered) => match &filtered.source {
                EvaluatedVisualSource::Text(text) => push_key(TextCacheKey::from_layer(text))?,
                EvaluatedVisualSource::Caption(caption) => {
                    push_key(TextCacheKey::from_caption_layer(caption))?;
                }
                EvaluatedVisualSource::Image(_)
                | EvaluatedVisualSource::Video(_)
                | EvaluatedVisualSource::Shape(_) => {}
            },
            EvaluatedLayer::Transition(tr) => {
                for src in [&tr.from.source, &tr.to.source] {
                    match src {
                        EvaluatedVisualSource::Text(text) => {
                            push_key(TextCacheKey::from_layer(text))?;
                        }
                        EvaluatedVisualSource::Caption(caption) => {
                            push_key(TextCacheKey::from_caption_layer(caption))?;
                        }
                        EvaluatedVisualSource::Image(_)
                        | EvaluatedVisualSource::Video(_)
                        | EvaluatedVisualSource::Shape(_) => {}
                    }
                }
            }
            EvaluatedLayer::Image(_)
            | EvaluatedLayer::Video(_)
            | EvaluatedLayer::Shape(_)
            | EvaluatedLayer::Audio(_) => {}
        }
    }
    Ok(keys)
}

fn align_up_u32(value: u32, alignment: u32) -> u32 {
    if alignment == 0 {
        return value;
    }
    let rem = value % alignment;
    if rem == 0 {
        value
    } else {
        value.saturating_add(alignment - rem)
    }
}

fn color_to_array(c: ColorRgba) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

fn canvas_point_to_ndc(
    cx: f64,
    cy: f64,
    canvas_width: u32,
    canvas_height: u32,
    params: &ViewportDrawParams,
) -> [f32; 2] {
    let local_x = f64::from(params.rect[0]) - f64::from(params.origin[0]);
    let local_y = f64::from(params.rect[1]) - f64::from(params.origin[1]);
    let local_w = f64::from(params.rect[2]);
    let local_h = f64::from(params.rect[3]);

    let px = local_x + (cx / f64::from(canvas_width)) * local_w;
    let py = local_y + (cy / f64::from(canvas_height)) * local_h;

    let target_w = f64::from(params.size[0]);
    let target_h = f64::from(params.size[1]);

    let ndc_x = (px / target_w) * 2.0 - 1.0;
    let ndc_y = 1.0 - (py / target_h) * 2.0;
    [ndc_x as f32, ndc_y as f32]
}

#[allow(clippy::too_many_arguments)]
fn draw_guide_overlays(
    gpu: &mut GpuState,
    queue: &wgpu::Queue,
    pass: &mut wgpu::RenderPass<'_>,
    canvas_width: u32,
    canvas_height: u32,
    params: &ViewportDrawParams,
    slot_opacity: f32,
    srgb_flag: f32,
    guides: &[GuideRect],
) {
    if params.rect[2] <= 0.0 || params.rect[3] <= 0.0 {
        return;
    }

    let cw = f64::from(canvas_width);
    let ch = f64::from(canvas_height);
    let canvas_per_px_x = cw / f64::from(params.rect[2]);
    let canvas_per_px_y = ch / f64::from(params.rect[3]);

    for rect in guides {
        let x0 = f64::from(rect.x) * cw;
        let y0 = f64::from(rect.y) * ch;
        let x1 = (f64::from(rect.x) + f64::from(rect.width)) * cw;
        let y1 = (f64::from(rect.y) + f64::from(rect.height)) * ch;

        let rect_w = (x1 - x0).max(0.0);
        let rect_h = (y1 - y0).max(0.0);
        if rect_w <= 0.0 || rect_h <= 0.0 {
            continue;
        }

        let stroke = f64::from(rect.stroke_px.max(1.0));
        let tx = (stroke * canvas_per_px_x).min(rect_w * 0.5);
        let ty = (stroke * canvas_per_px_y).min(rect_h * 0.5);

        let tint = color_to_array(rect.color);
        let flags = [slot_opacity, srgb_flag, 0.0, 0.0];

        // Four non-overlapping axis-aligned border segments so corners never double-blend.
        let segments = [
            (x0, y0, x1, y0 + ty),             // top
            (x0, y1 - ty, x1, y1),             // bottom
            (x0, y0 + ty, x0 + tx, y1 - ty),   // left
            (x1 - tx, y0 + ty, x1, y1 - ty),   // right
        ];

        for (sx0, sy0, sx1, sy1) in segments {
            if sx1 <= sx0 || sy1 <= sy0 {
                continue;
            }
            let corners =
                compute_rect_quad_ndc(sx0, sy0, sx1, sy1, canvas_width, canvas_height, params);
            let uniform = LayerUniforms {
                corners,
                tint,
                flags,
            };
            let offset = gpu.write_uniform_slot(queue, &uniform);
            pass.set_bind_group(0, &gpu.uniform_bind_group, &[offset]);
            pass.set_bind_group(1, &gpu.white_bind_group, &[]);
            pass.draw(0..6, 0..1);
        }
    }
}

fn compute_rect_quad_ndc(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    canvas_width: u32,
    canvas_height: u32,
    params: &ViewportDrawParams,
) -> [[f32; 4]; 4] {
    let tl = canvas_point_to_ndc(x0, y0, canvas_width, canvas_height, params);
    let tr = canvas_point_to_ndc(x1, y0, canvas_width, canvas_height, params);
    let bl = canvas_point_to_ndc(x0, y1, canvas_width, canvas_height, params);
    let br = canvas_point_to_ndc(x1, y1, canvas_width, canvas_height, params);
    [
        [tl[0], tl[1], 0.0, 0.0],
        [tr[0], tr[1], 1.0, 0.0],
        [bl[0], bl[1], 0.0, 1.0],
        [br[0], br[1], 1.0, 1.0],
    ]
}

fn compute_canvas_quad_ndc(
    canvas_width: u32,
    canvas_height: u32,
    params: &ViewportDrawParams,
) -> [[f32; 4]; 4] {
    let cw = f64::from(canvas_width);
    let ch = f64::from(canvas_height);
    let tl = canvas_point_to_ndc(0.0, 0.0, canvas_width, canvas_height, params);
    let tr = canvas_point_to_ndc(cw, 0.0, canvas_width, canvas_height, params);
    let bl = canvas_point_to_ndc(0.0, ch, canvas_width, canvas_height, params);
    let br = canvas_point_to_ndc(cw, ch, canvas_width, canvas_height, params);
    [
        [tl[0], tl[1], 0.0, 0.0],
        [tr[0], tr[1], 1.0, 0.0],
        [bl[0], bl[1], 0.0, 1.0],
        [br[0], br[1], 1.0, 1.0],
    ]
}

fn compute_quad_ndc(
    transform: Transform2D,
    source_width: u32,
    source_height: u32,
    canvas_width: u32,
    canvas_height: u32,
    params: &ViewportDrawParams,
) -> [[f32; 4]; 4] {
    let Transform2D {
        x,
        y,
        scale_x,
        scale_y,
        rotation_deg,
    } = transform;

    let half_w = 0.5 * f64::from(source_width) * f64::from(scale_x);
    let half_h = 0.5 * f64::from(source_height) * f64::from(scale_y);

    let (sin_t, cos_t) = exact_sin_cos_deg(f64::from(rotation_deg));
    let cx = f64::from(x);
    let cy = f64::from(y);

    let corner_specs = [
        (-half_w, -half_h, 0.0_f32, 0.0_f32),
        (half_w, -half_h, 1.0_f32, 0.0_f32),
        (-half_w, half_h, 0.0_f32, 1.0_f32),
        (half_w, half_h, 1.0_f32, 1.0_f32),
    ];

    let mut out = [[0.0_f32; 4]; 4];
    for (dst, (lx, ly, u, v)) in out.iter_mut().zip(corner_specs) {
        let rx = lx * cos_t - ly * sin_t;
        let ry = lx * sin_t + ly * cos_t;
        let ndc = canvas_point_to_ndc(cx + rx, cy + ry, canvas_width, canvas_height, params);
        *dst = [ndc[0], ndc[1], u, v];
    }
    out
}

fn required_strided_plane_bytes(width: u32, height: u32, stride: u32) -> Result<usize, RenderError> {
    if height == 0 || width == 0 {
        return Err(RenderError::InvalidDimensions { width, height });
    }
    let prefix_rows = (height as usize).saturating_sub(1);
    prefix_rows
        .checked_mul(stride as usize)
        .and_then(|n| n.checked_add(width as usize))
        .ok_or(RenderError::InvalidDimensions { width, height })
}

fn create_r8_plane_texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn write_r8_plane(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    data: &[u8],
    width: u32,
    height: u32,
    stride: u32,
) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn compute_text_quad_ndc(
    transform: Transform2D,
    layout_width: f32,
    layout_height: f32,
    offset_x: f32,
    offset_y: f32,
    tex_width: u32,
    tex_height: u32,
    canvas_width: u32,
    canvas_height: u32,
    params: &ViewportDrawParams,
) -> [[f32; 4]; 4] {
    let Transform2D {
        x,
        y,
        scale_x,
        scale_y,
        rotation_deg,
    } = transform;

    let sx = f64::from(scale_x);
    let sy = f64::from(scale_y);
    let left = (-0.5 * f64::from(layout_width) - f64::from(offset_x)) * sx;
    let right = left + f64::from(tex_width) * sx;
    let top = (-0.5 * f64::from(layout_height) - f64::from(offset_y)) * sy;
    let bottom = top + f64::from(tex_height) * sy;

    let (sin_t, cos_t) = exact_sin_cos_deg(f64::from(rotation_deg));
    let cx = f64::from(x);
    let cy = f64::from(y);

    let (left, right, top, bottom) = if sin_t == 0.0
        && cos_t == 1.0
        && (sx - 1.0).abs() < 1e-6
        && (sy - 1.0).abs() < 1e-6
    {
        let qx = (cx + left).round();
        let qy = (cy + top).round();
        (
            qx - cx,
            qx - cx + f64::from(tex_width),
            qy - cy,
            qy - cy + f64::from(tex_height),
        )
    } else {
        (left, right, top, bottom)
    };

    let corner_specs = [
        (left, top, 0.0_f32, 0.0_f32),
        (right, top, 1.0_f32, 0.0_f32),
        (left, bottom, 0.0_f32, 1.0_f32),
        (right, bottom, 1.0_f32, 1.0_f32),
    ];

    let mut out = [[0.0_f32; 4]; 4];
    for (dst, (lx, ly, u, v)) in out.iter_mut().zip(corner_specs) {
        let rx = lx * cos_t - ly * sin_t;
        let ry = lx * sin_t + ly * cos_t;
        let ndc = canvas_point_to_ndc(cx + rx, cy + ry, canvas_width, canvas_height, params);
        *dst = [ndc[0], ndc[1], u, v];
    }
    out
}

/// Computes `(sin(deg), cos(deg))` with exact values on cardinal multiples of 90 degrees so
/// axis-aligned rotated renders have zero floating-point drift.
fn exact_sin_cos_deg(deg: f64) -> (f64, f64) {
    let normalized = deg.rem_euclid(360.0);
    if (normalized - 0.0).abs() < 1e-12 || (normalized - 360.0).abs() < 1e-12 {
        (0.0, 1.0)
    } else if (normalized - 90.0).abs() < 1e-12 {
        (1.0, 0.0)
    } else if (normalized - 180.0).abs() < 1e-12 {
        (0.0, -1.0)
    } else if (normalized - 270.0).abs() < 1e-12 {
        (-1.0, 0.0)
    } else {
        deg.to_radians().sin_cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_up_handles_alignment_boundaries() {
        assert_eq!(align_up_u32(96, 256), 256);
        assert_eq!(align_up_u32(256, 256), 256);
        assert_eq!(align_up_u32(257, 256), 512);
    }

    #[test]
    fn exact_sin_cos_deg_is_exact_on_cardinal_angles() {
        assert_eq!(exact_sin_cos_deg(0.0), (0.0, 1.0));
        assert_eq!(exact_sin_cos_deg(90.0), (1.0, 0.0));
        assert_eq!(exact_sin_cos_deg(180.0), (0.0, -1.0));
        assert_eq!(exact_sin_cos_deg(270.0), (-1.0, 0.0));
        assert_eq!(exact_sin_cos_deg(-90.0), (-1.0, 0.0));
    }

    fn write_solid_png(path: &Path, color: [u8; 4]) {
        let mut png = crate::encode_png_bytes(&crate::RgbaImageBuffer {
            width: 8,
            height: 8,
            pixels: color.repeat(64),
        })
        .expect("encode png");
        // Bytes after the end of a PNG are ignored. They give every color a file of the same size.
        png.resize(256, 0);
        std::fs::write(path, png).expect("write png");
    }

    fn prepared_image() -> (tempfile::TempDir, crate::OffscreenGpu, SceneRenderer, EvaluatedImageLayer)
    {
        let project = tempfile::TempDir::new().expect("tempdir");
        std::fs::create_dir(project.path().join("assets")).expect("assets dir");
        write_solid_png(&project.path().join("assets/a.png"), [255, 0, 0, 255]);
        let image = EvaluatedImageLayer {
            layer_id: "image".to_string(),
            media_id: "media".to_string(),
            asset_path: "assets/a.png".to_string(),
            // Not the size of the file, as when it was replaced without being relinked.
            source_width: 16,
            source_height: 16,
            transform: Transform2D::identity(),
            opacity: 1.0,
        };
        let gpu = crate::OffscreenGpu::new().expect("gpu");
        let mut renderer = SceneRenderer::new();
        renderer.ensure_device(gpu.device_key(), gpu.device());
        prepare(&mut renderer, &gpu, project.path(), &image);
        (project, gpu, renderer, image)
    }

    fn prepare(
        renderer: &mut SceneRenderer,
        gpu: &crate::OffscreenGpu,
        project_dir: &Path,
        image: &EvaluatedImageLayer,
    ) -> wgpu::Texture {
        renderer
            .prepare_single_image_layer(gpu.device(), gpu.queue(), project_dir, image, 4096)
            .expect("prepare image");
        let state = renderer.gpu.as_ref().expect("gpu state");
        state.textures[&image.media_id]._texture.clone()
    }

    #[test]
    fn an_unchanged_image_file_is_decoded_once() {
        let (project, gpu, mut renderer, image) = prepared_image();
        let first = prepare(&mut renderer, &gpu, project.path(), &image);
        let second = prepare(&mut renderer, &gpu, project.path(), &image);
        assert!(first == second, "the image was read and uploaded again");
        assert!(!renderer.image_files_changed(&[EvaluatedLayer::Image(image)]));
    }

    #[cfg(unix)]
    #[test]
    fn an_image_replaced_by_one_of_the_same_size_and_time_is_decoded_again() {
        let (project, gpu, mut renderer, image) = prepared_image();
        let first = prepare(&mut renderer, &gpu, project.path(), &image);

        let path = project.path().join("assets/a.png");
        let before = std::fs::metadata(&path).expect("metadata");
        let replacement = project.path().join("assets/b.png");
        write_solid_png(&replacement, [0, 255, 0, 255]);
        std::fs::File::options()
            .write(true)
            .open(&replacement)
            .and_then(|file| file.set_modified(before.modified()?))
            .expect("set modified time");
        std::fs::rename(&replacement, &path).expect("replace image");
        let after = std::fs::metadata(&path).expect("metadata");
        assert_eq!(after.len(), before.len());
        assert_eq!(after.modified().ok(), before.modified().ok());

        assert!(renderer.image_files_changed(&[EvaluatedLayer::Image(image.clone())]));
        let second = prepare(&mut renderer, &gpu, project.path(), &image);
        assert!(first != second, "the replaced image was not read");
    }

    #[test]
    fn a_half_written_image_keeps_the_last_picture_and_is_read_once() {
        let (project, gpu, mut renderer, image) = prepared_image();
        let first = prepare(&mut renderer, &gpu, project.path(), &image);
        let path = project.path().join("assets/a.png");
        let layers = [EvaluatedLayer::Image(image.clone())];

        // Large enough that the decoder accepts the cut JPEG and only leaves its end gray.
        let pixels = (0..64 * 64).flat_map(|i| [(i % 251) as u8, (i / 64) as u8, 77, 255]);
        let new = crate::RgbaImageBuffer::new(64, 64, pixels.collect()).expect("image");
        let png = crate::encode_png_bytes(&new).expect("encode png");
        let jpeg = crate::encode_jpg_bytes(&new, 90).expect("encode jpeg");
        let mut last = first;
        for file in [png, jpeg] {
            std::fs::write(&path, &file[..file.len() - 20]).expect("write part of an image");
            assert!(renderer.image_files_changed(&layers));
            assert!(prepare(&mut renderer, &gpu, project.path(), &image) == last);
            assert!(!renderer.image_files_changed(&layers));

            std::fs::write(&path, &file).expect("write the whole image");
            assert!(renderer.image_files_changed(&layers));
            let next = prepare(&mut renderer, &gpu, project.path(), &image);
            assert!(next != last, "the whole image was not read");
            last = next;
        }
    }

    #[test]
    fn an_image_that_could_not_be_read_is_tried_again() {
        let (project, _gpu, mut renderer, image) = prepared_image();
        let path = project.path().join("assets/a.png");
        write_solid_png(&path.with_extension("new"), [0, 255, 0, 255]);
        std::fs::rename(path.with_extension("new"), &path).expect("replace image");
        let layers = [EvaluatedLayer::Image(image)];

        let too_many_files = RenderError::Io {
            path: path.clone(),
            source: std::io::Error::from_raw_os_error(24),
        };
        let outside_the_project = RenderError::Doc(DocError::PathTraversal { path: path.clone() });
        for err in [too_many_files, outside_the_project] {
            renderer.keep_last_picture("media", FileStamp::read(&path), &err);
            assert!(renderer.image_files_changed(&layers), "{err}");
        }

        let too_large = RenderError::InvalidDimensions {
            width: 9000,
            height: 1,
        };
        renderer.keep_last_picture("media", FileStamp::read(&path), &too_large);
        assert!(!renderer.image_files_changed(&layers));
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_to_another_image_counts_as_changed() {
        let (project, gpu, mut renderer, image) = prepared_image();
        let assets = project.path().join("assets");
        write_solid_png(&assets.join("b.png"), [0, 255, 0, 255]);
        std::os::unix::fs::symlink("a.png", assets.join("link.png")).expect("link");
        let linked = EvaluatedImageLayer {
            asset_path: "assets/link.png".to_string(),
            ..image
        };
        let first = prepare(&mut renderer, &gpu, project.path(), &linked);

        std::fs::remove_file(assets.join("link.png")).expect("unlink");
        std::os::unix::fs::symlink("b.png", assets.join("link.png")).expect("link");
        assert!(renderer.image_files_changed(&[EvaluatedLayer::Image(linked.clone())]));
        assert!(prepare(&mut renderer, &gpu, project.path(), &linked) != first);
    }

    #[test]
    fn a_broken_image_that_was_never_drawn_is_an_error() {
        let (project, gpu, mut renderer, image) = prepared_image();
        std::fs::write(project.path().join("assets/b.png"), b"not an image").expect("write");
        let broken = EvaluatedImageLayer {
            asset_path: "assets/b.png".to_string(),
            ..image
        };
        renderer
            .prepare_single_image_layer(gpu.device(), gpu.queue(), project.path(), &broken, 4096)
            .expect_err("the picture of another file must not stand in for it");
    }

    #[test]
    fn a_missing_image_file_does_not_count_as_changed() {
        let (project, _gpu, renderer, image) = prepared_image();
        std::fs::remove_file(project.path().join("assets/a.png")).expect("remove image");
        assert!(!renderer.image_files_changed(&[EvaluatedLayer::Image(image)]));
    }
}

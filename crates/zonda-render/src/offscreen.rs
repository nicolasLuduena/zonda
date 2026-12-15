use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use zonda_doc::{
    DocError, EXPORTS_DIR_NAME, EvaluatedFrame, EvaluatedScene, ExportFormat, MAX_CANVAS_DIMENSION,
    format_export_page_rel_path, resolve_export_path_in_dir, resolve_project_export_path,
    validate_no_traversal, write_atomic,
};

use crate::error::RenderError;
use crate::image_io::{
    DEFAULT_JPG_QUALITY, RgbaImageBuffer, encode_jpg_bytes, encode_png_bytes, encode_webp_bytes,
    f16_to_f32, linear_to_srgb_channel,
};
use crate::pdf::encode_pdf_bytes;
use crate::renderer::{DeviceKey, GuideOverlayConfig, SceneRenderer, ViewportDrawParams};

/// Summary returned by multi-page offscreen export operations.
#[derive(Debug, Clone)]
pub struct ExportReport {
    pub format: ExportFormat,
    pub output_paths: Vec<PathBuf>,
    pub rendered_pages: Vec<RgbaImageBuffer>,
}

static NEXT_DEVICE_KEY: AtomicU64 = AtomicU64::new(1);

/// Headless offscreen `wgpu` context for static rendering and PNG export without Rune or a window.
pub struct OffscreenGpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    device_key: DeviceKey,
}

impl OffscreenGpu {
    /// Initializes an offscreen `wgpu` device without requiring `wgpu::Features::IMMEDIATES`.
    /// Falls back cleanly to a software Vulkan/adapter when no hardware GPU is present.
    pub fn new() -> Result<Self, RenderError> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(request_adapter_with_fallback(&instance))
            .ok_or(RenderError::NoAdapter)?;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("zonda-render offscreen device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        }))
        .map_err(|err| RenderError::RequestDevice {
            message: err.to_string(),
        })?;

        let device_key = DeviceKey(NEXT_DEVICE_KEY.fetch_add(1, Ordering::Relaxed));
        Ok(Self {
            device,
            queue,
            device_key,
        })
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn device_key(&self) -> DeviceKey {
        self.device_key
    }

    /// Renders `scene` into an offscreen `wgpu::Texture` matching `params.{size, format}` and reads
    /// back straight RGBA8 pixels (without guide overlays).
    pub fn render_scene_offscreen(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        scene: &EvaluatedScene,
        params: &ViewportDrawParams,
    ) -> Result<RgbaImageBuffer, RenderError> {
        self.render_scene_offscreen_with_guides(renderer, project_dir, scene, params, None)
    }

    /// Renders `scene` into an offscreen `wgpu::Texture` matching `params.{size, format}`,
    /// optionally drawing toggleable geometric guide overlays on top, and reads back straight RGBA8 pixels.
    pub fn render_scene_offscreen_with_guides(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        scene: &EvaluatedScene,
        params: &ViewportDrawParams,
        guides: Option<&GuideOverlayConfig>,
    ) -> Result<RgbaImageBuffer, RenderError> {
        if let Some(cfg) = guides {
            let _ = cfg.active_rects()?;
        }
        let width = params.size[0];
        let height = params.size[1];
        let max_dim = self
            .device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_CANVAS_DIMENSION);
        if width == 0 || height == 0 || width > max_dim || height > max_dim {
            return Err(RenderError::InvalidDimensions { width, height });
        }

        let bpp = bytes_per_pixel(params.format)?;
        let unpadded_bytes_per_row = width
            .checked_mul(bpp)
            .ok_or(RenderError::InvalidDimensions { width, height })?;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = align_up_u32(unpadded_bytes_per_row, align);
        let readback_size = u64::from(padded_bytes_per_row)
            .checked_mul(u64::from(height))
            .ok_or(RenderError::InvalidDimensions { width, height })?;
        if readback_size > self.device.limits().max_buffer_size {
            return Err(RenderError::InvalidDimensions { width, height });
        }

        renderer.ensure_device(self.device_key, &self.device);
        renderer.begin_frame();
        renderer.prepare_scene_from_project(&self.device, &self.queue, project_dir, scene)?;

        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("zonda-render offscreen target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: params.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());

        let readback_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("zonda-render offscreen readback buffer"),
            size: readback_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("zonda-render offscreen encoder"),
            });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("zonda-render offscreen pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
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
            });
            renderer.render_into_pass_with_guides(
                &self.device,
                &self.queue,
                &mut pass,
                scene,
                params,
                guides,
            )?;
        }

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        self.queue.submit(Some(encoder.finish()));

        let slice = readback_buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let map_result = rx.recv().map_err(|_| RenderError::BufferMapFailed)?;
        map_result.map_err(|_| RenderError::BufferMapFailed)?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|_| RenderError::BufferMapFailed)?;
        let pixels = decode_readback_to_rgba8(
            &mapped,
            width,
            height,
            padded_bytes_per_row as usize,
            params.format,
            params.srgb_blend,
        )?;
        drop(mapped);
        readback_buffer.unmap();

        RgbaImageBuffer::new(width, height, pixels)
    }

    /// Renders `scene` offscreen using the canonical headless export target format
    /// (`Bgra8Unorm`, `srgb_blend = true`) with optional toggleable guide overlays, returning
    /// straight RGBA8 pixels.
    ///
    /// Shared by `export_scene_png_with_guides` (`zonda export --png`) and `zondad`'s `render_frame`
    /// visual QA tool so same-process, same-format outputs match pixel-for-pixel.
    pub fn render_scene_rgba_with_guides(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        scene: &EvaluatedScene,
        guides: Option<&GuideOverlayConfig>,
    ) -> Result<RgbaImageBuffer, RenderError> {
        let params = ViewportDrawParams::full_target(
            scene.output_width,
            scene.output_height,
            wgpu::TextureFormat::Bgra8Unorm,
            true,
        );
        self.render_scene_offscreen_with_guides(renderer, project_dir, scene, &params, guides)
    }

    /// Renders `scene` offscreen (`Bgra8Unorm`, `srgb_blend = true`), encodes deterministic PNG
    /// bytes (without guide overlays), and atomically writes the file strictly inside `<project>/exports/`.
    pub fn export_scene_png(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        scene: &EvaluatedScene,
        output_path: &Path,
    ) -> Result<RgbaImageBuffer, RenderError> {
        self.export_scene_png_with_guides(renderer, project_dir, scene, output_path, None)
    }

    /// Renders `scene` offscreen (`Bgra8Unorm`, `srgb_blend = true`) with optional toggleable
    /// guide overlays (for QA/preview), encodes deterministic PNG bytes, and atomically writes the
    /// file strictly inside `<project>/exports/`.
    pub fn export_scene_png_with_guides(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        scene: &EvaluatedScene,
        output_path: &Path,
        guides: Option<&GuideOverlayConfig>,
    ) -> Result<RgbaImageBuffer, RenderError> {
        let validated_path = validate_export_target_path(project_dir, output_path)?;
        let parent_dir = validated_path.parent().ok_or_else(|| {
            RenderError::Doc(DocError::PathTraversal {
                path: output_path.to_path_buf(),
            })
        })?;
        let file_name = validated_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                RenderError::Doc(DocError::PathTraversal {
                    path: output_path.to_path_buf(),
                })
            })?;

        let rendered =
            self.render_scene_rgba_with_guides(renderer, project_dir, scene, guides)?;
        let png_bytes = encode_png_bytes(&rendered)?;
        ensure_export_parent_dirs(project_dir, parent_dir)?;
        let _ = write_atomic(parent_dir, file_name, &png_bytes)?;
        Ok(rendered)
    }

    /// Renders an [`EvaluatedFrame`] (static image and/or pre-uploaded planar `YUV420P` video
    /// layers) into an offscreen `wgpu::Texture` matching `params.{size, format}` and reads back
    /// straight RGBA8 pixels (without guide overlays).
    pub fn render_frame_offscreen(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        frame: &EvaluatedFrame,
        params: &ViewportDrawParams,
    ) -> Result<RgbaImageBuffer, RenderError> {
        self.render_frame_offscreen_with_guides(renderer, project_dir, frame, params, None)
    }

    /// Renders an [`EvaluatedFrame`] into an offscreen `wgpu::Texture` matching
    /// `params.{size, format}`, optionally drawing toggleable geometric guide overlays on top, and
    /// reads back straight RGBA8 pixels.
    pub fn render_frame_offscreen_with_guides(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        frame: &EvaluatedFrame,
        params: &ViewportDrawParams,
        guides: Option<&GuideOverlayConfig>,
    ) -> Result<RgbaImageBuffer, RenderError> {
        if let Some(cfg) = guides {
            let _ = cfg.active_rects()?;
        }
        let width = params.size[0];
        let height = params.size[1];
        let max_dim = self
            .device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_CANVAS_DIMENSION);
        if width == 0 || height == 0 || width > max_dim || height > max_dim {
            return Err(RenderError::InvalidDimensions { width, height });
        }

        let bpp = bytes_per_pixel(params.format)?;
        let unpadded_bytes_per_row = width
            .checked_mul(bpp)
            .ok_or(RenderError::InvalidDimensions { width, height })?;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = align_up_u32(unpadded_bytes_per_row, align);
        let readback_size = u64::from(padded_bytes_per_row)
            .checked_mul(u64::from(height))
            .ok_or(RenderError::InvalidDimensions { width, height })?;
        if readback_size > self.device.limits().max_buffer_size {
            return Err(RenderError::InvalidDimensions { width, height });
        }

        renderer.ensure_device(self.device_key, &self.device);
        renderer.begin_frame();
        renderer.prepare_frame_images_from_project(&self.device, &self.queue, project_dir, frame)?;

        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("zonda-render offscreen frame target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: params.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());

        let readback_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("zonda-render offscreen frame readback buffer"),
            size: readback_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("zonda-render offscreen frame encoder"),
            });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("zonda-render offscreen frame pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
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
            });
            renderer.render_frame_into_pass_with_guides(
                &self.device,
                &self.queue,
                &mut pass,
                frame,
                params,
                guides,
            )?;
        }

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        self.queue.submit(Some(encoder.finish()));

        let slice = readback_buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let map_result = rx.recv().map_err(|_| RenderError::BufferMapFailed)?;
        map_result.map_err(|_| RenderError::BufferMapFailed)?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|_| RenderError::BufferMapFailed)?;
        let pixels = decode_readback_to_rgba8(
            &mapped,
            width,
            height,
            padded_bytes_per_row as usize,
            params.format,
            params.srgb_blend,
        )?;
        drop(mapped);
        readback_buffer.unmap();

        RgbaImageBuffer::new(width, height, pixels)
    }

    /// Renders an [`EvaluatedFrame`] offscreen using the canonical headless export target format
    /// (`Bgra8Unorm`, `srgb_blend = true`) and returns straight RGBA8 pixels.
    ///
    /// Shared by both `export_frame_png` (`zonda render-frame`) and video frame export (`zonda export --mp4`)
    /// so every exported video frame is produced by the exact same `zonda-render` GPU compositor.
    pub fn render_frame_rgba(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        frame: &EvaluatedFrame,
    ) -> Result<RgbaImageBuffer, RenderError> {
        self.render_frame_rgba_with_guides(renderer, project_dir, frame, None)
    }

    /// Renders an [`EvaluatedFrame`] offscreen using the canonical headless export target format
    /// (`Bgra8Unorm`, `srgb_blend = true`) with optional toggleable guide overlays, returning
    /// straight RGBA8 pixels.
    ///
    /// Shared by `export_frame_png_with_guides` (`zonda render-frame --t`) and `zondad`'s
    /// `render_frame` visual QA tool so same-process, same-format outputs match pixel-for-pixel.
    pub fn render_frame_rgba_with_guides(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        frame: &EvaluatedFrame,
        guides: Option<&GuideOverlayConfig>,
    ) -> Result<RgbaImageBuffer, RenderError> {
        let params = ViewportDrawParams::full_target(
            frame.output_width,
            frame.output_height,
            wgpu::TextureFormat::Bgra8Unorm,
            true,
        );
        self.render_frame_offscreen_with_guides(renderer, project_dir, frame, &params, guides)
    }

    /// Renders an [`EvaluatedFrame`] offscreen (`Bgra8Unorm`, `srgb_blend = true`), encodes
    /// deterministic PNG bytes (without guide overlays), and atomically writes the file strictly
    /// inside `<project>/exports/`.
    pub fn export_frame_png(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        frame: &EvaluatedFrame,
        output_path: &Path,
    ) -> Result<RgbaImageBuffer, RenderError> {
        self.export_frame_png_with_guides(renderer, project_dir, frame, output_path, None)
    }

    /// Renders an [`EvaluatedFrame`] offscreen (`Bgra8Unorm`, `srgb_blend = true`) with optional
    /// toggleable guide overlays, encodes deterministic PNG bytes, and atomically writes the file
    /// strictly inside `<project>/exports/`.
    pub fn export_frame_png_with_guides(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        frame: &EvaluatedFrame,
        output_path: &Path,
        guides: Option<&GuideOverlayConfig>,
    ) -> Result<RgbaImageBuffer, RenderError> {
        let validated_path = validate_export_target_path(project_dir, output_path)?;
        let parent_dir = validated_path.parent().ok_or_else(|| {
            RenderError::Doc(DocError::PathTraversal {
                path: output_path.to_path_buf(),
            })
        })?;
        let file_name = validated_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                RenderError::Doc(DocError::PathTraversal {
                    path: output_path.to_path_buf(),
                })
            })?;

        let rendered =
            self.render_frame_rgba_with_guides(renderer, project_dir, frame, guides)?;
        let png_bytes = encode_png_bytes(&rendered)?;
        ensure_export_parent_dirs(project_dir, parent_dir)?;
        let _ = write_atomic(parent_dir, file_name, &png_bytes)?;
        Ok(rendered)
    }

    /// Renders every ordered page in `scenes` through the `zonda-render` offscreen pipeline and
    /// writes deterministic PNG, JPG, WebP, or multi-page PDF output(s) strictly inside
    /// `<project>/exports/`.
    ///
    /// All output paths are validated before rendering or creating any directories/files.
    pub fn export_scenes(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        scenes: &[EvaluatedScene],
        format: ExportFormat,
        base_rel_out: &str,
    ) -> Result<ExportReport, RenderError> {
        validate_no_traversal(project_dir)?;
        let canonical_project = std::fs::canonicalize(project_dir).map_err(|source| {
            RenderError::Doc(DocError::Io {
                path: project_dir.to_path_buf(),
                source,
            })
        })?;
        self.export_scenes_inner(
            renderer,
            &canonical_project,
            scenes,
            format,
            base_rel_out,
            ExportTargetRoot::ProjectExports(&canonical_project),
        )
    }

    /// Renders every ordered page in `scenes` through the `zonda-render` offscreen pipeline and
    /// writes deterministic PNG, JPG, WebP, or multi-page PDF output(s) strictly inside an
    /// explicit validated `output_dir`.
    ///
    /// All output paths are validated before rendering or creating any directories/files.
    pub fn export_scenes_to_dir(
        &self,
        renderer: &mut SceneRenderer,
        project_dir: &Path,
        output_dir: &Path,
        scenes: &[EvaluatedScene],
        format: ExportFormat,
        base_rel_out: &str,
    ) -> Result<ExportReport, RenderError> {
        validate_no_traversal(project_dir)?;
        validate_no_traversal(output_dir)?;
        let canonical_project = std::fs::canonicalize(project_dir).map_err(|source| {
            RenderError::Doc(DocError::Io {
                path: project_dir.to_path_buf(),
                source,
            })
        })?;
        self.export_scenes_inner(
            renderer,
            &canonical_project,
            scenes,
            format,
            base_rel_out,
            ExportTargetRoot::ExplicitDir(output_dir),
        )
    }

    fn export_scenes_inner(
        &self,
        renderer: &mut SceneRenderer,
        canonical_project: &Path,
        scenes: &[EvaluatedScene],
        format: ExportFormat,
        base_rel_out: &str,
        target_root: ExportTargetRoot<'_>,
    ) -> Result<ExportReport, RenderError> {
        if format == ExportFormat::Mp4 {
            return Err(RenderError::Doc(DocError::InvalidField {
                field: "export.format",
                reason: "MP4 export requires the timed video export pipeline",
            }));
        }
        if scenes.is_empty() {
            return Err(RenderError::Doc(DocError::InvalidField {
                field: "composition.pages",
                reason: "cannot export 0 pages",
            }));
        }

        let page_count = scenes.len();
        let planned_file_count = if format == ExportFormat::Pdf {
            1
        } else {
            page_count
        };

        // 1. Resolve and validate EVERY target path up front before rendering or creating dirs.
        let mut output_paths: Vec<PathBuf> = Vec::with_capacity(planned_file_count);
        for file_idx in 0..planned_file_count {
            let rel = format_export_page_rel_path(base_rel_out, format, file_idx, page_count)?;
            let resolved = match target_root {
                ExportTargetRoot::ProjectExports(proj) => resolve_project_export_path(proj, &rel)?,
                ExportTargetRoot::ExplicitDir(dir) => resolve_export_path_in_dir(dir, &rel)?,
            };
            output_paths.push(resolved);
        }

        // 2. Render every page through the shared offscreen `SceneRenderer` pipeline.
        let mut rendered_pages: Vec<RgbaImageBuffer> = Vec::with_capacity(page_count);
        for scene in scenes {
            let params = ViewportDrawParams::full_target(
                scene.output_width,
                scene.output_height,
                wgpu::TextureFormat::Bgra8Unorm,
                true,
            );
            let rendered =
                self.render_scene_offscreen(renderer, canonical_project, scene, &params)?;
            rendered_pages.push(rendered);
        }

        // 3. Encode all output payloads in memory before touching the filesystem.
        let payloads: Vec<Vec<u8>> = match format {
            ExportFormat::Png => rendered_pages
                .iter()
                .map(encode_png_bytes)
                .collect::<Result<Vec<_>, _>>()?,
            ExportFormat::Jpg => rendered_pages
                .iter()
                .map(|img| encode_jpg_bytes(img, DEFAULT_JPG_QUALITY))
                .collect::<Result<Vec<_>, _>>()?,
            ExportFormat::Webp => rendered_pages
                .iter()
                .map(encode_webp_bytes)
                .collect::<Result<Vec<_>, _>>()?,
            ExportFormat::Pdf => vec![encode_pdf_bytes(&rendered_pages)?],
            ExportFormat::Mp4 => {
                return Err(RenderError::Doc(DocError::InvalidField {
                    field: "export.format",
                    reason: "MP4 export requires the timed video export pipeline",
                }));
            }
        };

        // 4. Create validated parent directories and write every output atomically.
        for (target_path, bytes) in output_paths.iter().zip(payloads.iter()) {
            let parent_dir = target_path.parent().ok_or_else(|| {
                RenderError::Doc(DocError::PathTraversal {
                    path: target_path.clone(),
                })
            })?;
            let file_name = target_path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| {
                    RenderError::Doc(DocError::PathTraversal {
                        path: target_path.clone(),
                    })
                })?;

            match target_root {
                ExportTargetRoot::ProjectExports(proj) => ensure_export_parent_dirs(proj, parent_dir)?,
                ExportTargetRoot::ExplicitDir(dir) => {
                    ensure_explicit_export_parent_dirs(dir, parent_dir)?;
                }
            }
            let _ = write_atomic(parent_dir, file_name, bytes)?;
        }

        Ok(ExportReport {
            format,
            output_paths,
            rendered_pages,
        })
    }
}

#[derive(Clone, Copy)]
enum ExportTargetRoot<'a> {
    ProjectExports(&'a Path),
    ExplicitDir(&'a Path),
}

async fn request_adapter_with_fallback(instance: &wgpu::Instance) -> Option<wgpu::Adapter> {
    if let Ok(adapter) = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
    {
        return Some(adapter);
    }

    instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: true,
            apply_limit_buckets: false,
        })
        .await
        .ok()
}

/// Accepts either a relative path inside `<project>/exports/` or a path already rooted inside
/// `<project>/exports/`, rejecting traversal and symlink escapes outside `<project>/exports/`.
fn validate_export_target_path(
    project_dir: &Path,
    output_path: &Path,
) -> Result<PathBuf, RenderError> {
    validate_no_traversal(project_dir)?;
    validate_no_traversal(output_path)?;

    let canonical_project = std::fs::canonicalize(project_dir).map_err(|source| {
        RenderError::Doc(DocError::Io {
            path: project_dir.to_path_buf(),
            source,
        })
    })?;

    let rel_str = if output_path.is_absolute() {
        let canonical_exports_root = canonical_project.join(EXPORTS_DIR_NAME);
        let raw_exports_root = project_dir.join(EXPORTS_DIR_NAME);
        let stripped = output_path
            .strip_prefix(&canonical_exports_root)
            .or_else(|_| output_path.strip_prefix(&raw_exports_root))
            .map_err(|_| {
                RenderError::Doc(DocError::PathTraversal {
                    path: output_path.to_path_buf(),
                })
            })?;
        stripped
            .to_str()
            .ok_or_else(|| {
                RenderError::Doc(DocError::PathTraversal {
                    path: output_path.to_path_buf(),
                })
            })?
            .to_string()
    } else {
        output_path
            .to_str()
            .ok_or_else(|| {
                RenderError::Doc(DocError::PathTraversal {
                    path: output_path.to_path_buf(),
                })
            })?
            .to_string()
    };

    let resolved = resolve_project_export_path(&canonical_project, &rel_str)?;
    Ok(resolved)
}

/// Safely creates `<canonical_project>/exports/...` parent directories right before writing,
/// verifying the resulting canonical directory remains strictly inside `<canonical_project>/exports`.
fn ensure_export_parent_dirs(project_dir: &Path, parent_dir: &Path) -> Result<(), RenderError> {
    let canonical_project = std::fs::canonicalize(project_dir).map_err(|source| {
        RenderError::Doc(DocError::Io {
            path: project_dir.to_path_buf(),
            source,
        })
    })?;
    let expected_exports = canonical_project.join(EXPORTS_DIR_NAME);
    if !parent_dir.starts_with(&expected_exports) {
        return Err(RenderError::Doc(DocError::PathTraversal {
            path: parent_dir.to_path_buf(),
        }));
    }
    std::fs::create_dir_all(parent_dir).map_err(|source| {
        RenderError::Doc(DocError::Io {
            path: parent_dir.to_path_buf(),
            source,
        })
    })?;
    let canonical_parent = std::fs::canonicalize(parent_dir).map_err(|source| {
        RenderError::Doc(DocError::Io {
            path: parent_dir.to_path_buf(),
            source,
        })
    })?;
    let canonical_exports = std::fs::canonicalize(&expected_exports).map_err(|source| {
        RenderError::Doc(DocError::Io {
            path: expected_exports,
            source,
        })
    })?;
    if !canonical_exports.starts_with(&canonical_project)
        || !canonical_parent.starts_with(&canonical_exports)
    {
        return Err(RenderError::Doc(DocError::PathTraversal {
            path: parent_dir.to_path_buf(),
        }));
    }
    Ok(())
}

fn ensure_explicit_export_parent_dirs(
    output_dir: &Path,
    parent_dir: &Path,
) -> Result<(), RenderError> {
    validate_no_traversal(output_dir)?;
    std::fs::create_dir_all(output_dir).map_err(|source| {
        RenderError::Doc(DocError::Io {
            path: output_dir.to_path_buf(),
            source,
        })
    })?;
    let canonical_base = std::fs::canonicalize(output_dir).map_err(|source| {
        RenderError::Doc(DocError::Io {
            path: output_dir.to_path_buf(),
            source,
        })
    })?;
    if !parent_dir.starts_with(&canonical_base) {
        return Err(RenderError::Doc(DocError::PathTraversal {
            path: parent_dir.to_path_buf(),
        }));
    }
    std::fs::create_dir_all(parent_dir).map_err(|source| {
        RenderError::Doc(DocError::Io {
            path: parent_dir.to_path_buf(),
            source,
        })
    })?;
    let canonical_parent = std::fs::canonicalize(parent_dir).map_err(|source| {
        RenderError::Doc(DocError::Io {
            path: parent_dir.to_path_buf(),
            source,
        })
    })?;
    if !canonical_parent.starts_with(&canonical_base) {
        return Err(RenderError::Doc(DocError::PathTraversal {
            path: parent_dir.to_path_buf(),
        }));
    }
    Ok(())
}

fn bytes_per_pixel(format: wgpu::TextureFormat) -> Result<u32, RenderError> {
    match format {
        wgpu::TextureFormat::Bgra8Unorm
        | wgpu::TextureFormat::Bgra8UnormSrgb
        | wgpu::TextureFormat::Rgba8Unorm
        | wgpu::TextureFormat::Rgba8UnormSrgb => Ok(4),
        wgpu::TextureFormat::Rgba16Float => Ok(8),
        other => Err(RenderError::UnsupportedTargetFormat { format: other }),
    }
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

fn decode_readback_to_rgba8(
    mapped: &[u8],
    width: u32,
    height: u32,
    padded_row_bytes: usize,
    format: wgpu::TextureFormat,
    srgb_blend: bool,
) -> Result<Vec<u8>, RenderError> {
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or(RenderError::InvalidDimensions { width, height })?;
    let mut out = Vec::with_capacity(pixel_count.saturating_mul(4));

    for row in 0..(height as usize) {
        let row_start = row
            .checked_mul(padded_row_bytes)
            .ok_or(RenderError::InvalidDimensions { width, height })?;
        match format {
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => {
                let row_len = (width as usize).saturating_mul(4);
                let row_bytes = mapped
                    .get(row_start..row_start.saturating_add(row_len))
                    .ok_or(RenderError::BufferMapFailed)?;
                for &[b, g, r, a] in row_bytes.as_chunks::<4>().0 {
                    let (sr, sg, sb) = unpremultiply_u8(r, g, b, a);
                    out.extend_from_slice(&[sr, sg, sb, a]);
                }
            }
            wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => {
                let row_len = (width as usize).saturating_mul(4);
                let row_bytes = mapped
                    .get(row_start..row_start.saturating_add(row_len))
                    .ok_or(RenderError::BufferMapFailed)?;
                for &[r, g, b, a] in row_bytes.as_chunks::<4>().0 {
                    let (sr, sg, sb) = unpremultiply_u8(r, g, b, a);
                    out.extend_from_slice(&[sr, sg, sb, a]);
                }
            }
            wgpu::TextureFormat::Rgba16Float => {
                let row_len = (width as usize).saturating_mul(8);
                let row_bytes = mapped
                    .get(row_start..row_start.saturating_add(row_len))
                    .ok_or(RenderError::BufferMapFailed)?;
                for &[r0, r1, g0, g1, b0, b1, a0, a1] in row_bytes.as_chunks::<8>().0 {
                    let r_bits = u16::from_le_bytes([r0, r1]);
                    let g_bits = u16::from_le_bytes([g0, g1]);
                    let b_bits = u16::from_le_bytes([b0, b1]);
                    let a_bits = u16::from_le_bytes([a0, a1]);

                    let mut r = f16_to_f32(r_bits);
                    let mut g = f16_to_f32(g_bits);
                    let mut b = f16_to_f32(b_bits);
                    let a = f16_to_f32(a_bits).clamp(0.0, 1.0);

                    if a > 1e-6 {
                        r = (r / a).clamp(0.0, 1.0);
                        g = (g / a).clamp(0.0, 1.0);
                        b = (b / a).clamp(0.0, 1.0);
                    } else {
                        r = 0.0;
                        g = 0.0;
                        b = 0.0;
                    }

                    if !srgb_blend {
                        r = linear_to_srgb_channel(r);
                        g = linear_to_srgb_channel(g);
                        b = linear_to_srgb_channel(b);
                    }

                    out.extend_from_slice(&[
                        float_to_u8(r),
                        float_to_u8(g),
                        float_to_u8(b),
                        float_to_u8(a),
                    ]);
                }
            }
            other => return Err(RenderError::UnsupportedTargetFormat { format: other }),
        }
    }

    Ok(out)
}

fn unpremultiply_u8(r: u8, g: u8, b: u8, a: u8) -> (u8, u8, u8) {
    if a == 255 {
        return (r, g, b);
    }
    if a == 0 {
        return (0, 0, 0);
    }
    let af = f32::from(a) / 255.0;
    (
        float_to_u8((f32::from(r) / 255.0 / af).clamp(0.0, 1.0)),
        float_to_u8((f32::from(g) / 255.0 / af).clamp(0.0, 1.0)),
        float_to_u8((f32::from(b) / 255.0 / af).clamp(0.0, 1.0)),
    )
}

fn float_to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

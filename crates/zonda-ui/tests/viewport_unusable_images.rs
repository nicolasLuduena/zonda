//! An image file that cannot be refreshed keeps its last picture on the canvas, and does not stop
//! the other images from being drawn.

use std::fs;
use std::sync::mpsc;

use rune::wgpu;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, EvaluatedFilteredLayer, EvaluatedLayer,
    EvaluatedShaderPass, EvaluatedVisualSource, Layer, LayerKind, Page, ShaderKind, ShaderSource,
    Transform2D, import_image_copy, init_project_in_dir,
};
use zonda_render::{
    OffscreenGpu, RgbaImageBuffer, ViewportDrawParams, encode_jpg_bytes, encode_png_bytes,
};
use zonda_ui::viewport::{ActiveStaticCanvas, ViewportCompositor, evaluate_active_static_canvas};

/// Side of one image. The canvas shows two, side by side.
const SIDE: u32 = 64;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

const PASS_THROUGH_WGSL: &str = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> params: EffectUniforms;

@group(1) @binding(0)
var input_tex: texture_2d<f32>;

@group(1) @binding(1)
var input_sampler: sampler;

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let alpha = texel.a * params.control.y;
    return vec4<f32>(texel.rgb * alpha, alpha);
}
"#;

fn solid(width: u32, height: u32, color: [u8; 4]) -> RgbaImageBuffer {
    let pixels = color.repeat((width * height) as usize);
    RgbaImageBuffer::new(width, height, pixels).expect("solid image")
}

fn png(color: [u8; 4]) -> Vec<u8> {
    encode_png_bytes(&solid(SIDE, SIDE, color)).expect("encode png")
}

/// A canvas with image `a` on the left and image `b` on the right, and what is needed to draw it.
struct Canvas {
    _root: TempDir,
    active: ActiveStaticCanvas,
    gpu: OffscreenGpu,
    compositor: ViewportCompositor,
}

impl Canvas {
    /// `order` lists the images from back to front. Image `a` is red and `b` is blue.
    fn new(order: [&str; 2]) -> Self {
        let root = TempDir::new().expect("tempdir");
        let (dir, mut project) = init_project_in_dir(
            &root.path().join("project"),
            "Unusable Images",
            "2026-12-22T10:00:00Z",
        )
        .expect("init project");
        for (name, color) in [("a", RED), ("b", BLUE)] {
            let source = root.path().join(format!("{name}.png"));
            fs::write(&source, png(color)).expect("write source");
            let media = import_image_copy(&dir, &source, name, None).expect("import");
            fs::rename(dir.join(&media.asset_path), dir.join(asset(name))).expect("name asset");
            let mut media = media;
            media.asset_path = asset(name);
            project.media.insert(media.id.clone(), media);
        }
        let layer = |name: &str| Layer {
            id: format!("layer-{name}"),
            name: name.to_string(),
            visible: true,
            locked: false,
            transform: Transform2D {
                x: if name == "a" { 32.0 } else { 96.0 },
                y: 32.0,
                ..Transform2D::identity()
            },
            opacity: 1.0,
            content: LayerKind::Image {
                media_id: name.to_string(),
            },
        };
        let page = Page {
            id: "page".to_string(),
            name: "Page".to_string(),
            width: SIDE * 2,
            height: SIDE,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: order.map(layer).to_vec(),
        };
        project.compositions.insert(
            "comp".to_string(),
            Composition {
                id: "comp".to_string(),
                name: "Comp".to_string(),
                body: CompositionKind::Static { pages: vec![page] },
            },
        );
        let active = evaluate_active_static_canvas(&dir, &project, 1, None, Some("comp"), None)
            .expect("active canvas");
        Self {
            _root: root,
            active,
            gpu: OffscreenGpu::new().expect("offscreen gpu"),
            compositor: ViewportCompositor::new(),
        }
    }

    /// Puts two filters that change nothing on the backmost image.
    fn filter_backmost(&mut self, source: ShaderSource) {
        let layers = &mut self.active.scene.layers;
        let EvaluatedLayer::Image(image) = layers.remove(0) else {
            unreachable!("the page has only image layers")
        };
        let pass = EvaluatedShaderPass {
            binding_id: "fx".to_string(),
            shader_id: "pass-through".to_string(),
            kind: ShaderKind::Filter,
            source,
            expected_sha256: None,
            uniform_params: [[0.0; 4]; 4],
        };
        let filtered = EvaluatedFilteredLayer {
            source: EvaluatedVisualSource::Image(image),
            filters: vec![pass; 2],
        };
        layers.insert(0, EvaluatedLayer::Filtered(Box::new(filtered)));
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        let path = self.active.project_dir.join(asset(name));
        // By rename, so the file always gets another inode, however coarse its times are.
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, bytes).expect("write image");
        fs::rename(&temporary, &path).expect("replace image");
    }

    fn remove(&self, name: &str) {
        fs::remove_file(self.active.project_dir.join(asset(name))).expect("remove image");
    }

    /// Draws the canvas like the viewport does and returns the colors in the middle of both images.
    fn draw(&mut self) -> [[u8; 4]; 2] {
        let (device, queue) = (self.gpu.device(), self.gpu.queue());
        let extent = wgpu::Extent3d {
            width: SIDE * 2,
            height: SIDE,
            depth_or_array_layers: 1,
        };
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let row_bytes = SIDE * 2 * 4;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row_bytes * SIDE),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            // The viewport shows nothing when this fails.
            let _ = self.compositor.render_scene_into_pass(
                self.gpu.device_key(),
                device,
                queue,
                &mut pass,
                &self.active,
                &ViewportDrawParams::full_target(SIDE * 2, SIDE, FORMAT, true),
            );
        }
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(SIDE),
                },
            },
            extent,
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll device");
        rx.recv().expect("map callback").expect("map readback");
        let data = slice.get_mapped_range().expect("mapped range");
        let pixels = data.as_chunks::<4>().0;
        let middle = (SIDE / 2 * SIDE * 2) as usize;
        [pixels[middle + 32], pixels[middle + 96]]
    }
}

fn asset(name: &str) -> String {
    format!("assets/{name}.png")
}

#[test]
fn an_edited_image_shows_while_the_image_behind_it_is_missing() {
    let mut canvas = Canvas::new(["b", "a"]);
    assert_eq!(canvas.draw(), [RED, BLUE]);
    canvas.remove("b");
    canvas.write("a", &png(GREEN));
    assert_eq!(canvas.draw(), [GREEN, BLUE]);
    canvas.write("b", &png(RED));
    assert_eq!(canvas.draw(), [GREEN, RED]);
}

#[test]
fn an_edited_filtered_image_shows_while_the_image_in_front_is_missing() {
    let mut canvas = Canvas::new(["a", "b"]);
    canvas.filter_backmost(ShaderSource::Inline {
        wgsl: PASS_THROUGH_WGSL.to_string(),
    });
    assert_eq!(canvas.draw(), [RED, BLUE]);
    canvas.remove("b");
    canvas.write("a", &png(GREEN));
    assert_eq!(canvas.draw(), [GREEN, BLUE]);
    assert_eq!(canvas.draw(), [GREEN, BLUE]);
}

#[test]
fn the_canvas_comes_back_when_a_refresh_failed_for_another_reason() {
    let mut canvas = Canvas::new(["a", "b"]);
    let shader = canvas.active.project_dir.join("assets/filter.wgsl");
    fs::write(&shader, PASS_THROUGH_WGSL).expect("write shader");
    canvas.filter_backmost(ShaderSource::AssetFile {
        path: "assets/filter.wgsl".to_string(),
    });
    assert_eq!(canvas.draw(), [RED, BLUE]);

    fs::remove_file(&shader).expect("remove shader");
    canvas.write("a", &png(GREEN));
    canvas.draw();
    fs::write(&shader, PASS_THROUGH_WGSL).expect("write shader");
    assert_eq!(canvas.draw(), [GREEN, BLUE]);
}

#[test]
fn an_image_replaced_by_one_too_wide_for_the_gpu_keeps_its_picture() {
    let mut canvas = Canvas::new(["a", "b"]);
    assert_eq!(canvas.draw(), [RED, BLUE]);
    let limit = canvas.gpu.device().limits().max_texture_dimension_2d;
    let too_wide = solid(limit + 8, 1, GREEN);
    canvas.write("a", &encode_png_bytes(&too_wide).expect("encode png"));
    assert_eq!(canvas.draw(), [RED, BLUE]);
    canvas.write("a", &png(GREEN));
    assert_eq!(canvas.draw(), [GREEN, BLUE]);
}

#[test]
fn a_half_written_jpeg_keeps_the_last_picture() {
    let mut canvas = Canvas::new(["a", "b"]);
    assert_eq!(canvas.draw(), [RED, BLUE]);
    let jpeg = encode_jpg_bytes(&solid(SIDE, SIDE, [255; 4]), 90).expect("encode jpeg");
    canvas.write("a", &jpeg[..jpeg.len() - 20]);
    assert_eq!(canvas.draw(), [RED, BLUE]);
    canvas.write("a", &jpeg);
    assert_eq!(canvas.draw(), [[255; 4], BLUE]);
}

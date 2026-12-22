//! Frozen acceptance tests for Issue #179: the desktop canvas shows an image that was replaced on
//! disk, without an edit that would change the Project revision.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use rune::wgpu;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, EvaluatedFilteredLayer, EvaluatedLayer,
    EvaluatedShaderPass, EvaluatedVisualSource, Layer, LayerKind, Page, ShaderKind, ShaderSource,
    Transform2D, import_image_copy, init_project_in_dir,
};
use zonda_render::{OffscreenGpu, RgbaImageBuffer, ViewportDrawParams, encode_png_bytes};
use zonda_ui::viewport::{ActiveStaticCanvas, ViewportCompositor, evaluate_active_static_canvas};

/// 64 px * 4 bytes meets the copy row alignment.
const SIZE: u32 = 64;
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

fn solid_png(color: [u8; 4]) -> Vec<u8> {
    let pixels = color.repeat((SIZE * SIZE) as usize);
    let image = RgbaImageBuffer::new(SIZE, SIZE, pixels).expect("solid image");
    encode_png_bytes(&image).expect("encode png")
}

/// Replaces the image and dates it later than the current file by more than any file system
/// rounds.
fn replace(path: &Path, color: [u8; 4]) {
    let metadata = fs::metadata(path).expect("image metadata");
    let time = metadata.modified().expect("modified time") + Duration::from_secs(5);
    fs::write(path, solid_png(color)).expect("replace image");
    let file = File::options().write(true).open(path).expect("open image");
    file.set_modified(time).expect("set modified time");
}

/// Opens a canvas filled by a red image and returns it with the path of the image.
fn open_canvas(root: &TempDir, filters: usize) -> (ActiveStaticCanvas, PathBuf) {
    let source = root.path().join("photo.png");
    fs::write(&source, solid_png(RED)).expect("write source");
    let (dir, mut project) = init_project_in_dir(
        &root.path().join("project"),
        "Replaced Image",
        "2026-12-22T10:00:00Z",
    )
    .expect("init project");
    let media = import_image_copy(&dir, &source, "photo", Some("photo.png")).expect("import");
    let asset = dir.join(&media.asset_path);
    project.media.insert(media.id.clone(), media);
    let layer = Layer {
        id: "photo-layer".to_string(),
        name: "Photo".to_string(),
        visible: true,
        locked: false,
        transform: Transform2D {
            x: SIZE as f32 / 2.0,
            y: SIZE as f32 / 2.0,
            ..Transform2D::identity()
        },
        opacity: 1.0,
        content: LayerKind::Image {
            media_id: "photo".to_string(),
        },
    };
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page".to_string(),
                    name: "Page".to_string(),
                    width: SIZE,
                    height: SIZE,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![layer],
                }],
            },
        },
    );
    let mut canvas = evaluate_active_static_canvas(&dir, &project, 1, None, Some("comp"), None)
        .expect("active canvas");
    if filters > 0 {
        let Some(EvaluatedLayer::Image(image)) = canvas.scene.layers.pop() else {
            unreachable!("the page has one image layer")
        };
        let pass = EvaluatedShaderPass {
            binding_id: "fx".to_string(),
            shader_id: "pass-through".to_string(),
            kind: ShaderKind::Filter,
            source: ShaderSource::Inline {
                wgsl: PASS_THROUGH_WGSL.to_string(),
            },
            expected_sha256: None,
            uniform_params: [[0.0; 4]; 4],
        };
        let filtered = EvaluatedFilteredLayer {
            source: EvaluatedVisualSource::Image(image),
            filters: vec![pass; filters],
        };
        let filtered = EvaluatedLayer::Filtered(Box::new(filtered));
        canvas.scene.layers.push(filtered);
    }
    (canvas, asset)
}

/// Draws the canvas like the viewport does and returns its pixels.
fn draw(
    gpu: &OffscreenGpu,
    compositor: &mut ViewportCompositor,
    canvas: &ActiveStaticCanvas,
) -> Vec<[u8; 4]> {
    let extent = wgpu::Extent3d {
        width: SIZE,
        height: SIZE,
        depth_or_array_layers: 1,
    };
    let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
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
    let readback = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(SIZE * SIZE * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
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
        compositor
            .render_scene_into_pass(
                gpu.device_key(),
                gpu.device(),
                gpu.queue(),
                &mut pass,
                canvas,
                &ViewportDrawParams::full_target(SIZE, SIZE, FORMAT, true),
            )
            .expect("render canvas");
    }
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * 4),
                rows_per_image: Some(SIZE),
            },
        },
        extent,
    );
    gpu.queue().submit(Some(encoder.finish()));
    let slice = readback.slice(..);
    let (tx, rx) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    gpu.device()
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll device");
    rx.recv().expect("map callback").expect("map readback");
    let data = slice.get_mapped_range().expect("mapped range");
    data.as_chunks::<4>().0.to_vec()
}

fn assert_canvas_follows_the_file(filters: usize) {
    let root = TempDir::new().expect("tempdir");
    let (canvas, asset) = open_canvas(&root, filters);
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut compositor = ViewportCompositor::new();
    let mut assert_shows = |when: &str, color: [u8; 4]| {
        let pixels = draw(&gpu, &mut compositor, &canvas);
        let wrong = pixels.iter().find(|pixel| **pixel != color);
        assert_eq!(wrong, None, "{when}: expected only {color:?}");
    };
    assert_shows("opened", RED);
    assert_shows("drawn again without a change", RED);
    replace(&asset, GREEN);
    assert_shows("replaced", GREEN);
    replace(&asset, BLUE);
    assert_shows("replaced again", BLUE);
}

#[test]
fn the_canvas_shows_an_image_replaced_on_disk_at_the_same_revision() {
    assert_canvas_follows_the_file(0);
}

#[test]
fn the_canvas_shows_a_filtered_image_replaced_on_disk_at_the_same_revision() {
    assert_canvas_follows_the_file(1);
    assert_canvas_follows_the_file(2);
}

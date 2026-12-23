//! render WIDTH HEIGHT OUT_PREFIX: zonda-render draws the scene of `../../shapes.blood` and writes
//! the raw target texels to OUT_PREFIX-bgra8.bin and OUT_PREFIX-rgba16f.bin.
use std::path::Path;

use zonda_doc::{
    ColorRgba, EvaluatedLayer, EvaluatedScene, EvaluatedShapeLayer, GradientStop, ShapeFill,
    ShapeGeometry, ShapeLayer, ShapeStroke, Transform2D,
};
use zonda_render::{OffscreenGpu, SceneRenderer, ViewportDrawParams};

fn layer(
    geometry: ShapeGeometry,
    fill: ShapeFill,
    stroke: Option<(ColorRgba, f32)>,
    transform: Transform2D,
    opacity: f32,
) -> EvaluatedLayer {
    let stroke = stroke.map(|(color, width)| ShapeStroke { color, width });
    EvaluatedLayer::Shape(EvaluatedShapeLayer {
        layer_id: "s".into(),
        shape: ShapeLayer {
            geometry,
            fill,
            stroke,
        },
        opacity,
        transform,
    })
}

fn place(x: f32, y: f32, scale_x: f32, scale_y: f32, rotation_deg: f32) -> Transform2D {
    Transform2D {
        x,
        y,
        scale_x,
        scale_y,
        rotation_deg,
    }
}

fn scene(output_width: u32, output_height: u32) -> EvaluatedScene {
    let c = ColorRgba::from_u8;
    let rect = |corner_radius| ShapeGeometry::Rect {
        width: 120.0,
        height: 80.0,
        corner_radius,
    };
    let gradient = ShapeFill::LinearGradient {
        angle_deg: 0.0,
        stops: vec![
            GradientStop {
                offset: 0.0,
                color: c(240, 40, 40, 255),
            },
            GradientStop {
                offset: 1.0,
                color: c(40, 80, 240, 255),
            },
        ],
    };
    EvaluatedScene {
        time_ticks: 0,
        composition_id: "c".into(),
        page_id: "p".into(),
        canvas_width: 320,
        canvas_height: 240,
        output_width,
        output_height,
        background: c(16, 20, 28, 255),
        layers: vec![
            layer(
                rect(24.0),
                ShapeFill::Solid(c(230, 80, 60, 255)),
                Some((c(250, 250, 255, 255), 4.0)),
                place(90.0, 70.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            layer(
                rect(8.0),
                gradient,
                None,
                place(240.0, 70.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            layer(
                ShapeGeometry::Ellipse {
                    width: 100.0,
                    height: 80.0,
                },
                ShapeFill::Solid(c(40, 210, 120, 255)),
                Some((c(231, 164, 59, 255), 3.0)),
                place(90.0, 175.0, 1.1, 0.9, 0.0),
                0.85,
            ),
            layer(
                ShapeGeometry::Line { x2: 110.0, y2: 0.0 },
                ShapeFill::None,
                Some((c(255, 225, 80, 255), 6.0)),
                place(240.0, 175.0, 1.0, 1.0, 20.0),
                1.0,
            ),
        ],
    }
}

fn texels(gpu: &OffscreenGpu, scene: &EvaluatedScene, format: wgpu::TextureFormat) -> Vec<u8> {
    let (device, queue) = (gpu.device(), gpu.queue());
    let (width, height) = (scene.output_width, scene.output_height);
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), device);
    renderer.begin_frame();
    renderer
        .prepare_scene_from_project(device, queue, Path::new("/nonexistent"), scene)
        .expect("prepare");
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let line = width * format.block_copy_size(None).expect("a color format");
    let row = line.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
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
        let params = ViewportDrawParams::full_target(width, height, format, true);
        renderer
            .render_into_pass(device, queue, &mut pass, scene, &params)
            .expect("render");
    }
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(height),
            },
        },
        size,
    );
    queue.submit(Some(encoder.finish()));
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let mapped = buffer.slice(..).get_mapped_range().expect("mapped");
    mapped
        .chunks(row as usize)
        .flat_map(|l| &l[..line as usize])
        .copied()
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, width, height, prefix] = &args[..] else {
        eprintln!("usage: render WIDTH HEIGHT OUT_PREFIX");
        std::process::exit(2);
    };
    let scene = scene(
        width.parse().expect("width"),
        height.parse().expect("height"),
    );
    let gpu = OffscreenGpu::new().expect("a GPU");
    for (format, name) in [
        (wgpu::TextureFormat::Bgra8Unorm, "bgra8"),
        (wgpu::TextureFormat::Rgba16Float, "rgba16f"),
    ] {
        std::fs::write(format!("{prefix}-{name}.bin"), texels(&gpu, &scene, format))
            .expect("write");
    }
}

//! The desktop canvas draws and measures text with the Project's own fonts.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use rune::wgpu;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Layer, LayerKind, MediaKind, MediaStorage, Page,
    Project, SmartMedia, TextAlignment, TextStyle, Transform2D, init_project_in_dir, sha256_bytes,
};
use zonda_render::{OffscreenGpu, ViewportDrawParams};
use zonda_ui::canvas_transform::layer_natural_size;
use zonda_ui::viewport::{ActiveStaticCanvas, ViewportCompositor, evaluate_active_static_canvas};

const SIZE: u32 = 256;

fn add_font(dir: &Path, project: &mut Project) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/fonts/zonda-fixture-block.ttf");
    let bytes = fs::read(source).expect("read font fixture");
    fs::create_dir_all(dir.join("assets")).expect("assets dir");
    fs::write(dir.join("assets/block.ttf"), &bytes).expect("write font asset");
    project.media.insert(
        "font".to_string(),
        SmartMedia {
            id: "font".to_string(),
            kind: MediaKind::Font,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/block.ttf".to_string(),
            width: 0,
            height: 0,
            size_bytes: bytes.len() as u64,
            sha256: sha256_bytes(&bytes),
            duration: None,
        },
    );
}

fn text_layer() -> Layer {
    Layer {
        id: "title".to_string(),
        name: "Title".to_string(),
        visible: true,
        locked: false,
        transform: Transform2D {
            x: SIZE as f32 / 2.0,
            y: SIZE as f32 / 2.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        opacity: 1.0,
        content: LayerKind::Text {
            text: "ii".to_string(),
            language: "en".to_string(),
            style: TextStyle {
                font_family: "Zonda Fixture Block".to_string(),
                font_size: 100.0,
                font_weight: 400,
                color: ColorRgba::from_u8(255, 255, 255, 255),
                alignment: TextAlignment::Left,
                max_width: None,
            },
        },
    }
}

fn project_with_text(dir: &Path) -> (PathBuf, Project) {
    let (dir, mut project) =
        init_project_in_dir(dir, "Fonts", "2026-12-21T10:00:00Z").expect("init project");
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
                    layers: vec![text_layer()],
                }],
            },
        },
    );
    (dir, project)
}

/// Draws the canvas like the viewport does and returns how many pixels are lit.
fn lit_pixels(
    gpu: &OffscreenGpu,
    compositor: &mut ViewportCompositor,
    canvas: &ActiveStaticCanvas,
) -> usize {
    let extent = wgpu::Extent3d {
        width: SIZE,
        height: SIZE,
        depth_or_array_layers: 1,
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    // 256 px * 4 bytes already meets the copy row alignment.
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
                &ViewportDrawParams::full_target(SIZE, SIZE, format, true),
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
    let (pixels, _) = data.as_chunks::<4>();
    pixels.iter().filter(|pixel| pixel[0] > 127).count()
}

fn canvas(dir: &Path, project: &Project, revision: u64) -> ActiveStaticCanvas {
    evaluate_active_static_canvas(dir, project, revision, None, Some("comp"), None)
        .expect("active canvas")
}

#[test]
fn the_canvas_draws_and_measures_text_in_an_imported_font() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = project_with_text(&tmp.path().join("fonts"));
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut compositor = ViewportCompositor::new();

    let fallback = lit_pixels(&gpu, &mut compositor, &canvas(&dir, &project, 1));

    add_font(&dir, &mut project);
    let with_font = canvas(&dir, &project, 2);
    let blocks = lit_pixels(&gpu, &mut compositor, &with_font);
    // Every fixture glyph is a solid block 1 em wide and 0.7 em tall.
    assert!(
        blocks.abs_diff(2 * 100 * 70) < 400,
        "expected two solid blocks, got {blocks} lit pixels ({fallback} in the fallback face)"
    );
    let [width, _] = layer_natural_size(&project, &text_layer()).expect("natural size");
    assert!(
        (width - 200.0).abs() <= 1.0,
        "selection bounds must match the drawn text, got {width}px"
    );

    // Another Project without the font, drawn by the same compositor, must not inherit it.
    let (other_dir, other) = project_with_text(&tmp.path().join("other"));
    assert_eq!(
        lit_pixels(&gpu, &mut compositor, &canvas(&other_dir, &other, 1)),
        fallback
    );
    assert_eq!(lit_pixels(&gpu, &mut compositor, &with_font), blocks);
}

//! The desktop canvas draws and measures text with the Project's own fonts.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use rune::wgpu::{self, RenderPass};
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, EvaluatedLayer, EvaluatedTextLayer, Layer, LayerKind,
    MediaKind, MediaStorage, Page, Project, SmartMedia, TextAlignment, TextStyle, Timeline,
    Transform2D, init_project_in_dir, sha256_bytes,
};
use zonda_render::{OffscreenGpu, RenderError, ViewportDrawParams};
use zonda_time::{FrameRate, Ticks};
use zonda_ui::canvas_transform::layer_natural_size;
use zonda_ui::playback::{VideoPlaybackController, WakeupSlot};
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

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Draws the static canvas like the viewport does and returns how many pixels are lit.
fn lit_pixels(
    gpu: &OffscreenGpu,
    compositor: &mut ViewportCompositor,
    canvas: &ActiveStaticCanvas,
) -> usize {
    lit_pixels_of(gpu, |pass| {
        compositor.render_scene_into_pass(
            gpu.device_key(),
            gpu.device(),
            gpu.queue(),
            pass,
            canvas,
            &ViewportDrawParams::full_target(SIZE, SIZE, FORMAT, true),
        )
    })
}

/// Draws into a black target and returns how many pixels are lit.
fn lit_pixels_of(
    gpu: &OffscreenGpu,
    draw: impl FnOnce(&mut RenderPass<'_>) -> Result<(), RenderError>,
) -> usize {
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
        draw(&mut pass).expect("render canvas");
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

#[test]
fn selection_bounds_follow_the_canvas_when_only_another_project_has_the_font() {
    let tmp = TempDir::new().expect("tempdir");
    let open = |name: &str| {
        let (dir, mut project) = project_with_text(&tmp.path().join(name));
        add_font(&dir, &mut project);
        // Media ids differ between Projects that import the same file.
        let mut media = project.media.remove("font").expect("font");
        media.id = name.to_string();
        project.media.insert(media.id.clone(), media);
        (dir, project)
    };
    let (complete_dir, complete) = open("complete");
    let (broken_dir, broken) = open("broken");
    fs::remove_file(broken_dir.join("assets/block.ttf")).expect("remove font");
    let _ = canvas(&complete_dir, &complete, 1);
    let _ = canvas(&broken_dir, &broken, 1);

    let width = |project| layer_natural_size(project, &text_layer()).expect("natural size")[0];
    assert!((width(&complete) - 200.0).abs() <= 1.0);
    let (_, plain) = project_with_text(&tmp.path().join("plain"));
    let fallback = width(&plain);
    assert_eq!(width(&broken), fallback, "the canvas draws the fallback face");
}

#[test]
fn the_timed_canvas_draws_text_in_a_font_imported_while_it_is_open() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) =
        init_project_in_dir(&tmp.path().join("timed"), "Timed", "2026-12-21T10:00:00Z")
            .expect("init project");
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Comp".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: SIZE,
                    height: SIZE,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(1).expect("1s"),
                    tracks: Vec::new(),
                },
            },
        },
    );
    let mut playback = VideoPlaybackController::open_for_project(
        &dir,
        &project,
        1,
        None,
        Some("comp"),
        Ticks::ZERO,
        false,
        WakeupSlot::new(),
        true,
    )
    .expect("open timed composition");

    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut compositor = ViewportCompositor::new();
    let mut lit = |playback: &VideoPlaybackController| {
        let mut snapshot = playback.viewport_snapshot();
        let layer = text_layer();
        let LayerKind::Text {
            text,
            language,
            style,
        } = layer.content
        else {
            unreachable!("text_layer makes a text layer")
        };
        snapshot
            .frame
            .layers
            .push(EvaluatedLayer::Text(EvaluatedTextLayer {
                layer_id: layer.id,
                text,
                language,
                style,
                transform: layer.transform,
                opacity: layer.opacity,
            }));
        lit_pixels_of(&gpu, |pass| {
            compositor
                .render_video_into_pass(
                    gpu.device_key(),
                    gpu.device(),
                    gpu.queue(),
                    pass,
                    &snapshot,
                    &ViewportDrawParams::full_target(SIZE, SIZE, FORMAT, true),
                )
                .map(drop)
        })
    };
    let blocks = 2 * 100 * 70;
    let fallback = lit(&playback);
    assert!(
        fallback > 0 && fallback < blocks / 2,
        "{fallback} lit pixels"
    );

    add_font(&dir, &mut project);
    assert!(playback.sync_project(&dir, &project, 2));
    let with_font = lit(&playback);
    assert!(
        with_font.abs_diff(blocks) < 400,
        "expected two solid blocks, got {with_font} lit pixels"
    );
}

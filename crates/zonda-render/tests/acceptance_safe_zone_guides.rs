use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{ColorRgba, EvaluatedFrame, EvaluatedScene, init_project_in_dir};
use zonda_render::{
    GuideOverlayConfig, OffscreenGpu, SceneRenderer, ViewportDrawParams, compare_rgba_images,
    decode_png_bytes, encode_png_bytes,
};

fn solid_9_16_scene(width: u32, height: u32) -> EvaluatedScene {
    EvaluatedScene {
        time_ticks: 0,
        composition_id: "comp_social".to_string(),
        page_id: "page_1".to_string(),
        canvas_width: width,
        canvas_height: height,
        output_width: width,
        output_height: height,
        background: ColorRgba::from_u8(24, 28, 36, 255),
        layers: Vec::new(),
    }
}

fn pixel_at(img: &zonda_render::RgbaImageBuffer, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y as usize) * (img.width as usize) + (x as usize)) * 4;
    [
        img.pixels[idx],
        img.pixels[idx + 1],
        img.pixels[idx + 2],
        img.pixels[idx + 3],
    ]
}

#[test]
fn safe_zone_guides_are_off_by_default_and_draw_action_and_title_rectangles_when_enabled() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("proj"), "Safe Zone Demo", "2026-12-15T00:00:00Z")
            .expect("init project");

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    // Proportional 9:16 canvas (180x320) keeps software Vulkan tests fast while exact on 5% / 10% pixels:
    // action-safe 90%: x in [9, 171), y in [16, 304)
    // title-safe 80%:  x in [18, 162), y in [32, 288)
    let scene = solid_9_16_scene(180, 320);
    let params = ViewportDrawParams::full_target(
        scene.output_width,
        scene.output_height,
        wgpu::TextureFormat::Bgra8Unorm,
        true,
    );

    let baseline = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &params)
        .expect("render baseline");
    let disabled = gpu
        .render_scene_offscreen_with_guides(
            &mut renderer,
            &project_dir,
            &scene,
            &params,
            Some(&GuideOverlayConfig::disabled()),
        )
        .expect("render guides disabled");

    // Disabled guides must be bit-for-bit identical to default render.
    let disabled_cmp = compare_rgba_images(&baseline, &disabled).expect("compare disabled");
    assert_eq!(
        disabled_cmp.max_channel_delta, 0,
        "disabled guides must match baseline exactly"
    );

    let guides = GuideOverlayConfig::safe_zones(
        [0.05, 0.05, 0.90, 0.90],
        [0.10, 0.10, 0.80, 0.80],
    );
    let with_guides = gpu
        .render_scene_offscreen_with_guides(
            &mut renderer,
            &project_dir,
            &scene,
            &params,
            Some(&guides),
        )
        .expect("render with safe-zone guides");

    // Rendered PNG bytes with guides on MUST differ from guides off.
    let baseline_png = encode_png_bytes(&baseline).expect("encode baseline png");
    let guides_png = encode_png_bytes(&with_guides).expect("encode guides png");
    assert_ne!(
        baseline_png, guides_png,
        "safe-zone guides PNG must differ from guides-off PNG"
    );

    // Outer corner (0, 0) and canvas center (90, 160) must remain the unmodified background color.
    let bg_px = pixel_at(&baseline, 90, 160);
    assert_eq!(pixel_at(&with_guides, 0, 0), bg_px);
    assert_eq!(pixel_at(&with_guides, 90, 160), bg_px);

    // 90% action-safe boundary at (x=9, y=160) and (x=90, y=16) must visibly differ from background.
    let action_left = pixel_at(&with_guides, 9, 160);
    let action_top = pixel_at(&with_guides, 90, 16);
    assert_ne!(
        action_left, bg_px,
        "action-safe left edge pixel must be drawn"
    );
    assert_ne!(action_top, bg_px, "action-safe top edge pixel must be drawn");

    // 80% title-safe boundary at (x=18, y=160) and (x=90, y=32) must visibly differ from background
    // and use a distinct color from action-safe so editors can distinguish the two zones.
    let title_left = pixel_at(&with_guides, 18, 160);
    let title_top = pixel_at(&with_guides, 90, 32);
    assert_ne!(
        title_left, bg_px,
        "title-safe left edge pixel must be drawn"
    );
    assert_ne!(title_top, bg_px, "title-safe top edge pixel must be drawn");
    assert_ne!(
        action_left, title_left,
        "action-safe and title-safe guide overlays must be visually distinct"
    );

    // Default export_scene_png omits guides; export_scene_png_with_guides persists guides to PNG.
    let _ = gpu
        .export_scene_png(
            &mut renderer,
            &project_dir,
            &scene,
            Path::new("clean.png"),
        )
        .expect("export clean png");
    let _ = gpu
        .export_scene_png_with_guides(
            &mut renderer,
            &project_dir,
            &scene,
            Path::new("qa_guides.png"),
            Some(&guides),
        )
        .expect("export guides png");

    let clean_disk = decode_png_bytes(
        &std::fs::read(project_dir.join("exports").join("clean.png")).expect("read clean.png"),
    )
    .expect("decode clean.png");
    let guides_disk = decode_png_bytes(
        &std::fs::read(project_dir.join("exports").join("qa_guides.png"))
            .expect("read qa_guides.png"),
    )
    .expect("decode qa_guides.png");

    assert_eq!(
        compare_rgba_images(&baseline, &clean_disk)
            .expect("compare clean disk")
            .max_channel_delta,
        0,
        "default export_scene_png must omit safe-zone guides"
    );
    assert_eq!(
        compare_rgba_images(&with_guides, &guides_disk)
            .expect("compare guides disk")
            .max_channel_delta,
        0,
        "export_scene_png_with_guides must match offscreen render with guides"
    );

    // Also verify EvaluatedFrame path (used for timed Compositions).
    let frame = EvaluatedFrame::from(&scene);
    let frame_with_guides = gpu
        .render_frame_offscreen_with_guides(
            &mut renderer,
            &project_dir,
            &frame,
            &params,
            Some(&guides),
        )
        .expect("render frame with guides");
    assert_eq!(
        compare_rgba_images(&with_guides, &frame_with_guides)
            .expect("compare frame vs scene with guides")
            .max_channel_delta,
        0
    );
}

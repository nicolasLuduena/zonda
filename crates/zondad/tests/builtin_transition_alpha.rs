//! The built-in transitions must not darken a layer that fades in from, or out to, nothing.

use std::fs;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, EvaluatedFrame, EvaluatedImageLayer, EvaluatedLayer, EvaluatedShaderPass,
    EvaluatedTransitionInput, EvaluatedTransitionLayer, EvaluatedVisualSource, ShaderKind,
    ShaderSource, Transform2D,
};
use zonda_plugin::{BUILTIN_CROSSFADE_WGSL, BUILTIN_WIPE_HORIZONTAL_WGSL};
use zonda_render::{OffscreenGpu, RgbaImageBuffer, SceneRenderer, encode_png_bytes};
use zonda_time::Ticks;

const SIZE: u32 = 64;

fn image(name: &str) -> EvaluatedTransitionInput {
    EvaluatedTransitionInput {
        source: EvaluatedVisualSource::Image(EvaluatedImageLayer {
            layer_id: name.to_string(),
            media_id: name.to_string(),
            asset_path: format!("assets/{name}.png"),
            source_width: SIZE,
            source_height: SIZE,
            transform: Transform2D {
                x: 32.0,
                y: 32.0,
                ..Transform2D::identity()
            },
            opacity: 1.0,
        }),
        filters: Vec::new(),
    }
}

/// Renders a transition at its midpoint over a white page and returns the red channel of each pixel.
fn midpoint(wgsl: &str, softness: f32, from: &str, to: &str) -> Vec<u8> {
    let project = TempDir::new().expect("tempdir");
    fs::create_dir(project.path().join("assets")).expect("assets dir");
    for (name, color) in [
        ("white", [255, 255, 255, 255]),
        ("black", [0, 0, 0, 255]),
        ("clear", [0, 0, 0, 0]),
    ] {
        let png = encode_png_bytes(&RgbaImageBuffer {
            width: SIZE,
            height: SIZE,
            pixels: color.repeat((SIZE * SIZE) as usize),
        })
        .expect("encode png");
        fs::write(project.path().join(format!("assets/{name}.png")), png).expect("write png");
    }

    let mut uniform_params = [[0.0; 4]; 4];
    uniform_params[0][0] = softness;
    let frame = EvaluatedFrame {
        composition_id: "comp".to_string(),
        page_id: None,
        time: Ticks::ZERO,
        canvas_width: SIZE,
        canvas_height: SIZE,
        output_width: SIZE,
        output_height: SIZE,
        background: ColorRgba::from_u8(255, 255, 255, 255),
        layers: vec![EvaluatedLayer::Transition(Box::new(
            EvaluatedTransitionLayer {
                transition_id: "transition".to_string(),
                shader: EvaluatedShaderPass {
                    binding_id: "binding".to_string(),
                    shader_id: "shader".to_string(),
                    kind: ShaderKind::Transition,
                    source: ShaderSource::Inline {
                        wgsl: wgsl.to_string(),
                    },
                    expected_sha256: None,
                    uniform_params,
                },
                overlap_start: Ticks::ZERO,
                overlap_duration: Ticks::new(1_000),
                elapsed_ticks: Ticks::new(500),
                progress_bps: 5_000,
                progress: 0.5,
                from: image(from),
                to: image(to),
            },
        ))],
    };
    let gpu = OffscreenGpu::new().expect("gpu");
    let rendered = gpu
        .render_frame_rgba(&mut SceneRenderer::new(), project.path(), &frame)
        .expect("render");
    let (pixels, _) = rendered.pixels.as_chunks::<4>();
    pixels.iter().map(|px| px[0]).collect()
}

#[test]
fn fading_a_white_image_in_or_out_over_a_white_page_stays_white() {
    for (name, wgsl, softness) in [
        ("crossfade", BUILTIN_CROSSFADE_WGSL, 0.0),
        ("soft wipe", BUILTIN_WIPE_HORIZONTAL_WGSL, 0.5),
    ] {
        for (from, to) in [("clear", "white"), ("white", "clear")] {
            let darkest = midpoint(wgsl, softness, from, to).into_iter().min();
            assert!(darkest >= Some(253), "{name} {from} to {to}: {darkest:?}");
        }
    }
}

#[test]
fn crossfading_two_opaque_images_still_mixes_them_evenly() {
    let pixels = midpoint(BUILTIN_CROSSFADE_WGSL, 0.0, "white", "black");
    assert!(pixels.iter().all(|red| red.abs_diff(128) <= 1), "{pixels:?}");
}

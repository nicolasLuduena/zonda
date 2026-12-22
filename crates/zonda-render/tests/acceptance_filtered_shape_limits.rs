//! Frozen acceptance tests for Issue #179: a filtered Shape that does not fit in one GPU texture
//! is refused with its real size instead of being drawn squeezed.
//!
//! The shapes are long and only a few pixels thick, to keep the GPU memory small.

use std::path::Path;

use zonda_doc::{
    ColorRgba, EvaluatedFilteredLayer, EvaluatedFrame, EvaluatedLayer, EvaluatedShaderPass,
    EvaluatedShapeLayer, EvaluatedVisualSource, MAX_CANVAS_DIMENSION, ShaderKind, ShaderSource,
    ShapeFill, ShapeGeometry, ShapeLayer, ShapeStroke, Transform2D,
};
use zonda_render::{OffscreenGpu, RenderError, RgbaImageBuffer, SceneRenderer};
use zonda_time::Ticks;

const SIZE: u32 = 64;
const STROKE: f32 = 4.0;
/// Room for the antialiasing margin that the renderer may add around the drawn shape.
const AA_MARGIN: u32 = 8;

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

fn stroked(geometry: ShapeGeometry) -> ShapeLayer {
    ShapeLayer {
        geometry,
        fill: ShapeFill::Solid(ColorRgba::from_u8(255, 0, 0, 255)),
        stroke: Some(ShapeStroke {
            color: ColorRgba::from_u8(0, 0, 255, 255),
            width: STROKE,
        }),
    }
}

fn rect(width: f32, height: f32) -> ShapeGeometry {
    ShapeGeometry::Rect {
        width,
        height,
        corner_radius: 0.0,
    }
}

fn render_filtered(
    gpu: &OffscreenGpu,
    renderer: &mut SceneRenderer,
    shape: ShapeLayer,
) -> Result<RgbaImageBuffer, RenderError> {
    let center = SIZE as f32 / 2.0;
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
    let layer = EvaluatedFilteredLayer {
        source: EvaluatedVisualSource::Shape(EvaluatedShapeLayer {
            layer_id: "ribbon".to_string(),
            shape,
            transform: Transform2D {
                x: center,
                y: center,
                ..Transform2D::identity()
            },
            opacity: 1.0,
        }),
        filters: vec![pass],
    };
    let frame = EvaluatedFrame {
        time: Ticks::ZERO,
        composition_id: "comp".to_string(),
        page_id: None,
        canvas_width: SIZE,
        canvas_height: SIZE,
        output_width: SIZE,
        output_height: SIZE,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![EvaluatedLayer::Filtered(Box::new(layer))],
    };
    // No layer reads a Project file.
    gpu.render_frame_rgba(renderer, Path::new("."), &frame)
}

fn texture_limit(gpu: &OffscreenGpu) -> u32 {
    let device_limit = gpu.device().limits().max_texture_dimension_2d;
    device_limit.min(MAX_CANVAS_DIMENSION)
}

#[test]
fn an_oversized_filtered_shape_is_refused_with_its_real_size() {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let limit = texture_limit(&gpu);
    let long = limit as f32;
    let stroke = STROKE as u32;
    let cases = [
        // Only the stroke pushes these past the limit.
        ("wide rect", rect(long, 2.0), [limit + stroke, 2 + stroke]),
        ("tall rect", rect(2.0, long), [2 + stroke, limit + stroke]),
        (
            "wide ellipse",
            ShapeGeometry::Ellipse {
                width: long,
                height: 2.0,
            },
            [limit + stroke, 2 + stroke],
        ),
        (
            "wide line",
            ShapeGeometry::Line { x2: -long, y2: 0.0 },
            [limit + stroke, stroke],
        ),
    ];
    for (name, geometry, [min_width, min_height]) in cases {
        let result = render_filtered(&gpu, &mut renderer, stroked(geometry));
        let Err(RenderError::InvalidDimensions { width, height }) = result else {
            let outcome = result.map(|_| "an image");
            panic!("{name}: expected InvalidDimensions, got {outcome:?}");
        };
        assert!(
            (min_width..=min_width + AA_MARGIN).contains(&width)
                && (min_height..=min_height + AA_MARGIN).contains(&height),
            "{name}: expected the real size {min_width}x{min_height}, got {width}x{height}"
        );
    }

    // The refused shapes leave the renderer usable.
    let small = render_filtered(&gpu, &mut renderer, stroked(rect(30.0, 30.0)));
    let small = small.expect("a small shape renders after an oversized one");
    assert_eq!(pixel(&small, SIZE / 2, SIZE / 2), [255, 0, 0, 255]);
}

#[test]
fn a_filtered_shape_within_the_limit_is_drawn_at_its_real_size() {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let long = (texture_limit(&gpu) - STROKE as u32 - 2 * AA_MARGIN) as f32;

    let wide = render_filtered(&gpu, &mut renderer, stroked(rect(long, 12.0)));
    let wide = wide.expect("wide shape within the limit");
    let tall = render_filtered(&gpu, &mut renderer, stroked(rect(12.0, long)));
    let tall = tall.expect("tall shape within the limit");

    let center = SIZE / 2;
    for along in [0, center, SIZE - 1] {
        // Fill up to 4 px from the center, stroke from 4 px to 8 px, page after that.
        for (across, color) in [
            (center, [255, 0, 0, 255]),
            (center + 6, [0, 0, 255, 255]),
            (center + 10, [0, 0, 0, 255]),
        ] {
            assert_eq!(
                pixel(&wide, along, across),
                color,
                "wide at {along},{across}"
            );
            assert_eq!(
                pixel(&tall, across, along),
                color,
                "tall at {across},{along}"
            );
        }
    }
}

fn pixel(image: &RgbaImageBuffer, x: u32, y: u32) -> [u8; 4] {
    image.pixels.as_chunks::<4>().0[(y * image.width + x) as usize]
}

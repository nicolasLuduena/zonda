//! A filter that changes nothing leaves translucent mid-tone edges as they were, also when a layer
//! has many of them.

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, EvaluatedFilteredLayer, EvaluatedFrame, EvaluatedLayer, EvaluatedShaderPass,
    EvaluatedShapeLayer, EvaluatedVisualSource, ShaderKind, ShaderSource, ShapeFill, ShapeGeometry,
    ShapeLayer, Transform2D,
};
use zonda_render::{OffscreenGpu, SceneRenderer};
use zonda_time::Ticks;

const SIZE: u32 = 400;
const MID_TONE: [u8; 4] = [0x66, 0x6B, 0x73, 255];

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

fn color(rgba: [u8; 4]) -> ColorRgba {
    let [r, g, b, a] = rgba;
    ColorRgba::from_u8(r, g, b, a)
}

fn mid_tone_ellipse() -> EvaluatedShapeLayer {
    EvaluatedShapeLayer {
        layer_id: "ellipse".to_string(),
        shape: ShapeLayer {
            geometry: ShapeGeometry::Ellipse {
                width: 200.0,
                height: 140.0,
            },
            fill: ShapeFill::Solid(color(MID_TONE)),
            stroke: None,
        },
        transform: Transform2D {
            x: SIZE as f32 / 2.0,
            y: SIZE as f32 / 2.0,
            scale_x: 1.6,
            scale_y: 1.6,
            rotation_deg: 0.0,
        },
        opacity: 1.0,
    }
}

fn filtered(filters: usize) -> EvaluatedLayer {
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
    EvaluatedLayer::Filtered(Box::new(EvaluatedFilteredLayer {
        source: EvaluatedVisualSource::Shape(mid_tone_ellipse()),
        filters: vec![pass; filters],
    }))
}

fn render(layer: EvaluatedLayer) -> Vec<[u8; 4]> {
    let frame = EvaluatedFrame {
        time: Ticks::ZERO,
        composition_id: "comp".to_string(),
        page_id: None,
        canvas_width: SIZE,
        canvas_height: SIZE,
        output_width: SIZE,
        output_height: SIZE,
        // The same color as the ellipse: whatever its edge looks like, no pixel may stand out.
        background: color(MID_TONE),
        layers: vec![layer],
    };
    let project = TempDir::new().expect("project dir");
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let image = gpu
        .render_frame_rgba(&mut SceneRenderer::new(), project.path(), &frame)
        .expect("render frame");
    image.pixels.as_chunks::<4>().0.to_vec()
}

#[test]
fn filters_that_change_nothing_add_no_specks_to_a_mid_tone_edge() {
    for filters in [1, 2, 8] {
        let pixels = render(filtered(filters));
        let worst = pixels
            .iter()
            .flat_map(|pixel| pixel.iter().zip(MID_TONE))
            .map(|(is, expected)| is.abs_diff(expected))
            .max();
        assert!(worst <= Some(1), "{filters} filters: off by {worst:?}");
    }
}

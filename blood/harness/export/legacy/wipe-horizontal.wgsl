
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
var from_tex: texture_2d<f32>;

@group(1) @binding(1)
var to_tex: texture_2d<f32>;

@group(1) @binding(2)
var input_sampler: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_transition(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let progress = clamp(params.control.x, 0.0, 1.0);
    let softness = clamp(params.p0.x, 0.0, 0.5);
    let from_px = textureSample(from_tex, input_sampler, uv);
    let to_px = textureSample(to_tex, input_sampler, uv);

    var mask: f32;
    if progress <= 0.0 {
        mask = 0.0;
    } else if progress >= 1.0 {
        mask = 1.0;
    } else if softness <= 0.0001 {
        mask = select(0.0, 1.0, uv.x <= progress);
    } else {
        mask = 1.0 - smoothstep(progress - softness, progress + softness, uv.x);
    }

    let rgb_srgb = clamp(mix(from_px.rgb, to_px.rgb, mask), vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(mix(from_px.a, to_px.a, mask) * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}

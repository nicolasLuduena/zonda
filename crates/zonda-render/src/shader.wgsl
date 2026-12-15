struct LayerUniforms {
    // Four quad corners in clip/NDC space plus UV: [ndc_x, ndc_y, u, v]
    // Order: 0 = top-left, 1 = top-right, 2 = bottom-left, 3 = bottom-right.
    corners: array<vec4<f32>, 4>,
    // Straight sRGB RGBA tint (page background for bg quad, white for image layers).
    tint: vec4<f32>,
    // x = effective opacity [0..1], y = srgb_blend flag (> 0.5 => premultiplied sRGB, else linear).
    flags: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> u: LayerUniforms;

@group(1) @binding(0)
var layer_tex: texture_2d<f32>;

@group(1) @binding(1)
var layer_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var corner: vec4<f32>;
    switch vid {
        case 0u: { corner = u.corners[0]; }
        case 1u: { corner = u.corners[1]; }
        case 2u: { corner = u.corners[2]; }
        case 3u: { corner = u.corners[2]; }
        case 4u: { corner = u.corners[1]; }
        default: { corner = u.corners[3]; }
    }

    var out: VsOut;
    out.pos = vec4<f32>(corner.xy, 0.0, 1.0);
    out.uv = corner.zw;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(layer_tex, layer_sampler, in.uv);
    let rgb_srgb = clamp(texel.rgb * u.tint.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(texel.a * u.tint.a * u.flags.x, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, u.flags.y > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}

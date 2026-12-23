struct LayerUniforms {
    // Four quad corners in clip/NDC space plus UV: [ndc_x, ndc_y, u, v]
    // Order: 0 = top-left, 1 = top-right, 2 = bottom-left, 3 = bottom-right.
    corners: array<vec4<f32>, 4>,
    // Straight sRGB RGBA tint (white for unmodified video).
    tint: vec4<f32>,
    // x = effective opacity [0..1],
    // y = srgb_blend (> 0.5 => premultiplied sRGB, else linear),
    // z = color_space (> 0.5 => BT.601, else BT.709),
    // w = color_range (> 0.5 => Full [0..1], else Limited TV [16..235]/[16..240]).
    flags: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> u: LayerUniforms;

@group(1) @binding(0)
var y_tex: texture_2d<f32>;

@group(1) @binding(1)
var u_tex: texture_2d<f32>;

@group(1) @binding(2)
var v_tex: texture_2d<f32>;

@group(1) @binding(3)
var yuv_sampler: sampler;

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
    let y_raw = textureSample(y_tex, yuv_sampler, in.uv).r;
    let u_raw = textureSample(u_tex, yuv_sampler, in.uv).r;
    let v_raw = textureSample(v_tex, yuv_sampler, in.uv).r;

    let is_full = u.flags.w > 0.5;
    let y = select((y_raw - 16.0 / 255.0) * (255.0 / 219.0), y_raw, is_full);
    let cb = select((u_raw - 128.0 / 255.0) * (255.0 / 224.0), u_raw - 128.0 / 255.0, is_full);
    let cr = select((v_raw - 128.0 / 255.0) * (255.0 / 224.0), v_raw - 128.0 / 255.0, is_full);

    // ITU-R BT.709 (Kr = 0.2126, Kb = 0.0722, Kg = 0.7152)
    let rgb_709 = vec3<f32>(
        y + 1.5748 * cr,
        y - 0.18732427 * cb - 0.46812427 * cr,
        y + 1.8556 * cb,
    );
    // ITU-R BT.601 fallback (Kr = 0.299, Kb = 0.114, Kg = 0.587)
    let rgb_601 = vec3<f32>(
        y + 1.402 * cr,
        y - 0.344136 * cb - 0.714136 * cr,
        y + 1.772 * cb,
    );

    let rgb_converted = select(rgb_709, rgb_601, u.flags.z > 0.5);
    let rgb_srgb = clamp(rgb_converted * u.tint.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(u.tint.a * u.flags.x, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, u.flags.y > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}

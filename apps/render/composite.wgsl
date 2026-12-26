// Blend modes and track mattes. The blend math of `over`, the mask of `fs_mask` and the reading of it in
// `coverage` are ported from Bloodshot, changed to fit Zonda's passes:
//   https://github.com/anomalyco/bloodshot at 8613e1b2be8d854e224f47a7673864a2d613a6a6
//   (`over` from `src/linux/display.wgsl.inc`; `save_mask` and `coverage` from `src/linux/shutter.wgsl.inc`)
//   Copyright (c) 2026 Anomaly, MIT License. The full notice is in THIRD-PARTY-NOTICES.md.
//
// All textures here hold premultiplied sRGB colors, are as large as the target, and are read pixel by pixel:
// nothing is resampled.

// The uniforms of shader.wgsl. Only the flags are read:
// x = opacity of the finished picture, y = sRGB flag of the target (> 0.5: sRGB values, else linear),
// z = blend mode (0 normal, 1 multiply, 2 screen, 3 overlay, 4 add, 5 difference, 6 soft light, 7 darken, 8 lighten),
// w = matte (0 none; 1 alpha, 2 luma, 3 alpha inverted, 4 luma inverted; 5 to 8 the same of a source that isn't there).
struct LayerUniforms {
    corners: array<vec4<f32>, 4>,
    tint: vec4<f32>,
    flags: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> u: LayerUniforms;

// The picture so far.
@group(1) @binding(0)
var under_tex: texture_2d<f32>;

// One layer, alone.
@group(1) @binding(1)
var ink_tex: texture_2d<f32>;

// The alpha and luma of the matte's source, as fs_mask left them.
@group(1) @binding(2)
var matte_tex: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    // One triangle that covers the whole target.
    let at = vec2<f32>(f32((vid << 1u) & 2u), f32(vid & 2u));
    var out: VsOut;
    out.pos = vec4<f32>(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0);
    out.uv = at;
    return out;
}

fn coverage(at: vec2<i32>) -> f32 {
    let how = u32(u.flags.w + 0.5);
    if how == 0u {
        return 1.0;
    }
    let mode = (how - 1u) & 3u;
    var k = 0.0;
    if how <= 4u {
        let kept = textureLoad(matte_tex, at, 0);
        k = select(kept.r, kept.g, (mode & 1u) != 0u);
    }
    return select(k, 1.0 - k, (mode & 2u) != 0u);
}

fn cut_ink(at: vec2<i32>) -> vec4<f32> {
    return saturate(textureLoad(ink_tex, at, 0)) * coverage(at);
}

// What a matte reads of the layer: its alpha, and its BT.709 luma, which is premultiplied like the colors.
@fragment
fn fs_mask(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let s = cut_ink(vec2<i32>(pos.xy));
    return vec4<f32>(s.a, min(s.a, dot(s.rgb, vec3<f32>(0.2126, 0.7152, 0.0722))), 0.0, 0.0);
}

fn over(bg: vec4<f32>, fg: vec4<f32>, mode: u32) -> vec4<f32> {
    let a = fg.a + bg.a * (1.0 - fg.a);
    let normal = fg.rgb + bg.rgb * (1.0 - fg.a);
    if mode == 0u || bg.a * fg.a == 0.0 {
        return vec4<f32>(normal, a);
    }
    let b = saturate(bg.rgb / bg.a);
    let f = saturate(fg.rgb / fg.a);
    let both = bg.a * fg.a;
    // What each color weighs where both layers are.
    let x = fg.rgb * bg.a;
    let y = bg.rgb * fg.a;
    var rgb = x;
    switch mode {
        case 1u: { rgb = bg.rgb * fg.rgb; }
        case 2u: { rgb = (b + f - b * f) * both; }
        case 3u: { rgb = select(2.0 * b * f, 1.0 - 2.0 * (1.0 - b) * (1.0 - f), b > vec3<f32>(0.5)) * both; }
        case 4u: { rgb = x + y; }
        case 5u: { rgb = abs(x - y); }
        case 6u: {
            let d = select(((16.0 * b - 12.0) * b + 4.0) * b, sqrt(b), b > vec3<f32>(0.25));
            rgb = select(b - (1.0 - 2.0 * f) * b * (1.0 - b), b + (2.0 * f - 1.0) * (d - b), f > vec3<f32>(0.5)) * both;
        }
        case 7u: { rgb = min(x, y); }
        case 8u: { rgb = max(x, y); }
        default: {}
    }
    // Add can go over 1. The next layer starts from what can be shown.
    return vec4<f32>(min(normal + (rgb - x), vec3<f32>(a)), a);
}

@fragment
fn fs_over(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(pos.xy);
    return over(saturate(textureLoad(under_tex, at, 0)), cut_ink(at), u32(u.flags.z + 0.5));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// Brings the finished picture to the target, in the target's own values.
@fragment
fn fs_show(in: VsOut) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(under_tex));
    let at = clamp(vec2<i32>(in.uv * vec2<f32>(size)), vec2<i32>(0), size - vec2<i32>(1));
    let s = saturate(textureLoad(under_tex, at, 0));
    if u.flags.y > 0.5 || s.a == 0.0 {
        return s * u.flags.x;
    }
    return vec4<f32>(srgb_to_linear(saturate(s.rgb / s.a)) * s.a, s.a) * u.flags.x;
}

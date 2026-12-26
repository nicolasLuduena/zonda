// The built-in filter `cube-lut`: a 3D color table from a .cube file, read with tetrahedral interpolation.
//
// `tetrahedral` and `signed_srgb` are ported from `apply_lut` and `signed_srgb` of Bloodshot, changed to fit Zonda's
// passes: https://github.com/anomalyco/bloodshot at a4f55c6098225d175e3d681ad64f7ac85bd5793b (`src/linux/fx_color.h`)
// Copyright (c) 2026 Anomaly, MIT License. The full notice is in Zonda's THIRD-PARTY-NOTICES.md.
//
// Projects hold a copy of this text, and only this exact text is ever compiled. A change needs a new built-in effect
// beside this one, or the projects that use it lose it.

struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    // x = strength, y = the domain of the table (> 0.5: linear light, else sRGB values).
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

struct Cube {
    // xyz = the lowest color of the domain, w = colors along an edge.
    low: vec4<f32>,
    // xyz = 1 / (highest - lowest).
    scale: vec4<f32>,
    // Red runs fastest, then green, then blue.
    colors: array<vec4<f32>>,
}

@group(3) @binding(0)
var<storage, read> cube: Cube;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn signed_srgb(c: vec3<f32>) -> vec3<f32> {
    let a = abs(c);
    let lo = a * 12.92;
    let hi = 1.055 * pow(a, vec3<f32>(1.0 / 2.4)) - 0.055;
    return sign(c) * select(hi, lo, a <= vec3<f32>(0.0031308));
}

fn tetrahedral(c: vec3<f32>) -> vec3<f32> {
    let side = u32(cube.low.w);
    let at = clamp((c - cube.low.xyz) * cube.scale.xyz, vec3<f32>(0.0), vec3<f32>(1.0)) * f32(side - 1u);
    let cell = min(vec3<u32>(at), vec3<u32>(side - 2u));
    let f = at - vec3<f32>(cell);
    let stride = vec3<u32>(1u, side, side * side);

    // Along the edges of the cell in the order of the largest fraction first, red first at ties.
    var a = 0u;
    var b = 1u;
    var d = 2u;
    if f[a] < f[b] { let t = a; a = b; b = t; }
    if f[b] < f[d] { let t = b; b = d; d = t; }
    if f[a] < f[b] { let t = a; a = b; b = t; }

    let first = dot(cell, stride);
    let second = first + stride[a];
    let third = second + stride[b];
    let last = third + stride[d];
    return (1.0 - f[a]) * cube.colors[first].rgb
        + (f[a] - f[b]) * cube.colors[second].rgb
        + (f[b] - f[d]) * cube.colors[third].rgb
        + f[d] * cube.colors[last].rgb;
}

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let strength = clamp(params.p0.x, 0.0, 1.0);
    var graded: vec3<f32>;
    if params.p0.y > 0.5 {
        graded = signed_srgb(tetrahedral(srgb_to_linear(texel.rgb)));
    } else {
        graded = tetrahedral(texel.rgb);
    }
    // Clamped before the mix, so that a table with values far outside does not swallow a small strength.
    graded = clamp(graded, vec3<f32>(0.0), vec3<f32>(1.0));
    let rgb_srgb = mix(texel.rgb, graded, strength);
    let alpha = clamp(texel.a * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}

// The built-in filter `dust-particles`: soft motes of dust that float and glimmer.
//
// What it draws depends on nothing but its numbers, the place in the picture and the clock in `p3`, which the
// renderer works out from the exact tick. All chance comes from whole numbers, so a frame is the same however it
// was come to: played, sought, or exported.
//
// Projects hold a copy of this text, and only this exact text is ever compiled. A change needs a new built-in effect
// beside this one, or the projects that use it lose it.

struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    // x = strength, y = density, z = size.
    p0: vec4<f32>,
    // x = seed, y = speed.
    p1: vec4<f32>,
    // rgb = the color of the light, a = how much of it.
    p2: vec4<f32>,
    // The clock, set by the renderer whatever the project says: x = how far the movement is, from 0 up to 64, where it begins again without a jump.
    p3: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> params: EffectUniforms;

@group(1) @binding(0)
var input_tex: texture_2d<f32>;

@group(1) @binding(1)
var input_sampler: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// PCG, a permutation of the whole numbers below 2^32 that looks like chance.
fn stir(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn chance(a: i32, b: i32, c: u32) -> u32 {
    let seed = u32(round(clamp(params.p1.x, 0.0, 65535.0)));
    return stir(bitcast<u32>(a) ^ stir(bitcast<u32>(b) ^ stir(c ^ stir(seed))));
}

// A number from 0 up to 1.
fn part(v: u32) -> f32 {
    return f32(v >> 8u) / 16777216.0;
}

// The size of the picture with its shorter side as `short`, so the effect is as large in a preview as in an export.
fn page(short: f32) -> vec2<f32> {
    let size = max(params.resolution.zw, vec2<f32>(1.0));
    return size * (short / min(size.x, size.y));
}

fn finish(rgb: vec3<f32>, texel_alpha: f32) -> vec4<f32> {
    let rgb_srgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(texel_alpha * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}

// Light over the picture: it only ever gets brighter, and never beyond white.
fn lit(rgb: vec3<f32>, light: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(1.0) - (vec3<f32>(1.0) - rgb) * (vec3<f32>(1.0) - clamp(light, vec3<f32>(0.0), vec3<f32>(1.0)));
}

const TURN: f32 = 6.283185307;

// The motes of one depth. Each keeps to a square of its own, and all squares drift together. `drift` is in halves,
// and the squares repeat after 32, so that they are where they were when the phase begins again.
fn motes(at: vec2<f32>, square: f32, drift: vec2<f32>, layer: u32) -> f32 {
    let p = at / square - drift * params.p3.x;
    let base = floor(p);
    let own = chance(i32(base.x) & 31, i32(base.y) & 31, layer);
    if part(own) >= clamp(params.p0.y, 0.0, 1.0) { return 0.0; }
    let a = stir(own);
    let b = stir(a);
    let c = stir(b);
    let sway = sin(TURN * (fract(params.p3.x * 0.5) + part(c))) * 0.08;
    let middle = vec2<f32>(0.3 + 0.4 * part(a) + sway, 0.3 + 0.4 * part(b));
    let radius = (0.03 + 0.07 * part(stir(c))) * clamp(params.p0.z, 0.25, 2.0);
    let near = clamp(1.0 - distance(p - base, middle) / radius, 0.0, 1.0);
    let glimmer = 0.65 + 0.35 * sin(TURN * (fract(params.p3.x * (1.0 + f32(c & 1u))) + part(b)));
    return near * near * (3.0 - 2.0 * near) * glimmer;
}

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let strength = clamp(params.p0.x, 0.0, 1.0);
    let at = uv * page(1080.0);
    let light = motes(at, 70.0, vec2<f32>(0.5, -0.5), 1u) * 0.45
        + motes(at, 120.0, vec2<f32>(0.5, -1.0), 2u) * 0.7
        + motes(at, 210.0, vec2<f32>(1.0, -0.5), 3u);
    let color = clamp(params.p2, vec4<f32>(0.0), vec4<f32>(1.0));
    return finish(lit(texel.rgb, color.rgb * (light * color.a * strength)), texel.a);
}

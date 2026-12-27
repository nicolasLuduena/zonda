// The built-in filter `film-grain`: fine grain that changes 24 times a second.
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
    // x = strength, y = size of a grain on a picture 1080 high, z = how colored it is.
    p0: vec4<f32>,
    // x = seed.
    p1: vec4<f32>,
    p2: vec4<f32>,
    // The clock, set by the renderer whatever the project says: x = which grain it is, a whole number that goes up 24 times a second.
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

fn grain(x: i32, y: i32) -> vec3<f32> {
    let v = chance(x, y, u32(max(params.p3.x, 0.0)));
    return vec3<f32>(f32(v & 1023u), f32((v >> 10u) & 1023u), f32((v >> 20u) & 1023u)) / 511.5 - 1.0;
}

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let strength = clamp(params.p0.x, 0.0, 1.0);
    let at = uv * page(1080.0) / clamp(params.p0.y, 1.0, 8.0);
    let base = floor(at);
    let f = smoothstep(vec2<f32>(0.0), vec2<f32>(1.0), at - base);
    let x = i32(base.x);
    let y = i32(base.y);
    let n = mix(mix(grain(x, y), grain(x + 1, y), f.x), mix(grain(x, y + 1), grain(x + 1, y + 1), f.x), f.y);
    let colored = mix(vec3<f32>(n.x), n, clamp(params.p0.z, 0.0, 1.0));
    let luma = clamp(dot(texel.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
    let seen = 0.35 + 2.6 * luma * (1.0 - luma);
    return finish(texel.rgb + colored * (0.32 * strength * seen), texel.a);
}

// The built-in filter `light-leak`: a warm light that falls into the lens, drifts, and leaves a flare.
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
    // x = strength, y and z = where the light is, from the top left, w = its size.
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

// A slow wave that begins where the seed says. It goes round a whole number of times until the phase begins again.
fn wave(which: u32, times: f32) -> f32 {
    return sin(TURN * (fract(params.p3.x * times) + part(chance(0, 0, which))));
}

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let strength = clamp(params.p0.x, 0.0, 1.0);
    let size = clamp(params.p0.w, 0.1, 2.0);
    let whole = page(1.0);
    let at = uv * whole;
    let sun = clamp(params.p0.yz, vec2<f32>(0.0), vec2<f32>(1.0)) * whole + vec2<f32>(wave(1u, 1.0), wave(2u, 0.75)) * 0.06 * size;
    let breath = 0.86 + 0.1 * wave(3u, 1.25) + 0.04 * wave(4u, 3.0);

    let d = at - sun;
    let far = dot(d, d) / (size * size);
    let color = clamp(params.p2, vec4<f32>(0.0), vec4<f32>(1.0));
    // White in the middle, then the color, then a deeper one at the rim.
    var light = vec3<f32>(exp(-far * 40.0)) * 0.7;
    light += color.rgb * exp(-far * 5.0) * 0.85;
    light += color.rgb * color.rgb * exp(-far * 1.4) * 0.45;
    // The line that a lens draws through it.
    light += color.rgb * (exp(-abs(d.y) * 60.0 / size) * exp(-abs(d.x) * 2.2 / size) * 0.4);
    // What the glass throws back: discs on the line through the middle of the picture.
    let across = whole * 0.5 - sun;
    for (var i = 0u; i < 4u; i++) {
        let own = chance(i32(i), 1, 9u);
        let disc = sun + across * (0.7 + 0.45 * f32(i) + 0.3 * part(own));
        let radius = size * (0.05 + 0.13 * part(stir(own)));
        light += color.rgb * ((1.0 - smoothstep(radius * 0.8, radius, distance(at, disc))) * 0.09);
    }
    return finish(lit(texel.rgb, light * (breath * color.a * strength)), texel.a);
}

// The built-in filter `motion-streaks`: streaks of light that rush across the picture.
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
    // x = strength, y = density, z = length, w = angle in degrees, 0 to the right and 90 down.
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

const REACH: f32 = 900.0;

// The streaks of one size at `at`, where x runs along the wind. In each lane one follows the other at the same pace.
fn streaks(at: vec2<f32>, lane_height: f32, layer: u32) -> f32 {
    let density = clamp(params.p0.y, 0.0, 1.0);
    let reach = clamp(params.p0.z, 0.05, 1.0) * 0.9;
    let lane = floor(at.y / lane_height);
    let own = chance(i32(lane), 0, layer);
    // A whole pace, so that the lane is where it was when the phase begins again.
    let pace = 1.0 + f32(own % 3u);
    let along = at.x / REACH + part(stir(own)) - params.p3.x * pace;
    let place = floor(along);
    let one = chance(i32(lane), i32(place) & 63, layer + 16u);
    if part(one) >= density { return 0.0; }
    let more = stir(one);
    let size = reach * (0.4 + 0.6 * part(more));
    let head = 0.97 - (0.95 - size) * part(stir(more));
    let f = along - place;
    let tail = clamp((f - head + size) / size, 0.0, 1.0);
    let tip = 1.0 - smoothstep(head, head + 0.02, f);
    let across = abs(at.y / lane_height - lane - 0.5) * 2.0;
    let thin = 0.25 + 0.6 * part(stir(more ^ 77u));
    return tail * tail * tip * (1.0 - smoothstep(0.0, thin, across)) * (0.35 + 0.65 * part(more));
}

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let strength = clamp(params.p0.x, 0.0, 1.0);
    let turn = radians(clamp(params.p0.w, -180.0, 180.0));
    let wind = vec2<f32>(cos(turn), sin(turn));
    let from_middle = (uv - vec2<f32>(0.5)) * page(1080.0);
    let at = vec2<f32>(dot(from_middle, wind), dot(from_middle, vec2<f32>(-wind.y, wind.x)));
    let light = streaks(at, 9.0, 1u) * 0.7 + streaks(at, 22.0, 2u);
    let color = clamp(params.p2, vec4<f32>(0.0), vec4<f32>(1.0));
    return finish(lit(texel.rgb, color.rgb * (light * color.a * strength)), texel.a);
}

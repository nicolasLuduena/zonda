// The built-in filter `agx-tone-map`: exposure, then the view transform `AgX Base Rec.1886` of Blender 5.2.2 LTS.
//
// `agx`, `agx_curve`, `hue` and `sensor_exposure` are ported from `agx_ocio`, `agx_ocio_curve`, `agx_ocio_hue` and
// `sensor_exposure` of Bloodshot, changed to fit Zonda's passes:
//   https://github.com/anomalyco/bloodshot at a4f55c6098225d175e3d681ad64f7ac85bd5793b
//   (`src/mac/shaders/hdr_film.metal.inc`, with the constants of `src/gpu/color_transfer_abi.h`)
//   Copyright (c) 2026 Anomaly, MIT License. The full notice is in Zonda's THIRD-PARTY-NOTICES.md.
// They compute the published curve and matrices of AgX. No code of Blender's is in here.
//
// Projects hold a copy of this text, and only this exact text is ever compiled. A change needs a new built-in effect
// beside this one, or the projects that use it lose it.

struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    // x = strength, y = exposure in stops, z = contrast around middle grey, w = how softly the light saturates.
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

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

// A gain, then a soft full well: the response has unit slope at black and approaches 4, two stops over white.
fn sensor_exposure(c: vec3<f32>, stops: f32, shoulder: f32) -> vec3<f32> {
    let x = c * exp2(stops);
    let wells = max(x, vec3<f32>(0.0)) * 0.25;
    return mix(x, x * inverseSqrt(vec3<f32>(1.0) + wells * wells), shoulder);
}

fn hue(c: vec3<f32>) -> f32 {
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    let d = mx - mn;
    if d <= 0.0 { return 0.0; }
    var h: f32;
    if mx == c.r {
        h = (c.g - c.b) / d;
    } else if mx == c.g {
        h = (c.b - c.r) / d + 2.0;
    } else {
        h = (c.r - c.g) / d + 4.0;
    }
    h = h / 6.0;
    return select(h, h + 1.0, h < 0.0);
}

// A sigmoid of two power curves that meet at middle grey: x = 10 / 16.5, y = 0.18^(1 / 2.4), slope 2.4, powers 1.5.
fn agx_curve(x: f32) -> f32 {
    let xp = 0.606060606;
    let yp = 0.489437090;
    let s = select(0.715198286, -0.565675607, x < xp);
    let t = max(2.4 * (x - xp) / s, 0.0);
    return s * (t / pow(1.0 + t * sqrt(t), 2.0 / 3.0)) + yp;
}

fn agx(c: vec3<f32>, contrast: f32) -> vec3<f32> {
    // Linear Rec.709 to Rec.2020 to the rotated inset of the AgX log space, in one.
    let inset = mat3x3<f32>(
        vec3<f32>(0.544812996, 0.140415538, 0.088811903),
        vec3<f32>(0.373796137, 0.754143246, 0.178885106),
        vec3<f32>(0.081390866, 0.105441215, 0.732302991),
    );
    // The unrotated Rec.2020 outset to linear Rec.709, in one.
    let outset = mat3x3<f32>(
        vec3<f32>(1.964894029, -0.299309079, -0.164356444),
        vec3<f32>(-0.856007909, 1.326391892, -0.238207402),
        vec3<f32>(-0.108886120, -0.027082813, 1.402563846),
    );
    let inside = inset * max(c, vec3<f32>(0.0));
    let hue_before = hue(inside);

    // 16.5 stops, with middle grey ten stops in.
    let pivot = 10.0 / 16.5;
    var stops = (log2(max(inside, vec3<f32>(1e-10))) + 12.47393119) / 16.5;
    stops = clamp((stops - pivot) * contrast + pivot, vec3<f32>(-10.0), vec3<f32>(10.0));
    // Not quite down to 0, whose power WGSL leaves open.
    let formed = max(vec3<f32>(agx_curve(stops.r), agx_curve(stops.g), agx_curve(stops.b)), vec3<f32>(1e-10));
    var y = pow(formed, vec3<f32>(2.4));

    // Forming the picture shifts hues. Keep 40% of that.
    let mx = max(y.r, max(y.g, y.b));
    let mn = min(y.r, min(y.g, y.b));
    let d = mx - mn;
    if d > 1e-12 && mx > 0.0 {
        var hue_after = hue(y);
        let shift = hue_after - hue_before;
        if shift > 0.5 {
            hue_after -= 1.0;
        } else if shift < -0.5 {
            hue_after += 1.0;
        }
        let h = fract(hue_before + 0.4 * (hue_after - hue_before)) * 6.0;
        let wheel = abs((vec3<f32>(h) + vec3<f32>(0.0, 4.0, 2.0)) % vec3<f32>(6.0) - 3.0) - 1.0;
        y = vec3<f32>(mn) + clamp(wheel, vec3<f32>(0.0), vec3<f32>(1.0)) * d;
    }
    y = outset * y;

    // Colors outside of sRGB: lift the negative channel to 0 and give the luminance (CIE 2015, D65) back.
    let lowest = min(y.r, min(y.g, y.b));
    if lowest < 0.0 {
        let weights = vec3<f32>(0.210351141, 0.649797770, 0.139851089);
        let lifted = y - vec3<f32>(lowest);
        let wanted = guarded_luminance(dot(y, weights), lowest);
        let got = guarded_luminance(dot(lifted, weights), 0.0);
        y = lifted * select(1.0, wanted / max(got, 1e-12), got > wanted);
    }
    return clamp(y, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn guarded_luminance(l: f32, lowest: f32) -> f32 {
    let keep = select(0.0, clamp(pow(max(l, 1e-20), 0.08), 0.0, 1.0), l > 0.0);
    return mix(2.0 * l - lowest, l, keep);
}

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let strength = clamp(params.p0.x, 0.0, 1.0);
    // The ranges of the sliders. A project may hold any number, and a large one would overflow to black.
    let stops = clamp(params.p0.y, -10.0, 10.0);
    let contrast = clamp(params.p0.z, 0.5, 2.0);
    let exposed = sensor_exposure(srgb_to_linear(texel.rgb), stops, clamp(params.p0.w, 0.0, 1.0));
    let mapped = linear_to_srgb(agx(exposed, contrast));
    let rgb_srgb = clamp(mix(texel.rgb, mapped, strength), vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(texel.a * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}

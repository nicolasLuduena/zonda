// Converts a premultiplied sRGB texture into the straight sRGB color that runtime filter and
// transition shaders sample.

@group(0) @binding(0)
var premultiplied_tex: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    // One triangle that covers the whole target.
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn load(at: vec2<i32>) -> vec4<f32> {
    let last = vec2<i32>(textureDimensions(premultiplied_tex)) - vec2<i32>(1, 1);
    let texel = textureLoad(premultiplied_tex, clamp(at, vec2<i32>(0, 0), last), 0);
    // A shader may return more than 1. Unlike an 8-bit target, a float target does not cut that off.
    return clamp(texel, vec4<f32>(0.0), vec4<f32>(1.0));
}

// Less alpha than this is stored as 0 in the 8-bit target.
const MIN_ALPHA: f32 = 0.5 / 255.0;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(pos.xy);
    let texel = load(at);
    if texel.a >= MIN_ALPHA {
        return vec4<f32>(texel.rgb / texel.a, texel.a);
    }

    // A transparent pixel has no color of its own to keep. Give it the color of the pixels around it, so linear
    // sampling across an edge does not mix in black.
    var sum = vec4<f32>(0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            sum += load(at + vec2<i32>(x, y));
        }
    }
    return vec4<f32>(sum.rgb / max(sum.a, 1e-6), 0.0);
}

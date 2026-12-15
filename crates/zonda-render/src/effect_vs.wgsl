struct LayerUniforms {
    corners: array<vec4<f32>, 4>,
    tint: vec4<f32>,
    flags: vec4<f32>,
}

@group(2) @binding(0)
var<uniform> u: LayerUniforms;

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

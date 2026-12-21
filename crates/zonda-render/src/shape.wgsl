struct ShapeUniforms {
    // Four quad corners in clip/NDC space plus shape-local pixel coordinates: [ndc_x, ndc_y, local_x, local_y]
    // Order: 0 = top-left, 1 = top-right, 2 = bottom-left, 3 = bottom-right.
    corners: array<vec4<f32>, 4>,
    // x = shape_kind (0.0 = Rect, 1.0 = Ellipse, 2.0 = Line)
    // y = fill_kind (0.0 = None, 1.0 = Solid, 2.0 = LinearGradient)
    // z = gradient stop count (0.0..=16.0)
    // w = srgb_blend (> 0.5 => premultiplied sRGB, else premultiplied linear)
    header: vec4<f32>,
    // Rect:    (half_w, half_h, corner_radius, opacity)
    // Ellipse: (half_w, half_h, 0.0, opacity)
    // Line:    (half_dx, half_dy, 0.0, opacity)
    geom: vec4<f32>,
    // Straight sRGB RGBA stroke color
    stroke_color: vec4<f32>,
    // x = stroke_width (0.0 if none), y = grad_dir_x, z = grad_dir_y, w = grad_half_extent (> 0.0)
    stroke_grad: vec4<f32>,
    // Straight sRGB RGBA solid fill color
    solid_color: vec4<f32>,
    // Straight sRGB RGBA gradient stop colors (up to 16 stops)
    stop_colors: array<vec4<f32>, 16>,
    // Packed gradient stop offsets (4 offsets per vec4)
    stop_offsets: array<vec4<f32>, 4>,
}

@group(0) @binding(0)
var<uniform> u: ShapeUniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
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
    out.local_pos = corner.zw;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = clamped / 12.92;
    let hi = pow((clamped + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, clamped <= vec3<f32>(0.04045));
}

fn sd_rounded_box(p: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let r = clamp(radius, 0.0, min(half_size.x, half_size.y));
    let q = abs(p) - (half_size - vec2<f32>(r, r));
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn sd_ellipse(p: vec2<f32>, radii: vec2<f32>) -> f32 {
    let ab = max(radii, vec2<f32>(1e-4, 1e-4));
    let k0 = length(p / ab);
    if k0 < 1e-6 {
        return -min(ab.x, ab.y);
    }
    let k1 = length(p / (ab * ab));
    return k0 * (k0 - 1.0) / max(k1, 1e-6);
}

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let denom = max(dot(ba, ba), 1e-6);
    let h = clamp(dot(pa, ba) / denom, 0.0, 1.0);
    return length(pa - ba * h);
}

fn get_stop_offset(idx: u32) -> f32 {
    let v = u.stop_offsets[idx >> 2u];
    switch (idx & 3u) {
        case 0u: { return v.x; }
        case 1u: { return v.y; }
        case 2u: { return v.z; }
        default: { return v.w; }
    }
}

fn sample_linear_gradient(local_pos: vec2<f32>) -> vec4<f32> {
    let count = clamp(u32(u.header.z + 0.5), 0u, 16u);
    if count == 0u {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    if count == 1u {
        return u.stop_colors[0];
    }

    let dir = u.stroke_grad.yz;
    let half_extent = max(u.stroke_grad.w, 1e-4);
    let t = clamp(dot(local_pos, dir) / (2.0 * half_extent) + 0.5, 0.0, 1.0);

    let first_off = get_stop_offset(0u);
    if t <= first_off {
        return u.stop_colors[0];
    }

    var prev_off = first_off;
    var prev_col = u.stop_colors[0];
    for (var i: u32 = 1u; i < 16u; i = i + 1u) {
        if i >= count {
            break;
        }
        let curr_off = get_stop_offset(i);
        let curr_col = u.stop_colors[i];
        if t <= curr_off {
            let span = curr_off - prev_off;
            if span <= 1e-6 {
                return curr_col;
            }
            let f = clamp((t - prev_off) / span, 0.0, 1.0);
            return mix(prev_col, curr_col, f);
        }
        prev_off = curr_off;
        prev_col = curr_col;
    }

    return prev_col;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let shape_kind = u.header.x;
    let fill_kind = u.header.y;
    let srgb_blend = u.header.w;
    let layer_opacity = clamp(u.geom.w, 0.0, 1.0);
    let stroke_width = max(u.stroke_grad.x, 0.0);

    var d: f32 = 0.0;
    let is_line = shape_kind > 1.5;
    if shape_kind < 0.5 {
        d = sd_rounded_box(in.local_pos, u.geom.xy, u.geom.z);
    } else if shape_kind < 1.5 {
        d = sd_ellipse(in.local_pos, u.geom.xy);
    } else {
        let half_vec = u.geom.xy;
        d = sd_segment(in.local_pos, -half_vec, half_vec);
    }

    let grad_d = length(vec2<f32>(dpdx(d), dpdy(d)));
    let px_scale_x = length(vec2<f32>(dpdx(in.local_pos.x), dpdy(in.local_pos.x)));
    let px_scale_y = length(vec2<f32>(dpdx(in.local_pos.y), dpdy(in.local_pos.y)));
    let fallback_aa = 0.5 * (px_scale_x + px_scale_y);
    let aa = max(select(grad_d, fallback_aa, grad_d < 1e-4), 1e-4);

    // Fill evaluation (closed shapes only: Rect and Ellipse).
    var fill_rgb = vec3<f32>(0.0, 0.0, 0.0);
    var fill_a = 0.0;
    if !is_line && fill_kind > 0.5 {
        var fill_col: vec4<f32>;
        if fill_kind < 1.5 {
            fill_col = u.solid_color;
        } else {
            fill_col = sample_linear_gradient(in.local_pos);
        }
        let fill_cov = 1.0 - smoothstep(-0.5 * aa, 0.5 * aa, d);
        fill_rgb = clamp(fill_col.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        fill_a = clamp(fill_col.a * fill_cov, 0.0, 1.0);
    }

    // Stroke evaluation (centered on boundary for closed shapes, capsule radius for Line).
    var stroke_rgb = vec3<f32>(0.0, 0.0, 0.0);
    var stroke_a = 0.0;
    if stroke_width > 0.0 {
        let stroke_d = select(abs(d) - 0.5 * stroke_width, d - 0.5 * stroke_width, is_line);
        let stroke_cov = 1.0 - smoothstep(-0.5 * aa, 0.5 * aa, stroke_d);
        stroke_rgb = clamp(u.stroke_color.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        stroke_a = clamp(u.stroke_color.a * stroke_cov, 0.0, 1.0);
    }

    // Porter-Duff source-over: stroke over fill in straight sRGB.
    let combined_a = stroke_a + fill_a * (1.0 - stroke_a);
    let combined_rgb_srgb = select(
        vec3<f32>(0.0, 0.0, 0.0),
        (stroke_rgb * stroke_a + fill_rgb * fill_a * (1.0 - stroke_a)) / max(combined_a, 1e-6),
        combined_a > 1e-6,
    );

    let final_alpha = clamp(combined_a * layer_opacity, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(combined_rgb_srgb), combined_rgb_srgb, srgb_blend > 0.5);
    return vec4<f32>(out_rgb * final_alpha, final_alpha);
}

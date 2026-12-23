//! Pure viewport fit math mirrored verbatim from `crates/zonda-ui/src/viewport.rs`
//! so the oracle can compile the frozen `crates/zonda-ui/src/canvas_transform.rs` directly
//! without pulling in `rune` or `wgpu`.

pub const MIN_VIEWPORT_ZOOM: f32 = 0.05;
pub const MAX_VIEWPORT_ZOOM: f32 = 64.0;
const MAX_FITTED_RECT_COORD: f32 = 1.0e18;

pub fn fit_canvas_rect_in_slot_with_zoom_and_pan(
    slot_rect: [f32; 4],
    canvas_width: u32,
    canvas_height: u32,
    zoom: f32,
    pan: [f32; 2],
) -> Option<[f32; 4]> {
    if !zoom.is_finite() || zoom <= 0.0 {
        return None;
    }
    let [pan_x, pan_y] = pan;
    if !pan_x.is_finite() || !pan_y.is_finite() {
        return None;
    }
    if canvas_width == 0 || canvas_height == 0 {
        return None;
    }
    if !slot_rect.iter().all(|v| v.is_finite()) {
        return None;
    }
    let [slot_x, slot_y, slot_w, slot_h] = slot_rect;
    if slot_w <= 0.0 || slot_h <= 0.0 {
        return None;
    }

    let cw = f64::from(canvas_width);
    let ch = f64::from(canvas_height);
    let sw = f64::from(slot_w);
    let sh = f64::from(slot_h);
    let base_scale = (sw / cw).min(sh / ch);
    if !base_scale.is_finite() || base_scale <= 0.0 {
        return None;
    }

    let base_w = (cw * base_scale).floor().max(1.0).min(sw.floor().max(1.0));
    let base_h = (ch * base_scale).floor().max(1.0).min(sh.floor().max(1.0));
    let base_x = (f64::from(slot_x) + (sw - base_w) * 0.5).floor();
    let base_y = (f64::from(slot_y) + (sh - base_h) * 0.5).floor();

    let clamped_zoom = zoom.clamp(MIN_VIEWPORT_ZOOM, MAX_VIEWPORT_ZOOM);
    let is_unit_zoom = (clamped_zoom - 1.0).abs() <= f32::EPSILON;

    let out = if is_unit_zoom && pan_x == 0.0 && pan_y == 0.0 {
        [base_x as f32, base_y as f32, base_w as f32, base_h as f32]
    } else {
        let z = f64::from(clamped_zoom);
        let fit_w = (base_w * z) as f32;
        let fit_h = (base_h * z) as f32;
        let fit_x = (base_x + base_w * 0.5 - f64::from(fit_w) * 0.5 + f64::from(pan_x)) as f32;
        let fit_y = (base_y + base_h * 0.5 - f64::from(fit_h) * 0.5 + f64::from(pan_y)) as f32;
        [fit_x, fit_y, fit_w, fit_h]
    };

    if !out
        .iter()
        .all(|v| v.is_finite() && v.abs() <= MAX_FITTED_RECT_COORD)
        || out[2] <= 0.0
        || out[3] <= 0.0
    {
        return None;
    }
    Some(out)
}

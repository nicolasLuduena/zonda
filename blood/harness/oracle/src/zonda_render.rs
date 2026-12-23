//! Minimal pure stub for `zonda_render` so the oracle can compile the frozen
//! `crates/zonda-ui/src/canvas_transform.rs` directly without pulling in `wgpu` or `parley`.
//! `measure_text` returns `Err(())`, causing `canvas_transform` to exercise its deterministic
//! pure fallback estimator (`estimate_text_natural_size_fallback`).

use zonda_doc::{Project, TextMeasurement, TextStyle};

pub struct ProjectFonts;

impl ProjectFonts {
    pub fn already_loaded(_project: &Project) -> Self {
        Self
    }
}

pub fn measure_text(
    _text: &str,
    _language: &str,
    _style: &TextStyle,
    _fonts: &ProjectFonts,
) -> Result<TextMeasurement, ()> {
    Err(())
}

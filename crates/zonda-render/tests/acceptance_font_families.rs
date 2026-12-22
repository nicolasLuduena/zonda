//! Frozen acceptance tests for Issue #169 (bundled monospace and serif faces):
//! - `monospace` and `Liberation Mono` shape and render with one fixed-pitch face.
//! - `serif` and `Liberation Serif` shape and render with one serif face, distinct from Sans.
//! - Bold weights stay visibly bold, and Sans rendering keeps its existing face and metrics.

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, EvaluatedLayer, EvaluatedScene, EvaluatedTextLayer, TextAlignment, TextStyle,
    Transform2D, init_project_in_dir,
};
use zonda_render::{
    OffscreenGpu, RgbaImageBuffer, SceneRenderer, ViewportDrawParams, measure_text_layout_bounds,
};

const FONT_SIZE: f32 = 100.0;
const CANVAS_WIDTH: u32 = 640;
const CANVAS_HEIGHT: u32 = 200;

fn style(font_family: &str, font_weight: u16) -> TextStyle {
    TextStyle {
        font_family: font_family.to_string(),
        font_size: FONT_SIZE,
        font_weight,
        color: ColorRgba::from_u8(255, 255, 255, 255),
        alignment: TextAlignment::Left,
        max_width: None,
    }
}

fn width_of(text: &str, font_family: &str, font_weight: u16) -> f32 {
    measure_text_layout_bounds(text, "en", &style(font_family, font_weight))
        .unwrap_or_else(|err| panic!("measure `{text}` in `{font_family}`: {err}"))[0]
}

fn assert_close(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() <= 1.0,
        "{what}: expected about {expected}px, got {actual}px"
    );
}

fn render(text: &str, font_family: &str, font_weight: u16) -> RgbaImageBuffer {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("faces"), "Faces", "2026-12-21T10:00:00Z")
            .expect("init project");
    let scene = EvaluatedScene {
        time_ticks: 0,
        composition_id: "comp-faces".to_string(),
        page_id: "page-1".to_string(),
        canvas_width: CANVAS_WIDTH,
        canvas_height: CANVAS_HEIGHT,
        output_width: CANVAS_WIDTH,
        output_height: CANVAS_HEIGHT,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![EvaluatedLayer::Text(EvaluatedTextLayer {
            layer_id: "sample".to_string(),
            text: text.to_string(),
            language: "en".to_string(),
            style: style(font_family, font_weight),
            transform: Transform2D {
                x: CANVAS_WIDTH as f32 / 2.0,
                y: CANVAS_HEIGHT as f32 / 2.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        })],
    };
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    gpu.render_scene_offscreen(
        &mut SceneRenderer::new(),
        &project_dir,
        &scene,
        &ViewportDrawParams::full_target(
            CANVAS_WIDTH,
            CANVAS_HEIGHT,
            wgpu::TextureFormat::Bgra8Unorm,
            true,
        ),
    )
    .unwrap_or_else(|err| panic!("render `{text}` in `{font_family}`: {err}"))
}

#[test]
fn monospace_generic_and_liberation_mono_shape_with_equal_glyph_advances() {
    for family in ["monospace", "Liberation Mono"] {
        for weight in [400, 700] {
            let narrow = width_of("iiii", family, weight);
            let wide = width_of("MMMM", family, weight);
            let punctuation = width_of("./|:", family, weight);
            assert_close(
                narrow,
                wide,
                &format!("`{family}` {weight} must give `iiii` and `MMMM` the same width"),
            );
            assert_close(
                punctuation,
                wide,
                &format!("`{family}` {weight} must give punctuation the same width"),
            );
        }
    }
    assert_close(
        width_of("cargo test --all", "monospace", 400),
        width_of("cargo test --all", "Liberation Mono", 400),
        "the `monospace` generic and `Liberation Mono` must share one face",
    );
}

#[test]
fn serif_generic_and_liberation_serif_shape_with_a_serif_face() {
    // Liberation Serif is metric-compatible with Times New Roman: `M` advances 0.889 em.
    let times_m_width = 4.0 * 0.889 * FONT_SIZE;
    for family in ["serif", "Liberation Serif"] {
        assert_close(
            width_of("MMMM", family, 400),
            times_m_width,
            &format!("`{family}` must use the bundled serif face"),
        );
        assert!(
            width_of("iiii", family, 400) < width_of("MMMM", family, 400) / 2.0,
            "`{family}` must stay proportional"
        );
    }
}

#[test]
fn monospace_serif_and_sans_render_three_distinct_faces_and_keep_bold() {
    let sample = "Rag 1l|";
    let sans = render(sample, "Liberation Sans", 400);
    let mono = render(sample, "Liberation Mono", 400);
    let serif = render(sample, "Liberation Serif", 400);

    // Plain `assert!` keeps failures readable: `assert_eq!` would dump whole pixel buffers.
    assert!(mono.pixels != sans.pixels, "Liberation Mono rendered as Sans");
    assert!(serif.pixels != sans.pixels, "Liberation Serif rendered as Sans");
    assert!(serif.pixels != mono.pixels, "Serif and Mono rendered identically");

    for (generic, named) in [
        ("sans-serif", &sans),
        ("monospace", &mono),
        ("serif", &serif),
    ] {
        assert!(
            render(sample, generic, 400).pixels == named.pixels,
            "generic `{generic}` must render exactly like its bundled Liberation family"
        );
    }

    for (family, regular) in [("Liberation Mono", &mono), ("Liberation Serif", &serif)] {
        assert!(
            render(sample, family, 700).pixels != regular.pixels,
            "`{family}` weight 700 must render bolder than weight 400"
        );
    }
}

#[test]
fn unknown_family_keeps_rendering_in_liberation_sans() {
    let sample = "Rag 1l|";
    assert!(
        render(sample, "Zonda No Such Family", 400).pixels
            == render(sample, "Liberation Sans", 400).pixels,
        "an unknown family must fall back to Liberation Sans"
    );
    // Liberation Sans is metric-compatible with Arial: `M` advances 0.833 em.
    assert_close(
        width_of("MMMM", "Liberation Sans", 400),
        4.0 * 0.833 * FONT_SIZE,
        "Liberation Sans metrics must not change",
    );
}

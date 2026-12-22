//! Frozen acceptance tests for Issue #179: a renderer that already drew an image shows the new
//! pixels once the image file at the same path was replaced by one of the same size.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, EvaluatedFilteredLayer, EvaluatedFrame,
    EvaluatedImageLayer, EvaluatedLayer, EvaluatedShaderPass, EvaluatedTransitionInput,
    EvaluatedTransitionLayer, EvaluatedVisualSource, Layer, LayerKind, Page, Project, ShaderKind,
    ShaderSource, Transform2D, eval_static_composition, import_image_copy, init_project_in_dir,
    sha256_bytes,
};
use zonda_render::{OffscreenGpu, RgbaImageBuffer, SceneRenderer, encode_png_bytes};
use zonda_time::Ticks;

const SIZE: u32 = 32;
const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

const UNIFORMS_WGSL: &str = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> params: EffectUniforms;
"#;

const PASS_THROUGH_WGSL: &str = r#"
@group(1) @binding(0)
var input_tex: texture_2d<f32>;

@group(1) @binding(1)
var input_sampler: sampler;

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let alpha = texel.a * params.control.y;
    return vec4<f32>(texel.rgb * alpha, alpha);
}
"#;

const CROSSFADE_WGSL: &str = r#"
@group(1) @binding(0)
var from_tex: texture_2d<f32>;

@group(1) @binding(1)
var to_tex: texture_2d<f32>;

@group(1) @binding(2)
var input_sampler: sampler;

@fragment
fn fs_transition(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let from_px = textureSample(from_tex, input_sampler, uv);
    let to_px = textureSample(to_tex, input_sampler, uv);
    let texel = mix(from_px, to_px, params.control.x);
    let alpha = texel.a * params.control.y;
    return vec4<f32>(texel.rgb * alpha, alpha);
}
"#;

fn solid_png(color: [u8; 4]) -> Vec<u8> {
    let pixels = color.repeat((SIZE * SIZE) as usize);
    let image = RgbaImageBuffer::new(SIZE, SIZE, pixels).expect("solid image");
    encode_png_bytes(&image).expect("encode png")
}

fn modified(path: &Path) -> SystemTime {
    let metadata = fs::metadata(path).expect("image metadata");
    metadata.modified().expect("modified time")
}

fn set_modified(path: &Path, time: SystemTime) {
    let file = File::options().write(true).open(path).expect("open image");
    file.set_modified(time).expect("set modified time");
}

/// Later than the current modification time by more than any file system rounds, so that a
/// replacement always has other metadata.
fn later(path: &Path) -> SystemTime {
    modified(path) + Duration::from_secs(5)
}

fn overwrite(path: &Path, color: [u8; 4]) {
    let time = later(path);
    fs::write(path, solid_png(color)).expect("overwrite image");
    set_modified(path, time);
}

fn replace_by_rename(path: &Path, color: [u8; 4]) {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, solid_png(color)).expect("write replacement");
    set_modified(&temporary, later(path));
    fs::rename(&temporary, path).expect("rename over image");
}

fn pass(kind: ShaderKind, body: &str) -> EvaluatedShaderPass {
    EvaluatedShaderPass {
        binding_id: "fx".to_string(),
        shader_id: "shader".to_string(),
        kind,
        source: ShaderSource::Inline {
            wgsl: format!("{UNIFORMS_WGSL}{body}"),
        },
        expected_sha256: None,
        uniform_params: [[0.0; 4]; 4],
    }
}

fn image(name: &str) -> EvaluatedImageLayer {
    EvaluatedImageLayer {
        layer_id: format!("layer-{name}"),
        media_id: format!("media-{name}"),
        asset_path: format!("assets/{name}.png"),
        source_width: SIZE,
        source_height: SIZE,
        transform: Transform2D {
            x: SIZE as f32 / 2.0,
            y: SIZE as f32 / 2.0,
            ..Transform2D::identity()
        },
        opacity: 1.0,
    }
}

fn filtered(name: &str, filters: usize) -> EvaluatedLayer {
    EvaluatedLayer::Filtered(Box::new(EvaluatedFilteredLayer {
        source: EvaluatedVisualSource::Image(image(name)),
        filters: vec![pass(ShaderKind::Filter, PASS_THROUGH_WGSL); filters],
    }))
}

fn transition(from: &str, to: &str, progress_bps: u16) -> EvaluatedLayer {
    let input = |name: &str| EvaluatedTransitionInput {
        source: EvaluatedVisualSource::Image(image(name)),
        filters: Vec::new(),
    };
    EvaluatedLayer::Transition(Box::new(EvaluatedTransitionLayer {
        transition_id: "crossfade".to_string(),
        from: input(from),
        to: input(to),
        shader: pass(ShaderKind::Transition, CROSSFADE_WGSL),
        overlap_start: Ticks::ZERO,
        overlap_duration: Ticks::from_seconds(1).expect("1s"),
        elapsed_ticks: Ticks::from_millis(i64::from(progress_bps) / 10).expect("elapsed"),
        progress_bps,
        progress: f32::from(progress_bps) / 10_000.0,
    }))
}

fn frame(layer: EvaluatedLayer) -> EvaluatedFrame {
    EvaluatedFrame {
        time: Ticks::ZERO,
        composition_id: "comp".to_string(),
        page_id: None,
        canvas_width: SIZE,
        canvas_height: SIZE,
        output_width: SIZE,
        output_height: SIZE,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![layer],
    }
}

/// Every way an image reaches the screen, each showing `assets/photo.png` only.
fn image_uses() -> [(&'static str, EvaluatedFrame); 5] {
    [
        ("image layer", EvaluatedLayer::Image(image("photo"))),
        ("filtered image", filtered("photo", 1)),
        ("image behind two filters", filtered("photo", 2)),
        ("outgoing image", transition("photo", "other", 0)),
        ("incoming image", transition("other", "photo", 10_000)),
    ]
    .map(|(name, layer)| (name, frame(layer)))
}

/// A Project folder with a red `photo.png` and a blue `other.png`.
fn project() -> (TempDir, PathBuf) {
    let project = TempDir::new().expect("project dir");
    let assets = project.path().join("assets");
    fs::create_dir(&assets).expect("assets dir");
    let photo = assets.join("photo.png");
    fs::write(&photo, solid_png(RED)).expect("write photo");
    fs::write(assets.join("other.png"), solid_png(BLUE)).expect("write other");
    (project, photo)
}

/// Asserts that all pixels of `image` have one color.
#[track_caller]
fn assert_solid(what: &str, image: &RgbaImageBuffer, color: [u8; 4]) {
    let (pixels, _) = image.pixels.as_chunks::<4>();
    let wrong = pixels.iter().find(|pixel| **pixel != color);
    assert_eq!(wrong, None, "{what}: expected only {color:?}");
}

/// Draws every use of the photo with one renderer, replaces the file, and draws the very same
/// frames again.
fn assert_replacement_shows(replace: fn(&Path, [u8; 4])) {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    for (name, frame) in image_uses() {
        let (project, photo) = project();
        let mut renderer = SceneRenderer::new();
        let mut render = || {
            gpu.render_frame_rgba(&mut renderer, project.path(), &frame)
                .expect("render frame")
        };
        assert_solid(name, &render(), RED);
        replace(&photo, GREEN);
        assert_solid(&format!("{name} once replaced"), &render(), GREEN);
        replace(&photo, BLUE);
        assert_solid(&format!("{name} replaced again"), &render(), BLUE);
    }
}

#[test]
fn an_image_overwritten_in_place_shows_its_new_pixels() {
    assert_replacement_shows(overwrite);
}

#[test]
fn an_image_replaced_by_rename_shows_its_new_pixels() {
    assert_replacement_shows(replace_by_rename);
}

#[test]
fn an_unchanged_or_only_touched_image_still_renders() {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    for (name, frame) in image_uses() {
        let (project, photo) = project();
        let mut renderer = SceneRenderer::new();
        let mut render = || {
            gpu.render_frame_rgba(&mut renderer, project.path(), &frame)
                .expect("render frame")
        };
        assert_solid(name, &render(), RED);
        assert_solid(&format!("{name} unchanged"), &render(), RED);
        set_modified(&photo, later(&photo));
        assert_solid(&format!("{name} touched"), &render(), RED);
    }
}

fn project_with_page(root: &TempDir) -> (PathBuf, Project) {
    let source = root.path().join("logo.png");
    fs::write(&source, solid_png(RED)).expect("write source");
    let (dir, mut project) = init_project_in_dir(
        &root.path().join("project"),
        "Relink",
        "2026-12-22T10:00:00Z",
    )
    .expect("init project");
    let media = import_image_copy(&dir, &source, "logo", Some("logo.png")).expect("import");
    project.media.insert(media.id.clone(), media);
    let layer = Layer {
        id: "logo-layer".to_string(),
        name: "Logo".to_string(),
        visible: true,
        locked: false,
        transform: image("logo").transform,
        opacity: 1.0,
        content: LayerKind::Image {
            media_id: "logo".to_string(),
        },
    };
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page".to_string(),
                    name: "Page".to_string(),
                    width: SIZE,
                    height: SIZE,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![layer],
                }],
            },
        },
    );
    (dir, project)
}

#[test]
fn a_relinked_image_shows_its_new_pixels_at_the_same_and_at_another_path() {
    let root = TempDir::new().expect("tempdir");
    let (dir, mut project) = project_with_page(&root);
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let mut render = |project: &Project| {
        let scene = eval_static_composition(project, "comp").expect("eval page");
        gpu.render_scene_rgba_with_guides(&mut renderer, &dir, &scene, None)
            .expect("render page")
    };
    assert_solid("imported", &render(&project), RED);

    let media = project.media.get("logo").expect("logo media").clone();
    let time = later(&dir.join(&media.asset_path));
    let mut relink = |path: &str, color| {
        let bytes = solid_png(color);
        let asset = dir.join(path);
        fs::write(&asset, &bytes).expect("write relinked image");
        set_modified(&asset, time);
        let mut relinked = media.clone();
        relinked.asset_path = path.to_string();
        relinked.sha256 = sha256_bytes(&bytes);
        relinked.size_bytes = bytes.len() as u64;
        project.media.insert(relinked.id.clone(), relinked);
        project.clone()
    };
    let same_path = relink(&media.asset_path, GREEN);
    assert_solid("relinked in place", &render(&same_path), GREEN);
    let other_path = relink("assets/logo-2.png", BLUE);
    assert_solid("relinked to another file", &render(&other_path), BLUE);
}

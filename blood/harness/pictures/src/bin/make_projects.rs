//! Generates the small project folders under `harness/pictures/projects/`.
//!
//! Run with `cargo run --release --locked --bin make_projects -- <projects-dir>` (or via
//! `harness/pictures/run --regenerate-projects`). Every asset comes from `tests/fixtures`,
//! `tests/fixtures/fonts`, or a tiny PNG generated here; the built-in WGSL shaders are read from
//! the frozen `crates/zonda-plugin/src/builtin.rs` so they cannot drift from the builtin pack.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use zonda_doc::{
    AppliedCaptionStyleRef, AppliedCaptionStylesExt, AppliedShaderEffectsExt, AudioClip,
    AudioTrack, CAPTION_STYLE_EXT_SCHEMA_VERSION, CaptionAnimationMode, CaptionEasing,
    CaptionOutlineStyle, CaptionPillScope, CaptionPillStyle, CaptionScaleCurve, CaptionShadowStyle,
    CaptionStyle, CaptionTrackStyle, Clip, ClipTransitionBinding, ColorRgba, Composition,
    CompositionKind, Deliverable, ExportFormat, GradientStop, Layer, LayerKind, Page, Project,
    ShaderAsset, ShaderFilterBinding, ShaderKind, ShaderParamSpec, ShaderParamValue, ShaderSource,
    ShapeFill, ShapeGeometry, ShapeLayer, ShapeStroke, TextAlignment, TextStyle, TimedShapeLayer,
    Timeline, Track, TrackKind, TranscriptDocument, TranscriptWord, Transform2D,
    init_project_in_dir, save_project_dir, save_transcript_asset, sha256_bytes,
    write_caption_styles_ext, write_shader_effects_ext,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zonda_time::{FrameRate, Rational, Ticks};

type R<T> = Result<T, String>;

const TIMESTAMP: &str = "2026-12-23T00:00:00Z";

fn ms(value: i64) -> Ticks {
    Ticks::from_millis(value).expect("valid milliseconds")
}

fn tf(x: f32, y: f32, scale_x: f32, scale_y: f32, rotation_deg: f32) -> Transform2D {
    Transform2D {
        x,
        y,
        scale_x,
        scale_y,
        rotation_deg,
    }
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> ColorRgba {
    ColorRgba::from_u8(r, g, b, a)
}

fn shape_layer(
    id: &str,
    name: &str,
    geometry: ShapeGeometry,
    fill: ShapeFill,
    stroke: Option<ShapeStroke>,
    transform: Transform2D,
    opacity: f32,
) -> Layer {
    Layer {
        id: id.to_string(),
        name: name.to_string(),
        visible: true,
        locked: false,
        opacity,
        transform,
        content: LayerKind::Shape(ShapeLayer {
            geometry,
            fill,
            stroke,
        }),
    }
}

fn image_layer(
    id: &str,
    name: &str,
    media_id: &str,
    transform: Transform2D,
    opacity: f32,
) -> Layer {
    Layer {
        id: id.to_string(),
        name: name.to_string(),
        visible: true,
        locked: false,
        opacity,
        transform,
        content: LayerKind::Image {
            media_id: media_id.to_string(),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn text_layer(
    id: &str,
    name: &str,
    text: &str,
    language: &str,
    family: &str,
    size: f32,
    weight: u16,
    color: ColorRgba,
    alignment: TextAlignment,
    max_width: Option<f32>,
    transform: Transform2D,
    opacity: f32,
) -> Layer {
    Layer {
        id: id.to_string(),
        name: name.to_string(),
        visible: true,
        locked: false,
        opacity,
        transform,
        content: LayerKind::Text {
            text: text.to_string(),
            language: language.to_string(),
            style: TextStyle {
                font_family: family.to_string(),
                font_size: size,
                font_weight: weight,
                color,
                alignment,
                max_width,
            },
        },
    }
}

fn new_project(root: &Path, name: &str, title: &str) -> R<(PathBuf, Project)> {
    let dir = root.join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("remove {}: {e}", dir.display()))?;
    }
    let (canonical, project) =
        init_project_in_dir(&dir, title, TIMESTAMP).map_err(|e| e.to_string())?;
    Ok((canonical, project))
}

fn save(dir: &Path, project: &Project) -> R<()> {
    save_project_dir(dir, project).map_err(|e| e.to_string())?;
    Ok(())
}

fn import_asset(
    project_dir: &Path,
    project: &mut Project,
    source: &Path,
    media_id: &str,
    file_name: &str,
) -> R<()> {
    let media = smart_media_import(
        project_dir,
        source,
        media_id,
        ImportOptions {
            asset_file_name: Some(file_name.to_string()),
            is_ai_generated: false,
        },
    )
    .map_err(|e| e.to_string())?;
    project.media.insert(media.id.clone(), media);
    Ok(())
}

fn make_png(
    gen_dir: &Path,
    name: &str,
    width: u32,
    height: u32,
    pixel: impl Fn(u32, u32) -> [u8; 4],
) -> R<PathBuf> {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            pixels.extend_from_slice(&pixel(x, y));
        }
    }
    let image = RgbaImageBuffer::new(width, height, pixels).map_err(|e| e.to_string())?;
    let bytes = encode_png_bytes(&image).map_err(|e| e.to_string())?;
    let path = gen_dir.join(name);
    fs::write(&path, bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

fn builtin_wgsl(const_name: &str) -> String {
    let source = include_str!("../../../../../crates/zonda-plugin/src/builtin.rs");
    let marker = format!("pub const {const_name}: &str = r#\"");
    let start = source.find(&marker).expect("builtin WGSL constant") + marker.len();
    let rest = &source[start..];
    let end = rest.find("\"#").expect("end of builtin raw string");
    rest[..end].to_string()
}

fn main() -> R<()> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or_else(|| "cannot find repo root".to_string())?
        .to_path_buf();
    let projects_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("projects"));
    fs::create_dir_all(&projects_dir).map_err(|e| e.to_string())?;
    let fixtures = repo_root.join("tests").join("fixtures");
    let gen_dir = projects_dir.join(".gen");
    if gen_dir.exists() {
        fs::remove_dir_all(&gen_dir).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(&gen_dir).map_err(|e| e.to_string())?;

    let checker = make_png(&gen_dir, "checker.png", 64, 48, |x, y| {
        if (x / 8 + y / 8) % 2 == 0 {
            [56, 189, 248, 255]
        } else {
            [30, 41, 59, 255]
        }
    })?;
    let gradient_alpha = make_png(&gen_dir, "gradient-alpha.png", 48, 48, |x, y| {
        let r = (40 + x * 4).min(255) as u8;
        let g = (90 + y * 3).min(255) as u8;
        let b = 210u8;
        let a = if x < 6 || x >= 42 || y < 6 || y >= 42 {
            64
        } else {
            255
        };
        [r, g, b, a]
    })?;
    let colors = make_png(&gen_dir, "colors.png", 64, 64, |x, y| {
        match (x < 32, y < 32) {
            (true, true) => [228, 64, 64, 255],
            (false, true) => [64, 196, 120, 255],
            (true, false) => [56, 120, 232, 255],
            (false, false) => [244, 200, 64, 255],
        }
    })?;
    let tile = make_png(&gen_dir, "tile.png", 48, 48, |x, y| {
        if x < 24 && y < 24 {
            [250, 204, 21, 255]
        } else if x >= 24 && y < 24 {
            [56, 189, 248, 255]
        } else if x < 24 {
            [244, 114, 182, 255]
        } else {
            [134, 239, 172, 255]
        }
    })?;
    let clip_a = make_png(&gen_dir, "clip-a.png", 128, 96, |x, y| {
        if x < 64 && y < 48 {
            [30, 110, 230, 255]
        } else if x >= 64 && y < 48 {
            [40, 180, 220, 255]
        } else if x < 64 {
            [70, 130, 220, 255]
        } else {
            [50, 160, 230, 255]
        }
    })?;
    let clip_b = make_png(&gen_dir, "clip-b.png", 128, 96, |x, y| {
        if x < 64 && y < 48 {
            [230, 50, 45, 255]
        } else if x >= 64 && y < 48 {
            [240, 175, 40, 255]
        } else if x < 64 {
            [220, 80, 70, 255]
        } else {
            [225, 130, 50, 255]
        }
    })?;

    make_shapes(&projects_dir).and_then(|_| {
        make_images(&projects_dir, &fixtures, &checker, &gradient_alpha)
            .and_then(|_| make_transforms(&projects_dir, &checker))
            .and_then(|_| make_pages(&projects_dir, &tile))
            .and_then(|_| make_text_scripts(&projects_dir))
            .and_then(|_| make_text_wrap(&projects_dir))
            .and_then(|_| make_project_font(&projects_dir, &fixtures))
            .and_then(|_| make_captions(&projects_dir))
            .and_then(|_| make_effects_filters(&projects_dir, &colors))
            .and_then(|_| make_effects_transitions(&projects_dir, &clip_a, &clip_b))
            .and_then(|_| make_guides(&projects_dir))
            .and_then(|_| make_video(&projects_dir, &fixtures))
            .and_then(|_| make_audio(&projects_dir, &fixtures))
    })?;

    let _ = fs::remove_dir_all(&gen_dir);
    cleanup_internals(&projects_dir)?;
    println!("wrote projects to {}", projects_dir.display());
    Ok(())
}

fn cleanup_internals(projects_dir: &Path) -> R<()> {
    for entry in fs::read_dir(projects_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.path().is_dir() {
            let internals = entry.path().join(".zonda");
            if internals.is_dir() {
                fs::remove_dir_all(internals).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

fn make_shapes(root: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "shapes", "Reference Shapes")?;
    let page = Page {
        id: "page-1".to_string(),
        name: "Shapes".to_string(),
        width: 320,
        height: 240,
        background: rgba(16, 20, 28, 255),
        layers: vec![
            shape_layer(
                "rect-square",
                "Rect square solid stroke",
                ShapeGeometry::Rect {
                    width: 70.0,
                    height: 50.0,
                    corner_radius: 0.0,
                },
                ShapeFill::Solid(rgba(249, 115, 22, 255)),
                Some(ShapeStroke {
                    color: rgba(248, 250, 252, 255),
                    width: 3.0,
                }),
                tf(64.0, 58.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            shape_layer(
                "rect-rounded-gradient",
                "Rounded rect linear gradient",
                ShapeGeometry::Rect {
                    width: 84.0,
                    height: 60.0,
                    corner_radius: 12.0,
                },
                ShapeFill::LinearGradient {
                    angle_deg: 30.0,
                    stops: vec![
                        GradientStop {
                            offset: 0.0,
                            color: rgba(239, 68, 68, 255),
                        },
                        GradientStop {
                            offset: 0.5,
                            color: rgba(250, 204, 21, 255),
                        },
                        GradientStop {
                            offset: 1.0,
                            color: rgba(59, 130, 246, 255),
                        },
                    ],
                },
                None,
                tf(180.0, 62.0, 1.0, 1.0, 12.0),
                0.95,
            ),
            shape_layer(
                "ellipse-gradient-stroke",
                "Ellipse gradient stroke",
                ShapeGeometry::Ellipse {
                    width: 76.0,
                    height: 54.0,
                },
                ShapeFill::LinearGradient {
                    angle_deg: 90.0,
                    stops: vec![
                        GradientStop {
                            offset: 0.0,
                            color: rgba(45, 212, 191, 255),
                        },
                        GradientStop {
                            offset: 1.0,
                            color: rgba(147, 51, 234, 255),
                        },
                    ],
                },
                Some(ShapeStroke {
                    color: rgba(226, 232, 240, 255),
                    width: 2.5,
                }),
                tf(70.0, 160.0, 1.0, 1.0, -15.0),
                0.9,
            ),
            shape_layer(
                "rect-solid-rounded",
                "Rounded rect solid",
                ShapeGeometry::Rect {
                    width: 54.0,
                    height: 54.0,
                    corner_radius: 8.0,
                },
                ShapeFill::Solid(rgba(34, 197, 94, 255)),
                None,
                tf(170.0, 155.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            shape_layer(
                "rect-outline-pill",
                "Pill outline only",
                ShapeGeometry::Rect {
                    width: 86.0,
                    height: 40.0,
                    corner_radius: 20.0,
                },
                ShapeFill::None,
                Some(ShapeStroke {
                    color: rgba(253, 224, 71, 255),
                    width: 4.0,
                }),
                tf(250.0, 205.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            shape_layer(
                "ellipse-ring",
                "Ellipse outline only",
                ShapeGeometry::Ellipse {
                    width: 52.0,
                    height: 52.0,
                },
                ShapeFill::None,
                Some(ShapeStroke {
                    color: rgba(103, 232, 249, 255),
                    width: 4.0,
                }),
                tf(60.0, 212.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            shape_layer(
                "line-diagonal",
                "Diagonal line stroke",
                ShapeGeometry::Line { x2: 64.0, y2: 32.0 },
                ShapeFill::None,
                Some(ShapeStroke {
                    color: rgba(74, 222, 128, 255),
                    width: 5.0,
                }),
                tf(270.0, 58.0, 1.0, 1.0, 25.0),
                1.0,
            ),
            shape_layer(
                "line-rotated",
                "Rotated line",
                ShapeGeometry::Line { x2: 40.0, y2: 0.0 },
                ShapeFill::None,
                Some(ShapeStroke {
                    color: rgba(248, 250, 252, 255),
                    width: 3.0,
                }),
                tf(258.0, 148.0, 1.0, 1.0, 45.0),
                0.8,
            ),
        ],
    };
    project.compositions.insert(
        "shapes".to_string(),
        Composition {
            id: "shapes".to_string(),
            name: "Shapes".to_string(),
            body: CompositionKind::Static { pages: vec![page] },
        },
    );
    save(&dir, &project)
}

fn make_images(root: &Path, fixtures: &Path, checker: &Path, gradient_alpha: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "images", "Reference Images")?;
    import_asset(&dir, &mut project, checker, "checker-png", "checker.png")?;
    import_asset(
        &dir,
        &mut project,
        gradient_alpha,
        "gradient-alpha",
        "gradient-alpha.png",
    )?;
    import_asset(
        &dir,
        &mut project,
        &fixtures.join("a2_sample_quad.png"),
        "quad-png",
        "quad.png",
    )?;
    import_asset(
        &dir,
        &mut project,
        &fixtures.join("image_quad.jpg"),
        "quad-jpg",
        "quad.jpg",
    )?;
    import_asset(
        &dir,
        &mut project,
        &fixtures.join("image_quad.webp"),
        "quad-webp",
        "quad.webp",
    )?;
    import_asset(
        &dir,
        &mut project,
        &fixtures.join("image_quad.bmp"),
        "quad-bmp",
        "quad.bmp",
    )?;
    let page = Page {
        id: "page-1".to_string(),
        name: "Images".to_string(),
        width: 340,
        height: 220,
        background: rgba(14, 18, 26, 255),
        layers: vec![
            image_layer(
                "checker",
                "Checker PNG",
                "checker-png",
                tf(75.0, 62.0, 1.4, 1.4, 0.0),
                1.0,
            ),
            image_layer(
                "gradient-alpha",
                "Gradient with alpha",
                "gradient-alpha",
                tf(190.0, 62.0, 1.3, 1.3, 0.0),
                0.9,
            ),
            image_layer(
                "quad-png",
                "Fixture PNG",
                "quad-png",
                tf(300.0, 60.0, 1.2, 1.2, 0.0),
                1.0,
            ),
            image_layer(
                "quad-jpg",
                "Fixture JPEG",
                "quad-jpg",
                tf(100.0, 145.0, 4.5, 4.5, 0.0),
                1.0,
            ),
            image_layer(
                "quad-webp",
                "Fixture WebP",
                "quad-webp",
                tf(240.0, 145.0, 4.5, 4.5, 0.0),
                1.0,
            ),
            image_layer(
                "quad-bmp",
                "Fixture BMP",
                "quad-bmp",
                tf(170.0, 195.0, 4.5, 4.5, 0.0),
                1.0,
            ),
        ],
    };
    project.compositions.insert(
        "images".to_string(),
        Composition {
            id: "images".to_string(),
            name: "Images".to_string(),
            body: CompositionKind::Static { pages: vec![page] },
        },
    );
    save(&dir, &project)
}

fn make_transforms(root: &Path, checker: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "transforms", "Reference Transforms")?;
    import_asset(&dir, &mut project, checker, "checker-png", "checker.png")?;
    let page = Page {
        id: "page-1".to_string(),
        name: "Transforms".to_string(),
        width: 320,
        height: 240,
        background: rgba(20, 22, 30, 255),
        layers: vec![
            image_layer(
                "layer-image",
                "Rotated scaled image",
                "checker-png",
                tf(120.0, 95.0, 1.7, 0.85, 27.5),
                0.72,
            ),
            shape_layer(
                "layer-shape",
                "Rotated scaled shape",
                ShapeGeometry::Rect {
                    width: 88.0,
                    height: 56.0,
                    corner_radius: 14.0,
                },
                ShapeFill::LinearGradient {
                    angle_deg: 42.0,
                    stops: vec![
                        GradientStop {
                            offset: 0.0,
                            color: rgba(56, 189, 248, 255),
                        },
                        GradientStop {
                            offset: 1.0,
                            color: rgba(244, 114, 182, 255),
                        },
                    ],
                },
                Some(ShapeStroke {
                    color: rgba(248, 250, 252, 255),
                    width: 2.0,
                }),
                tf(220.0, 105.0, 1.15, 0.8, -33.25),
                0.55,
            ),
            shape_layer(
                "layer-mirror",
                "Mirrored ellipse",
                ShapeGeometry::Ellipse {
                    width: 52.0,
                    height: 40.0,
                },
                ShapeFill::Solid(rgba(96, 165, 250, 255)),
                None,
                tf(75.0, 180.0, -1.0, 1.25, 18.0),
                0.6,
            ),
            text_layer(
                "layer-text",
                "Rotated text",
                "Rotated\n& scaled",
                "en",
                "sans-serif",
                22.0,
                700,
                rgba(248, 250, 252, 255),
                TextAlignment::Center,
                None,
                tf(170.0, 185.0, 0.9, 1.1, -8.5),
                0.85,
            ),
        ],
    };
    project.compositions.insert(
        "transforms".to_string(),
        Composition {
            id: "transforms".to_string(),
            name: "Transforms".to_string(),
            body: CompositionKind::Static { pages: vec![page] },
        },
    );
    save(&dir, &project)
}

fn make_pages(root: &Path, tile: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "pages", "Reference Pages")?;
    import_asset(&dir, &mut project, tile, "tile-png", "tile.png")?;
    let page1 = Page {
        id: "page-1".to_string(),
        name: "Page One".to_string(),
        width: 240,
        height: 160,
        background: rgba(18, 24, 38, 255),
        layers: vec![
            shape_layer(
                "p1-rect",
                "Page 1 Rect",
                ShapeGeometry::Rect {
                    width: 90.0,
                    height: 60.0,
                    corner_radius: 12.0,
                },
                ShapeFill::Solid(rgba(56, 189, 248, 255)),
                Some(ShapeStroke {
                    color: rgba(248, 250, 252, 255),
                    width: 2.0,
                }),
                tf(80.0, 80.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            image_layer(
                "p1-tile",
                "Page 1 Tile",
                "tile-png",
                tf(175.0, 80.0, 1.0, 1.0, 10.0),
                0.9,
            ),
        ],
    };
    let page2 = Page {
        id: "page-2".to_string(),
        name: "Page Two".to_string(),
        width: 240,
        height: 160,
        background: rgba(38, 18, 30, 255),
        layers: vec![text_layer(
            "p2-text",
            "Page 2 Text",
            "Page Two\nSecond Page",
            "en",
            "serif",
            24.0,
            700,
            rgba(248, 250, 252, 255),
            TextAlignment::Center,
            Some(190.0),
            tf(120.0, 80.0, 1.0, 1.0, 0.0),
            1.0,
        )],
    };
    let page3 = Page {
        id: "page-3".to_string(),
        name: "Page Three".to_string(),
        width: 240,
        height: 160,
        background: rgba(18, 34, 26, 255),
        layers: vec![
            shape_layer(
                "p3-ellipse",
                "Page 3 Ellipse",
                ShapeGeometry::Ellipse {
                    width: 110.0,
                    height: 70.0,
                },
                ShapeFill::LinearGradient {
                    angle_deg: 0.0,
                    stops: vec![
                        GradientStop {
                            offset: 0.0,
                            color: rgba(250, 204, 21, 255),
                        },
                        GradientStop {
                            offset: 1.0,
                            color: rgba(239, 68, 68, 255),
                        },
                    ],
                },
                None,
                tf(120.0, 80.0, 1.0, 1.0, 0.0),
                0.9,
            ),
            shape_layer(
                "p3-line",
                "Page 3 Line",
                ShapeGeometry::Line { x2: 140.0, y2: 0.0 },
                ShapeFill::None,
                Some(ShapeStroke {
                    color: rgba(248, 250, 252, 255),
                    width: 3.0,
                }),
                tf(120.0, 80.0, 1.0, 1.0, 20.0),
                0.8,
            ),
        ],
    };
    project.compositions.insert(
        "pages".to_string(),
        Composition {
            id: "pages".to_string(),
            name: "Three Pages".to_string(),
            body: CompositionKind::Static {
                pages: vec![page1, page2, page3],
            },
        },
    );
    project.deliverables.insert(
        "deliverable".to_string(),
        Deliverable {
            id: "deliverable".to_string(),
            name: "Pages PNG".to_string(),
            composition_id: "pages".to_string(),
            format: ExportFormat::Png,
            width: 240,
            height: 160,
            copy_docs: Vec::new(),
        },
    );
    save(&dir, &project)
}

fn make_text_scripts(root: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "text-scripts", "Reference Text Scripts")?;
    let page = Page {
        id: "page-1".to_string(),
        name: "Text Scripts".to_string(),
        width: 640,
        height: 460,
        background: rgba(22, 26, 36, 255),
        layers: vec![
            text_layer(
                "text-en",
                "English start",
                "Zonda Studio rebuilds the editor in Blood, one layer at a time.",
                "en",
                "sans-serif",
                24.0,
                400,
                rgba(226, 232, 240, 255),
                TextAlignment::Start,
                Some(280.0),
                tf(170.0, 60.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "text-es",
                "Spanish center",
                "¡Diseño español rápido! ¿Quién? áéíóúñ¿¡",
                "es",
                "serif",
                22.0,
                700,
                rgba(253, 230, 138, 255),
                TextAlignment::Center,
                Some(260.0),
                tf(470.0, 70.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "text-el",
                "Greek left",
                "Ελληνικά γράμματα: Καλημέρα κόσμε, ζωγραφική και κίνηση.",
                "el",
                "sans-serif",
                20.0,
                400,
                rgba(165, 243, 252, 255),
                TextAlignment::Left,
                Some(280.0),
                tf(170.0, 160.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "text-ru",
                "Cyrillic right",
                "Кириллица: быстрая коричневая лиса прыгает через ленивую собаку.",
                "ru",
                "serif",
                22.0,
                700,
                rgba(251, 182, 206, 255),
                TextAlignment::Right,
                Some(280.0),
                tf(470.0, 170.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "text-he",
                "Hebrew end",
                "שלום עולם — עברית נבדקת כאן",
                "he",
                "sans-serif",
                22.0,
                400,
                rgba(187, 247, 208, 255),
                TextAlignment::End,
                Some(260.0),
                tf(470.0, 270.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "text-mono",
                "Mono explicit lines",
                "Line one\nLine two\r\nLine three",
                "en",
                "monospace",
                18.0,
                400,
                rgba(248, 250, 252, 255),
                TextAlignment::Center,
                None,
                tf(320.0, 335.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "text-symbols",
                "Symbols and punctuation",
                "Symbols: ∑ ∫ √ ∞ ≠ ≤ ≥ → ← ↔ — “quotes” ‘apostrophes’",
                "en",
                "sans-serif",
                18.0,
                400,
                rgba(253, 224, 71, 255),
                TextAlignment::Start,
                Some(300.0),
                tf(170.0, 395.0, 1.0, 1.0, 0.0),
                1.0,
            ),
        ],
    };
    project.compositions.insert(
        "text-scripts".to_string(),
        Composition {
            id: "text-scripts".to_string(),
            name: "Text Scripts".to_string(),
            body: CompositionKind::Static { pages: vec![page] },
        },
    );
    save(&dir, &project)
}

fn make_text_wrap(root: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "text-wrap", "Reference Text Wrap")?;
    let page = Page {
        id: "page-1".to_string(),
        name: "Text Wrap".to_string(),
        width: 520,
        height: 470,
        background: rgba(20, 22, 34, 255),
        layers: vec![
            text_layer(
                "wrap-narrow",
                "Narrow left wrap",
                "The quick brown fox jumps over the lazy dog while Zonda wraps this paragraph exactly.",
                "en",
                "sans-serif",
                20.0,
                400,
                rgba(248, 250, 252, 255),
                TextAlignment::Left,
                Some(160.0),
                tf(150.0, 65.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "wrap-center",
                "Centered wrap bold",
                "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu.",
                "en",
                "serif",
                22.0,
                700,
                rgba(253, 230, 138, 255),
                TextAlignment::Center,
                Some(200.0),
                tf(380.0, 75.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "wrap-longword",
                "Long word wrap",
                "Supercalifragilisticexpialidocious unbreakable-token-1234567890 tail",
                "en",
                "sans-serif",
                18.0,
                400,
                rgba(147, 197, 253, 255),
                TextAlignment::Start,
                Some(150.0),
                tf(140.0, 195.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "explicit-newlines",
                "Explicit newlines",
                "first line\nsecond line is longer\n\nfourth after blank\nlast line",
                "en",
                "sans-serif",
                18.0,
                700,
                rgba(251, 207, 232, 255),
                TextAlignment::Center,
                Some(220.0),
                tf(380.0, 220.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "wrap-right",
                "Right wrap",
                "Right aligned wrapped text must preserve every line break exactly as shaped by Parley.",
                "en",
                "serif",
                20.0,
                400,
                rgba(187, 247, 208, 255),
                TextAlignment::Right,
                Some(210.0),
                tf(370.0, 355.0, 1.0, 1.0, 0.0),
                1.0,
            ),
        ],
    };
    project.compositions.insert(
        "text-wrap".to_string(),
        Composition {
            id: "text-wrap".to_string(),
            name: "Text Wrap".to_string(),
            body: CompositionKind::Static { pages: vec![page] },
        },
    );
    save(&dir, &project)
}

fn make_project_font(root: &Path, fixtures: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "project-font", "Reference Project Font")?;
    let fonts = fixtures.join("fonts");
    import_asset(
        &dir,
        &mut project,
        &fonts.join("zonda-fixture-block.ttf"),
        "fixture-block",
        "fixture-block.ttf",
    )?;
    import_asset(
        &dir,
        &mut project,
        &fonts.join("zonda-fixture-slab.otf"),
        "fixture-slab",
        "fixture-slab.otf",
    )?;
    let page = Page {
        id: "page-1".to_string(),
        name: "Project Font".to_string(),
        width: 300,
        height: 140,
        background: rgba(18, 22, 32, 255),
        layers: vec![
            text_layer(
                "font-block",
                "Fixture block text",
                "ZONDA BLOX 123",
                "en",
                "Zonda Fixture Block",
                24.0,
                400,
                rgba(248, 250, 252, 255),
                TextAlignment::Center,
                Some(240.0),
                tf(150.0, 45.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "font-slab",
                "Fixture slab text",
                "Slab 456",
                "en",
                "Zonda Fixture Slab",
                22.0,
                400,
                rgba(253, 224, 71, 255),
                TextAlignment::Center,
                Some(240.0),
                tf(150.0, 100.0, 1.0, 1.0, 0.0),
                1.0,
            ),
        ],
    };
    project.compositions.insert(
        "project-font".to_string(),
        Composition {
            id: "project-font".to_string(),
            name: "Project Font".to_string(),
            body: CompositionKind::Static { pages: vec![page] },
        },
    );
    save(&dir, &project)
}

fn caption_style(mode: CaptionAnimationMode) -> CaptionStyle {
    match mode {
        CaptionAnimationMode::Karaoke => CaptionStyle {
            mode,
            font_family: "Liberation Sans".to_string(),
            font_size: Some(26.0),
            font_weight: 700,
            active_font_weight: 700,
            alignment: TextAlignment::Center,
            max_width: Some(360.0),
            max_words_per_line: 4,
            max_gap_ticks: None,
            base_color: rgba(248, 250, 252, 255),
            active_color: rgba(250, 204, 21, 255),
            spoken_color: rgba(253, 224, 71, 255),
            scale_curve: CaptionScaleCurve {
                base_scale: 1.0,
                peak_scale: 1.06,
                settle_scale: 1.03,
                peak_at: 0.30,
                easing: CaptionEasing::EaseOutCubic,
            },
            background_pill: Some(CaptionPillStyle {
                scope: CaptionPillScope::Phrase,
                color: rgba(15, 23, 42, 220),
                padding_x: 12.0,
                padding_y: 6.0,
                corner_radius: 10.0,
            }),
            outline: Some(CaptionOutlineStyle {
                color: rgba(10, 14, 26, 255),
                width_px: 2.0,
            }),
            shadow: Some(CaptionShadowStyle {
                color: rgba(0, 0, 0, 180),
                offset_x: 0.0,
                offset_y: 2.0,
                blur_px: 2.0,
            }),
        },
        CaptionAnimationMode::WordHighlight => CaptionStyle {
            mode,
            font_family: "Liberation Sans".to_string(),
            font_size: Some(26.0),
            font_weight: 700,
            active_font_weight: 700,
            alignment: TextAlignment::Center,
            max_width: Some(360.0),
            max_words_per_line: 4,
            max_gap_ticks: None,
            base_color: rgba(241, 245, 249, 255),
            active_color: rgba(255, 255, 255, 255),
            spoken_color: rgba(241, 245, 249, 255),
            scale_curve: CaptionScaleCurve {
                base_scale: 1.0,
                peak_scale: 1.08,
                settle_scale: 1.05,
                peak_at: 0.25,
                easing: CaptionEasing::EaseOutCubic,
            },
            background_pill: Some(CaptionPillStyle {
                scope: CaptionPillScope::ActiveWord,
                color: rgba(230, 45, 58, 235),
                padding_x: 8.0,
                padding_y: 4.0,
                corner_radius: 8.0,
            }),
            outline: Some(CaptionOutlineStyle {
                color: rgba(10, 14, 26, 255),
                width_px: 2.0,
            }),
            shadow: Some(CaptionShadowStyle {
                color: rgba(0, 0, 0, 180),
                offset_x: 0.0,
                offset_y: 2.0,
                blur_px: 2.0,
            }),
        },
        CaptionAnimationMode::Pop => CaptionStyle {
            mode,
            font_family: "Liberation Sans".to_string(),
            font_size: Some(26.0),
            font_weight: 700,
            active_font_weight: 700,
            alignment: TextAlignment::Center,
            max_width: Some(360.0),
            max_words_per_line: 4,
            max_gap_ticks: None,
            base_color: rgba(255, 255, 255, 255),
            active_color: rgba(56, 189, 248, 255),
            spoken_color: rgba(203, 213, 225, 255),
            scale_curve: CaptionScaleCurve {
                base_scale: 1.0,
                peak_scale: 1.32,
                settle_scale: 1.14,
                peak_at: 0.28,
                easing: CaptionEasing::SpringPop,
            },
            background_pill: Some(CaptionPillStyle {
                scope: CaptionPillScope::ActiveWord,
                color: rgba(30, 27, 75, 224),
                padding_x: 10.0,
                padding_y: 5.0,
                corner_radius: 10.0,
            }),
            outline: Some(CaptionOutlineStyle {
                color: rgba(9, 13, 22, 255),
                width_px: 3.0,
            }),
            shadow: Some(CaptionShadowStyle {
                color: rgba(0, 0, 0, 204),
                offset_x: 0.0,
                offset_y: 3.0,
                blur_px: 3.0,
            }),
        },
    }
}

fn make_captions(root: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "captions", "Reference Captions")?;
    let words_ms = [
        ("Zonda", 0i64, 500i64),
        ("makes", 500, 1000),
        ("captions", 1000, 1500),
        ("shine!", 1500, 2000),
    ];
    let transcript_words: Vec<TranscriptWord> = words_ms
        .iter()
        .enumerate()
        .map(|(index, (text, start, end))| TranscriptWord {
            index: index as u32,
            text: (*text).to_string(),
            start: ms(*start),
            end: ms(*end),
            confidence_bps: Some(9_900),
        })
        .collect();
    let transcript = TranscriptDocument {
        schema_version: 1,
        id: "tx-en".to_string(),
        source_media_id: None,
        language: "en".to_string(),
        words: transcript_words.clone(),
    };
    let asset = save_transcript_asset(&dir, &transcript, None).map_err(|e| e.to_string())?;
    project.transcripts.insert(asset.id.clone(), asset.clone());

    let modes = [
        (
            "karaoke",
            "Animated Captions Karaoke",
            CaptionAnimationMode::Karaoke,
        ),
        (
            "word-highlight",
            "Animated Captions Word Highlight",
            CaptionAnimationMode::WordHighlight,
        ),
        ("pop", "Animated Captions Pop", CaptionAnimationMode::Pop),
    ];
    let mut tracks = BTreeMap::new();
    for (comp_id, comp_name, mode) in modes {
        let clips: Vec<Clip> = words_ms
            .iter()
            .enumerate()
            .map(|(index, (text, start, end))| Clip {
                id: format!("cap-{index}"),
                name: (*text).to_string(),
                media_id: asset.id.clone(),
                timeline_in: ms(*start),
                duration: ms(*end - *start),
                source_in: ms(*start),
                playback_rate: Rational::ONE,
                opacity: 1.0,
                transform: tf(240.0, 205.0, 1.0, 1.0, 0.0),
            })
            .collect();
        project.compositions.insert(
            comp_id.to_string(),
            Composition {
                id: comp_id.to_string(),
                name: comp_name.to_string(),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width: 480,
                        height: 270,
                        background: rgba(18, 24, 38, 255),
                        frame_rate: FrameRate::FPS_30,
                        duration: ms(3000),
                        tracks: vec![Track {
                            id: "captions".to_string(),
                            name: "Captions".to_string(),
                            kind: TrackKind::Caption,
                            visible: true,
                            clips,
                        }],
                    },
                },
            },
        );
        let mut comp_tracks = BTreeMap::new();
        comp_tracks.insert(
            "captions".to_string(),
            CaptionTrackStyle {
                track_style: Some(AppliedCaptionStyleRef {
                    preset_id: None,
                    plugin_id: None,
                    style: caption_style(mode),
                }),
                clip_styles: BTreeMap::new(),
            },
        );
        tracks.insert(comp_id.to_string(), comp_tracks);
    }
    write_caption_styles_ext(
        &mut project,
        &AppliedCaptionStylesExt {
            schema_version: CAPTION_STYLE_EXT_SCHEMA_VERSION,
            tracks,
        },
    )
    .map_err(|e| e.to_string())?;
    save(&dir, &project)
}

fn color_grade_asset() -> ShaderAsset {
    let wgsl = builtin_wgsl("BUILTIN_COLOR_GRADE_WGSL");
    let sha = sha256_bytes(wgsl.as_bytes());
    ShaderAsset {
        id: "color-grade".to_string(),
        name: "Color Grade & Tint".to_string(),
        kind: ShaderKind::Filter,
        source: ShaderSource::Inline { wgsl },
        sha256: Some(sha),
        params: vec![
            ShaderParamSpec {
                name: "tint".to_string(),
                slot: 0,
                component: 0,
                default: ShaderParamValue::Color(rgba(255, 255, 255, 255)),
                min: Some(0.0),
                max: Some(1.0),
            },
            ShaderParamSpec {
                name: "brightness".to_string(),
                slot: 1,
                component: 0,
                default: ShaderParamValue::Float(0.0),
                min: Some(-1.0),
                max: Some(1.0),
            },
            ShaderParamSpec {
                name: "contrast".to_string(),
                slot: 1,
                component: 1,
                default: ShaderParamValue::Float(1.0),
                min: Some(0.0),
                max: Some(4.0),
            },
            ShaderParamSpec {
                name: "saturation".to_string(),
                slot: 1,
                component: 2,
                default: ShaderParamValue::Float(1.0),
                min: Some(0.0),
                max: Some(4.0),
            },
            ShaderParamSpec {
                name: "tint_strength".to_string(),
                slot: 1,
                component: 3,
                default: ShaderParamValue::Float(0.0),
                min: Some(0.0),
                max: Some(1.0),
            },
        ],
    }
}

fn vignette_asset() -> ShaderAsset {
    let wgsl = builtin_wgsl("BUILTIN_VIGNETTE_WGSL");
    let sha = sha256_bytes(wgsl.as_bytes());
    ShaderAsset {
        id: "vignette".to_string(),
        name: "Radial Vignette".to_string(),
        kind: ShaderKind::Filter,
        source: ShaderSource::Inline { wgsl },
        sha256: Some(sha),
        params: vec![
            ShaderParamSpec {
                name: "strength".to_string(),
                slot: 0,
                component: 0,
                default: ShaderParamValue::Float(0.6),
                min: Some(0.0),
                max: Some(1.0),
            },
            ShaderParamSpec {
                name: "radius".to_string(),
                slot: 0,
                component: 1,
                default: ShaderParamValue::Float(0.75),
                min: Some(0.05),
                max: Some(1.5),
            },
            ShaderParamSpec {
                name: "softness".to_string(),
                slot: 0,
                component: 2,
                default: ShaderParamValue::Float(0.45),
                min: Some(0.01),
                max: Some(1.5),
            },
            ShaderParamSpec {
                name: "color".to_string(),
                slot: 1,
                component: 0,
                default: ShaderParamValue::Color(rgba(0, 0, 0, 255)),
                min: Some(0.0),
                max: Some(1.0),
            },
        ],
    }
}

fn crossfade_asset() -> ShaderAsset {
    let wgsl = builtin_wgsl("BUILTIN_CROSSFADE_WGSL");
    let sha = sha256_bytes(wgsl.as_bytes());
    ShaderAsset {
        id: "crossfade".to_string(),
        name: "Crossfade Transition".to_string(),
        kind: ShaderKind::Transition,
        source: ShaderSource::Inline { wgsl },
        sha256: Some(sha),
        params: Vec::new(),
    }
}

fn wipe_asset() -> ShaderAsset {
    let wgsl = builtin_wgsl("BUILTIN_WIPE_HORIZONTAL_WGSL");
    let sha = sha256_bytes(wgsl.as_bytes());
    ShaderAsset {
        id: "wipe-horizontal".to_string(),
        name: "Horizontal Wipe Transition".to_string(),
        kind: ShaderKind::Transition,
        source: ShaderSource::Inline { wgsl },
        sha256: Some(sha),
        params: vec![ShaderParamSpec {
            name: "softness".to_string(),
            slot: 0,
            component: 0,
            default: ShaderParamValue::Float(0.02),
            min: Some(0.0),
            max: Some(0.5),
        }],
    }
}

fn make_effects_filters(root: &Path, colors: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "effects-filters", "Reference Built-in Filters")?;
    import_asset(&dir, &mut project, colors, "colors-img", "colors.png")?;
    let page = Page {
        id: "page-1".to_string(),
        name: "Filters".to_string(),
        width: 320,
        height: 240,
        background: rgba(12, 16, 24, 255),
        layers: vec![
            image_layer(
                "filtered-warm",
                "Color graded colors",
                "colors-img",
                tf(82.0, 95.0, 1.15, 1.15, 0.0),
                1.0,
            ),
            shape_layer(
                "filtered-vignette",
                "Vignette on shape",
                ShapeGeometry::Rect {
                    width: 100.0,
                    height: 80.0,
                    corner_radius: 16.0,
                },
                ShapeFill::LinearGradient {
                    angle_deg: 25.0,
                    stops: vec![
                        GradientStop {
                            offset: 0.0,
                            color: rgba(56, 189, 248, 255),
                        },
                        GradientStop {
                            offset: 1.0,
                            color: rgba(244, 114, 182, 255),
                        },
                    ],
                },
                Some(ShapeStroke {
                    color: rgba(248, 250, 252, 255),
                    width: 2.0,
                }),
                tf(230.0, 100.0, 1.0, 1.0, 10.0),
                1.0,
            ),
            image_layer(
                "filtered-chain",
                "Chained color grade and vignette",
                "colors-img",
                tf(160.0, 185.0, 0.9, 0.9, 0.0),
                1.0,
            ),
        ],
    };
    project.compositions.insert(
        "filters".to_string(),
        Composition {
            id: "filters".to_string(),
            name: "Built-in Filters".to_string(),
            body: CompositionKind::Static { pages: vec![page] },
        },
    );
    let mut ext = AppliedShaderEffectsExt::default();
    ext.shaders
        .insert("color-grade".to_string(), color_grade_asset());
    ext.shaders.insert("vignette".to_string(), vignette_asset());
    let layers = ext
        .layer_filters
        .entry("filters".to_string())
        .or_default()
        .entry("page-1".to_string())
        .or_default();
    layers.insert(
        "filtered-warm".to_string(),
        vec![ShaderFilterBinding {
            id: "fx-warm".to_string(),
            shader_id: "color-grade".to_string(),
            enabled: true,
            params: BTreeMap::from([
                (
                    "tint".to_string(),
                    ShaderParamValue::Color(rgba(255, 140, 40, 255)),
                ),
                ("brightness".to_string(), ShaderParamValue::Float(0.12)),
                ("contrast".to_string(), ShaderParamValue::Float(1.15)),
                ("saturation".to_string(), ShaderParamValue::Float(0.85)),
                ("tint_strength".to_string(), ShaderParamValue::Float(0.75)),
            ]),
        }],
    );
    layers.insert(
        "filtered-vignette".to_string(),
        vec![ShaderFilterBinding {
            id: "fx-vignette".to_string(),
            shader_id: "vignette".to_string(),
            enabled: true,
            params: BTreeMap::from([
                ("strength".to_string(), ShaderParamValue::Float(0.75)),
                ("radius".to_string(), ShaderParamValue::Float(0.55)),
                ("softness".to_string(), ShaderParamValue::Float(0.35)),
                (
                    "color".to_string(),
                    ShaderParamValue::Color(rgba(20, 0, 40, 255)),
                ),
            ]),
        }],
    );
    layers.insert(
        "filtered-chain".to_string(),
        vec![
            ShaderFilterBinding {
                id: "fx-chain-grade".to_string(),
                shader_id: "color-grade".to_string(),
                enabled: true,
                params: BTreeMap::from([
                    (
                        "tint".to_string(),
                        ShaderParamValue::Color(rgba(80, 140, 255, 255)),
                    ),
                    ("brightness".to_string(), ShaderParamValue::Float(-0.05)),
                    ("contrast".to_string(), ShaderParamValue::Float(1.3)),
                    ("saturation".to_string(), ShaderParamValue::Float(1.2)),
                    ("tint_strength".to_string(), ShaderParamValue::Float(0.4)),
                ]),
            },
            ShaderFilterBinding {
                id: "fx-chain-vignette".to_string(),
                shader_id: "vignette".to_string(),
                enabled: true,
                params: BTreeMap::from([
                    ("strength".to_string(), ShaderParamValue::Float(0.5)),
                    ("radius".to_string(), ShaderParamValue::Float(0.8)),
                    ("softness".to_string(), ShaderParamValue::Float(0.2)),
                ]),
            },
        ],
    );
    write_shader_effects_ext(&mut project, &ext).map_err(|e| e.to_string())?;
    save(&dir, &project)
}

fn make_effects_transitions(root: &Path, clip_a: &Path, clip_b: &Path) -> R<()> {
    let (dir, mut project) = new_project(
        root,
        "effects-transitions",
        "Reference Built-in Transitions",
    )?;
    import_asset(&dir, &mut project, clip_a, "clip-a-img", "clip_a.png")?;
    import_asset(&dir, &mut project, clip_b, "clip-b-img", "clip_b.png")?;
    for comp_id in ["crossfade", "wipe"] {
        project.compositions.insert(
            comp_id.to_string(),
            Composition {
                id: comp_id.to_string(),
                name: format!("Built-in {comp_id}"),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width: 256,
                        height: 192,
                        background: rgba(10, 12, 18, 255),
                        frame_rate: FrameRate::FPS_30,
                        duration: ms(2000),
                        tracks: vec![
                            Track {
                                id: "track-a".to_string(),
                                name: "Track A".to_string(),
                                kind: TrackKind::Overlay,
                                visible: true,
                                clips: vec![Clip {
                                    id: "clip-a".to_string(),
                                    name: "Clip A".to_string(),
                                    media_id: "clip-a-img".to_string(),
                                    timeline_in: ms(0),
                                    duration: ms(1500),
                                    source_in: Ticks::ZERO,
                                    playback_rate: Rational::ONE,
                                    opacity: 1.0,
                                    transform: tf(128.0, 96.0, 2.0, 2.0, 0.0),
                                }],
                            },
                            Track {
                                id: "track-b".to_string(),
                                name: "Track B".to_string(),
                                kind: TrackKind::Overlay,
                                visible: true,
                                clips: vec![Clip {
                                    id: "clip-b".to_string(),
                                    name: "Clip B".to_string(),
                                    media_id: "clip-b-img".to_string(),
                                    timeline_in: ms(500),
                                    duration: ms(1500),
                                    source_in: Ticks::ZERO,
                                    playback_rate: Rational::ONE,
                                    opacity: 1.0,
                                    transform: tf(128.0, 96.0, 2.0, 2.0, 0.0),
                                }],
                            },
                        ],
                    },
                },
            },
        );
    }
    let mut ext = AppliedShaderEffectsExt::default();
    ext.shaders
        .insert("crossfade".to_string(), crossfade_asset());
    ext.shaders
        .insert("wipe-horizontal".to_string(), wipe_asset());
    ext.transitions.insert(
        "crossfade".to_string(),
        vec![ClipTransitionBinding {
            id: "tr-crossfade".to_string(),
            from_track_id: "track-a".to_string(),
            from_clip_id: "clip-a".to_string(),
            to_track_id: "track-b".to_string(),
            to_clip_id: "clip-b".to_string(),
            shader_id: "crossfade".to_string(),
            enabled: true,
            params: BTreeMap::new(),
        }],
    );
    ext.transitions.insert(
        "wipe".to_string(),
        vec![ClipTransitionBinding {
            id: "tr-wipe".to_string(),
            from_track_id: "track-a".to_string(),
            from_clip_id: "clip-a".to_string(),
            to_track_id: "track-b".to_string(),
            to_clip_id: "clip-b".to_string(),
            shader_id: "wipe-horizontal".to_string(),
            enabled: true,
            params: BTreeMap::from([("softness".to_string(), ShaderParamValue::Float(0.12))]),
        }],
    );
    write_shader_effects_ext(&mut project, &ext).map_err(|e| e.to_string())?;
    save(&dir, &project)
}

fn make_guides(root: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "guides", "Reference Guides")?;
    let page = Page {
        id: "page-1".to_string(),
        name: "Guides".to_string(),
        width: 180,
        height: 320,
        background: rgba(24, 28, 36, 255),
        layers: vec![
            shape_layer(
                "guide-card",
                "Guide card",
                ShapeGeometry::Rect {
                    width: 120.0,
                    height: 200.0,
                    corner_radius: 16.0,
                },
                ShapeFill::LinearGradient {
                    angle_deg: 90.0,
                    stops: vec![
                        GradientStop {
                            offset: 0.0,
                            color: rgba(37, 99, 235, 255),
                        },
                        GradientStop {
                            offset: 1.0,
                            color: rgba(13, 148, 136, 255),
                        },
                    ],
                },
                Some(ShapeStroke {
                    color: rgba(226, 232, 240, 255),
                    width: 2.0,
                }),
                tf(90.0, 160.0, 1.0, 1.0, 0.0),
                1.0,
            ),
            text_layer(
                "guide-text",
                "Guide title",
                "SAFE",
                "en",
                "sans-serif",
                18.0,
                700,
                rgba(248, 250, 252, 255),
                TextAlignment::Center,
                Some(120.0),
                tf(90.0, 66.0, 1.0, 1.0, 0.0),
                1.0,
            ),
        ],
    };
    project.compositions.insert(
        "guides".to_string(),
        Composition {
            id: "guides".to_string(),
            name: "Guides".to_string(),
            body: CompositionKind::Static { pages: vec![page] },
        },
    );
    save(&dir, &project)
}

fn make_video(root: &Path, fixtures: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "video", "Reference Video")?;
    import_asset(
        &dir,
        &mut project,
        &fixtures.join("media_quads.mp4"),
        "quads-video",
        "media_quads.mp4",
    )?;
    import_asset(
        &dir,
        &mut project,
        &fixtures.join("v1_bt709_quads.mp4"),
        "bt709-video",
        "bt709_quads.mp4",
    )?;
    let quads_duration = project
        .media
        .get("quads-video")
        .and_then(|m| m.duration)
        .unwrap_or(ms(1000));
    let bt709_duration = project
        .media
        .get("bt709-video")
        .and_then(|m| m.duration)
        .unwrap_or(ms(1000));
    project.compositions.insert(
        "quads".to_string(),
        Composition {
            id: "quads".to_string(),
            name: "Quads Video".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 320,
                    height: 240,
                    background: rgba(12, 16, 24, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: quads_duration,
                    tracks: vec![Track {
                        id: "video-track".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-quads".to_string(),
                            name: "Quads".to_string(),
                            media_id: "quads-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: quads_duration,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: tf(160.0, 120.0, 3.5, 3.5, 0.0),
                        }],
                    }],
                },
            },
        },
    );
    project.timed_shapes.insert(
        "quads".to_string(),
        vec![TimedShapeLayer {
            id: "shape-bar".to_string(),
            name: "Bottom Bar".to_string(),
            timeline_in: Ticks::ZERO,
            duration: quads_duration,
            visible: true,
            locked: false,
            opacity: 0.85,
            transform: tf(160.0, 218.0, 1.0, 1.0, 0.0),
            shape: ShapeLayer {
                geometry: ShapeGeometry::Rect {
                    width: 280.0,
                    height: 10.0,
                    corner_radius: 4.0,
                },
                fill: ShapeFill::Solid(rgba(250, 204, 21, 255)),
                stroke: None,
            },
            fill_variable: None,
            stroke_variable: None,
        }],
    );
    project.compositions.insert(
        "bt709".to_string(),
        Composition {
            id: "bt709".to_string(),
            name: "BT.709 Quads Video".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 256,
                    height: 192,
                    background: rgba(8, 10, 16, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: bt709_duration,
                    tracks: vec![Track {
                        id: "video-track".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-bt709".to_string(),
                            name: "BT.709 Quads".to_string(),
                            media_id: "bt709-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: bt709_duration,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: tf(128.0, 96.0, 2.0, 2.0, 0.0),
                        }],
                    }],
                },
            },
        },
    );
    let mut ext = AppliedShaderEffectsExt::default();
    ext.shaders
        .insert("color-grade".to_string(), color_grade_asset());
    ext.clip_filters
        .entry("bt709".to_string())
        .or_default()
        .entry("video-track".to_string())
        .or_default()
        .insert(
            "clip-bt709".to_string(),
            vec![ShaderFilterBinding {
                id: "fx-bt709-warm".to_string(),
                shader_id: "color-grade".to_string(),
                enabled: true,
                params: BTreeMap::from([
                    (
                        "tint".to_string(),
                        ShaderParamValue::Color(rgba(255, 170, 80, 255)),
                    ),
                    ("brightness".to_string(), ShaderParamValue::Float(0.08)),
                    ("contrast".to_string(), ShaderParamValue::Float(1.1)),
                    ("saturation".to_string(), ShaderParamValue::Float(1.05)),
                    ("tint_strength".to_string(), ShaderParamValue::Float(0.5)),
                ]),
            }],
        );
    write_shader_effects_ext(&mut project, &ext).map_err(|e| e.to_string())?;
    save(&dir, &project)
}

fn make_audio(root: &Path, fixtures: &Path) -> R<()> {
    let (dir, mut project) = new_project(root, "audio", "Reference Audio Plan")?;
    import_asset(
        &dir,
        &mut project,
        &fixtures.join("media_cover.mp3"),
        "music-audio",
        "music.mp3",
    )?;
    import_asset(
        &dir,
        &mut project,
        &fixtures.join("p5_av_sample.mp4"),
        "av-video",
        "p5_av_sample.mp4",
    )?;
    let av_duration = project
        .media
        .get("av-video")
        .and_then(|m| m.duration)
        .unwrap_or(ms(1000));
    let music_duration = project
        .media
        .get("music-audio")
        .and_then(|m| m.duration)
        .unwrap_or(ms(1000));
    project.compositions.insert(
        "mix".to_string(),
        Composition {
            id: "mix".to_string(),
            name: "Audio Mix Plan".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 72,
                    background: rgba(10, 10, 14, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: av_duration,
                    tracks: vec![Track {
                        id: "video-track".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-av".to_string(),
                            name: "AV clip".to_string(),
                            media_id: "av-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: av_duration,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: tf(64.0, 36.0, 1.0, 1.0, 0.0),
                        }],
                    }],
                },
            },
        },
    );
    project
        .add_audio_track(
            "mix",
            AudioTrack {
                id: "audio-1".to_string(),
                name: "Music".to_string(),
                gain: 0.8,
                muted: false,
                clips: vec![AudioClip {
                    id: "music-1".to_string(),
                    name: "Cover".to_string(),
                    media_id: "music-audio".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: music_duration.min(av_duration),
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 0.5,
                    muted: false,
                }],
            },
        )
        .map_err(|e| e.to_string())?;
    project
        .add_audio_track(
            "mix",
            AudioTrack {
                id: "audio-muted".to_string(),
                name: "Muted Music".to_string(),
                gain: 1.0,
                muted: true,
                clips: vec![AudioClip {
                    id: "music-muted".to_string(),
                    name: "Muted Cover".to_string(),
                    media_id: "music-audio".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: music_duration.min(av_duration),
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .map_err(|e| e.to_string())?;
    save(&dir, &project)
}

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, DocError, EXPORTS_DIR_NAME, ExportFormat,
    Layer, LayerKind, Page, Transform2D, eval_deliverable_pages, import_image_copy,
    init_project_in_dir, save_project_dir,
};
use zonda_render::{
    OffscreenGpu, RenderError, RgbaImageBuffer, SceneRenderer, ViewportDrawParams,
    compare_rgba_images, decode_image_bytes, inspect_pdf_bytes,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-render sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn assert_non_blank(img: &RgbaImageBuffer, label: &str) {
    assert!(!img.pixels.is_empty(), "{label} pixel buffer is empty");
    let first = &img.pixels[0..4];
    let has_variation = img
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px.as_slice() != first);
    assert!(
        has_variation,
        "{label} appears blank/uniform (all pixels == {first:?})"
    );
}

fn build_three_page_project(tmp: &TempDir) -> (PathBuf, Vec<zonda_doc::EvaluatedScene>) {
    let project_dir = tmp.path().join("multipage-project");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Multi-Page Carousel", "2026-12-15T12:00:00Z")
            .expect("init project");

    let media = import_image_copy(&canonical_dir, &fixture_quad_path(), "media-quad", None)
        .expect("import quad fixture");
    project.media.insert(media.id.clone(), media);

    project.compositions.insert(
        "comp-carousel".to_string(),
        Composition {
            id: "comp-carousel".to_string(),
            name: "3-Page Carousel".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 128,
                        height: 96,
                        background: ColorRgba::from_u8(20, 30, 70, 255),
                        layers: vec![Layer {
                            id: "layer-1".to_string(),
                            name: "Quad Slide 1".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 64.0,
                                y: 48.0,
                                scale_x: 2.0,
                                scale_y: 2.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                    Page {
                        id: "page-2".to_string(),
                        name: "Slide 2".to_string(),
                        width: 160,
                        height: 120,
                        background: ColorRgba::from_u8(70, 25, 45, 255),
                        layers: vec![Layer {
                            id: "layer-2".to_string(),
                            name: "Quad Slide 2".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.85,
                            transform: Transform2D {
                                x: 90.0,
                                y: 60.0,
                                scale_x: 2.2,
                                scale_y: 1.6,
                                rotation_deg: 90.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                    Page {
                        id: "page-3".to_string(),
                        name: "Slide 3".to_string(),
                        width: 96,
                        height: 128,
                        background: ColorRgba::from_u8(20, 65, 40, 255),
                        layers: vec![Layer {
                            id: "layer-3".to_string(),
                            name: "Quad Slide 3".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.9,
                            transform: Transform2D {
                                x: 48.0,
                                y: 70.0,
                                scale_x: 1.8,
                                scale_y: 2.2,
                                rotation_deg: 180.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                ],
            },
        },
    );

    project.deliverables.insert(
        "deliv-carousel".to_string(),
        Deliverable {
            id: "deliv-carousel".to_string(),
            name: "Carousel".to_string(),
            composition_id: "comp-carousel".to_string(),
            format: ExportFormat::Pdf,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save project");
    let scenes = eval_deliverable_pages(&project, "deliv-carousel").expect("eval pages");
    (canonical_dir, scenes)
}

#[test]
fn three_page_export_png_jpg_webp_and_pdf_meets_structure_and_psnr_parity() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, scenes) = build_three_page_project(&tmp);
    assert_eq!(scenes.len(), 3);

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    // Render lossless reference buffers for all 3 pages.
    let references: Vec<RgbaImageBuffer> = scenes
        .iter()
        .map(|scene| {
            let params = ViewportDrawParams::full_target(
                scene.output_width,
                scene.output_height,
                wgpu::TextureFormat::Bgra8Unorm,
                true,
            );
            gpu.render_scene_offscreen(&mut renderer, &project_dir, scene, &params)
                .expect("render reference page")
        })
        .collect();

    // 1. Multi-page PNG export.
    let png_report = gpu
        .export_scenes(
            &mut renderer,
            &project_dir,
            &scenes,
            ExportFormat::Png,
            "carousel",
        )
        .expect("export 3-page png");
    assert_eq!(png_report.output_paths.len(), 3);
    assert_eq!(
        png_report
            .output_paths
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "carousel-page-01.png",
            "carousel-page-02.png",
            "carousel-page-03.png"
        ]
    );
    let mut png_decoded = Vec::new();
    for (idx, path) in png_report.output_paths.iter().enumerate() {
        let bytes = fs::read(path).expect("read png");
        let img = decode_image_bytes(&bytes).expect("decode png");
        assert_non_blank(&img, &format!("png page {}", idx + 1));
        assert_eq!(img, references[idx], "PNG page {} must match reference", idx + 1);
        png_decoded.push(img);
    }
    assert_ne!(png_decoded[0], png_decoded[1]);
    assert_ne!(png_decoded[1], png_decoded[2]);
    assert_ne!(png_decoded[0], png_decoded[2]);

    // 2. Multi-page JPG export with PSNR >= 35 dB against lossless reference.
    let jpg_report = gpu
        .export_scenes(
            &mut renderer,
            &project_dir,
            &scenes,
            ExportFormat::Jpg,
            "carousel",
        )
        .expect("export 3-page jpg");
    assert_eq!(jpg_report.output_paths.len(), 3);
    assert_eq!(
        jpg_report
            .output_paths
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "carousel-page-01.jpg",
            "carousel-page-02.jpg",
            "carousel-page-03.jpg"
        ]
    );
    let mut jpg_decoded = Vec::new();
    for (idx, path) in jpg_report.output_paths.iter().enumerate() {
        let bytes = fs::read(path).expect("read jpg");
        assert!(
            bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
            "JPG page {} missing JPEG SOI marker",
            idx + 1
        );
        let img = decode_image_bytes(&bytes).expect("decode jpg");
        assert_non_blank(&img, &format!("jpg page {}", idx + 1));
        let metrics = compare_rgba_images(&references[idx], &img).expect("compare jpg");
        assert!(
            metrics.psnr_db >= 35.0,
            "JPG page {} PSNR too low: {:.2} dB (expected >= 35 dB)",
            idx + 1,
            metrics.psnr_db
        );
        jpg_decoded.push(img);
    }
    assert_ne!(jpg_decoded[0], jpg_decoded[1]);
    assert_ne!(jpg_decoded[1], jpg_decoded[2]);
    assert_ne!(jpg_decoded[0], jpg_decoded[2]);

    // 3. Multi-page WebP export with PSNR >= 35 dB against lossless reference.
    let webp_report = gpu
        .export_scenes(
            &mut renderer,
            &project_dir,
            &scenes,
            ExportFormat::Webp,
            "carousel",
        )
        .expect("export 3-page webp");
    assert_eq!(webp_report.output_paths.len(), 3);
    assert_eq!(
        webp_report
            .output_paths
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "carousel-page-01.webp",
            "carousel-page-02.webp",
            "carousel-page-03.webp"
        ]
    );
    let mut webp_decoded = Vec::new();
    for (idx, path) in webp_report.output_paths.iter().enumerate() {
        let bytes = fs::read(path).expect("read webp");
        assert!(
            bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
            "WebP page {} missing RIFF/WEBP header",
            idx + 1
        );
        let img = decode_image_bytes(&bytes).expect("decode webp");
        assert_non_blank(&img, &format!("webp page {}", idx + 1));
        let metrics = compare_rgba_images(&references[idx], &img).expect("compare webp");
        assert!(
            metrics.psnr_db >= 35.0,
            "WebP page {} PSNR too low: {:.2} dB (expected >= 35 dB)",
            idx + 1,
            metrics.psnr_db
        );
        webp_decoded.push(img);
    }
    assert_ne!(webp_decoded[0], webp_decoded[1]);
    assert_ne!(webp_decoded[1], webp_decoded[2]);
    assert_ne!(webp_decoded[0], webp_decoded[2]);

    // 4. Multi-page PDF export matching page count, order, and dimensions.
    let pdf_report = gpu
        .export_scenes(
            &mut renderer,
            &project_dir,
            &scenes,
            ExportFormat::Pdf,
            "carousel.pdf",
        )
        .expect("export 3-page pdf");
    assert_eq!(pdf_report.output_paths.len(), 1);
    let pdf_path = &pdf_report.output_paths[0];
    assert_eq!(pdf_path.file_name().unwrap().to_str().unwrap(), "carousel.pdf");
    let pdf_bytes = fs::read(pdf_path).expect("read pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-1."));
    let inspection = inspect_pdf_bytes(&pdf_bytes).expect("inspect pdf structure");
    assert_eq!(inspection.page_count, 3);
    let page_dims: Vec<(u32, u32)> = inspection
        .pages
        .iter()
        .map(|p| (p.width_pt, p.height_pt))
        .collect();
    assert_eq!(page_dims, vec![(128, 96), (160, 120), (96, 128)]);
    let image_dims: Vec<(u32, u32)> = inspection
        .pages
        .iter()
        .map(|p| (p.image_width, p.image_height))
        .collect();
    assert_eq!(image_dims, vec![(128, 96), (160, 120), (96, 128)]);

    // 5. Explicit validated output directory outside `<project>/exports/`.
    let explicit_dir = tmp.path().join("explicit-exports");
    fs::create_dir_all(&explicit_dir).expect("mkdir explicit");
    let ext_report = gpu
        .export_scenes_to_dir(
            &mut renderer,
            &project_dir,
            &explicit_dir,
            &scenes,
            ExportFormat::Pdf,
            "deck.pdf",
        )
        .expect("export to explicit dir");
    assert_eq!(ext_report.output_paths.len(), 1);
    assert!(ext_report.output_paths[0].is_file());
    assert!(ext_report.output_paths[0].starts_with(fs::canonicalize(&explicit_dir).unwrap()));
}

#[test]
fn adversarial_multipage_export_rejects_traversal_and_empty_scenes_before_creating_files() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, scenes) = build_three_page_project(&tmp);

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    // Empty scenes must be rejected before creating `exports/`.
    let empty_err = gpu
        .export_scenes(
            &mut renderer,
            &project_dir,
            &[],
            ExportFormat::Pdf,
            "empty.pdf",
        )
        .expect_err("empty scenes must be rejected");
    assert!(matches!(empty_err, RenderError::Doc(_) | RenderError::ImageEncode { .. }));
    assert!(!project_dir.join(EXPORTS_DIR_NAME).exists());

    // Traversal targets must be rejected before creating `exports/` or any target file.
    for (format, bad_out) in [
        (ExportFormat::Png, "../escape.png"),
        (ExportFormat::Jpg, "sub/../../escape.jpg"),
        (ExportFormat::Webp, "/tmp/escape.webp"),
        (ExportFormat::Pdf, "../escape.pdf"),
    ] {
        let err = gpu
            .export_scenes(&mut renderer, &project_dir, &scenes, format, bad_out)
            .expect_err("traversal export target must be rejected");
        assert!(
            matches!(err, RenderError::Doc(DocError::PathTraversal { .. })),
            "expected PathTraversal for {bad_out}, got: {err:?}"
        );
        assert!(
            !project_dir.join(EXPORTS_DIR_NAME).exists(),
            "failed traversal export `{bad_out}` must not create exports/"
        );
    }

    // Traversal in explicit output directory must be rejected before creating files.
    let bad_dir = tmp.path().join("a").join("..").join("escaped-dir");
    let dir_err = gpu
        .export_scenes_to_dir(
            &mut renderer,
            &project_dir,
            &bad_dir,
            &scenes,
            ExportFormat::Jpg,
            "slides",
        )
        .expect_err("traversal output_dir must be rejected");
    assert!(matches!(
        dir_err,
        RenderError::Doc(DocError::PathTraversal { .. })
    ));
    assert!(!tmp.path().join("escaped-dir").exists());
}

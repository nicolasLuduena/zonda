use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, DocError, EvaluatedLayer, ExportFormat,
    Layer, LayerKind, Page, Project, Transform2D, eval_deliverable_pages, eval_static_composition_pages,
    format_export_page_rel_path, import_image_copy, init_project_in_dir, load_project_dir,
    resolve_export_path_in_dir, save_project_dir,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-doc sits two levels below repo root")
        .to_path_buf()
}

fn sample_fixture_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn make_page(id: &str, name: &str, width: u32, height: u32, bg: [u8; 4], layers: Vec<Layer>) -> Page {
    Page {
        id: id.to_string(),
        name: name.to_string(),
        width,
        height,
        background: ColorRgba::from_u8(bg[0], bg[1], bg[2], bg[3]),
        layers,
    }
}

fn make_image_layer(id: &str, media_id: &str, x: f32, y: f32, visible: bool) -> Layer {
    Layer {
        id: id.to_string(),
        name: format!("Layer {id}"),
        visible,
        locked: false,
        opacity: 1.0,
        transform: Transform2D {
            x,
            y,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        content: LayerKind::Image {
            media_id: media_id.to_string(),
        },
    }
}

#[test]
fn multipage_static_composition_roundtrip_and_eval_at_zero_preserves_page_order_and_dimensions() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("carousel-proj");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Carousel Deck", "2026-12-15T12:00:00Z")
            .expect("init project");

    let media = import_image_copy(&canonical_dir, &sample_fixture_path(), "media-quad", None)
        .expect("import fixture png");
    project.media.insert(media.id.clone(), media.clone());

    let p1 = make_page(
        "slide-1",
        "Cover",
        128,
        96,
        [20, 30, 60, 255],
        vec![
            make_image_layer("l1-vis", "media-quad", 64.0, 48.0, true),
            make_image_layer("l1-hid", "media-quad", 16.0, 16.0, false),
        ],
    );
    let p2 = make_page(
        "slide-2",
        "Detail",
        160,
        120,
        [40, 20, 40, 255],
        vec![make_image_layer("l2-vis", "media-quad", 80.0, 60.0, true)],
    );
    let p3 = make_page(
        "slide-3",
        "Outro",
        96,
        128,
        [15, 55, 35, 255],
        vec![make_image_layer("l3-vis", "media-quad", 48.0, 64.0, true)],
    );

    project.compositions.insert(
        "comp-carousel".to_string(),
        Composition {
            id: "comp-carousel".to_string(),
            name: "3-Slide Carousel".to_string(),
            body: CompositionKind::Static {
                pages: vec![p1, p2, p3],
            },
        },
    );

    for (id, format) in [
        ("deliv-png", ExportFormat::Png),
        ("deliv-jpg", ExportFormat::Jpg),
        ("deliv-webp", ExportFormat::Webp),
        ("deliv-pdf", ExportFormat::Pdf),
    ] {
        project.deliverables.insert(
            id.to_string(),
            Deliverable {
                id: id.to_string(),
                name: format!("Deliverable {id}"),
                composition_id: "comp-carousel".to_string(),
                format,
                width: 128,
                height: 96,
                copy_docs: Vec::new(),
            },
        );
    }

    // Deterministic save -> reload -> re-save must be byte-identical.
    let saved_path = save_project_dir(&canonical_dir, &project).expect("save project");
    let first_bytes = fs::read(&saved_path).expect("read first zonda.json");
    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload project");
    assert_eq!(reloaded, project);
    save_project_dir(&canonical_dir, &reloaded).expect("resave unmodified");
    let second_bytes = fs::read(&saved_path).expect("read second zonda.json");
    assert_eq!(first_bytes, second_bytes);

    // Pure evaluation at t = 0 across all pages in exact order.
    let comp_scenes =
        eval_static_composition_pages(&reloaded, "comp-carousel").expect("eval composition pages");
    let deliv_scenes =
        eval_deliverable_pages(&reloaded, "deliv-pdf").expect("eval deliverable pages");
    assert_eq!(comp_scenes, deliv_scenes);
    assert_eq!(comp_scenes.len(), 3);

    let expected = [
        ("slide-1", 128u32, 96u32, "l1-vis"),
        ("slide-2", 160u32, 120u32, "l2-vis"),
        ("slide-3", 96u32, 128u32, "l3-vis"),
    ];
    for (scene, (page_id, w, h, visible_layer_id)) in comp_scenes.iter().zip(expected) {
        assert_eq!(scene.time_ticks, 0, "static page must evaluate at t = 0");
        assert_eq!(scene.composition_id, "comp-carousel");
        assert_eq!(scene.page_id, page_id);
        assert_eq!(scene.canvas_width, w);
        assert_eq!(scene.canvas_height, h);
        assert_eq!(scene.output_width, w);
        assert_eq!(scene.output_height, h);
        assert_eq!(scene.layers.len(), 1);
        match &scene.layers[0] {
            EvaluatedLayer::Image(img) => {
                assert_eq!(img.layer_id, visible_layer_id);
                assert_eq!(img.asset_path, media.asset_path);
            }
            other => panic!("expected EvaluatedLayer::Image, got {other:?}"),
        }
    }
}

#[test]
fn composition_page_add_reorder_and_remove_operations_preserve_invariants() {
    let mut comp = Composition {
        id: "comp-deck".to_string(),
        name: "Deck".to_string(),
        body: CompositionKind::Static {
            pages: vec![make_page("p1", "Page 1", 100, 100, [10, 10, 10, 255], vec![])],
        },
    };

    assert_eq!(comp.page_count(), 1);
    assert!(comp.page("p1").is_some());

    // Append page at end.
    comp.add_page(
        make_page("p2", "Page 2", 120, 90, [20, 20, 20, 255], vec![]),
        None,
    )
    .expect("append p2");
    // Insert page at index 1.
    comp.add_page(
        make_page("p3", "Page 3", 80, 120, [30, 30, 30, 255], vec![]),
        Some(1),
    )
    .expect("insert p3 at 1");

    fn page_ids(c: &Composition) -> Vec<&str> {
        c.pages().iter().map(|p| p.id.as_str()).collect()
    }
    assert_eq!(page_ids(&comp), vec!["p1", "p3", "p2"]);

    // Reorder p2 to front (index 0).
    comp.reorder_page("p2", 0).expect("move p2 to 0");
    assert_eq!(page_ids(&comp), vec!["p2", "p1", "p3"]);

    // Reorder p2 to back (index 2).
    comp.reorder_page("p2", 2).expect("move p2 to 2");
    assert_eq!(page_ids(&comp), vec!["p1", "p3", "p2"]);

    // No-op reorder to same index succeeds.
    comp.reorder_page("p3", 1).expect("no-op reorder");
    assert_eq!(page_ids(&comp), vec!["p1", "p3", "p2"]);

    // Remove middle page p3.
    let removed = comp.remove_page("p3").expect("remove p3");
    assert_eq!(removed.id, "p3");
    assert_eq!(page_ids(&comp), vec!["p1", "p2"]);

    // Remove p1, leaving 1 page.
    let removed_p1 = comp.remove_page("p1").expect("remove p1");
    assert_eq!(removed_p1.id, "p1");
    assert_eq!(page_ids(&comp), vec!["p2"]);

    // Removing the last remaining page must be rejected without mutating the composition.
    let err = comp
        .remove_page("p2")
        .expect_err("cannot remove last remaining page");
    assert!(
        matches!(err, DocError::InvalidField { field: "composition.pages", .. }),
        "expected InvalidField on last page removal, got: {err:?}"
    );
    assert_eq!(page_ids(&comp), vec!["p2"]);
}

#[test]
fn adversarial_multipage_operations_and_validation_reject_duplicates_oob_and_missing_refs() {
    let mut comp = Composition {
        id: "comp-adv".to_string(),
        name: "Adv".to_string(),
        body: CompositionKind::Static {
            pages: vec![make_page("p1", "Page 1", 64, 64, [0, 0, 0, 255], vec![])],
        },
    };

    // Duplicate page ID on add_page.
    let dup_err = comp
        .add_page(
            make_page("p1", "Dup", 64, 64, [0, 0, 0, 255], vec![]),
            None,
        )
        .expect_err("duplicate page id must be rejected");
    assert!(matches!(dup_err, DocError::InvalidField { .. }));

    // Out-of-bounds insert index.
    let oob_insert = comp
        .add_page(
            make_page("p2", "Page 2", 64, 64, [0, 0, 0, 255], vec![]),
            Some(5),
        )
        .expect_err("out-of-bounds insert index must be rejected");
    assert!(matches!(oob_insert, DocError::InvalidField { .. }));

    // Missing page on reorder and remove.
    let missing_reorder = comp
        .reorder_page("does-not-exist", 0)
        .expect_err("missing page reorder must fail");
    assert!(matches!(
        missing_reorder,
        DocError::MissingReference { kind: "page", .. }
    ));

    let missing_remove = comp
        .remove_page("does-not-exist")
        .expect_err("missing page remove must fail");
    assert!(matches!(
        missing_remove,
        DocError::MissingReference { kind: "page", .. }
    ));

    // Out-of-bounds reorder index.
    let oob_reorder = comp
        .reorder_page("p1", 1)
        .expect_err("out-of-bounds reorder target must fail");
    assert!(matches!(oob_reorder, DocError::InvalidField { .. }));

    // Duplicate page IDs crafted in untrusted JSON must be rejected by Project validation.
    let mut project = Project::new("Dup Pages", "2026-12-15T12:00:00Z").expect("new project");
    project.compositions.insert(
        "c-dup".to_string(),
        Composition {
            id: "c-dup".to_string(),
            name: "Dup".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    make_page("same-id", "A", 64, 64, [0, 0, 0, 255], vec![]),
                    make_page("same-id", "B", 64, 64, [0, 0, 0, 255], vec![]),
                ],
            },
        },
    );
    assert!(
        matches!(
            project.validate(),
            Err(DocError::InvalidField {
                field: "composition.pages",
                ..
            })
        ),
        "duplicate page IDs in Composition must fail validate()"
    );
}

#[test]
fn deterministic_multipage_export_filenames_and_validated_output_dir_traversal_guards() {
    // Deterministic multi-page raster filenames.
    assert_eq!(
        format_export_page_rel_path("carousel", ExportFormat::Png, 0, 3).expect("page 1 png"),
        "carousel-page-01.png"
    );
    assert_eq!(
        format_export_page_rel_path("carousel.jpg", ExportFormat::Jpg, 1, 3).expect("page 2 jpg"),
        "carousel-page-02.jpg"
    );
    assert_eq!(
        format_export_page_rel_path("deck/slide.webp", ExportFormat::Webp, 2, 3)
            .expect("page 3 webp"),
        "deck/slide-page-03.webp"
    );
    // PDF stays a single file regardless of page count.
    assert_eq!(
        format_export_page_rel_path("carousel.pdf", ExportFormat::Pdf, 0, 3).expect("pdf"),
        "carousel.pdf"
    );
    // Single-page raster preserves direct filename.
    assert_eq!(
        format_export_page_rel_path("poster.png", ExportFormat::Png, 0, 1).expect("single png"),
        "poster.png"
    );

    // Format helper rejects traversal & bad paths.
    for bad in [
        "../escape.png",
        "sub/../../escape.jpg",
        "/tmp/escape.webp",
        "bad\\escape.pdf",
        "bad\0.png",
        "",
    ] {
        let err = format_export_page_rel_path(bad, ExportFormat::Png, 0, 3)
            .expect_err("traversal filename must be rejected");
        assert!(
            matches!(err, DocError::PathTraversal { .. }),
            "expected PathTraversal for `{bad}`, got: {err:?}"
        );
    }

    // Explicit output directory path guard rejects traversal without creating directories.
    let tmp = TempDir::new().expect("tempdir");
    let out_dir = tmp.path().join("custom-out");
    fs::create_dir_all(&out_dir).expect("mkdir out_dir");

    let valid = resolve_export_path_in_dir(&out_dir, "deck/carousel-page-01.jpg")
        .expect("valid relative export path");
    assert!(valid.starts_with(fs::canonicalize(&out_dir).expect("canonical out_dir")));
    assert!(!out_dir.join("deck").exists(), "validation must not create dirs");

    for bad in [
        "../outside.jpg",
        "a/../../outside.webp",
        "/etc/passwd",
        "bad\0.pdf",
        "",
    ] {
        let err = resolve_export_path_in_dir(&out_dir, bad)
            .expect_err("traversal inside output_dir must be rejected");
        assert!(matches!(err, DocError::PathTraversal { .. }));
    }

    let traversal_out_dir = tmp.path().join("a").join("..").join("custom-out");
    let dir_err = resolve_export_path_in_dir(&traversal_out_dir, "ok.png")
        .expect_err("traversal in output_dir itself must be rejected");
    assert!(matches!(dir_err, DocError::PathTraversal { .. }));

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).expect("mkdir outside");
        symlink(&outside, out_dir.join("escape-link")).expect("create escape symlink");
        let sym_err = resolve_export_path_in_dir(&out_dir, "escape-link/pwn.pdf")
            .expect_err("symlink escape inside output_dir must be rejected");
        assert!(matches!(sym_err, DocError::PathTraversal { .. }));
    }
}

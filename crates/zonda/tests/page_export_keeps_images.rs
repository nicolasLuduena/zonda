//! All pages of `zonda export` show one version of an image, also when its file keeps changing.

use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Layer, LayerKind, Page, Transform2D,
    import_image_copy, init_project_in_dir, save_project_dir,
};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};

const SIZE: u32 = 64;
const PAGES: usize = 40;

fn png(color: [u8; 4]) -> Vec<u8> {
    let pixels = color.repeat((SIZE * SIZE) as usize);
    encode_png_bytes(&RgbaImageBuffer::new(SIZE, SIZE, pixels).expect("image")).expect("encode")
}

#[test]
fn every_page_shows_the_same_version_of_an_image() {
    let root = TempDir::new().expect("tempdir");
    let source = root.path().join("photo.png");
    fs::write(&source, png([255, 0, 0, 255])).expect("write source");
    let (dir, mut project) = init_project_in_dir(
        &root.path().join("project"),
        "Pages",
        "2026-12-22T10:00:00Z",
    )
    .expect("init project");
    let media = import_image_copy(&dir, &source, "photo", None).expect("import");
    let asset = dir.join(&media.asset_path);
    project.media.insert(media.id.clone(), media);
    let page = |number| Page {
        id: format!("page-{number}"),
        name: format!("Page {number}"),
        width: SIZE,
        height: SIZE,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![Layer {
            id: format!("photo-{number}"),
            name: "Photo".to_string(),
            visible: true,
            locked: false,
            transform: Transform2D {
                x: 32.0,
                y: 32.0,
                ..Transform2D::identity()
            },
            opacity: 1.0,
            content: LayerKind::Image {
                media_id: "photo".to_string(),
            },
        }],
    };
    let composition = Composition {
        id: "pages".to_string(),
        name: "Pages".to_string(),
        body: CompositionKind::Static {
            pages: (0..PAGES).map(page).collect(),
        },
    };
    project
        .compositions
        .insert("pages".to_string(), composition);
    save_project_dir(&dir, &project).expect("save project");

    let out_dir = root.path().join("out");
    fs::create_dir(&out_dir).expect("output dir");
    let exported = AtomicBool::new(false);
    let output = thread::scope(|scope| {
        scope.spawn(|| {
            let versions = [png([0, 255, 0, 255]), png([0, 0, 255, 255])];
            let next = root.path().join("next.png");
            for version in versions.iter().cycle() {
                if exported.load(Ordering::Relaxed) {
                    break;
                }
                // By rename, so the export never reads half an image.
                fs::write(&next, version).expect("write next version");
                fs::rename(&next, &asset).expect("replace image");
            }
        });
        let output = Command::new(env!("CARGO_BIN_EXE_zonda"))
            .args(["export", "--png", "--composition", "pages", "--project"])
            .arg(&dir)
            .arg("--out-dir")
            .arg(&out_dir)
            .env("ZONDA_CONFIG_DIR", root.path().join("config"))
            .env("ZONDA_PROJECTS_DIR", root.path().join("projects"))
            .env("ZONDA_RUNTIME_DIR", root.path().join("run"))
            .output();
        exported.store(true, Ordering::Relaxed);
        output.expect("run zonda export")
    });
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");

    let files = fs::read_dir(&out_dir).expect("list pages");
    let pages: Vec<_> = files
        .map(|file| fs::read(file.expect("page").path()).expect("read page"))
        .collect();
    assert_eq!(pages.len(), PAGES);
    assert!(pages.iter().all(|page| *page == pages[0]), "pages differ");
}

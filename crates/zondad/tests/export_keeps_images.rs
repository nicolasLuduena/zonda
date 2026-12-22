//! An export shows one version of each image, also when the file is rewritten while it runs.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::TempDir;
use tokio::sync::{Mutex, broadcast};
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind,
    Page, Project, Timeline, Track, TrackKind, Transform2D, import_image_copy, init_project_in_dir,
};
use zonda_media::ExportJobState;
use zonda_render::{OffscreenGpu, RgbaImageBuffer, encode_jpg_bytes};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    ExportJobManager, ExportStartRequest, TimedMp4ExportOutcome, TimedMp4ExportRequest,
    WsServerMessage, run_timed_mp4_export,
};

const SIZE: u32 = 128;
const PAGES: u32 = 40;

fn jpeg(shade: impl Fn(u32, u32) -> u8) -> Vec<u8> {
    let pixels = (0..SIZE * SIZE)
        .flat_map(|i| [shade(i % SIZE, i / SIZE), 90, 160, 255])
        .collect();
    let image = RgbaImageBuffer::new(SIZE, SIZE, pixels).expect("image");
    encode_jpg_bytes(&image, 90).expect("encode jpeg")
}

fn original() -> Vec<u8> {
    jpeg(|x, y| (x + y) as u8)
}

/// The original cut to a third, then another picture: an editor saving a new version.
fn rewrites() -> [Vec<u8>; 2] {
    let mut cut_off = original();
    cut_off.truncate(cut_off.len() / 3);
    [cut_off, jpeg(|x, _| 255 - x as u8)]
}

/// A Project that shows `photo.jpg` on 40 static pages and in a one second video.
fn project(root: &TempDir) -> (PathBuf, Project, PathBuf) {
    let source = root.path().join("photo.jpg");
    fs::write(&source, original()).expect("write source");
    let (dir, mut project) = init_project_in_dir(
        &root.path().join("project"),
        "Rewritten Image",
        "2026-12-22T10:00:00Z",
    )
    .expect("init project");
    let media = import_image_copy(&dir, &source, "photo", Some("photo.jpg")).expect("import");
    let asset = dir.join(&media.asset_path);
    project.media.insert(media.id.clone(), media);

    let transform = Transform2D {
        x: 64.0,
        y: 64.0,
        ..Transform2D::identity()
    };
    let background = ColorRgba::from_u8(0, 0, 0, 255);
    let page = |number| Page {
        id: format!("page-{number}"),
        name: format!("Page {number}"),
        width: SIZE,
        height: SIZE,
        background,
        layers: vec![Layer {
            id: format!("photo-{number}"),
            name: "Photo".to_string(),
            visible: true,
            locked: false,
            transform,
            opacity: 1.0,
            content: LayerKind::Image {
                media_id: "photo".to_string(),
            },
        }],
    };
    let duration = Ticks::from_seconds(1).expect("1s");
    let clip = Clip {
        id: "clip".to_string(),
        name: "Photo".to_string(),
        media_id: "photo".to_string(),
        timeline_in: Ticks::ZERO,
        duration,
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        opacity: 1.0,
        transform,
    };
    let timeline = Timeline {
        width: SIZE,
        height: SIZE,
        background,
        frame_rate: FrameRate::FPS_30,
        duration,
        tracks: vec![Track {
            id: "overlay".to_string(),
            name: "Overlay".to_string(),
            kind: TrackKind::Overlay,
            visible: true,
            clips: vec![clip],
        }],
    };
    for (id, body) in [
        (
            "pages",
            CompositionKind::Static {
                pages: (0..PAGES).map(page).collect(),
            },
        ),
        ("video", CompositionKind::Timed { timeline }),
    ] {
        let composition = Composition {
            id: id.to_string(),
            name: id.to_string(),
            body,
        };
        project.compositions.insert(id.to_string(), composition);
    }
    let deliverable = Deliverable {
        id: "pages".to_string(),
        name: "Pages".to_string(),
        composition_id: "pages".to_string(),
        format: ExportFormat::Png,
        width: SIZE,
        height: SIZE,
        copy_docs: Vec::new(),
    };
    project
        .deliverables
        .insert(deliverable.id.clone(), deliverable);
    (dir, project, asset)
}

fn export_video(on_frame: &mut dyn FnMut(u64, &Path)) -> Vec<u8> {
    let root = TempDir::new().expect("tempdir");
    let (dir, project, asset) = project(&root);
    let request = TimedMp4ExportRequest {
        canonical_dir: &dir,
        project: &project,
        deliverable_id: None,
        composition_id: "video",
        output_width: SIZE,
        output_height: SIZE,
        rel_out: "video.mp4",
        out_dir: None,
        cancel_flag: None,
    };
    let gpu = OffscreenGpu::new().expect("gpu");
    let outcome = run_timed_mp4_export(&gpu, &request, &mut |frame, _| on_frame(frame, &asset))
        .expect("export video");
    assert!(matches!(outcome, TimedMp4ExportOutcome::Completed(_)));
    fs::read(dir.join("exports/video.mp4")).expect("read video")
}

#[test]
fn a_video_keeps_the_image_it_started_with() {
    let expected = export_video(&mut |_, _| {});
    assert!(
        expected == export_video(&mut |_, _| {}),
        "encoding is not repeatable"
    );

    let [cut_off, other] = rewrites();
    let rewritten = export_video(&mut |frame, asset| match frame {
        10 => fs::write(asset, &cut_off).expect("cut the image off"),
        20 => fs::write(asset, &other).expect("replace the image"),
        25 => fs::remove_file(asset).expect("remove the image"),
        _ => {}
    });
    assert!(expected == rewritten, "a frame shows the rewritten image");
}

#[tokio::test(flavor = "multi_thread")]
async fn all_pages_keep_the_image_of_the_first_page() {
    let root = TempDir::new().expect("tempdir");
    let (dir, project, asset) = project(&root);
    let (ws_tx, mut events) = broadcast::channel(256);
    let request = ExportStartRequest {
        project_dir: dir.to_string_lossy().into_owned(),
        deliverable_id: "pages".to_string(),
        format: None,
        output_name: None,
    };
    let exports = ExportJobManager::new();
    let gpu = Arc::new(Mutex::new(None));
    exports
        .start_export(dir, project, &request, gpu, ws_tx)
        .expect("start export");

    let mut rewrites = rewrites().into_iter();
    let paths = loop {
        let WsServerMessage::ExportJobEvent { job, .. } = events.recv().await.expect("event")
        else {
            continue;
        };
        match job.progress.state {
            ExportJobState::Completed => break job.output_paths,
            ExportJobState::Running if job.progress.current_frame > 0 => {
                if let Some(bytes) = rewrites.next() {
                    fs::write(&asset, bytes).expect("rewrite image");
                }
            }
            ExportJobState::Running | ExportJobState::Queued => {}
            state => panic!("export ended as {state:?}"),
        }
    };
    assert_eq!(paths.len(), PAGES as usize);
    let pages: Vec<_> = paths
        .iter()
        .map(|path| fs::read(path).expect("read page"))
        .collect();
    let changed = pages.iter().position(|page| *page != pages[0]);
    assert_eq!(changed, None, "a page shows the rewritten image");
}

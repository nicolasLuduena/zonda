//! Ticket #180: Timeline filmstrip thumbnails show rotated and anamorphic clips in their display
//! orientation. The clips are described in
//! `crates/zonda-media/tests/acceptance_media_orientation_and_cover_art.rs`.

use std::path::Path;

use tempfile::TempDir;
use zonda_doc::init_project_in_dir;
use zonda_media::{ImportOptions, smart_media_import};
use zonda_time::Ticks;
use zonda_ui::timeline_cache::load_or_generate_video_filmstrip;

const RED: [u8; 3] = [255, 0, 0];
const LIME: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const YELLOW: [u8; 3] = [255, 255, 0];

const TILES: u32 = 3;

#[test]
fn filmstrip_tiles_show_clips_in_display_orientation() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("proj"),
        "Filmstrip",
        "2026-12-22T10:00:00Z",
    )
    .expect("init project");

    // Tiles have the display size of the clip, so the picture fills them however it is fitted.
    for (name, (tile_w, tile_h), quads) in [
        ("media_quads.mp4", (64, 48), [RED, LIME, BLUE, YELLOW]),
        ("media_rot90.mp4", (48, 64), [LIME, YELLOW, RED, BLUE]),
        ("media_rot180.mp4", (64, 48), [YELLOW, BLUE, LIME, RED]),
        ("media_rot270.mp4", (48, 64), [BLUE, RED, YELLOW, LIME]),
        ("media_sar43.mp4", (96, 48), [RED, LIME, BLUE, YELLOW]),
        ("media_sar43_rot90.mp4", (48, 96), [LIME, YELLOW, RED, BLUE]),
    ] {
        let clip = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .canonicalize()
            .expect("fixtures dir")
            .join(name);
        let id = name.trim_end_matches(".mp4");
        let media = smart_media_import(&project_dir, &clip, id, ImportOptions::default())
            .expect("import clip");
        project.media.insert(media.id.clone(), media);

        // The second round reads the strip back from the thumbnail cache.
        for from_cache in [false, true] {
            let strip = load_or_generate_video_filmstrip(
                &project_dir,
                &project,
                id,
                Ticks::ZERO,
                Ticks::from_seconds(1).expect("1 s"),
                TILES,
                tile_w,
                tile_h,
            )
            .expect("filmstrip");
            assert_eq!(strip.from_cache, from_cache, "{name}");
            assert_eq!(
                (strip.width, strip.height),
                (tile_w * TILES, tile_h),
                "{name}"
            );

            for tile in 0..TILES {
                for (dx, dy) in [(4, 4), (tile_w / 4, tile_h / 4)] {
                    for (quadrant, (x, y)) in [
                        (dx, dy),
                        (tile_w - 1 - dx, dy),
                        (dx, tile_h - 1 - dy),
                        (tile_w - 1 - dx, tile_h - 1 - dy),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let at = ((y * strip.width + tile * tile_w + x) * 4) as usize;
                        let rgb = &strip.rgba[at..at + 3];
                        assert!(
                            rgb.iter()
                                .zip(quads[quadrant])
                                .all(|(a, b)| a.abs_diff(b) <= 60),
                            "{name} tile {tile}: pixel ({x}, {y}) is {rgb:?}, expected {:?}",
                            quads[quadrant]
                        );
                    }
                }
            }
        }
    }
}

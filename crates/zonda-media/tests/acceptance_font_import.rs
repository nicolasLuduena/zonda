//! Frozen acceptance tests for Issue #169 (font files as Smart Media):
//! - `.ttf` and `.otf` files import into `<project>/assets/` as portable, non-destructive records.
//! - Malformed, truncated, empty, oversized, and mislabelled files are rejected with an error,
//!   never a panic, and leave no file behind in the Project.
//! - Traversal names and symlinked asset directories never write outside the Project.
//! - A font record cannot back an image, video, overlay, or audio layer.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, Layer, LayerKind,
    MediaKind, MediaStorage, Page, Project, SmartMedia, Timeline, Track, TrackKind, Transform2D,
    init_project_in_dir, resolve_smart_media_path, sha256_file,
};
use zonda_media::{ImportOptions, RelinkOptions, relink_smart_media, smart_media_import};
use zonda_time::{FrameRate, Rational, Ticks};

const TTF: &str = "zonda-fixture-block.ttf";
const OTF: &str = "zonda-fixture-slab.otf";

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-media sits two levels below repo root")
        .join("tests")
        .join("fixtures")
}

fn font_fixture(name: &str) -> PathBuf {
    fixtures_dir().join("fonts").join(name)
}

fn font_bytes(name: &str) -> Vec<u8> {
    fs::read(font_fixture(name)).expect("read font fixture")
}

fn new_project(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    init_project_in_dir(&tmp.path().join(name), "Font Import", "2026-12-21T10:00:00Z")
        .expect("init project")
}

/// Every file (not directory) below `root`, so an empty `assets/` folder does not count as residue.
fn files_below(root: &Path) -> BTreeSet<PathBuf> {
    let mut files = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("read dir") {
            let path = entry.expect("dir entry").path();
            if fs::symlink_metadata(&path).expect("lstat").is_dir() {
                pending.push(path);
            } else {
                files.insert(path);
            }
        }
    }
    files
}

fn import(project_dir: &Path, source: &Path, id: &str) -> SmartMedia {
    smart_media_import(project_dir, source, id, ImportOptions::default())
        .unwrap_or_else(|err| panic!("import {} as Smart Media: {err}", source.display()))
}

/// Imports `source` twice (as a user file and as an AI output) and requires a clean rejection.
fn assert_import_rejected(project_dir: &Path, source: &Path, label: &str) {
    let before = files_below(project_dir);
    for is_ai_generated in [false, true] {
        let result = smart_media_import(
            project_dir,
            source,
            "media-bad-font",
            ImportOptions {
                asset_file_name: None,
                is_ai_generated,
            },
        );
        assert!(
            result.is_err(),
            "{label} (ai={is_ai_generated}) must be rejected, got {result:?}"
        );
        assert_eq!(
            files_below(project_dir),
            before,
            "{label} (ai={is_ai_generated}) must leave no file behind"
        );
    }
}

#[test]
fn ttf_and_otf_import_as_portable_non_destructive_smart_media() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = new_project(&tmp, "fonts");

    for (name, id) in [(TTF, "media-font-ttf"), (OTF, "media-font-otf")] {
        let source = tmp.path().join(name);
        fs::copy(font_fixture(name), &source).expect("copy fixture");
        let bytes_before = fs::read(&source).expect("source bytes");
        let mtime_before = fs::metadata(&source)
            .and_then(|meta| meta.modified())
            .expect("source mtime");

        let media = import(&project_dir, &source, id);
        media.validate().expect("font Smart Media validates");
        assert_eq!(media.id, id);
        assert!(
            !matches!(
                media.kind,
                MediaKind::Image | MediaKind::Video | MediaKind::Audio
            ),
            "`{name}` must not be recorded as {:?}",
            media.kind
        );
        assert_ne!(
            media.storage,
            MediaStorage::PathReference,
            "a Project font must live inside the Project so it renders on every machine"
        );
        assert!(media.asset_path.starts_with("assets/"), "{}", media.asset_path);
        assert_eq!(media.size_bytes, bytes_before.len() as u64);
        assert_eq!(media.sha256, sha256_file(&source).expect("source sha"));

        let stored = resolve_smart_media_path(&project_dir, &media).expect("resolve asset");
        assert!(stored.starts_with(&project_dir));
        assert_eq!(fs::read(&stored).expect("asset bytes"), bytes_before);
        assert!(!fs::symlink_metadata(&stored).expect("lstat").is_symlink());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                fs::metadata(&stored).expect("asset meta").nlink(),
                1,
                "an imported font must not be a hardlink"
            );
        }
        assert_eq!(fs::read(&source).expect("source after"), bytes_before);
        assert_eq!(
            fs::metadata(&source)
                .and_then(|meta| meta.modified())
                .expect("source mtime after"),
            mtime_before,
            "importing must not touch the source font"
        );
        project.media.insert(media.id.clone(), media);
    }

    project.validate().expect("Project with fonts validates");
    let json = project.to_json_pretty().expect("serialize Project");
    assert_eq!(
        Project::from_json_str(&json).expect("reload Project").media,
        project.media
    );
}

#[test]
fn adversarial_malformed_and_mislabelled_fonts_are_rejected_without_residue() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = new_project(&tmp, "malformed");
    // Anchor: valid fonts import, so the rejections below are not just "fonts unsupported".
    import(&project_dir, &font_fixture(TTF), "media-anchor-ttf");
    import(&project_dir, &font_fixture(OTF), "media-anchor-otf");

    let ttf = font_bytes(TTF);
    let otf = font_bytes(OTF);

    let mut many_tables = ttf.clone();
    many_tables[4..6].copy_from_slice(&u16::MAX.to_be_bytes());
    // Point every table record past the end of the file.
    let mut wild_offsets = ttf.clone();
    let table_count = usize::from(u16::from_be_bytes([ttf[4], ttf[5]]));
    for table in 0..table_count {
        let record = 12 + table * 16;
        wild_offsets[record + 8..record + 12].copy_from_slice(&0xFFFF_FFF0_u32.to_be_bytes());
    }
    let mut unknown_magic = ttf.clone();
    unknown_magic[..4].copy_from_slice(b"wOFF");

    let png = fs::read(fixtures_dir().join("a2_sample_quad.png")).expect("png fixture");
    let mp4 = fs::read(fixtures_dir().join("v1_bt709_quads.mp4")).expect("mp4 fixture");

    let cases: Vec<(&str, &str, Vec<u8>)> = vec![
        ("empty ttf", "empty.ttf", Vec::new()),
        ("empty otf", "empty.otf", Vec::new()),
        ("magic only ttf", "magic.ttf", ttf[..4].to_vec()),
        ("magic only otf", "magic.otf", otf[..4].to_vec()),
        ("truncated table directory", "directory.ttf", ttf[..20].to_vec()),
        ("ttf cut in half", "half.ttf", ttf[..ttf.len() / 2].to_vec()),
        ("otf cut in half", "half.otf", otf[..otf.len() / 2].to_vec()),
        ("impossible table count", "tables.ttf", many_tables),
        ("out-of-range table offsets", "offsets.ttf", wild_offsets),
        ("WOFF magic", "woff.ttf", unknown_magic),
        ("text named ttf", "text.ttf", b"this is not a font at all\n".to_vec()),
        ("PNG named ttf", "png.ttf", png),
        ("MP4 named otf", "mp4.otf", mp4),
    ];
    for (label, file_name, bytes) in cases {
        let source = tmp.path().join(file_name);
        fs::write(&source, &bytes).expect("write malformed font");
        assert_import_rejected(&project_dir, &source, label);
        assert_eq!(
            fs::read(&source).expect("source after"),
            bytes,
            "{label}: a rejected source must stay untouched"
        );
    }
}

#[test]
fn adversarial_oversized_font_is_rejected_without_residue() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = new_project(&tmp, "oversized");
    import(&project_dir, &font_fixture(TTF), "media-anchor-ttf");

    // Sparse 512 MiB file with a valid font at the start: it costs no disk space here, but reading
    // or allocating it before checking the size would.
    let source = tmp.path().join("huge.ttf");
    fs::copy(font_fixture(TTF), &source).expect("copy fixture");
    fs::OpenOptions::new()
        .write(true)
        .open(&source)
        .and_then(|file| file.set_len(512 * 1024 * 1024))
        .expect("extend sparse font");
    assert_import_rejected(&project_dir, &source, "512 MiB font");
}

#[test]
fn adversarial_bit_flipped_fonts_never_panic_and_never_leave_partial_assets() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = new_project(&tmp, "bitflips");
    import(&project_dir, &font_fixture(TTF), "media-anchor-ttf");

    // Deterministic xorshift, so a failure always reproduces.
    let mut state: u64 = 0x0169_2026_1221_cafe;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state >> 33).expect("31-bit value fits usize")
    };
    for (name, extension) in [(TTF, "ttf"), (OTF, "otf")] {
        let pristine = font_bytes(name);
        for round in 0..96 {
            let mut bytes = pristine.clone();
            for _ in 0..=(next() % 6) {
                let at = next() % bytes.len();
                bytes[at] = u8::try_from(next() % 256).expect("byte");
            }
            let source = tmp.path().join(format!("flip-{round}.{extension}"));
            fs::write(&source, &bytes).expect("write corrupted font");

            let before = files_below(&project_dir);
            match smart_media_import(
                &project_dir,
                &source,
                &format!("media-{extension}-{round}"),
                ImportOptions::default(),
            ) {
                Ok(media) => {
                    media.validate().expect("accepted record validates");
                    let stored =
                        resolve_smart_media_path(&project_dir, &media).expect("resolve asset");
                    assert_eq!(fs::read(stored).expect("asset bytes"), bytes);
                }
                Err(_) => assert_eq!(
                    files_below(&project_dir),
                    before,
                    "corrupted {extension} round {round} left a partial asset"
                ),
            }
        }
    }
}

#[test]
fn adversarial_font_import_never_writes_outside_the_project() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = new_project(&tmp, "contained");
    import(&project_dir, &font_fixture(TTF), "media-anchor-ttf");

    let outside_before = files_below(tmp.path());
    let absolute = tmp.path().join("absolute.ttf").to_string_lossy().into_owned();
    for name in ["../evil.ttf", "fonts/../../evil.ttf", "..", "", &absolute] {
        let result = smart_media_import(
            &project_dir,
            &font_fixture(TTF),
            "media-escape",
            ImportOptions {
                asset_file_name: Some(name.to_string()),
                is_ai_generated: false,
            },
        );
        assert!(result.is_err(), "asset name `{name}` must be rejected");
        assert_eq!(files_below(tmp.path()), outside_before, "asset name `{name}`");
    }

    #[cfg(unix)]
    for link in ["assets", "assets/fonts"] {
        let (linked_project, _) = new_project(&tmp, &format!("linked-{}", link.len()));
        let outside = tmp.path().join(format!("outside-{}", link.len()));
        fs::create_dir(&outside).expect("mkdir outside");
        let link_path = linked_project.join(link);
        fs::create_dir_all(link_path.parent().expect("link parent")).expect("mkdir parent");
        if fs::symlink_metadata(&link_path).is_ok() {
            fs::remove_dir(&link_path).expect("replace empty directory with symlink");
        }
        std::os::unix::fs::symlink(&outside, &link_path).expect("symlink directory");

        let result = smart_media_import(
            &linked_project,
            &font_fixture(TTF),
            "media-linked",
            ImportOptions::default(),
        );
        if link == "assets" {
            assert!(result.is_err(), "a symlinked assets/ must be rejected");
        }
        assert!(
            files_below(&outside).is_empty(),
            "a symlinked `{link}` must never receive font bytes"
        );
    }
}

fn clip(media_id: &str) -> Clip {
    Clip {
        id: "clip-1".to_string(),
        name: "Clip".to_string(),
        media_id: media_id.to_string(),
        timeline_in: Ticks::ZERO,
        duration: Ticks::from_seconds(1).expect("1s"),
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        opacity: 1.0,
        transform: Transform2D {
            x: 64.0,
            y: 48.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
    }
}

fn timed(tracks: Vec<Track>) -> Composition {
    Composition {
        id: "comp-1".to_string(),
        name: "Timed".to_string(),
        body: CompositionKind::Timed {
            timeline: Timeline {
                width: 128,
                height: 96,
                background: ColorRgba::from_u8(0, 0, 0, 255),
                frame_rate: FrameRate::FPS_30,
                duration: Ticks::from_seconds(1).expect("1s"),
                tracks,
            },
        },
    }
}

#[test]
fn adversarial_font_record_cannot_back_an_image_video_overlay_or_audio_layer() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut base) = new_project(&tmp, "layer-sources");
    let font = import(&project_dir, &font_fixture(TTF), "media-font");
    base.media.insert(font.id.clone(), font);
    base.validate().expect("Project holding only the font validates");

    let mut as_image = base.clone();
    as_image.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![Layer {
                        id: "layer-1".to_string(),
                        name: "Layer".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: clip("media-font").transform,
                        content: LayerKind::Image {
                            media_id: "media-font".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    assert!(as_image.validate().is_err(), "font used as an image layer");

    for kind in [TrackKind::Video, TrackKind::Overlay] {
        let mut as_clip = base.clone();
        as_clip.compositions.insert(
            "comp-1".to_string(),
            timed(vec![Track {
                id: "track-1".to_string(),
                name: "Track".to_string(),
                kind,
                visible: true,
                clips: vec![clip("media-font")],
            }]),
        );
        assert!(as_clip.validate().is_err(), "font used on a {kind:?} track");
    }

    let mut as_audio = base.clone();
    as_audio
        .compositions
        .insert("comp-1".to_string(), timed(Vec::new()));
    let added = as_audio.add_audio_track(
        "comp-1",
        AudioTrack {
            id: "audio-1".to_string(),
            name: "Audio".to_string(),
            gain: 1.0,
            muted: false,
            clips: vec![AudioClip {
                id: "audio-clip-1".to_string(),
                name: "Clip".to_string(),
                media_id: "media-font".to_string(),
                timeline_in: Ticks::ZERO,
                duration: Ticks::from_seconds(1).expect("1s"),
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                gain: 1.0,
                muted: false,
            }],
        },
    );
    assert!(added.is_err(), "font used on an audio track");
}

#[test]
fn adversarial_relink_never_swaps_a_font_for_another_kind_or_a_broken_file() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = new_project(&tmp, "relink");
    let font = import(&project_dir, &font_fixture(TTF), "media-font");
    let image = import(
        &project_dir,
        &fixtures_dir().join("a2_sample_quad.png"),
        "media-image",
    );

    let truncated = tmp.path().join("truncated.ttf");
    let bytes = font_bytes(TTF);
    fs::write(&truncated, &bytes[..bytes.len() / 2]).expect("write truncated font");

    for (label, existing, candidate) in [
        ("font to PNG", &font, fixtures_dir().join("a2_sample_quad.png")),
        ("font to truncated font", &font, truncated),
        ("image to font", &image, font_fixture(TTF)),
    ] {
        let result = relink_smart_media(
            &project_dir,
            existing,
            &candidate,
            RelinkOptions {
                require_checksum_match: false,
            },
        );
        assert!(result.is_err(), "relinking {label} must fail, got {result:?}");
    }
}

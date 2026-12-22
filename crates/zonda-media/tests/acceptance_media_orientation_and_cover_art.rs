//! Ticket #180: embedded cover art, display rotation / sample aspect ratio, unsafe import sources,
//! and `AsyncVideoDecoder` error recovery.
//!
//! The `tests/fixtures/media_*` clips were made locally (FFmpeg n9.0.2, libx264) with:
//!
//! ```sh
//! FF="ffmpeg -loglevel error -y"; X="-fflags +bitexact -map_metadata -1"
//! # Solid quads, coded order: red | lime over blue | yellow.
//! quads() { # <half width> <output> <sar> <fps> <seconds> <keyframe interval>
//!   T="s=$1x24:r=$4:d=$5"
//!   $FF -filter_complex "color=red:$T[a];color=lime:$T[b];color=blue:$T[c];color=yellow:$T[d];[a][b][c][d]xstack=inputs=4:layout=0_0|w0_0|0_h0|w0_h0,scale=out_color_matrix=bt709:out_range=tv,setsar=$3,format=yuv420p" \
//!     -c:v libx264 -crf 18 -g $6 -bf 0 -x264-params threads=1:colorprim=bt709:transfer=bt709:colormatrix=bt709 -flags +bitexact $X $2
//! }
//! quads 32 media_quads.mp4 1 10 1 5       # coded 64x48, square pixels
//! quads 32 media_quads_1fps.mp4 1 1 8 4
//! quads 36 media_sar43.mp4 4/3 10 1 5     # coded 72x48, displayed 96x48
//! for r in 90 180 270; do $FF -display_rotation $r -i media_quads.mp4 -c copy $X media_rot$r.mp4; done
//! $FF -display_rotation 90 -i media_sar43.mp4 -c copy $X media_sar43_rot90.mp4
//! $FF -f lavfi -i color=orange:s=96x96:d=0.1 -frames:v 1 cover.png
//! $FF -f lavfi -i color=orange:s=96x96:d=0.1 -frames:v 1 -flags +bitexact cover.jpg
//! $FF -i cover.jpg -i media_quads.mp4 -map 0:v -map 1:v -c copy -disposition:v:0 attached_pic $X media_video_with_cover.mp4
//! $FF -f lavfi -i "sine=frequency=440:duration=1:sample_rate=44100" -i cover.jpg -map 0:a -map 1:v -c:a libmp3lame -b:a 32k -c:v copy -disposition:v attached_pic -id3v2_version 3 $X media_cover.mp3
//! $FF -f lavfi -i "sine=frequency=440:duration=1:sample_rate=44100" -i cover.jpg -map 0:a -map 1:v -c:a aac -b:a 32k -c:v copy -disposition:v attached_pic $X media_cover.m4a
//! $FF -f lavfi -i "sine=frequency=440:duration=0.25:sample_rate=16000" -i cover.png -map 0:a -map 1:v -c:a flac -c:v copy -disposition:v attached_pic $X media_cover.flac
//! ```
//!
//! The expected quads are what `ffmpeg` autorotation prints for each clip:
//! `ffmpeg -i <clip> -frames:v 1 -vf "format=rgb24,scale=2:2:flags=area" -f rawvideo -`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, MAX_CANVAS_DIMENSION, MediaKind, MediaStorage, SmartMedia,
    init_project_in_dir, resolve_smart_media_path, save_project_dir, sha256_file,
};
use zonda_media::{
    AsyncVideoDecoder, ImportOptions, MediaError, RelinkOptions, VideoDecoderSession, VideoFrame,
    consolidate_project_media, decode_frame_at, probe_audio, probe_video, relink_smart_media,
    smart_media_import,
};
use zonda_time::Ticks;

/// Upper bound for a call that must not block. Only reached when the call hangs.
const HANG_LIMIT: Duration = Duration::from_secs(10);

const RED: char = 'R';
const LIME: char = 'G';
const BLUE: char = 'B';
const YELLOW: char = 'Y';

struct OrientationCase {
    fixture: &'static str,
    display: (u32, u32),
    /// Displayed colours: top-left, top-right, bottom-left, bottom-right.
    quads: [char; 4],
}

const ORIENTATION_CASES: [OrientationCase; 6] = [
    OrientationCase {
        fixture: "media_quads.mp4",
        display: (64, 48),
        quads: [RED, LIME, BLUE, YELLOW],
    },
    OrientationCase {
        fixture: "media_rot90.mp4",
        display: (48, 64),
        quads: [LIME, YELLOW, RED, BLUE],
    },
    OrientationCase {
        fixture: "media_rot180.mp4",
        display: (64, 48),
        quads: [YELLOW, BLUE, LIME, RED],
    },
    OrientationCase {
        fixture: "media_rot270.mp4",
        display: (48, 64),
        quads: [BLUE, RED, YELLOW, LIME],
    },
    OrientationCase {
        fixture: "media_sar43.mp4",
        display: (96, 48),
        quads: [RED, LIME, BLUE, YELLOW],
    },
    OrientationCase {
        fixture: "media_sar43_rot90.mp4",
        display: (48, 96),
        quads: [LIME, YELLOW, RED, BLUE],
    },
];

const COVER_ART_AUDIO: [&str; 3] = ["media_cover.mp3", "media_cover.m4a", "media_cover.flac"];

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-media sits two levels below repo root")
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn millis(ms: i64) -> Ticks {
    Ticks::from_millis(ms).expect("milliseconds to ticks")
}

fn new_project(tmp: &TempDir, name: &str) -> PathBuf {
    init_project_in_dir(&tmp.path().join(name), name, "2026-12-22T10:00:00Z")
        .expect("init project")
        .0
}

fn asset_count(project_dir: &Path) -> usize {
    match fs::read_dir(project_dir.join(ASSETS_DIR_NAME)) {
        Ok(entries) => entries.count(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => 0,
        Err(err) => panic!("read assets dir: {err}"),
    }
}

/// Runs `call` on its own thread so that a hang is a test failure and not a stuck test run.
fn bounded<T: Send + 'static>(label: &str, call: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(call());
    });
    match rx.recv_timeout(HANG_LIMIT) {
        Ok(value) => value,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("{label}: still blocked after {HANG_LIMIT:?}")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("{label}: panicked"),
    }
}

fn classify(rgb: &[u8]) -> char {
    match (rgb[0], rgb[1], rgb[2]) {
        (190.., ..=70, ..=70) => RED,
        (..=70, 190.., ..=70) => LIME,
        (..=70, ..=70, 190..) => BLUE,
        (190.., 190.., ..=70) => YELLOW,
        _ => '?',
    }
}

/// Checks the frame size, plane sizes, and the colour near the outer corner, the centre and the
/// inner corner of each quadrant.
fn assert_frame(frame: &VideoFrame, display: (u32, u32), quads: [char; 4], label: &str) {
    let (width, height) = display;
    assert_eq!((frame.width, frame.height), display, "{label}: frame size");
    let (w, h) = (width as usize, height as usize);
    assert_eq!(frame.y_plane.len(), w * h, "{label}: Y plane size");
    let chroma_len = w.div_ceil(2) * h.div_ceil(2);
    assert_eq!(frame.u_plane.len(), chroma_len, "{label}: U plane size");
    assert_eq!(frame.v_plane.len(), chroma_len, "{label}: V plane size");

    let rgba = frame.to_rgba8().expect("frame to RGBA");
    for (x, y) in [(2, 2), (w / 4, h / 4), (w * 3 / 8, h * 3 / 8)] {
        for (quadrant, (px, py)) in [
            (x, y),
            (w - 1 - x, y),
            (x, h - 1 - y),
            (w - 1 - x, h - 1 - y),
        ]
        .into_iter()
        .enumerate()
        {
            let at = (py * w + px) * 4;
            let rgb = &rgba[at..at + 3];
            assert_eq!(
                classify(rgb),
                quads[quadrant],
                "{label}: pixel ({px}, {py}) of {width}x{height} is {rgb:?}"
            );
        }
    }
}

/// Copies `fixture_name` to `dst` with the payload that starts `skip` bytes after the only
/// `box_type` tag replaced by `payload`.
fn write_patched_box(
    dst: &Path,
    fixture_name: &str,
    box_type: &[u8; 4],
    skip: usize,
    payload: &[u8],
) {
    let mut bytes = fs::read(fixture(fixture_name)).expect("read fixture");
    let tags: Vec<usize> = bytes
        .windows(4)
        .enumerate()
        .filter_map(|(at, window)| (window == box_type).then_some(at))
        .collect();
    assert_eq!(tags.len(), 1, "fixture must have exactly one patched box");
    let start = tags[0] + 4 + skip;
    bytes[start..start + payload.len()].copy_from_slice(payload);
    fs::write(dst, bytes).expect("write patched clip");
}

fn write_with_sar(dst: &Path, fixture_name: &str, num: u32, den: u32) {
    let mut payload = num.to_be_bytes().to_vec();
    payload.extend_from_slice(&den.to_be_bytes());
    write_patched_box(dst, fixture_name, b"pasp", 0, &payload);
}

fn write_with_matrix(dst: &Path, matrix: [i32; 9]) {
    let payload: Vec<u8> = matrix.iter().flat_map(|v| v.to_be_bytes()).collect();
    // The matrix follows 40 bytes of version/flags, times, id, duration, layer and volume.
    write_patched_box(dst, "media_quads.mp4", b"tkhd", 40, &payload);
}

/// Seeks a fresh async decoder to `target` and returns the frame it hands to the viewport.
fn async_frame(path: &Path, target: Ticks) -> VideoFrame {
    let mut decoder = AsyncVideoDecoder::open(path, Box::new(|| {})).expect("open async decoder");
    let (width, height) = (decoder.probe().width, decoder.probe().height);
    decoder.request_seek(target);
    assert!(
        decoder.wait_until_settled(HANG_LIMIT),
        "decoder must settle"
    );
    assert_eq!(decoder.last_error(), None);
    let frame = decoder
        .handoff()
        .try_take_newer(0)
        .expect("published frame");
    decoder.stop();
    assert_eq!(
        (frame.width, frame.height),
        (width, height),
        "async probe size"
    );
    frame
}

// ---------------------------------------------------------------------------------------------
// Rotation and sample aspect ratio
// ---------------------------------------------------------------------------------------------

#[test]
fn probe_and_every_decoder_agree_on_display_orientation_and_aspect_ratio() {
    for OrientationCase {
        fixture: name,
        display,
        quads,
    } in ORIENTATION_CASES
    {
        let path = fixture(name);
        let probe = probe_video(&path).expect("probe clip");
        assert_eq!((probe.width, probe.height), display, "{name}: probe size");
        assert_eq!(probe.frame_count, 10, "{name}: frame count");

        let mut session = VideoDecoderSession::open(&path).expect("open session");
        assert_eq!(
            (session.probe().width, session.probe().height),
            display,
            "{name}: session probe size"
        );
        // Start, a later GOP, then backwards: seeks and resets must keep the orientation.
        for ms in [0, 300, 800, 100] {
            let frame = session.decode_at(millis(ms)).expect("session decode");
            assert_frame(&frame, display, quads, &format!("{name} session {ms} ms"));
        }

        for ms in [0, 700] {
            let one_shot = decode_frame_at(&path, millis(ms)).expect("decode_frame_at");
            assert_frame(
                &one_shot,
                display,
                quads,
                &format!("{name} one-shot {ms} ms"),
            );
            let scrubbed = async_frame(&path, millis(ms));
            assert_frame(&scrubbed, display, quads, &format!("{name} async {ms} ms"));
        }
    }
}

#[test]
fn async_playback_keeps_display_orientation_across_recycled_frames() {
    let mut decoder =
        AsyncVideoDecoder::open(&fixture("media_sar43_rot90.mp4"), Box::new(|| {})).expect("open");
    let handoff = decoder.handoff();
    let mut uploaded_seq = 0;
    for frame_idx in 0..10 {
        decoder.request_frame(millis(frame_idx * 100));
        assert!(decoder.wait_until_settled(HANG_LIMIT));
        let frame = handoff
            .try_take_newer(uploaded_seq)
            .unwrap_or_else(|| panic!("no frame {frame_idx}: {:?}", decoder.last_error()));
        assert_frame(
            &frame,
            (48, 96),
            [LIME, YELLOW, RED, BLUE],
            &format!("playback frame {frame_idx}"),
        );
        uploaded_seq = frame.seq;
        handoff.recycle(frame);
    }
    decoder.stop();
}

#[test]
fn display_width_is_the_nearest_whole_pixel_for_uneven_aspect_ratios() {
    let tmp = TempDir::new().expect("tempdir");
    // Coded 64x48. 71.11 -> 71 (odd), 58.18 -> 58, 77.58 -> 78 (rounds up), 68.27 -> 68.
    for (num, den, width) in [(10, 9, 71), (10, 11, 58), (40, 33, 78), (16, 15, 68)] {
        let label = format!("SAR {num}:{den}");
        let clip = tmp.path().join(format!("sar_{num}_{den}.mp4"));
        write_with_sar(&clip, "media_quads.mp4", num, den);
        let probe = probe_video(&clip).expect("probe");
        assert_eq!(
            (probe.width, probe.height),
            (width, 48),
            "{label}: probe size"
        );
        let frame = decode_frame_at(&clip, millis(200)).expect("decode");
        assert_frame(&frame, (width, 48), [RED, LIME, BLUE, YELLOW], &label);
    }

    // The width is scaled before a 90 degree turn swaps it with the height: 72 * 10/9 = 80.
    let turned = tmp.path().join("turned.mp4");
    write_with_sar(&turned, "media_sar43_rot90.mp4", 10, 9);
    let probe = probe_video(&turned).expect("probe turned");
    assert_eq!((probe.width, probe.height), (48, 80));
    let frame = decode_frame_at(&turned, Ticks::ZERO).expect("decode turned");
    assert_frame(
        &frame,
        (48, 80),
        [LIME, YELLOW, RED, BLUE],
        "SAR 10:9 turned",
    );

    // An unknown (0:1) aspect ratio means square pixels.
    let unknown = tmp.path().join("unknown.mp4");
    write_with_sar(&unknown, "media_quads.mp4", 0, 1);
    let probe = probe_video(&unknown).expect("probe unknown SAR");
    assert_eq!((probe.width, probe.height), (64, 48));
}

#[test]
fn import_and_relink_record_display_dimensions() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp, "display-size");
    for (idx, case) in ORIENTATION_CASES.iter().enumerate() {
        let media_id = format!("clip-{idx}");
        let imported = smart_media_import(
            &project_dir,
            &fixture(case.fixture),
            &media_id,
            ImportOptions::default(),
        )
        .expect("import clip");
        assert_eq!(imported.kind, MediaKind::Video);
        assert_eq!(
            (imported.width, imported.height),
            case.display,
            "{}: imported size",
            case.fixture
        );

        // A missing clip relinked to this file takes over the display size as well.
        let missing = missing_record(&tmp, &media_id, MediaKind::Video, "gone.mp4");
        let outcome = relink_smart_media(
            &project_dir,
            &missing,
            &fixture(case.fixture),
            RelinkOptions::default(),
        )
        .expect("relink clip");
        assert_eq!(outcome.media.kind, MediaKind::Video);
        assert_eq!(
            (outcome.media.width, outcome.media.height),
            case.display,
            "{}: relinked size",
            case.fixture
        );
    }
}

#[test]
fn adversarial_display_matrices_and_aspect_ratios_never_panic_or_exceed_canvas_bounds() {
    let tmp = TempDir::new().expect("tempdir");
    let mut clips = Vec::new();

    let sars = [
        (u32::MAX, 1),
        (1, u32::MAX),
        (u32::MAX, u32::MAX),
        (i32::MAX as u32, 1),
        (1, i32::MAX as u32),
        (0x8000_0000, 1),
        (1, 0x8000_0000),
        (1, 0),
        (0, 0),
        (32_767, 1),
        (1, 32_767),
        (256, 1), // Exactly MAX_CANVAS_DIMENSION wide.
        (257, 1),
    ];
    for (num, den) in sars {
        for base in ["media_quads.mp4", "media_sar43_rot90.mp4"] {
            let clip = tmp.path().join(format!("sar_{num}_{den}_{base}"));
            write_with_sar(&clip, base, num, den);
            clips.push(clip);
        }
    }

    const ONE: i32 = 1 << 16;
    const W: i32 = 1 << 30;
    let diagonal = 46_341;
    let matrices = [
        [0; 9],
        [i32::MIN; 9],
        [i32::MAX; 9],
        [i32::MIN, 0, 0, 0, i32::MIN, 0, 0, 0, W],
        [0, i32::MIN, 0, i32::MAX, 0, 0, 0, 0, W],
        [1, 0, 0, 0, 1, 0, 0, 0, 1],
        [0, 1, 0, -1, 0, 0, 0, 0, W],
        [diagonal, diagonal, 0, -diagonal, diagonal, 0, 0, 0, W],
        [-ONE, 0, 0, 0, ONE, 0, 0, 0, W],
        [ONE, ONE, 0, ONE, ONE, 0, 0, 0, W],
        [i32::MAX, 0, 0, 0, 1, 0, 0, 0, W],
        [1, 0, 0, 0, i32::MAX, 0, 0, 0, W],
        [ONE, 0, i32::MIN, 0, ONE, i32::MAX, i32::MIN, i32::MAX, 0],
    ];
    for (idx, matrix) in matrices.into_iter().enumerate() {
        let clip = tmp.path().join(format!("matrix_{idx}.mp4"));
        write_with_matrix(&clip, matrix);
        clips.push(clip);
    }

    for (idx, clip) in clips.into_iter().enumerate() {
        let label = clip.display().to_string();
        let project_dir = new_project(&tmp, &format!("hostile-{idx}"));
        bounded(&label.clone(), move || {
            let probed = probe_video(&clip).map(|probe| (probe.width, probe.height));
            if let Ok((width, height)) = &probed {
                let allowed = 1..=MAX_CANVAS_DIMENSION;
                assert!(
                    allowed.contains(width) && allowed.contains(height),
                    "{label}: probed {width}x{height}"
                );
            }

            let one_shot = decode_frame_at(&clip, Ticks::ZERO);
            let session =
                VideoDecoderSession::open(&clip).and_then(|mut s| s.decode_at(Ticks::ZERO));
            for frame in [one_shot, session].into_iter().flatten() {
                let probed = probed
                    .as_ref()
                    .expect("a clip that decodes must also probe");
                assert_eq!((frame.width, frame.height), *probed, "{label}: frame size");
            }

            match smart_media_import(&project_dir, &clip, "hostile", ImportOptions::default()) {
                Ok(media) => {
                    let probed = probed.as_ref().expect("an imported video must also probe");
                    assert_eq!(media.kind, MediaKind::Video, "{label}");
                    assert_eq!((media.width, media.height), *probed, "{label}: media size");
                }
                Err(_) => assert_eq!(asset_count(&project_dir), 0, "{label}: residue in assets/"),
            }
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Embedded cover art
// ---------------------------------------------------------------------------------------------

/// A Path Reference record whose source file no longer exists.
fn missing_record(tmp: &TempDir, id: &str, kind: MediaKind, file_name: &str) -> SmartMedia {
    let root = fs::canonicalize(tmp.path()).expect("canonical tmp");
    let (width, height) = match kind {
        MediaKind::Audio | MediaKind::Font => (0, 0),
        MediaKind::Video | MediaKind::Image => (128, 96),
    };
    SmartMedia {
        id: id.to_string(),
        kind,
        storage: MediaStorage::PathReference,
        asset_path: root
            .join("unplugged-drive")
            .join(file_name)
            .to_string_lossy()
            .into_owned(),
        sha256: "0".repeat(64),
        size_bytes: 1,
        width,
        height,
        duration: None,
    }
}

#[test]
fn audio_with_embedded_cover_art_has_no_video_stream() {
    for name in COVER_ART_AUDIO {
        let path = fixture(name);
        assert!(
            matches!(probe_video(&path), Err(MediaError::NoVideoStream { .. })),
            "{name}: cover art must not probe as video, got {:?}",
            probe_video(&path)
        );
        assert!(VideoDecoderSession::open(&path).is_err(), "{name}: session");
        assert!(
            AsyncVideoDecoder::open(&path, Box::new(|| {})).is_err(),
            "{name}: async decoder"
        );
        assert!(
            decode_frame_at(&path, Ticks::ZERO).is_err(),
            "{name}: one-shot"
        );
        probe_audio(&path).expect("cover art must not hide the audio stream");
    }
}

#[test]
fn audio_with_embedded_cover_art_imports_relinks_and_consolidates_as_audio() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) =
        init_project_in_dir(&tmp.path().join("album"), "Album", "2026-12-22T10:00:00Z")
            .expect("init project");
    for (idx, name) in COVER_ART_AUDIO.into_iter().enumerate() {
        let source = tmp.path().join(name);
        fs::copy(fixture(name), &source).expect("copy fixture");
        let sha256 = sha256_file(&source).expect("hash source");
        let duration = probe_audio(&source).expect("probe audio").duration;

        let imported = smart_media_import(
            &project_dir,
            &source,
            &format!("import-{idx}"),
            ImportOptions::default(),
        )
        .expect("import audio with cover art");
        assert_eq!(imported.kind, MediaKind::Audio, "{name}: imported kind");
        assert_eq!(
            (imported.width, imported.height),
            (0, 0),
            "{name}: audio has no size"
        );
        assert_eq!(imported.duration, Some(duration), "{name}: duration");
        assert_eq!(imported.sha256, sha256, "{name}: checksum");
        let copied = resolve_smart_media_path(&project_dir, &imported).expect("resolve import");
        assert_eq!(
            sha256_file(&copied).expect("hash copy"),
            sha256,
            "{name}: copy"
        );

        let media_id = format!("relink-{idx}");
        let missing = missing_record(&tmp, &media_id, MediaKind::Audio, name);
        let relinked =
            relink_smart_media(&project_dir, &missing, &source, RelinkOptions::default())
                .unwrap_or_else(|err| panic!("{name}: relink audio with cover art: {err}"));
        assert_eq!(
            relinked.media.kind,
            MediaKind::Audio,
            "{name}: relinked kind"
        );
        assert_eq!((relinked.media.width, relinked.media.height), (0, 0));

        // The same file is no replacement for a missing video.
        let missing_video = missing_record(&tmp, "a-video", MediaKind::Video, "take.mp4");
        let err = relink_smart_media(
            &project_dir,
            &missing_video,
            &source,
            RelinkOptions::default(),
        )
        .expect_err("cover art must not stand in for a video");
        assert!(
            matches!(
                err,
                MediaError::KindMismatch {
                    expected: MediaKind::Video,
                    found: MediaKind::Audio,
                    ..
                }
            ),
            "{name}: got {err:?}"
        );

        let consolidate_id = format!("consolidate-{idx}");
        project.media.insert(
            consolidate_id.clone(),
            SmartMedia {
                id: consolidate_id,
                asset_path: fs::canonicalize(&source)
                    .expect("canonical source")
                    .to_string_lossy()
                    .into_owned(),
                sha256,
                size_bytes: fs::metadata(&source).expect("source metadata").len(),
                duration: Some(duration),
                ..missing
            },
        );
    }

    save_project_dir(&project_dir, &project).expect("save project");
    let report = consolidate_project_media(&project_dir, &project, &[])
        .expect("consolidate audio with cover art");
    assert_eq!(report.consolidated.len(), COVER_ART_AUDIO.len());
    for entry in &report.consolidated {
        assert_ne!(
            entry.storage,
            MediaStorage::PathReference,
            "{}",
            entry.media_id
        );
    }
}

#[test]
fn video_with_embedded_cover_art_keeps_its_video_stream() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp, "covered-video");
    let path = fixture("media_video_with_cover.mp4");
    let quads = [RED, LIME, BLUE, YELLOW];

    let probe = probe_video(&path).expect("probe video with cover art");
    assert_eq!((probe.width, probe.height), (64, 48));
    assert_eq!(probe.codec_name, "h264");
    assert_eq!(probe.frame_count, 10);
    let one_shot = decode_frame_at(&path, millis(700)).expect("decode");
    assert_frame(&one_shot, (64, 48), quads, "one-shot");
    assert_frame(&async_frame(&path, millis(700)), (64, 48), quads, "async");
    let mut session = VideoDecoderSession::open(&path).expect("open session");
    let frame = session.decode_at(millis(700)).expect("session decode");
    assert_frame(&frame, (64, 48), quads, "session");

    let media = smart_media_import(&project_dir, &path, "covered", ImportOptions::default())
        .expect("import");
    assert_eq!(media.kind, MediaKind::Video);
    assert_eq!((media.width, media.height), (64, 48));
}

// ---------------------------------------------------------------------------------------------
// Import sources that are not regular files
// ---------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn adversarial_import_refuses_named_pipes_and_directories_without_blocking() {
    use std::os::unix::ffi::OsStrExt;

    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp, "pipes");
    for ext in ["mp4", "mp3", "png", "ttf"] {
        let pipe = tmp.path().join(format!("pipe.{ext}"));
        let c_path = std::ffi::CString::new(pipe.as_os_str().as_bytes()).expect("C path");
        // SAFETY: `c_path` is a valid NUL-terminated string that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0, "mkfifo");
        let folder = tmp.path().join(format!("folder.{ext}"));
        fs::create_dir(&folder).expect("mkdir");

        for source in [pipe, folder] {
            let label = format!("import {}", source.display());
            let dir = project_dir.clone();
            let result = bounded(&label, move || {
                smart_media_import(&dir, &source, "not-a-file", ImportOptions::default())
            });
            assert!(result.is_err(), "{label}: must be refused");
            assert_eq!(asset_count(&project_dir), 0, "{label}: residue in assets/");
        }
    }
}

#[test]
fn adversarial_import_refuses_truncated_images_without_residue() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp, "truncated");
    let png = fs::read(fixture("a2_sample_quad.png")).expect("read image");
    let source = tmp.path().join("header-only.png");
    fs::write(&source, &png[..33]).expect("write PNG signature and header");
    for is_ai_generated in [false, true] {
        let options = ImportOptions {
            asset_file_name: None,
            is_ai_generated,
        };
        let result = smart_media_import(&project_dir, &source, "truncated", options);
        assert!(result.is_err(), "a header-only PNG must be refused");
        assert_eq!(asset_count(&project_dir), 0, "residue in assets/");
    }
}

#[cfg(unix)]
#[test]
fn adversarial_import_refuses_symlinked_sources_of_every_media_kind() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp, "links");
    for name in [
        "v1_bt709_quads.mp4",
        "media_cover.mp3",
        "media_cover.flac",
        "a2_sample_quad.png",
    ] {
        let target = tmp.path().join(name);
        fs::copy(fixture(name), &target).expect("copy fixture");
        let link = tmp.path().join(format!("link-{name}"));
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        for is_ai_generated in [false, true] {
            let options = ImportOptions {
                asset_file_name: None,
                is_ai_generated,
            };
            let result = smart_media_import(&project_dir, &link, "linked", options);
            assert!(result.is_err(), "{name}: symlinked source must be refused");
            assert_eq!(asset_count(&project_dir), 0, "{name}: residue in assets/");
        }
        // The file behind the link is fine on its own.
        let id = format!("direct-{}", name.replace('.', "-"));
        let direct_project = new_project(&tmp, &id);
        smart_media_import(&direct_project, &target, &id, ImportOptions::default())
            .unwrap_or_else(|err| panic!("{name}: direct import: {err}"));
    }
}

// ---------------------------------------------------------------------------------------------
// Decode worker errors
// ---------------------------------------------------------------------------------------------

fn wait_for_error(decoder: &AsyncVideoDecoder, label: &str) -> String {
    let deadline = Instant::now() + HANG_LIMIT;
    loop {
        if let Some(err) = decoder.last_error() {
            return err;
        }
        assert!(Instant::now() < deadline, "{label}: no error reported");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn fatal_worker_exit_fails_every_later_request_and_unblocks_waiters() {
    // A wakeup callback that panics takes the decode thread down with it.
    let mut decoder = AsyncVideoDecoder::open(
        &fixture("media_quads.mp4"),
        Box::new(|| panic!("simulated wakeup failure")),
    )
    .expect("open decoder");

    // Far longer than the assertion below allows, so a stalled wait cannot pass.
    let long_timeout = Duration::from_secs(20);
    let assert_prompt_wait = |decoder: &AsyncVideoDecoder, label: &str| {
        let started = Instant::now();
        let _ = decoder.wait_until_settled(long_timeout);
        let waited = started.elapsed();
        assert!(
            waited < HANG_LIMIT,
            "{label}: wait_until_settled took {waited:?}"
        );
    };

    decoder.request_frame(Ticks::ZERO);
    assert_prompt_wait(&decoder, "request that kills the worker");
    let _ = wait_for_error(&decoder, "worker exit");

    for ms in [0, 500, 900] {
        decoder.request_seek(millis(ms));
        assert!(
            decoder.last_error().is_some(),
            "seek {ms} ms cleared the fatal error"
        );
        assert_prompt_wait(&decoder, "seek after worker exit");
        assert!(
            decoder.last_error().is_some(),
            "fatal error lost after waiting"
        );

        decoder.request_frame(millis(ms));
        assert!(
            decoder.last_error().is_some(),
            "frame {ms} ms cleared the fatal error"
        );
        assert_prompt_wait(&decoder, "frame after worker exit");
        assert!(
            decoder.last_error().is_some(),
            "fatal error lost after waiting"
        );
    }

    decoder.stop();
    assert!(
        decoder.last_error().is_some(),
        "fatal error lost after stop"
    );
}

/// Copies `media_quads_1fps.mp4` with every packet from 4 s to the end (the second of its two
/// groups of pictures) replaced by bytes that are not H.264, leaving the container intact.
fn write_with_undecodable_tail(dst: &Path) {
    use ffmpeg_next as ffmpeg;

    ffmpeg::init().expect("ffmpeg init");
    let source = fixture("media_quads_1fps.mp4");
    let mut bytes = fs::read(&source).expect("read fixture");
    let mut input = ffmpeg::format::input(&source).expect("open fixture");
    let mut patched = 0;
    for (stream, packet) in input.packets() {
        let tb = stream.time_base();
        let pts = packet.pts().expect("packet pts");
        if pts * i64::from(tb.numerator()) < 4 * i64::from(tb.denominator()) {
            continue;
        }
        let start = usize::try_from(packet.position()).expect("packet position");
        bytes[start..start + packet.size()].fill(0xFF);
        patched += 1;
    }
    assert_eq!(patched, 4, "the second group of pictures must be damaged");
    fs::write(dst, bytes).expect("write damaged clip");
}

#[test]
fn recovering_from_a_transient_error_republishes_the_same_frame() {
    let tmp = TempDir::new().expect("tempdir");
    let clip = tmp.path().join("damaged_tail.mp4");
    write_with_undecodable_tail(&clip);

    let mut decoder = AsyncVideoDecoder::open(&clip, Box::new(|| {})).expect("open decoder");
    let handoff = decoder.handoff();
    let quads = [RED, LIME, BLUE, YELLOW];

    decoder.request_frame(Ticks::ZERO);
    assert!(decoder.wait_until_settled(HANG_LIMIT));
    let mut uploaded_seq = 0;
    for round in 0..3 {
        let frame = handoff.try_take_newer(uploaded_seq).unwrap_or_else(|| {
            panic!(
                "round {round}: frame 0 was not published again (last error {:?})",
                decoder.last_error()
            )
        });
        assert_eq!(frame.pts, Ticks::ZERO, "round {round}: PTS");
        assert_frame(&frame, (64, 48), quads, &format!("round {round}"));
        uploaded_seq = frame.seq;
        handoff.recycle(frame);

        // Too far ahead to decode up to, so the worker jumps into the damaged part.
        decoder.request_frame(millis(7_000));
        let _ = wait_for_error(&decoder, "damaged tail");

        // Unlike a fatal error, this one goes away once a request succeeds.
        decoder.request_frame(Ticks::ZERO);
        assert!(decoder.wait_until_settled(HANG_LIMIT));
        assert_eq!(
            decoder.last_error(),
            None,
            "round {round}: error after recovery"
        );
    }
    decoder.stop();
}

//! What the user reads when a Project cannot be opened because a clip reads past its source.

use std::fs;

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, ColorRgba, Composition, CompositionKind, DocError, MediaKind,
    MediaStorage, PROJECT_FILE_NAME, SmartMedia, Timeline, init_project_in_dir, load_project_dir,
    save_project_dir,
};
use zonda_time::{FrameRate, Rational, Ticks};

/// Ticks of the source before it is cut on disk.
const SOURCE: i64 = 705_600_001;

#[test]
fn a_project_that_does_not_open_names_the_length_and_the_file_to_edit() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) =
        init_project_in_dir(tmp.path(), "Clips", "2026-12-22T10:00:00Z").expect("init");
    let voice = SmartMedia {
        id: "voice".to_string(),
        kind: MediaKind::Audio,
        storage: MediaStorage::CopiedAsset,
        asset_path: "assets/voice.wav".to_string(),
        sha256: "a".repeat(64),
        size_bytes: 4_096,
        width: 0,
        height: 0,
        duration: Some(Ticks::new(SOURCE)),
    };
    project.media.insert(voice.id.clone(), voice);
    let timeline = Timeline {
        width: 128,
        height: 96,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        frame_rate: FrameRate::FPS_30,
        duration: Ticks::new(2 * SOURCE),
        tracks: Vec::new(),
    };
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed { timeline },
        },
    );
    let clip = AudioClip {
        id: "greeting".to_string(),
        name: "Voice".to_string(),
        media_id: "voice".to_string(),
        timeline_in: Ticks::ZERO,
        duration: Ticks::new(SOURCE - 1),
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        gain: 1.0,
        muted: false,
    };
    let track = AudioTrack {
        id: "audio".to_string(),
        name: "Audio".to_string(),
        gain: 1.0,
        muted: false,
        clips: vec![clip],
    };
    project.add_audio_track("comp", track).expect("track");
    save_project_dir(&dir, &project).expect("save");

    let file = dir.join(PROJECT_FILE_NAME);
    let saved = fs::read_to_string(&file).expect("read");
    for (ticks, length) in [
        (70_560_000, "0.100 s"),
        (705_600, "0.001 s"),
        (352_800, "500.000 µs"),
        (1, "0.001 µs"),
    ] {
        let cut = saved.replace(
            &format!("\"duration\": {SOURCE}"),
            &format!("\"duration\": {ticks}"),
        );
        assert_ne!(cut, saved);
        fs::write(&file, cut).expect("write");
        let err = load_project_dir(&dir).expect_err("the clip is too long");
        assert!(
            matches!(&err, DocError::UnusableProjectFile { path, .. } if *path == file),
            "{err:?}"
        );
        let text = err.to_string();
        let file = file.display().to_string();
        for part in ["`greeting`", "`voice`", length, &file] {
            assert!(text.contains(part), "no {part} in: {text}");
        }
    }
}

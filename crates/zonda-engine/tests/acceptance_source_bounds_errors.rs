//! Ticket #182: `zonda-doc` refuses clips that read past the end of their source. Engine edits that
//! the engine already refused still report `EngineError::SourceBoundsOutOfRange` with the clip, and
//! the edits it let through are refused before they reach the disk.

use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, MediaKind, MediaStorage,
    PROJECT_FILE_NAME, Project, SmartMedia, TRANSCRIPT_SCHEMA_VERSION, Timeline, Track, TrackKind,
    TranscriptDocument, TranscriptWord, Transform2D, init_project_in_dir, load_project_dir,
    save_project_dir, save_transcript_asset,
};
use zonda_engine::{EngineError, ProjectEngine};
use zonda_proto::{Command, Transaction};
use zonda_time::{FrameRate, Rational, Ticks};

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";
/// The length of every source in these tests, in ticks.
const SOURCE: i64 = 1_000;

fn half() -> Rational {
    Rational::new(1, 2).expect("1/2")
}

fn voice() -> SmartMedia {
    SmartMedia {
        id: "voice".to_string(),
        kind: MediaKind::Audio,
        storage: MediaStorage::CopiedAsset,
        asset_path: "assets/voice.wav".to_string(),
        sha256: "a".repeat(64),
        size_bytes: 4_096,
        width: 0,
        height: 0,
        duration: Some(Ticks::new(SOURCE)),
    }
}

/// A clip at half speed: `duration` timeline ticks read `duration / 2` source ticks.
fn audio_clip(id: &str, timeline_in: i64, duration: i64) -> AudioClip {
    AudioClip {
        id: id.to_string(),
        name: "Voice".to_string(),
        media_id: "voice".to_string(),
        timeline_in: Ticks::new(timeline_in),
        duration: Ticks::new(duration),
        source_in: Ticks::ZERO,
        playback_rate: half(),
        gain: 1.0,
        muted: false,
    }
}

fn caption_clip(id: &str, timeline_in: i64, duration: i64) -> Clip {
    Clip {
        id: id.to_string(),
        name: "Caption".to_string(),
        media_id: "words".to_string(),
        timeline_in: Ticks::new(timeline_in),
        duration: Ticks::new(duration),
        source_in: Ticks::ZERO,
        playback_rate: half(),
        opacity: 1.0,
        transform: Transform2D::identity(),
    }
}

/// A Project with a Caption track and an Audio track, each with a clip that reads its whole source.
fn seed(tmp: &TempDir) -> (PathBuf, Project) {
    let (dir, mut project) =
        init_project_in_dir(&tmp.path().join("proj"), "Bounds", TIMESTAMP).expect("init");
    let words = TranscriptDocument {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        id: "words".to_string(),
        source_media_id: None,
        language: "en".to_string(),
        words: vec![TranscriptWord {
            index: 0,
            text: "Hello".to_string(),
            start: Ticks::ZERO,
            end: Ticks::new(SOURCE),
            confidence_bps: None,
        }],
    };
    let asset = save_transcript_asset(&dir, &words, None).expect("transcript");
    project.transcripts.insert(words.id, asset);
    project.media.insert("voice".to_string(), voice());
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::new(10_000),
                    tracks: vec![Track {
                        id: "captions".to_string(),
                        name: "Captions".to_string(),
                        kind: TrackKind::Caption,
                        visible: true,
                        clips: vec![caption_clip("cap", 0, 2 * SOURCE)],
                    }],
                },
            },
        },
    );
    project
        .add_audio_track(
            "comp",
            AudioTrack {
                id: "audio".to_string(),
                name: "Audio".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![audio_clip("aud", 0, 2 * SOURCE)],
            },
        )
        .expect("audio track");
    save_project_dir(&dir, &project).expect("save");
    (dir, project)
}

/// The edits that make a clip read `duration / 2` ticks of its source, with the clip they are about.
fn edits(duration: i64) -> Vec<(&'static str, Command)> {
    let comp = || "comp".to_string();
    vec![
        (
            "aud-new",
            Command::AddAudioClip {
                composition_id: comp(),
                track_id: "audio".to_string(),
                clip: audio_clip("aud-new", 3_000, duration),
            },
        ),
        (
            "aud",
            Command::UpdateAudioClip {
                composition_id: comp(),
                track_id: "audio".to_string(),
                clip_id: "aud".to_string(),
                name: None,
                media_id: None,
                timeline_in: None,
                duration: Some(Ticks::new(duration)),
                source_in: None,
                playback_rate: None,
                gain: None,
                muted: None,
            },
        ),
        (
            "aud-track",
            Command::AddAudioTrack {
                composition_id: comp(),
                track: AudioTrack {
                    id: "audio-new".to_string(),
                    name: "Audio".to_string(),
                    gain: 1.0,
                    muted: false,
                    clips: vec![audio_clip("aud-track", 0, duration)],
                },
                index: None,
            },
        ),
        (
            "cap-new",
            Command::AddClip {
                composition_id: comp(),
                track_id: "captions".to_string(),
                clip: caption_clip("cap-new", 3_000, duration),
            },
        ),
        (
            "cap",
            Command::UpdateClip {
                composition_id: comp(),
                track_id: "captions".to_string(),
                clip_id: "cap".to_string(),
                name: None,
                media_id: None,
                timeline_in: None,
                duration: Some(Ticks::new(duration)),
                source_in: None,
                playback_rate: None,
                opacity: None,
                transform: None,
            },
        ),
        (
            "cap",
            Command::TrimClip {
                composition_id: comp(),
                track_id: "captions".to_string(),
                clip_id: "cap".to_string(),
                timeline_in: Ticks::ZERO,
                duration: Ticks::new(duration),
                source_in: Ticks::ZERO,
            },
        ),
        (
            "cap-track",
            Command::AddTrack {
                composition_id: comp(),
                track: Track {
                    id: "captions-new".to_string(),
                    name: "Captions".to_string(),
                    kind: TrackKind::Caption,
                    visible: true,
                    clips: vec![caption_clip("cap-track", 0, duration)],
                },
                index: None,
            },
        ),
    ]
}

#[test]
fn edits_past_the_end_of_a_source_report_the_clip_as_out_of_range() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, project) = seed(&tmp);
    let before = fs::read(dir.join(PROJECT_FILE_NAME)).expect("zonda.json");

    // 2_001 timeline ticks at half speed read 1_000.5 source ticks: half a tick too many.
    for (clip_id, command) in edits(2 * SOURCE + 1) {
        let mut engine = ProjectEngine::open(&dir).expect("open");
        let label = format!("{command:?}");
        let tx = Transaction::single("Too long", command).expect("tx");
        // The engine did not check these two before, so only the refusal is pinned for them.
        let newly_checked = label.starts_with("AddClip") || label.starts_with("UpdateClip");
        match engine.commit(tx, TIMESTAMP) {
            Err(EngineError::SourceBoundsOutOfRange {
                clip_id: reported, ..
            }) => assert_eq!(reported, clip_id, "{label}"),
            Err(other) if newly_checked => {
                assert!(other.to_string().contains(clip_id), "{label}: {other}");
            }
            other => panic!("expected SourceBoundsOutOfRange for {label}, got {other:?}"),
        }
        assert_eq!(engine.project(), &project, "{label}");
        assert_eq!(engine.revision(), 0, "{label}");
        assert_eq!(
            fs::read(dir.join(PROJECT_FILE_NAME)).expect("zonda.json"),
            before,
            "{label}"
        );
    }
}

#[test]
fn edits_up_to_the_end_of_a_source_are_accepted_and_load_again() {
    for index in 0..edits(2 * SOURCE).len() {
        let tmp = TempDir::new().expect("tempdir");
        let (dir, _) = seed(&tmp);
        let (_, command) = edits(2 * SOURCE).remove(index);
        let label = format!("{command:?}");
        let mut engine = ProjectEngine::open(&dir).expect("open");
        let tx = Transaction::single("Whole source", command).expect("tx");
        engine
            .commit(tx, TIMESTAMP)
            .unwrap_or_else(|err| panic!("{label}: {err}"));
        let (_, reloaded) = load_project_dir(&dir).unwrap_or_else(|err| panic!("{label}: {err}"));
        assert_eq!(&reloaded, engine.project(), "{label}");
    }
}

#[test]
fn media_cannot_be_updated_to_end_before_the_clips_that_use_it() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, project) = seed(&tmp);
    let before = fs::read(dir.join(PROJECT_FILE_NAME)).expect("zonda.json");
    let mut engine = ProjectEngine::open(&dir).expect("open");

    let update = |duration: i64| {
        let mut media = voice();
        media.duration = Some(Ticks::new(duration));
        Transaction::single("Update voice", Command::UpdateSmartMedia { media }).expect("tx")
    };
    assert!(engine.commit(update(SOURCE - 1), TIMESTAMP).is_err());
    assert_eq!(engine.project(), &project);
    assert_eq!(engine.revision(), 0);
    assert_eq!(
        fs::read(dir.join(PROJECT_FILE_NAME)).expect("zonda.json"),
        before
    );

    engine
        .commit(update(SOURCE + 1), TIMESTAMP)
        .expect("a longer source is fine");
    load_project_dir(&dir).expect("load");
}

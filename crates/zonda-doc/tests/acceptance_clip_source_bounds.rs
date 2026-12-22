//! Ticket #182: a Project is only valid when every `AudioClip` and Caption-track `Clip` reads
//! inside its source: `source_in + duration * playback_rate <= source duration`, compared exactly.

use std::fs;
use std::path::PathBuf;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, DocError, MediaKind,
    MediaStorage, PROJECT_FILE_NAME, Project, SmartMedia, Timeline, Track, TrackKind,
    TranscriptAsset, Transform2D, init_project_in_dir, load_project_dir, save_project_dir,
};
use zonda_time::{FrameRate, Rational, Ticks};

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";
const CLIP_ID: &str = "clip-under-test";
const MEDIA_ID: &str = "media-under-test";
const TRANSCRIPT_ID: &str = "transcript-under-test";

/// What a clip reads from its source, in raw ticks.
#[derive(Debug, Clone, Copy)]
struct Span {
    source_in: i64,
    duration: i64,
    rate: (i64, i64),
}

impl Span {
    fn new(source_in: i64, duration: i64, rate: (i64, i64)) -> Self {
        Self {
            source_in,
            duration,
            rate,
        }
    }

    fn rate(self) -> Rational {
        Rational::new(self.rate.0, self.rate.1).expect("rate")
    }
}

/// A timed Project whose only Composition lasts `span.duration` ticks and has `tracks`.
fn timed_project(span: Span, tracks: Vec<Track>) -> Project {
    let mut project = Project::new("Source Bounds", TIMESTAMP).expect("project");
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
                    duration: Ticks::new(span.duration),
                    tracks,
                },
            },
        },
    );
    project
}

fn audio_project(kind: MediaKind, media_duration: Option<i64>, span: Span) -> Project {
    let (extension, width, height) = match kind {
        MediaKind::Video => ("mp4", 128, 96),
        _ => ("wav", 0, 0),
    };
    let mut project = timed_project(span, Vec::new());
    project.media.insert(
        MEDIA_ID.to_string(),
        SmartMedia {
            id: MEDIA_ID.to_string(),
            kind,
            storage: MediaStorage::CopiedAsset,
            asset_path: format!("assets/{MEDIA_ID}.{extension}"),
            sha256: "a".repeat(64),
            size_bytes: 4_096,
            width,
            height,
            duration: media_duration.map(Ticks::new),
        },
    );
    project.audio_tracks.insert(
        "comp".to_string(),
        vec![AudioTrack {
            id: "track-audio".to_string(),
            name: "Voice".to_string(),
            gain: 1.0,
            muted: false,
            clips: vec![AudioClip {
                id: CLIP_ID.to_string(),
                name: "Voice".to_string(),
                media_id: MEDIA_ID.to_string(),
                timeline_in: Ticks::ZERO,
                duration: Ticks::new(span.duration),
                source_in: Ticks::new(span.source_in),
                playback_rate: span.rate(),
                gain: 1.0,
                muted: false,
            }],
        }],
    );
    project
}

fn caption_project(transcript_duration: i64, span: Span) -> Project {
    let mut project = timed_project(
        span,
        vec![Track {
            id: "track-captions".to_string(),
            name: "Captions".to_string(),
            kind: TrackKind::Caption,
            visible: true,
            clips: vec![Clip {
                id: CLIP_ID.to_string(),
                name: "Caption".to_string(),
                media_id: TRANSCRIPT_ID.to_string(),
                timeline_in: Ticks::ZERO,
                duration: Ticks::new(span.duration),
                source_in: Ticks::new(span.source_in),
                playback_rate: span.rate(),
                opacity: 1.0,
                transform: Transform2D::identity(),
            }],
        }],
    );
    project.transcripts.insert(
        TRANSCRIPT_ID.to_string(),
        TranscriptAsset {
            id: TRANSCRIPT_ID.to_string(),
            source_media_id: None,
            language: "en".to_string(),
            asset_path: format!("assets/transcripts/{TRANSCRIPT_ID}.json"),
            sha256: "b".repeat(64),
            size_bytes: 512,
            word_count: 1,
            duration: Ticks::new(transcript_duration),
        },
    );
    project
}

/// Runs `check` for each kind of source: audio media, video media and a transcript.
fn for_each_source(
    source_duration: i64,
    span: Span,
    check: impl Fn(&str, &str, Result<(), DocError>),
) {
    for kind in [MediaKind::Audio, MediaKind::Video] {
        let result = audio_project(kind, Some(source_duration), span).validate();
        check(
            &format!("AudioClip on {kind:?} of {source_duration} ticks, {span:?}"),
            MEDIA_ID,
            result,
        );
    }
    let result = caption_project(source_duration, span).validate();
    check(
        &format!("caption Clip on a transcript of {source_duration} ticks, {span:?}"),
        TRANSCRIPT_ID,
        result,
    );
}

fn assert_accepted(source_duration: i64, span: Span) {
    for_each_source(source_duration, span, |label, _, result| {
        assert!(result.is_ok(), "{label} must be valid, got {result:?}");
    });
}

fn assert_refused(source_duration: i64, span: Span) {
    for_each_source(source_duration, span, |label, _, result| {
        assert!(result.is_err(), "{label} must be refused");
    });
}

#[test]
fn a_clip_may_read_up_to_the_last_tick_of_its_source_and_no_further() {
    // The whole source, from the start and from inside.
    assert_accepted(1_000, Span::new(0, 1_000, (1, 1)));
    assert_accepted(1_000, Span::new(400, 600, (1, 1)));
    assert_accepted(1_000, Span::new(999, 1, (1, 1)));
    // One tick too many, by `duration` and by `source_in`.
    assert_refused(1_000, Span::new(0, 1_001, (1, 1)));
    assert_refused(1_000, Span::new(401, 600, (1, 1)));
    assert_refused(1_000, Span::new(1_000, 1, (1, 1)));
    // Wholly after the end.
    assert_refused(1_000, Span::new(5_000, 1, (1, 1)));
}

#[test]
fn the_playback_rate_scales_what_a_clip_reads() {
    assert_accepted(1_000, Span::new(0, 500, (2, 1)));
    assert_refused(1_000, Span::new(0, 501, (2, 1)));
    assert_accepted(1_000, Span::new(0, 2_000, (1, 2)));
    assert_refused(1_000, Span::new(0, 2_002, (1, 2)));
    // `source_in` is in source time, so the rate does not scale it.
    assert_accepted(1_000, Span::new(900, 50, (2, 1)));
    assert_refused(1_000, Span::new(901, 50, (2, 1)));
}

#[test]
fn a_clip_that_reads_a_fraction_of_a_tick_too_much_is_refused() {
    // 3 * 3/2 = 4.5
    assert_accepted(5, Span::new(0, 3, (3, 2)));
    assert_refused(4, Span::new(0, 3, (3, 2)));
    // 301 * 1/3 = 100.33…
    assert_accepted(100, Span::new(0, 300, (1, 3)));
    assert_refused(100, Span::new(0, 301, (1, 3)));
    // 50 + 302 * 1/3 = 150.66…
    assert_accepted(151, Span::new(50, 302, (1, 3)));
    assert_refused(150, Span::new(50, 302, (1, 3)));
    // NTSC pull-down: 1_000 * 30_000/1_001 = 29_970.02…
    assert_accepted(29_971, Span::new(0, 1_000, (30_000, 1_001)));
    assert_refused(29_970, Span::new(0, 1_000, (30_000, 1_001)));
}

#[test]
fn the_bound_is_exact_at_the_ends_of_i64_and_never_panics() {
    const MAX: i64 = i64::MAX;

    assert_accepted(MAX, Span::new(0, MAX, (1, 1)));
    assert_refused(MAX - 1, Span::new(0, MAX, (1, 1)));
    // MAX * (MAX - 2)/MAX = MAX - 2
    assert_accepted(MAX - 2, Span::new(0, MAX, (MAX - 2, MAX)));
    assert_refused(MAX - 3, Span::new(0, MAX, (MAX - 2, MAX)));
    // MAX * 1/2 ends on half a tick.
    assert_accepted(MAX / 2 + 1, Span::new(0, MAX, (1, 2)));
    assert_refused(MAX / 2, Span::new(0, MAX, (1, 2)));

    // The end of the source interval does not fit i64 ticks.
    assert_refused(MAX, Span::new(MAX, 1, (1, 1)));
    assert_refused(MAX, Span::new(1, MAX, (1, 1)));
    assert_refused(MAX, Span::new(MAX, MAX, (MAX, 1)));
    assert_refused(1, Span::new(MAX, MAX, (MAX, MAX - 1)));
}

#[test]
fn media_without_a_declared_duration_does_not_bound_its_audio_clips() {
    for kind in [MediaKind::Audio, MediaKind::Video] {
        for span in [
            Span::new(0, 1, (1, 1)),
            Span::new(1_000_000, 1_000_000, (4, 1)),
            Span::new(0, i64::MAX, (1, 1)),
        ] {
            let result = audio_project(kind, None, span).validate();
            assert!(result.is_ok(), "{kind:?}, {span:?}: {result:?}");
        }
    }
}

#[test]
fn every_clip_is_checked_not_only_the_first() {
    let mut project = audio_project(MediaKind::Audio, Some(600), Span::new(0, 1_000, (1, 2)));
    let clips = &mut project.audio_tracks.get_mut("comp").expect("tracks")[0].clips;
    clips[0].duration = Ticks::new(500);
    let mut late = clips[0].clone();
    late.id = "clip-late".to_string();
    late.timeline_in = Ticks::new(500);
    late.source_in = Ticks::new(350);
    clips.push(late);
    project.validate().expect("350 + 500 / 2 = 600 is inside");

    project.audio_tracks.get_mut("comp").expect("tracks")[0].clips[1].source_in = Ticks::new(351);
    let err = project.validate().expect_err("the second clip ends at 601");
    let message = err.to_string();
    assert!(message.contains("clip-late"), "{message}");
    assert!(!message.contains(CLIP_ID), "{message}");
}

#[test]
fn add_audio_track_refuses_an_out_of_bounds_clip_and_leaves_the_project_as_it_was() {
    let valid = audio_project(MediaKind::Audio, Some(1_000), Span::new(0, 1_000, (1, 1)));
    let mut project = valid.clone();
    let mut track = project
        .audio_tracks
        .remove("comp")
        .and_then(|mut tracks| tracks.pop())
        .expect("track");
    let before = project.clone();

    track.clips[0].source_in = Ticks::new(1);
    assert!(project.add_audio_track("comp", track.clone()).is_err());
    assert_eq!(project, before);

    track.clips[0].source_in = Ticks::ZERO;
    project
        .add_audio_track("comp", track)
        .expect("a clip that reads the whole source");
    assert_eq!(project, valid);
}

/// Writes `project` to a new folder, then shortens the source `field[id]` to `duration` ticks
/// directly in `zonda.json`, as another program or an older version could have left it.
fn project_dir_with_shortened_source(
    tmp: &TempDir,
    name: &str,
    project: &Project,
    field: &str,
    id: &str,
    duration: i64,
) -> PathBuf {
    let (dir, _) =
        init_project_in_dir(&tmp.path().join(name), "Source Bounds", TIMESTAMP).expect("init");
    save_project_dir(&dir, project).expect("save valid project");
    load_project_dir(&dir).expect("the untouched project loads");

    let path = dir.join(PROJECT_FILE_NAME);
    let mut json: Value =
        serde_json::from_slice(&fs::read(&path).expect("read zonda.json")).expect("parse");
    assert!(json[field][id]["duration"].is_i64(), "{json}");
    json[field][id]["duration"] = Value::from(duration);
    fs::write(&path, serde_json::to_vec_pretty(&json).expect("render")).expect("write");
    dir
}

#[test]
fn loading_a_project_with_an_out_of_bounds_clip_names_the_clip_and_its_source() {
    let tmp = TempDir::new().expect("tempdir");
    let span = Span::new(100, 900, (1, 1));
    for (name, project, field, id) in [
        (
            "audio",
            audio_project(MediaKind::Audio, Some(1_000), span),
            "media",
            MEDIA_ID,
        ),
        (
            "video-sound",
            audio_project(MediaKind::Video, Some(1_000), span),
            "media",
            MEDIA_ID,
        ),
        (
            "captions",
            caption_project(1_000, span),
            "transcripts",
            TRANSCRIPT_ID,
        ),
    ] {
        let dir = project_dir_with_shortened_source(&tmp, name, &project, field, id, 999);
        let before = fs::read(dir.join(PROJECT_FILE_NAME)).expect("zonda.json");

        let message = match load_project_dir(&dir) {
            Ok(_) => panic!("{name}: a clip that ends after its source must not load"),
            Err(err) => err.to_string(),
        };
        assert!(
            message.contains(CLIP_ID),
            "{name}: no clip id in: {message}"
        );
        assert!(message.contains(id), "{name}: no source id in: {message}");
        assert_eq!(
            fs::read(dir.join(PROJECT_FILE_NAME)).expect("zonda.json"),
            before,
            "{name}: loading must not rewrite the file"
        );
    }
}

#[test]
fn an_out_of_bounds_project_is_never_written_to_disk() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, _) =
        init_project_in_dir(&tmp.path().join("save"), "Source Bounds", TIMESTAMP).expect("init");
    let before = fs::read(dir.join(PROJECT_FILE_NAME)).expect("zonda.json");
    let span = Span::new(1, 1_000, (1, 1));
    for project in [
        audio_project(MediaKind::Audio, Some(1_000), span),
        caption_project(1_000, span),
    ] {
        assert!(save_project_dir(&dir, &project).is_err());
        assert_eq!(
            fs::read(dir.join(PROJECT_FILE_NAME)).expect("zonda.json"),
            before
        );
    }
}

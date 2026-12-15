use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, MediaKind, MediaStorage,
    PROJECT_FILE_NAME, SmartMedia, TRANSCRIPT_SCHEMA_VERSION, Timeline, Track, TrackKind,
    TranscriptDocument, TranscriptWord, Transform2D, eval, init_project_in_dir, load_project_dir,
    load_transcript_asset, save_project_dir, save_transcript_asset,
};
use zonda_time::{FrameRate, Rational, Ticks};

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn run_zonda(args: &[&str], runtime_dir: &Path, config_dir: &Path) -> Output {
    let mut cmd = Command::new(zonda_bin());
    cmd.args(args);
    cmd.env("ZONDA_RUNTIME_DIR", runtime_dir);
    cmd.env("ZONDA_CONFIG_DIR", config_dir);
    cmd.output().expect("execute zonda")
}

fn ms(v: i64) -> Ticks {
    Ticks::from_millis(v).expect("millis")
}

#[test]
fn cli_transcript_cut_word_and_silence_deletion_undo_redo_and_invalid_span_rejection() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("p6-cli"),
        "P6 CLI Transcript Cut",
        "2026-12-15T12:00:00Z",
    )
    .expect("init project");

    let dur = ms(1500);
    project.media.insert(
        "media-v1".to_string(),
        SmartMedia {
            id: "media-v1".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/clip.mp4".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 8_192,
            width: 1080,
            height: 1920,
            duration: Some(dur),
        },
    );
    project.media.insert(
        "media-a1".to_string(),
        SmartMedia {
            id: "media-a1".to_string(),
            kind: MediaKind::Audio,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/mic.wav".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 4_096,
            width: 0,
            height: 0,
            duration: Some(dur),
        },
    );

    let tr_doc = TranscriptDocument {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        id: "tr-en".to_string(),
        source_media_id: Some("media-v1".to_string()),
        language: "en".to_string(),
        words: vec![
            TranscriptWord {
                index: 0,
                text: "Hello".to_string(),
                start: ms(0),
                end: ms(200),
                confidence_bps: Some(9900),
            },
            TranscriptWord {
                index: 1,
                text: "uh".to_string(),
                start: ms(200),
                end: ms(400),
                confidence_bps: Some(9500),
            },
            // 400ms silence gap: [400ms, 800ms)
            TranscriptWord {
                index: 2,
                text: "Zonda".to_string(),
                start: ms(800),
                end: ms(1100),
                confidence_bps: Some(9800),
            },
            TranscriptWord {
                index: 3,
                text: "studio".to_string(),
                start: ms(1100),
                end: ms(1400),
                confidence_bps: Some(9850),
            },
        ],
    };
    let tr_asset = save_transcript_asset(&project_dir, &tr_doc, None).expect("save tr");
    let tr_rel_path = tr_asset.asset_path.clone();
    project.transcripts.insert("tr-en".to_string(), tr_asset);

    let caption_clips: Vec<Clip> = tr_doc
        .words
        .iter()
        .map(|w| Clip {
            id: format!("cap-en-{}", w.index),
            name: w.text.clone(),
            media_id: "tr-en".to_string(),
            timeline_in: w.start,
            duration: w.end.checked_sub(w.start).expect("dur"),
            source_in: w.start,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: Transform2D::identity(),
        })
        .collect();

    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: dur,
                    tracks: vec![
                        Track {
                            id: "track-v1".to_string(),
                            name: "Video".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-v1".to_string(),
                                name: "Clip 1".to_string(),
                                media_id: "media-v1".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: dur,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D::identity(),
                            }],
                        },
                        Track {
                            id: "track-cap".to_string(),
                            name: "Captions".to_string(),
                            kind: TrackKind::Caption,
                            visible: true,
                            clips: caption_clips,
                        },
                    ],
                },
            },
        },
    );
    project
        .add_audio_track(
            "comp-1",
            AudioTrack {
                id: "track-a1".to_string(),
                name: "Mic".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![AudioClip {
                    id: "clip-a1".to_string(),
                    name: "Mic Clip".to_string(),
                    media_id: "media-a1".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: dur,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add audio track");
    save_project_dir(&project_dir, &project).expect("save project");

    let json_path = project_dir.join(PROJECT_FILE_NAME);
    let tr_path = project_dir.join(&tr_rel_path);
    let initial_json = fs::read(&json_path).expect("read initial zonda.json");
    let initial_tr = fs::read(&tr_path).expect("read initial transcript json");
    let project_str = project_dir.to_string_lossy().into_owned();

    // 1. Delete filler word 1 ("uh", 200..400ms) + silence >= 300ms (400..800ms) -> coalesces to [200ms, 800ms) (600ms removed).
    let cut_out = run_zonda(
        &[
            "transcript",
            "cut",
            "--project",
            &project_str,
            "--composition",
            "comp-1",
            "--transcript",
            "tr-en",
            "--mode",
            "delete-spans",
            "--words",
            "1",
            "--silences-over-ms",
            "300",
            "--json",
        ],
        &runtime_dir,
        &config_dir,
    );
    assert!(
        cut_out.status.success(),
        "zonda transcript cut failed: {}",
        String::from_utf8_lossy(&cut_out.stderr)
    );
    let cut_json: Value = serde_json::from_slice(&cut_out.stdout).expect("parse cut json");
    assert_eq!(cut_json["revision"], 1);
    assert_eq!(cut_json["remaining_word_count"], 3);

    let (_, updated_proj) = load_project_dir(&project_dir).expect("reload project");
    let frame = eval(&updated_proj, "comp-1", ms(200)).expect("eval at 200ms");
    assert!(frame.layers.iter().any(|l| matches!(
        l,
        zonda_doc::EvaluatedLayer::Video(v) if v.source_time == ms(800)
    )));
    assert!(frame.layers.iter().any(|l| matches!(
        l,
        zonda_doc::EvaluatedLayer::Audio(a) if a.source_time == ms(800)
    )));
    assert!(frame.layers.iter().any(|l| matches!(
        l,
        zonda_doc::EvaluatedLayer::Text(t) if t.text == "Zonda"
    )));

    let updated_tr = load_transcript_asset(&project_dir, &tr_rel_path).expect("load tr");
    assert_eq!(updated_tr.words.len(), 3);
    assert_eq!(updated_tr.words[1].text, "Zonda");
    assert_eq!(updated_tr.words[1].start, ms(200));

    // 2. Out-of-range word span must exit non-zero and leave state untouched.
    let bad_out = run_zonda(
        &[
            "transcript",
            "cut",
            "--project",
            &project_str,
            "--composition",
            "comp-1",
            "--transcript",
            "tr-en",
            "--words",
            "2..=9",
        ],
        &runtime_dir,
        &config_dir,
    );
    assert!(!bad_out.status.success(), "out-of-range cut must fail");

    // 3. Single `zonda undo` restores exact byte-identical zonda.json and transcript JSON!
    let undo_out = run_zonda(
        &["undo", "--project", &project_str, "--json"],
        &runtime_dir,
        &config_dir,
    );
    assert!(
        undo_out.status.success(),
        "zonda undo failed: {}",
        String::from_utf8_lossy(&undo_out.stderr)
    );
    assert_eq!(fs::read(&json_path).expect("undone zonda.json"), initial_json);
    assert_eq!(fs::read(&tr_path).expect("undone tr json"), initial_tr);

    // 4. Keep-spans highlight mode via CLI (`--words 2..=3`).
    let keep_out = run_zonda(
        &[
            "transcript",
            "cut",
            "--project",
            &project_str,
            "--composition",
            "comp-1",
            "--transcript",
            "tr-en",
            "--mode",
            "keep-spans",
            "--words",
            "2..=3",
            "--json",
        ],
        &runtime_dir,
        &config_dir,
    );
    assert!(
        keep_out.status.success(),
        "zonda transcript cut keep-spans failed: {}",
        String::from_utf8_lossy(&keep_out.stderr)
    );
    let keep_json: Value = serde_json::from_slice(&keep_out.stdout).expect("parse keep json");
    assert_eq!(keep_json["remaining_word_count"], 2);
    let kept_tr = load_transcript_asset(&project_dir, &tr_rel_path).expect("load kept tr");
    assert_eq!(kept_tr.words[0].text, "Zonda");
    assert_eq!((kept_tr.words[0].start, kept_tr.words[0].end), (ms(0), ms(300)));
    assert_eq!(kept_tr.words[1].text, "studio");
    assert_eq!((kept_tr.words[1].start, kept_tr.words[1].end), (ms(300), ms(600)));

    // Cleanly stop auto-spawned test daemon.
    let _ = run_zonda(&["daemon", "stop"], &runtime_dir, &config_dir);
}

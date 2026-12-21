use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, EvaluatedLayer,
    MAX_TRANSCRIPT_BYTES, MediaKind, MediaStorage, PROJECT_FILE_NAME, Page, Project, SmartMedia,
    TRANSCRIPT_SCHEMA_VERSION, Timeline, Track, TrackKind, TranscriptDocument, TranscriptWord,
    Transform2D, eval, eval_audio_plan, init_project_in_dir, load_transcript_asset,
    save_project_dir, save_transcript_asset,
};
use zonda_engine::{CommandBus, EngineError, ProjectEngine, UNDO_HISTORY_FILE_NAME};
use zonda_proto::{
    Command, DiffKind, DiffOp, Transaction, TranscriptCutMode, TranscriptCutSpan,
};
use zonda_time::{FrameRate, Rational, Ticks, TimeRange};

fn default_transform() -> Transform2D {
    Transform2D {
        x: 540.0,
        y: 960.0,
        scale_x: 1.0,
        scale_y: 1.0,
        rotation_deg: 0.0,
    }
}

fn caption_transform() -> Transform2D {
    Transform2D {
        x: 540.0,
        y: 1632.0,
        scale_x: 1.0,
        scale_y: 1.0,
        rotation_deg: 0.0,
    }
}

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("valid millis")
}

fn make_words(entries: &[(&str, i64, i64)]) -> Vec<TranscriptWord> {
    entries
        .iter()
        .enumerate()
        .map(|(i, &(text, start_ms, end_ms))| TranscriptWord {
            index: i as u32,
            text: text.to_string(),
            start: ms(start_ms),
            end: ms(end_ms),
            confidence_bps: Some(9800),
        })
        .collect()
}

struct SeededTranscriptProject {
    project_dir: PathBuf,
    transcript_rel_path: String,
    initial_project: Project,
    initial_transcript: TranscriptDocument,
}

fn seed_av_caption_project(
    tmp: &TempDir,
    name: &str,
    language: &str,
    transcript_id: &str,
    words: Vec<TranscriptWord>,
    timeline_duration_ms: i64,
    timeline_offset: Ticks,
) -> SeededTranscriptProject {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Transcript Cut Project", "2026-12-15T12:00:00Z")
            .expect("init project");

    let dur = ms(timeline_duration_ms);
    project.media.insert(
        "media-video".to_string(),
        SmartMedia {
            id: "media-video".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/interview.mp4".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 16_384,
            width: 1080,
            height: 1920,
            duration: Some(dur),
        },
    );
    project.media.insert(
        "media-audio".to_string(),
        SmartMedia {
            id: "media-audio".to_string(),
            kind: MediaKind::Audio,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/mic.wav".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 8_192,
            width: 0,
            height: 0,
            duration: Some(dur),
        },
    );
    project.media.insert(
        "media-badge".to_string(),
        SmartMedia {
            id: "media-badge".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/badge.png".to_string(),
            sha256: "c".repeat(64),
            size_bytes: 512,
            width: 128,
            height: 128,
            duration: None,
        },
    );

    let transcript_doc = TranscriptDocument {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        id: transcript_id.to_string(),
        source_media_id: Some("media-video".to_string()),
        language: language.to_string(),
        words,
    };
    let transcript_asset =
        save_transcript_asset(&canonical_dir, &transcript_doc, None).expect("save transcript");
    let transcript_rel_path = transcript_asset.asset_path.clone();
    project
        .transcripts
        .insert(transcript_id.to_string(), transcript_asset);

    let caption_clips: Vec<Clip> = transcript_doc
        .words
        .iter()
        .map(|word| Clip {
            id: format!("cap-{transcript_id}-{}", word.index),
            name: word.text.clone(),
            media_id: transcript_id.to_string(),
            timeline_in: timeline_offset.checked_add(word.start).expect("offset"),
            duration: word.end.checked_sub(word.start).expect("dur"),
            source_in: word.start,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: caption_transform(),
        })
        .collect();

    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Main Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: dur,
                    tracks: vec![
                        Track {
                            id: "track-video".to_string(),
                            name: "Video".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-v1".to_string(),
                                name: "Interview".to_string(),
                                media_id: "media-video".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: dur,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: default_transform(),
                            }],
                        },
                        Track {
                            id: "track-overlay".to_string(),
                            name: "Overlay".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-ov1".to_string(),
                                name: "Logo".to_string(),
                                media_id: "media-badge".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: dur,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: default_transform(),
                            }],
                        },
                        Track {
                            id: "track-captions".to_string(),
                            name: format!("Captions ({language})"),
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
            "comp-timed",
            AudioTrack {
                id: "track-audio".to_string(),
                name: "Dialogue Mic".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![AudioClip {
                    id: "clip-a1".to_string(),
                    name: "Dialogue".to_string(),
                    media_id: "media-audio".to_string(),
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

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save project");
    SeededTranscriptProject {
        project_dir: canonical_dir,
        transcript_rel_path,
        initial_project: project,
        initial_transcript: transcript_doc,
    }
}

fn eval_triple(project: &Project, t: Ticks) -> (Option<Ticks>, Option<Ticks>, Option<String>) {
    let frame = eval(project, "comp-timed", t).expect("eval frame");
    let mut video_src = None;
    let mut audio_src = None;
    let mut caption_text = None;
    for layer in frame.layers {
        match layer {
            EvaluatedLayer::Video(v) => video_src = Some(v.source_time),
            EvaluatedLayer::Audio(a) => audio_src = Some(a.source_time),
            EvaluatedLayer::Text(txt) => caption_text = Some(txt.text),
            EvaluatedLayer::Image(_)
            | EvaluatedLayer::Caption(_)
            | EvaluatedLayer::Shape(_)
            | EvaluatedLayer::Filtered(_)
            | EvaluatedLayer::Transition(_) => {}
        }
    }
    (video_src, audio_src, caption_text)
}

#[test]
fn en_fixture_delete_spans_syncs_video_audio_captions_and_single_undo_restores_exact_state() {
    let tmp = TempDir::new().expect("tempdir");
    let seeded = seed_av_caption_project(
        &tmp,
        "en-delete",
        "en",
        "tr-en",
        make_words(&[
            ("Hello", 0, 200),
            ("um", 200, 450),
            ("Zonda", 450, 680),
            ("captions", 680, 900),
        ]),
        1000,
        Ticks::ZERO,
    );

    let json_path = seeded.project_dir.join(PROJECT_FILE_NAME);
    let tr_path = seeded.project_dir.join(&seeded.transcript_rel_path);
    let initial_json_bytes = fs::read(&json_path).expect("read initial zonda.json");
    let initial_tr_bytes = fs::read(&tr_path).expect("read initial transcript json");

    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("open engine");
    assert_eq!(engine.transcript_doc("tr-en"), Some(&seeded.initial_transcript));

    // Delete word 1 ("um", [200ms, 450ms) = 250ms) in one atomic Transaction.
    let tx = Transaction::single(
        "Delete filler word 'um'",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-en".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 1,
                end_index: 1,
            }],
            timeline_offset: None,
        },
    )
    .expect("valid tx");

    let diff = engine
        .commit(tx, "2026-12-15T12:01:00Z")
        .expect("commit transcript cut");
    assert_eq!(diff.kind, DiffKind::Commit);
    assert_eq!(diff.revision, 1);
    assert_eq!(diff.ops.len(), 1);
    assert!(matches!(
        diff.ops.first(),
        Some(DiffOp::TranscriptCutApplied {
            removed_ranges,
            old_timeline_duration,
            new_timeline_duration,
            ..
        }) if removed_ranges == &[TimeRange::new(ms(200), ms(450)).expect("range")]
            && *old_timeline_duration == ms(1000)
            && *new_timeline_duration == ms(750)
    ));

    let post_cut_json_bytes = fs::read(&json_path).expect("read post-cut zonda.json");
    let post_cut_tr_bytes = fs::read(&tr_path).expect("read post-cut transcript json");

    // Verify exact timeline duration (1000ms - 250ms = 750ms) and clip durations.
    let project = engine.project();
    let audio_plan = eval_audio_plan(project, "comp-timed").expect("eval audio plan");
    assert_eq!(audio_plan.duration, ms(750));

    // Verify exact eval(doc, t) continuity across video, audio, and caption tracks!
    // [0, 200ms): source [0, 200ms), caption "Hello"
    assert_eq!(
        eval_triple(project, Ticks::ZERO),
        (Some(Ticks::ZERO), Some(Ticks::ZERO), Some("Hello".to_string()))
    );
    let just_before_cut = ms(200).checked_sub(Ticks::new(1)).expect("200ms-1");
    assert_eq!(
        eval_triple(project, just_before_cut),
        (
            Some(just_before_cut),
            Some(just_before_cut),
            Some("Hello".to_string())
        )
    );
    // [200ms, 430ms): source [450ms, 680ms), caption "Zonda"
    assert_eq!(
        eval_triple(project, ms(200)),
        (Some(ms(450)), Some(ms(450)), Some("Zonda".to_string()))
    );
    // [430ms, 650ms): source [680ms, 900ms), caption "captions"
    assert_eq!(
        eval_triple(project, ms(430)),
        (Some(ms(680)), Some(ms(680)), Some("captions".to_string()))
    );
    // [650ms, 750ms): trailing video/audio [900ms, 1000ms), no caption
    assert_eq!(
        eval_triple(project, ms(650)),
        (Some(ms(900)), Some(ms(900)), None)
    );
    let last_tick = ms(750).checked_sub(Ticks::new(1)).expect("750ms-1");
    let expected_last_src = ms(1000).checked_sub(Ticks::new(1)).expect("1000ms-1");
    assert_eq!(
        eval_triple(project, last_tick),
        (Some(expected_last_src), Some(expected_last_src), None)
    );

    // Verify persisted TranscriptDocument was updated deterministically.
    let persisted_tr =
        load_transcript_asset(&seeded.project_dir, &seeded.transcript_rel_path).expect("load tr");
    assert_eq!(persisted_tr.words.len(), 3);
    assert_eq!(persisted_tr.words[0].text, "Hello");
    assert_eq!((persisted_tr.words[0].start, persisted_tr.words[0].end), (ms(0), ms(200)));
    assert_eq!(persisted_tr.words[1].index, 1);
    assert_eq!(persisted_tr.words[1].text, "Zonda");
    assert_eq!((persisted_tr.words[1].start, persisted_tr.words[1].end), (ms(200), ms(430)));
    assert_eq!(persisted_tr.words[2].index, 2);
    assert_eq!(persisted_tr.words[2].text, "captions");
    assert_eq!((persisted_tr.words[2].start, persisted_tr.words[2].end), (ms(430), ms(650)));

    let tr_asset = project.transcripts.get("tr-en").expect("tr-en asset");
    assert_eq!(tr_asset.word_count, 3);
    assert_eq!(tr_asset.duration, ms(650));

    // Reopen from disk and prove a single Undo restores exact pre-cut timeline, captions, zonda.json, and transcript JSON!
    drop(engine);
    let mut reopened = ProjectEngine::open(&seeded.project_dir).expect("reopen engine");
    let undo_diff = reopened.undo().expect("single undo");
    assert_eq!(undo_diff.kind, DiffKind::Undo);
    assert_eq!(undo_diff.revision, 2);
    assert_eq!(reopened.project(), &seeded.initial_project);
    assert_eq!(reopened.transcript_doc("tr-en"), Some(&seeded.initial_transcript));
    assert_eq!(fs::read(&json_path).expect("read undone zonda.json"), initial_json_bytes);
    assert_eq!(fs::read(&tr_path).expect("read undone tr json"), initial_tr_bytes);
    assert_eq!(
        eval_triple(reopened.project(), ms(250)),
        (Some(ms(250)), Some(ms(250)), Some("um".to_string()))
    );

    // Single Redo restores exact post-cut bytes.
    let redo_diff = reopened.redo().expect("single redo");
    assert_eq!(redo_diff.kind, DiffKind::Redo);
    assert_eq!(redo_diff.revision, 3);
    assert_eq!(fs::read(&json_path).expect("read redone zonda.json"), post_cut_json_bytes);
    assert_eq!(fs::read(&tr_path).expect("read redone tr json"), post_cut_tr_bytes);
}

#[test]
fn es_fixture_keep_spans_builds_highlight_clip_preserving_diacritics_and_reverses_in_one_undo() {
    let tmp = TempDir::new().expect("tempdir");
    // Mirrors zonda-mock-whisper Spanish fixture covering all diacritics & inverted punctuation.
    let seeded = seed_av_caption_project(
        &tmp,
        "es-keep",
        "es-419",
        "tr-es",
        make_words(&[
            ("¡Hola", 0, 120),
            ("niño,", 120, 240),
            ("acción", 240, 360),
            ("rápida,", 360, 480),
            ("días", 480, 600),
            ("música", 600, 750),
            ("¿qué?", 750, 900),
        ]),
        1000,
        Ticks::ZERO,
    );

    let json_path = seeded.project_dir.join(PROJECT_FILE_NAME);
    let tr_path = seeded.project_dir.join(&seeded.transcript_rel_path);
    let initial_json = fs::read(&json_path).expect("initial zonda.json");
    let initial_tr = fs::read(&tr_path).expect("initial tr json");

    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("open");

    // Keep highlight spans: [0..=1] ("¡Hola niño,", 0..240ms) and [4..=6] ("días música ¿qué?", 480..900ms).
    // Removed: [240ms, 480ms) (240ms) and trailing [900ms, 1000ms) (100ms).
    // Resulting highlight duration = 240ms + 420ms = 660ms!
    let tx = Transaction::single(
        "Keep Spanish highlight clip",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-es".to_string(),
            mode: TranscriptCutMode::KeepSpans,
            spans: vec![
                TranscriptCutSpan::Words {
                    start_index: 4,
                    end_index: 6,
                },
                TranscriptCutSpan::Words {
                    start_index: 0,
                    end_index: 1,
                },
            ],
            timeline_offset: None,
        },
    )
    .expect("keep tx");

    let diff = engine.commit(tx, "2026-12-15T12:02:00Z").expect("commit keep");
    assert_eq!(diff.revision, 1);

    let project = engine.project();
    let audio_plan = eval_audio_plan(project, "comp-timed").expect("audio plan");
    assert_eq!(audio_plan.duration, ms(660));

    // Check continuity across highlight splice at 240ms.
    assert_eq!(
        eval_triple(project, ms(0)),
        (Some(ms(0)), Some(ms(0)), Some("¡Hola".to_string()))
    );
    assert_eq!(
        eval_triple(project, ms(120)),
        (Some(ms(120)), Some(ms(120)), Some("niño,".to_string()))
    );
    assert_eq!(
        eval_triple(project, ms(240)),
        (Some(ms(480)), Some(ms(480)), Some("días".to_string()))
    );
    assert_eq!(
        eval_triple(project, ms(360)),
        (Some(ms(600)), Some(ms(600)), Some("música".to_string()))
    );
    assert_eq!(
        eval_triple(project, ms(510)),
        (Some(ms(750)), Some(ms(750)), Some("¿qué?".to_string()))
    );

    let updated_tr = engine.transcript_doc("tr-es").expect("updated tr-es");
    let texts: Vec<&str> = updated_tr.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, vec!["¡Hola", "niño,", "días", "música", "¿qué?"]);
    assert_eq!(updated_tr.duration(), ms(660));

    // Single Undo restores byte-identical pre-cut timeline & Spanish captions.
    let _ = engine.undo().expect("undo es keep");
    assert_eq!(fs::read(&json_path).expect("zonda.json"), initial_json);
    assert_eq!(fs::read(&tr_path).expect("tr json"), initial_tr);
    assert_eq!(
        eval_triple(engine.project(), ms(300)),
        (Some(ms(300)), Some(ms(300)), Some("acción".to_string()))
    );
}

#[test]
fn silence_removal_explicit_and_threshold_and_chained_cuts_stay_synchronized() {
    let tmp = TempDir::new().expect("tempdir");
    // Leading silence [0, 300ms), word 0 [300, 500ms), short pause [500, 600ms) (100ms),
    // word 1 [600, 800ms), long silence [800, 1400ms) (600ms), word 2 [1400, 1700ms).
    let seeded = seed_av_caption_project(
        &tmp,
        "silence-removal",
        "en",
        "tr-sil",
        make_words(&[
            ("Start", 300, 500),
            ("middle", 600, 800),
            ("finish", 1400, 1700),
        ]),
        2000,
        Ticks::ZERO,
    );
    let json_path = seeded.project_dir.join(PROJECT_FILE_NAME);
    let tr_path = seeded.project_dir.join(&seeded.transcript_rel_path);
    let initial_json = fs::read(&json_path).expect("initial zonda.json");
    let initial_tr = fs::read(&tr_path).expect("initial tr json");

    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("open");

    // Step 1: Remove all silences >= 250ms -> removes leading [0, 300ms) (300ms) and [800, 1400ms) (600ms),
    // keeping short 100ms pause [500, 600ms) intact! Total removed = 900ms -> new duration = 1100ms.
    let tx1 = Transaction::single(
        "Remove silences >= 250ms",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-sil".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::SilencesOver {
                min_duration: ms(250),
            }],
            timeline_offset: None,
        },
    )
    .expect("tx1");
    let _ = engine.commit(tx1, "2026-12-15T12:03:00Z").expect("commit tx1");

    let tr1 = engine.transcript_doc("tr-sil").expect("tr1");
    assert_eq!(tr1.words.len(), 3);
    assert_eq!((tr1.words[0].start, tr1.words[0].end), (ms(0), ms(200)));
    assert_eq!((tr1.words[1].start, tr1.words[1].end), (ms(300), ms(500))); // 100ms pause preserved!
    assert_eq!((tr1.words[2].start, tr1.words[2].end), (ms(500), ms(800)));

    assert_eq!(
        eval_triple(engine.project(), ms(0)),
        (Some(ms(300)), Some(ms(300)), Some("Start".to_string()))
    );
    assert_eq!(
        eval_triple(engine.project(), ms(250)),
        (Some(ms(550)), Some(ms(550)), None) // preserved 100ms pause
    );
    assert_eq!(
        eval_triple(engine.project(), ms(500)),
        (Some(ms(1400)), Some(ms(1400)), Some("finish".to_string()))
    );

    // Step 2 (chained cut on updated transcript): Delete word 0 ("Start") AND the remaining 100ms pause after word 0!
    // Tests coalescing adjacent [Words(0..=0), Silence(after=0)] => [0, 300ms).
    let tx2 = Transaction::single(
        "Delete first word and trailing pause",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-sil".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![
                TranscriptCutSpan::Words {
                    start_index: 0,
                    end_index: 0,
                },
                TranscriptCutSpan::Silence {
                    after_word_index: Some(0),
                },
            ],
            timeline_offset: None,
        },
    )
    .expect("tx2");
    let _ = engine.commit(tx2, "2026-12-15T12:04:00Z").expect("commit tx2");

    let tr2 = engine.transcript_doc("tr-sil").expect("tr2");
    assert_eq!(tr2.words.len(), 2);
    assert_eq!(tr2.words[0].text, "middle");
    assert_eq!((tr2.words[0].start, tr2.words[0].end), (ms(0), ms(200)));
    assert_eq!(tr2.words[1].text, "finish");
    assert_eq!((tr2.words[1].start, tr2.words[1].end), (ms(200), ms(500)));
    assert_eq!(
        eval_triple(engine.project(), ms(0)),
        (Some(ms(600)), Some(ms(600)), Some("middle".to_string()))
    );
    assert_eq!(
        eval_triple(engine.project(), ms(200)),
        (Some(ms(1400)), Some(ms(1400)), Some("finish".to_string()))
    );

    // Undo both chained cuts back to exact byte-identical initial state.
    let _ = engine.undo().expect("undo tx2");
    let _ = engine.undo().expect("undo tx1");
    assert_eq!(fs::read(&json_path).expect("zonda.json"), initial_json);
    assert_eq!(fs::read(&tr_path).expect("tr json"), initial_tr);
}

#[test]
fn overlapping_unsorted_boundary_words_and_nonzero_timeline_offset_compile_deterministically() {
    let tmp = TempDir::new().expect("tempdir");
    // Place transcript at timeline_offset = 500ms inside a 2000ms timeline.
    let seeded = seed_av_caption_project(
        &tmp,
        "overlap-and-offset",
        "en",
        "tr-off",
        make_words(&[
            ("Zero", 0, 200),
            ("One", 200, 400),
            ("Two", 400, 600),
            ("Three", 600, 800),
            ("Four", 800, 1000),
        ]),
        2000,
        ms(500),
    );
    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("open");

    // Overlapping + unsorted spans: [2..=4] (boundary last word) and [1..=3] => coalesces to [1..=4] ([200ms, 1000ms) -> timeline [700ms, 1500ms)).
    let tx = Transaction::single(
        "Delete overlapping boundary spans with offset",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-off".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![
                TranscriptCutSpan::Words {
                    start_index: 2,
                    end_index: 4,
                },
                TranscriptCutSpan::Words {
                    start_index: 1,
                    end_index: 3,
                },
            ],
            timeline_offset: Some(ms(500)),
        },
    )
    .expect("tx");
    let _ = engine.commit(tx, "2026-12-15T12:05:00Z").expect("commit");

    let tr = engine.transcript_doc("tr-off").expect("tr-off");
    assert_eq!(tr.words.len(), 1);
    assert_eq!(tr.words[0].text, "Zero");
    assert_eq!((tr.words[0].start, tr.words[0].end), (ms(0), ms(200)));

    // Video/Audio [0, 700ms) untouched, [700ms, 1500ms) removed (800ms), [1500ms, 2000ms) shifted to [700ms, 1200ms).
    let audio_plan = eval_audio_plan(engine.project(), "comp-timed").expect("audio plan");
    assert_eq!(audio_plan.duration, ms(1200));
    assert_eq!(
        eval_triple(engine.project(), ms(500)),
        (Some(ms(500)), Some(ms(500)), Some("Zero".to_string()))
    );
    assert_eq!(
        eval_triple(engine.project(), ms(700)),
        (Some(ms(1500)), Some(ms(1500)), None)
    );
}

#[test]
fn invalid_word_spans_reject_atomically_with_zero_state_or_revision_mutation() {
    let tmp = TempDir::new().expect("tempdir");
    let seeded = seed_av_caption_project(
        &tmp,
        "invalid-rejections",
        "en",
        "tr-inv",
        make_words(&[
            ("One", 0, 250),
            ("Two", 250, 500),
            ("Three", 500, 750),
        ]),
        1000,
        Ticks::ZERO,
    );
    let json_path = seeded.project_dir.join(PROJECT_FILE_NAME);
    let tr_path = seeded.project_dir.join(&seeded.transcript_rel_path);
    let initial_json = fs::read(&json_path).expect("initial zonda.json");
    let initial_tr = fs::read(&tr_path).expect("initial tr json");

    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("open");

    // 1. Out-of-range word index inside a compound Transaction (command 1 is a valid SplitClip!).
    let compound_bad = Transaction::new(
        "Valid split + out-of-range transcript cut",
        vec![
            Command::SplitClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-video".to_string(),
                clip_id: "clip-v1".to_string(),
                split_at: ms(500),
                new_clip_id: "clip-v1-right".to_string(),
                new_clip_name: None,
            },
            Command::TranscriptCut {
                composition_id: "comp-timed".to_string(),
                transcript_id: "tr-inv".to_string(),
                mode: TranscriptCutMode::DeleteSpans,
                spans: vec![TranscriptCutSpan::Words {
                    start_index: 1,
                    end_index: 3, // out of bounds for 3 words (0..=2)
                }],
                timeline_offset: None,
            },
        ],
    )
    .expect("tx builds statically");
    let err = engine
        .commit(compound_bad, "2026-12-15T12:06:00Z")
        .expect_err("out-of-range word index must reject entire tx");
    assert!(matches!(
        err,
        EngineError::WordIndexOutOfRange {
            index: 3,
            word_count: 3
        }
    ));
    assert_eq!(engine.revision(), 0);
    assert_eq!(engine.undo_len(), 0);
    assert_eq!(engine.project(), &seeded.initial_project);
    assert_eq!(fs::read(&json_path).expect("unchanged zonda.json"), initial_json);
    assert_eq!(fs::read(&tr_path).expect("unchanged tr json"), initial_tr);

    // 2. Deleting every word in the transcript must be rejected.
    let delete_all = Transaction::single(
        "Delete all words",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-inv".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 0,
                end_index: 2,
            }],
            timeline_offset: None,
        },
    )
    .expect("tx");
    let err = engine
        .commit(delete_all, "2026-12-15T12:06:01Z")
        .expect_err("deleting all words must reject");
    assert!(matches!(err, EngineError::InvalidTranscriptCut { .. }));

    // 3. No leading silence / no inter-word silence / SilencesOver with no matching gaps.
    for span in [
        TranscriptCutSpan::Silence {
            after_word_index: None,
        },
        TranscriptCutSpan::Silence {
            after_word_index: Some(0),
        },
        TranscriptCutSpan::Silence {
            after_word_index: Some(2),
        },
        TranscriptCutSpan::SilencesOver {
            min_duration: ms(10),
        },
    ] {
        let tx = Transaction::single(
            "Invalid silence cut",
            Command::TranscriptCut {
                composition_id: "comp-timed".to_string(),
                transcript_id: "tr-inv".to_string(),
                mode: TranscriptCutMode::DeleteSpans,
                spans: vec![span],
                timeline_offset: None,
            },
        )
        .expect("tx");
        assert!(
            engine.commit(tx, "2026-12-15T12:06:02Z").is_err(),
            "expected empty/missing silence cut to reject"
        );
    }

    // 4. Static composition or unknown transcript ID must reject.
    let bad_comp = Transaction::single(
        "Static comp",
        Command::TranscriptCut {
            composition_id: "comp-static".to_string(),
            transcript_id: "tr-inv".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 0,
                end_index: 0,
            }],
            timeline_offset: None,
        },
    )
    .expect("tx");
    assert!(engine.commit(bad_comp, "2026-12-15T12:06:03Z").is_err());

    let missing_tr = Transaction::single(
        "Unknown transcript",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-missing".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 0,
                end_index: 0,
            }],
            timeline_offset: None,
        },
    )
    .expect("tx");
    assert!(matches!(
        engine.commit(missing_tr, "2026-12-15T12:06:04Z"),
        Err(EngineError::NotFound {
            kind: "transcript",
            ..
        })
    ));

    // Confirm zero mutation after all rejected attempts.
    assert_eq!(engine.revision(), 0);
    assert_eq!(engine.undo_len(), 0);
    assert_eq!(engine.project(), &seeded.initial_project);
    assert_eq!(fs::read(&json_path).expect("unchanged zonda.json"), initial_json);
    assert_eq!(fs::read(&tr_path).expect("unchanged tr json"), initial_tr);

    // 5. Pure in-memory CommandBus also executes and undoes TranscriptCut deterministically.
    let mut transcripts = std::collections::BTreeMap::new();
    transcripts.insert("tr-inv".to_string(), seeded.initial_transcript.clone());
    let mut bus = CommandBus::new_with_assets(
        seeded.initial_project.clone(),
        std::collections::BTreeMap::new(),
        transcripts,
    )
    .expect("bus");
    let tx_ok = Transaction::single(
        "In-memory cut",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-inv".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 2,
                end_index: 2,
            }],
            timeline_offset: None,
        },
    )
    .expect("tx");
    let _ = bus.commit(tx_ok, "2026-12-15T12:07:00Z").expect("commit bus");
    assert_eq!(bus.transcript_doc("tr-inv").expect("tr").words.len(), 2);
    let _ = bus.undo().expect("undo bus");
    assert_eq!(bus.project(), &seeded.initial_project);
    assert_eq!(bus.transcript_doc("tr-inv"), Some(&seeded.initial_transcript));
}

#[test]
fn restoring_pre_cut_time_travel_snapshot_restores_timeline_transcript_file_and_supports_undo_redo() {
    let tmp = TempDir::new().expect("tempdir");
    let seeded = seed_av_caption_project(
        &tmp,
        "snapshot-restore-pre-cut",
        "en",
        "tr-snap",
        make_words(&[
            ("Hello", 0, 200),
            ("um", 200, 450),
            ("Zonda", 450, 680),
            ("world", 680, 900),
        ]),
        1000,
        Ticks::ZERO,
    );

    let json_path = seeded.project_dir.join(PROJECT_FILE_NAME);
    let tr_path = seeded.project_dir.join(&seeded.transcript_rel_path);
    let pre_cut_json = fs::read(&json_path).expect("read pre-cut zonda.json");
    let pre_cut_tr_bytes = fs::read(&tr_path).expect("read pre-cut transcript json");

    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("open");

    // 1. Capture a named Time Travel Snapshot BEFORE cutting the transcript.
    let pre_cut_snap = engine
        .create_named_snapshot("Pre-cut checkpoint", "2026-12-15T12:10:00Z")
        .expect("create pre-cut snapshot");

    // 2. Run a TranscriptCut deleting word 1 ("um", [200ms, 450ms)).
    let cut_tx = Transaction::single(
        "Delete filler word",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-snap".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 1,
                end_index: 1,
            }],
            timeline_offset: None,
        },
    )
    .expect("tx");
    let _ = engine
        .commit(cut_tx, "2026-12-15T12:11:00Z")
        .expect("commit cut");
    assert_eq!(engine.transcript_doc("tr-snap").expect("cut tr").words.len(), 3);
    let post_cut_json = fs::read(&json_path).expect("read post-cut zonda.json");
    let post_cut_tr_bytes = fs::read(&tr_path).expect("read post-cut transcript json");
    assert_ne!(post_cut_tr_bytes, pre_cut_tr_bytes);

    // 3. Restore the pre-cut Time Travel Snapshot: must succeed and restore both zonda.json
    // and on-disk assets/transcripts/tr-snap.json byte-for-byte!
    let restore_diff = engine
        .restore_snapshot(&pre_cut_snap.snapshot_id)
        .expect("restore pre-cut snapshot must succeed");
    assert_eq!(restore_diff.revision, 2);
    assert_eq!(engine.project(), &seeded.initial_project);
    assert_eq!(
        engine.transcript_doc("tr-snap"),
        Some(&seeded.initial_transcript)
    );
    assert_eq!(fs::read(&json_path).expect("restored zonda.json"), pre_cut_json);
    assert_eq!(
        fs::read(&tr_path).expect("restored tr json"),
        pre_cut_tr_bytes
    );
    assert_eq!(
        eval_triple(engine.project(), ms(250)),
        (Some(ms(250)), Some(ms(250)), Some("um".to_string()))
    );

    // 4. Undo the snapshot restore -> returns cleanly to the post-cut state (both zonda.json and transcript file).
    let _ = engine.undo().expect("undo snapshot restore");
    assert_eq!(fs::read(&json_path).expect("undone restore zonda.json"), post_cut_json);
    assert_eq!(
        fs::read(&tr_path).expect("undone restore tr json"),
        post_cut_tr_bytes
    );
    assert_eq!(engine.transcript_doc("tr-snap").expect("tr").words.len(), 3);

    // 5. Redo the snapshot restore -> back to pre-cut checkpoint, then reopen from disk and run a fresh cut!
    let _ = engine.redo().expect("redo snapshot restore");
    assert_eq!(fs::read(&tr_path).expect("redone restore tr json"), pre_cut_tr_bytes);
    drop(engine);

    let mut reopened = ProjectEngine::open(&seeded.project_dir).expect("reopen after restore");
    assert_eq!(
        reopened.transcript_doc("tr-snap"),
        Some(&seeded.initial_transcript)
    );
    let fresh_cut = Transaction::single(
        "Cut word 0 after restore",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-snap".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 0,
                end_index: 0,
            }],
            timeline_offset: None,
        },
    )
    .expect("fresh cut tx");
    let _ = reopened
        .commit(fresh_cut, "2026-12-15T12:12:00Z")
        .expect("fresh cut on restored snapshot must succeed");
    assert_eq!(
        reopened
            .transcript_doc("tr-snap")
            .expect("tr after fresh cut")
            .words[0]
            .text,
        "um"
    );

    // 6. Standalone RestoreDocument (e.g. legacy snapshot without RestoreTranscriptDoc) reconciles stale in-memory docs instead of returning CorruptHistory.
    let mut transcripts = std::collections::BTreeMap::new();
    transcripts.insert("tr-snap".to_string(), seeded.initial_transcript.clone());
    let mut bus = CommandBus::new_with_assets(
        seeded.initial_project.clone(),
        std::collections::BTreeMap::new(),
        transcripts,
    )
    .expect("bus");
    let cut_in_mem = Transaction::single(
        "In-memory cut before standalone restore",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-snap".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 1,
                end_index: 1,
            }],
            timeline_offset: None,
        },
    )
    .expect("cut");
    let _ = bus.commit(cut_in_mem, "2026-12-15T12:13:00Z").expect("commit");
    let standalone_restore = Transaction::single(
        "Standalone RestoreDocument",
        Command::RestoreDocument {
            document: Box::new(seeded.initial_project.clone()),
            copy_docs: std::collections::BTreeMap::new(),
        },
    )
    .expect("restore tx");
    let _ = bus
        .commit(standalone_restore, seeded.initial_project.updated_at.clone())
        .expect("standalone RestoreDocument must reconcile stale transcript_docs cleanly");
    assert_eq!(bus.project(), &seeded.initial_project);
    assert!(
        bus.transcript_doc("tr-snap").is_none(),
        "stale post-cut in-memory transcript doc must be dropped when standalone RestoreDocument reverts TranscriptAsset"
    );
    // Undoing standalone RestoreDocument restores the discarded cut transcript doc, so undoing
    // the earlier TranscriptCut succeeds and restores the original 4-word transcript!
    let _ = bus.undo().expect("undo standalone RestoreDocument");
    assert_eq!(bus.transcript_doc("tr-snap").expect("restored cut doc").words.len(), 3);
    let _ = bus.undo().expect("undo TranscriptCut after undoing RestoreDocument");
    assert_eq!(
        bus.transcript_doc("tr-snap"),
        Some(&seeded.initial_transcript)
    );
}

#[test]
fn large_near_limit_transcript_cut_commits_undoes_redoes_and_keeps_undo_history_compact() {
    // Construct a ~3.0 MiB TranscriptDocument (~19,000 words) close to MAX_TRANSCRIPT_BYTES (4 MiB).
    // Previously, storing full old_transcript_doc + new_transcript_doc (~6 MiB) in undo_history.json
    // failed every cut with FileTooLarge on transcripts >= ~2 MiB.
    let word_count: u32 = 19_000;
    let mut words = Vec::with_capacity(word_count as usize);
    for idx in 0..word_count {
        let start_ms = i64::from(idx) * 200;
        let end_ms = start_ms + 150; // 50ms inter-word silence gap
        words.push(TranscriptWord {
            index: idx,
            text: format!("word_{idx:05}"),
            start: ms(start_ms),
            end: ms(end_ms),
            confidence_bps: Some(9850),
        });
    }
    let total_duration_ms = i64::from(word_count) * 200;
    let dur = ms(total_duration_ms);
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("large-transcript-project");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Large Transcript Project", "2026-12-15T12:00:00Z")
            .expect("init project");

    project.media.insert(
        "media-video".to_string(),
        SmartMedia {
            id: "media-video".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/interview.mp4".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 16_384,
            width: 1080,
            height: 1920,
            duration: Some(dur),
        },
    );
    project.media.insert(
        "media-audio".to_string(),
        SmartMedia {
            id: "media-audio".to_string(),
            kind: MediaKind::Audio,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/mic.wav".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 8_192,
            width: 0,
            height: 0,
            duration: Some(dur),
        },
    );

    let initial_transcript = TranscriptDocument {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        id: "tr-large".to_string(),
        source_media_id: Some("media-video".to_string()),
        language: "en".to_string(),
        words,
    };
    let transcript_asset = save_transcript_asset(&canonical_dir, &initial_transcript, None)
        .expect("save large transcript");
    project
        .transcripts
        .insert("tr-large".to_string(), transcript_asset);

    // 200 phrase-level caption clips (95 words each) keep zonda.json well under 4 MiB while
    // exercising compact TrackClipsDelta on a multi-hundred-clip track.
    let caption_clips: Vec<Clip> = initial_transcript
        .words
        .chunks(95)
        .enumerate()
        .map(|(chunk_idx, chunk)| {
            let start = chunk.first().expect("chunk first").start;
            let end = chunk.last().expect("chunk last").end;
            Clip {
                id: format!("cap-phrase-{chunk_idx:03}"),
                name: format!("Phrase {chunk_idx}"),
                media_id: "tr-large".to_string(),
                timeline_in: start,
                duration: end.checked_sub(start).expect("phrase dur"),
                source_in: start,
                playback_rate: Rational::ONE,
                opacity: 1.0,
                transform: caption_transform(),
            }
        })
        .collect();

    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Main Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: dur,
                    tracks: vec![
                        Track {
                            id: "track-video".to_string(),
                            name: "Video".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-v1".to_string(),
                                name: "Interview".to_string(),
                                media_id: "media-video".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: dur,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: default_transform(),
                            }],
                        },
                        Track {
                            id: "track-captions".to_string(),
                            name: "Captions (en)".to_string(),
                            kind: TrackKind::Caption,
                            visible: true,
                            clips: caption_clips,
                        },
                    ],
                },
            },
        },
    );
    project.audio_tracks.insert(
        "comp-timed".to_string(),
        vec![AudioTrack {
            id: "audio-1".to_string(),
            name: "Dialogue".to_string(),
            gain: 1.0,
            muted: false,
            clips: vec![AudioClip {
                id: "aclip-1".to_string(),
                name: "Dialogue Stem".to_string(),
                media_id: "media-audio".to_string(),
                timeline_in: Ticks::ZERO,
                duration: dur,
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                gain: 1.0,
                muted: false,
            }],
        }],
    );
    save_project_dir(&canonical_dir, &project).expect("save large project");

    let json_path = canonical_dir.join(PROJECT_FILE_NAME);
    let tr_path = canonical_dir
        .join("assets")
        .join("transcripts")
        .join("tr-large.json");
    let history_path = canonical_dir
        .join(".zonda")
        .join(UNDO_HISTORY_FILE_NAME);

    let pre_cut_tr_bytes = fs::read(&tr_path).expect("read large pre-cut transcript");
    assert!(
        pre_cut_tr_bytes.len() > 2_500_000 && pre_cut_tr_bytes.len() < MAX_TRANSCRIPT_BYTES,
        "fixture transcript must be close to MAX_TRANSCRIPT_BYTES (>2.5 MiB and <4 MiB), got {} bytes",
        pre_cut_tr_bytes.len()
    );

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open large project");

    // 1. Commit an earlier unrelated transaction to verify a cut on a near-limit transcript does
    // not evict existing undo history.
    let prior_tx = Transaction::single(
        "Update project metadata before cut",
        Command::SetProjectExt {
            namespace: "studio.notes".to_string(),
            value: Some(serde_json::json!({ "marker": "pre-cut" })),
        },
    )
    .expect("prior tx");
    let _ = engine
        .commit(prior_tx, "2026-12-15T12:20:00Z")
        .expect("commit prior tx");
    let pre_cut_json_bytes = fs::read(&json_path).expect("read pre-cut zonda.json");
    let pre_cut_project = engine.project().clone();
    let pre_cut_snap = engine
        .create_named_snapshot("Pre-cut large checkpoint", "2026-12-15T12:20:30Z")
        .expect("create pre-cut snapshot for large transcript");

    // 2. Cut words 100..=104 (5 words + 4 internal 50ms gaps = 950ms) and silence after word 500 (50ms).
    let cut_tx = Transaction::single(
        "Delete filler phrase and pause in long transcript",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-large".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![
                TranscriptCutSpan::Words {
                    start_index: 100,
                    end_index: 104,
                },
                TranscriptCutSpan::Silence {
                    after_word_index: Some(500),
                },
            ],
            timeline_offset: None,
        },
    )
    .expect("cut tx");

    let diff = engine
        .commit(cut_tx, "2026-12-15T12:21:00Z")
        .expect("cut on near-4 MiB transcript must commit cleanly");
    assert_eq!(diff.revision, 2);
    assert_eq!(
        engine.undo_len(),
        2,
        "compact TranscriptCutApplied diff must preserve prior undo entries"
    );

    let history_bytes = fs::read(&history_path).expect("read undo_history.json");
    assert!(
        history_bytes.len() < 32 * 1024,
        "undo_history.json must stay compact (<32 KiB) for a ~3 MiB transcript cut, got {} bytes",
        history_bytes.len()
    );

    let post_cut_doc = engine
        .transcript_doc("tr-large")
        .expect("post-cut transcript");
    assert_eq!(post_cut_doc.words.len(), (word_count - 5) as usize);
    assert_eq!(post_cut_doc.words[100].text, "word_00105");
    assert_eq!(post_cut_doc.words[100].start, ms(100 * 200 + 50));
    let post_cut_json_bytes = fs::read(&json_path).expect("read post-cut zonda.json");
    let post_cut_tr_bytes = fs::read(&tr_path).expect("read post-cut transcript");
    let post_cut_project = engine.project().clone();

    // 3. Reopen from disk and verify single Undo restores exact ~3 MiB pre-cut transcript and project.
    drop(engine);
    let mut reopened = ProjectEngine::open(&canonical_dir).expect("reopen");
    let undo_diff = reopened.undo().expect("undo large transcript cut");
    assert_eq!(undo_diff.kind, DiffKind::Undo);
    assert_eq!(reopened.project(), &pre_cut_project);
    assert_eq!(
        fs::read(&json_path).expect("read undone zonda.json"),
        pre_cut_json_bytes
    );
    assert_eq!(
        fs::read(&tr_path).expect("read undone large transcript"),
        pre_cut_tr_bytes
    );
    assert_eq!(
        reopened
            .transcript_doc("tr-large")
            .expect("restored large doc"),
        &initial_transcript
    );

    // 4. Single Redo restores exact post-cut state.
    let redo_diff = reopened.redo().expect("redo large transcript cut");
    assert_eq!(redo_diff.kind, DiffKind::Redo);
    assert_eq!(reopened.project(), &post_cut_project);
    assert_eq!(
        fs::read(&json_path).expect("read redone zonda.json"),
        post_cut_json_bytes
    );
    assert_eq!(
        fs::read(&tr_path).expect("read redone large transcript"),
        post_cut_tr_bytes
    );

    // 5. Restoring the pre-cut Time Travel Snapshot on a ~3 MiB transcript must also commit,
    // undo, and redo cleanly using compact TranscriptDocDelta::Patched (never FileTooLarge!).
    let snap_restore_diff = reopened
        .restore_snapshot(&pre_cut_snap.snapshot_id)
        .expect("restore pre-cut snapshot on ~3 MiB transcript must succeed");
    assert_eq!(snap_restore_diff.revision, 5);
    assert_eq!(reopened.project(), &pre_cut_project);
    assert_eq!(
        fs::read(&tr_path).expect("read snapshot-restored large transcript"),
        pre_cut_tr_bytes
    );
    let post_restore_history = fs::read(&history_path).expect("read undo_history after restore");
    assert!(
        post_restore_history.len() < 512 * 1024,
        "undo_history.json after restoring ~3 MiB transcript snapshot must stay compact (<512 KiB), got {} bytes",
        post_restore_history.len()
    );

    drop(reopened);
    let mut reopened_after_snap =
        ProjectEngine::open(&canonical_dir).expect("reopen after large snapshot restore");
    let _ = reopened_after_snap
        .undo()
        .expect("undo large snapshot restore");
    assert_eq!(reopened_after_snap.project(), &post_cut_project);
    assert_eq!(
        fs::read(&tr_path).expect("read undone restore large transcript"),
        post_cut_tr_bytes
    );
    let _ = reopened_after_snap
        .redo()
        .expect("redo large snapshot restore");
    assert_eq!(reopened_after_snap.project(), &pre_cut_project);
    assert_eq!(
        fs::read(&tr_path).expect("read redone restore large transcript"),
        pre_cut_tr_bytes
    );
}

#[test]
fn restoring_snapshot_without_transcript_row_after_cut_still_reopens_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let seeded = seed_av_caption_project(
        &tmp,
        "legacy-snapshot-reopen-project",
        "en",
        "tr-legacy",
        make_words(&[
            ("Hello", 0, 200),
            ("um", 200, 450),
            ("Zonda", 450, 680),
            ("studio", 680, 900),
        ]),
        1000,
        Ticks::ZERO,
    );
    let tr_path = seeded.project_dir.join(&seeded.transcript_rel_path);
    let pre_cut_tr_bytes = fs::read(&tr_path).expect("read pre-cut transcript");

    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("open");

    // 1. Capture a snapshot and strip its `snapshot_transcript_docs` row to simulate a legacy
    // pre-PR snapshot that only captured `zonda.json` + Copy Docs.
    let legacy_snap = engine
        .create_named_snapshot("Legacy pre-PR checkpoint", "2026-12-15T12:30:00Z")
        .expect("create snapshot");
    {
        let db_path = seeded.project_dir.join(".zonda").join("history.db");
        let conn = rusqlite::Connection::open(&db_path).expect("open history.db");
        let deleted = conn
            .execute(
                "DELETE FROM snapshot_transcript_docs WHERE snapshot_id = ?1",
                rusqlite::params![&legacy_snap.snapshot_id],
            )
            .expect("delete snapshot_transcript_docs row");
        assert_eq!(deleted, 1);
    }

    // 2. Cut word 1 ("um"), updating both zonda.json and on-disk assets/transcripts/tr-legacy.json.
    let cut_tx = Transaction::single(
        "Delete filler word",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-legacy".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 1,
                end_index: 1,
            }],
            timeline_offset: None,
        },
    )
    .expect("cut tx");
    let _ = engine
        .commit(cut_tx, "2026-12-15T12:31:00Z")
        .expect("commit cut");
    let post_cut_project = engine.project().clone();
    let post_cut_tr_bytes = fs::read(&tr_path).expect("read post-cut transcript");
    assert_ne!(post_cut_tr_bytes, pre_cut_tr_bytes);

    // 3. Restore the legacy snapshot (which has no transcript row). zonda.json reverts to the
    // 4-word TranscriptAsset while on-disk assets/transcripts/tr-legacy.json still holds 3 words.
    let _ = engine
        .restore_snapshot(&legacy_snap.snapshot_id)
        .expect("restore legacy snapshot");
    assert_eq!(engine.project(), &seeded.initial_project);
    assert!(engine.transcript_doc("tr-legacy").is_none());

    // 4. Reopening from disk MUST succeed (skipping the stale on-disk transcript file instead of
    // returning CorruptHistory), rejecting a new TranscriptCut cleanly, and allowing Undo back to
    // the consistent post-cut state.
    drop(engine);
    let mut reopened = ProjectEngine::open(&seeded.project_dir)
        .expect("project must reopen cleanly after restoring snapshot without transcript row");
    assert_eq!(reopened.project(), &seeded.initial_project);
    assert!(reopened.transcript_doc("tr-legacy").is_none());

    let cut_while_stale = Transaction::single(
        "Cut while on-disk transcript is stale",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-legacy".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 0,
                end_index: 0,
            }],
            timeline_offset: None,
        },
    )
    .expect("cut tx");
    let err = reopened
        .commit(cut_while_stale, "2026-12-15T12:32:00Z")
        .expect_err("cut against stale on-disk transcript must fail cleanly");
    assert!(matches!(err, EngineError::InvalidTranscriptCut { .. }));
    assert_eq!(reopened.project(), &seeded.initial_project);

    let _ = reopened.undo().expect("undo legacy snapshot restore");
    assert_eq!(reopened.project(), &post_cut_project);
    assert_eq!(
        reopened.transcript_doc("tr-legacy").expect("post-cut doc").words.len(),
        3
    );

    // 5. Verify that taking a snapshot after RegisterTranscript -> undo (TranscriptRemoved) ->
    // redo (re-registers asset while leaving transcript_docs unloaded in memory) backfills the
    // matching on-disk transcript doc so restoring after a subsequent cut restores both zonda.json
    // and assets/transcripts/<id>.json cleanly.
    let second_doc = TranscriptDocument {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        id: "tr-redo".to_string(),
        source_media_id: Some("media-video".to_string()),
        language: "en".to_string(),
        words: make_words(&[
            ("Alpha", 0, 200),
            ("beta", 200, 450),
            ("gamma", 450, 700),
        ]),
    };
    let second_asset = save_transcript_asset(&seeded.project_dir, &second_doc, None)
        .expect("save second transcript");
    let second_tr_path = seeded.project_dir.join(&second_asset.asset_path);
    let second_pre_bytes = fs::read(&second_tr_path).expect("read second transcript");

    let reg_tx = Transaction::single(
        "Register second transcript",
        Command::RegisterTranscript {
            transcript: second_asset,
        },
    )
    .expect("register tx");
    let _ = reopened
        .commit(reg_tx, "2026-12-15T12:33:00Z")
        .expect("commit RegisterTranscript");
    let _ = reopened.undo().expect("undo RegisterTranscript (TranscriptRemoved)");
    assert!(
        reopened.transcript_doc("tr-redo").is_none(),
        "undoing RegisterTranscript unloads doc from memory"
    );
    let _ = reopened.redo().expect("redo RegisterTranscript");
    assert_eq!(
        reopened.transcript_doc("tr-redo"),
        Some(&second_doc),
        "redoing RegisterTranscript reloads matching on-disk transcript doc"
    );

    let snap_after_redo = reopened
        .create_named_snapshot("After redo RegisterTranscript", "2026-12-15T12:35:00Z")
        .expect("create snapshot after redo RegisterTranscript");
    let cut_second = Transaction::single(
        "Cut word 1 in second transcript",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-redo".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 1,
                end_index: 1,
            }],
            timeline_offset: None,
        },
    )
    .expect("cut second");
    let _ = reopened
        .commit(cut_second, "2026-12-15T12:36:00Z")
        .expect("commit cut second");
    assert_eq!(reopened.transcript_doc("tr-redo").expect("doc").words.len(), 2);

    let _ = reopened
        .restore_snapshot(&snap_after_redo.snapshot_id)
        .expect("restore snapshot captured after redo RegisterTranscript");
    assert_eq!(
        fs::read(&second_tr_path).expect("restored second transcript"),
        second_pre_bytes
    );
    assert_eq!(reopened.transcript_doc("tr-redo").expect("doc").words.len(), 3);
}

#[test]
fn keep_spans_trimming_only_trailing_timeline_silence_commits_and_undoes_cleanly() {
    // Transcript spans [0, 900ms] while timeline spans [0, 1000ms]. Keeping all words (0..=3)
    // leaves transcript_removed_ranges empty and trims only the trailing [900ms, 1000ms) timeline tail.
    let words = vec![
        TranscriptWord {
            index: 0,
            text: "Hello".to_string(),
            start: Ticks::ZERO,
            end: ms(200),
            confidence_bps: Some(9900),
        },
        TranscriptWord {
            index: 1,
            text: "clean".to_string(),
            start: ms(200),
            end: ms(450),
            confidence_bps: Some(9800),
        },
        TranscriptWord {
            index: 2,
            text: "Zonda".to_string(),
            start: ms(450),
            end: ms(680),
            confidence_bps: Some(9900),
        },
        TranscriptWord {
            index: 3,
            text: "studio".to_string(),
            start: ms(680),
            end: ms(900),
            confidence_bps: Some(9950),
        },
    ];
    let tmp = TempDir::new().expect("tempdir");
    let seeded = seed_av_caption_project(
        &tmp,
        "tail-silence-project",
        "en",
        "tr-tail",
        words,
        1000,
        Ticks::ZERO,
    );
    let tr_path = seeded
        .project_dir
        .join("assets")
        .join("transcripts")
        .join("tr-tail.json");
    let pre_tr_bytes = fs::read(&tr_path).expect("read pre-cut transcript");

    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("open");
    let tx = Transaction::single(
        "Keep all words and trim trailing silence",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-tail".to_string(),
            mode: TranscriptCutMode::KeepSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 0,
                end_index: 3,
            }],
            timeline_offset: None,
        },
    )
    .expect("tx");

    let diff = engine
        .commit(tx, "2026-12-15T12:25:00Z")
        .expect("commit trailing silence trim");
    assert!(matches!(
        diff.ops.first(),
        Some(DiffOp::TranscriptCutApplied {
            removed_ranges,
            transcript_removed_ranges,
            removed_words,
            new_timeline_duration,
            ..
        }) if removed_ranges == &[TimeRange::new(ms(900), ms(1000)).expect("tail")]
            && transcript_removed_ranges.is_empty()
            && removed_words.is_empty()
            && *new_timeline_duration == ms(900)
    ));
    assert_eq!(fs::read(&tr_path).expect("tr unchanged"), pre_tr_bytes);
    assert_eq!(
        eval_audio_plan(engine.project(), "comp-timed")
            .expect("audio")
            .duration,
        ms(900)
    );

    drop(engine);
    let mut reopened = ProjectEngine::open(&seeded.project_dir).expect("reopen");
    let _ = reopened.undo().expect("undo trailing trim");
    assert_eq!(reopened.project(), &seeded.initial_project);
    assert_eq!(
        reopened.transcript_doc("tr-tail"),
        Some(&seeded.initial_transcript)
    );
    let _ = reopened.redo().expect("redo trailing trim");
    assert_eq!(
        eval_audio_plan(reopened.project(), "comp-timed")
            .expect("audio")
            .duration,
        ms(900)
    );
}

#[test]
fn restoring_metadata_only_transcript_checkpoint_after_file_appears_preserves_file_and_undo() {
    let tmp = TempDir::new().expect("tempdir");
    let seeded = seed_av_caption_project(
        &tmp,
        "metadata-only-checkpoint-project",
        "en",
        "tr-meta",
        make_words(&[
            ("Hello", 0, 200),
            ("world", 200, 450),
        ]),
        600,
        Ticks::ZERO,
    );
    let tr_path = seeded.project_dir.join(&seeded.transcript_rel_path);
    let saved_tr_bytes = fs::read(&tr_path).expect("read initial transcript");

    // 1. Remove the on-disk transcript file so the checkpoint captures a metadata-only T.
    fs::remove_file(&tr_path).expect("remove transcript file");
    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("open metadata-only");
    assert!(engine.transcript_doc("tr-meta").is_none());
    let meta_snap = engine
        .create_named_snapshot("Metadata-only transcript checkpoint", "2026-12-15T12:40:00Z")
        .expect("create metadata-only snapshot");
    drop(engine);

    // 2. Make T's matching file available on disk and reopen.
    fs::write(&tr_path, &saved_tr_bytes).expect("restore matching transcript file");
    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("reopen with file");
    assert_eq!(
        engine.transcript_doc("tr-meta"),
        Some(&seeded.initial_transcript)
    );

    // 3. Commit an unrelated edit, then restore the metadata-only checkpoint.
    let edit_tx = Transaction::single(
        "Set note",
        Command::SetProjectExt {
            namespace: "studio.notes".to_string(),
            value: Some(serde_json::json!({ "step": "after-file" })),
        },
    )
    .expect("edit tx");
    let _ = engine
        .commit(edit_tx, "2026-12-15T12:41:00Z")
        .expect("commit edit");
    let post_edit_project = engine.project().clone();

    let _ = engine
        .restore_snapshot(&meta_snap.snapshot_id)
        .expect("restore metadata-only checkpoint");
    assert_eq!(engine.project(), &seeded.initial_project);
    assert_eq!(
        engine.transcript_doc("tr-meta"),
        Some(&seeded.initial_transcript),
        "matching transcript doc must remain loaded rather than emitting a conflicting unload"
    );
    assert!(
        tr_path.exists(),
        "restoring a metadata-only checkpoint must not delete a matching user transcript file"
    );

    // 4. Reopen and verify single Undo cleanly restores the post-edit state without CorruptHistory.
    drop(engine);
    let mut reopened = ProjectEngine::open(&seeded.project_dir).expect("reopen after restore");
    assert_eq!(
        reopened.transcript_doc("tr-meta"),
        Some(&seeded.initial_transcript)
    );
    let _ = reopened
        .undo()
        .expect("undoing metadata-only checkpoint restore must succeed after reopen");
    assert_eq!(reopened.project(), &post_edit_project);
    assert_eq!(
        reopened.transcript_doc("tr-meta"),
        Some(&seeded.initial_transcript)
    );
}

#[test]
fn transcript_cut_hardening_invariants_cover_recovery_shared_assets_and_single_tx_register_cut() {
    // 1. Deleted or damaged on-disk transcript file is healed on restore_snapshot (even when the
    // cached transcript already matches) and never prevents ProjectEngine::open recovery.
    let tmp = TempDir::new().expect("tempdir");
    let seeded = seed_av_caption_project(
        &tmp,
        "recovery-and-hardening-project",
        "en",
        "tr-hard",
        make_words(&[
            ("Hello", 0, 200),
            ("um", 300, 450),
            ("Zonda", 550, 750),
            ("world", 800, 950),
        ]),
        1000,
        Ticks::ZERO,
    );
    let tr_path = seeded.project_dir.join(&seeded.transcript_rel_path);
    let orig_tr_bytes = fs::read(&tr_path).expect("read orig tr");

    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("open");
    let snap = engine
        .create_named_snapshot("Good checkpoint", "2026-12-15T13:00:00Z")
        .expect("create snapshot");

    // 1a. Delete file while engine is open (cached doc still matches captured doc) -> restore recreates file.
    fs::remove_file(&tr_path).expect("delete tr file");
    assert!(!tr_path.exists());
    let _ = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect("restore must recreate deleted transcript file even when cache matches");
    assert_eq!(fs::read(&tr_path).expect("recreated tr"), orig_tr_bytes);

    // 1b. Corrupt file with malformed JSON -> ProjectEngine::open still succeeds and restore heals it.
    fs::write(&tr_path, b"{not valid json!!!").expect("corrupt tr file");
    drop(engine);
    let mut recovering = ProjectEngine::open(&seeded.project_dir)
        .expect("damaged transcript file must not block ProjectEngine::open recovery");
    assert!(recovering.transcript_doc("tr-hard").is_none());
    let _ = recovering
        .restore_snapshot(&snap.snapshot_id)
        .expect("restore_snapshot must heal damaged transcript file");
    assert_eq!(fs::read(&tr_path).expect("healed tr"), orig_tr_bytes);
    drop(recovering);
    let mut engine = ProjectEngine::open(&seeded.project_dir).expect("reopen healed");
    assert_eq!(
        engine.transcript_doc("tr-hard"),
        Some(&seeded.initial_transcript)
    );

    // 2. 4,096 duplicate SilencesOver selectors scan once cleanly (no O(spans * words) blowup).
    let many_silences = Transaction::single(
        "Many identical SilencesOver selectors",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-hard".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![
                TranscriptCutSpan::SilencesOver {
                    min_duration: ms(100),
                };
                zonda_proto::MAX_TRANSCRIPT_CUT_SPANS
            ],
            timeline_offset: None,
        },
    )
    .expect("valid tx");
    let _ = engine
        .commit(many_silences, "2026-12-15T13:01:00Z")
        .expect("duplicate SilencesOver selectors must compile in a single scan");
    let _ = engine.undo().expect("undo silences cut");

    // 3. Reject cuts on a transcript shared by another timed composition.
    let mut shared_project = engine.project().clone();
    let comp_clone = shared_project
        .compositions
        .get("comp-timed")
        .expect("comp-timed")
        .clone();
    let mut second_comp = comp_clone;
    second_comp.id = "comp-second".to_string();
    second_comp.name = "Second Cut".to_string();
    shared_project
        .compositions
        .insert("comp-second".to_string(), second_comp);
    let mut shared_docs = std::collections::BTreeMap::new();
    shared_docs.insert("tr-hard".to_string(), seeded.initial_transcript.clone());
    let mut shared_bus = CommandBus::new_with_assets(
        shared_project,
        std::collections::BTreeMap::new(),
        shared_docs,
    )
    .expect("shared bus");
    let shared_cut = Transaction::single(
        "Cut shared transcript",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-hard".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 1,
                end_index: 1,
            }],
            timeline_offset: None,
        },
    )
    .expect("shared cut tx");
    let err = shared_bus
        .commit(shared_cut, "2026-12-15T13:02:00Z")
        .expect_err("cut on transcript shared across compositions must be rejected");
    assert!(matches!(err, EngineError::InvalidTranscriptCut { .. }));

    // 4. Reject cuts on a noncanonical JSON transcript (mismatched canonical sha256) before mutating.
    let mut noncanon_project = engine.project().clone();
    let noncanon_bytes = format!(
        "{}\n",
        seeded
            .initial_transcript
            .to_json_pretty()
            .expect("pretty json")
    );
    noncanon_project
        .transcripts
        .get_mut("tr-hard")
        .expect("tr-hard")
        .sha256 = zonda_doc::sha256_bytes(noncanon_bytes.as_bytes());
    let mut noncanon_docs = std::collections::BTreeMap::new();
    noncanon_docs.insert("tr-hard".to_string(), seeded.initial_transcript.clone());
    let mut noncanon_bus = CommandBus::new_with_assets(
        noncanon_project,
        std::collections::BTreeMap::new(),
        noncanon_docs,
    )
    .expect("noncanon bus");
    let noncanon_cut = Transaction::single(
        "Cut noncanonical transcript",
        Command::TranscriptCut {
            composition_id: "comp-timed".to_string(),
            transcript_id: "tr-hard".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 1,
                end_index: 1,
            }],
            timeline_offset: None,
        },
    )
    .expect("tx");
    let err = noncanon_bus
        .commit(noncanon_cut, "2026-12-15T13:03:00Z")
        .expect_err("noncanonical transcript sha256 must be rejected before mutating");
    assert!(matches!(err, EngineError::InvalidTranscriptCut { .. }));

    // 5. RestoreDocument switching a transcript ID to a different file with identical summary
    // metadata (same language, word_count, duration, different sha256) must invalidate cache.
    let mut alt_doc = seeded.initial_transcript.clone();
    alt_doc.words[1].text = "uh".to_string();
    let alt_json = alt_doc.to_json_pretty().expect("alt json");
    let mut alt_project = engine.project().clone();
    {
        let asset = alt_project.transcripts.get_mut("tr-hard").expect("asset");
        asset.sha256 = zonda_doc::sha256_bytes(alt_json.as_bytes());
        asset.size_bytes = alt_json.len() as u64;
    }
    let mut switch_docs = std::collections::BTreeMap::new();
    switch_docs.insert("tr-hard".to_string(), seeded.initial_transcript.clone());
    let mut switch_bus = CommandBus::new_with_assets(
        engine.project().clone(),
        std::collections::BTreeMap::new(),
        switch_docs,
    )
    .expect("switch bus");
    let switch_tx = Transaction::single(
        "Switch transcript backing asset",
        Command::RestoreDocument {
            document: Box::new(alt_project),
            copy_docs: std::collections::BTreeMap::new(),
        },
    )
    .expect("switch tx");
    let _ = switch_bus
        .commit(switch_tx, "2026-12-15T13:04:00Z")
        .expect("commit switch");
    assert!(
        switch_bus.transcript_doc("tr-hard").is_none(),
        "cached transcript must be invalidated when sha256 changes even with same count/duration"
    );

    // 6. Single transaction containing RegisterTranscript + TranscriptCut is cleanly reversible on
    // Undo (restoring original on-disk file) and Redo (reapplying cut in memory and on disk).
    let fresh_doc = TranscriptDocument {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        id: "tr-combo".to_string(),
        source_media_id: Some("media-video".to_string()),
        language: "en".to_string(),
        words: make_words(&[("One", 0, 200), ("two", 200, 400), ("three", 400, 600)]),
    };
    let fresh_asset =
        save_transcript_asset(&seeded.project_dir, &fresh_doc, None).expect("save tr-combo");
    let combo_tr_path = seeded.project_dir.join(&fresh_asset.asset_path);
    let combo_orig_bytes = fs::read(&combo_tr_path).expect("orig combo bytes");

    let combo_tx = Transaction::new(
        "Register and cut in one transaction",
        vec![
            Command::RegisterTranscript {
                transcript: fresh_asset,
            },
            Command::TranscriptCut {
                composition_id: "comp-timed".to_string(),
                transcript_id: "tr-combo".to_string(),
                mode: TranscriptCutMode::DeleteSpans,
                spans: vec![TranscriptCutSpan::Words {
                    start_index: 1,
                    end_index: 1,
                }],
                timeline_offset: None,
            },
        ],
    )
    .expect("combo tx");
    let _ = engine
        .commit(combo_tx, "2026-12-15T13:05:00Z")
        .expect("commit RegisterTranscript + TranscriptCut");
    assert_eq!(engine.transcript_doc("tr-combo").expect("cut combo").words.len(), 2);
    let combo_cut_bytes = fs::read(&combo_tr_path).expect("cut combo bytes");
    assert_ne!(combo_cut_bytes, combo_orig_bytes);

    let _ = engine.undo().expect("undo RegisterTranscript + TranscriptCut");
    assert!(!engine.project().transcripts.contains_key("tr-combo"));
    assert!(engine.transcript_doc("tr-combo").is_none());
    assert_eq!(
        fs::read(&combo_tr_path).expect("undone combo bytes"),
        combo_orig_bytes,
        "undoing RegisterTranscript + TranscriptCut must restore original on-disk transcript file"
    );

    let _ = engine.redo().expect("redo RegisterTranscript + TranscriptCut");
    assert_eq!(engine.transcript_doc("tr-combo").expect("redone combo").words.len(), 2);
    assert_eq!(
        fs::read(&combo_tr_path).expect("redone combo bytes"),
        combo_cut_bytes
    );
}

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, Deliverable,
    ExportFormat, Page, Project, Timeline, Track, TrackKind, TranscriptAsset, TranscriptDocument,
    TranscriptWord, Transform2D, init_project_in_dir, load_project_dir, load_transcript_asset,
    save_project_dir, save_transcript_asset, sha256_file,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_proto::{Command as ProtoCommand, TranscriptCutMode, TranscriptCutSpan};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, DaemonBridge, DaemonConnection, DaemonPaths,
    MirrorSyncOutcome, ReadOnlyMirror, TxResult, WsEvent,
};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::layout::ChatPaneTab;
use zonda_ui::playback::{
    VideoPlaybackController, ViewRebuildCounter, WakeupSlot, format_timecode,
};
use zonda_ui::transcript::{
    ActiveTranscriptView, AvailableTranscriptOption, MAX_VISIBLE_TRANSCRIPT_WORDS,
    TranscriptActionError, TranscriptPanelState, TranscriptWordRow, WordSpanSelection,
    build_transcript_cut_transaction, format_transcript_timestamp, format_transcript_tree_marker,
    localize_transcript_action_error, resolve_active_transcript_view, transcript_selector_key,
    transcript_word_key, word_seek_target_tick,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn ensure_bin(package: &str, bin_name: &str) -> PathBuf {
    if bin_name == "zondad"
        && let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_string()
    };
    let current = std::env::current_exe().expect("current_exe");
    let target_profile = current
        .parent()
        .and_then(|p| {
            if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                p.parent()
            } else {
                Some(p)
            }
        })
        .expect("target profile dir");
    let candidate = target_profile.join(&exe_name);
    if candidate.is_file() {
        return candidate;
    }

    let root = repo_root();
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(&root);
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build workspace binary");
    assert!(
        out.status.success(),
        "building {bin_name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        candidate.is_file(),
        "expected built binary at {}",
        candidate.display()
    );
    candidate
}

/// Writes a deterministic 16-bit PCM mono WAV (48 kHz) with a modulated 440 Hz tone.
fn write_deterministic_wav(path: &Path, duration_secs: f32) {
    let sample_rate: u32 = 48_000;
    let num_samples = (sample_rate as f32 * duration_secs) as u32;
    let data_bytes = num_samples * 2;
    let riff_size = 36 + data_bytes;

    let mut wav = Vec::with_capacity((44 + data_bytes) as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..num_samples {
        let t = (i as f32) / (sample_rate as f32);
        let env = 0.25 + 0.70 * (std::f32::consts::PI * 2.0 * 2.0 * t).sin().abs();
        let sample = (std::f32::consts::PI * 2.0 * 440.0 * t).sin() * env;
        let pcm = (sample.clamp(-1.0, 1.0) * 32_000.0) as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }
    fs::write(path, wav).expect("write deterministic wav");
}

fn make_six_word_transcript(id: &str, language: &str, words: [&str; 6]) -> TranscriptDocument {
    let timings_ms: [(i64, i64); 6] = [
        (50, 180),
        (200, 320),
        (340, 480),
        (500, 640),
        (660, 800),
        (820, 940),
    ];
    let entries = words
        .into_iter()
        .zip(timings_ms)
        .enumerate()
        .map(|(idx, (text, (start_ms, end_ms)))| TranscriptWord {
            index: u32::try_from(idx).expect("word index"),
            text: text.to_string(),
            start: Ticks::from_millis(start_ms).expect("word start"),
            end: Ticks::from_millis(end_ms).expect("word end"),
            confidence_bps: Some(9_750 - (idx as u16 * 50)),
        })
        .collect();

    TranscriptDocument {
        schema_version: 1,
        id: id.to_string(),
        source_media_id: Some("media-audio".to_string()),
        language: language.to_string(),
        words: entries,
    }
}

const EN_WORDS: [&str; 6] = ["Build", "fast", "studio", "cuts", "with", "Zonda"];
const ES_WORDS: [&str; 6] = [
    "¡Hola!",
    "creación",
    "rápida",
    "español",
    "mañana",
    "¿listo?",
];

/// Seeds a deterministic timed + static studio project with `v1_bt709_quads.mp4`, 48 kHz WAV audio,
/// a Caption track linked to `transcript_id`, and a persisted 6-word transcript JSON under
/// `assets/transcripts/{transcript_id}.json`.
fn create_timed_transcript_project(
    project_dir: &Path,
    scratch_dir: &Path,
    title: &str,
    transcript_id: &str,
    language: &str,
    words: [&str; 6],
    caption_offset: Ticks,
) -> (PathBuf, Project, TranscriptDocument) {
    let (canonical_dir, mut project) = init_project_in_dir(project_dir, title, "2026-12-16T00:00:00Z")
        .expect("init timed transcript project");

    let video_media = smart_media_import(
        &canonical_dir,
        &fixture_bt709_mp4(),
        "media-video",
        ImportOptions {
            asset_file_name: Some("reel.mp4".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import video");

    let src_wav = scratch_dir.join(format!("{transcript_id}_voiceover.wav"));
    write_deterministic_wav(&src_wav, 1.0);
    let audio_media = smart_media_import(
        &canonical_dir,
        &src_wav,
        "media-audio",
        ImportOptions {
            asset_file_name: Some("voiceover.wav".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import audio wav");

    let duration = video_media
        .duration
        .filter(|t| *t > Ticks::ZERO)
        .unwrap_or_else(|| Ticks::from_seconds(1).expect("1s"));
    let width = video_media.width;
    let height = video_media.height;

    project.media.insert(video_media.id.clone(), video_media);
    project.media.insert(audio_media.id.clone(), audio_media);

    let transcript_doc = make_six_word_transcript(transcript_id, language, words);
    let file_name = format!("{transcript_id}.json");
    let transcript_asset: TranscriptAsset =
        save_transcript_asset(&canonical_dir, &transcript_doc, Some(&file_name))
            .expect("save transcript asset");
    project
        .transcripts
        .insert(transcript_asset.id.clone(), transcript_asset);

    let caption_dur = transcript_doc.duration();

    let timed_comp = Composition {
        id: "comp-reel".to_string(),
        name: "Launch Reel".to_string(),
        body: CompositionKind::Timed {
            timeline: Timeline {
                width,
                height,
                frame_rate: FrameRate::FPS_30,
                duration,
                background: ColorRgba::from_u8(16, 18, 22, 255),
                tracks: vec![
                    Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-v1".to_string(),
                            name: "Hero Shot".to_string(),
                            media_id: "media-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: (width as f32) * 0.5,
                                y: (height as f32) * 0.5,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                        }],
                    },
                    Track {
                        id: "track-cap1".to_string(),
                        name: "Captions 1".to_string(),
                        kind: TrackKind::Caption,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-cap1".to_string(),
                            name: "Primary Captions".to_string(),
                            media_id: transcript_id.to_string(),
                            timeline_in: caption_offset,
                            duration: caption_dur,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                        }],
                    },
                ],
            },
        },
    };
    project.compositions.insert(timed_comp.id.clone(), timed_comp);

    project
        .add_audio_track(
            "comp-reel",
            AudioTrack {
                id: "track-a1".to_string(),
                name: "Voiceover".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![AudioClip {
                    id: "clip-a1".to_string(),
                    name: "VO Take 1".to_string(),
                    media_id: "media-audio".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add audio track");

    let static_comp = Composition {
        id: "comp-deck".to_string(),
        name: "Launch Deck".to_string(),
        body: CompositionKind::Static {
            pages: vec![Page {
                id: "page-1".to_string(),
                name: "Cover Slide".to_string(),
                width: 320,
                height: 240,
                background: ColorRgba::from_u8(24, 36, 54, 255),
                layers: Vec::new(),
            }],
        },
    };
    project
        .compositions
        .insert(static_comp.id.clone(), static_comp);

    project.deliverables.insert(
        "deliv-timed".to_string(),
        Deliverable {
            id: "deliv-timed".to_string(),
            name: "Reel Master".to_string(),
            composition_id: "comp-reel".to_string(),
            format: ExportFormat::Mp4,
            width,
            height,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Poster Deck".to_string(),
            composition_id: "comp-deck".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save timed transcript project");
    (canonical_dir, project, transcript_doc)
}

fn timeline_duration(project: &Project, comp_id: &str) -> Ticks {
    match &project.compositions[comp_id].body {
        CompositionKind::Timed { timeline } => timeline.duration,
        CompositionKind::Static { .. } => panic!("expected timed composition `{comp_id}`"),
    }
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn element_rect(tree: &Value, key: &str) -> [f64; 4] {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    let arr = el
        .get("rect")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("element `{key}` missing rect array"));
    assert_eq!(arr.len(), 4);
    [
        arr[0].as_f64().expect("rect x"),
        arr[1].as_f64().expect("rect y"),
        arr[2].as_f64().expect("rect w"),
        arr[3].as_f64().expect("rect h"),
    ]
}

fn element_text(tree: &Value, key: &str) -> String {
    find_element(tree, key)
        .and_then(|e| e.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("expected text on element `{key}` in tree JSON"))
        .to_string()
}

fn element_description(tree: &Value, key: &str) -> String {
    find_element(tree, key)
        .and_then(|e| e.get("description"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("expected description on element `{key}` in tree JSON"))
        .to_string()
}

fn element_visible_text(tree: &Value, key: &str) -> String {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    if let Some(t) = el.get("text").and_then(Value::as_str)
        && !t.is_empty()
    {
        return t.to_string();
    }
    if let Some(label) = el.get("label").and_then(Value::as_str)
        && !label.is_empty()
    {
        return label.to_string();
    }
    let outer = element_rect(tree, key);
    let mut parts = Vec::new();
    if let Some(elements) = tree.get("elements").and_then(Value::as_array) {
        for child in elements {
            let Some(t) = child.get("text").and_then(Value::as_str) else {
                continue;
            };
            if t.is_empty() {
                continue;
            }
            let Some(arr) = child.get("rect").and_then(Value::as_array) else {
                continue;
            };
            if arr.len() != 4 {
                continue;
            }
            let (Some(x), Some(y), Some(w), Some(h)) = (
                arr[0].as_f64(),
                arr[1].as_f64(),
                arr[2].as_f64(),
                arr[3].as_f64(),
            ) else {
                continue;
            };
            let cx = x + w * 0.5;
            let cy = y + h * 0.5;
            if cx >= outer[0] - 0.5
                && cx <= outer[0] + outer[2] + 0.5
                && cy >= outer[1] - 0.5
                && cy <= outer[1] + outer[3] + 0.5
            {
                parts.push(t);
            }
        }
    }
    parts.join(" ")
}

fn tree_view_rebuilds(tree: &Value) -> u64 {
    let desc = element_description(tree, "zonda-shell-root");
    ViewRebuildCounter::parse_tree_marker(&desc)
        .unwrap_or_else(|| panic!("invalid view_rebuilds description `{desc}`"))
}

fn read_verified_tree(path: &Path) -> Value {
    let v: Value = serde_json::from_str(
        &fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
    )
    .expect("parse tree json");
    assert_eq!(
        v["warnings"],
        Value::Array(vec![]),
        "tree {} must have zero warnings, got: {}",
        path.display(),
        v["warnings"]
    );
    v
}

fn compute_psnr_and_max_delta(a: &image::DynamicImage, b: &image::DynamicImage) -> (f64, u8) {
    assert_eq!(
        a.dimensions(),
        b.dimensions(),
        "snapshot dimensions must match golden"
    );
    let a_rgba = a.to_rgba8();
    let b_rgba = b.to_rgba8();
    let mut max_delta: u8 = 0;
    let mut sum_sq: f64 = 0.0;
    let total_channels = (a_rgba.width() as f64) * (a_rgba.height() as f64) * 4.0;

    for (pa, pb) in a_rgba.pixels().zip(b_rgba.pixels()) {
        for c in 0..4 {
            let d = pa[c].abs_diff(pb[c]);
            if d > max_delta {
                max_delta = d;
            }
            sum_sq += f64::from(d) * f64::from(d);
        }
    }

    if sum_sq == 0.0 {
        return (f64::INFINITY, 0);
    }
    let mse = sum_sq / total_channels;
    let psnr = 10.0 * ((255.0_f64 * 255.0_f64) / mse).log10();
    (psnr, max_delta)
}

fn parse_over_budget_frames(stderr: &str) -> Option<(usize, usize)> {
    for line in stderr.lines() {
        if let Some(rest) = line.split("over budget ").nth(1) {
            let mut parts = rest.split_whitespace();
            let over: usize = parts.next()?.parse().ok()?;
            let _of = parts.next()?;
            let total: usize = parts.next()?.parse().ok()?;
            return Some((over, total));
        }
    }
    None
}

fn should_enforce_120hz_frame_budget() -> bool {
    let skip_gate = std::env::var("ZONDA_SKIP_FRAME_BUDGET_GATE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let is_ci_tier = std::env::var("ZONDA_UI_HEADLESS_TIER")
        .map(|v| v.eq_ignore_ascii_case("ci"))
        .unwrap_or(false);
    !skip_gate && !is_ci_tier && !cfg!(debug_assertions)
}

/// A capture's `--settle` wait counts as frame time, so a run that checks the frame budget goes
/// without it.
fn settle_flag() -> Option<&'static str> {
    (!should_enforce_120hz_frame_budget()).then_some("--settle")
}

fn should_update_goldens() -> bool {
    std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn shutdown_test_daemon(runtime_dir: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for cleanup");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

fn extract_ftl_keys_with_prefix(ftl_source: &str, prefix: &str) -> BTreeSet<String> {
    ftl_source
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            let (lhs, _rhs) = trimmed.split_once('=')?;
            let key = lhs.trim();
            if key.starts_with(prefix) {
                Some(key.to_string())
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn transcript_view_resolves_active_timed_composition_and_word_timings_en_and_es() {
    // 1. Pinned ChatPaneTab::Transcript contract
    assert!(ChatPaneTab::ALL.contains(&ChatPaneTab::Chat));
    assert!(ChatPaneTab::ALL.contains(&ChatPaneTab::CopyDoc));
    assert!(ChatPaneTab::ALL.contains(&ChatPaneTab::Inspector));
    assert!(ChatPaneTab::ALL.contains(&ChatPaneTab::Transcript));
    assert_eq!(ChatPaneTab::Transcript.element_key(), "chat-tab-transcript");
    assert_eq!(ChatPaneTab::Transcript.label_key(), "chat-tab-transcript");

    // 2. Exact integer timestamp formatting (zero float drift)
    assert_eq!(format_transcript_timestamp(Ticks::ZERO), "00:00.000");
    assert_eq!(
        format_transcript_timestamp(Ticks::from_millis(340).expect("340ms")),
        "00:00.340"
    );
    assert_eq!(
        format_transcript_timestamp(Ticks::from_millis(61_250).expect("61.25s")),
        "01:01.250"
    );
    assert_eq!(
        format_transcript_timestamp(Ticks::from_seconds(3_661).expect("1h1m1s")),
        "01:01:01.000"
    );
    assert_eq!(format_transcript_timestamp(Ticks::new(-5_000)), "00:00.000");

    // 3. Seed timed project with EN + ES transcripts and non-zero timeline_offset (50ms)
    let tmp = TempDir::new().expect("tempdir");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");
    let offset = Ticks::from_millis(50).expect("50ms");
    let (canonical_dir, mut project, tr_en) = create_timed_transcript_project(
        &tmp.path().join("ProjEnEs"),
        &scratch_dir,
        "Transcript View Studio",
        "tr-en",
        "en",
        EN_WORDS,
        offset,
    );

    let tr_es = make_six_word_transcript("tr-es", "es", ES_WORDS);
    let tr_es_asset = save_transcript_asset(&canonical_dir, &tr_es, Some("tr-es.json"))
        .expect("save tr-es asset");
    project
        .transcripts
        .insert(tr_es_asset.id.clone(), tr_es_asset);

    let mut docs = BTreeMap::new();
    docs.insert(tr_en.id.clone(), tr_en.clone());
    docs.insert(tr_es.id.clone(), tr_es.clone());

    let mut panel = TranscriptPanelState::new();

    // Static composition returns None
    assert!(
        resolve_active_transcript_view(&project, &docs, Some("deliv-static"), None, &panel)
            .is_none(),
        "static deliverable must not produce an ActiveTranscriptView"
    );
    assert!(
        resolve_active_transcript_view(&project, &docs, None, Some("comp-deck"), &panel).is_none(),
        "static composition must not produce an ActiveTranscriptView"
    );

    // Timed composition resolves EN transcript linked via Caption track with exact timeline_offset
    let _ = panel.select_word_span(1, 2);
    let view: ActiveTranscriptView =
        resolve_active_transcript_view(&project, &docs, Some("deliv-timed"), None, &panel)
            .expect("timed deliverable resolves ActiveTranscriptView");

    assert_eq!(view.composition_id, "comp-reel");
    assert_eq!(view.composition_name, "Launch Reel");
    assert_eq!(
        view.timeline_duration,
        timeline_duration(&project, "comp-reel")
    );
    assert_eq!(view.transcript_id, "tr-en");
    assert_eq!(view.language, "en");
    assert_eq!(view.asset_path, "assets/transcripts/tr-en.json");
    assert_eq!(view.timeline_offset, offset);
    assert_eq!(view.total_word_count, 6);
    assert_eq!(view.truncated_word_count, 0);
    assert_eq!(view.duration, tr_en.duration());
    assert_eq!(view.selection, Some(WordSpanSelection::range(1, 2)));
    assert_eq!(view.cut_mode, TranscriptCutMode::DeleteSpans);
    assert!(view.can_dispatch_cut);
    assert_eq!(view.words.len(), 6);
    assert_eq!(view.available_transcripts.len(), 2);

    let active_opts: Vec<&AvailableTranscriptOption> = view
        .available_transcripts
        .iter()
        .filter(|opt| opt.is_active)
        .collect();
    assert_eq!(active_opts.len(), 1);
    assert_eq!(active_opts[0].transcript_id, "tr-en");
    assert_eq!(active_opts[0].language, "en");
    assert_eq!(active_opts[0].word_count, 6);
    assert_eq!(active_opts[0].duration, tr_en.duration());

    let row1: &TranscriptWordRow = &view.words[1];
    assert_eq!(row1.index, 1);
    assert_eq!(row1.text, "fast");
    assert_eq!(row1.transcript_start, tr_en.words[1].start);
    assert_eq!(row1.transcript_end, tr_en.words[1].end);
    assert_eq!(
        row1.timeline_start,
        offset.checked_add(tr_en.words[1].start).expect("tl start")
    );
    assert_eq!(
        row1.timeline_end,
        offset.checked_add(tr_en.words[1].end).expect("tl end")
    );
    assert_eq!(row1.confidence_bps, tr_en.words[1].confidence_bps);
    assert!(row1.is_selected);
    assert!(row1.is_span_start);
    assert!(!row1.is_span_end);

    let row2: &TranscriptWordRow = &view.words[2];
    assert!(row2.is_selected);
    assert!(!row2.is_span_start);
    assert!(row2.is_span_end);
    assert!(!view.words[0].is_selected);
    assert!(!view.words[3].is_selected);
    assert_eq!(
        view.selected_timeline_range,
        Some((row1.timeline_start, row2.timeline_end))
    );

    assert_eq!(word_seek_target_tick(&view, 2), Some(row2.timeline_start));
    assert_eq!(word_seek_target_tick(&view, 999), None);

    // Selecting Spanish transcript preserves all BCP-47 diacritics verbatim
    panel.select_transcript("tr-es".to_string());
    let es_view =
        resolve_active_transcript_view(&project, &docs, Some("deliv-timed"), None, &panel)
            .expect("resolve es transcript");
    assert_eq!(es_view.transcript_id, "tr-es");
    assert_eq!(es_view.language, "es");
    let es_texts: Vec<&str> = es_view.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(es_texts, ES_WORDS);
    assert!(
        es_view
            .available_transcripts
            .iter()
            .any(|opt| opt.transcript_id == "tr-es" && opt.is_active)
    );
    assert!(
        es_view
            .available_transcripts
            .iter()
            .any(|opt| opt.transcript_id == "tr-en" && !opt.is_active)
    );

    // Bounded visible word window truncates cleanly at MAX_VISIBLE_TRANSCRIPT_WORDS (256)
    assert_eq!(MAX_VISIBLE_TRANSCRIPT_WORDS, 256);
    let long_count = MAX_VISIBLE_TRANSCRIPT_WORDS + 10;
    let long_words: Vec<TranscriptWord> = (0..long_count)
        .map(|i| {
            let start_ms = (i as i64) * 3;
            TranscriptWord {
                index: u32::try_from(i).expect("idx"),
                text: format!("w{i}"),
                start: Ticks::from_millis(start_ms).expect("start"),
                end: Ticks::from_millis(start_ms + 2).expect("end"),
                confidence_bps: Some(9_500),
            }
        })
        .collect();
    let long_doc = TranscriptDocument {
        schema_version: 1,
        id: "tr-long".to_string(),
        source_media_id: Some("media-audio".to_string()),
        language: "en".to_string(),
        words: long_words,
    };
    let long_asset = save_transcript_asset(&canonical_dir, &long_doc, Some("tr-long.json"))
        .expect("save long transcript");
    project
        .transcripts
        .insert(long_asset.id.clone(), long_asset);
    docs.insert(long_doc.id.clone(), long_doc);
    panel.select_transcript("tr-long".to_string());
    let long_view =
        resolve_active_transcript_view(&project, &docs, Some("deliv-timed"), None, &panel)
            .expect("resolve long transcript");
    assert_eq!(long_view.total_word_count, long_count as u32);
    assert_eq!(long_view.words.len(), MAX_VISIBLE_TRANSCRIPT_WORDS);
    assert_eq!(long_view.truncated_word_count, 10);
}

#[test]
fn transcript_word_click_and_span_selection_state_machine() {
    // WordSpanSelection normalization and membership
    let single = WordSpanSelection::single(3);
    assert_eq!(single.start_index(), 3);
    assert_eq!(single.end_index(), 3);
    assert_eq!(single.word_count(), 1);
    assert!(single.contains(3));
    assert!(!single.contains(2));

    let reversed = WordSpanSelection {
        anchor: 4,
        focus: 1,
    };
    assert_eq!(reversed.start_index(), 1);
    assert_eq!(reversed.end_index(), 4);
    assert_eq!(reversed.word_count(), 4);
    assert!(!reversed.contains(0));
    assert!(reversed.contains(1));
    assert!(reversed.contains(3));
    assert!(reversed.contains(4));
    assert!(!reversed.contains(5));

    let ranged = WordSpanSelection::range(5, 2);
    assert_eq!(ranged.start_index(), 2);
    assert_eq!(ranged.end_index(), 5);
    assert_eq!(ranged.word_count(), 4);

    // TranscriptPanelState full lifecycle
    let mut state = TranscriptPanelState::new();
    assert_eq!(state, TranscriptPanelState::default());
    assert_eq!(state.selected_transcript_id(), None);
    assert_eq!(state.selection(), None);
    assert!(!state.span_extend_armed());
    assert_eq!(state.cut_mode(), TranscriptCutMode::DeleteSpans);
    assert_eq!(state.last_seek_word_index(), None);
    assert_eq!(state.last_seek_tick(), None);
    assert!(!state.is_cut_pending());
    assert_eq!(state.error(), None);
    assert_eq!(state.notice(), None);

    // Single click seeks and sets single-word anchor/focus
    let t1 = Ticks::from_millis(200).expect("200ms");
    let sel1 = state.click_word(1, t1, false);
    assert_eq!(sel1, WordSpanSelection::single(1));
    assert_eq!(state.selection(), Some(WordSpanSelection::single(1)));
    assert_eq!(state.last_seek_word_index(), Some(1));
    assert_eq!(state.last_seek_tick(), Some(t1));

    // Armed extend forward (1 -> 3)
    assert!(state.toggle_span_extend());
    assert!(state.span_extend_armed());
    let t3 = Ticks::from_millis(500).expect("500ms");
    let sel_fwd = state.click_word(3, t3, true);
    assert_eq!(sel_fwd.start_index(), 1);
    assert_eq!(sel_fwd.end_index(), 3);
    assert_eq!(sel_fwd.word_count(), 3);
    assert_eq!(state.last_seek_word_index(), Some(3));
    assert_eq!(state.last_seek_tick(), Some(t3));
    assert!(
        !state.span_extend_armed(),
        "extending a span must disarm extend mode automatically"
    );

    // Armed extend backward (anchor=3 -> focus=0)
    let _ = state.click_word(3, t3, false);
    state.set_span_extend_armed(true);
    assert!(state.span_extend_armed());
    let t0 = Ticks::from_millis(50).expect("50ms");
    let sel_back = state.click_word(0, t0, true);
    assert_eq!(sel_back.start_index(), 0);
    assert_eq!(sel_back.end_index(), 3);
    assert_eq!(sel_back.word_count(), 4);
    assert_eq!(state.last_seek_word_index(), Some(0));
    assert_eq!(state.last_seek_tick(), Some(t0));

    // Cut mode, pending flag, error, notice, explicit span, clear
    state.set_cut_mode(TranscriptCutMode::KeepSpans);
    assert_eq!(state.cut_mode(), TranscriptCutMode::KeepSpans);
    state.set_cut_pending(true);
    assert!(state.is_cut_pending());
    state.set_error(Some("boom".to_string()));
    assert_eq!(state.error(), Some("boom"));
    state.set_notice(Some("ok".to_string()));
    assert_eq!(state.notice(), Some("ok"));

    state.clear_selection();
    assert_eq!(state.selection(), None);

    // Reconcile clears stale out-of-range selection after a cut shrinks word_count
    state.select_transcript("tr-en".to_string());
    assert_eq!(state.selected_transcript_id(), Some("tr-en"));
    let _ = state.select_word_span(3, 5);
    state.reconcile_with_view(Some("tr-en"), 4);
    assert_eq!(
        state.selection(),
        None,
        "stale selection exceeding post-cut word_count must clear cleanly"
    );

    // Reconcile clears selection when active transcript switches
    let _ = state.select_word_span(0, 1);
    state.reconcile_with_view(Some("tr-es"), 6);
    assert_eq!(state.selected_transcript_id(), Some("tr-es"));
    assert_eq!(state.selection(), None);

    // Reset clears all state
    state.reset();
    assert_eq!(state, TranscriptPanelState::new());
}

#[test]
fn transcript_cut_transaction_builder_validates_and_rejects_adversarial_inputs() {
    let tmp = TempDir::new().expect("tempdir");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");
    let (_, mut project, tr_en) = create_timed_transcript_project(
        &tmp.path().join("CutBuilderProj"),
        &scratch_dir,
        "Cut Builder Studio",
        "tr-en",
        "en",
        EN_WORDS,
        Ticks::ZERO,
    );

    let mut docs = BTreeMap::new();
    docs.insert(tr_en.id.clone(), tr_en.clone());

    // 1. Valid DeleteSpans with reversed selection normalizes [anchor: 2, focus: 1] -> [1, 2]
    let del_tx = build_transcript_cut_transaction(
        &project,
        &docs,
        "comp-reel",
        "tr-en",
        TranscriptCutMode::DeleteSpans,
        WordSpanSelection {
            anchor: 2,
            focus: 1,
        },
        Ticks::ZERO,
        "Delete words 1..=2".to_string(),
    )
    .expect("valid DeleteSpans tx");
    del_tx.validate().expect("proto validate DeleteSpans tx");
    assert_eq!(del_tx.label, "Delete words 1..=2");
    assert_eq!(del_tx.commands.len(), 1);
    match &del_tx.commands[0] {
        ProtoCommand::TranscriptCut {
            composition_id,
            transcript_id,
            mode,
            spans,
            timeline_offset,
        } => {
            assert_eq!(composition_id, "comp-reel");
            assert_eq!(transcript_id, "tr-en");
            assert_eq!(*mode, TranscriptCutMode::DeleteSpans);
            assert_eq!(
                spans.as_slice(),
                &[TranscriptCutSpan::Words {
                    start_index: 1,
                    end_index: 2,
                }]
            );
            assert!(timeline_offset.is_none() || *timeline_offset == Some(Ticks::ZERO));
        }
        other => panic!("expected Command::TranscriptCut, got {other:?}"),
    }

    // 2. Valid KeepSpans produces Command::TranscriptCut with KeepSpans
    let keep_tx = build_transcript_cut_transaction(
        &project,
        &docs,
        "comp-reel",
        "tr-en",
        TranscriptCutMode::KeepSpans,
        WordSpanSelection::range(1, 3),
        Ticks::ZERO,
        "Keep highlight".to_string(),
    )
    .expect("valid KeepSpans tx");
    keep_tx.validate().expect("proto validate KeepSpans tx");
    assert!(matches!(
        &keep_tx.commands[0],
        ProtoCommand::TranscriptCut {
            mode: TranscriptCutMode::KeepSpans,
            spans,
            ..
        } if spans.as_slice() == [TranscriptCutSpan::Words { start_index: 1, end_index: 3 }]
    ));

    // 3. Adversarial rejections
    assert_eq!(
        build_transcript_cut_transaction(
            &project,
            &docs,
            "comp-missing",
            "tr-en",
            TranscriptCutMode::DeleteSpans,
            WordSpanSelection::single(0),
            Ticks::ZERO,
            "Cut".to_string(),
        ),
        Err(TranscriptActionError::CompositionNotFound {
            id: "comp-missing".to_string(),
        })
    );

    assert_eq!(
        build_transcript_cut_transaction(
            &project,
            &docs,
            "comp-deck",
            "tr-en",
            TranscriptCutMode::DeleteSpans,
            WordSpanSelection::single(0),
            Ticks::ZERO,
            "Cut".to_string(),
        ),
        Err(TranscriptActionError::CompositionNotTimed {
            id: "comp-deck".to_string(),
        })
    );

    assert_eq!(
        build_transcript_cut_transaction(
            &project,
            &docs,
            "comp-reel",
            "tr-missing",
            TranscriptCutMode::DeleteSpans,
            WordSpanSelection::single(0),
            Ticks::ZERO,
            "Cut".to_string(),
        ),
        Err(TranscriptActionError::TranscriptNotFound {
            id: "tr-missing".to_string(),
        })
    );

    let empty_docs: BTreeMap<String, TranscriptDocument> = BTreeMap::new();
    assert_eq!(
        build_transcript_cut_transaction(
            &project,
            &empty_docs,
            "comp-reel",
            "tr-en",
            TranscriptCutMode::DeleteSpans,
            WordSpanSelection::single(0),
            Ticks::ZERO,
            "Cut".to_string(),
        ),
        Err(TranscriptActionError::TranscriptDocumentNotLoaded {
            id: "tr-en".to_string(),
        })
    );

    assert_eq!(
        build_transcript_cut_transaction(
            &project,
            &docs,
            "comp-reel",
            "tr-en",
            TranscriptCutMode::DeleteSpans,
            WordSpanSelection::range(1, 99),
            Ticks::ZERO,
            "Cut".to_string(),
        ),
        Err(TranscriptActionError::WordIndexOutOfRange {
            index: 99,
            word_count: 6,
        })
    );

    assert_eq!(
        build_transcript_cut_transaction(
            &project,
            &docs,
            "comp-reel",
            "tr-en",
            TranscriptCutMode::DeleteSpans,
            WordSpanSelection::range(0, 5),
            Ticks::ZERO,
            "Cut all".to_string(),
        ),
        Err(TranscriptActionError::CannotDeleteAllWords { word_count: 6 })
    );

    assert_eq!(
        build_transcript_cut_transaction(
            &project,
            &docs,
            "comp-reel",
            "tr-en",
            TranscriptCutMode::DeleteSpans,
            WordSpanSelection::single(1),
            Ticks::from_millis(500).expect("500ms offset pushes transcript past 1s timeline"),
            "Overflow".to_string(),
        ),
        Err(TranscriptActionError::SpanExceedsTimelineDuration)
    );

    // Invalid empty transaction label -> Protocol error
    assert!(matches!(
        build_transcript_cut_transaction(
            &project,
            &docs,
            "comp-reel",
            "tr-en",
            TranscriptCutMode::DeleteSpans,
            WordSpanSelection::single(1),
            Ticks::ZERO,
            "   ".to_string(),
        ),
        Err(TranscriptActionError::Protocol { .. })
    ));

    // Shared transcript across two timed compositions must be rejected
    let mut second_comp = project.compositions["comp-reel"].clone();
    second_comp.id = "comp-reel-2".to_string();
    second_comp.name = "Second Reel".to_string();
    project
        .compositions
        .insert(second_comp.id.clone(), second_comp);
    assert_eq!(
        build_transcript_cut_transaction(
            &project,
            &docs,
            "comp-reel",
            "tr-en",
            TranscriptCutMode::DeleteSpans,
            WordSpanSelection::single(1),
            Ticks::ZERO,
            "Shared cut".to_string(),
        ),
        Err(TranscriptActionError::SharedAcrossCompositions {
            transcript_id: "tr-en".to_string(),
            other_composition_id: "comp-reel-2".to_string(),
        })
    );

    // 4. Every TranscriptActionError variant localizes cleanly in en and es (zero raw keys / bidi isolates)
    let all_errors = [
        TranscriptActionError::CompositionNotFound {
            id: "comp-missing".to_string(),
        },
        TranscriptActionError::CompositionNotTimed {
            id: "comp-deck".to_string(),
        },
        TranscriptActionError::TranscriptNotFound {
            id: "tr-missing".to_string(),
        },
        TranscriptActionError::TranscriptDocumentNotLoaded {
            id: "tr-en".to_string(),
        },
        TranscriptActionError::NoWordSpanSelected,
        TranscriptActionError::WordIndexOutOfRange {
            index: 99,
            word_count: 6,
        },
        TranscriptActionError::CannotDeleteAllWords { word_count: 6 },
        TranscriptActionError::SpanExceedsTimelineDuration,
        TranscriptActionError::SharedAcrossCompositions {
            transcript_id: "tr-en".to_string(),
            other_composition_id: "comp-reel-2".to_string(),
        },
        TranscriptActionError::Protocol {
            reason: "empty label".to_string(),
        },
    ];

    let mut catalog = I18nCatalog::bundled().expect("bundled i18n catalog");
    let mut en_msgs = Vec::with_capacity(all_errors.len());
    for err in &all_errors {
        let msg = localize_transcript_action_error(&catalog, err);
        assert!(
            !msg.is_empty() && !msg.starts_with("transcript-"),
            "en localized error must not be empty or raw key, got `{msg}` for {err:?}"
        );
        assert!(!msg.contains('\u{2068}') && !msg.contains('\u{2069}'));
        en_msgs.push(msg);
    }

    catalog.set_locale("es").expect("switch to es");
    for (err, en_msg) in all_errors.iter().zip(en_msgs.iter()) {
        let es_msg = localize_transcript_action_error(&catalog, err);
        assert!(
            !es_msg.is_empty() && !es_msg.starts_with("transcript-"),
            "es localized error must not be empty or raw key, got `{es_msg}` for {err:?}"
        );
        assert!(!es_msg.contains('\u{2068}') && !es_msg.contains('\u{2069}'));
        assert_ne!(
            en_msg, &es_msg,
            "error {err:?} must localize between en and es (both `{es_msg}`)"
        );
    }
}

#[test]
fn transcript_element_keys_are_deterministic_and_collision_free() {
    assert_eq!(transcript_word_key(0), "transcript-word-0");
    assert_eq!(transcript_word_key(42), "transcript-word-42");

    let colliding_ids = [
        "a:1", "a-1", "a_1", "a/1", "a.1", "tr-en", "tr_en", "tr:en", "TR-EN",
    ];
    let mut seen = BTreeSet::new();
    for raw in colliding_ids {
        let k1 = transcript_selector_key(raw);
        let k2 = transcript_selector_key(raw);
        assert_eq!(k1, k2, "transcript_selector_key must be deterministic");
        assert!(!k1.is_empty());
        assert!(
            seen.insert(k1.clone()),
            "transcript_selector_key collided for `{raw}` -> `{k1}`"
        );
    }

    let t2 = Ticks::from_millis(340).expect("340ms");
    let m1 = format_transcript_tree_marker(
        "tr-en",
        6,
        Some(WordSpanSelection::single(2)),
        Some(t2),
        TranscriptCutMode::DeleteSpans,
    );
    let m2 = format_transcript_tree_marker(
        "tr-en",
        6,
        Some(WordSpanSelection::single(2)),
        Some(t2),
        TranscriptCutMode::DeleteSpans,
    );
    let m3 = format_transcript_tree_marker(
        "tr-en",
        4,
        None,
        Some(t2),
        TranscriptCutMode::KeepSpans,
    );
    assert_eq!(m1, m2);
    assert_ne!(m1, m3);
    assert!(m1.contains("tr-en"));
    assert!(m3.contains("tr-en"));
}

#[test]
fn transcript_module_enforces_strict_layer_firewall_and_generic_i18n() {
    let root = repo_root();

    // 1. Pure Rune-free transcript module with zero engine/daemon imports or language enums
    let transcript_rs = fs::read_to_string(root.join("crates/zonda-ui/src/transcript.rs"))
        .expect("read crates/zonda-ui/src/transcript.rs");
    for forbidden in ["use rune", "rune::", "zonda_engine", "zondad"] {
        assert!(
            !transcript_rs.contains(forbidden),
            "crates/zonda-ui/src/transcript.rs must never reference `{forbidden}`"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !transcript_rs.contains(&forbidden),
            "crates/zonda-ui/src/transcript.rs must not hardcode `{forbidden}`"
        );
    }

    let ui_cargo = fs::read_to_string(root.join("crates/zonda-ui/Cargo.toml"))
        .expect("read crates/zonda-ui/Cargo.toml");
    let dep_lines: Vec<&str> = ui_cargo
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("[dependencies]"))
        .take_while(|line| !line.trim_start().starts_with("[dev-dependencies]"))
        .collect();
    for forbidden in ["zonda-engine", "zondad"] {
        assert!(
            !dep_lines
                .iter()
                .any(|line| line.trim_start().starts_with(forbidden)),
            "zonda-ui must never depend directly on `{forbidden}`"
        );
    }

    // 2. Lockstep EN/ES Fluent keys for chat-tab-transcript and all transcript-* entries
    let en_ftl = fs::read_to_string(root.join("crates/zonda-ui/locales/en/shell.ftl"))
        .expect("read en shell.ftl");
    let es_ftl = fs::read_to_string(root.join("crates/zonda-ui/locales/es/shell.ftl"))
        .expect("read es shell.ftl");

    let en_keys = extract_ftl_keys_with_prefix(&en_ftl, "transcript-");
    let es_keys = extract_ftl_keys_with_prefix(&es_ftl, "transcript-");
    assert!(
        !en_keys.is_empty(),
        "expected transcript-* Fluent keys in en/shell.ftl"
    );
    assert_eq!(
        en_keys, es_keys,
        "transcript-* Fluent keys must stay in exact lockstep between en and es"
    );

    let catalog = I18nCatalog::bundled().expect("bundled catalog");
    let en_tab = catalog
        .lookup_exact_locale("en", "chat-tab-transcript")
        .expect("chat-tab-transcript in en");
    let es_tab = catalog
        .lookup_exact_locale("es", "chat-tab-transcript")
        .expect("chat-tab-transcript in es");
    assert!(!en_tab.is_empty() && en_tab != "chat-tab-transcript");
    assert!(!es_tab.is_empty() && es_tab != "chat-tab-transcript");
    assert_ne!(en_tab, es_tab);
    assert!(!en_tab.contains('\u{2068}') && !en_tab.contains('\u{2069}'));
    assert!(!es_tab.contains('\u{2068}') && !es_tab.contains('\u{2069}'));

    for key in &en_keys {
        let en_val = catalog
            .lookup_exact_locale("en", key)
            .unwrap_or_else(|| panic!("missing en Fluent key `{key}`"));
        let es_val = catalog
            .lookup_exact_locale("es", key)
            .unwrap_or_else(|| panic!("missing es Fluent key `{key}`"));
        assert!(!en_val.is_empty() && en_val != *key);
        assert!(!es_val.is_empty() && es_val != *key);
        assert!(!en_val.contains('\u{2068}') && !en_val.contains('\u{2069}'));
        assert!(!es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'));
    }
}

#[test]
fn word_click_seeks_u4c_playback_controller_to_exact_zonda_time_tick() {
    let tmp = TempDir::new().expect("tempdir");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, project, tr_en) = create_timed_transcript_project(
        &tmp.path().join("SeekProj"),
        &scratch_dir,
        "Seek Studio",
        "tr-en",
        "en",
        EN_WORDS,
        Ticks::ZERO,
    );

    let mut docs = BTreeMap::new();
    docs.insert(tr_en.id.clone(), tr_en.clone());

    let wakeup_count = Arc::new(AtomicUsize::new(0));
    let wake_counter = Arc::clone(&wakeup_count);
    let wakeup_slot = WakeupSlot::new();
    wakeup_slot.set(Box::new(move || {
        wake_counter.fetch_add(1, Ordering::SeqCst);
    }));

    let mut controller = VideoPlaybackController::open_for_project(
        &canonical_proj,
        &project,
        0,
        Some("deliv-timed"),
        None,
        Ticks::ZERO,
        false,
        wakeup_slot,
        true,
    )
    .expect("open U4c VideoPlaybackController");

    let snap0 = controller.viewport_snapshot();
    let src0 = snap0
        .video_source
        .expect("active video stream source on timed composition");
    let frame0 = src0
        .handoff
        .try_take_newer(0)
        .expect("initial decoded frame at 0ms");
    let seq0 = frame0.seq;
    let pts0 = frame0.pts;
    src0.handoff.recycle(frame0);

    let mut panel = TranscriptPanelState::new();
    let view = resolve_active_transcript_view(&project, &docs, Some("deliv-timed"), None, &panel)
        .expect("resolve active transcript view");

    // 1. Click word 4 ("with", 660ms) -> seeks playhead directly to exact zonda-time tick
    let word4_tick = word_seek_target_tick(&view, 4).expect("word 4 seek tick");
    assert_eq!(word4_tick, tr_en.words[4].start);
    let _ = panel.click_word(4, word4_tick, false);
    let settled = controller.scrub_to_coalesced(&project, word4_tick, true);
    assert_eq!(settled, word4_tick);
    assert_eq!(controller.playhead(), word4_tick);
    assert!(!controller.is_scrubbing());

    let snap1 = controller.viewport_snapshot();
    let src1 = snap1.video_source.expect("video source after seek");
    let frame1 = src1
        .handoff
        .try_take_newer(seq0)
        .expect("word-click seek must decode a newer frame via pending_seek");
    assert!(frame1.seq > seq0);
    assert!(
        frame1.pts > pts0,
        "decoded frame PTS must advance on forward word seek ({pts0:?} -> {:?})",
        frame1.pts
    );
    let seq1 = frame1.seq;
    src1.handoff.recycle(frame1);

    // 2. Rapid multi-word click burst coalesces through zonda-media's pending_seek mailbox
    for idx in [0u32, 5, 1, 4, 2, 3, 0, 5, 1, 2] {
        let tick = word_seek_target_tick(&view, idx).expect("word tick");
        let _ = controller.scrub_to_coalesced(&project, tick, false);
    }
    let word2_tick = word_seek_target_tick(&view, 2).expect("word 2 tick");
    controller.seek_to(&project, word2_tick);
    assert_eq!(controller.playhead(), word2_tick);
    assert!(wakeup_count.load(Ordering::SeqCst) >= 2);

    let snap2 = controller.viewport_snapshot();
    let src2 = snap2.video_source.expect("video source after final seek");
    let frame2 = src2
        .handoff
        .try_take_newer(seq1)
        .expect("final word seek must deliver updated frame");
    assert!(frame2.seq > seq1);
    src2.handoff.recycle(frame2);
    controller.stop();
}

#[tokio::test]
async fn transcript_cut_and_undo_sync_live_across_zondad_ws_mirror() {
    let zondad_bin = ensure_bin("zondad", "zondad");
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("TranscriptSync");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, initial_project, initial_doc) = create_timed_transcript_project(
        &project_dir,
        &scratch_dir,
        "Transcript Sync Studio",
        "tr-en",
        "en",
        EN_WORDS,
        Ticks::ZERO,
    );
    let orig_duration = timeline_duration(&initial_project, "comp-reel");
    let video_hash_before =
        sha256_file(&canonical_proj.join("assets").join("reel.mp4")).expect("hash video before");
    let audio_hash_before = sha256_file(&canonical_proj.join("assets").join("voiceover.wav"))
        .expect("hash audio before");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");
    let _ = conn
        .open_project(&canonical_proj, Some(&config_dir))
        .await
        .expect("open project");

    // 1. DaemonConnection::transcript_doc fetches persisted transcript & guards invalid IDs
    let fetched = conn
        .transcript_doc(&canonical_proj, "tr-en")
        .await
        .expect("fetch tr-en")
        .expect("tr-en exists");
    assert_eq!(fetched, initial_doc);
    assert_eq!(
        conn.transcript_doc(&canonical_proj, "tr-nonexistent")
            .await
            .expect("missing transcript returns Ok(None)"),
        None
    );
    assert!(
        conn.transcript_doc(&canonical_proj, "../escape")
            .await
            .is_err(),
        "path traversal transcript_id must be rejected"
    );

    // 2. Two independent ReadOnlyMirror clients + WS streams baseline transcript_docs
    let mut mirror_a = ReadOnlyMirror::baseline(&conn, &canonical_proj)
        .await
        .expect("baseline mirror_a");
    let mut mirror_b = ReadOnlyMirror::baseline(&conn, &canonical_proj)
        .await
        .expect("baseline mirror_b");
    assert_eq!(mirror_a.transcript_docs().len(), 1);
    assert_eq!(mirror_a.transcript_doc("tr-en"), Some(&initial_doc));
    assert_eq!(mirror_b.transcript_doc("tr-en"), Some(&initial_doc));

    // Direct-tx mirror and missing-doc mirror built via ReadOnlyMirror::from_parts_with_docs
    let mut mirror_direct = ReadOnlyMirror::from_parts_with_docs(
        canonical_proj.clone(),
        mirror_a.revision(),
        mirror_a.project().clone(),
        mirror_a.copy_docs().clone(),
        mirror_a.transcript_docs().clone(),
    );
    let mut mirror_missing_doc = ReadOnlyMirror::from_parts_with_docs(
        canonical_proj.clone(),
        mirror_a.revision(),
        mirror_a.project().clone(),
        mirror_a.copy_docs().clone(),
        BTreeMap::new(),
    );

    let mut ws_a = conn
        .connect_ws(Some(&canonical_proj))
        .await
        .expect("connect ws_a");
    let mut ws_b = conn
        .connect_ws(Some(&canonical_proj))
        .await
        .expect("connect ws_b");
    assert!(matches!(
        ws_a.next_event().await.expect("ws_a").expect("hello_a"),
        WsEvent::Hello { .. }
    ));
    assert!(matches!(
        ws_b.next_event().await.expect("ws_b").expect("hello_b"),
        WsEvent::Hello { .. }
    ));

    // 3. Dispatch P6 TranscriptCut (DeleteSpans words [1..=2]: [200ms, 480ms) = 280ms)
    let removed_dur = Ticks::from_millis(280).expect("280ms");
    let cut_tx = build_transcript_cut_transaction(
        mirror_a.project(),
        mirror_a.transcript_docs(),
        "comp-reel",
        "tr-en",
        TranscriptCutMode::DeleteSpans,
        WordSpanSelection::range(1, 2),
        Ticks::ZERO,
        "Cut words 1..=2".to_string(),
    )
    .expect("build cut tx");

    let resp = conn
        .dispatch_tx(&canonical_proj, &cut_tx)
        .await
        .expect("dispatch TranscriptCut");
    assert_eq!(resp.revision, 1);

    // Direct in-memory apply_tx_result updates both Timeline and transcript_docs
    let cut_tx_result = TxResult {
        project_dir: resp.project_dir.clone(),
        base_revision: resp.base_revision,
        revision: resp.revision,
        diff: resp.diff.clone(),
    };
    assert!(mirror_direct.apply_tx_result(&cut_tx_result));
    assert_eq!(
        timeline_duration(mirror_direct.project(), "comp-reel"),
        orig_duration.checked_sub(removed_dur).expect("shorter dur")
    );
    let direct_words: Vec<&str> = mirror_direct
        .transcript_doc("tr-en")
        .expect("direct doc")
        .words
        .iter()
        .map(|w| w.text.as_str())
        .collect();
    assert_eq!(direct_words, vec!["Build", "cuts", "with", "Zonda"]);

    // Both WS mirrors reconcile incrementally without HTTP resync
    let ev_a = tokio::time::timeout(Duration::from_secs(3), ws_a.next_event())
        .await
        .expect("ws_a timeout")
        .expect("ws_a frame")
        .expect("ws_a parse");
    let ev_b = tokio::time::timeout(Duration::from_secs(3), ws_b.next_event())
        .await
        .expect("ws_b timeout")
        .expect("ws_b frame")
        .expect("ws_b parse");

    assert_eq!(
        mirror_a
            .reconcile_ws_event_detailed(&conn, &ev_a)
            .await
            .expect("reconcile mirror_a"),
        Some(MirrorSyncOutcome::Applied { revision: 1 })
    );
    assert_eq!(
        mirror_b
            .reconcile_ws_event_detailed(&conn, &ev_b)
            .await
            .expect("reconcile mirror_b"),
        Some(MirrorSyncOutcome::Applied { revision: 1 })
    );

    let expected_post_cut_dur = orig_duration.checked_sub(removed_dur).expect("shorter dur");
    for mirror in [&mirror_a, &mirror_b] {
        assert_eq!(
            timeline_duration(mirror.project(), "comp-reel"),
            expected_post_cut_dur
        );
        let doc = mirror
            .transcript_doc("tr-en")
            .expect("live updated transcript_doc");
        let words: Vec<&str> = doc.words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(words, vec!["Build", "cuts", "with", "Zonda"]);
        assert_eq!(doc.words[1].start, Ticks::from_millis(220).expect("220ms"));
        assert_eq!(doc.words[3].end, Ticks::from_millis(660).expect("660ms"));
    }

    // Mirror missing its cached transcript doc resyncs cleanly on diff apply
    assert!(matches!(
        mirror_missing_doc
            .reconcile_ws_event_detailed(&conn, &ev_a)
            .await
            .expect("resync missing doc mirror"),
        Some(MirrorSyncOutcome::Resynced { revision: 1, .. })
    ));
    assert_eq!(
        mirror_missing_doc
            .transcript_doc("tr-en")
            .expect("resynced doc")
            .words
            .len(),
        4
    );

    // 4. Undo restores exact pre-cut Timeline AND Transcript words live via WS diff
    let undo_res = conn.undo(&canonical_proj).await.expect("undo cut");
    assert_eq!(undo_res.revision, 2);
    assert!(mirror_direct.apply_tx_result(&undo_res));
    assert_eq!(mirror_direct.transcript_doc("tr-en"), Some(&initial_doc));

    let undo_ev_a = tokio::time::timeout(Duration::from_secs(3), ws_a.next_event())
        .await
        .expect("ws_a undo timeout")
        .expect("ws_a undo frame")
        .expect("ws_a undo parse");
    let undo_ev_b = tokio::time::timeout(Duration::from_secs(3), ws_b.next_event())
        .await
        .expect("ws_b undo timeout")
        .expect("ws_b undo frame")
        .expect("ws_b undo parse");

    assert_eq!(
        mirror_a
            .reconcile_ws_event_detailed(&conn, &undo_ev_a)
            .await
            .expect("reconcile undo mirror_a"),
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );
    assert_eq!(
        mirror_b
            .reconcile_ws_event_detailed(&conn, &undo_ev_b)
            .await
            .expect("reconcile undo mirror_b"),
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );

    for mirror in [&mirror_a, &mirror_b] {
        assert_eq!(
            timeline_duration(mirror.project(), "comp-reel"),
            orig_duration
        );
        assert_eq!(mirror.transcript_doc("tr-en"), Some(&initial_doc));
    }

    // 5. Verify BridgeCommand::DispatchTranscriptCut & BridgeActionErrorKind::TranscriptCut
    let bridge_paths = paths.clone();
    let bridge_proj = canonical_proj.clone();
    let bridge_tx = cut_tx.clone();
    let missing_proj = projects_dir.join("DoesNotExist");
    tokio::task::spawn_blocking(move || {
        let (bridge, boot) =
            DaemonBridge::start(bridge_paths, Some(bridge_proj.clone()), Duration::from_secs(5));
        assert!(matches!(boot, Some(BridgeEvent::Connected { .. })));

        let ok_ev = bridge
            .send_blocking(
                BridgeCommand::DispatchTranscriptCut {
                    project_dir: bridge_proj.clone(),
                    transaction: bridge_tx.clone(),
                },
                Duration::from_secs(5),
            )
            .expect("bridge DispatchTranscriptCut response");
        match ok_ev {
            BridgeEvent::MirrorSynced { mirror, .. } => {
                assert_eq!(
                    mirror
                        .transcript_doc("tr-en")
                        .expect("bridge synced doc")
                        .words
                        .len(),
                    4
                );
            }
            other => panic!("expected BridgeEvent::MirrorSynced, got {other:?}"),
        }

        let err_ev = bridge
            .send_blocking(
                BridgeCommand::DispatchTranscriptCut {
                    project_dir: missing_proj,
                    transaction: bridge_tx,
                },
                Duration::from_secs(5),
            )
            .expect("bridge DispatchTranscriptCut error response");
        assert!(
            matches!(
                err_ev,
                BridgeEvent::ActionError {
                    kind: BridgeActionErrorKind::TranscriptCut,
                    ..
                }
            ),
            "expected BridgeActionErrorKind::TranscriptCut, got {err_ev:?}"
        );
    })
    .await
    .expect("bridge task joined");

    // 6. Source media assets were never mutated
    assert_eq!(
        sha256_file(&canonical_proj.join("assets").join("reel.mp4")).expect("hash video after"),
        video_hash_before
    );
    assert_eq!(
        sha256_file(&canonical_proj.join("assets").join("voiceover.wav"))
            .expect("hash audio after"),
        audio_hash_before
    );

    let _ = ws_a.close().await;
    let _ = ws_b.close().await;
    let _ = conn.shutdown().await;
}

#[test]
fn headless_rune_transcript_viewer_seek_cut_undo_and_goldens_en_es() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (en_proj_dir, en_initial_project, en_initial_doc) = create_timed_transcript_project(
        &projects_dir.join("TranscriptStudioEN"),
        &scratch_dir,
        "Transcript Studio EN",
        "tr-en",
        "en",
        EN_WORDS,
        Ticks::ZERO,
    );
    let orig_en_duration = timeline_duration(&en_initial_project, "comp-reel");
    let w2_start = en_initial_doc.words[2].start;
    let removed_span_dur = en_initial_doc.words[2]
        .end
        .checked_sub(en_initial_doc.words[1].start)
        .expect("removed span duration");

    let (es_proj_dir, _es_initial_project, es_initial_doc) = create_timed_transcript_project(
        &projects_dir.join("TranscriptStudioES"),
        &scratch_dir,
        "Estudio Transcripción ES",
        "tr-es",
        "es",
        ES_WORDS,
        Ticks::ZERO,
    );
    let es_w3_start = es_initial_doc.words[3].start;

    // --- Run 1: EN switch to Transcript tab, click word 2 to seek, verify steady-state rebuilds & golden ---
    let seek_script = tmp.path().join("transcript_seek_en.json");
    fs::write(
        &seek_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "chat-tab-transcript", "hold": 0.02},
            {"t": 0.12, "type": "tap", "key": "transcript-word-2", "hold": 0.02}
        ]"#,
    )
    .expect("write seek script");

    let en_seek_snap = tmp.path().join("u5c_transcript_en.png");
    let en_seek_tree_base = tmp.path().join("u5c_transcript_en.json");
    let run1 = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            seek_script.to_str().expect("seek script"),
            "--snap",
            en_seek_snap.to_str().expect("en seek snap"),
            "--tree",
            en_seek_tree_base.to_str().expect("en seek tree"),
            "--tree-at",
            "0.08,0.18,0.24",
            "--fps",
            "120",
            "--at",
            "0.30",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            en_proj_dir.to_str().expect("en project"),
            "--deliverable",
            "deliv-timed",
            "--layout",
            "editor-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui transcript seek en");
    let run1_stderr = String::from_utf8_lossy(&run1.stderr);
    assert!(
        run1.status.success(),
        "zonda-ui transcript seek en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run1.stdout),
        run1_stderr
    );

    let t1_tab = read_verified_tree(&tmp.path().join("u5c_transcript_en.0.json"));
    let t1_seeked = read_verified_tree(&tmp.path().join("u5c_transcript_en.1.json"));
    let t1_steady = read_verified_tree(&tmp.path().join("u5c_transcript_en.2.json"));
    let t1_final = read_verified_tree(&en_seek_tree_base);

    for key in [
        "chat-tab-transcript",
        "transcript-panel",
        "transcript-state-summary",
        "transcript-word-list",
        "transcript-word-0",
        "transcript-word-1",
        "transcript-word-2",
        "transcript-word-3",
        "transcript-word-4",
        "transcript-word-5",
        "transcript-btn-extend-span",
        "transcript-mode-delete",
        "transcript-mode-keep",
        "transcript-btn-cut",
        "transcript-btn-clear-selection",
        "transcript-btn-undo",
    ] {
        assert!(
            find_element(&t1_tab, key).is_some(),
            "expected key `{key}` in Transcript tab tree"
        );
    }
    assert_eq!(element_text(&t1_tab, "video-hud-timecode"), "00:00:00.000");

    // Clicking transcript-word-2 seeks playhead/timecode directly to word 2's exact start tick
    assert_eq!(
        element_text(&t1_seeked, "video-hud-timecode"),
        format_timecode(w2_start),
        "clicking transcript-word-2 must seek video HUD timecode to exact word start tick"
    );
    assert_eq!(
        element_description(&t1_seeked, "transcript-state-summary"),
        format_transcript_tree_marker(
            "tr-en",
            6,
            Some(WordSpanSelection::single(2)),
            Some(w2_start),
            TranscriptCutMode::DeleteSpans,
        )
    );

    // Steady-state 120Hz frames after seek trigger zero extra view() rebuilds
    assert_eq!(
        tree_view_rebuilds(&t1_final),
        tree_view_rebuilds(&t1_steady),
        "steady-state 120Hz frames on Transcript tab must not trigger extra view() rebuilds"
    );
    let en_seek_img = image::open(&en_seek_snap).expect("open en seek snap");

    // --- Run 2: EN select word span [1..=2] and click Cut -> live Timeline & Transcript diff + golden ---
    // The capture at 0.34 waits for the Cut, so that the cut rows are gone by the golden at 0.48.
    let cut_script = tmp.path().join("transcript_cut_en.json");
    fs::write(
        &cut_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "chat-tab-transcript", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "transcript-word-1", "hold": 0.02},
            {"t": 0.16, "type": "tap", "key": "transcript-btn-extend-span", "hold": 0.02},
            {"t": 0.22, "type": "tap", "key": "transcript-word-2", "hold": 0.02},
            {"t": 0.30, "type": "tap", "key": "transcript-btn-cut", "hold": 0.02}
        ]"#,
    )
    .expect("write cut script");

    let en_cut_snap = tmp.path().join("u5c_transcript_after_cut_en.png");
    let en_cut_tree_base = tmp.path().join("u5c_transcript_after_cut_en.json");
    let run2 = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            cut_script.to_str().expect("cut script"),
            "--snap",
            en_cut_snap.to_str().expect("en cut snap"),
            "--tree",
            en_cut_tree_base.to_str().expect("en cut tree"),
            "--tree-at",
            "0.26,0.34",
            "--fps",
            "120",
            "--at",
            "0.48",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            en_proj_dir.to_str().expect("en project"),
            "--deliverable",
            "deliv-timed",
            "--layout",
            "editor-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui transcript cut en");
    let run2_stderr = String::from_utf8_lossy(&run2.stderr);
    assert!(
        run2.status.success(),
        "zonda-ui transcript cut en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run2.stdout),
        run2_stderr
    );

    let t2_pre_cut = read_verified_tree(&tmp.path().join("u5c_transcript_after_cut_en.0.json"));
    let t2_post_cut = read_verified_tree(&en_cut_tree_base);

    let pre_cut_marker = format_transcript_tree_marker(
        "tr-en",
        6,
        Some(WordSpanSelection::range(1, 2)),
        Some(w2_start),
        TranscriptCutMode::DeleteSpans,
    );
    assert_eq!(
        element_description(&t2_pre_cut, "transcript-state-summary"),
        pre_cut_marker
    );

    // Post-cut tree reflects 4 remaining words live via WebSocket diff
    for idx in 0..4u32 {
        assert!(
            find_element(&t2_post_cut, &transcript_word_key(idx)).is_some(),
            "expected post-cut word row {idx}"
        );
    }
    assert!(find_element(&t2_post_cut, "transcript-word-4").is_none());
    assert!(find_element(&t2_post_cut, "transcript-word-5").is_none());
    for (idx, expected_word) in ["Build", "cuts", "with", "Zonda"].into_iter().enumerate() {
        let visible = element_visible_text(&t2_post_cut, &transcript_word_key(idx as u32));
        assert!(
            visible.contains(expected_word),
            "post-cut word row {idx} must show `{expected_word}`, got `{visible}`"
        );
    }
    let post_cut_marker = element_description(&t2_post_cut, "transcript-state-summary");
    assert_ne!(post_cut_marker, pre_cut_marker);
    assert!(post_cut_marker.contains("tr-en") && post_cut_marker.contains('4'));

    // Disk state persisted the exact shortened Timeline & 4-word transcript atomically
    let (_, persisted_after_cut) = load_project_dir(&en_proj_dir).expect("reload zonda.json");
    assert_eq!(
        timeline_duration(&persisted_after_cut, "comp-reel"),
        orig_en_duration
            .checked_sub(removed_span_dur)
            .expect("post-cut timeline duration")
    );
    let persisted_tr = load_transcript_asset(&en_proj_dir, "assets/transcripts/tr-en.json")
        .expect("reload post-cut transcript");
    let persisted_words: Vec<&str> = persisted_tr.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(persisted_words, vec!["Build", "cuts", "with", "Zonda"]);

    let en_cut_img = image::open(&en_cut_snap).expect("open en cut snap");

    // --- Run 3: EN Undo from Transcript panel -> restores all 6 words & original Timeline live ---
    let undo_script = tmp.path().join("transcript_undo_en.json");
    fs::write(
        &undo_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "chat-tab-transcript", "hold": 0.02},
            {"t": 0.12, "type": "tap", "key": "transcript-btn-undo", "hold": 0.02}
        ]"#,
    )
    .expect("write undo script");

    let en_undo_tree_base = tmp.path().join("u5c_transcript_undo_en.json");
    let run3 = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            undo_script.to_str().expect("undo script"),
            "--tree",
            en_undo_tree_base.to_str().expect("en undo tree"),
            "--tree-at",
            "0.08",
            "--fps",
            "120",
            "--at",
            "0.32",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            en_proj_dir.to_str().expect("en project"),
            "--deliverable",
            "deliv-timed",
            "--layout",
            "editor-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui transcript undo en");
    let run3_stderr = String::from_utf8_lossy(&run3.stderr);
    assert!(
        run3.status.success(),
        "zonda-ui transcript undo en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run3.stdout),
        run3_stderr
    );

    let t3_before_undo = read_verified_tree(&tmp.path().join("u5c_transcript_undo_en.0.json"));
    let t3_after_undo = read_verified_tree(&en_undo_tree_base);
    assert!(find_element(&t3_before_undo, "transcript-word-4").is_none());
    for (idx, expected_word) in EN_WORDS.into_iter().enumerate() {
        let visible = element_visible_text(&t3_after_undo, &transcript_word_key(idx as u32));
        assert!(
            visible.contains(expected_word),
            "post-undo word row {idx} must restore `{expected_word}`, got `{visible}`"
        );
    }
    let (_, persisted_after_undo) = load_project_dir(&en_proj_dir).expect("reload post-undo");
    assert_eq!(
        timeline_duration(&persisted_after_undo, "comp-reel"),
        orig_en_duration
    );

    // --- Run 4: ES Transcript tab with Spanish diacritics, word click seek & golden ---
    let es_script = tmp.path().join("transcript_es.json");
    fs::write(
        &es_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "chat-tab-transcript", "hold": 0.02},
            {"t": 0.12, "type": "tap", "key": "transcript-word-3", "hold": 0.02}
        ]"#,
    )
    .expect("write es script");

    let es_snap = tmp.path().join("u5c_transcript_es.png");
    let es_tree_path = tmp.path().join("u5c_transcript_es.json");
    let run4 = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            es_script.to_str().expect("es script"),
            "--snap",
            es_snap.to_str().expect("es snap"),
            "--tree",
            es_tree_path.to_str().expect("es tree"),
            "--fps",
            "120",
            "--at",
            "0.28",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            es_proj_dir.to_str().expect("es project"),
            "--deliverable",
            "deliv-timed",
            "--layout",
            "editor-first",
            "--locale",
            "es",
        ])
        .output()
        .expect("run zonda-ui transcript es");
    let run4_stderr = String::from_utf8_lossy(&run4.stderr);
    assert!(
        run4.status.success(),
        "zonda-ui transcript es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run4.stdout),
        run4_stderr
    );

    let es_tree = read_verified_tree(&es_tree_path);
    let catalog = I18nCatalog::bundled().expect("bundled catalog");
    let expected_es_tab = catalog
        .lookup_exact_locale("es", "chat-tab-transcript")
        .expect("es tab label");
    assert!(
        element_visible_text(&es_tree, "chat-tab-transcript").contains(&expected_es_tab),
        "ES tab must render localized `{expected_es_tab}`"
    );
    for (idx, expected_word) in ES_WORDS.into_iter().enumerate() {
        let visible = element_visible_text(&es_tree, &transcript_word_key(idx as u32));
        assert!(
            visible.contains(expected_word),
            "ES word row {idx} must preserve diacritics `{expected_word}`, got `{visible}`"
        );
    }
    assert_eq!(
        element_text(&es_tree, "video-hud-timecode"),
        format_timecode(es_w3_start)
    );
    assert_eq!(
        element_description(&es_tree, "transcript-state-summary"),
        format_transcript_tree_marker(
            "tr-es",
            6,
            Some(WordSpanSelection::single(3)),
            Some(es_w3_start),
            TranscriptCutMode::DeleteSpans,
        )
    );
    let es_img = image::open(&es_snap).expect("open es snap");

    // --- Verify (or generate when ZONDA_UPDATE_GOLDENS=1) all three U5c snapshot goldens ---
    let golden_checks = [
        ("u5c_transcript_en_golden.png", &en_seek_snap, &en_seek_img),
        (
            "u5c_transcript_after_cut_en_golden.png",
            &en_cut_snap,
            &en_cut_img,
        ),
        ("u5c_transcript_es_golden.png", &es_snap, &es_img),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write U5c snapshot golden");
        }
        assert!(
            golden_path.is_file(),
            "missing snapshot golden at {}",
            golden_path.display()
        );
        let golden_img = image::open(&golden_path).expect("open golden png");
        let (psnr, max_delta) = compute_psnr_and_max_delta(actual_img, &golden_img);
        assert!(
            max_delta <= 2 || psnr >= 45.0,
            "snapshot `{golden_name}` drifted from golden: max_delta={max_delta}, psnr={psnr:.2} dB"
        );
    }

    if should_enforce_120hz_frame_budget() {
        for (label, stderr) in [
            ("EN transcript seek", &run1_stderr),
            ("EN transcript cut", &run2_stderr),
            ("EN transcript undo", &run3_stderr),
            ("ES transcript seek", &run4_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }

    shutdown_test_daemon(&runtime_dir);
}

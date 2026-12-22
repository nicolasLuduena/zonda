//! Zonda once let a clip read past the end of its source. A Project whose undo history holds such a
//! version still opens, and the history gives up the steps that lead there.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, ColorRgba, Composition, CompositionKind, INTERNALS_DIR_NAME, MediaKind,
    MediaStorage, SmartMedia, Timeline, init_project_in_dir, save_project_dir,
};
use zonda_engine::{EngineError, ProjectEngine, UNDO_HISTORY_FILE_NAME};
use zonda_proto::{Command, Transaction};
use zonda_time::{FrameRate, Rational, Ticks};

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";
const LONG: i64 = 1_000;
const CLIP: i64 = 500;
/// Long enough for the clip, so this version of Zonda accepts it. `age` makes it `TOO_SHORT`.
const SHORTER: i64 = 800;
const TOO_SHORT: i64 = 400;

fn voice(duration: i64) -> SmartMedia {
    SmartMedia {
        id: "voice".to_string(),
        kind: MediaKind::Audio,
        storage: MediaStorage::CopiedAsset,
        asset_path: "assets/voice.wav".to_string(),
        sha256: "a".repeat(64),
        size_bytes: 4_096,
        width: 0,
        height: 0,
        duration: Some(Ticks::new(duration)),
    }
}

/// A Project with a clip that reads half of `voice`, and one undoable edit.
fn seed() -> (TempDir, PathBuf, ProjectEngine) {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) =
        init_project_in_dir(&tmp.path().join("proj"), "Older", TIMESTAMP).expect("init");
    project.media.insert("voice".to_string(), voice(LONG));
    let timeline = Timeline {
        width: 128,
        height: 96,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        frame_rate: FrameRate::FPS_30,
        duration: Ticks::new(10_000),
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
        id: "aud".to_string(),
        name: "Voice".to_string(),
        media_id: "voice".to_string(),
        timeline_in: Ticks::ZERO,
        duration: Ticks::new(CLIP),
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
    let mut engine = ProjectEngine::open(&dir).expect("open");
    write_doc(&mut engine, "first");
    (tmp, dir, engine)
}

fn write_doc(engine: &mut ProjectEngine, name: &str) {
    let command = Command::UpsertCopyDoc {
        path: format!("docs/{name}.md"),
        content: name.to_string(),
    };
    let tx = Transaction::single(format!("Write {name}"), command).expect("tx");
    engine.commit(tx, TIMESTAMP).expect("write");
}

fn relink(engine: &mut ProjectEngine, duration: i64) {
    let command = Command::UpdateSmartMedia {
        media: voice(duration),
    };
    let tx = Transaction::single("Relink voice", command).expect("tx");
    engine.commit(tx, TIMESTAMP).expect("relink");
}

/// Turns the history into the one an older Zonda writes for a relink to a file that is too short.
fn age(dir: &Path) {
    let path = dir.join(INTERNALS_DIR_NAME).join(UNDO_HISTORY_FILE_NAME);
    let history = fs::read_to_string(&path).expect("history");
    let (now, before) = (
        format!("\"duration\": {SHORTER}"),
        format!("\"duration\": {TOO_SHORT}"),
    );
    assert!(history.contains(&now), "{history}");
    fs::write(&path, history.replace(&now, &before)).expect("age");
}

fn assert_unusable<T: std::fmt::Debug>(result: Result<T, EngineError>, step: &str) {
    let err = result.expect_err("leads to an invalid Project");
    assert!(
        matches!(&err, EngineError::UnusableHistoryStep { label, .. } if label.contains(step)),
        "{err:?}"
    );
    let text = err.to_string();
    for part in [step, "`aud`", "`voice`", "restore a snapshot"] {
        assert!(text.contains(part), "no {part} in: {text}");
    }
}

/// Undo has nothing left, then works again for new edits, here and after opening the Project again.
fn assert_undo_works_again(mut engine: ProjectEngine, dir: &Path) {
    assert!(!engine.can_undo());
    assert!(matches!(engine.undo(), Err(EngineError::NothingToUndo)));
    write_doc(&mut engine, "second");
    engine.undo().expect("undo the new edit");
    engine.redo().expect("redo the new edit");

    let mut engine = ProjectEngine::open(dir).expect("open again");
    assert_eq!(engine.undo_len(), 1);
    engine.undo().expect("undo after opening again");
    assert!(engine.copy_doc_content("docs/first.md").is_some());
    assert!(engine.copy_doc_content("docs/second.md").is_none());
}

#[test]
fn a_restore_from_a_too_short_relink_opens_and_does_not_block_undo() {
    let (_tmp, dir, mut engine) = seed();
    let snapshot = engine
        .create_named_snapshot("Before", TIMESTAMP)
        .expect("snapshot");
    relink(&mut engine, SHORTER);
    engine
        .restore_snapshot(&snapshot.snapshot_id)
        .expect("restore");
    age(&dir);

    let mut engine = ProjectEngine::open(&dir).expect("the Project itself is valid");
    let (project, revision) = (engine.project().clone(), engine.revision());
    assert_unusable(engine.undo(), "Restore snapshot");
    assert_eq!((engine.project(), engine.revision()), (&project, revision));
    engine
        .load_snapshot(&snapshot.snapshot_id)
        .expect("snapshots stay");
    assert_undo_works_again(engine, &dir);
}

#[test]
fn undoing_the_repair_of_a_too_short_relink_does_not_block_undo() {
    let (_tmp, dir, mut engine) = seed();
    relink(&mut engine, SHORTER);
    relink(&mut engine, LONG);
    age(&dir);

    let mut engine = ProjectEngine::open(&dir).expect("open");
    assert_unusable(engine.undo(), "Relink voice");
    assert_undo_works_again(engine, &dir);
}

#[test]
fn redoing_a_too_short_relink_keeps_undo() {
    let (_tmp, dir, mut engine) = seed();
    relink(&mut engine, SHORTER);
    engine.undo().expect("undo");
    age(&dir);

    let mut engine = ProjectEngine::open(&dir).expect("open");
    assert_unusable(engine.redo(), "Relink voice");
    assert!(matches!(engine.redo(), Err(EngineError::NothingToRedo)));
    engine.undo().expect("the step before is still there");
    assert!(engine.copy_doc_content("docs/first.md").is_none());
}

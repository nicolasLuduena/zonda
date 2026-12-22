//! An edit that fails at its last step puts back every file it has written by then.
//!
//! The last step is to remove Copy Docs. A read-only folder makes it fail, so these tests do
//! nothing for a user who can write there all the same, as root can.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, TRANSCRIPT_SCHEMA_VERSION, Timeline,
    TranscriptDocument, TranscriptWord, init_project_in_dir, save_project_dir,
    save_transcript_asset,
};
use zonda_engine::{EngineError, ProjectEngine};
use zonda_proto::{Command, Transaction, TranscriptCutMode, TranscriptCutSpan};
use zonda_time::{FrameRate, Ticks};

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";
const LOCKED_DIR: &str = "docs/locked";
const LOCKED_DOC: &str = "docs/locked/gone.md";
const OPEN_DOC: &str = "docs/open.md";

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("millis")
}

/// A Project with one transcript and an empty timed Composition.
fn new_project() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) =
        init_project_in_dir(&tmp.path().join("proj"), "Late", TIMESTAMP).expect("init");
    let words = ["one", "two", "three"].into_iter().zip(0_u32..);
    let transcript = TranscriptDocument {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        id: "tr".to_string(),
        source_media_id: None,
        language: "en".to_string(),
        words: words
            .map(|(text, index)| TranscriptWord {
                index,
                text: text.to_string(),
                start: ms(i64::from(index) * 100),
                end: ms(i64::from(index) * 100 + 100),
                confidence_bps: None,
            })
            .collect(),
    };
    let asset = save_transcript_asset(&dir, &transcript, None).expect("save transcript");
    project.transcripts.insert(transcript.id, asset);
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
                    duration: ms(300),
                    tracks: Vec::new(),
                },
            },
        },
    );
    save_project_dir(&dir, &project).expect("save project");
    (tmp, dir)
}

fn write_doc(path: &str, content: &str) -> Command {
    Command::UpsertCopyDoc {
        path: path.to_string(),
        content: content.to_string(),
    }
}

/// Changes the transcript and one Copy Doc, and does `locked` to the doc in the read-only folder.
fn edit(locked: Command) -> Transaction {
    let cut = Command::TranscriptCut {
        composition_id: "comp".to_string(),
        transcript_id: "tr".to_string(),
        mode: TranscriptCutMode::DeleteSpans,
        spans: vec![TranscriptCutSpan::Words {
            start_index: 1,
            end_index: 1,
        }],
        timeline_offset: None,
    };
    Transaction::new("Edit", vec![cut, write_doc(OPEN_DOC, "after"), locked]).expect("tx")
}

fn remove_locked_doc() -> Command {
    Command::DeleteCopyDoc {
        path: LOCKED_DOC.to_string(),
    }
}

/// Every file of the Project but the snapshot database, which a restore opens for reading.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(next) = dirs.pop() {
        for entry in fs::read_dir(next).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else if !path.to_string_lossy().contains("history.db") {
                files.insert(path.clone(), fs::read(path).expect("read"));
            }
        }
    }
    files
}

fn assert_puts_everything_back(
    dir: &Path,
    engine: &mut ProjectEngine,
    operation: impl Fn(&mut ProjectEngine) -> Result<(), EngineError>,
) {
    let locked = dir.join(LOCKED_DIR);
    let set_mode = |mode| fs::set_permissions(&locked, fs::Permissions::from_mode(mode));
    set_mode(0o555).expect("make read-only");
    if fs::write(locked.join("probe"), b"").is_ok() {
        return;
    }
    let before = files(dir);
    let revision = engine.revision();
    let steps = (engine.undo_len(), engine.redo_len());

    let result = operation(engine);
    let after = files(dir);
    set_mode(0o755).expect("make writable");
    assert!(result.is_err(), "the Copy Doc cannot be removed");
    assert!(after == before, "a file was not put back");
    assert_eq!(engine.revision(), revision);
    assert_eq!((engine.undo_len(), engine.redo_len()), steps);

    operation(engine).expect("the cause is gone");
    assert!(!dir.join(LOCKED_DOC).exists());
    let reopened = ProjectEngine::open(dir).expect("open");
    assert_eq!(reopened.project(), engine.project());
    assert_eq!(reopened.transcript_docs(), engine.transcript_docs());
    assert_eq!(reopened.copy_docs(), engine.copy_docs());
}

#[test]
fn a_failed_commit_puts_everything_back() {
    let (_tmp, dir) = new_project();
    let mut engine = ProjectEngine::open(&dir).expect("open");
    let docs = vec![write_doc(LOCKED_DOC, "here"), write_doc(OPEN_DOC, "before")];
    engine
        .commit(Transaction::new("Docs", docs).expect("tx"), TIMESTAMP)
        .expect("commit");
    assert_puts_everything_back(&dir, &mut engine, |engine| {
        engine
            .commit(edit(remove_locked_doc()), TIMESTAMP)
            .map(drop)
    });
}

#[test]
fn a_failed_undo_puts_everything_back() {
    let (_tmp, dir) = new_project();
    let mut engine = ProjectEngine::open(&dir).expect("open");
    engine
        .commit(edit(write_doc(LOCKED_DOC, "here")), TIMESTAMP)
        .expect("commit");
    assert_puts_everything_back(&dir, &mut engine, |engine| engine.undo().map(drop));
}

#[test]
fn a_failed_redo_puts_everything_back() {
    let (_tmp, dir) = new_project();
    let mut engine = ProjectEngine::open(&dir).expect("open");
    engine
        .commit(
            Transaction::single("Doc", write_doc(LOCKED_DOC, "here")).expect("tx"),
            TIMESTAMP,
        )
        .expect("commit");
    engine
        .commit(edit(remove_locked_doc()), TIMESTAMP)
        .expect("commit");
    engine.undo().expect("undo");
    assert_puts_everything_back(&dir, &mut engine, |engine| engine.redo().map(drop));
}

#[test]
fn a_failed_restore_puts_everything_back() {
    let (_tmp, dir) = new_project();
    let mut engine = ProjectEngine::open(&dir).expect("open");
    let snapshot = engine
        .create_named_snapshot("Before", TIMESTAMP)
        .expect("snapshot");
    engine
        .commit(edit(write_doc(LOCKED_DOC, "here")), TIMESTAMP)
        .expect("commit");
    assert_puts_everything_back(&dir, &mut engine, |engine| {
        engine.restore_snapshot(&snapshot.snapshot_id).map(drop)
    });
}

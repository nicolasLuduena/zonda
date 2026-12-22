//! Ticket #182: when a commit, undo, redo or snapshot restore fails after it wrote transcript
//! files, `assets/transcripts/` is as it was: files the operation created are gone, and files that
//! existed before have their prior bytes.
//!
//! The failures are injected with things in the way of a write, not with permissions, so they
//! happen for root too. The two that need a read-only folder say so.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, INTERNALS_DIR_NAME, PROJECT_FILE_NAME, Project,
    TRANSCRIPT_SCHEMA_VERSION, Timeline, Track, TrackKind, TranscriptDocument, TranscriptWord,
    Transform2D, init_project_in_dir, save_project_dir, save_transcript_asset, write_atomic,
};
use zonda_engine::{ProjectEngine, UNDO_HISTORY_FILE_NAME};
use zonda_proto::{Command, Transaction, TranscriptCutMode, TranscriptCutSpan};
use zonda_time::{FrameRate, Rational, Ticks};

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("millis")
}

fn transcript(id: &str) -> TranscriptDocument {
    TranscriptDocument {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        id: id.to_string(),
        source_media_id: None,
        language: "en".to_string(),
        words: ["one", "two", "three", "four"]
            .into_iter()
            .zip(0_i64..)
            .map(|(text, index)| TranscriptWord {
                index: u32::try_from(index).expect("index"),
                text: text.to_string(),
                start: ms(index * 100),
                end: ms((index + 1) * 100),
                confidence_bps: None,
            })
            .collect(),
    }
}

struct Fixture {
    _tmp: TempDir,
    dir: PathBuf,
}

impl Fixture {
    /// A Project with one timed Composition that has a caption for each word of `tr-cut`, and a
    /// second transcript, `tr-other`, stored as `other_file_name`.
    fn new(other_file_name: &str) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let (dir, mut project) =
            init_project_in_dir(&tmp.path().join("proj"), "Rollback", TIMESTAMP).expect("init");

        let cut = transcript("tr-cut");
        let clips = cut
            .words
            .iter()
            .map(|word| Clip {
                id: format!("cap-{}", word.index),
                name: word.text.clone(),
                media_id: cut.id.clone(),
                timeline_in: word.start,
                duration: ms(100),
                source_in: word.start,
                playback_rate: Rational::ONE,
                opacity: 1.0,
                transform: Transform2D::identity(),
            })
            .collect();
        let cut_asset = save_transcript_asset(&dir, &cut, None).expect("save tr-cut");
        project.transcripts.insert(cut.id, cut_asset);

        // Saved under a short name first: the long names used here do not fit an atomic write.
        let other = transcript("tr-other");
        let mut other_asset = save_transcript_asset(&dir, &other, None).expect("save tr-other");
        let saved = dir.join(&other_asset.asset_path);
        other_asset.asset_path = format!("assets/transcripts/{other_file_name}");
        fs::rename(saved, dir.join(&other_asset.asset_path)).expect("name tr-other");
        project.transcripts.insert(other.id, other_asset);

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
                        duration: ms(400),
                        tracks: vec![Track {
                            id: "track-captions".to_string(),
                            name: "Captions".to_string(),
                            kind: TrackKind::Caption,
                            visible: true,
                            clips,
                        }],
                    },
                },
            },
        );
        save_project_dir(&dir, &project).expect("save project");
        Self { _tmp: tmp, dir }
    }

    fn open(&self) -> ProjectEngine {
        let engine = ProjectEngine::open(&self.dir).expect("open engine");
        assert_eq!(engine.transcript_docs().len(), 2, "both transcripts load");
        engine
    }

    fn cut_path(&self) -> PathBuf {
        self.dir.join("assets/transcripts/tr-cut.json")
    }

    fn history_path(&self) -> PathBuf {
        self.dir
            .join(INTERNALS_DIR_NAME)
            .join(UNDO_HISTORY_FILE_NAME)
    }

    /// Every file in `assets/transcripts/`, hidden and temporary ones included.
    fn transcript_files(&self) -> BTreeMap<String, String> {
        fs::read_dir(self.dir.join("assets/transcripts"))
            .expect("read assets/transcripts")
            .map(|entry| {
                let entry = entry.expect("entry");
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read_to_string(entry.path()).expect("read transcript file"),
                )
            })
            .collect()
    }
}

/// What a failed operation must not change.
#[derive(Debug, PartialEq)]
struct State {
    transcripts: BTreeMap<String, String>,
    history: Option<String>,
    project: Project,
    revision: u64,
    undo_len: usize,
    redo_len: usize,
}

fn state(fixture: &Fixture, engine: &ProjectEngine) -> State {
    State {
        transcripts: fixture.transcript_files(),
        history: fs::read_to_string(fixture.history_path()).ok(),
        project: engine.project().clone(),
        revision: engine.revision(),
        undo_len: engine.undo_len(),
        redo_len: engine.redo_len(),
    }
}

/// Puts a folder that is not empty where `zonda.json` belongs, so replacing the file fails.
struct BlockedProjectFile {
    path: PathBuf,
    backup: PathBuf,
}

impl BlockedProjectFile {
    fn new(fixture: &Fixture) -> Self {
        let path = fixture.dir.join(PROJECT_FILE_NAME);
        let backup = fixture.dir.join("zonda.json.kept");
        fs::rename(&path, &backup).expect("keep zonda.json");
        fs::create_dir(&path).expect("block zonda.json");
        fs::write(path.join("in-the-way"), b"x").expect("fill the folder");
        Self { path, backup }
    }

    fn unblock(self) {
        assert!(
            self.path.join("in-the-way").is_file(),
            "the operation must not remove what blocks it"
        );
        fs::remove_dir_all(&self.path).expect("remove the folder");
        fs::rename(&self.backup, &self.path).expect("put zonda.json back");
    }
}

fn cut_second_word() -> Transaction {
    Transaction::single(
        "Cut `two`",
        Command::TranscriptCut {
            composition_id: "comp".to_string(),
            transcript_id: "tr-cut".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 1,
                end_index: 1,
            }],
            timeline_offset: None,
        },
    )
    .expect("tx")
}

fn rename_project() -> Transaction {
    Transaction::single(
        "Rename",
        Command::SetProjectTitle {
            title: "Renamed".to_string(),
        },
    )
    .expect("tx")
}

/// Runs `operation` with `zonda.json` blocked and expects it to fail without a trace, then
/// unblocks it and expects the same operation to succeed and keep the file it writes.
fn assert_rolls_back_then_succeeds(
    fixture: &Fixture,
    engine: &mut ProjectEngine,
    label: &str,
    operation: impl Fn(&mut ProjectEngine) -> Result<(), zonda_engine::EngineError>,
) {
    fs::remove_file(fixture.cut_path()).expect("remove tr-cut.json");
    let before = state(fixture, engine);

    let blocked = BlockedProjectFile::new(fixture);
    assert!(
        operation(engine).is_err(),
        "{label}: zonda.json cannot be saved"
    );
    assert_eq!(state(fixture, engine), before, "{label}");
    blocked.unblock();

    operation(engine).unwrap_or_else(|err| panic!("{label} after the cause is gone: {err}"));
    assert!(
        fixture.cut_path().is_file(),
        "{label}: the written transcript stays"
    );
    let reopened = fixture.open();
    assert_eq!(reopened.project(), engine.project(), "{label}");
    assert_eq!(
        reopened.transcript_docs(),
        engine.transcript_docs(),
        "{label}"
    );
}

#[test]
fn a_failed_commit_removes_the_transcript_file_it_created() {
    let fixture = Fixture::new("tr-other.json");
    let mut engine = fixture.open();
    assert_rolls_back_then_succeeds(&fixture, &mut engine, "commit", |engine| {
        engine.commit(cut_second_word(), TIMESTAMP).map(drop)
    });
}

#[test]
fn a_failed_undo_removes_the_transcript_file_it_created() {
    let fixture = Fixture::new("tr-other.json");
    let mut engine = fixture.open();
    engine.commit(cut_second_word(), TIMESTAMP).expect("cut");
    assert_rolls_back_then_succeeds(&fixture, &mut engine, "undo", |engine| {
        engine.undo().map(drop)
    });
}

#[test]
fn a_failed_redo_removes_the_transcript_file_it_created() {
    let fixture = Fixture::new("tr-other.json");
    let mut engine = fixture.open();
    engine.commit(cut_second_word(), TIMESTAMP).expect("cut");
    engine.undo().expect("undo");
    assert_rolls_back_then_succeeds(&fixture, &mut engine, "redo", |engine| {
        engine.redo().map(drop)
    });
}

#[test]
fn a_failed_restore_removes_the_transcript_file_it_created() {
    let fixture = Fixture::new("tr-other.json");
    let mut engine = fixture.open();
    let snapshot = engine
        .create_named_snapshot("Before", TIMESTAMP)
        .expect("snapshot");
    engine.commit(cut_second_word(), TIMESTAMP).expect("cut");
    assert_rolls_back_then_succeeds(&fixture, &mut engine, "restore", |engine| {
        engine.restore_snapshot(&snapshot.snapshot_id).map(drop)
    });
}

#[test]
fn a_failed_restore_puts_back_changed_files_and_removes_only_new_ones() {
    let fixture = Fixture::new("tr-other.json");
    let mut engine = fixture.open();
    let original = fixture.transcript_files();
    let snapshot = engine
        .create_named_snapshot("Before", TIMESTAMP)
        .expect("snapshot");
    engine.commit(rename_project(), TIMESTAMP).expect("rename");

    // `tr-cut` is gone, `tr-other` is damaged, and a file the Project does not know lies beside them.
    let transcripts_dir = fixture.dir.join("assets/transcripts");
    fs::remove_file(fixture.cut_path()).expect("remove tr-cut.json");
    fs::write(transcripts_dir.join("tr-other.json"), b"damaged {").expect("damage");
    fs::write(transcripts_dir.join("notes.json"), b"mine").expect("write unrelated file");
    let before = state(&fixture, &engine);

    let blocked = BlockedProjectFile::new(&fixture);
    assert!(engine.restore_snapshot(&snapshot.snapshot_id).is_err());
    assert_eq!(state(&fixture, &engine), before);
    blocked.unblock();

    engine
        .restore_snapshot(&snapshot.snapshot_id)
        .expect("restore");
    let mut expected = original;
    expected.insert("notes.json".to_string(), "mine".to_string());
    assert_eq!(fixture.transcript_files(), expected);
}

#[test]
fn a_failure_between_two_transcript_files_removes_the_first_one() {
    // The final name fits a file name, but the longer temporary name of an atomic write does not.
    let long_name = format!("{}.json", "n".repeat(249));
    let fixture = Fixture::new(&long_name);
    let mut engine = fixture.open();
    let snapshot = engine
        .create_named_snapshot("Before", TIMESTAMP)
        .expect("snapshot");
    engine.commit(rename_project(), TIMESTAMP).expect("rename");
    let project_file = fixture.dir.join(PROJECT_FILE_NAME);
    let project_bytes = fs::read(&project_file).expect("zonda.json");

    for path in [
        fixture.cut_path(),
        fixture.dir.join("assets/transcripts").join(&long_name),
    ] {
        fs::remove_file(path).expect("remove transcript file");
    }
    let before = state(&fixture, &engine);
    assert!(before.transcripts.is_empty());
    assert!(
        write_atomic(&fixture.dir.join("assets/transcripts"), &long_name, b"{}").is_err(),
        "the long name must not be writable, or this test proves nothing"
    );

    assert!(engine.restore_snapshot(&snapshot.snapshot_id).is_err());
    assert_eq!(state(&fixture, &engine), before);
    assert_eq!(fs::read(&project_file).expect("zonda.json"), project_bytes);
}

#[test]
fn a_transcript_file_that_was_there_before_a_failed_registration_stays() {
    let fixture = Fixture::new("tr-other.json");
    let mut engine = fixture.open();
    let asset =
        save_transcript_asset(&fixture.dir, &transcript("tr-new"), None).expect("save tr-new");
    let before = state(&fixture, &engine);
    assert!(before.transcripts.contains_key("tr-new.json"));

    let blocked = BlockedProjectFile::new(&fixture);
    let register = Transaction::single(
        "Register",
        Command::RegisterTranscript { transcript: asset },
    )
    .expect("tx");
    assert!(engine.commit(register.clone(), TIMESTAMP).is_err());
    assert_eq!(state(&fixture, &engine), before);
    blocked.unblock();

    engine.commit(register, TIMESTAMP).expect("register");
    assert_eq!(fixture.transcript_files(), before.transcripts);
}

/// Makes a folder read-only until dropped.
#[cfg(unix)]
struct ReadOnlyDir(PathBuf);

#[cfg(unix)]
impl ReadOnlyDir {
    /// `None` when this user may write to a read-only folder all the same, as root does.
    fn new(dir: &Path) -> Option<Self> {
        set_mode(dir, 0o555);
        let guard = Self(dir.to_path_buf());
        let probe = dir.join(".probe");
        if fs::write(&probe, b"x").is_ok() {
            fs::remove_file(&probe).expect("remove probe");
            eprintln!("skipped: this user can write to a read-only folder");
            return None;
        }
        Some(guard)
    }
}

#[cfg(unix)]
impl Drop for ReadOnlyDir {
    fn drop(&mut self) {
        set_mode(&self.0, 0o755);
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set permissions");
}

#[cfg(unix)]
#[test]
fn a_commit_that_cannot_save_the_undo_history_removes_the_transcript_file_it_created() {
    let fixture = Fixture::new("tr-other.json");
    let mut engine = fixture.open();
    engine.commit(rename_project(), TIMESTAMP).expect("rename");
    let project_file = fixture.dir.join(PROJECT_FILE_NAME);
    let project_bytes = fs::read(&project_file).expect("zonda.json");
    fs::remove_file(fixture.cut_path()).expect("remove tr-cut.json");
    let before = state(&fixture, &engine);

    let Some(read_only) = ReadOnlyDir::new(&fixture.dir.join(INTERNALS_DIR_NAME)) else {
        return;
    };
    assert!(engine.commit(cut_second_word(), TIMESTAMP).is_err());
    drop(read_only);
    assert_eq!(state(&fixture, &engine), before);
    assert_eq!(fs::read(&project_file).expect("zonda.json"), project_bytes);

    engine.commit(cut_second_word(), TIMESTAMP).expect("commit");
    assert!(fixture.cut_path().is_file());
}

#[cfg(unix)]
#[test]
fn a_restore_that_cannot_remove_a_copy_doc_removes_the_transcript_file_it_created() {
    let fixture = Fixture::new("tr-other.json");
    let mut engine = fixture.open();
    let snapshot = engine
        .create_named_snapshot("Before", TIMESTAMP)
        .expect("snapshot");
    let add_doc = Transaction::single(
        "Write a Copy Doc",
        Command::UpsertCopyDoc {
            path: "docs/new.md".to_string(),
            content: "# New\n".to_string(),
        },
    )
    .expect("tx");
    engine.commit(add_doc, TIMESTAMP).expect("Copy Doc");
    let project_file = fixture.dir.join(PROJECT_FILE_NAME);
    let project_bytes = fs::read(&project_file).expect("zonda.json");
    fs::remove_file(fixture.cut_path()).expect("remove tr-cut.json");
    let before = state(&fixture, &engine);

    // Removing the Copy Doc is the last step of the restore, after every other file is written.
    let Some(read_only) = ReadOnlyDir::new(&fixture.dir.join("docs")) else {
        return;
    };
    assert!(engine.restore_snapshot(&snapshot.snapshot_id).is_err());
    drop(read_only);
    assert_eq!(state(&fixture, &engine), before);
    assert_eq!(fs::read(&project_file).expect("zonda.json"), project_bytes);
    assert_eq!(
        fs::read_to_string(fixture.dir.join("docs/new.md")).expect("Copy Doc"),
        "# New\n"
    );

    engine
        .restore_snapshot(&snapshot.snapshot_id)
        .expect("restore");
    assert!(fixture.cut_path().is_file());
    assert!(!fixture.dir.join("docs/new.md").exists());
}

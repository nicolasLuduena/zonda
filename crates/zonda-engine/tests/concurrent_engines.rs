//! Several engines on one Project never lose each other's edits.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;

use tempfile::TempDir;
use zonda_doc::{
    DocError, INTERNALS_DIR_NAME, PROJECT_FILE_NAME, Project, init_project_in_dir,
    load_project_dir, read_copy_doc, save_project_dir,
};
use zonda_engine::{EngineError, PROJECT_LOCK_FILE_NAME, ProjectEngine, UNDO_HISTORY_FILE_NAME};
use zonda_proto::{Command, Transaction};

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";

fn new_project() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, _) =
        init_project_in_dir(&tmp.path().join("proj"), "Shared", TIMESTAMP).expect("init");
    (tmp, dir)
}

fn write_doc(name: &str) -> Transaction {
    Transaction::single(
        format!("Write {name}"),
        Command::UpsertCopyDoc {
            path: format!("docs/{name}.md"),
            content: name.to_string(),
        },
    )
    .expect("tx")
}

/// Tries again for as long as a slow computer needs: how long an engine waits for a lock is not what
/// these tests are about.
fn patiently<T>(mut attempt: impl FnMut() -> Result<T, EngineError>) -> T {
    loop {
        match attempt() {
            Err(EngineError::ProjectBusy) => {}
            other => return other.expect("only waiting can fail"),
        }
    }
}

fn files(dir: &Path) -> [Option<Vec<u8>>; 2] {
    [
        dir.join(PROJECT_FILE_NAME),
        dir.join(INTERNALS_DIR_NAME).join(UNDO_HISTORY_FILE_NAME),
    ]
    .map(|path| fs::read(path).ok())
}

fn assert_refused<T: std::fmt::Debug>(result: Result<T, EngineError>) {
    assert!(
        matches!(result, Err(EngineError::ProjectChangedOnDisk)),
        "{result:?}"
    );
}

#[test]
fn an_engine_that_is_behind_edits_nothing() {
    let (_tmp, dir) = new_project();
    let mut behind = ProjectEngine::open(&dir).expect("open");
    behind.commit(write_doc("one"), TIMESTAMP).expect("commit");
    behind.commit(write_doc("two"), TIMESTAMP).expect("commit");
    behind.undo().expect("undo");
    let snapshot = behind
        .create_named_snapshot("Before", TIMESTAMP)
        .expect("snapshot");
    behind
        .commit(write_doc("three"), TIMESTAMP)
        .expect("commit");
    behind.undo().expect("undo");
    assert!(behind.can_undo() && behind.can_redo());

    let mut ahead = ProjectEngine::open(&dir).expect("open again");
    ahead.commit(write_doc("other"), TIMESTAMP).expect("commit");
    assert!(ahead.is_current().expect("read"));
    assert!(!behind.is_current().expect("read"));
    let saved = files(&dir);
    let revision = behind.revision();

    assert_refused(behind.commit(write_doc("late"), TIMESTAMP));
    assert_refused(behind.commit_with_pre_snapshot(write_doc("late"), TIMESTAMP, Some("Pre")));
    assert_refused(behind.undo());
    assert_refused(behind.redo());
    assert_refused(behind.restore_snapshot(&snapshot.snapshot_id));

    assert_eq!(files(&dir), saved);
    assert!(!dir.join("docs/late.md").exists());
    assert_eq!(behind.revision(), revision);
    assert_eq!(behind.list_snapshots().expect("list").len(), 1);
}

#[test]
fn an_edit_by_another_program_is_not_overwritten() {
    let (_tmp, dir) = new_project();
    let mut engine = ProjectEngine::open(&dir).expect("open");
    let (_, mut project) = load_project_dir(&dir).expect("load");
    project.title = "Renamed in an editor".to_string();
    save_project_dir(&dir, &project).expect("save");

    assert_refused(engine.commit(write_doc("late"), TIMESTAMP));
    let on_disk = load_project_dir(&dir).expect("load").1;
    assert_eq!(on_disk.title, "Renamed in an editor");

    let lock = engine.lock_for_edit().expect("lock");
    engine.commit(write_doc("now"), TIMESTAMP).expect("commit");
    drop(lock);
    assert_eq!(engine.project().title, "Renamed in an editor");
}

#[test]
fn a_lock_covers_several_edits_and_makes_others_wait() {
    let (_tmp, dir) = new_project();
    let mut engine = ProjectEngine::open(&dir).expect("open");
    let lock = engine.lock_for_edit().expect("lock");
    let again = engine.lock_for_edit().expect("the same lock");
    engine.commit(write_doc("one"), TIMESTAMP).expect("commit");

    let other = {
        let dir = dir.clone();
        thread::spawn(move || {
            let mut engine = patiently(|| ProjectEngine::open(&dir));
            patiently(|| engine.commit(write_doc("three"), TIMESTAMP));
            engine.revision()
        })
    };
    engine.commit(write_doc("two"), TIMESTAMP).expect("commit");
    drop(again);
    drop(lock);

    assert_eq!(other.join().expect("other engine"), 3);
    for name in ["one", "two", "three"] {
        assert_eq!(
            read_copy_doc(&dir, &format!("docs/{name}.md")).expect("doc"),
            name
        );
    }
    // The lock is free again.
    let mut engine = ProjectEngine::open(&dir).expect("open");
    engine.commit(write_doc("four"), TIMESTAMP).expect("commit");
}

#[test]
fn edits_from_many_threads_all_land() {
    const EDITS: usize = 16;
    let (_tmp, dir) = new_project();
    let threads: Vec<_> = (0..EDITS)
        .map(|index| {
            let dir = dir.clone();
            thread::spawn(move || {
                let mut engine = patiently(|| ProjectEngine::open(&dir));
                let _lock = patiently(|| engine.lock_for_edit());
                engine
                    .commit(write_doc(&format!("doc-{index}")), TIMESTAMP)
                    .expect("commit");
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("edit");
    }
    let mut engine = ProjectEngine::open(&dir).expect("open");
    assert_eq!(engine.revision(), EDITS as u64);
    assert_eq!(engine.copy_docs().len(), EDITS);
    for _ in 0..EDITS {
        engine.undo().expect("undo");
    }
    assert!(engine.copy_docs().is_empty());
}

#[test]
fn opening_a_project_writes_nothing_and_takes_a_fresh_clone() {
    let (_tmp, dir) = new_project();
    let internals = dir.join(INTERNALS_DIR_NAME);
    ProjectEngine::open(&dir).expect("open");
    assert_eq!(fs::read_dir(&internals).expect("read dir").count(), 0);

    fs::remove_dir(&internals).expect("remove .zonda");
    let mut engine = ProjectEngine::open(&dir).expect("open a clone");
    engine.commit(write_doc("one"), TIMESTAMP).expect("commit");

    let empty = dir.join("no-project");
    fs::create_dir(&empty).expect("mkdir");
    let err = ProjectEngine::open(&empty).expect_err("no Project here");
    assert!(
        matches!(err, EngineError::Doc(DocError::MissingProjectFile { .. })),
        "{err:?}"
    );
    assert_eq!(fs::read_dir(&empty).expect("read dir").count(), 0);
}

#[cfg(unix)]
#[test]
fn a_lock_file_that_is_not_writable_still_locks() {
    use std::os::unix::fs::PermissionsExt;

    let (_tmp, dir) = new_project();
    let lock_file = dir.join(INTERNALS_DIR_NAME).join(PROJECT_LOCK_FILE_NAME);
    fs::write(&lock_file, b"").expect("lock file");
    fs::set_permissions(&lock_file, fs::Permissions::from_mode(0o444)).expect("chmod");

    let mut engine = ProjectEngine::open(&dir).expect("open");
    let lock = engine.lock_for_edit().expect("lock");
    engine.commit(write_doc("one"), TIMESTAMP).expect("commit");
    let other = fs::File::open(&lock_file).expect("open the lock file");
    assert!(
        matches!(other.try_lock(), Err(fs::TryLockError::WouldBlock)),
        "locked by the engine"
    );
    drop(lock);
    other.try_lock().expect("free again");
}

#[cfg(unix)]
#[test]
fn a_lock_file_outside_the_project_is_refused() {
    let (tmp, dir) = new_project();
    let outside = tmp.path().join("outside");
    fs::write(&outside, b"mine").expect("write");
    let mut engine = ProjectEngine::open(&dir).expect("open");
    std::os::unix::fs::symlink(
        &outside,
        dir.join(INTERNALS_DIR_NAME).join(PROJECT_LOCK_FILE_NAME),
    )
    .expect("symlink");

    let before: Project = load_project_dir(&dir).expect("load").1;
    assert!(engine.commit(write_doc("one"), TIMESTAMP).is_err());
    assert!(ProjectEngine::open(&dir).is_err());
    assert_eq!(load_project_dir(&dir).expect("load").1, before);
    assert_eq!(fs::read(&outside).expect("read"), b"mine");
}

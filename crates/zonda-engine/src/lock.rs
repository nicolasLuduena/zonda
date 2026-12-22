//! Keeps several processes that edit one Project from losing each other's edits.
//!
//! `<project>/.zonda/project.lock` is locked exclusively while an edit is written and shared while
//! a Project is read. A [`DiskState`] tells whether the files an engine read are still the ones on
//! disk.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use zonda_doc::{
    DocError, PROJECT_FILE_NAME, ParseLimits, read_bounded_file, sha256_bytes,
    verify_existing_child_within_root,
};

use crate::error::EngineError;
use crate::history::{UNDO_HISTORY_FILE_NAME, verified_internals_dir};

/// Lock file inside the gitignored `<project>/.zonda/`. It holds no data and is never removed.
pub const PROJECT_LOCK_FILE_NAME: &str = "project.lock";

/// How long to wait for the edits of other processes. Each takes milliseconds, so one that takes
/// longer hangs, and the daemon must not hang with it.
const MAX_WAIT: Duration = Duration::from_secs(10);
const RETRY_EVERY: Duration = Duration::from_millis(5);

/// Exclusive hold on a Project folder. No other engine, in this process or another, writes the
/// Project until it is dropped. The operating system also releases it when the process ends.
#[derive(Debug)]
pub struct ProjectLock {
    _file: File,
}

impl ProjectLock {
    /// Waits until no other process reads or writes the Project.
    pub(crate) fn exclusive(canonical_dir: &Path) -> Result<Self, EngineError> {
        // For writing where possible, because NFS needs that for an exclusive lock.
        let mut writable = OpenOptions::new();
        writable.create(true).truncate(false).read(true).write(true);
        let file = match open_lock_file(canonical_dir, &writable) {
            Err(EngineError::Doc(DocError::Io { source, .. }))
                if source.kind() == ErrorKind::PermissionDenied =>
            {
                open_lock_file(canonical_dir, OpenOptions::new().read(true))?
            }
            other => other?,
        };
        wait_for(MAX_WAIT, || file.try_lock())?;
        Ok(Self { _file: file })
    }

    /// Waits until no other process writes the Project. `None` when nothing has ever written it
    /// through an engine, so that reading a Project does not create files.
    pub(crate) fn shared(canonical_dir: &Path) -> Result<Option<Self>, EngineError> {
        let mut options = OpenOptions::new();
        options.read(true);
        let file = match open_lock_file(canonical_dir, &options) {
            Ok(file) => file,
            Err(EngineError::Doc(DocError::Io { source, .. }))
                if source.kind() == ErrorKind::NotFound =>
            {
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
        wait_for(MAX_WAIT, || file.try_lock_shared())?;
        Ok(Some(Self { _file: file }))
    }

    pub(crate) fn exists(canonical_dir: &Path) -> Result<bool, EngineError> {
        let internals = verified_internals_dir(canonical_dir)?;
        Ok(verify_existing_child_within_root(&internals, PROJECT_LOCK_FILE_NAME)?.is_some())
    }
}

fn open_lock_file(canonical_dir: &Path, options: &OpenOptions) -> Result<File, EngineError> {
    let internals = verified_internals_dir(canonical_dir)?;
    if let Some(existing) = verify_existing_child_within_root(&internals, PROJECT_LOCK_FILE_NAME)?
        && !existing.is_file()
    {
        return Err(EngineError::Doc(DocError::Io {
            path: existing,
            source: std::io::Error::new(ErrorKind::InvalidInput, "not a regular file"),
        }));
    }
    options
        .open(internals.join(PROJECT_LOCK_FILE_NAME))
        .map_err(|source| lock_error(canonical_dir, source))
}

fn lock_error(canonical_dir: &Path, source: std::io::Error) -> EngineError {
    EngineError::Doc(DocError::Io {
        path: canonical_dir
            .join(zonda_doc::INTERNALS_DIR_NAME)
            .join(PROJECT_LOCK_FILE_NAME),
        source,
    })
}

fn wait_for(
    max_wait: Duration,
    try_lock: impl Fn() -> Result<(), TryLockError>,
) -> Result<(), EngineError> {
    let started = Instant::now();
    loop {
        match try_lock() {
            Err(TryLockError::WouldBlock) => {
                if started.elapsed() >= max_wait {
                    return Err(EngineError::ProjectBusy);
                }
                thread::sleep(RETRY_EVERY);
            }
            Err(TryLockError::Error(err)) if err.kind() == ErrorKind::Interrupted => {}
            // Some network and removable drives have no locks, and say so with different errors. A
            // changed `DiskState` still stops an edit there.
            Ok(()) | Err(TryLockError::Error(_)) => return Ok(()),
        }
    }
}

/// The bytes of `zonda.json` and `.zonda/undo_history.json`, kept to put back when an edit fails.
pub(crate) struct ProjectFiles {
    pub(crate) project: Vec<u8>,
    pub(crate) history: Option<Vec<u8>>,
}

impl ProjectFiles {
    pub(crate) fn read(canonical_dir: &Path, limits: ParseLimits) -> Result<Self, EngineError> {
        let project_file = verify_existing_child_within_root(canonical_dir, PROJECT_FILE_NAME)?
            .filter(|path| path.is_file())
            .ok_or_else(|| DocError::MissingProjectFile {
                path: canonical_dir.join(PROJECT_FILE_NAME),
            })?;
        let internals = verified_internals_dir(canonical_dir)?;
        let history = match verify_existing_child_within_root(&internals, UNDO_HISTORY_FILE_NAME)? {
            Some(path) if path.is_file() => Some(read_bounded_file(&path, limits)?),
            Some(_) => {
                return Err(EngineError::CorruptHistory {
                    reason: "undo_history.json is not a regular file",
                });
            }
            None => None,
        };
        Ok(Self {
            project: read_bounded_file(&project_file, limits)?,
            history,
        })
    }

    pub(crate) fn state(&self) -> DiskState {
        DiskState::of(&self.project, self.history.as_deref())
    }
}

/// Checksums of the files every edit writes. Equal states mean that nobody edited the Project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiskState {
    project_sha256: String,
    history_sha256: Option<String>,
}

impl DiskState {
    pub(crate) fn of(project: &[u8], history: Option<&[u8]>) -> Self {
        Self {
            project_sha256: sha256_bytes(project),
            history_sha256: history.map(sha256_bytes),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::Error;

    use super::*;

    #[test]
    fn waiting_for_a_lock_ends() {
        let result = wait_for(Duration::ZERO, || Err(TryLockError::WouldBlock));
        assert!(
            matches!(result, Err(EngineError::ProjectBusy)),
            "{result:?}"
        );

        let tries = Cell::new(0);
        wait_for(MAX_WAIT, || {
            tries.set(tries.get() + 1);
            match tries.get() {
                1 => Err(TryLockError::WouldBlock),
                2 => Err(TryLockError::Error(ErrorKind::Interrupted.into())),
                _ => Ok(()),
            }
        })
        .expect("free at the third try");
        assert_eq!(tries.get(), 3);
    }

    #[test]
    fn a_drive_without_locks_is_no_error() {
        // Linux answers ENOLCK, which has no `ErrorKind`, for some NFS mounts.
        for error in [Error::from(ErrorKind::Unsupported), Error::other("ENOLCK")] {
            let error = Cell::new(Some(error));
            wait_for(Duration::ZERO, || {
                Err(TryLockError::Error(error.take().expect("tried once")))
            })
            .expect("no lock needed");
        }
    }
}

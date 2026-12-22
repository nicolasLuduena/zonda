use std::path::Path;
use std::time::SystemTime;

/// Identifies one state of a file on disk, so an edited or replaced file is read again.
///
/// Reading it costs one `stat` call, never the file's contents.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    /// `(device, inode, ctime seconds, ctime nanoseconds)`: unlike the modification time, a program
    /// cannot set the change time back after swapping the bytes.
    #[cfg(unix)]
    change: (u64, u64, i64, i64),
}

impl FileStamp {
    pub(crate) fn read(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            change: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }
}

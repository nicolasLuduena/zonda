//! `doc.image_info`: probes an image file or in-memory bytes the way `probe_image_file` does.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use zonda_doc::{DocError, probe_image_file};

use super::{Table, answer, bytes, missing, ok, text};
use crate::{Answer, Args};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize)]
struct ImageInfo {
    width: u32,
    height: u32,
    size_bytes: u64,
    sha256: String,
}

pub const OPS: Table = &[("doc.image_info", image_info)];

fn image_info(a: &Args) -> Answer {
    if a.contains_key("path") {
        let path = text(a, "path")?;
        return answer(probe_image_file(Path::new(path)).map(|(width, height, size_bytes, sha256)| {
            ImageInfo { width, height, size_bytes, sha256 }
        }));
    }

    let data = bytes(a)?;
    let shown = match a.get("name") {
        None => "image",
        Some(value) => value.as_str().ok_or_else(|| missing("name"))?,
    };
    let pad_to = match a.get("pad_to") {
        None => None,
        Some(value) => Some(value.as_u64().ok_or_else(|| missing("pad_to"))?),
    };

    let tmp = temp_path();
    if let Err(err) = write_temp(&data, pad_to, &tmp) {
        let _ = fs::remove_file(&tmp);
        return super::bad(format!("temporary file failed: {err}"));
    }
    let result = probe_image_file(&tmp);
    let _ = fs::remove_file(&tmp);
    match result {
        Ok((width, height, size_bytes, sha256)) => {
            ok(ImageInfo { width, height, size_bytes, sha256 })
        },
        Err(err) => answer::<(), DocError>(Err(rewrite_path(err, &tmp, Path::new(shown)))),
    }
}

fn temp_path() -> PathBuf {
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let mut path = std::env::temp_dir();
    path.push(format!("zonda-image-info-{}-{id}.img", std::process::id()));
    path
}

fn write_temp(data: &[u8], pad_to: Option<u64>, path: &Path) -> std::io::Result<()> {
    fs::write(path, data)?;
    if let Some(len) = pad_to {
        let file = OpenOptions::new().write(true).open(path)?;
        file.set_len(len)?;
    }
    Ok(())
}

fn rewrite_path(err: DocError, tmp: &Path, shown: &Path) -> DocError {
    match err {
        DocError::InvalidImage { path, reason } if path == tmp => DocError::InvalidImage {
            path: shown.to_path_buf(),
            reason,
        },
        DocError::PathTraversal { path } if path == tmp => DocError::PathTraversal {
            path: shown.to_path_buf(),
        },
        DocError::Io { path, source } if path == tmp => DocError::Io {
            path: shown.to_path_buf(),
            source,
        },
        other => other,
    }
}

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::Path;

use zonda_doc::{
    ASSETS_DIR_NAME, DocError, ImportedFile, MAX_COPY_IMPORT_BYTES, MediaKind, MediaStorage,
    SmartMedia, checked_import, copy_into_assets, ensure_assets_dir, import_image_file,
    is_font_candidate, open_regular_file, place_in_assets, probe_font_file, requested_asset_name,
    sha256_file, validate_identifier, validate_no_traversal,
};
use zonda_time::Ticks;

use crate::audio::{AudioProbe, probe_audio};
use crate::decode::probe_video;
use crate::error::MediaError;

/// Options controlling Smart Media Import ingestion behavior.
#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Optional explicit destination filename inside `<project>/assets/`.
    pub asset_file_name: Option<String>,
    /// Marks AI-generated outputs, which are always copied into `<project>/assets/` regardless of size.
    pub is_ai_generated: bool,
}

/// Non-destructive Smart Media Import implementing Zonda's ingestion rules (GLOSSARY.md):
///
/// - Assets `<= 25 MiB` or any AI-generated output: copy into `<project>/assets/`.
/// - Assets `> 25 MiB` (non-AI): attempt zero-byte OS copy-on-write reflink (`FICLONE` on
///   Linux Btrfs/XFS, `clonefile` on macOS APFS) into `<project>/assets/` on the same filesystem.
/// - Fallback when OS reflinks are unsupported or cross-device: store a canonical absolute
///   [`MediaStorage::PathReference`] (never a hardlink and never a symlink).
/// - Fonts: always copied, so text renders the same on every machine. Fonts over 25 MiB are rejected.
///
/// The source must be a regular file: symlinks, named pipes, devices, and directories are refused.
/// The original source file on disk is opened read-only and is NEVER mutated.
pub fn smart_media_import(
    project_dir: &Path,
    source_path: &Path,
    media_id: &str,
    options: ImportOptions,
) -> Result<SmartMedia, MediaError> {
    import_media_file(project_dir, source_path, media_id, options).map(|imported| imported.media)
}

/// Like [`smart_media_import`], for a caller that has to take the file away again when it cannot
/// add the media to the Project.
pub fn import_media_file(
    project_dir: &Path,
    source_path: &Path,
    media_id: &str,
    options: ImportOptions,
) -> Result<ImportedFile, MediaError> {
    validate_no_traversal(project_dir)?;
    validate_no_traversal(source_path)?;
    validate_identifier(media_id, "media.id")?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| MediaError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(MediaError::Doc(DocError::NotADirectory {
            path: canonical_project,
        }));
    }

    // Open source read-only to inspect metadata and magic bytes without mutating it.
    let (mut header_file, source_meta) = open_media_file(source_path)?;
    let size_bytes = source_meta.len();
    if size_bytes == 0 {
        return Err(MediaError::OpenFailed {
            path: source_path.to_path_buf(),
            message: "source media file is empty".to_string(),
        });
    }

    let mut magic = [0u8; 16];
    let magic_len = header_file.read(&mut magic).map_err(|source| MediaError::Io {
        path: source_path.to_path_buf(),
        source,
    })?;
    drop(header_file);

    // Checked before the image and FFmpeg probes so a file named like a font is only ever a font.
    let magic = magic.get(..magic_len).unwrap_or(&[]);
    if is_font_candidate(source_path, magic) {
        return import_font_copy(&canonical_project, source_path, media_id, &options);
    }

    // Probe standard still image formats with zonda-doc and never misclassify oversized images as
    // Video via FFmpeg's image2 demuxer.
    if is_known_image_magic(magic) {
        if size_bytes > MAX_COPY_IMPORT_BYTES {
            return Err(MediaError::Doc(DocError::AssetTooLarge {
                actual: size_bytes,
                max: MAX_COPY_IMPORT_BYTES,
            }));
        }
        return Ok(import_image_file(
            &canonical_project,
            source_path,
            media_id,
            options.asset_file_name.as_deref(),
        )?);
    }

    // Validate destination filename before probing/copying.
    let requested_name = requested_asset_name(source_path, options.asset_file_name.as_deref())?;

    // Probe video or audio container & codec before touching `<project>/assets/`.
    let (media_kind, width, height, duration) = match probe_video(source_path) {
        Ok(probe) => {
            let duration = if probe.duration > Ticks::ZERO {
                Some(probe.duration)
            } else if probe.frame_count > 0 {
                i64::try_from(probe.frame_count)
                    .ok()
                    .and_then(|frames| probe.frame_rate.frame_to_ticks(frames).ok())
                    .filter(|dur| *dur > Ticks::ZERO)
            } else {
                None
            };
            (MediaKind::Video, probe.width, probe.height, duration)
        }
        Err(MediaError::NoVideoStream { .. }) => {
            let audio_probe = probe_file_without_video(source_path)?;
            let duration = if audio_probe.duration > Ticks::ZERO {
                Some(audio_probe.duration)
            } else {
                None
            };
            (MediaKind::Audio, 0, 0, duration)
        }
        Err(err) => return Err(err),
    };
    let sha256 = sha256_file(source_path)?;

    let should_copy = size_bytes <= MAX_COPY_IMPORT_BYTES || options.is_ai_generated;

    let (storage, asset_path, created_asset) = if should_copy {
        let (asset_path, created) = copy_into_project(
            &canonical_project,
            source_path,
            &requested_name,
            options.asset_file_name.is_some(),
            &sha256,
        )?;
        (MediaStorage::CopiedAsset, asset_path, created)
    } else {
        // Large (> 25 MiB) non-AI asset: attempt same-FS OS CoW reflink, else PathReference.
        let canonical_source =
            fs::canonicalize(source_path).map_err(|source| MediaError::Io {
                path: source_path.to_path_buf(),
                source,
            })?;
        if is_same_filesystem(&canonical_source, &canonical_project) {
            let canonical_assets = ensure_assets_dir(&canonical_project)?;
            match try_reflink_into_assets(
                &canonical_assets,
                &canonical_source,
                &requested_name,
                options.asset_file_name.is_some(),
                &sha256,
            )? {
                Some((final_name, created)) => (
                    MediaStorage::ReflinkedAsset,
                    format!("{ASSETS_DIR_NAME}/{final_name}"),
                    created,
                ),
                None => (
                    MediaStorage::PathReference,
                    path_to_utf8_string(&canonical_source)?,
                    false,
                ),
            }
        } else {
            (
                MediaStorage::PathReference,
                path_to_utf8_string(&canonical_source)?,
                false,
            )
        }
    };

    let media = SmartMedia {
        id: media_id.to_string(),
        kind: media_kind,
        storage,
        asset_path,
        sha256,
        size_bytes,
        width,
        height,
        duration,
    };
    Ok(checked_import(&canonical_project, media, created_asset)?)
}

/// Probes the audio of a file that has no video, for import and relink.
pub(crate) fn probe_file_without_video(path: &Path) -> Result<AudioProbe, MediaError> {
    probe_audio(path).map_err(|err| match err {
        MediaError::NoAudioStream { path } => MediaError::OpenFailed {
            path,
            message: "no video or audio stream found (embedded cover art does not count)"
                .to_string(),
        },
        other => other,
    })
}

/// Opens a media file without following a symlink or blocking on a named pipe.
pub(crate) fn open_media_file(path: &Path) -> Result<(File, fs::Metadata), MediaError> {
    match open_regular_file(path) {
        Ok(Some(opened)) => Ok(opened),
        Ok(None) => Err(MediaError::OpenFailed {
            path: path.to_path_buf(),
            message: "media source must be a regular file".to_string(),
        }),
        Err(DocError::Io { path, source }) => Err(MediaError::Io { path, source }),
        Err(err) => Err(MediaError::Doc(err)),
    }
}

fn import_font_copy(
    canonical_project: &Path,
    source_path: &Path,
    media_id: &str,
    options: &ImportOptions,
) -> Result<ImportedFile, MediaError> {
    let explicit_name = options.asset_file_name.as_deref();
    let requested_name = requested_asset_name(source_path, explicit_name)?;
    let probe = probe_font_file(source_path)?;
    let (asset_path, created_asset) = copy_into_project(
        canonical_project,
        source_path,
        &requested_name,
        explicit_name.is_some(),
        &probe.sha256,
    )?;
    let media = SmartMedia {
        id: media_id.to_string(),
        kind: MediaKind::Font,
        storage: MediaStorage::CopiedAsset,
        asset_path,
        sha256: probe.sha256,
        size_bytes: probe.size_bytes,
        width: 0,
        height: 0,
        duration: None,
    };
    Ok(checked_import(canonical_project, media, created_asset)?)
}

/// Copies a file into `<project>/assets/`. Returns its project-relative path, and whether the file
/// is new.
pub(crate) fn copy_into_project(
    canonical_project: &Path,
    source_path: &Path,
    requested_name: &str,
    explicit_name: bool,
    sha256: &str,
) -> Result<(String, bool), MediaError> {
    let (final_name, created) = copy_into_assets(
        &ensure_assets_dir(canonical_project)?,
        source_path,
        requested_name,
        explicit_name,
        sha256,
    )?;
    Ok((format!("{ASSETS_DIR_NAME}/{final_name}"), created))
}

/// Like [`copy_into_assets`], but as a copy-on-write clone. `None` where the drive has none.
pub(crate) fn try_reflink_into_assets(
    canonical_assets: &Path,
    canonical_source: &Path,
    requested_name: &str,
    explicit_name: bool,
    sha256: &str,
) -> Result<Option<(String, bool)>, MediaError> {
    enum Failure {
        Unsupported,
        Error(MediaError),
    }
    impl From<DocError> for Failure {
        fn from(err: DocError) -> Self {
            Self::Error(err.into())
        }
    }
    let placed = place_in_assets(
        canonical_assets,
        requested_name,
        explicit_name,
        sha256,
        |staged| match os_reflink_file(canonical_source, staged) {
            ReflinkResult::Success => Ok(()),
            ReflinkResult::Unsupported => Err(Failure::Unsupported),
            ReflinkResult::Error(source) => Err(Failure::Error(MediaError::Io {
                path: staged.to_path_buf(),
                source,
            })),
        },
    );
    match placed {
        Ok(placed) => Ok(Some(placed)),
        Err(Failure::Unsupported) => Ok(None),
        Err(Failure::Error(err)) => Err(err),
    }
}

pub(crate) fn path_to_utf8_string(path: &Path) -> Result<String, MediaError> {
    path.to_str()
        .map(ToOwned::to_owned)
        .ok_or(MediaError::Doc(DocError::InvalidField {
            field: "media.asset_path",
            reason: "source media path must be valid UTF-8",
        }))
}

pub(crate) fn is_known_image_magic(bytes: &[u8]) -> bool {
    let is_png = bytes.get(..8) == Some(b"\x89PNG\r\n\x1a\n".as_slice());
    let is_jpeg = bytes.get(..2) == Some([0xFF, 0xD8].as_slice());
    let is_bmp = bytes.get(..2) == Some(b"BM".as_slice());
    let is_webp = bytes.get(..4) == Some(b"RIFF".as_slice())
        && bytes.get(8..12) == Some(b"WEBP".as_slice());
    let is_gif = bytes.get(..6) == Some(b"GIF87a".as_slice())
        || bytes.get(..6) == Some(b"GIF89a".as_slice());
    is_png || is_jpeg || is_bmp || is_webp || is_gif
}

#[cfg(unix)]
pub(crate) fn is_same_filesystem(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(ma), Ok(mb)) => ma.dev() == mb.dev(),
        _ => false,
    }
}

#[cfg(not(unix))]
pub(crate) fn is_same_filesystem(_a: &Path, _b: &Path) -> bool {
    false
}

enum ReflinkResult {
    Success,
    Unsupported,
    Error(std::io::Error),
}

#[cfg(target_os = "linux")]
fn os_reflink_file(src: &Path, dst: &Path) -> ReflinkResult {
    use std::os::unix::io::AsRawFd;

    // Linux `_IOW(0x94, 9, int)` = FICLONE ioctl for Btrfs / XFS copy-on-write clones.
    const FICLONE: libc::c_ulong = 0x4004_9409;

    let src_file = match File::open(src) {
        Ok(f) => f,
        Err(err) => return ReflinkResult::Error(err),
    };
    let dst_file = match OpenOptions::new().write(true).create_new(true).open(dst) {
        Ok(f) => f,
        Err(err) => return ReflinkResult::Error(err),
    };

    // SAFETY: `FICLONE` takes a valid destination fd and source fd; both files remain open across
    // the ioctl call. On failure, errno is inspected and the caller removes `dst`.
    #[allow(unsafe_code)]
    let rc = unsafe { libc::ioctl(dst_file.as_raw_fd(), FICLONE as _, src_file.as_raw_fd()) };
    if rc == 0 {
        if let Err(err) = dst_file.sync_all() {
            return ReflinkResult::Error(err);
        }
        return ReflinkResult::Success;
    }

    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(
            libc::EOPNOTSUPP
            | libc::EXDEV
            | libc::EINVAL
            | libc::ENOSYS
            | libc::ENOTTY
            | libc::EBADF
            | libc::EPERM
            | libc::EACCES
            | libc::EROFS,
        ) => ReflinkResult::Unsupported,
        _ => ReflinkResult::Error(err),
    }
}

#[cfg(target_os = "macos")]
fn os_reflink_file(src: &Path, dst: &Path) -> ReflinkResult {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_src) = CString::new(src.as_os_str().as_bytes()) else {
        return ReflinkResult::Unsupported;
    };
    let Ok(c_dst) = CString::new(dst.as_os_str().as_bytes()) else {
        return ReflinkResult::Unsupported;
    };

    // SAFETY: `c_src` and `c_dst` are valid NUL-terminated paths; flags = 0 performs APFS CoW clone.
    #[allow(unsafe_code)]
    let rc = unsafe { libc::clonefile(c_src.as_ptr(), c_dst.as_ptr(), 0) };
    if rc == 0 {
        return ReflinkResult::Success;
    }

    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(
            libc::ENOTSUP
            | libc::EXDEV
            | libc::EINVAL
            | libc::ENOSYS
            | libc::EPERM
            | libc::EACCES
            | libc::EROFS,
        ) => ReflinkResult::Unsupported,
        _ => ReflinkResult::Error(err),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn os_reflink_file(_src: &Path, _dst: &Path) -> ReflinkResult {
    ReflinkResult::Unsupported
}

use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::document::{
    ExportFormat, MAX_CANVAS_DIMENSION, MediaKind, MediaStorage, SmartMedia, validate_identifier,
};
use crate::error::DocError;
use crate::paths::{validate_no_traversal, verify_existing_child_within_root};
use crate::project::write_atomic;

/// Project subdirectory holding copied Smart Media assets.
pub const ASSETS_DIR_NAME: &str = "assets";

/// Project subdirectory holding rendered export outputs.
pub const EXPORTS_DIR_NAME: &str = "exports";

/// Maximum file size eligible for Smart Media copy import into `<project>/assets/` (25 MiB).
pub const MAX_COPY_IMPORT_BYTES: u64 = 25 * 1024 * 1024;

/// Computes the lowercase 64-character SHA-256 hex digest of `bytes`.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Streams a regular file (never a symlink) read-only from disk and returns its lowercase SHA-256
/// hex digest.
pub fn sha256_file(path: &Path) -> Result<String, DocError> {
    let (mut file, _) = open_regular_file(path)?.ok_or(DocError::InvalidField {
        field: "path",
        reason: "only regular files have a checksum",
    })?;
    let mut hasher = Sha256::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let read_len = file.read(&mut chunk).map_err(|source| DocError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if read_len == 0 {
            break;
        }
        if let Some(slice) = chunk.get(..read_len) {
            hasher.update(slice);
        }
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

/// Validates an external canonical absolute path reference (no traversal, no NUL bytes).
pub fn validate_path_reference(path_ref: &str) -> Result<PathBuf, DocError> {
    if path_ref.is_empty() || path_ref.contains('\0') {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(path_ref),
        });
    }
    let path = Path::new(path_ref);
    if !path.is_absolute() {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }
    validate_no_traversal(path)?;
    Ok(path.to_path_buf())
}

/// Reason why a [`SmartMedia`] asset's backing file could not be resolved on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingMediaReason {
    /// Backing file does not exist at the expected path (deleted or moved).
    NotFound,
    /// Target path is a symlink or escapes canonical bounds (forbidden for Smart Media).
    UnsafePath,
    /// Target path exists but is not a regular file (for example, replaced by a directory).
    NotAFile,
    /// Target file could not be opened for reading (for example, permission denied or I/O error).
    Unreadable,
}

/// Structured diagnostic reporting a missing or inaccessible [`SmartMedia`] backing file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MissingMedia {
    /// Identifier of the affected [`SmartMedia`] record in `Project.media`.
    pub media_id: String,
    /// Media classification (`image`, `video`, `audio`, or `font`).
    pub kind: MediaKind,
    /// Storage mode recorded in `zonda.json` (`copied_asset`, `reflinked_asset`, or `path_reference`).
    pub storage: MediaStorage,
    /// Expected path stored on the [`SmartMedia`] record (canonical absolute path for
    /// `PathReference`, or project-relative `assets/...` path for copied/reflinked assets).
    pub expected_path: String,
    /// Last known lowercase 64-character SHA-256 checksum recorded in `zonda.json`.
    pub last_known_sha256: String,
    /// Last known byte size recorded in `zonda.json`.
    pub last_known_size_bytes: u64,
    /// Classification of why the backing file could not be resolved.
    pub reason: MissingMediaReason,
}

/// Inspects every [`SmartMedia`] record in `project` (in deterministic `media_id` order) without
/// panicking or mutating any files on disk, returning structured [`MissingMedia`] diagnostics for
/// any missing, moved, symlinked, non-file, or unreadable backing asset.
pub fn inspect_missing_media(
    project_dir: &Path,
    project: &crate::project::Project,
) -> Result<Vec<MissingMedia>, DocError> {
    validate_no_traversal(project_dir)?;
    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }

    let mut missing = Vec::new();
    for media in project.media.values() {
        if let Some(diag) = inspect_single_smart_media(&canonical_project, media) {
            missing.push(diag);
        }
    }
    Ok(missing)
}

fn inspect_single_smart_media(
    canonical_project: &Path,
    media: &SmartMedia,
) -> Option<MissingMedia> {
    let make_diag = |reason: MissingMediaReason| MissingMedia {
        media_id: media.id.clone(),
        kind: media.kind,
        storage: media.storage,
        expected_path: media.asset_path.clone(),
        last_known_sha256: media.sha256.clone(),
        last_known_size_bytes: media.size_bytes,
        reason,
    };

    let resolved = match media.storage {
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset => {
            let Ok(rel) = validate_relative_asset_path(&media.asset_path) else {
                return Some(make_diag(MissingMediaReason::UnsafePath));
            };
            let assets_candidate = canonical_project.join(ASSETS_DIR_NAME);
            let assets_lstat = match fs::symlink_metadata(&assets_candidate) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Some(make_diag(MissingMediaReason::NotFound));
                }
                Err(_) => return Some(make_diag(MissingMediaReason::Unreadable)),
            };
            if assets_lstat.file_type().is_symlink() {
                return Some(make_diag(MissingMediaReason::UnsafePath));
            }
            if !assets_lstat.is_dir() {
                return Some(make_diag(MissingMediaReason::NotAFile));
            }
            let Ok(canonical_assets) = fs::canonicalize(&assets_candidate) else {
                return Some(make_diag(MissingMediaReason::Unreadable));
            };
            if !canonical_assets.starts_with(canonical_project) {
                return Some(make_diag(MissingMediaReason::UnsafePath));
            }

            let mut current = canonical_assets.clone();
            let rest: Vec<_> = rel.components().skip(1).collect();
            let last_idx = rest.len().saturating_sub(1);
            for (idx, component) in rest.into_iter().enumerate() {
                let Component::Normal(seg) = component else {
                    return Some(make_diag(MissingMediaReason::UnsafePath));
                };
                let next_candidate = current.join(seg);
                let lstat = match fs::symlink_metadata(&next_candidate) {
                    Ok(meta) => meta,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        return Some(make_diag(MissingMediaReason::NotFound));
                    }
                    Err(_) => return Some(make_diag(MissingMediaReason::Unreadable)),
                };
                if lstat.file_type().is_symlink() {
                    return Some(make_diag(MissingMediaReason::UnsafePath));
                }
                if idx < last_idx {
                    if !lstat.is_dir() {
                        return Some(make_diag(MissingMediaReason::NotFound));
                    }
                } else if !lstat.is_file() {
                    return Some(make_diag(MissingMediaReason::NotAFile));
                }
                let Ok(canonical_next) = fs::canonicalize(&next_candidate) else {
                    return Some(make_diag(MissingMediaReason::Unreadable));
                };
                if !canonical_next.starts_with(&canonical_assets) {
                    return Some(make_diag(MissingMediaReason::UnsafePath));
                }
                current = canonical_next;
            }
            current
        }
        MediaStorage::PathReference => {
            let Ok(path) = validate_path_reference(&media.asset_path) else {
                return Some(make_diag(MissingMediaReason::UnsafePath));
            };
            let lstat = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Some(make_diag(MissingMediaReason::NotFound));
                }
                Err(_) => return Some(make_diag(MissingMediaReason::Unreadable)),
            };
            if lstat.file_type().is_symlink() {
                return Some(make_diag(MissingMediaReason::UnsafePath));
            }
            if !lstat.is_file() {
                return Some(make_diag(MissingMediaReason::NotAFile));
            }
            match fs::canonicalize(&path) {
                Ok(canon) => canon,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Some(make_diag(MissingMediaReason::NotFound));
                }
                Err(_) => return Some(make_diag(MissingMediaReason::Unreadable)),
            }
        }
    };

    match File::open(&resolved) {
        Ok(_) => None,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Some(make_diag(MissingMediaReason::NotFound))
        }
        Err(_) => Some(make_diag(MissingMediaReason::Unreadable)),
    }
}

/// Opens a source file read-only, or returns `None` when it is not a regular file.
///
/// Symlinks are rejected with [`DocError::PathTraversal`]. Opening never blocks, not even when a
/// named pipe takes the place of the file at the last moment.
pub fn open_regular_file(path: &Path) -> Result<Option<(File, fs::Metadata)>, DocError> {
    validate_no_traversal(path)?;
    let io_err = |source| DocError::Io {
        path: path.to_path_buf(),
        source,
    };
    let file_type = fs::symlink_metadata(path).map_err(io_err)?.file_type();
    if file_type.is_symlink() {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }
    if !file_type.is_file() {
        return Ok(None);
    }

    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(io_err)?;
    let metadata = file.metadata().map_err(io_err)?;
    Ok(metadata.is_file().then_some((file, metadata)))
}

/// Opens an image file read-only (rejecting traversal, symlinks, non-files, files > 25 MiB, and
/// incomplete images), probes its `(width, height)`, and returns
/// `(width, height, size_bytes, sha256)` without mutating the source file on disk.
pub fn probe_image_file(source_path: &Path) -> Result<(u32, u32, u64, String), DocError> {
    let image = read_complete_image(source_path)?;
    let size_bytes = image.bytes.len() as u64;
    Ok((image.width, image.height, size_bytes, image.sha256))
}

struct CompleteImage {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    sha256: String,
}

fn read_complete_image(source_path: &Path) -> Result<CompleteImage, DocError> {
    let invalid = |reason: &'static str| DocError::InvalidImage {
        path: source_path.to_path_buf(),
        reason,
    };
    let (source_file, metadata) = open_regular_file(source_path)?
        .ok_or_else(|| invalid("source asset must be a regular file"))?;
    if metadata.len() > MAX_COPY_IMPORT_BYTES {
        return Err(DocError::AssetTooLarge {
            actual: metadata.len(),
            max: MAX_COPY_IMPORT_BYTES,
        });
    }

    let initial_cap = usize::try_from(metadata.len())
        .unwrap_or(0)
        .min(MAX_COPY_IMPORT_BYTES as usize);
    let mut bytes = Vec::with_capacity(initial_cap);
    source_file
        .take(MAX_COPY_IMPORT_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|source| DocError::Io {
            path: source_path.to_path_buf(),
            source,
        })?;
    let size_bytes = bytes.len() as u64;
    if size_bytes == 0 {
        return Err(invalid("image file is empty"));
    }
    if size_bytes > MAX_COPY_IMPORT_BYTES {
        return Err(DocError::AssetTooLarge {
            actual: size_bytes,
            max: MAX_COPY_IMPORT_BYTES,
        });
    }

    let (width, height) = probe_image_dimensions(&bytes, source_path)?;
    validate_complete_image_structure(&bytes, source_path)?;
    let sha256 = sha256_bytes(&bytes);
    Ok(CompleteImage {
        bytes,
        width,
        height,
        sha256,
    })
}

fn validate_complete_image_structure(bytes: &[u8], path: &Path) -> Result<(), DocError> {
    let invalid = |reason: &'static str| DocError::InvalidImage {
        path: path.to_path_buf(),
        reason,
    };

    if bytes.get(..8) == Some(b"\x89PNG\r\n\x1a\n".as_slice()) {
        // Walk PNG chunks strictly within bounds: require IHDR first, >=1 non-empty IDAT, and IEND.
        let mut offset: usize = 8;
        let mut saw_ihdr = false;
        let mut saw_idat = false;
        let mut saw_iend = false;
        while offset < bytes.len() {
            let Some(len_bytes) = bytes.get(offset..offset.saturating_add(4)) else {
                return Err(invalid("truncated PNG chunk length"));
            };
            let chunk_len = usize::try_from(u32::from_be_bytes(
                len_bytes.try_into().map_err(|_| invalid("invalid PNG chunk length"))?,
            ))
            .map_err(|_| invalid("PNG chunk length overflow"))?;
            let Some(chunk_type) = bytes.get(offset.saturating_add(4)..offset.saturating_add(8))
            else {
                return Err(invalid("truncated PNG chunk type"));
            };
            let data_start = offset
                .checked_add(8)
                .ok_or_else(|| invalid("PNG chunk offset overflow"))?;
            let data_end = data_start
                .checked_add(chunk_len)
                .ok_or_else(|| invalid("PNG chunk size overflow"))?;
            let crc_end = data_end
                .checked_add(4)
                .ok_or_else(|| invalid("PNG chunk CRC overflow"))?;
            if crc_end > bytes.len() {
                return Err(invalid("truncated PNG chunk payload or CRC"));
            }
            if !saw_ihdr {
                if chunk_type != b"IHDR" || chunk_len != 13 {
                    return Err(invalid("PNG must begin with valid 13-byte IHDR chunk"));
                }
                saw_ihdr = true;
            } else if chunk_type == b"IDAT" {
                if chunk_len > 0 {
                    saw_idat = true;
                }
            } else if chunk_type == b"IEND" {
                if chunk_len != 0 {
                    return Err(invalid("PNG IEND chunk must be empty"));
                }
                saw_iend = true;
                break;
            }
            offset = crc_end;
        }
        if !saw_ihdr || !saw_idat || !saw_iend {
            return Err(invalid("incomplete or truncated PNG image data"));
        }
        return Ok(());
    }

    if bytes.get(..2) == Some([0xFF, 0xD8].as_slice()) {
        // Require an EOI marker (0xFF 0xD9) after the picture data starts. Previews embedded in the
        // metadata before it have their own EOI marker.
        let has_eoi = jpeg_picture_data(bytes)
            .is_some_and(|data| data.windows(2).any(|w| w == [0xFF, 0xD9]));
        if !has_eoi {
            return Err(invalid("truncated JPEG missing EOI marker"));
        }
        return Ok(());
    }

    if bytes.get(..4) == Some(b"RIFF".as_slice()) && bytes.get(8..12) == Some(b"WEBP".as_slice()) {
        let Some(riff_len_bytes) = bytes.get(4..8) else {
            return Err(invalid("truncated WebP RIFF header"));
        };
        let riff_len = usize::try_from(u32::from_le_bytes(
            riff_len_bytes
                .try_into()
                .map_err(|_| invalid("invalid WebP RIFF size"))?,
        ))
        .map_err(|_| invalid("WebP RIFF size overflow"))?;
        let total_expected = riff_len
            .checked_add(8)
            .ok_or_else(|| invalid("WebP total size overflow"))?;
        if total_expected < 16 || bytes.len() < total_expected {
            return Err(invalid("truncated WebP payload"));
        }
        if !bytes.get(..total_expected).is_some_and(webp_has_picture) {
            return Err(invalid("WebP has no complete picture data"));
        }
        return Ok(());
    }

    if bytes.get(..2) == Some(b"BM".as_slice()) {
        let Some(offset_bytes) = bytes.get(10..14) else {
            return Err(invalid("truncated BMP header"));
        };
        let pixel_offset = usize::try_from(u32::from_le_bytes(
            offset_bytes
                .try_into()
                .map_err(|_| invalid("invalid BMP pixel offset"))?,
        ))
        .map_err(|_| invalid("BMP pixel offset overflow"))?;
        let Some(pixels) = bytes
            .get(pixel_offset..)
            .filter(|pixels| pixel_offset >= 54 && !pixels.is_empty())
        else {
            return Err(invalid("truncated BMP pixel payload"));
        };
        let is_complete =
            bmp_has_all_pixels(bytes, pixels).ok_or_else(|| invalid("invalid BMP header"))?;
        if !is_complete {
            return Err(invalid("truncated BMP pixel payload"));
        }
        return Ok(());
    }

    if matches!(bytes.get(..6), Some(b"GIF87a" | b"GIF89a")) {
        if gif_has_picture_and_trailer(bytes) != Some(true) {
            return Err(invalid("incomplete or truncated GIF image data"));
        }
        return Ok(());
    }

    Err(invalid("unsupported or incomplete image format"))
}

/// Returns everything after the first start-of-scan marker of a JPEG.
fn jpeg_picture_data(bytes: &[u8]) -> Option<&[u8]> {
    let mut at: usize = 2;
    loop {
        // Decoders skip stray bytes before a marker, and any number of fill bytes.
        at += bytes.get(at..)?.iter().position(|byte| *byte == 0xFF)?;
        at += bytes.get(at..)?.iter().position(|byte| *byte != 0xFF)?;
        let marker = *bytes.get(at)?;
        at = at.checked_add(1)?;
        let segment_len = match marker {
            0xDA => return bytes.get(at..),
            0xD9 => return None,
            // Markers without a segment, and `FF 00`, which is no marker.
            0x00 | 0x01 | 0xD0..=0xD7 => continue,
            _ => usize::from(u16::from_be_bytes(
                bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
            )),
        };
        if segment_len < 2 {
            return None;
        }
        at = at.checked_add(segment_len)?;
    }
}

/// Whether `pixels`, the end of a BMP, holds its whole picture. `None` means a broken header.
fn bmp_has_all_pixels(bytes: &[u8], pixels: &[u8]) -> Option<bool> {
    let (width, height) = probe_bmp(bytes)?;
    let bits_per_pixel = u16::from_le_bytes(bytes.get(28..30)?.try_into().ok()?);
    let compression = u32::from_le_bytes(bytes.get(30..34)?.try_into().ok()?);
    let expected = match compression {
        // RLE8 and RLE4. The size in their header is often wrong, and decoders do not read it.
        1 | 2 => return Some(bmp_rle_is_complete(pixels, width, height, compression == 2)),
        0 | 3 | 6 => u64::from(width)
            .checked_mul(u64::from(bits_per_pixel))?
            .div_ceil(32)
            .checked_mul(4)?
            .checked_mul(u64::from(height))?,
        _ => u64::from(u32::from_le_bytes(bytes.get(34..38)?.try_into().ok()?)),
    };
    Some(pixels.len() as u64 >= expected)
}

/// Walks the runs of a compressed BMP up to its end marker or its last pixel.
fn bmp_rle_is_complete(mut runs: &[u8], width: u32, height: u32, is_rle4: bool) -> bool {
    let (width, height) = (u64::from(width), u64::from(height));
    let (mut x, mut y) = (0_u64, 0_u64);
    while y < height && !(y + 1 == height && x >= width) {
        let Some((&[count, value], rest)) = runs.split_first_chunk::<2>() else {
            return false;
        };
        runs = rest;
        match (count, value) {
            (0, 0) => (x, y) = (0, y + 1),
            (0, 1) => return true,
            (0, 2) => {
                let Some((&[right, up], rest)) = runs.split_first_chunk::<2>() else {
                    return false;
                };
                runs = rest;
                (x, y) = (x + u64::from(right), y + u64::from(up));
            }
            // Pixels that are not compressed, padded to an even number of bytes.
            (0, literal) => {
                let pixels = usize::from(literal);
                let len = if is_rle4 { pixels.div_ceil(2) } else { pixels };
                let Some(rest) = runs.get(len.next_multiple_of(2)..) else {
                    return false;
                };
                runs = rest;
                x += u64::from(literal);
            }
            (count, _) => x += u64::from(count),
        }
    }
    true
}

/// Whether a RIFF container of WebP type holds a complete still picture or animation frame.
fn webp_has_picture(riff: &[u8]) -> bool {
    let mut chunks = riff.get(12..).unwrap_or_default();
    while let Some((header, rest)) = chunks.split_at_checked(8) {
        let (Some(kind), Some(len)) = (header.first_chunk::<4>(), header.last_chunk::<4>()) else {
            return false;
        };
        let Ok(len) = usize::try_from(u32::from_le_bytes(*len)) else {
            return false;
        };
        if rest.len() < len {
            return false;
        }
        if len > 0 && matches!(kind, b"VP8 " | b"VP8L" | b"ANMF") {
            return true;
        }
        // Chunks are padded to an even size.
        chunks = rest
            .get(len.saturating_add(len % 2)..)
            .unwrap_or_default();
    }
    false
}

/// Walks the blocks of a GIF. `None` means that the file ends in the middle of one.
fn gif_has_picture_and_trailer(bytes: &[u8]) -> Option<bool> {
    let color_table_len = |flags: u8| {
        if flags & 0x80 == 0 {
            0
        } else {
            3_usize << ((flags & 0x07) + 1)
        }
    };
    let skip_sub_blocks = |mut at: usize| loop {
        let len = usize::from(*bytes.get(at)?);
        at = at.checked_add(len)?.checked_add(1)?;
        if len == 0 {
            return Some(at);
        }
    };

    let mut at = 13 + color_table_len(*bytes.get(10)?);
    let mut has_picture = false;
    loop {
        match *bytes.get(at)? {
            // Some encoders write an extra block terminator, which decoders skip.
            0x00 => at = at.checked_add(1)?,
            0x21 => at = skip_sub_blocks(at.checked_add(2)?)?,
            0x2C => {
                let flags = *bytes.get(at.checked_add(9)?)?;
                // The descriptor, its color table, and the LZW code size come before the data.
                at = skip_sub_blocks(at.checked_add(11)?.checked_add(color_table_len(flags))?)?;
                has_picture = true;
            }
            0x3B => return Some(has_picture),
            _ => return Some(false),
        }
    }
}

/// Validates and resolves any [`SmartMedia`] record to an existing regular file path on disk.
///
/// - `CopiedAsset` and `ReflinkedAsset` are resolved strictly inside canonical `<project>/assets/`.
/// - `PathReference` must be an absolute, traversal-free regular file (never a symlink).
pub fn resolve_smart_media_path(
    project_dir: &Path,
    media: &SmartMedia,
) -> Result<PathBuf, DocError> {
    match media.storage {
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset => {
            resolve_project_asset_path(project_dir, &media.asset_path)
        }
        MediaStorage::PathReference => {
            let path = validate_path_reference(&media.asset_path)?;
            let sym_meta = fs::symlink_metadata(&path).map_err(|source| DocError::Io {
                path: path.clone(),
                source,
            })?;
            if sym_meta.file_type().is_symlink() {
                return Err(DocError::PathTraversal { path });
            }
            if !sym_meta.is_file() {
                return Err(DocError::InvalidField {
                    field: "media.asset_path",
                    reason: "path reference target must be a regular file",
                });
            }
            let canonical = fs::canonicalize(&path).map_err(|source| DocError::Io {
                path: path.clone(),
                source,
            })?;
            Ok(canonical)
        }
    }
}

/// Validates a project-relative POSIX asset path strictly under `assets/` (no traversal or separators escape).
pub(crate) fn validate_relative_asset_path(asset_rel_path: &str) -> Result<PathBuf, DocError> {
    if asset_rel_path.is_empty()
        || asset_rel_path.contains('\0')
        || asset_rel_path.contains('\\')
    {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(asset_rel_path),
        });
    }

    let path = Path::new(asset_rel_path);
    if path.is_absolute() {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    let mut segments: Vec<&std::ffi::OsStr> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => segments.push(seg),
            Component::ParentDir
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(DocError::PathTraversal {
                    path: path.to_path_buf(),
                });
            }
        }
    }

    let first = segments.first().and_then(|s| s.to_str());
    if first != Some(ASSETS_DIR_NAME) || segments.len() < 2 {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    let mut normalized = PathBuf::new();
    for seg in segments {
        normalized.push(seg);
    }
    Ok(normalized)
}

/// Validates and resolves a project-relative `assets/...` path strictly inside canonical `<project>/assets/`.
pub fn resolve_project_asset_path(
    project_dir: &Path,
    asset_rel_path: &str,
) -> Result<PathBuf, DocError> {
    validate_no_traversal(project_dir)?;
    let rel = validate_relative_asset_path(asset_rel_path)?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }

    let Some(canonical_assets) =
        verify_existing_child_within_root(&canonical_project, ASSETS_DIR_NAME)?
    else {
        return Err(DocError::Io {
            path: canonical_project.join(&rel),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "assets directory missing"),
        });
    };
    if !canonical_assets.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_assets,
        });
    }

    // Walk segments after `assets/` checking each existing component against symlink escapes.
    let mut current = canonical_assets.clone();
    for component in rel.components().skip(1) {
        if let Component::Normal(seg) = component {
            let seg_str = seg.to_str().ok_or_else(|| DocError::PathTraversal {
                path: PathBuf::from(asset_rel_path),
            })?;
            match verify_existing_child_within_root(&current, seg_str)? {
                Some(next) => {
                    if !next.starts_with(&canonical_assets) {
                        return Err(DocError::PathTraversal {
                            path: PathBuf::from(asset_rel_path),
                        });
                    }
                    current = next;
                }
                None => {
                    return Err(DocError::Io {
                        path: current.join(seg_str),
                        source: std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "asset file not found",
                        ),
                    });
                }
            }
        }
    }

    Ok(current)
}

fn validate_export_relative_segments(export_rel_path: &str) -> Result<Vec<String>, DocError> {
    if export_rel_path.is_empty()
        || export_rel_path.contains('\0')
        || export_rel_path.contains('\\')
    {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(export_rel_path),
        });
    }

    let rel = Path::new(export_rel_path);
    if rel.is_absolute() {
        return Err(DocError::PathTraversal {
            path: rel.to_path_buf(),
        });
    }

    let mut segments: Vec<String> = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(seg) => {
                let seg_str = seg.to_str().ok_or_else(|| DocError::PathTraversal {
                    path: rel.to_path_buf(),
                })?;
                if seg_str.trim().is_empty() {
                    return Err(DocError::PathTraversal {
                        path: rel.to_path_buf(),
                    });
                }
                segments.push(seg_str.to_string());
            }
            Component::ParentDir
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(DocError::PathTraversal {
                    path: rel.to_path_buf(),
                });
            }
        }
    }
    if segments.is_empty() {
        return Err(DocError::PathTraversal {
            path: rel.to_path_buf(),
        });
    }
    Ok(segments)
}

fn strip_format_extension(file_name: &str, format: ExportFormat) -> &str {
    let lower = file_name.to_ascii_lowercase();
    let suffix_len = match format {
        ExportFormat::Png if lower.ends_with(".png") => 4,
        ExportFormat::Jpg if lower.ends_with(".jpg") => 4,
        ExportFormat::Jpg if lower.ends_with(".jpeg") => 5,
        ExportFormat::Webp if lower.ends_with(".webp") => 5,
        ExportFormat::Pdf if lower.ends_with(".pdf") => 4,
        ExportFormat::Mp4 if lower.ends_with(".mp4") => 4,
        ExportFormat::Png
        | ExportFormat::Jpg
        | ExportFormat::Webp
        | ExportFormat::Pdf
        | ExportFormat::Mp4 => 0,
    };
    if suffix_len > 0 {
        file_name
            .get(..file_name.len().saturating_sub(suffix_len))
            .unwrap_or(file_name)
    } else {
        file_name
    }
}

/// Computes a deterministic, traversal-checked relative export path for a given page index.
///
/// - For [`ExportFormat::Pdf`] or single-page raster exports (`page_count == 1`), returns a single
///   relative filename (appending `.<ext>` if the final segment has no extension).
/// - For multi-page raster exports (`page_count > 1`), appends `-page-XX.<ext>` with 1-based
///   zero-padded numbering (at least 2 digits, e.g. `<deliverable>-page-01.jpg`).
pub fn format_export_page_rel_path(
    base_rel_path: &str,
    format: ExportFormat,
    page_index: usize,
    page_count: usize,
) -> Result<String, DocError> {
    let mut segments = validate_export_relative_segments(base_rel_path)?;
    if page_count == 0 || page_index >= page_count {
        return Err(DocError::InvalidField {
            field: "export.page_index",
            reason: "page index out of bounds for export",
        });
    }

    let ext = format.extension();
    let last_seg = segments.pop().ok_or_else(|| DocError::PathTraversal {
        path: PathBuf::from(base_rel_path),
    })?;
    if last_seg.starts_with('.') {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(base_rel_path),
        });
    }

    let final_name = if matches!(format, ExportFormat::Pdf | ExportFormat::Mp4) || page_count == 1 {
        let stem = strip_format_extension(&last_seg, format);
        if stem.trim().is_empty() || stem == "." || stem == ".." {
            return Err(DocError::PathTraversal {
                path: PathBuf::from(base_rel_path),
            });
        }
        if last_seg.contains('.') {
            last_seg
        } else {
            format!("{last_seg}.{ext}")
        }
    } else {
        let stem = strip_format_extension(&last_seg, format);
        if stem.trim().is_empty() || stem == "." || stem == ".." {
            return Err(DocError::PathTraversal {
                path: PathBuf::from(base_rel_path),
            });
        }
        let pad_width = page_count.to_string().len().max(2);
        let page_num = page_index.saturating_add(1);
        format!("{stem}-page-{page_num:0pad_width$}.{ext}")
    };

    segments.push(final_name);
    Ok(segments.join("/"))
}

/// Validates and resolves an export output path strictly inside canonical `<project>/exports/`.
///
/// Rejects empty paths, NUL bytes, backslashes, `..` traversal, absolute paths, and symlinked
/// `exports/` or ancestor directories escaping the project root.
pub fn resolve_project_export_path(
    project_dir: &Path,
    export_rel_path: &str,
) -> Result<PathBuf, DocError> {
    validate_no_traversal(project_dir)?;
    let segments = validate_export_relative_segments(export_rel_path)?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }

    // Reject symlinked `<project>/exports` (including intra-project targets like `.` or `assets`)
    // without creating directories yet.
    let exports_candidate = canonical_project.join(EXPORTS_DIR_NAME);
    if let Ok(meta) = fs::symlink_metadata(&exports_candidate)
        && meta.file_type().is_symlink()
    {
        return Err(DocError::PathTraversal {
            path: exports_candidate,
        });
    }
    let exports_root = match verify_existing_child_within_root(&canonical_project, EXPORTS_DIR_NAME)?
    {
        Some(existing) => {
            if !existing.is_dir() {
                return Err(DocError::NotADirectory { path: existing });
            }
            existing
        }
        None => exports_candidate,
    };

    resolve_segments_within_root(&exports_root, &segments, Path::new(export_rel_path))
}

/// Ensures `parent_dir` exists strictly inside `<project_dir>/exports/`, creating missing
/// directories component by component while rejecting symlinks (including intra-project symlinks
/// such as `<project>/exports -> .` or `assets`).
pub fn ensure_project_export_parent_dirs(
    project_dir: &Path,
    parent_dir: &Path,
) -> Result<(), DocError> {
    validate_no_traversal(project_dir)?;
    validate_no_traversal(parent_dir)?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }

    let exports_candidate = canonical_project.join(EXPORTS_DIR_NAME);
    if let Ok(meta) = fs::symlink_metadata(&exports_candidate)
        && meta.file_type().is_symlink()
    {
        return Err(DocError::PathTraversal {
            path: exports_candidate,
        });
    }

    let exports_root = match verify_existing_child_within_root(&canonical_project, EXPORTS_DIR_NAME)?
    {
        Some(existing) => {
            if !existing.is_dir() {
                return Err(DocError::NotADirectory { path: existing });
            }
            existing
        }
        None => {
            fs::create_dir(&exports_candidate).map_err(|source| DocError::Io {
                path: exports_candidate.clone(),
                source,
            })?;
            if let Ok(meta) = fs::symlink_metadata(&exports_candidate)
                && meta.file_type().is_symlink()
            {
                return Err(DocError::PathTraversal {
                    path: exports_candidate,
                });
            }
            verify_existing_child_within_root(&canonical_project, EXPORTS_DIR_NAME)?
                .ok_or(DocError::PathTraversal {
                    path: exports_candidate,
                })?
        }
    };

    let Ok(rel_parent) = parent_dir.strip_prefix(&exports_root) else {
        return Err(DocError::PathTraversal {
            path: parent_dir.to_path_buf(),
        });
    };

    let mut current = exports_root;
    for comp in rel_parent.components() {
        let Component::Normal(seg) = comp else {
            return Err(DocError::PathTraversal {
                path: parent_dir.to_path_buf(),
            });
        };
        let Some(seg_str) = seg.to_str() else {
            return Err(DocError::PathTraversal {
                path: parent_dir.to_path_buf(),
            });
        };
        let child_candidate = current.join(seg_str);
        if let Ok(meta) = fs::symlink_metadata(&child_candidate)
            && meta.file_type().is_symlink()
        {
            return Err(DocError::PathTraversal {
                path: child_candidate,
            });
        }
        match verify_existing_child_within_root(&current, seg_str)? {
            Some(existing) => {
                if !existing.is_dir() {
                    return Err(DocError::NotADirectory { path: existing });
                }
                current = existing;
            }
            None => {
                fs::create_dir(&child_candidate).map_err(|source| DocError::Io {
                    path: child_candidate.clone(),
                    source,
                })?;
                if let Ok(meta) = fs::symlink_metadata(&child_candidate)
                    && meta.file_type().is_symlink()
                {
                    return Err(DocError::PathTraversal {
                        path: child_candidate,
                    });
                }
                current = verify_existing_child_within_root(&current, seg_str)?
                    .ok_or(DocError::PathTraversal {
                        path: child_candidate,
                    })?;
            }
        }
    }

    Ok(())
}

/// Validates and resolves a relative export output path strictly inside an explicit validated
/// `output_dir` without creating any directories or files.
///
/// Rejects traversal (`..`), NUL bytes, backslashes, absolute relative targets, and symlink escapes
/// outside `output_dir`.
pub fn resolve_export_path_in_dir(
    output_dir: &Path,
    export_rel_path: &str,
) -> Result<PathBuf, DocError> {
    validate_no_traversal(output_dir)?;
    let segments = validate_export_relative_segments(export_rel_path)?;

    let resolved_base = match fs::symlink_metadata(output_dir) {
        Ok(_) => {
            let canonical_base = fs::canonicalize(output_dir).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    DocError::PathTraversal {
                        path: output_dir.to_path_buf(),
                    }
                } else {
                    DocError::Io {
                        path: output_dir.to_path_buf(),
                        source: err,
                    }
                }
            })?;
            if !canonical_base.is_dir() {
                return Err(DocError::NotADirectory {
                    path: canonical_base,
                });
            }
            canonical_base
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            resolve_nonexistent_dir_anchor(output_dir)?
        }
        Err(source) => {
            return Err(DocError::Io {
                path: output_dir.to_path_buf(),
                source,
            });
        }
    };

    resolve_segments_within_root(&resolved_base, &segments, Path::new(export_rel_path))
}

fn resolve_nonexistent_dir_anchor(target_dir: &Path) -> Result<PathBuf, DocError> {
    let mut missing_tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = target_dir.to_path_buf();
    loop {
        match fs::symlink_metadata(&cursor) {
            Ok(_) => {
                let canonical = fs::canonicalize(&cursor).map_err(|err| {
                    if err.kind() == std::io::ErrorKind::NotFound {
                        DocError::PathTraversal {
                            path: cursor.clone(),
                        }
                    } else {
                        DocError::Io {
                            path: cursor.clone(),
                            source: err,
                        }
                    }
                })?;
                if !canonical.is_dir() {
                    return Err(DocError::NotADirectory { path: canonical });
                }
                let mut anchored = canonical;
                for seg in missing_tail.into_iter().rev() {
                    anchored.push(seg);
                }
                return Ok(anchored);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = cursor.file_name().map(std::ffi::OsStr::to_os_string) else {
                    return Err(DocError::PathTraversal {
                        path: target_dir.to_path_buf(),
                    });
                };
                missing_tail.push(name);
                if !cursor.pop() {
                    return Err(DocError::PathTraversal {
                        path: target_dir.to_path_buf(),
                    });
                }
                if cursor.as_os_str().is_empty() {
                    cursor = PathBuf::from(".");
                }
            }
            Err(source) => {
                return Err(DocError::Io {
                    path: cursor,
                    source,
                });
            }
        }
    }
}

fn resolve_segments_within_root(
    root_dir: &Path,
    segments: &[String],
    original_rel: &Path,
) -> Result<PathBuf, DocError> {
    let mut current = root_dir.to_path_buf();
    let last_idx = segments.len().saturating_sub(1);
    let mut missing_ancestor = !root_dir.exists();
    for (idx, seg) in segments.iter().enumerate() {
        if missing_ancestor {
            current = current.join(seg);
            continue;
        }
        match verify_existing_child_within_root(&current, seg)? {
            Some(existing) => {
                if !existing.starts_with(root_dir) {
                    return Err(DocError::PathTraversal {
                        path: original_rel.to_path_buf(),
                    });
                }
                if idx < last_idx && !existing.is_dir() {
                    return Err(DocError::NotADirectory { path: existing });
                }
                current = existing;
            }
            None => {
                missing_ancestor = true;
                current = current.join(seg);
            }
        }
    }

    Ok(current)
}

/// Copies a small, complete image (`<= 25 MiB`, not a symlink) into `<project>/assets/` without
/// mutating the source file on disk, returning the probed [`SmartMedia`] record.
pub fn import_image_copy(
    project_dir: &Path,
    source_path: &Path,
    media_id: &str,
    asset_file_name: Option<&str>,
) -> Result<SmartMedia, DocError> {
    validate_no_traversal(project_dir)?;
    validate_no_traversal(source_path)?;
    validate_identifier(media_id, "media.id")?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }

    // Validate destination file name up front before opening or copying.
    let requested_name = match asset_file_name {
        Some(explicit) => validate_asset_file_name(explicit)?,
        None => {
            let inferred = source_path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or(DocError::InvalidField {
                    field: "asset_file_name",
                    reason: "source path must end with a valid UTF-8 file name",
                })?;
            validate_asset_file_name(inferred)?
        }
    };

    let CompleteImage {
        bytes,
        width,
        height,
        sha256,
    } = read_complete_image(source_path)?;
    let size_bytes = bytes.len() as u64;

    // Ensure `<project>/assets/` exists and cannot escape via symlink.
    let canonical_assets = match verify_existing_child_within_root(
        &canonical_project,
        ASSETS_DIR_NAME,
    )? {
        Some(existing) => {
            if !existing.is_dir() {
                return Err(DocError::NotADirectory { path: existing });
            }
            existing
        }
        None => {
            let assets_dir = canonical_project.join(ASSETS_DIR_NAME);
            fs::create_dir(&assets_dir).map_err(|source| DocError::Io {
                path: assets_dir.clone(),
                source,
            })?;
            fs::canonicalize(&assets_dir).map_err(|source| DocError::Io {
                path: assets_dir,
                source,
            })?
        }
    };

    // Determine final filename inside `assets/` without colliding with distinct content.
    let final_name = match verify_existing_child_within_root(&canonical_assets, &requested_name)? {
        Some(existing_path) => {
            if !existing_path.is_file() {
                return Err(DocError::InvalidImage {
                    path: existing_path,
                    reason: "existing asset path is not a regular file",
                });
            }
            let existing_sha = sha256_file(&existing_path)?;
            if existing_sha == sha256 {
                requested_name
            } else if asset_file_name.is_some() {
                return Err(DocError::InvalidField {
                    field: "asset_file_name",
                    reason: "asset name already in use with different content",
                });
            } else {
                let disambiguated = disambiguate_file_name(&requested_name, &sha256);
                match verify_existing_child_within_root(&canonical_assets, &disambiguated)? {
                    Some(existing_disambig) => {
                        if !existing_disambig.is_file() {
                            return Err(DocError::InvalidImage {
                                path: existing_disambig,
                                reason: "existing disambiguated asset path is not a regular file",
                            });
                        }
                        if sha256_file(&existing_disambig)? != sha256 {
                            return Err(DocError::InvalidField {
                                field: "asset_file_name",
                                reason: "disambiguated asset name already in use with different content",
                            });
                        }
                    }
                    None => {
                        let _ = write_atomic(&canonical_assets, &disambiguated, &bytes)?;
                    }
                }
                disambiguated
            }
        }
        None => {
            let _ = write_atomic(&canonical_assets, &requested_name, &bytes)?;
            requested_name
        }
    };

    let media = SmartMedia {
        id: media_id.to_string(),
        kind: MediaKind::Image,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("{ASSETS_DIR_NAME}/{final_name}"),
        sha256,
        size_bytes,
        width,
        height,
        duration: None,
    };
    media.validate()?;
    Ok(media)
}

pub fn validate_asset_file_name(name: &str) -> Result<String, DocError> {
    if name.trim().is_empty() {
        return Err(DocError::InvalidField {
            field: "asset_file_name",
            reason: "asset file name cannot be empty or whitespace",
        });
    }
    if name == "."
        || name == ".."
        || name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(name),
        });
    }
    let mut components = Path::new(name).components();
    let first = components.next();
    let second = components.next();
    match (first, second) {
        (Some(Component::Normal(_)), None) => Ok(name.to_string()),
        (
            Some(
                Component::ParentDir
                | Component::CurDir
                | Component::RootDir
                | Component::Prefix(_),
            ),
            _,
        )
        | (Some(Component::Normal(_)), Some(_))
        | (None, _) => Err(DocError::PathTraversal {
            path: PathBuf::from(name),
        }),
    }
}

fn disambiguate_file_name(file_name: &str, sha256: &str) -> String {
    let prefix = sha256.get(..8).unwrap_or("copy");
    match file_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}-{prefix}.{ext}")
        }
        _ => format!("{file_name}-{prefix}"),
    }
}

/// Safely probes image dimensions from bounded in-memory bytes (PNG, JPEG, BMP, WebP, GIF)
/// without panicking or unchecked indexing.
pub(crate) fn probe_image_dimensions(bytes: &[u8], path: &Path) -> Result<(u32, u32), DocError> {
    let dims = probe_png(bytes)
        .or_else(|| probe_jpeg(bytes))
        .or_else(|| probe_bmp(bytes))
        .or_else(|| probe_webp(bytes))
        .or_else(|| probe_gif(bytes));

    let Some((width, height)) = dims else {
        return Err(DocError::InvalidImage {
            path: path.to_path_buf(),
            reason: "unrecognized or corrupted image header",
        });
    };

    if width == 0 || height == 0 {
        return Err(DocError::InvalidImage {
            path: path.to_path_buf(),
            reason: "image dimensions must be non-zero",
        });
    }
    if width > MAX_CANVAS_DIMENSION || height > MAX_CANVAS_DIMENSION {
        return Err(DocError::InvalidImage {
            path: path.to_path_buf(),
            reason: "image dimensions exceed maximum supported limit",
        });
    }

    Ok((width, height))
}

fn probe_png(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.get(..8)? != PNG_SIG {
        return None;
    }
    let ihdr_len = u32::from_be_bytes(bytes.get(8..12)?.try_into().ok()?);
    if ihdr_len < 13 || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    Some((width, height))
}

fn probe_jpeg(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut i: usize = 2;
    while i < bytes.len() {
        while bytes.get(i) == Some(&0xFF) {
            i = i.checked_add(1)?;
        }
        let marker = *bytes.get(i)?;
        i = i.checked_add(1)?;
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        let len_end = i.checked_add(2)?;
        let seg_len = usize::from(u16::from_be_bytes(bytes.get(i..len_end)?.try_into().ok()?));
        if seg_len < 2 {
            return None;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof {
            if seg_len < 7 {
                return None;
            }
            let h_start = i.checked_add(3)?;
            let h_end = i.checked_add(5)?;
            let w_end = i.checked_add(7)?;
            let height = u32::from(u16::from_be_bytes(bytes.get(h_start..h_end)?.try_into().ok()?));
            let width = u32::from(u16::from_be_bytes(bytes.get(h_end..w_end)?.try_into().ok()?));
            return Some((width, height));
        }
        i = i.checked_add(seg_len)?;
    }
    None
}

fn probe_bmp(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..2)? != b"BM" {
        return None;
    }
    let dib_size = u32::from_le_bytes(bytes.get(14..18)?.try_into().ok()?);
    if dib_size < 40 {
        return None;
    }
    let w = i32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?);
    let h = i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?);
    if w <= 0 || h == 0 {
        return None;
    }
    Some((w.unsigned_abs(), h.unsigned_abs()))
}

fn probe_webp(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WEBP" {
        return None;
    }
    let chunk = bytes.get(12..16)?;
    if chunk == b"VP8X" {
        let w_minus_1 = u32::from_le_bytes([
            *bytes.get(24)?,
            *bytes.get(25)?,
            *bytes.get(26)?,
            0,
        ]);
        let h_minus_1 = u32::from_le_bytes([
            *bytes.get(27)?,
            *bytes.get(28)?,
            *bytes.get(29)?,
            0,
        ]);
        return Some((w_minus_1.checked_add(1)?, h_minus_1.checked_add(1)?));
    }
    if chunk == b"VP8 " {
        if bytes.get(23..26)? != [0x9D, 0x01, 0x2A] {
            return None;
        }
        let w = u32::from(u16::from_le_bytes(bytes.get(26..28)?.try_into().ok()?) & 0x3FFF);
        let h = u32::from(u16::from_le_bytes(bytes.get(28..30)?.try_into().ok()?) & 0x3FFF);
        return Some((w, h));
    }
    if chunk == b"VP8L" {
        if bytes.get(20) != Some(&0x2F) {
            return None;
        }
        let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
        let w = (bits & 0x3FFF).checked_add(1)?;
        let h = ((bits >> 14) & 0x3FFF).checked_add(1)?;
        return Some((w, h));
    }
    None
}

fn probe_gif(bytes: &[u8]) -> Option<(u32, u32)> {
    let header = bytes.get(..6)?;
    if header != b"GIF87a" && header != b"GIF89a" {
        return None;
    }
    let w = u32::from(u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?));
    let h = u32::from(u16::from_le_bytes(bytes.get(8..10)?.try_into().ok()?));
    Some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_standard_vector() {
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn probe_rejects_zero_dimension_png() {
        let mut fake = Vec::new();
        fake.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        fake.extend_from_slice(&13u32.to_be_bytes());
        fake.extend_from_slice(b"IHDR");
        fake.extend_from_slice(&0u32.to_be_bytes());
        fake.extend_from_slice(&16u32.to_be_bytes());
        assert!(probe_image_dimensions(&fake, Path::new("zero.png")).is_err());
    }

    #[test]
    fn explicit_asset_name_collision_with_different_content_fails_without_overwriting() {
        use crate::project::init_project_in_dir;
        use tempfile::TempDir;

        fn minimal_png(width: u32, height: u32) -> Vec<u8> {
            const CRC: [u8; 4] = [0; 4];
            let mut png = Vec::new();
            png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            png.extend_from_slice(&13u32.to_be_bytes());
            png.extend_from_slice(b"IHDR");
            png.extend_from_slice(&width.to_be_bytes());
            png.extend_from_slice(&height.to_be_bytes());
            png.extend_from_slice(&[8, 6, 0, 0, 0]);
            png.extend_from_slice(&CRC);
            png.extend_from_slice(&1u32.to_be_bytes());
            png.extend_from_slice(b"IDAT\0");
            png.extend_from_slice(&CRC);
            png.extend_from_slice(&0u32.to_be_bytes());
            png.extend_from_slice(b"IEND");
            png.extend_from_slice(&CRC);
            png
        }

        let tmp = TempDir::new().expect("tempdir");
        let (project_dir, _) =
            init_project_in_dir(&tmp.path().join("proj"), "Collision", "2026-12-15T10:00:00Z")
                .expect("init");

        let img_a = tmp.path().join("a.png");
        let img_b = tmp.path().join("b.png");
        let bytes_a = minimal_png(16, 16);
        let bytes_b = minimal_png(32, 24);
        fs::write(&img_a, &bytes_a).expect("write a");
        fs::write(&img_b, &bytes_b).expect("write b");

        let first = import_image_copy(&project_dir, &img_a, "media-a", Some("hero.png"))
            .expect("import a");
        assert_eq!(first.asset_path, "assets/hero.png");

        // Same content with the same explicit name reuses the asset idempotently.
        let same = import_image_copy(&project_dir, &img_a, "media-a-dup", Some("hero.png"))
            .expect("re-import identical bytes");
        assert_eq!(same.asset_path, "assets/hero.png");
        assert_eq!(same.sha256, first.sha256);

        // Different content with the same explicit name must fail and preserve original bytes.
        let err = import_image_copy(&project_dir, &img_b, "media-b", Some("hero.png"))
            .expect_err("explicit name collision with different content must be rejected");
        assert!(matches!(
            err,
            DocError::InvalidField {
                field: "asset_file_name",
                ..
            }
        ));
        assert_eq!(
            fs::read(project_dir.join("assets").join("hero.png")).expect("read hero.png"),
            bytes_a,
            "original copied asset must remain intact on collision"
        );

        // Inferred name collision disambiguates non-destructively while keeping original intact.
        let img_a2_dir = tmp.path().join("other");
        fs::create_dir_all(&img_a2_dir).expect("mkdir");
        let img_b_same_name = img_a2_dir.join("hero.png");
        fs::write(&img_b_same_name, &bytes_b).expect("write b as hero.png");
        let disambiguated = import_image_copy(&project_dir, &img_b_same_name, "media-b2", None)
            .expect("inferred name collision disambiguates");
        assert_ne!(disambiguated.asset_path, "assets/hero.png");
        assert_eq!(
            fs::read(project_dir.join("assets").join("hero.png")).expect("read original"),
            bytes_a
        );
        assert_eq!(
            fs::read(project_dir.join(&disambiguated.asset_path)).expect("read disambiguated"),
            bytes_b
        );
    }

    #[test]
    fn format_export_page_rel_path_rejects_empty_stems_and_handles_padding() {
        for bad in [".png", ".jpg", ".webp", ".pdf", "sub/.png"] {
            assert!(
                matches!(
                    format_export_page_rel_path(bad, ExportFormat::Png, 0, 1),
                    Err(DocError::PathTraversal { .. })
                ),
                "expected PathTraversal for single-page `{bad}`"
            );
            assert!(
                matches!(
                    format_export_page_rel_path(bad, ExportFormat::Pdf, 0, 3),
                    Err(DocError::PathTraversal { .. })
                ),
                "expected PathTraversal for pdf `{bad}`"
            );
        }
        assert_eq!(
            format_export_page_rel_path("carousel", ExportFormat::Pdf, 0, 3).expect("pdf default"),
            "carousel.pdf"
        );
        assert_eq!(
            format_export_page_rel_path("deck", ExportFormat::Jpg, 99, 100).expect("3-digit pad"),
            "deck-page-100.jpg"
        );
        assert_eq!(
            format_export_page_rel_path("deck", ExportFormat::Jpg, 0, 100).expect("3-digit pad 1"),
            "deck-page-001.jpg"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_export_path_in_dir_rejects_dangling_symlink_as_path_traversal() {
        use std::os::unix::fs::symlink;
        use tempfile::TempDir;

        let tmp = TempDir::new().expect("tempdir");
        let dangling = tmp.path().join("dangling-out");
        symlink(tmp.path().join("does-not-exist"), &dangling).expect("dangling symlink");

        let err = resolve_export_path_in_dir(&dangling, "deck.pdf")
            .expect_err("dangling symlink output_dir must be rejected");
        assert!(matches!(err, DocError::PathTraversal { .. }));

        let nested_under_dangling = dangling.join("sub");
        let err_nested = resolve_export_path_in_dir(&nested_under_dangling, "deck.pdf")
            .expect_err("nested path under dangling symlink must be rejected");
        assert!(matches!(err_nested, DocError::PathTraversal { .. }));
    }
}

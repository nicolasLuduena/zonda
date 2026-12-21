use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder, ImageFormat, ImageReader, Limits};
use zonda_acp::TurnSnapshotContext;
use zonda_doc::{
    CompositionKind, DocError, INTERNALS_DIR_NAME, LayerKind, MAX_CANVAS_DIMENSION,
    MAX_COPY_IMPORT_BYTES, MediaKind, Project, resolve_smart_media_path,
};
use zonda_proto::{InpaintApplyMode, InpaintEditRequest, InpaintMask, InpaintMode};

use crate::error::DaemonError;
use crate::media_job::allocate_checked_cache_temp_path;

/// Subdirectory under `<project>/.zonda/cache/` storing temporary rasterized inpaint masks.
pub const INPAINT_MASKS_CACHE_SUBDIR: &str = "inpaint_masks";

/// Canonical placeholder / provenance parameter keys for `inpaint_edit` jobs.
pub(crate) const PARAM_MASK_PATH: &str = "mask_path";
pub(crate) const PARAM_PROMPT: &str = "prompt";
pub(crate) const PARAM_MODE: &str = "mode";
pub(crate) const PARAM_SEED: &str = "seed";
pub(crate) const PROV_SOURCE_ASSET_ID: &str = "source_asset_id";
pub(crate) const PROV_APPLY_MODE: &str = "apply_mode";
pub(crate) const PROV_MASK_KIND: &str = "mask_kind";

const CACHE_DIR_NAME: &str = "cache";
const MAX_IMAGE_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;

/// Resolved static Image Layer coordinates targeted by an `inpaint_edit` operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InpaintLayerTarget {
    pub composition_id: String,
    pub page_id: String,
    pub layer_id: String,
}

/// Validated source image path and optional target Image Layer metadata resolved in memory under
/// the short session lock (before any disk I/O).
#[derive(Debug, Clone)]
pub(crate) struct ResolvedInpaintTargetMeta {
    pub source_asset_id: String,
    pub source_image_path: PathBuf,
    pub layer_target: Option<InpaintLayerTarget>,
}

/// RAII handle to a daemon-created temporary mask PNG under `<project>/.zonda/cache/inpaint_masks/`
/// that is removed automatically on drop (success, failure, or cancellation).
pub(crate) struct TempInpaintMaskGuard {
    path: PathBuf,
}

impl TempInpaintMaskGuard {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempInpaintMaskGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Structured context attached to an `inpaint_edit` asynchronous Media Job.
pub(crate) struct InpaintJobContext {
    pub mode: InpaintMode,
    pub apply_mode: InpaintApplyMode,
    pub source_asset_id: String,
    pub source_width: u32,
    pub source_height: u32,
    pub mask: InpaintMask,
    pub prefetched_cache_mask_bytes: Option<Vec<u8>>,
    pub sanitized_prompt: Option<String>,
    pub seed: Option<u64>,
    pub mask_kind: &'static str,
    pub layer_target: Option<InpaintLayerTarget>,
    pub turn_context: Option<TurnSnapshotContext>,
}

fn bounded_image_limits(max_width: u32, max_height: u32) -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(max_width);
    limits.max_image_height = Some(max_height);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);
    limits
}

/// Opens a regular non-symlink file using `O_NOFOLLOW` on Unix to close symlink TOCTOU races.
fn open_regular_file_nofollow(path: &Path) -> Result<(File, fs::Metadata), DaemonError> {
    let lstat = fs::symlink_metadata(path).map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if lstat.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: path.to_path_buf(),
        }));
    }
    if !lstat.is_file() {
        return Err(DaemonError::NotAFile {
            path: path.to_path_buf(),
        });
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path).map_err(|source| {
        #[cfg(unix)]
        if source.raw_os_error() == Some(libc::ELOOP) {
            return DaemonError::Doc(DocError::PathTraversal {
                path: path.to_path_buf(),
            });
        }
        DaemonError::Io {
            path: path.to_path_buf(),
            source,
        }
    })?;
    let meta = file.metadata().map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() {
        return Err(DaemonError::NotAFile {
            path: path.to_path_buf(),
        });
    }
    Ok((file, meta))
}

fn read_regular_file_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>, DaemonError> {
    let (file, meta) = open_regular_file_nofollow(path)?;
    if meta.len() > max_bytes {
        return Err(DaemonError::PayloadTooLarge {
            actual: usize::try_from(meta.len()).unwrap_or(usize::MAX),
            max: usize::try_from(max_bytes).unwrap_or(usize::MAX),
        });
    }

    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut bytes)
        .map_err(|source| DaemonError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() as u64 > max_bytes {
        return Err(DaemonError::PayloadTooLarge {
            actual: bytes.len(),
            max: usize::try_from(max_bytes).unwrap_or(usize::MAX),
        });
    }
    Ok(bytes)
}

fn encode_grayscale_png_deterministic(
    width: u32,
    height: u32,
    pixels: &[u8],
) -> Result<Vec<u8>, DaemonError> {
    let mut out = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Default, FilterType::Adaptive);
    encoder
        .write_image(pixels, width, height, ColorType::L8.into())
        .map_err(|err| DaemonError::Transport {
            reason: format!("failed to encode grayscale inpaint mask PNG: {err}"),
        })?;
    Ok(out)
}

fn point_to_segment_dist_sq(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let abx = bx - ax;
    let aby = by - ay;
    let ab_len_sq = abx * abx + aby * aby;
    if ab_len_sq <= 1e-12 {
        let dx = px - ax;
        let dy = py - ay;
        return dx * dx + dy * dy;
    }
    let t = (((px - ax) * abx + (py - ay) * aby) / ab_len_sq).clamp(0.0, 1.0);
    let cx = ax + t * abx;
    let cy = ay + t * aby;
    let dx = px - cx;
    let dy = py - cy;
    dx * dx + dy * dy
}

/// Precomputed brush capsule geometry for row-by-row merged-interval scanline rasterization.
#[derive(Debug, Clone, Copy)]
struct BrushCapsule {
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    r: f64,
    r_sq: f64,
    abx: f64,
    aby: f64,
    ab_len_sq: f64,
    inv_aby: f64,
    slab_half_w: f64,
    inv_abx: f64,
    y_min: u32,
    y_max: u32,
}

impl BrushCapsule {
    fn new(start: (f64, f64), end: (f64, f64), radius_px: f64, height: u32) -> Option<Self> {
        let (ax, ay) = start;
        let (bx, by) = end;
        let min_y_f = (ay.min(by) - radius_px).floor();
        let max_y_f = (ay.max(by) + radius_px).ceil();
        if max_y_f < 0.0 || min_y_f >= f64::from(height) {
            return None;
        }
        let max_h = i64::from(height) - 1;
        let y_min = (min_y_f as i64).clamp(0, max_h) as u32;
        let y_max = (max_y_f as i64).clamp(0, max_h) as u32;
        let abx = bx - ax;
        let aby = by - ay;
        let ab_len_sq = abx * abx + aby * aby;
        let (inv_aby, slab_half_w) = if ab_len_sq > 1e-12 && aby.abs() > 1e-9 {
            (1.0 / aby, radius_px * ab_len_sq.sqrt() / aby.abs())
        } else {
            (0.0, 0.0)
        };
        let inv_abx = if ab_len_sq > 1e-12 && abx.abs() > 1e-9 {
            1.0 / abx
        } else {
            0.0
        };
        Some(Self {
            ax,
            ay,
            bx,
            by,
            r: radius_px,
            r_sq: radius_px * radius_px,
            abx,
            aby,
            ab_len_sq,
            inv_aby,
            slab_half_w,
            inv_abx,
            y_min,
            y_max,
        })
    }

    /// Computes the exact real `px` interval `[x_lo, x_hi]` where horizontal scanline `y = py`
    /// intersects this convex capsule `dist((px, py), segment AB) <= r`.
    #[inline]
    fn row_real_x_bounds(&self, py: f64) -> Option<(f64, f64)> {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;

        // 1. Endpoint disk centered at A.
        let dy_a = py - self.ay;
        let rem_a = self.r_sq - dy_a * dy_a;
        if rem_a >= 0.0 {
            let dx = rem_a.sqrt();
            lo = self.ax - dx;
            hi = self.ax + dx;
        }

        // 2. Endpoint disk centered at B.
        let dy_b = py - self.by;
        let rem_b = self.r_sq - dy_b * dy_b;
        if rem_b >= 0.0 {
            let dx = rem_b.sqrt();
            let a = self.bx - dx;
            let b = self.bx + dx;
            if a < lo {
                lo = a;
            }
            if b > hi {
                hi = b;
            }
        }

        // 3. Oriented slab between A and B of half-width `r`.
        if self.ab_len_sq > 1e-12 {
            let (strip_lo, strip_hi) = if self.inv_aby != 0.0 {
                let x_center = self.ax + dy_a * (self.abx * self.inv_aby);
                (x_center - self.slab_half_w, x_center + self.slab_half_w)
            } else if dy_a.abs() <= self.r {
                (f64::NEG_INFINITY, f64::INFINITY)
            } else {
                (f64::INFINITY, f64::NEG_INFINITY)
            };

            if strip_lo <= strip_hi {
                let l = dy_a * self.aby;
                let (proj_lo, proj_hi) = if self.abx > 1e-9 {
                    (
                        self.ax - l * self.inv_abx,
                        self.ax + (self.ab_len_sq - l) * self.inv_abx,
                    )
                } else if self.abx < -1e-9 {
                    (
                        self.ax + (self.ab_len_sq - l) * self.inv_abx,
                        self.ax - l * self.inv_abx,
                    )
                } else if l >= 0.0 && l <= self.ab_len_sq {
                    (f64::NEG_INFINITY, f64::INFINITY)
                } else {
                    (f64::INFINITY, f64::NEG_INFINITY)
                };

                let slab_lo = strip_lo.max(proj_lo);
                let slab_hi = strip_hi.min(proj_hi);
                if slab_lo <= slab_hi {
                    if slab_lo < lo {
                        lo = slab_lo;
                    }
                    if slab_hi > hi {
                        hi = slab_hi;
                    }
                }
            }
        }

        if lo <= hi && lo.is_finite() && hi.is_finite() {
            Some((lo, hi))
        } else {
            None
        }
    }

    /// Computes the exact inclusive integer pixel span `(x_start, x_end)` covered by this capsule
    /// on row `y` (bit-for-bit identical to `point_to_segment_dist_sq(x + 0.5, y + 0.5, ...) <= r_sq`).
    #[inline]
    fn row_pixel_span(&self, py: f64, width: u32) -> Option<(u32, u32)> {
        let (x_lo, x_hi) = self.row_real_x_bounds(py)?;
        let max_x = i64::from(width) - 1;
        let lo_f = (x_lo - 0.5).ceil();
        let hi_f = (x_hi - 0.5).floor();
        if hi_f < -1.0 || lo_f > f64::from(width) {
            return None;
        }
        let mut x0 = (lo_f as i64).clamp(0, max_x) as u32;
        let mut x1 = (hi_f as i64).clamp(0, max_x) as u32;

        // Refine boundary pixels by at most 1 pixel for exact floating-point parity.
        while x0 > 0
            && point_to_segment_dist_sq(
                f64::from(x0 - 1) + 0.5,
                py,
                self.ax,
                self.ay,
                self.bx,
                self.by,
            ) <= self.r_sq
        {
            x0 -= 1;
        }
        while x0 <= x1
            && point_to_segment_dist_sq(
                f64::from(x0) + 0.5,
                py,
                self.ax,
                self.ay,
                self.bx,
                self.by,
            ) > self.r_sq
        {
            x0 += 1;
        }
        if x0 > x1 {
            return None;
        }
        while x1 + 1 < width
            && point_to_segment_dist_sq(
                f64::from(x1 + 1) + 0.5,
                py,
                self.ax,
                self.ay,
                self.bx,
                self.by,
            ) <= self.r_sq
        {
            x1 += 1;
        }
        while x1 >= x0
            && point_to_segment_dist_sq(
                f64::from(x1) + 0.5,
                py,
                self.ax,
                self.ay,
                self.bx,
                self.by,
            ) > self.r_sq
        {
            if x1 == 0 {
                return None;
            }
            x1 -= 1;
        }
        if x0 <= x1 { Some((x0, x1)) } else { None }
    }
}

/// Rasterizes a deduplicated set of [`BrushCapsule`]s using a row-by-row merged-interval scanline
/// sweep so every pixel is written at most once via `slice::fill(255)` (`O(pixels + segments * rows_hit)`).
fn rasterize_capsules_scanline(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    mut capsules: Vec<BrushCapsule>,
    cancelled: &AtomicBool,
) -> Result<(), DaemonError> {
    if capsules.is_empty() {
        return Ok(());
    }
    capsules.sort_unstable_by_key(|c| c.y_min);

    let w_usize = width as usize;
    let max_x = width.saturating_sub(1);
    let mut active: Vec<usize> = Vec::with_capacity(capsules.len().min(256));
    let mut spans: Vec<(u32, u32)> = Vec::with_capacity(capsules.len().min(256));
    let mut next_idx = 0usize;

    for y in 0..height {
        if (y & 0xF) == 0 && cancelled.load(Ordering::Relaxed) {
            return Err(DaemonError::MediaJobCancelled);
        }
        while let Some(cap) = capsules.get(next_idx) {
            if cap.y_min <= y {
                active.push(next_idx);
                next_idx += 1;
            } else {
                break;
            }
        }
        active.retain(|&idx| capsules.get(idx).is_some_and(|c| c.y_max >= y));
        if active.is_empty() {
            continue;
        }

        let py = f64::from(y) + 0.5;
        let row_offset = (y as usize).saturating_mul(w_usize);
        spans.clear();
        let mut full_row = false;
        for &idx in &active {
            let Some(cap) = capsules.get(idx) else {
                continue;
            };
            let Some((s, e)) = cap.row_pixel_span(py, width) else {
                continue;
            };
            if s == 0 && e == max_x {
                full_row = true;
                break;
            }
            if let Some(last) = spans.last_mut()
                && s <= last.1.saturating_add(1)
                && e.saturating_add(1) >= last.0
            {
                if s < last.0 {
                    last.0 = s;
                }
                if e > last.1 {
                    last.1 = e;
                }
                if last.0 == 0 && last.1 == max_x {
                    full_row = true;
                    break;
                }
                continue;
            }
            spans.push((s, e));
        }

        if full_row {
            if let Some(row_slice) = pixels.get_mut(row_offset..row_offset.saturating_add(w_usize))
            {
                row_slice.fill(255);
            }
            continue;
        }
        if spans.is_empty() {
            continue;
        }
        if spans.len() > 1 {
            spans.sort_unstable_by_key(|&(s, _)| s);
        }
        let mut span_iter = spans.iter().copied();
        if let Some((mut cur_s, mut cur_e)) = span_iter.next() {
            for (s, e) in span_iter {
                if s <= cur_e.saturating_add(1) {
                    if e > cur_e {
                        cur_e = e;
                    }
                } else {
                    let start = row_offset.saturating_add(cur_s as usize);
                    let end = row_offset.saturating_add(cur_e as usize).saturating_add(1);
                    if let Some(slice) = pixels.get_mut(start..end) {
                        slice.fill(255);
                    }
                    cur_s = s;
                    cur_e = e;
                }
            }
            let start = row_offset.saturating_add(cur_s as usize);
            let end = row_offset.saturating_add(cur_e as usize).saturating_add(1);
            if let Some(slice) = pixels.get_mut(start..end) {
                slice.fill(255);
            }
        }
    }
    Ok(())
}

fn resolve_checked_cache_mask_file(
    project_dir: &Path,
    relative_mask_path: &str,
) -> Result<PathBuf, DaemonError> {
    let proj_meta = fs::symlink_metadata(project_dir).map_err(|source| DaemonError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if proj_meta.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: project_dir.to_path_buf(),
        }));
    }
    if !proj_meta.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory {
            path: project_dir.to_path_buf(),
        }));
    }
    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DaemonError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;

    let expected_prefix = format!("{INTERNALS_DIR_NAME}/{CACHE_DIR_NAME}/");
    let Some(rel_under_cache) = relative_mask_path.strip_prefix(&expected_prefix) else {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "cache_mask_path must reside strictly under .zonda/cache/",
        });
    };

    let internals_dir = canonical_project.join(INTERNALS_DIR_NAME);
    let internals_meta = fs::symlink_metadata(&internals_dir).map_err(|source| DaemonError::Io {
        path: internals_dir.clone(),
        source,
    })?;
    if internals_meta.file_type().is_symlink() || !internals_meta.is_dir() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: internals_dir,
        }));
    }

    let cache_dir = internals_dir.join(CACHE_DIR_NAME);
    let cache_meta = fs::symlink_metadata(&cache_dir).map_err(|source| DaemonError::Io {
        path: cache_dir.clone(),
        source,
    })?;
    if cache_meta.file_type().is_symlink() || !cache_meta.is_dir() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: cache_dir,
        }));
    }
    let canonical_cache = fs::canonicalize(&cache_dir).map_err(|source| DaemonError::Io {
        path: cache_dir,
        source,
    })?;

    let mut current = canonical_cache.clone();
    let segments: Vec<&str> = rel_under_cache.split('/').collect();
    for (idx, seg) in segments.iter().enumerate() {
        current = current.join(seg);
        let meta = fs::symlink_metadata(&current).map_err(|source| DaemonError::Io {
            path: current.clone(),
            source,
        })?;
        if meta.file_type().is_symlink() {
            return Err(DaemonError::Doc(DocError::PathTraversal { path: current }));
        }
        let is_last = idx + 1 == segments.len();
        if is_last {
            if !meta.is_file() {
                return Err(DaemonError::NotAFile { path: current });
            }
        } else if !meta.is_dir() {
            return Err(DaemonError::Doc(DocError::NotADirectory { path: current }));
        }
    }

    let canonical_file = fs::canonicalize(&current).map_err(|source| DaemonError::Io {
        path: current,
        source,
    })?;
    if !canonical_file.starts_with(&canonical_cache) {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: canonical_file,
        }));
    }
    Ok(canonical_file)
}

fn validate_png_mask_bytes(
    bytes: &[u8],
    expected_width: u32,
    expected_height: u32,
) -> Result<(), DaemonError> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "cache_mask_path does not contain a valid PNG signature",
        });
    }
    // Check PNG header dimensions BEFORE allocating pixel buffers to prevent decompression bombs.
    let mut header_reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    header_reader.limits(bounded_image_limits(expected_width, expected_height));
    let (w, h) = header_reader
        .into_dimensions()
        .map_err(|_| DaemonError::InvalidMediaToolRequest {
            reason: "cache_mask_path dimensions exceed expected bounds or PNG header is invalid",
        })?;
    if w != expected_width || h != expected_height {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "cache_mask_path dimensions do not match source image dimensions",
        });
    }

    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    reader.limits(bounded_image_limits(expected_width, expected_height));
    let decoded = reader.decode().map_err(|_| DaemonError::InvalidMediaToolRequest {
        reason: "cache_mask_path could not be decoded as a bounded PNG image",
    })?;
    if decoded.width() != expected_width || decoded.height() != expected_height {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "cache_mask_path dimensions do not match source image dimensions",
        });
    }
    Ok(())
}

/// Validates and reads a caller-provided `.zonda/cache/**/*.png` mask file without following symlinks.
pub(crate) fn read_checked_cache_mask(
    project_dir: &Path,
    relative_mask_path: &str,
    expected_width: u32,
    expected_height: u32,
) -> Result<Vec<u8>, DaemonError> {
    let canonical_file = resolve_checked_cache_mask_file(project_dir, relative_mask_path)?;
    let bytes = read_regular_file_bounded(&canonical_file, MAX_COPY_IMPORT_BYTES)?;
    validate_png_mask_bytes(&bytes, expected_width, expected_height)?;
    Ok(bytes)
}

/// Deterministically rasterizes [`InpaintMask::NormalizedRects`] or [`InpaintMask::BrushStrokes`]
/// into an 8-bit grayscale PNG (`255` = edit region, `0` = preserve) matching `(width, height)`,
/// or strictly validates and returns the PNG bytes of [`InpaintMask::CacheMaskPath`] inside
/// `<project_dir>/.zonda/cache/`.
pub fn rasterize_inpaint_mask_png(
    mask: &InpaintMask,
    width: u32,
    height: u32,
    project_dir: &Path,
) -> Result<Vec<u8>, DaemonError> {
    let never_cancelled = AtomicBool::new(false);
    rasterize_inpaint_mask_png_cancellable(mask, width, height, project_dir, &never_cancelled)
}

/// Cancellable variant of [`rasterize_inpaint_mask_png`] that aborts promptly with
/// [`DaemonError::MediaJobCancelled`] when `cancelled` becomes `true`.
pub fn rasterize_inpaint_mask_png_cancellable(
    mask: &InpaintMask,
    width: u32,
    height: u32,
    project_dir: &Path,
    cancelled: &AtomicBool,
) -> Result<Vec<u8>, DaemonError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(DaemonError::MediaJobCancelled);
    }
    if width == 0
        || height == 0
        || width > MAX_CANVAS_DIMENSION
        || height > MAX_CANVAS_DIMENSION
    {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint mask dimensions must be within 1..=MAX_CANVAS_DIMENSION",
        });
    }
    mask.validate()?;

    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint mask pixel count overflowed",
        })?;
    if (pixel_count as u64) > MAX_IMAGE_DECODE_ALLOC_BYTES {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint mask exceeds maximum memory allocation bound",
        });
    }

    match mask {
        InpaintMask::NormalizedRects { rects } => {
            let mut pixels = vec![0u8; pixel_count];
            let w_usize = width as usize;
            let w_f = f64::from(width);
            let h_f = f64::from(height);
            for rect in rects {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(DaemonError::MediaJobCancelled);
                }
                let x0 = ((f64::from(rect.x) * w_f).floor() as i64)
                    .clamp(0, i64::from(width.saturating_sub(1))) as u32;
                let y0 = ((f64::from(rect.y) * h_f).floor() as i64)
                    .clamp(0, i64::from(height.saturating_sub(1))) as u32;
                let x1_raw = ((f64::from(rect.x) + f64::from(rect.width)) * w_f).ceil() as i64;
                let y1_raw = ((f64::from(rect.y) + f64::from(rect.height)) * h_f).ceil() as i64;
                let x1 = x1_raw.clamp(i64::from(x0) + 1, i64::from(width)) as u32;
                let y1 = y1_raw.clamp(i64::from(y0) + 1, i64::from(height)) as u32;

                for y in y0..y1 {
                    let row_start = (y as usize)
                        .saturating_mul(w_usize)
                        .saturating_add(x0 as usize);
                    let row_end = (y as usize)
                        .saturating_mul(w_usize)
                        .saturating_add(x1 as usize);
                    if let Some(slice) = pixels.get_mut(row_start..row_end) {
                        slice.fill(255);
                    }
                }
            }
            if cancelled.load(Ordering::Relaxed) {
                return Err(DaemonError::MediaJobCancelled);
            }
            encode_grayscale_png_deterministic(width, height, &pixels)
        }
        InpaintMask::BrushStrokes { strokes } => {
            let mut pixels = vec![0u8; pixel_count];
            let w_f = f64::from(width);
            let h_f = f64::from(height);
            let min_dim = f64::from(width.min(height));

            // Collect globally deduplicated capsules across all strokes before scanning rows.
            let mut seen_capsules: HashSet<[u64; 5]> = HashSet::new();
            let mut capsules: Vec<BrushCapsule> = Vec::new();

            for stroke in strokes {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(DaemonError::MediaJobCancelled);
                }
                let radius_px = (f64::from(stroke.radius) * min_dim).max(1.0);
                let r_bits = radius_px.to_bits();
                if stroke.points.len() == 1 {
                    if let Some(pt) = stroke.points.first() {
                        let cx = f64::from(pt.x) * w_f;
                        let cy = f64::from(pt.y) * h_f;
                        let key = [r_bits, cx.to_bits(), cy.to_bits(), cx.to_bits(), cy.to_bits()];
                        if seen_capsules.insert(key)
                            && let Some(cap) = BrushCapsule::new((cx, cy), (cx, cy), radius_px, height)
                        {
                            capsules.push(cap);
                        }
                    }
                } else {
                    for pair in stroke.points.windows(2) {
                        if let (Some(a), Some(b)) = (pair.first(), pair.get(1)) {
                            let ax = f64::from(a.x) * w_f;
                            let ay = f64::from(a.y) * h_f;
                            let bx = f64::from(b.x) * w_f;
                            let by = f64::from(b.y) * h_f;
                            let ak = (ax.to_bits(), ay.to_bits());
                            let bk = (bx.to_bits(), by.to_bits());
                            let ((x0, y0), (x1, y1)) = if ak <= bk { (ak, bk) } else { (bk, ak) };
                            if seen_capsules.insert([r_bits, x0, y0, x1, y1])
                                && let Some(cap) =
                                    BrushCapsule::new((ax, ay), (bx, by), radius_px, height)
                            {
                                capsules.push(cap);
                            }
                        }
                    }
                }
            }

            rasterize_capsules_scanline(&mut pixels, width, height, capsules, cancelled)?;
            if cancelled.load(Ordering::Relaxed) {
                return Err(DaemonError::MediaJobCancelled);
            }
            encode_grayscale_png_deterministic(width, height, &pixels)
        }
        InpaintMask::CacheMaskPath { path } => {
            read_checked_cache_mask(project_dir, path, width, height)
        }
    }
}

/// Atomically creates a brand-new private file without following symlinks (`O_EXCL | O_NOFOLLOW`
/// on Unix) and writes `bytes` into it.
fn write_new_file_exclusive_nofollow(path: &Path, bytes: &[u8]) -> Result<(), DaemonError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
        opts.mode(0o600);
    }
    let mut file = opts.open(path).map_err(|source| {
        #[cfg(unix)]
        if source.raw_os_error() == Some(libc::ELOOP) {
            return DaemonError::Doc(DocError::PathTraversal {
                path: path.to_path_buf(),
            });
        }
        DaemonError::Io {
            path: path.to_path_buf(),
            source,
        }
    })?;
    file.write_all(bytes).map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

/// Materializes an [`InpaintMask`] (or pre-validated `CacheMaskPath` bytes, moved without cloning)
/// into a private daemon-managed temp PNG strictly under
/// `<canonical_project_dir>/.zonda/cache/inpaint_masks/`.
///
/// Writing even `CacheMaskPath` bytes to a private temp file closes any TOCTOU swap window on the
/// caller's file while guaranteeing the caller's original `.zonda/cache/` mask is never mutated
/// or deleted on drop.
pub(crate) fn materialize_inpaint_mask_temp_file(
    mask: &InpaintMask,
    prefetched_cache_mask_bytes: Option<Vec<u8>>,
    width: u32,
    height: u32,
    canonical_project_dir: &Path,
    cancelled: &AtomicBool,
) -> Result<TempInpaintMaskGuard, DaemonError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(DaemonError::MediaJobCancelled);
    }
    let png_bytes = match (mask, prefetched_cache_mask_bytes) {
        (InpaintMask::CacheMaskPath { .. }, Some(prefetched)) => prefetched,
        _ => rasterize_inpaint_mask_png_cancellable(
            mask,
            width,
            height,
            canonical_project_dir,
            cancelled,
        )?,
    };

    if cancelled.load(Ordering::Relaxed) {
        return Err(DaemonError::MediaJobCancelled);
    }

    let mask_path = allocate_checked_cache_temp_path(
        canonical_project_dir,
        INPAINT_MASKS_CACHE_SUBDIR,
        "mask",
        "png",
    )?;
    write_new_file_exclusive_nofollow(&mask_path, &png_bytes)?;
    Ok(TempInpaintMaskGuard { path: mask_path })
}

/// Strictly read-only, header-only streaming probe of a source image's pixel dimensions
/// (`1..=MAX_CANVAS_DIMENSION`), avoiding reading multi-megabyte files into RAM.
pub(crate) fn probe_image_dimensions_bounded(path: &Path) -> Result<(u32, u32), DaemonError> {
    let (file, meta) = open_regular_file_nofollow(path)?;
    if meta.len() == 0 || meta.len() > MAX_COPY_IMPORT_BYTES {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "source image byte size is empty or exceeds maximum allowed size",
        });
    }
    let mut reader = ImageReader::new(BufReader::new(file))
        .with_guessed_format()
        .map_err(|_| DaemonError::InvalidMediaToolRequest {
            reason: "source image format could not be detected",
        })?;
    reader.limits(bounded_image_limits(
        MAX_CANVAS_DIMENSION,
        MAX_CANVAS_DIMENSION,
    ));
    let (w, h) = reader
        .into_dimensions()
        .map_err(|_| DaemonError::InvalidMediaToolRequest {
            reason: "source image dimensions could not be read",
        })?;
    if w == 0 || h == 0 || w > MAX_CANVAS_DIMENSION || h > MAX_CANVAS_DIMENSION {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "source image dimensions exceed allowed bounds",
        });
    }
    Ok((w, h))
}

/// Validates an edited image artifact produced by an `inpaint_edit` tool before importing it into
/// `<project>/assets/`. Accepts only valid PNG, JPEG, or WebP images within dimension & byte limits.
pub(crate) fn validate_inpaint_output_image(path: &Path) -> Result<(u32, u32), DaemonError> {
    let bytes = read_regular_file_bounded(path, MAX_COPY_IMPORT_BYTES)?;
    if bytes.is_empty() {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint_edit tool produced an empty image artifact",
        });
    }
    let mut reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|_| DaemonError::InvalidMediaToolRequest {
            reason: "inpaint_edit tool output is not a valid image format",
        })?;
    let Some(format) = reader.format() else {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint_edit tool output format could not be identified (expected PNG, JPEG, or WebP)",
        });
    };
    match format {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP => {}
        _ => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "inpaint_edit tool output must be PNG, JPEG, or WebP",
            });
        }
    }
    let mut header_reader = ImageReader::with_format(Cursor::new(&bytes), format);
    header_reader.limits(bounded_image_limits(
        MAX_CANVAS_DIMENSION,
        MAX_CANVAS_DIMENSION,
    ));
    let (hdr_w, hdr_h) =
        header_reader
            .into_dimensions()
            .map_err(|_| DaemonError::InvalidMediaToolRequest {
                reason: "inpaint_edit tool output image header dimensions exceed allowed bounds",
            })?;
    if hdr_w == 0 || hdr_h == 0 || hdr_w > MAX_CANVAS_DIMENSION || hdr_h > MAX_CANVAS_DIMENSION {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint_edit tool output image dimensions exceed allowed bounds",
        });
    }
    reader.limits(bounded_image_limits(
        MAX_CANVAS_DIMENSION,
        MAX_CANVAS_DIMENSION,
    ));
    let decoded = reader
        .decode()
        .map_err(|_| DaemonError::InvalidMediaToolRequest {
            reason: "inpaint_edit tool output failed bounded image decoding",
        })?;
    let (w, h) = (decoded.width(), decoded.height());
    if w == 0 || h == 0 || w > MAX_CANVAS_DIMENSION || h > MAX_CANVAS_DIMENSION {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint_edit tool output image dimensions exceed allowed bounds",
        });
    }
    Ok((w, h))
}

/// Resolves and validates the source Image Smart Media asset and optional target static Image Layer
/// metadata in memory (no image disk I/O under `session_lock`).
pub(crate) fn resolve_inpaint_target_metadata(
    canonical_dir: &Path,
    project: &Project,
    req: &InpaintEditRequest,
) -> Result<ResolvedInpaintTargetMeta, DaemonError> {
    req.validate()?;

    let (source_asset_id, layer_target) = if let Some(layer_id) = req.layer_id.as_deref() {
        let mut matches: Vec<(&str, &str, &zonda_doc::Layer)> = Vec::new();
        for (comp_id, comp) in &project.compositions {
            if let Some(expected_comp) = req.composition_id.as_deref()
                && comp_id != expected_comp
            {
                continue;
            }
            if let CompositionKind::Static { pages } = &comp.body {
                for page in pages {
                    if let Some(expected_page) = req.page_id.as_deref()
                        && page.id != expected_page
                    {
                        continue;
                    }
                    for layer in &page.layers {
                        if layer.id == layer_id {
                            matches.push((comp_id.as_str(), page.id.as_str(), layer));
                        }
                    }
                }
            }
        }
        if matches.is_empty() {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "target layer_id was not found in static compositions",
            });
        }
        if matches.len() > 1 {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "target layer_id is ambiguous across compositions/pages; specify composition_id and page_id",
            });
        }
        let Some((comp_id, page_id, layer)) = matches.first().copied() else {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "target layer_id was not found",
            });
        };

        let layer_media_id = match &layer.content {
            LayerKind::Image { media_id } => media_id.clone(),
            LayerKind::Text {
                text: _,
                style: _,
                language: _,
            }
            | LayerKind::Shape(_) => {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "inpaint_edit target layer must be an Image Layer",
                });
            }
        };

        if req.apply_mode == InpaintApplyMode::ReplaceLayerAsset && layer.locked {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "cannot replace_layer_asset on a locked Image Layer",
            });
        }

        let source_asset_id = match req.asset_id.as_deref() {
            Some(explicit_asset) => explicit_asset.to_string(),
            None => layer_media_id,
        };

        (
            source_asset_id,
            Some(InpaintLayerTarget {
                composition_id: comp_id.to_string(),
                page_id: page_id.to_string(),
                layer_id: layer.id.clone(),
            }),
        )
    } else if let Some(asset_id) = req.asset_id.as_deref() {
        (asset_id.to_string(), None)
    } else {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint_edit requires either asset_id or layer_id",
        });
    };

    let media = project
        .media
        .get(&source_asset_id)
        .ok_or(DaemonError::InvalidMediaToolRequest {
            reason: "source asset_id was not found in Project Smart Media",
        })?;
    if media.kind != MediaKind::Image {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint_edit source Smart Media must be an image asset",
        });
    }

    let source_image_path = resolve_smart_media_path(canonical_dir, media)?;

    Ok(ResolvedInpaintTargetMeta {
        source_asset_id,
        source_image_path,
        layer_target,
    })
}

use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder, ImageFormat, ImageReader, Limits};
use zonda_acp::TurnSnapshotContext;
use zonda_doc::{
    CompositionKind, DocError, INTERNALS_DIR_NAME, LayerKind, MAX_CANVAS_DIMENSION,
    MAX_COPY_IMPORT_BYTES, MediaKind, PROJECT_FILE_NAME, Project, resolve_smart_media_path,
    validate_no_traversal,
};
use zonda_proto::{InpaintApplyMode, InpaintEditRequest, InpaintMask, InpaintMode};

use crate::error::DaemonError;
use crate::media_tool::ensure_checked_subdir;

/// Subdirectory under `<project>/.zonda/cache/` storing temporary rasterized inpaint masks.
pub const INPAINT_MASKS_CACHE_SUBDIR: &str = "inpaint_masks";

const CACHE_DIR_NAME: &str = "cache";
const MAX_IMAGE_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;

static TEMP_MASK_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Resolved static Image Layer coordinates targeted by an `inpaint_edit` operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InpaintLayerTarget {
    pub composition_id: String,
    pub page_id: String,
    pub layer_id: String,
}

/// Validated source image and optional target Image Layer resolved before starting an inpaint job.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedInpaintTarget {
    pub source_asset_id: String,
    pub source_image_path: PathBuf,
    pub source_width: u32,
    pub source_height: u32,
    pub layer_target: Option<InpaintLayerTarget>,
}

/// RAII handle to a mask PNG on disk. Daemon-rasterized temporary masks under
/// `<project>/.zonda/cache/inpaint_masks/` are removed automatically on drop; caller-supplied
/// `CacheMaskPath` files are left untouched.
pub(crate) struct TempInpaintMaskGuard {
    path: PathBuf,
    delete_on_drop: bool,
}

impl TempInpaintMaskGuard {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempInpaintMaskGuard {
    fn drop(&mut self) {
        if self.delete_on_drop {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Structured context attached to an `inpaint_edit` asynchronous Media Job.
pub(crate) struct InpaintJobContext {
    pub mode: InpaintMode,
    pub apply_mode: InpaintApplyMode,
    pub source_asset_id: String,
    pub sanitized_prompt: Option<String>,
    pub seed: Option<u64>,
    pub mask_kind: &'static str,
    pub _mask_guard: TempInpaintMaskGuard,
    pub layer_target: Option<InpaintLayerTarget>,
    pub turn_context: Option<TurnSnapshotContext>,
}

fn bounded_image_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_CANVAS_DIMENSION);
    limits.max_image_height = Some(MAX_CANVAS_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);
    limits
}

fn read_regular_file_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>, DaemonError> {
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
    if lstat.len() > max_bytes {
        return Err(DaemonError::PayloadTooLarge {
            actual: usize::try_from(lstat.len()).unwrap_or(usize::MAX),
            max: usize::try_from(max_bytes).unwrap_or(usize::MAX),
        });
    }

    let file = File::open(path).map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut bytes = Vec::with_capacity(usize::try_from(lstat.len()).unwrap_or(0));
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

fn stamp_capsule(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    start: (f64, f64),
    end: (f64, f64),
    radius_px: f64,
) {
    let (ax, ay) = start;
    let (bx, by) = end;
    let r_sq = radius_px * radius_px;
    let min_x = ((ax.min(bx) - radius_px).floor() as i64).clamp(0, i64::from(width) - 1) as u32;
    let max_x = ((ax.max(bx) + radius_px).ceil() as i64).clamp(0, i64::from(width) - 1) as u32;
    let min_y = ((ay.min(by) - radius_px).floor() as i64).clamp(0, i64::from(height) - 1) as u32;
    let max_y = ((ay.max(by) + radius_px).ceil() as i64).clamp(0, i64::from(height) - 1) as u32;

    let w_usize = width as usize;
    for y in min_y..=max_y {
        let py = f64::from(y) + 0.5;
        let row_offset = (y as usize).saturating_mul(w_usize);
        for x in min_x..=max_x {
            let px = f64::from(x) + 0.5;
            if point_to_segment_dist_sq(px, py, ax, ay, bx, by) <= r_sq
                && let Some(cell) = pixels.get_mut(row_offset.saturating_add(x as usize))
            {
                *cell = 255;
            }
        }
    }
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
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    reader.limits(bounded_image_limits());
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
            encode_grayscale_png_deterministic(width, height, &pixels)
        }
        InpaintMask::BrushStrokes { strokes } => {
            let mut pixels = vec![0u8; pixel_count];
            let w_f = f64::from(width);
            let h_f = f64::from(height);
            let min_dim = f64::from(width.min(height));

            for stroke in strokes {
                let radius_px = (f64::from(stroke.radius) * min_dim).max(1.0);
                if stroke.points.len() == 1 {
                    if let Some(pt) = stroke.points.first() {
                        let cx = f64::from(pt.x) * w_f;
                        let cy = f64::from(pt.y) * h_f;
                        stamp_capsule(&mut pixels, width, height, (cx, cy), (cx, cy), radius_px);
                    }
                } else {
                    for pair in stroke.points.windows(2) {
                        if let (Some(a), Some(b)) = (pair.first(), pair.get(1)) {
                            let ax = f64::from(a.x) * w_f;
                            let ay = f64::from(a.y) * h_f;
                            let bx = f64::from(b.x) * w_f;
                            let by = f64::from(b.y) * h_f;
                            stamp_capsule(
                                &mut pixels,
                                width,
                                height,
                                (ax, ay),
                                (bx, by),
                                radius_px,
                            );
                        }
                    }
                }
            }
            encode_grayscale_png_deterministic(width, height, &pixels)
        }
        InpaintMask::CacheMaskPath { path } => {
            let canonical_file = resolve_checked_cache_mask_file(project_dir, path)?;
            let bytes = read_regular_file_bounded(&canonical_file, MAX_COPY_IMPORT_BYTES)?;
            validate_png_mask_bytes(&bytes, width, height)?;
            Ok(bytes)
        }
    }
}

/// Materializes an [`InpaintMask`] into a validated mask PNG path on disk strictly inside
/// `<canonical_project_dir>/.zonda/cache/`.
pub(crate) fn prepare_inpaint_mask_file(
    mask: &InpaintMask,
    width: u32,
    height: u32,
    canonical_project_dir: &Path,
) -> Result<TempInpaintMaskGuard, DaemonError> {
    match mask {
        InpaintMask::CacheMaskPath { path } => {
            mask.validate()?;
            let canonical_file = resolve_checked_cache_mask_file(canonical_project_dir, path)?;
            let bytes = read_regular_file_bounded(&canonical_file, MAX_COPY_IMPORT_BYTES)?;
            validate_png_mask_bytes(&bytes, width, height)?;
            Ok(TempInpaintMaskGuard {
                path: canonical_file,
                delete_on_drop: false,
            })
        }
        InpaintMask::NormalizedRects { .. } | InpaintMask::BrushStrokes { .. } => {
            let png_bytes =
                rasterize_inpaint_mask_png(mask, width, height, canonical_project_dir)?;

            // Confirm project directory + zonda.json still exist before touching `.zonda/cache`.
            let manifest_path = canonical_project_dir.join(PROJECT_FILE_NAME);
            let manifest_meta =
                fs::symlink_metadata(&manifest_path).map_err(|source| DaemonError::Io {
                    path: manifest_path.clone(),
                    source,
                })?;
            if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
                return Err(DaemonError::Doc(DocError::PathTraversal {
                    path: manifest_path,
                }));
            }

            let internals = ensure_checked_subdir(canonical_project_dir, INTERNALS_DIR_NAME)?;
            let cache_dir = ensure_checked_subdir(&internals, CACHE_DIR_NAME)?;
            let masks_dir = ensure_checked_subdir(&cache_dir, INPAINT_MASKS_CACHE_SUBDIR)?;

            let pid = std::process::id();
            let seq = TEMP_MASK_COUNTER.fetch_add(1, Ordering::Relaxed);
            let mut rand_bytes = [0u8; 4];
            let _ = getrandom::fill(&mut rand_bytes);
            let suffix = u32::from_le_bytes(rand_bytes);
            let mask_path = masks_dir.join(format!("mask-{pid}-{seq}-{suffix:08x}.png"));
            validate_no_traversal(&mask_path)?;
            fs::write(&mask_path, &png_bytes).map_err(|source| DaemonError::Io {
                path: mask_path.clone(),
                source,
            })?;
            Ok(TempInpaintMaskGuard {
                path: mask_path,
                delete_on_drop: true,
            })
        }
    }
}

/// Strictly read-only bounded probe of a source image's pixel dimensions (`1..=MAX_CANVAS_DIMENSION`).
pub(crate) fn probe_image_dimensions_bounded(path: &Path) -> Result<(u32, u32), DaemonError> {
    let bytes = read_regular_file_bounded(path, MAX_COPY_IMPORT_BYTES)?;
    let mut reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|_| DaemonError::InvalidMediaToolRequest {
            reason: "source image format could not be detected",
        })?;
    reader.limits(bounded_image_limits());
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
    reader.limits(bounded_image_limits());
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
/// for an [`InpaintEditRequest`].
pub(crate) fn resolve_inpaint_target(
    canonical_dir: &Path,
    project: &Project,
    req: &InpaintEditRequest,
) -> Result<ResolvedInpaintTarget, DaemonError> {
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
            LayerKind::Text { .. } => {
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
    let (source_width, source_height) = probe_image_dimensions_bounded(&source_image_path)?;

    Ok(ResolvedInpaintTarget {
        source_asset_id,
        source_image_path,
        source_width,
        source_height,
        layer_target,
    })
}

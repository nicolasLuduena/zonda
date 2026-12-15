use std::sync::Mutex;

use zonda_doc::MAX_CANVAS_DIMENSION;
use zonda_time::Ticks;

use crate::error::MediaError;

const MAX_RECYCLED_BUFFERS: usize = 3;

/// YUV color matrix standard carried by a decoded [`VideoFrame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSpace {
    Bt709,
    Bt601,
}

/// YUV signal quantization range carried by a decoded [`VideoFrame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorRange {
    Limited,
    Full,
}

/// Planar `YUV420P` decoded video frame stored in tightly packed reusable byte planes.
#[derive(Debug, Clone)]
pub struct VideoFrame {
    pub seq: u64,
    pub pts: Ticks,
    pub width: u32,
    pub height: u32,
    pub y_plane: Vec<u8>,
    pub u_plane: Vec<u8>,
    pub v_plane: Vec<u8>,
    pub y_stride: u32,
    pub uv_stride: u32,
    pub color_space: ColorSpace,
    pub color_range: ColorRange,
}

impl VideoFrame {
    pub fn empty() -> Self {
        Self {
            seq: 0,
            pts: Ticks::ZERO,
            width: 0,
            height: 0,
            y_plane: Vec::new(),
            u_plane: Vec::new(),
            v_plane: Vec::new(),
            y_stride: 0,
            uv_stride: 0,
            color_space: ColorSpace::Bt709,
            color_range: ColorRange::Limited,
        }
    }

    /// Resizes plane storage in place (reusing existing capacity when already allocated).
    pub(crate) fn ensure_yuv420p_layout(&mut self, width: u32, height: u32) {
        let uv_w = width.div_ceil(2);
        let uv_h = height.div_ceil(2);
        let y_len = (width as usize).saturating_mul(height as usize);
        let uv_len = (uv_w as usize).saturating_mul(uv_h as usize);

        self.width = width;
        self.height = height;
        self.y_stride = width;
        self.uv_stride = uv_w;
        self.y_plane.resize(y_len, 0);
        self.u_plane.resize(uv_len, 128);
        self.v_plane.resize(uv_len, 128);
    }

    /// Converts this planar `YUV420P` frame into tightly packed straight RGBA8 pixels using the
    /// exact same BT.709 / BT.601 limited/full-range equations as `zonda-render`'s `yuv420p.wgsl`.
    pub fn to_rgba8(&self) -> Result<Vec<u8>, MediaError> {
        let width = self.width;
        let height = self.height;
        if width == 0
            || height == 0
            || width > MAX_CANVAS_DIMENSION
            || height > MAX_CANVAS_DIMENSION
        {
            return Err(MediaError::InvalidDimensions { width, height });
        }

        let w = width as usize;
        let h = height as usize;
        let uv_w = width.div_ceil(2) as usize;
        let uv_h = height.div_ceil(2) as usize;
        let y_stride = self.y_stride as usize;
        let uv_stride = self.uv_stride as usize;
        if y_stride < w || uv_stride < uv_w {
            return Err(MediaError::DecodeFailed {
                message: format!(
                    "invalid YUV420P strides y={y_stride} uv={uv_stride} for {width}x{height}"
                ),
            });
        }

        let min_y_len = h
            .saturating_sub(1)
            .checked_mul(y_stride)
            .and_then(|v| v.checked_add(w))
            .ok_or(MediaError::InvalidDimensions { width, height })?;
        let min_uv_len = uv_h
            .saturating_sub(1)
            .checked_mul(uv_stride)
            .and_then(|v| v.checked_add(uv_w))
            .ok_or(MediaError::InvalidDimensions { width, height })?;
        if self.y_plane.len() < min_y_len
            || self.u_plane.len() < min_uv_len
            || self.v_plane.len() < min_uv_len
        {
            return Err(MediaError::DecodeFailed {
                message: "YUV420P plane buffers are shorter than required for frame dimensions"
                    .to_string(),
            });
        }

        let total_bytes = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .ok_or(MediaError::InvalidDimensions { width, height })?;
        let mut rgba = Vec::with_capacity(total_bytes);

        for row in 0..h {
            let y_row_offset = row.saturating_mul(y_stride);
            let uv_row_offset = (row / 2).saturating_mul(uv_stride);
            let y_row = self
                .y_plane
                .get(y_row_offset..y_row_offset.saturating_add(w))
                .ok_or_else(|| MediaError::DecodeFailed {
                    message: "Y plane row out of bounds".to_string(),
                })?;
            let u_row = self
                .u_plane
                .get(uv_row_offset..uv_row_offset.saturating_add(uv_w))
                .ok_or_else(|| MediaError::DecodeFailed {
                    message: "U plane row out of bounds".to_string(),
                })?;
            let v_row = self
                .v_plane
                .get(uv_row_offset..uv_row_offset.saturating_add(uv_w))
                .ok_or_else(|| MediaError::DecodeFailed {
                    message: "V plane row out of bounds".to_string(),
                })?;

            for (col, &y_byte) in y_row.iter().enumerate() {
                let uv_col = col / 2;
                let u_byte = u_row.get(uv_col).copied().unwrap_or(128);
                let v_byte = v_row.get(uv_col).copied().unwrap_or(128);

                let y_raw = f32::from(y_byte) / 255.0;
                let u_raw = f32::from(u_byte) / 255.0;
                let v_raw = f32::from(v_byte) / 255.0;

                let (y, cb, cr) = match self.color_range {
                    ColorRange::Full => (y_raw, u_raw - 128.0 / 255.0, v_raw - 128.0 / 255.0),
                    ColorRange::Limited => (
                        (y_raw - 16.0 / 255.0) * (255.0 / 219.0),
                        (u_raw - 128.0 / 255.0) * (255.0 / 224.0),
                        (v_raw - 128.0 / 255.0) * (255.0 / 224.0),
                    ),
                };

                let (r, g, b) = match self.color_space {
                    ColorSpace::Bt709 => (
                        y + 1.5748 * cr,
                        y - 0.187_324_27 * cb - 0.468_124_27 * cr,
                        y + 1.8556 * cb,
                    ),
                    ColorSpace::Bt601 => (
                        y + 1.402 * cr,
                        y - 0.344_136 * cb - 0.714_136 * cr,
                        y + 1.772 * cb,
                    ),
                };

                let r_u8 = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
                let g_u8 = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
                let b_u8 = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
                rgba.extend_from_slice(&[r_u8, g_u8, b_u8, 255]);
            }
        }

        Ok(rgba)
    }
}

/// Telemetry snapshot for [`FrameHandoff`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandoffStats {
    pub published_count: u64,
    pub overwritten_count: u64,
    pub recycled_count: u64,
    pub pool_len: usize,
}

struct HandoffInner {
    next_seq: u64,
    latest: Option<VideoFrame>,
    pool: Vec<VideoFrame>,
    published_count: u64,
    overwritten_count: u64,
    recycled_count: u64,
}

/// Latest-wins recycled 3-buffer planar `YUV420P` frame handoff between decode worker and renderer.
pub struct FrameHandoff {
    inner: Mutex<HandoffInner>,
}

impl Default for FrameHandoff {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameHandoff {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HandoffInner {
                next_seq: 1,
                latest: None,
                pool: Vec::with_capacity(MAX_RECYCLED_BUFFERS),
                published_count: 0,
                overwritten_count: 0,
                recycled_count: 0,
            }),
        }
    }

    /// Checks out a recycled buffer from the 3-buffer pool (or allocates a fresh one during warmup).
    pub(crate) fn checkout_write_buffer(&self) -> VideoFrame {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(frame) = guard.pool.pop() {
            guard.recycled_count = guard.recycled_count.saturating_add(1);
            frame
        } else {
            VideoFrame::empty()
        }
    }

    /// Publishes a newly decoded frame as latest, recycling any unconsumed prior frame into the pool.
    pub(crate) fn publish(&self, mut frame: VideoFrame) -> u64 {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let seq = guard.next_seq;
        guard.next_seq = guard.next_seq.saturating_add(1);
        frame.seq = seq;
        guard.published_count = guard.published_count.saturating_add(1);

        if let Some(previous) = guard.latest.replace(frame) {
            guard.overwritten_count = guard.overwritten_count.saturating_add(1);
            if guard.pool.len() < MAX_RECYCLED_BUFFERS {
                guard.pool.push(previous);
            }
        }
        seq
    }

    /// Non-blockingly takes the latest decoded frame only if its monotonic sequence is newer than
    /// `uploaded_seq`, preventing redundant GPU uploads on repeated ticks.
    pub fn try_take_newer(&self, uploaded_seq: u64) -> Option<VideoFrame> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let is_newer = guard
            .latest
            .as_ref()
            .is_some_and(|frame| frame.seq > uploaded_seq);
        if is_newer { guard.latest.take() } else { None }
    }

    /// Returns a consumed [`VideoFrame`] back to the bounded 3-buffer pool so subsequent decodes
    /// reuse its backing plane `Vec` capacity with zero steady-state allocations.
    pub fn recycle(&self, frame: VideoFrame) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.pool.len() < MAX_RECYCLED_BUFFERS {
            guard.pool.push(frame);
        }
    }

    /// Returns current handoff and recycling statistics.
    pub fn stats(&self) -> HandoffStats {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        HandoffStats {
            published_count: guard.published_count,
            overwritten_count: guard.overwritten_count,
            recycled_count: guard.recycled_count,
            pool_len: guard.pool.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triple_buffer_handoff_reuses_capacity_and_suppresses_duplicate_takes() {
        let handoff = FrameHandoff::new();

        let mut buf = handoff.checkout_write_buffer();
        buf.ensure_yuv420p_layout(32, 32);
        let original_ptr = buf.y_plane.as_ptr();
        let seq1 = handoff.publish(buf);
        assert_eq!(seq1, 1);

        let taken = handoff.try_take_newer(0).expect("take seq 1");
        assert_eq!(taken.seq, 1);
        assert!(handoff.try_take_newer(1).is_none());

        handoff.recycle(taken);
        let reused = handoff.checkout_write_buffer();
        assert_eq!(reused.y_plane.as_ptr(), original_ptr);
        assert_eq!(handoff.stats().recycled_count, 1);
    }
}

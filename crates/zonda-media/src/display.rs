use ffmpeg_next as ffmpeg;
use zonda_doc::MAX_CANVAS_DIMENSION;

use crate::error::MediaError;

/// Most pixels that the sample aspect ratio may stretch a picture to (8192x8192, or 100 MB per
/// frame). Without it, a tiny file with an absurd ratio could claim gigabytes.
const MAX_STRETCHED_PIXELS: u64 = 1 << 26;

/// Turn or mirror that a container asks players to apply to the coded picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Orientation {
    /// Coded columns become displayed rows.
    transpose: bool,
    /// Displayed axes read the coded columns from right to left.
    reverse_columns: bool,
    /// Displayed axes read the coded rows from bottom to top.
    reverse_rows: bool,
}

impl Orientation {
    /// Reads a container display matrix: row-major `[a b u; c d v; x y w]`, which moves the coded
    /// point `(x, y)` to `(a*x + c*y, b*x + d*y)`.
    ///
    /// Matrices that are not a quarter turn or a mirror of one (skewed, singular, or any other
    /// angle) leave the picture as coded.
    fn from_display_matrix(bytes: &[u8]) -> Self {
        /// Largest ratio between the parts of a matrix that must be zero and those that must not.
        const MAX_SKEW: u64 = 64;

        let mut cells = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|cell| i32::from_ne_bytes(*cell));
        let (Some(a), Some(b), Some(_), Some(c), Some(d)) = (
            cells.next(),
            cells.next(),
            cells.next(),
            cells.next(),
            cells.next(),
        ) else {
            return Self::default();
        };
        let dominates = |major: [i32; 2], minor: [i32; 2]| {
            let [major_x, major_y] = major.map(|cell| u64::from(cell.unsigned_abs()));
            let [minor_x, minor_y] = minor.map(|cell| u64::from(cell.unsigned_abs()));
            let least = major_x.min(major_y);
            least > 0 && minor_x.max(minor_y) * MAX_SKEW <= least
        };
        if dominates([a, d], [b, c]) {
            Self {
                transpose: false,
                reverse_columns: a < 0,
                reverse_rows: d < 0,
            }
        } else if dominates([b, c], [a, d]) {
            Self {
                transpose: true,
                reverse_columns: b < 0,
                reverse_rows: c < 0,
            }
        } else {
            Self::default()
        }
    }
}

/// How a coded picture of a video stream is shown: scaled to square pixels, then turned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DisplayGeometry {
    /// Size after applying the sample aspect ratio and before applying `orientation`.
    pub(crate) square_width: u32,
    pub(crate) square_height: u32,
    pub(crate) orientation: Orientation,
}

impl DisplayGeometry {
    /// Reads the sample aspect ratio and display matrix of `stream`, whose coded pictures measure
    /// `coded_width` x `coded_height`.
    pub(crate) fn of_stream(
        ictx: &ffmpeg::format::context::Input,
        stream: &ffmpeg::Stream<'_>,
        coded_width: u32,
        coded_height: u32,
    ) -> Result<Self, MediaError> {
        // SAFETY: both pointers come from live wrappers, and with a null frame FFmpeg only reads
        // the aspect ratios stored in `stream`.
        let sar = unsafe {
            ffmpeg::ffi::av_guess_sample_aspect_ratio(
                ictx.as_ptr().cast_mut(),
                stream.as_ptr().cast_mut(),
                std::ptr::null_mut(),
            )
        };
        let orientation = stream
            .side_data()
            .find(|side_data| {
                side_data.kind() == ffmpeg::codec::packet::side_data::Type::DisplayMatrix
            })
            .map_or_else(Orientation::default, |side_data| {
                Orientation::from_display_matrix(side_data.data())
            });
        Self::new(coded_width, coded_height, (sar.num, sar.den), orientation)
    }

    pub(crate) fn new(
        coded_width: u32,
        coded_height: u32,
        (sar_num, sar_den): (i32, i32),
        orientation: Orientation,
    ) -> Result<Self, MediaError> {
        // An unknown or invalid aspect ratio means square pixels.
        let (num, den) = match (u64::try_from(sar_num), u64::try_from(sar_den)) {
            (Ok(num), Ok(den)) if num > 0 && den > 0 => (num, den),
            _ => (1, 1),
        };
        let scaled = (u64::from(coded_width) * num + den / 2) / den;
        let geometry = Self {
            square_width: u32::try_from(scaled).unwrap_or(u32::MAX),
            square_height: coded_height,
            orientation,
        };
        let allowed = 1..=MAX_CANVAS_DIMENSION;
        let sides_fit = [coded_width, geometry.square_width, geometry.square_height]
            .iter()
            .all(|side| allowed.contains(side));
        let is_stretched_too_far = geometry.square_width > coded_width
            && u64::from(geometry.square_width) * u64::from(coded_height) > MAX_STRETCHED_PIXELS;
        if !sides_fit || is_stretched_too_far {
            return Err(MediaError::InvalidDimensions {
                width: geometry.square_width,
                height: geometry.square_height,
            });
        }
        Ok(geometry)
    }

    /// Displayed `(width, height)`, which every probe result and decoded frame reports.
    pub(crate) fn display_size(&self) -> (u32, u32) {
        if self.orientation.transpose {
            (self.square_height, self.square_width)
        } else {
            (self.square_width, self.square_height)
        }
    }
}

/// Copies a `width` x `height` plane into the tightly packed `dst`, applying `orientation`.
pub(crate) fn copy_plane_oriented(
    src: &[u8],
    src_stride: usize,
    width: usize,
    height: usize,
    orientation: Orientation,
    dst: &mut [u8],
) -> Result<(), MediaError> {
    let failed = |message: &str| MediaError::DecodeFailed {
        message: message.to_string(),
    };
    if width == 0 || height == 0 || src_stride < width {
        return Err(failed("invalid plane size or stride"));
    }
    let src_len = height
        .checked_sub(1)
        .and_then(|rows| rows.checked_mul(src_stride))
        .and_then(|len| len.checked_add(width))
        .ok_or_else(|| failed("plane size overflow"))?;
    let src = src
        .get(..src_len)
        .ok_or_else(|| failed("decoded plane is shorter than expected"))?;
    if width.checked_mul(height) != Some(dst.len()) {
        return Err(failed("destination plane size differs from the frame size"));
    }

    let Orientation {
        transpose,
        reverse_columns,
        reverse_rows,
    } = orientation;
    if transpose {
        for (row, dst_row) in dst.chunks_exact_mut(height).enumerate() {
            let column = if reverse_columns { width - 1 - row } else { row };
            let samples = src
                .get(column..)
                .unwrap_or_default()
                .iter()
                .step_by(src_stride);
            copy_samples(samples, reverse_rows, dst_row);
        }
    } else {
        for (row, dst_row) in dst.chunks_exact_mut(width).enumerate() {
            let src_row = if reverse_rows { height - 1 - row } else { row };
            let start = src_row * src_stride;
            let samples = src
                .get(start..start + width)
                .ok_or_else(|| failed("decoded plane is shorter than expected"))?;
            if reverse_columns {
                copy_samples(samples.iter(), true, dst_row);
            } else {
                dst_row.copy_from_slice(samples);
            }
        }
    }
    Ok(())
}

fn copy_samples<'a>(
    samples: impl Iterator<Item = &'a u8>,
    reverse: bool,
    dst: &mut [u8],
) {
    // Walks `dst` backwards, because walking a stepped iterator backwards is several times slower.
    if reverse {
        for (out, sample) in dst.iter_mut().rev().zip(samples) {
            *out = *sample;
        }
    } else {
        for (out, sample) in dst.iter_mut().zip(samples) {
            *out = *sample;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: i32 = 1 << 16;

    fn orientation(a: i32, b: i32, c: i32, d: i32) -> Orientation {
        let bytes: Vec<u8> = [a, b, 0, c, d, 0, 0, 0, 1 << 30]
            .iter()
            .flat_map(|cell| cell.to_ne_bytes())
            .collect();
        Orientation::from_display_matrix(&bytes)
    }

    /// Shows the 3x2 plane `abc / def` with `orientation`, one string per displayed row.
    fn shown(orientation: Orientation) -> Vec<String> {
        let mut dst = [0u8; 6];
        copy_plane_oriented(b"abc.def", 4, 3, 2, orientation, &mut dst).expect("copy plane");
        let row_len = if orientation.transpose { 2 } else { 3 };
        dst.chunks(row_len)
            .map(|row| String::from_utf8(row.to_vec()).expect("ASCII"))
            .collect()
    }

    #[test]
    fn display_matrices_turn_and_mirror_planes() {
        assert_eq!(shown(orientation(ONE, 0, 0, ONE)), ["abc", "def"]);
        // Quarter turns, clockwise.
        assert_eq!(shown(orientation(0, ONE, -ONE, 0)), ["da", "eb", "fc"]);
        assert_eq!(shown(orientation(-ONE, 0, 0, -ONE)), ["fed", "cba"]);
        assert_eq!(shown(orientation(0, -ONE, ONE, 0)), ["cf", "be", "ad"]);
        // Mirrored pictures.
        assert_eq!(shown(orientation(-ONE, 0, 0, ONE)), ["cba", "fed"]);
        assert_eq!(shown(orientation(ONE, 0, 0, -ONE)), ["def", "abc"]);
        assert_eq!(shown(orientation(0, ONE, ONE, 0)), ["ad", "be", "cf"]);
        assert_eq!(shown(orientation(0, -ONE, -ONE, 0)), ["fc", "eb", "da"]);
    }

    #[test]
    fn unusable_display_matrices_keep_the_coded_orientation() {
        let upright = Orientation::default();
        assert_eq!(orientation(0, 0, 0, 0), upright);
        assert_eq!(orientation(46_341, 46_341, -46_341, 46_341), upright);
        assert_eq!(orientation(-ONE, -ONE, -ONE, -ONE), upright);
        assert_eq!(orientation(-ONE, 0, 0, 0), upright);
        assert_eq!(Orientation::from_display_matrix(&[0xFF; 19]), upright);
        // Rounding noise in the cells that should be zero does not hide a quarter turn.
        assert_eq!(orientation(1, ONE, -ONE, -1), orientation(0, ONE, -ONE, 0));
    }

    #[test]
    fn aspect_ratios_cannot_stretch_a_small_picture_into_a_huge_one() {
        let size = |width, height, sar| {
            DisplayGeometry::new(width, height, sar, Orientation::default())
                .map(|geometry| geometry.display_size())
                .ok()
        };
        // 16x16384 would become 16384x16384, more than FFmpeg allocates.
        assert_eq!(size(16, 16_384, (1024, 1)), None);
        assert_eq!(size(16, 16_000, (1000, 1)), None);
        assert_eq!(size(4096, 8192, (2, 1)), Some((8192, 8192)));
        // Large pictures that are not stretched stay allowed.
        assert_eq!(size(16_384, 8192, (1, 1)), Some((16_384, 8192)));
        assert_eq!(size(16_384, 8192, (3, 4)), Some((12_288, 8192)));
    }

    #[test]
    fn short_or_mismatched_planes_are_refused() {
        let upright = Orientation::default();
        let mut dst = [0u8; 6];
        for (src, stride) in [(b"abc.de".as_slice(), 4), (b"abcdef", 2), (b"", 3)] {
            assert!(copy_plane_oriented(src, stride, 3, 2, upright, &mut dst).is_err());
        }
        assert!(copy_plane_oriented(b"abcdef", 3, 3, 2, upright, &mut dst[..5]).is_err());
    }
}

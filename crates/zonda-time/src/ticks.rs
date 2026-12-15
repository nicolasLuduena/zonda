use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::TimeError;
use crate::rational::Rational;

/// Exact Zonda tick resolution: `705_600_000` ticks per second (Flicks).
///
/// Divides evenly by `24`, `25`, `30`, `48`, `50`, `60`, `90`, `100`, `120`, `240` fps,
/// `1000` Hz (milliseconds), and `44_100` / `48_000` / `96_000` Hz audio sample rates,
/// while supporting over 414 years in signed `i64`.
pub const TICKS_PER_SECOND: i64 = 705_600_000;

/// Exact integer media timestamp/duration in `1 / TICKS_PER_SECOND` second units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Ticks(pub i64);

impl Ticks {
    pub const ZERO: Self = Self(0);

    pub const fn new(value: i64) -> Self {
        Self(value)
    }

    pub const fn as_i64(self) -> i64 {
        self.0
    }

    pub fn from_seconds(seconds: i64) -> Result<Self, TimeError> {
        seconds
            .checked_mul(TICKS_PER_SECOND)
            .map(Self)
            .ok_or(TimeError::Overflow)
    }

    pub fn from_millis(millis: i64) -> Result<Self, TimeError> {
        let ticks_per_ms = TICKS_PER_SECOND / 1_000;
        millis
            .checked_mul(ticks_per_ms)
            .map(Self)
            .ok_or(TimeError::Overflow)
    }

    pub fn checked_add(self, rhs: Self) -> Result<Self, TimeError> {
        self.0
            .checked_add(rhs.0)
            .map(Self)
            .ok_or(TimeError::Overflow)
    }

    pub fn checked_sub(self, rhs: Self) -> Result<Self, TimeError> {
        self.0
            .checked_sub(rhs.0)
            .map(Self)
            .ok_or(TimeError::Overflow)
    }

    pub fn checked_mul(self, factor: i64) -> Result<Self, TimeError> {
        self.0
            .checked_mul(factor)
            .map(Self)
            .ok_or(TimeError::Overflow)
    }

    pub fn checked_div(self, divisor: i64) -> Result<Self, TimeError> {
        if divisor == 0 {
            return Err(TimeError::ZeroDenominator);
        }
        self.0
            .checked_div(divisor)
            .map(Self)
            .ok_or(TimeError::Overflow)
    }

    /// Scales `self` by an exact [`Rational`] using `i128` intermediates with Euclidean floor
    /// division toward `-infinity` when non-integral.
    pub fn checked_mul_rational(self, rate: Rational) -> Result<Self, TimeError> {
        let numerator = i128::from(self.0)
            .checked_mul(i128::from(rate.num()))
            .ok_or(TimeError::Overflow)?;
        let denominator = i128::from(rate.den());
        let scaled = div_euclid_floor_i128(numerator, denominator)?;
        i64::try_from(scaled).map(Self).map_err(|_| TimeError::Overflow)
    }

    /// Converts a container/codec timestamp `pts` expressed in `num / den` seconds into exact `Ticks`.
    pub fn from_time_base(pts: i64, tb_num: i64, tb_den: i64) -> Result<Self, TimeError> {
        if tb_den == 0 {
            return Err(TimeError::ZeroDenominator);
        }
        let numerator = i128::from(pts)
            .checked_mul(i128::from(tb_num))
            .and_then(|v| v.checked_mul(i128::from(TICKS_PER_SECOND)))
            .ok_or(TimeError::Overflow)?;
        let denominator = i128::from(tb_den);
        let ticks = div_round_nearest_i128(numerator, denominator)?;
        i64::try_from(ticks).map(Self).map_err(|_| TimeError::Overflow)
    }

    /// Converts `self` into a container/codec timestamp expressed in `tb_num / tb_den` seconds
    /// (rounding toward `-infinity` for seek targets so we never overshoot).
    pub fn to_time_base(self, tb_num: i64, tb_den: i64) -> Result<i64, TimeError> {
        if tb_num == 0 || tb_den == 0 {
            return Err(TimeError::ZeroDenominator);
        }
        let numerator = i128::from(self.0)
            .checked_mul(i128::from(tb_den))
            .ok_or(TimeError::Overflow)?;
        let denominator = i128::from(TICKS_PER_SECOND)
            .checked_mul(i128::from(tb_num))
            .ok_or(TimeError::Overflow)?;
        let pts = div_euclid_floor_i128(numerator, denominator)?;
        i64::try_from(pts).map_err(|_| TimeError::Overflow)
    }

    pub fn to_rational_seconds(self) -> Rational {
        Rational::from_i128(i128::from(self.0), i128::from(TICKS_PER_SECOND))
            .unwrap_or(Rational::ZERO)
    }

    /// Floating-point seconds convenience helper strictly for external display / telemetry.
    pub fn to_seconds_f64(self) -> f64 {
        (self.0 as f64) / (TICKS_PER_SECOND as f64)
    }
}

impl fmt::Display for Ticks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}t", self.0)
    }
}

/// Strictly positive rational frame rate `num / den` frames per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawFrameRate", into = "RawFrameRate")]
pub struct FrameRate {
    pub num: u32,
    pub den: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFrameRate {
    num: u32,
    den: u32,
}

impl TryFrom<RawFrameRate> for FrameRate {
    type Error = TimeError;

    fn try_from(raw: RawFrameRate) -> Result<Self, Self::Error> {
        let RawFrameRate { num, den } = raw;
        Self::new(num, den)
    }
}

impl From<FrameRate> for RawFrameRate {
    fn from(fps: FrameRate) -> Self {
        let FrameRate { num, den } = fps;
        Self { num, den }
    }
}

impl FrameRate {
    pub const FPS_24: Self = Self { num: 24, den: 1 };
    pub const FPS_30: Self = Self { num: 30, den: 1 };
    pub const FPS_60: Self = Self { num: 60, den: 1 };
    pub const FPS_120: Self = Self { num: 120, den: 1 };

    pub fn new(num: u32, den: u32) -> Result<Self, TimeError> {
        let fps = Self { num, den };
        fps.validate()?;
        Ok(fps)
    }

    pub fn validate(&self) -> Result<(), TimeError> {
        let Self { num, den } = *self;
        if num == 0 || den == 0 {
            return Err(TimeError::NonPositiveFrameRate { num, den });
        }
        Ok(())
    }

    pub fn as_rational(&self) -> Rational {
        Rational::new(i64::from(self.num), i64::from(self.den)).unwrap_or(Rational::ONE)
    }

    /// Exact integer ticks per frame when `(TICKS_PER_SECOND * den)` divides evenly by `num`.
    pub fn ticks_per_frame(&self) -> Result<Ticks, TimeError> {
        self.validate()?;
        let total = i128::from(TICKS_PER_SECOND)
            .checked_mul(i128::from(self.den))
            .ok_or(TimeError::Overflow)?;
        let denom = i128::from(self.num);
        if total % denom != 0 {
            return Err(TimeError::NonExactTicksPerFrame {
                num: self.num,
                den: self.den,
            });
        }
        let per_frame = total / denom;
        i64::try_from(per_frame)
            .map(Ticks)
            .map_err(|_| TimeError::Overflow)
    }

    /// Converts a zero-based frame index into exact `Ticks`.
    pub fn frame_to_ticks(&self, frame: i64) -> Result<Ticks, TimeError> {
        self.validate()?;
        let numerator = i128::from(frame)
            .checked_mul(i128::from(TICKS_PER_SECOND))
            .and_then(|v| v.checked_mul(i128::from(self.den)))
            .ok_or(TimeError::Overflow)?;
        let denominator = i128::from(self.num);
        let ticks = div_euclid_floor_i128(numerator, denominator)?;
        i64::try_from(ticks).map(Ticks).map_err(|_| TimeError::Overflow)
    }

    /// Converts `ticks` to a frame index using exact Euclidean floor division (`floor(t * fps)`).
    pub fn ticks_to_frame_floor(&self, ticks: Ticks) -> Result<i64, TimeError> {
        self.validate()?;
        let numerator = i128::from(ticks.0)
            .checked_mul(i128::from(self.num))
            .ok_or(TimeError::Overflow)?;
        let denominator = i128::from(TICKS_PER_SECOND)
            .checked_mul(i128::from(self.den))
            .ok_or(TimeError::Overflow)?;
        let frame = div_euclid_floor_i128(numerator, denominator)?;
        i64::try_from(frame).map_err(|_| TimeError::Overflow)
    }

    /// Returns `Some(frame)` if `ticks` lies on an exact frame boundary for this frame rate, else `None`.
    pub fn ticks_to_frame_exact(&self, ticks: Ticks) -> Result<Option<i64>, TimeError> {
        self.validate()?;
        let numerator = i128::from(ticks.0)
            .checked_mul(i128::from(self.num))
            .ok_or(TimeError::Overflow)?;
        let denominator = i128::from(TICKS_PER_SECOND)
            .checked_mul(i128::from(self.den))
            .ok_or(TimeError::Overflow)?;
        if numerator % denominator != 0 {
            return Ok(None);
        }
        let frame = numerator / denominator;
        i64::try_from(frame)
            .map(Some)
            .map_err(|_| TimeError::Overflow)
    }
}

/// Exact half-open time interval `[start, end)` with invariant `start <= end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawTimeRange", into = "RawTimeRange")]
pub struct TimeRange {
    pub start: Ticks,
    pub end: Ticks,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTimeRange {
    start: Ticks,
    end: Ticks,
}

impl TryFrom<RawTimeRange> for TimeRange {
    type Error = TimeError;

    fn try_from(raw: RawTimeRange) -> Result<Self, Self::Error> {
        let RawTimeRange { start, end } = raw;
        Self::new(start, end)
    }
}

impl From<TimeRange> for RawTimeRange {
    fn from(range: TimeRange) -> Self {
        let TimeRange { start, end } = range;
        Self { start, end }
    }
}

impl TimeRange {
    pub fn new(start: Ticks, end: Ticks) -> Result<Self, TimeError> {
        if start > end {
            return Err(TimeError::InvalidRange { start, end });
        }
        Ok(Self { start, end })
    }

    pub fn from_start_duration(start: Ticks, duration: Ticks) -> Result<Self, TimeError> {
        if duration < Ticks::ZERO {
            return Err(TimeError::NegativeDuration { duration });
        }
        let end = start.checked_add(duration)?;
        Self::new(start, end)
    }

    pub fn duration(&self) -> Result<Ticks, TimeError> {
        self.end.checked_sub(self.start)
    }

    pub const fn is_empty(&self) -> bool {
        self.start.0 == self.end.0
    }

    /// Half-open containment: `start <= t < end`.
    pub const fn contains(&self, t: Ticks) -> bool {
        self.start.0 <= t.0 && t.0 < self.end.0
    }

    /// Returns `true` when two half-open intervals share at least one tick.
    pub const fn intersects(&self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.start.0 < other.end.0
            && other.start.0 < self.end.0
    }

    /// Returns the non-empty intersection of two half-open intervals, or `None` if disjoint.
    pub fn intersection(&self, other: Self) -> Option<Self> {
        let start = self.start.max(other.start);
        let end = self.end.min(other.end);
        if start < end {
            Some(Self { start, end })
        } else {
            None
        }
    }

    /// Shifts both endpoints by `delta` with overflow checking.
    pub fn shift(&self, delta: Ticks) -> Result<Self, TimeError> {
        let start = self.start.checked_add(delta)?;
        let end = self.end.checked_add(delta)?;
        Self::new(start, end)
    }

    /// Clamps `t` into `[self.start, self.end]`.
    pub fn clamp(&self, t: Ticks) -> Ticks {
        if t < self.start {
            self.start
        } else if t > self.end {
            self.end
        } else {
            t
        }
    }
}

fn div_euclid_floor_i128(num: i128, den: i128) -> Result<i128, TimeError> {
    if den == 0 {
        return Err(TimeError::ZeroDenominator);
    }
    let (n, d) = if den < 0 {
        (
            num.checked_neg().ok_or(TimeError::Overflow)?,
            den.checked_neg().ok_or(TimeError::Overflow)?,
        )
    } else {
        (num, den)
    };
    let q = n / d;
    let r = n % d;
    if r < 0 {
        q.checked_sub(1).ok_or(TimeError::Overflow)
    } else {
        Ok(q)
    }
}

fn div_round_nearest_i128(num: i128, den: i128) -> Result<i128, TimeError> {
    if den == 0 {
        return Err(TimeError::ZeroDenominator);
    }
    let (n, d) = if den < 0 {
        (
            num.checked_neg().ok_or(TimeError::Overflow)?,
            den.checked_neg().ok_or(TimeError::Overflow)?,
        )
    } else {
        (num, den)
    };
    let half = d / 2;
    if n >= 0 {
        n.checked_add(half).ok_or(TimeError::Overflow).map(|v| v / d)
    } else {
        n.checked_sub(half).ok_or(TimeError::Overflow).map(|v| v / d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntsc_fractional_frame_rate_is_exact_and_non_dividing_rate_returns_error() {
        // 705_600_000 * 1001 / 24_000 = 29_429_400 (exact!)
        let ntsc = FrameRate::new(24_000, 1_001).expect("23.976fps");
        assert_eq!(
            ntsc.ticks_per_frame().expect("exact NTSC ticks/frame"),
            Ticks::new(29_429_400)
        );
        let t1001 = ntsc.frame_to_ticks(24_000).expect("1001s");
        assert_eq!(t1001, Ticks::from_seconds(1_001).expect("1001s"));
        assert_eq!(
            ntsc.ticks_to_frame_exact(t1001).expect("exact"),
            Some(24_000)
        );

        let prime_fps = FrameRate::new(11, 1).expect("11fps");
        assert!(matches!(
            prime_fps.ticks_per_frame(),
            Err(TimeError::NonExactTicksPerFrame { num: 11, den: 1 })
        ));
    }

    #[test]
    fn serde_rejects_invalid_frame_rate_and_inverted_range() {
        assert!(serde_json::from_str::<FrameRate>(r#"{"num": 0, "den": 1}"#).is_err());
        assert!(serde_json::from_str::<TimeRange>(r#"{"start": 100, "end": 50}"#).is_err());
    }
}

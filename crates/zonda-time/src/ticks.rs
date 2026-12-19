use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::TimeError;
use crate::rational::Rational;
use vstd::prelude::*;

verus! {

/// Whether a frame rate has strictly positive numerator and denominator.
pub open spec fn frame_rate_wf(f: FrameRate) -> bool {
    f.num > 0 && f.den > 0
}

/// Whether a time range satisfies `start <= end`.
pub open spec fn time_range_wf(r: TimeRange) -> bool {
    r.start.0 <= r.end.0
}

/// Half-open interval containment `start <= t < end`.
pub open spec fn time_range_contains(r: TimeRange, t: Ticks) -> bool {
    r.start.0 <= t.0 && t.0 < r.end.0
}

/// Half-open containment for a raw tick value `t`.
pub open spec fn time_range_contains_i64(r: TimeRange, t: i64) -> bool {
    r.start.0 <= t && t < r.end.0
}

/// Truncating division and remainder reconstruct the dividend for a positive divisor.
proof fn lemma_rust_div_rem_identity(a: int, b: int)
    requires
        b > 0,
    ensures
        a == vstd::arithmetic::div_mod::rust_div(a, b) * b
            + vstd::arithmetic::div_mod::rust_rem(a, b),
{
    if a == 0 {
    } else if a > 0 {
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod(a, b);
        assert(a == b * (a / b) + (a % b));
        assert(a == vstd::arithmetic::div_mod::rust_div(a, b) * b
            + vstd::arithmetic::div_mod::rust_rem(a, b)) by (nonlinear_arith)
            requires
                a == b * (a / b) + (a % b),
                vstd::arithmetic::div_mod::rust_div(a, b) == a / b,
                vstd::arithmetic::div_mod::rust_rem(a, b) == a % b,
        ;
    } else {
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod(-a, b);
        assert(-a == b * ((-a) / b) + ((-a) % b));
        assert(a == vstd::arithmetic::div_mod::rust_div(a, b) * b
            + vstd::arithmetic::div_mod::rust_rem(a, b)) by (nonlinear_arith)
            requires
                -a == b * ((-a) / b) + ((-a) % b),
                vstd::arithmetic::div_mod::rust_div(a, b) == -((-a) / b),
                vstd::arithmetic::div_mod::rust_rem(a, b) == -((-a) % b),
        ;
    }
}

/// Euclidean floor division of `num` by `den`, with denominator sign normalized first;
/// total only for the specification (callers require `den != 0` for meaningful values).
pub open spec fn floor_div_i128_spec(num: int, den: int) -> int {
    if den == 0 {
        0
    } else {
        let n = if den < 0 { -num } else { num };
        let d = if den < 0 { -den } else { den };
        let q = vstd::arithmetic::div_mod::rust_div(n, d);
        let r = vstd::arithmetic::div_mod::rust_rem(n, d);
        if r < 0 { q - 1 } else { q }
    }
}

/// Round-to-nearest division of `num` by `den` (halves away from zero for negative
/// normalized numerators), matching the exact `i128` implementation.
pub open spec fn round_nearest_i128_spec(num: int, den: int) -> int {
    if den == 0 {
        0
    } else {
        let n = if den < 0 { -num } else { num };
        let d = if den < 0 { -den } else { den };
        let half = d / 2;
        if n >= 0 {
            vstd::arithmetic::div_mod::rust_div(n + half, d)
        } else {
            vstd::arithmetic::div_mod::rust_div(n - half, d)
        }
    }
}

/// Exact Zonda tick resolution: `705_600_000` ticks per second (Flicks).
///
/// Divides evenly by `24`, `25`, `30`, `48`, `50`, `60`, `90`, `100`, `120`, `240` fps,
/// `1000` Hz (milliseconds), and `44_100` / `48_000` / `96_000` Hz audio sample rates,
/// while supporting over 414 years in signed `i64`.
pub const TICKS_PER_SECOND: i64 = 705_600_000;

/// Exact integer media timestamp/duration in `1 / TICKS_PER_SECOND` second units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Ticks(pub i64);

impl Ticks {
    pub const ZERO: Self = Self(0);

    pub const fn new(value: i64) -> (r: Self)
        ensures
            r.0 == value,
    {
        Self(value)
    }

    pub const fn as_i64(self) -> (r: i64)
        ensures
            r == self.0,
    {
        self.0
    }

    pub fn from_seconds(seconds: i64) -> (r: Result<Self, TimeError>)
        ensures
            match r {
                Ok(t) => t.0 as int == (seconds as int) * (TICKS_PER_SECOND as int),
                Err(TimeError::Overflow) => {
                    (seconds as int) * (TICKS_PER_SECOND as int) < i64::MIN as int
                        || (seconds as int) * (TICKS_PER_SECOND as int) > i64::MAX as int
                },
                Err(_) => false,
            },
    {
        match seconds.checked_mul(TICKS_PER_SECOND) {
            Some(v) => {
                proof {
                    assert(v as int == (seconds as int) * (TICKS_PER_SECOND as int));
                }
                Ok(Self(v))
            }
            None => Err(TimeError::Overflow),
        }
    }

    pub fn from_millis(millis: i64) -> (r: Result<Self, TimeError>)
        ensures
            match r {
                Ok(t) => t.0 as int == (millis as int) * 705_600,
                Err(TimeError::Overflow) => {
                    (millis as int) * 705_600 < i64::MIN as int
                        || (millis as int) * 705_600 > i64::MAX as int
                },
                Err(_) => false,
            },
    {
        let ticks_per_ms = TICKS_PER_SECOND / 1_000;
        proof {
            assert(ticks_per_ms == 705_600);
        }
        match millis.checked_mul(ticks_per_ms) {
            Some(v) => {
                proof {
                    assert(v as int == (millis as int) * 705_600);
                }
                Ok(Self(v))
            }
            None => Err(TimeError::Overflow),
        }
    }

    pub fn checked_add(self, rhs: Self) -> (r: Result<Self, TimeError>)
        ensures
            match r {
                Ok(t) => t.0 as int == (self.0 as int) + (rhs.0 as int),
                Err(TimeError::Overflow) => {
                    (self.0 as int) + (rhs.0 as int) < i64::MIN as int
                        || (self.0 as int) + (rhs.0 as int) > i64::MAX as int
                },
                Err(_) => false,
            },
    {
        match self.0.checked_add(rhs.0) {
            Some(v) => {
                proof {
                    assert(v as int == (self.0 as int) + (rhs.0 as int));
                }
                Ok(Self(v))
            }
            None => Err(TimeError::Overflow),
        }
    }

    pub fn checked_sub(self, rhs: Self) -> (r: Result<Self, TimeError>)
        ensures
            match r {
                Ok(t) => t.0 as int == (self.0 as int) - (rhs.0 as int),
                Err(TimeError::Overflow) => {
                    (self.0 as int) - (rhs.0 as int) < i64::MIN as int
                        || (self.0 as int) - (rhs.0 as int) > i64::MAX as int
                },
                Err(_) => false,
            },
    {
        match self.0.checked_sub(rhs.0) {
            Some(v) => {
                proof {
                    assert(v as int == (self.0 as int) - (rhs.0 as int));
                }
                Ok(Self(v))
            }
            None => Err(TimeError::Overflow),
        }
    }

    pub fn checked_mul(self, factor: i64) -> (r: Result<Self, TimeError>)
        ensures
            match r {
                Ok(t) => t.0 as int == (self.0 as int) * (factor as int),
                Err(TimeError::Overflow) => {
                    (self.0 as int) * (factor as int) < i64::MIN as int
                        || (self.0 as int) * (factor as int) > i64::MAX as int
                },
                Err(_) => false,
            },
    {
        match self.0.checked_mul(factor) {
            Some(v) => {
                proof {
                    assert(v as int == (self.0 as int) * (factor as int));
                }
                Ok(Self(v))
            }
            None => Err(TimeError::Overflow),
        }
    }

    pub fn checked_div(self, divisor: i64) -> (r: Result<Self, TimeError>)
        ensures
            divisor == 0 ==> r matches Err(TimeError::ZeroDenominator),
            match r {
                Ok(t) => t.0 as int
                    == (vstd::arithmetic::div_mod::rust_div(self.0 as int, divisor as int) as i64) as int,
                Err(TimeError::ZeroDenominator) => divisor == 0,
                Err(TimeError::Overflow) => self.0 == i64::MIN && divisor == -1,
                Err(_) => false,
            },
    {
        if divisor == 0 {
            return Err(TimeError::ZeroDenominator);
        }
        if self.0 == i64::MIN && divisor == -1 {
            return Err(TimeError::Overflow);
        }
        let v = self.0 / divisor;
        proof {
            assert(v as int
                == (vstd::arithmetic::div_mod::rust_div(self.0 as int, divisor as int) as i64) as int);
        }
        Ok(Self(v))
    }

    /// Scales `self` by an exact [`Rational`] using `i128` intermediates with Euclidean floor
    /// division toward `-infinity` when non-integral.
    pub fn checked_mul_rational(self, rate: Rational) -> (r: Result<Self, TimeError>)
        requires
            crate::rational::rational_wf(rate),
        ensures
            match r {
                Ok(t) => t.0 as int == floor_div_i128_spec(
                    (self.0 as int) * (crate::rational::rational_num(rate) as int),
                    crate::rational::rational_den(rate) as int,
                ),
                Err(TimeError::Overflow) => true,
                Err(TimeError::ZeroDenominator) => crate::rational::rational_den(rate) == 0,
                Err(_) => false,
            },
    {
        let rate_num = rate.num();
        let rate_den = rate.den();
        proof {
            assert(rate_num == crate::rational::rational_num(rate));
            assert(rate_den == crate::rational::rational_den(rate));
            assert(rate_den > 0);
        }
        let numerator = match i128::from(self.0).checked_mul(i128::from(rate_num)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(numerator as int == (self.0 as int) * (crate::rational::rational_num(rate) as int));
        }
        let denominator = i128::from(rate_den);
        proof {
            assert(denominator as int == crate::rational::rational_den(rate) as int);
            assert(denominator != 0);
        }
        let scaled = div_euclid_floor_i128(numerator, denominator)?;
        proof {
            assert(scaled as int == floor_div_i128_spec(
                (self.0 as int) * (crate::rational::rational_num(rate) as int),
                crate::rational::rational_den(rate) as int,
            ));
        }
        match i64::try_from(scaled) {
            Ok(v) => {
                proof {
                    assert(v as int == scaled as int);
                }
                Ok(Self(v))
            }
            Err(_) => Err(TimeError::Overflow),
        }
    }

    /// Converts a container/codec timestamp `pts` expressed in `num / den` seconds into exact `Ticks`.
    pub fn from_time_base(pts: i64, tb_num: i64, tb_den: i64) -> (r: Result<Self, TimeError>)
        ensures
            tb_den == 0 ==> r matches Err(TimeError::ZeroDenominator),
            match r {
                Ok(t) => t.0 as int == round_nearest_i128_spec(
                    (pts as int) * (tb_num as int) * (TICKS_PER_SECOND as int),
                    tb_den as int,
                ),
                Err(TimeError::ZeroDenominator) => tb_den == 0,
                Err(TimeError::Overflow) => true,
                Err(_) => false,
            },
    {
        if tb_den == 0 {
            return Err(TimeError::ZeroDenominator);
        }
        let partial = match i128::from(pts).checked_mul(i128::from(tb_num)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let numerator = match partial.checked_mul(i128::from(TICKS_PER_SECOND)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(numerator as int
                == (pts as int) * (tb_num as int) * (TICKS_PER_SECOND as int));
        }
        let denominator = i128::from(tb_den);
        proof {
            assert(denominator as int == tb_den as int);
            assert(denominator != 0);
        }
        let ticks = div_round_nearest_i128(numerator, denominator)?;
        proof {
            assert(ticks as int == round_nearest_i128_spec(
                (pts as int) * (tb_num as int) * (TICKS_PER_SECOND as int),
                tb_den as int,
            ));
        }
        match i64::try_from(ticks) {
            Ok(v) => {
                proof {
                    assert(v as int == ticks as int);
                }
                Ok(Self(v))
            }
            Err(_) => Err(TimeError::Overflow),
        }
    }

    /// Converts `self` into a container/codec timestamp expressed in `tb_num / tb_den` seconds
    /// (rounding toward `-infinity` for seek targets so we never overshoot).
    pub fn to_time_base(self, tb_num: i64, tb_den: i64) -> (r: Result<i64, TimeError>)
        ensures
            (tb_num == 0 || tb_den == 0) ==> r matches Err(TimeError::ZeroDenominator),
            match r {
                Ok(pts) => pts as int == floor_div_i128_spec(
                    (self.0 as int) * (tb_den as int),
                    (TICKS_PER_SECOND as int) * (tb_num as int),
                ),
                Err(TimeError::ZeroDenominator) => tb_num == 0 || tb_den == 0,
                Err(TimeError::Overflow) => true,
                Err(_) => false,
            },
    {
        if tb_num == 0 || tb_den == 0 {
            return Err(TimeError::ZeroDenominator);
        }
        let numerator = match i128::from(self.0).checked_mul(i128::from(tb_den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let denominator = match i128::from(TICKS_PER_SECOND).checked_mul(i128::from(tb_num)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(numerator as int == (self.0 as int) * (tb_den as int));
            assert(denominator as int == (TICKS_PER_SECOND as int) * (tb_num as int));
            assert(denominator != 0);
        }
        let pts = div_euclid_floor_i128(numerator, denominator)?;
        proof {
            assert(pts as int == floor_div_i128_spec(
                (self.0 as int) * (tb_den as int),
                (TICKS_PER_SECOND as int) * (tb_num as int),
            ));
        }
        match i64::try_from(pts) {
            Ok(v) => {
                proof {
                    assert(v as int == pts as int);
                }
                Ok(v)
            }
            Err(_) => Err(TimeError::Overflow),
        }
    }

    pub fn to_rational_seconds(self) -> (r: Rational)
        ensures
            crate::rational::rational_wf(r),
            (crate::rational::rational_num(r) as int) * (TICKS_PER_SECOND as int)
                == (self.0 as int) * (crate::rational::rational_den(r) as int),
    {
        let res = Rational::from_i128(self.0 as i128, TICKS_PER_SECOND as i128);
        proof {
            assert(self.0 as i128 as int == self.0 as int);
            assert(TICKS_PER_SECOND as i128 as int == TICKS_PER_SECOND as int);
            assert(TICKS_PER_SECOND > 0);
            assert(TICKS_PER_SECOND as int <= i64::MAX as int);
            assert(self.0 as i128 as int >= i64::MIN as int);
            assert(self.0 as i128 as int <= i64::MAX as int);
            assert(res matches Ok(_));
        }
        match res {
            Ok(r) => {
                proof {
                    assert((crate::rational::rational_num(r) as int) * (TICKS_PER_SECOND as int)
                        == (self.0 as int) * (crate::rational::rational_den(r) as int));
                }
                r
            }
            Err(_) => {
                proof {
                    assert(false);
                }
                Rational::zero_value()
            }
        }
    }

    /// Floating-point seconds convenience helper strictly for external display / telemetry.
    pub fn to_seconds_f64(self) -> f64 {
        (self.0 as f64) / (TICKS_PER_SECOND as f64)
    }
}

/// Strictly positive rational frame rate `num / den` frames per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameRate {
    pub num: u32,
    pub den: u32,
}


impl FrameRate {
    pub const FPS_24: Self = Self { num: 24, den: 1 };
    pub const FPS_30: Self = Self { num: 30, den: 1 };
    pub const FPS_60: Self = Self { num: 60, den: 1 };
    pub const FPS_120: Self = Self { num: 120, den: 1 };

    pub fn new(num: u32, den: u32) -> (r: Result<Self, TimeError>)
        ensures
            match r {
                Ok(f) => frame_rate_wf(f) && f.num == num && f.den == den,
                Err(TimeError::NonPositiveFrameRate { num: n, den: d }) => {
                    n == num && d == den && (num == 0 || den == 0)
                },
                Err(_) => false,
            },
    {
        let fps = Self { num, den };
        match fps.validate() {
            Ok(()) => {
                proof {
                    assert(frame_rate_wf(fps));
                }
                Ok(fps)
            }
            Err(e) => Err(e),
        }
    }

    pub fn validate(&self) -> (r: Result<(), TimeError>)
        ensures
            match r {
                Ok(()) => frame_rate_wf(*self),
                Err(TimeError::NonPositiveFrameRate { num, den }) => {
                    num == self.num && den == self.den && !frame_rate_wf(*self)
                },
                Err(_) => false,
            },
    {
        let num = self.num;
        let den = self.den;
        if num == 0 || den == 0 {
            proof {
                assert(!frame_rate_wf(*self));
            }
            return Err(TimeError::NonPositiveFrameRate { num, den });
        }
        proof {
            assert(frame_rate_wf(*self));
        }
        Ok(())
    }

    pub fn as_rational(&self) -> (r: Rational)
        ensures
            crate::rational::rational_wf(r),
            self.den != 0 ==> (crate::rational::rational_num(r) as int) * (self.den as int)
                == (self.num as int) * (crate::rational::rational_den(r) as int),
    {
        let num = i64::from(self.num);
        let den = i64::from(self.den);
        proof {
            assert(num as int == self.num as int);
            assert(den as int == self.den as int);
        }
        match Rational::new(num, den) {
            Ok(r) => {
                proof {
                    assert((crate::rational::rational_num(r) as int) * (den as int)
                        == (num as int) * (crate::rational::rational_den(r) as int));
                }
                r
            }
            Err(_) => {
                proof {
                    assert(self.den == 0);
                }
                Rational::one_value()
            }
        }
    }

    /// Exact integer ticks per frame when `(TICKS_PER_SECOND * den)` divides evenly by `num`.
    pub fn ticks_per_frame(&self) -> (r: Result<Ticks, TimeError>)
        ensures
            match r {
                Ok(t) => frame_rate_wf(*self)
                    && (t.0 as int) * (self.num as int)
                        == (TICKS_PER_SECOND as int) * (self.den as int),
                Err(TimeError::NonExactTicksPerFrame { num, den }) => {
                    frame_rate_wf(*self) && num == self.num && den == self.den
                        && ((TICKS_PER_SECOND as int) * (self.den as int)) % (self.num as int) != 0
                },
                Err(TimeError::NonPositiveFrameRate { .. }) => !frame_rate_wf(*self),
                Err(_) => false,
            },
    {
        match self.validate() {
            Ok(()) => {}
            Err(e) => return Err(e),
        }
        proof {
            assert(frame_rate_wf(*self));
            assert(self.num > 0);
            assert(self.den > 0);
            assert((TICKS_PER_SECOND as int) * (self.den as int) <= i128::MAX as int)
                by (nonlinear_arith)
                requires
                    TICKS_PER_SECOND == 705_600_000,
                    0 <= self.den as int,
                    self.den as int <= 4_294_967_295,
            ;
        }
        let total = match i128::from(TICKS_PER_SECOND).checked_mul(i128::from(self.den)) {
            Some(v) => v,
            None => {
                proof {
                    assert(false);
                }
                return Err(TimeError::Overflow);
            }
        };
        proof {
            assert(total as int == (TICKS_PER_SECOND as int) * (self.den as int));
            assert(total > 0);
        }
        let denom = i128::from(self.num);
        proof {
            assert(denom as int == self.num as int);
            assert(denom > 0);
        }
        if total % denom != 0 {
            proof {
                assert((total % denom) as int != 0);
                assert(vstd::arithmetic::div_mod::rust_rem(total as int, denom as int)
                    == (total as int) % (denom as int));
                assert((total as int) % (denom as int) != 0);
                assert(total as int == (TICKS_PER_SECOND as int) * (self.den as int));
                assert(denom as int == self.num as int);
            }
            return Err(TimeError::NonExactTicksPerFrame {
                num: self.num,
                den: self.den,
            });
        }
        let per_frame = total / denom;
        proof {
            assert(per_frame as int == vstd::arithmetic::div_mod::rust_div(total as int, denom as int));
            assert((total % denom) as int == vstd::arithmetic::div_mod::rust_rem(total as int, denom as int));
            assert(vstd::arithmetic::div_mod::rust_rem(total as int, denom as int) == 0);
            lemma_rust_div_rem_identity(total as int, denom as int);
            // exact positive quotient relation
            assert(per_frame as int * (denom as int) == total as int) by (nonlinear_arith)
                requires
                    total as int == vstd::arithmetic::div_mod::rust_div(total as int, denom as int)
                        * (denom as int)
                        + vstd::arithmetic::div_mod::rust_rem(total as int, denom as int),
                    per_frame as int == vstd::arithmetic::div_mod::rust_div(total as int, denom as int),
                    vstd::arithmetic::div_mod::rust_rem(total as int, denom as int) == 0,
            ;
            assert(per_frame as int >= 0);
            assert(per_frame as int <= total as int) by (nonlinear_arith)
                requires
                    per_frame as int * (denom as int) == total as int,
                    denom as int >= 1,
                    total as int > 0,
            ;
            assert(total as int <= i64::MAX as int) by (nonlinear_arith)
                requires
                    total as int == (TICKS_PER_SECOND as int) * (self.den as int),
                    TICKS_PER_SECOND == 705_600_000,
                    0 <= self.den as int,
                    self.den as int <= 4_294_967_295,
            ;
            assert(per_frame as int <= i64::MAX as int);
        }
        match i64::try_from(per_frame) {
            Ok(v) => {
                proof {
                    assert(v as int == per_frame as int);
                    assert(v as int * (self.num as int)
                        == (TICKS_PER_SECOND as int) * (self.den as int));
                }
                Ok(Ticks(v))
            }
            Err(_) => Err(TimeError::Overflow),
        }
    }

    /// Converts a zero-based frame index into exact `Ticks`.
    pub fn frame_to_ticks(&self, frame: i64) -> (r: Result<Ticks, TimeError>)
        ensures
            match r {
                Ok(t) => frame_rate_wf(*self)
                    && t.0 as int == floor_div_i128_spec(
                        (frame as int) * (TICKS_PER_SECOND as int) * (self.den as int),
                        self.num as int,
                    ),
                Err(TimeError::NonPositiveFrameRate { .. }) => !frame_rate_wf(*self),
                Err(_) => true,
            },
    {
        match self.validate() {
            Ok(()) => {}
            Err(e) => return Err(e),
        }
        proof {
            assert(frame_rate_wf(*self));
            assert(self.num > 0);
            assert(self.den > 0);
        }
        let partial = match i128::from(frame).checked_mul(i128::from(TICKS_PER_SECOND)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let numerator = match partial.checked_mul(i128::from(self.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(partial as int == (frame as int) * (TICKS_PER_SECOND as int));
            assert(numerator as int == (frame as int) * (TICKS_PER_SECOND as int) * (self.den as int));
        }
        let denominator = i128::from(self.num);
        proof {
            assert(denominator as int == self.num as int);
            assert(denominator > 0);
        }
        let ticks = div_euclid_floor_i128(numerator, denominator)?;
        proof {
            assert(ticks as int == floor_div_i128_spec(
                (frame as int) * (TICKS_PER_SECOND as int) * (self.den as int),
                self.num as int,
            ));
        }
        match i64::try_from(ticks) {
            Ok(v) => {
                proof {
                    assert(v as int == ticks as int);
                }
                Ok(Ticks(v))
            }
            Err(_) => Err(TimeError::Overflow),
        }
    }

    /// Converts `ticks` to a frame index using exact Euclidean floor division (`floor(t * fps)`).
    pub fn ticks_to_frame_floor(&self, ticks: Ticks) -> (r: Result<i64, TimeError>)
        ensures
            match r {
                Ok(frame) => frame_rate_wf(*self)
                    && frame as int == floor_div_i128_spec(
                        (ticks.0 as int) * (self.num as int),
                        (TICKS_PER_SECOND as int) * (self.den as int),
                    ),
                Err(TimeError::NonPositiveFrameRate { .. }) => !frame_rate_wf(*self),
                Err(_) => true,
            },
    {
        match self.validate() {
            Ok(()) => {}
            Err(e) => return Err(e),
        }
        proof {
            assert(frame_rate_wf(*self));
            assert(self.num > 0);
            assert(self.den > 0);
        }
        let numerator = match i128::from(ticks.0).checked_mul(i128::from(self.num)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let denominator = match i128::from(TICKS_PER_SECOND).checked_mul(i128::from(self.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(numerator as int == (ticks.0 as int) * (self.num as int));
            assert(denominator as int == (TICKS_PER_SECOND as int) * (self.den as int));
            assert(denominator > 0);
        }
        let frame = div_euclid_floor_i128(numerator, denominator)?;
        proof {
            assert(frame as int == floor_div_i128_spec(
                (ticks.0 as int) * (self.num as int),
                (TICKS_PER_SECOND as int) * (self.den as int),
            ));
        }
        match i64::try_from(frame) {
            Ok(v) => {
                proof {
                    assert(v as int == frame as int);
                }
                Ok(v)
            }
            Err(_) => Err(TimeError::Overflow),
        }
    }

    /// Returns `Some(frame)` if `ticks` lies on an exact frame boundary for this frame rate, else `None`.
    pub fn ticks_to_frame_exact(&self, ticks: Ticks) -> (r: Result<Option<i64>, TimeError>)
        ensures
            match r {
                Ok(Some(frame)) => frame_rate_wf(*self)
                    && (frame as int) * (TICKS_PER_SECOND as int) * (self.den as int)
                        == (ticks.0 as int) * (self.num as int),
                Ok(None) => frame_rate_wf(*self)
                    && vstd::arithmetic::div_mod::rust_rem(
                        (ticks.0 as int) * (self.num as int),
                        (TICKS_PER_SECOND as int) * (self.den as int),
                    ) != 0,
                Err(TimeError::NonPositiveFrameRate { .. }) => !frame_rate_wf(*self),
                Err(_) => true,
            },
    {
        match self.validate() {
            Ok(()) => {}
            Err(e) => return Err(e),
        }
        proof {
            assert(frame_rate_wf(*self));
            assert(self.num > 0);
            assert(self.den > 0);
        }
        let numerator = match i128::from(ticks.0).checked_mul(i128::from(self.num)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let denominator = match i128::from(TICKS_PER_SECOND).checked_mul(i128::from(self.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(numerator as int == (ticks.0 as int) * (self.num as int));
            assert(denominator as int == (TICKS_PER_SECOND as int) * (self.den as int));
            assert(denominator > 0);
        }
        if numerator % denominator != 0 {
            proof {
                assert(vstd::arithmetic::div_mod::rust_rem(numerator as int, denominator as int) != 0);
            }
            return Ok(None);
        }
        proof {
            assert(vstd::arithmetic::div_mod::rust_rem(numerator as int, denominator as int) == 0);
        }
        let frame = numerator / denominator;
        proof {
            assert(frame as int == vstd::arithmetic::div_mod::rust_div(numerator as int, denominator as int));
            lemma_rust_div_rem_identity(numerator as int, denominator as int);
            assert(frame as int * (denominator as int) == numerator as int) by (nonlinear_arith)
                requires
                    numerator as int == vstd::arithmetic::div_mod::rust_div(numerator as int, denominator as int)
                        * (denominator as int)
                        + vstd::arithmetic::div_mod::rust_rem(numerator as int, denominator as int),
                    frame as int == vstd::arithmetic::div_mod::rust_div(numerator as int, denominator as int),
                    vstd::arithmetic::div_mod::rust_rem(numerator as int, denominator as int) == 0,
            ;
            assert(frame as int * (TICKS_PER_SECOND as int) * (self.den as int)
                == frame as int * (denominator as int)) by (nonlinear_arith)
                requires
                    denominator as int == (TICKS_PER_SECOND as int) * (self.den as int),
            ;
            assert(frame as int * (TICKS_PER_SECOND as int) * (self.den as int)
                == (ticks.0 as int) * (self.num as int));
        }
        match i64::try_from(frame) {
            Ok(v) => {
                proof {
                    assert(v as int == frame as int);
                    assert(v as int * (TICKS_PER_SECOND as int) * (self.den as int)
                        == (ticks.0 as int) * (self.num as int));
                }
                Ok(Some(v))
            }
            Err(_) => Err(TimeError::Overflow),
        }
    }
}

/// Exact half-open time interval `[start, end)` with invariant `start <= end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TimeRange {
    pub start: Ticks,
    pub end: Ticks,
}


impl TimeRange {
    pub fn new(start: Ticks, end: Ticks) -> (r: Result<Self, TimeError>)
        ensures
            match r {
                Ok(range) => range.start.0 == start.0
                    && range.end.0 == end.0
                    && time_range_wf(range),
                Err(TimeError::InvalidRange { start: s, end: e }) => {
                    s.0 == start.0 && e.0 == end.0 && start.0 > end.0
                },
                Err(_) => false,
            },
    {
        if start.0 > end.0 {
            return Err(TimeError::InvalidRange { start, end });
        }
        proof {
            assert(time_range_wf(Self { start, end }));
        }
        Ok(Self { start, end })
    }

    pub fn from_start_duration(start: Ticks, duration: Ticks) -> (r: Result<Self, TimeError>)
        ensures
            match r {
                Ok(range) => time_range_wf(range)
                    && range.start.0 == start.0
                    && range.end.0 as int == (start.0 as int) + (duration.0 as int),
                Err(TimeError::NegativeDuration { duration: d }) => {
                    d.0 == duration.0 && duration.0 < 0
                },
                Err(TimeError::Overflow) => {
                    (start.0 as int) + (duration.0 as int) < i64::MIN as int
                        || (start.0 as int) + (duration.0 as int) > i64::MAX as int
                },
                Err(_) => false,
            },
    {
        if duration.0 < 0 {
            return Err(TimeError::NegativeDuration { duration });
        }
        let end = start.checked_add(duration)?;
        proof {
            assert(end.0 as int == (start.0 as int) + (duration.0 as int));
            assert(start.0 <= end.0);
        }
        Self::new(start, end)
    }

    pub fn duration(&self) -> (r: Result<Ticks, TimeError>)
        ensures
            match r {
                Ok(d) => d.0 as int == (self.end.0 as int) - (self.start.0 as int),
                Err(TimeError::Overflow) => true,
                Err(_) => false,
            },
    {
        self.end.checked_sub(self.start)
    }

    pub const fn is_empty(&self) -> (r: bool)
        ensures
            r == (self.start.0 == self.end.0),
    {
        self.start.0 == self.end.0
    }

    /// Half-open containment: `start <= t < end`.
    pub const fn contains(&self, t: Ticks) -> (r: bool)
        ensures
            r == time_range_contains(*self, t),
    {
        self.start.0 <= t.0 && t.0 < self.end.0
    }

    /// Returns `true` when two half-open intervals share at least one tick.
    pub const fn intersects(&self, other: Self) -> (r: bool)
        requires
            time_range_wf(*self),
            time_range_wf(other),
        ensures
            r == (!(self.start.0 == self.end.0)
                && !(other.start.0 == other.end.0)
                && self.start.0 < other.end.0
                && other.start.0 < self.end.0),
            r <==> exists|t: i64|
                #[trigger] time_range_contains_i64(*self, t)
                    && time_range_contains_i64(other, t),
    {
        let nonempty = self.start.0 != self.end.0;
        let other_nonempty = other.start.0 != other.end.0;
        let ordered = self.start.0 < other.end.0 && other.start.0 < self.end.0;
        let result = nonempty && other_nonempty && ordered;
        proof {
            if result {
                let t = if self.start.0 >= other.start.0 { self.start.0 } else { other.start.0 };
                assert(time_range_contains_i64(*self, t));
                assert(time_range_contains_i64(other, t));
            } else {
                assert(forall|t: i64| !(time_range_contains_i64(*self, t)
                    && time_range_contains_i64(other, t)));
            }
        }
        result
    }

    /// Returns the non-empty intersection of two half-open intervals, or `None` if disjoint.
    pub fn intersection(&self, other: Self) -> (r: Option<Self>)
        ensures
            match r {
                Some(inter) => time_range_wf(inter)
                    && inter.start.0 == if self.start.0 >= other.start.0 {
                        self.start.0
                    } else {
                        other.start.0
                    }
                    && inter.end.0 == if self.end.0 <= other.end.0 {
                        self.end.0
                    } else {
                        other.end.0
                    }
                    && inter.start.0 < inter.end.0,
                None => !(if self.start.0 >= other.start.0 {
                        self.start.0
                    } else {
                        other.start.0
                    } < if self.end.0 <= other.end.0 {
                        self.end.0
                    } else {
                        other.end.0
                    }),
            },
    {
        let start = if self.start.0 >= other.start.0 { self.start } else { other.start };
        let end = if self.end.0 <= other.end.0 { self.end } else { other.end };
        if start.0 < end.0 {
            proof {
                assert(time_range_wf(Self { start, end }));
            }
            Some(Self { start, end })
        } else {
            None
        }
    }

    /// Shifts both endpoints by `delta` with overflow checking.
    pub fn shift(&self, delta: Ticks) -> (r: Result<Self, TimeError>)
        requires
            time_range_wf(*self),
        ensures
            match r {
                Ok(range) => time_range_wf(range)
                    && range.start.0 as int == (self.start.0 as int) + (delta.0 as int)
                    && range.end.0 as int == (self.end.0 as int) + (delta.0 as int),
                Err(TimeError::Overflow) => {
                    (self.start.0 as int) + (delta.0 as int) < i64::MIN as int
                        || (self.start.0 as int) + (delta.0 as int) > i64::MAX as int
                        || (self.end.0 as int) + (delta.0 as int) < i64::MIN as int
                        || (self.end.0 as int) + (delta.0 as int) > i64::MAX as int
                },
                Err(_) => false,
            },
    {
        let start = self.start.checked_add(delta)?;
        let end = self.end.checked_add(delta)?;
        proof {
            assert(start.0 as int == (self.start.0 as int) + (delta.0 as int));
            assert(end.0 as int == (self.end.0 as int) + (delta.0 as int));
            assert(start.0 <= end.0);
        }
        Self::new(start, end)
    }

    /// Clamps `t` into `[self.start, self.end]`.
    pub fn clamp(&self, t: Ticks) -> (r: Ticks)
        ensures
            r.0 == if t.0 < self.start.0 {
                self.start.0
            } else if t.0 > self.end.0 {
                self.end.0
            } else {
                t.0
            },
    {
        if t.0 < self.start.0 {
            self.start
        } else if t.0 > self.end.0 {
            self.end
        } else {
            t
        }
    }
}

fn div_euclid_floor_i128(num: i128, den: i128) -> (r: Result<i128, TimeError>)
    ensures
        den == 0 ==> r matches Err(TimeError::ZeroDenominator),
        den != 0 ==> (r matches Ok(_) || r matches Err(TimeError::Overflow)),
        match r {
            Ok(v) => v as int == floor_div_i128_spec(num as int, den as int),
            Err(_) => true,
        },
{
    if den == 0 {
        return Err(TimeError::ZeroDenominator);
    }
    let n = if den < 0 {
        match num.checked_neg() {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        }
    } else {
        num
    };
    let d = if den < 0 {
        match den.checked_neg() {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        }
    } else {
        den
    };
    proof {
        if den < 0 {
            assert(n as int == -(num as int));
            assert(d as int == -(den as int));
        } else {
            assert(n == num);
            assert(d == den);
        }
        assert(d > 0);
    }
    let q = n / d;
    let r = n % d;
    proof {
        assert(q as int == vstd::arithmetic::div_mod::rust_div(n as int, d as int));
        assert(r as int == vstd::arithmetic::div_mod::rust_rem(n as int, d as int));
    }
    if r < 0 {
        match q.checked_sub(1) {
            Some(v) => {
                proof {
                    assert(v as int == q as int - 1);
                    assert(r as int == vstd::arithmetic::div_mod::rust_rem(
                        if den < 0 { -(num as int) } else { num as int },
                        if den < 0 { -(den as int) } else { den as int },
                    ));
                    assert(v as int == floor_div_i128_spec(num as int, den as int));
                }
                Ok(v)
            }
            None => Err(TimeError::Overflow),
        }
    } else {
        proof {
            assert(q as int == vstd::arithmetic::div_mod::rust_div(
                if den < 0 { -(num as int) } else { num as int },
                if den < 0 { -(den as int) } else { den as int },
            ));
            assert(r as int == vstd::arithmetic::div_mod::rust_rem(
                if den < 0 { -(num as int) } else { num as int },
                if den < 0 { -(den as int) } else { den as int },
            ));
            assert(q as int == floor_div_i128_spec(num as int, den as int));
        }
        Ok(q)
    }
}

fn div_round_nearest_i128(num: i128, den: i128) -> (r: Result<i128, TimeError>)
    ensures
        den == 0 ==> r matches Err(TimeError::ZeroDenominator),
        den != 0 ==> (r matches Ok(_) || r matches Err(TimeError::Overflow)),
        match r {
            Ok(v) => v as int == round_nearest_i128_spec(num as int, den as int),
            Err(_) => true,
        },
{
    if den == 0 {
        return Err(TimeError::ZeroDenominator);
    }
    let n = if den < 0 {
        match num.checked_neg() {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        }
    } else {
        num
    };
    let d = if den < 0 {
        match den.checked_neg() {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        }
    } else {
        den
    };
    proof {
        if den < 0 {
            assert(n as int == -(num as int));
            assert(d as int == -(den as int));
        } else {
            assert(n == num);
            assert(d == den);
        }
        assert(d > 0);
    }
    let half = d / 2;
    proof {
        assert(half as int == (if den < 0 { -(den as int) } else { den as int }) / 2);
    }
    if n >= 0 {
        let adjusted = match n.checked_add(half) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(adjusted as int == n as int + half as int);
        }
        Ok(adjusted / d)
    } else {
        let adjusted = match n.checked_sub(half) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(adjusted as int == n as int - half as int);
        }
        Ok(adjusted / d)
    }
}

} // verus!

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawFrameRate {
    num: u32,
    den: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawTimeRange {
    start: Ticks,
    end: Ticks,
}

impl Serialize for Ticks {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Ticks {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        i64::deserialize(deserializer).map(Ticks)
    }
}

impl Serialize for FrameRate {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let raw = RawFrameRate { num: self.num, den: self.den };
        raw.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FrameRate {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawFrameRate::deserialize(deserializer)?;
        FrameRate::new(raw.num, raw.den).map_err(serde::de::Error::custom)
    }
}

impl Serialize for TimeRange {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let raw = RawTimeRange { start: self.start, end: self.end };
        raw.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TimeRange {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawTimeRange::deserialize(deserializer)?;
        TimeRange::new(raw.start, raw.end).map_err(serde::de::Error::custom)
    }
}

// TRUSTED: this serde adapter delegates to the verified FrameRate::new, which rejects non-positive rates; serde tests cover validation.
impl TryFrom<RawFrameRate> for FrameRate {
    type Error = TimeError;

    fn try_from(raw: RawFrameRate) -> Result<Self, Self::Error> {
        let RawFrameRate { num, den } = raw;
        Self::new(num, den)
    }
}

// TRUSTED: this serde adapter delegates to the verified TimeRange::new, which rejects inverted ranges; serde tests cover validation.
impl TryFrom<RawTimeRange> for TimeRange {
    type Error = TimeError;

    fn try_from(raw: RawTimeRange) -> Result<Self, Self::Error> {
        let RawTimeRange { start, end } = raw;
        Self::new(start, end)
    }
}

// TRUSTED: RawFrameRate is a transparent serde wire mirror of FrameRate; this conversion copies the two fields unchanged and serde tests exercise it.
impl From<FrameRate> for RawFrameRate {
    fn from(fps: FrameRate) -> Self {
        let FrameRate { num, den } = fps;
        Self { num, den }
    }
}

// TRUSTED: RawTimeRange is a transparent serde wire mirror of TimeRange; this conversion copies both endpoints unchanged and serde tests exercise it.
impl From<TimeRange> for RawTimeRange {
    fn from(range: TimeRange) -> Self {
        let TimeRange { start, end } = range;
        Self { start, end }
    }
}

// TRUSTED: Display only formats the tick count for humans; no verified code reads its output.
impl fmt::Display for Ticks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}t", self.0)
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

#[cfg(test)]
mod spots {
    use super::*;
    use vstd::pervasive::runtime_assert;

    verus! {

    /// pdd_spot: one second is exactly 705_600_000 ticks.
    #[test]
    fn spot_one_second_ticks() {
        match Ticks::from_seconds(1) {
            Ok(t) => runtime_assert(t.as_i64() == 705_600_000),
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_spot: 500 milliseconds are exactly 352_800_000 ticks.
    #[test]
    fn spot_half_second_millis() {
        match Ticks::from_millis(500) {
            Ok(t) => runtime_assert(t.as_i64() == 352_800_000),
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_spot: checked tick addition sums exact integers.
    #[test]
    fn spot_ticks_checked_add() {
        match Ticks::new(100).checked_add(Ticks::new(250)) {
            Ok(t) => runtime_assert(t.as_i64() == 350),
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_spot: checked tick overflow reports Overflow.
    #[test]
    fn spot_ticks_overflow_errors() {
        match Ticks::new(i64::MAX).checked_add(Ticks::new(1)) {
            Err(TimeError::Overflow) => runtime_assert(true),
            _ => runtime_assert(false),
        }
    }

    /// pdd_spot: 30 fps has exactly 23_520_000 ticks per frame.
    #[test]
    fn spot_30fps_ticks_per_frame() {
        match FrameRate::FPS_30.ticks_per_frame() {
            Ok(t) => runtime_assert(t.as_i64() == 23_520_000),
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_spot: zero frame-rate numerator is rejected with its payload.
    #[test]
    fn spot_frame_rate_zero_rejected() {
        match FrameRate::new(0, 1) {
            Err(TimeError::NonPositiveFrameRate { num, den }) => {
                runtime_assert(num == 0);
                runtime_assert(den == 1);
            }
            _ => runtime_assert(false),
        }
    }

    /// pdd_spot: a half-open range contains its start and excludes its end.
    #[test]
    fn spot_range_half_open_contains() {
        match TimeRange::from_start_duration(Ticks::new(100), Ticks::new(400)) {
            Ok(r) => {
                runtime_assert(r.start.as_i64() == 100);
                runtime_assert(r.end.as_i64() == 500);
                runtime_assert(r.contains(Ticks::new(100)));
                runtime_assert(!r.contains(Ticks::new(500)));
                runtime_assert(!r.is_empty());
            }
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_spot: adjacent half-open ranges do not intersect.
    #[test]
    fn spot_adjacent_ranges_disjoint() {
        match (
            TimeRange::new(Ticks::new(100), Ticks::new(500)),
            TimeRange::new(Ticks::new(500), Ticks::new(900)),
        ) {
            (Ok(r1), Ok(r2)) => {
                runtime_assert(!r1.intersects(r2));
                match r1.intersection(r2) {
                    None => runtime_assert(true),
                    Some(_) => runtime_assert(false),
                }
            }
            _ => runtime_assert(false),
        }
    }

    /// pdd_spot: overlapping ranges intersect on [300, 500).
    #[test]
    fn spot_overlap_intersection() {
        match (
            TimeRange::new(Ticks::new(100), Ticks::new(500)),
            TimeRange::new(Ticks::new(300), Ticks::new(700)),
        ) {
            (Ok(r1), Ok(r2)) => {
                runtime_assert(r1.intersects(r2));
                match r1.intersection(r2) {
                    Some(inter) => {
                        runtime_assert(inter.start.as_i64() == 300);
                        runtime_assert(inter.end.as_i64() == 500);
                    }
                    None => runtime_assert(false),
                }
            }
            _ => runtime_assert(false),
        }
    }

    /// pdd_spot: shifting a range moves both endpoints.
    #[test]
    fn spot_shift_range() {
        match TimeRange::new(Ticks::new(100), Ticks::new(500)) {
            Ok(r) => match r.shift(Ticks::new(50)) {
                Ok(s) => {
                    runtime_assert(s.start.as_i64() == 150);
                    runtime_assert(s.end.as_i64() == 550);
                }
                Err(_) => runtime_assert(false),
            },
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_spot: clamping below the range yields its start.
    #[test]
    fn spot_clamp_below_range() {
        match TimeRange::new(Ticks::new(100), Ticks::new(500)) {
            Ok(r) => {
                runtime_assert(r.clamp(Ticks::new(0)).as_i64() == 100);
                runtime_assert(r.clamp(Ticks::new(1000)).as_i64() == 500);
                runtime_assert(r.clamp(Ticks::new(250)).as_i64() == 250);
            }
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_refute: one second is 705_600_000 ticks, so it cannot be one tick more.
    #[cfg(pdd_refute = "ticks_one_second_off_by_one")]
    #[test]
    fn refute_ticks_one_second_off_by_one() {
        match Ticks::from_seconds(1) {
            Ok(t) => runtime_assert(t.as_i64() == 705_600_001),
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_refute: an inverted range is rejected, never returned as Ok.
    #[cfg(pdd_refute = "ticks_inverted_range_ok")]
    #[test]
    fn refute_ticks_inverted_range_ok() {
        match TimeRange::new(Ticks::new(10), Ticks::new(5)) {
            Ok(_) => runtime_assert(true),
            Err(_) => runtime_assert(false),
        }
    }

    } // verus!
}

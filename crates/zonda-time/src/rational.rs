use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::TimeError;

/// Exact reduced rational number `num / den` with strictly positive denominator (`den > 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawRational", into = "RawRational")]
pub struct Rational {
    num: i64,
    den: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRational {
    num: i64,
    den: i64,
}

impl TryFrom<RawRational> for Rational {
    type Error = TimeError;

    fn try_from(raw: RawRational) -> Result<Self, Self::Error> {
        let RawRational { num, den } = raw;
        Self::new(num, den)
    }
}

impl From<Rational> for RawRational {
    fn from(value: Rational) -> Self {
        let Rational { num, den } = value;
        Self { num, den }
    }
}

impl Rational {
    pub const ZERO: Self = Self { num: 0, den: 1 };
    pub const ONE: Self = Self { num: 1, den: 1 };

    /// Constructs a canonical reduced rational number with `den > 0`.
    pub fn new(num: i64, den: i64) -> Result<Self, TimeError> {
        Self::from_i128(i128::from(num), i128::from(den))
    }

    /// Constructs a canonical reduced rational from `i128` intermediates, rejecting zero
    /// denominator and values that do not fit in `i64` after reduction.
    pub(crate) fn from_i128(num: i128, den: i128) -> Result<Self, TimeError> {
        if den == 0 {
            return Err(TimeError::ZeroDenominator);
        }
        if num == 0 {
            return Ok(Self::ZERO);
        }
        let (signed_num, pos_den) = if den < 0 { (-num, -den) } else { (num, den) };
        let g = gcd_u128(signed_num.unsigned_abs(), pos_den.unsigned_abs());
        let g_i128 = i128::try_from(g).map_err(|_| TimeError::Overflow)?;
        let reduced_num = signed_num / g_i128;
        let reduced_den = pos_den / g_i128;
        let num_i64 = i64::try_from(reduced_num).map_err(|_| TimeError::Overflow)?;
        let den_i64 = i64::try_from(reduced_den).map_err(|_| TimeError::Overflow)?;
        Ok(Self {
            num: num_i64,
            den: den_i64,
        })
    }

    pub const fn num(self) -> i64 {
        self.num
    }

    pub const fn den(self) -> i64 {
        self.den
    }

    pub const fn is_zero(self) -> bool {
        self.num == 0
    }

    pub const fn is_positive(self) -> bool {
        self.num > 0
    }

    pub const fn is_negative(self) -> bool {
        self.num < 0
    }

    pub fn checked_add(self, rhs: Self) -> Result<Self, TimeError> {
        let num = i128::from(self.num)
            .checked_mul(i128::from(rhs.den))
            .and_then(|a| {
                i128::from(rhs.num)
                    .checked_mul(i128::from(self.den))
                    .and_then(|b| a.checked_add(b))
            })
            .ok_or(TimeError::Overflow)?;
        let den = i128::from(self.den)
            .checked_mul(i128::from(rhs.den))
            .ok_or(TimeError::Overflow)?;
        Self::from_i128(num, den)
    }

    pub fn checked_sub(self, rhs: Self) -> Result<Self, TimeError> {
        let num = i128::from(self.num)
            .checked_mul(i128::from(rhs.den))
            .and_then(|a| {
                i128::from(rhs.num)
                    .checked_mul(i128::from(self.den))
                    .and_then(|b| a.checked_sub(b))
            })
            .ok_or(TimeError::Overflow)?;
        let den = i128::from(self.den)
            .checked_mul(i128::from(rhs.den))
            .ok_or(TimeError::Overflow)?;
        Self::from_i128(num, den)
    }

    pub fn checked_mul(self, rhs: Self) -> Result<Self, TimeError> {
        let num = i128::from(self.num)
            .checked_mul(i128::from(rhs.num))
            .ok_or(TimeError::Overflow)?;
        let den = i128::from(self.den)
            .checked_mul(i128::from(rhs.den))
            .ok_or(TimeError::Overflow)?;
        Self::from_i128(num, den)
    }

    pub fn checked_div(self, rhs: Self) -> Result<Self, TimeError> {
        if rhs.num == 0 {
            return Err(TimeError::ZeroDenominator);
        }
        let num = i128::from(self.num)
            .checked_mul(i128::from(rhs.den))
            .ok_or(TimeError::Overflow)?;
        let den = i128::from(self.den)
            .checked_mul(i128::from(rhs.num))
            .ok_or(TimeError::Overflow)?;
        Self::from_i128(num, den)
    }

    pub fn to_f64(self) -> f64 {
        (self.num as f64) / (self.den as f64)
    }
}

impl Ord for Rational {
    fn cmp(&self, other: &Self) -> Ordering {
        let lhs = i128::from(self.num) * i128::from(other.den);
        let rhs = i128::from(other.num) * i128::from(self.den);
        lhs.cmp(&rhs)
    }
}

impl PartialOrd for Rational {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Rational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rational_ordering_arithmetic_and_serde_validation() {
        let a = Rational::new(1, 3).expect("1/3");
        let b = Rational::new(2, 5).expect("2/5");
        assert!(a < b);
        assert_eq!(
            a.checked_add(b).expect("add"),
            Rational::new(11, 15).expect("11/15")
        );
        assert_eq!(
            b.checked_sub(a).expect("sub"),
            Rational::new(1, 15).expect("1/15")
        );
        assert_eq!(
            a.checked_mul(b).expect("mul"),
            Rational::new(2, 15).expect("2/15")
        );
        assert_eq!(
            a.checked_div(b).expect("div"),
            Rational::new(5, 6).expect("5/6")
        );

        let bad_json = r#"{"num": 1, "den": 0}"#;
        assert!(serde_json::from_str::<Rational>(bad_json).is_err());

        let unreduced = r#"{"num": 6, "den": -9}"#;
        let parsed: Rational = serde_json::from_str(unreduced).expect("parse");
        assert_eq!(parsed.num(), -2);
        assert_eq!(parsed.den(), 3);
    }
}

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

use vstd::prelude::*;

use crate::error::TimeError;

verus! {

/// Abstract numerator of a rational.
pub closed spec fn rational_num(r: Rational) -> i64 {
    r.num
}

/// Abstract denominator of a rational.
pub closed spec fn rational_den(r: Rational) -> i64 {
    r.den
}

/// Canonical rational invariant: the denominator is strictly positive and zero is `0/1`.
pub open spec fn rational_wf(r: Rational) -> bool {
    rational_den(r) > 0 && (rational_num(r) == 0 ==> rational_den(r) == 1)
}

/// Whether a positive natural number `d` divides `n`.
pub open spec fn divides_nat(d: nat, n: nat) -> bool {
    d > 0 && exists|q: nat| #[trigger] (d * q) == n
}

/// If a positive `g` divides positive `a`, their quotient is the exact positive witness.
proof fn lemma_div_positive_multiple(a: nat, g: nat, q: nat)
    requires
        g >= 1,
        q >= 1,
        a == g * q,
    ensures
        a / g == q,
        a / g >= 1,
{
    assert(q * (g as int) + 0 == a as int);
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse_div(
        a as int, g as int, q as int, 0,
    );
    assert(a / g == q);
}

/// Any product of two `i64` values fits in the `i128` intermediate range.
proof fn lemma_i64_mul_fits_i128(x: i64, y: i64)
    ensures
        i128::MIN as int <= (x as int) * (y as int),
        (x as int) * (y as int) <= i128::MAX as int,
{
    assert(i128::MIN as int <= (x as int) * (y as int)
        && (x as int) * (y as int) <= i128::MAX as int) by (nonlinear_arith)
        requires
            i64::MIN as int <= x as int,
            x as int <= i64::MAX as int,
            i64::MIN as int <= y as int,
            y as int <= i64::MAX as int,
    ;
}

/// A product of an `i64` with a positive `i64` stays within the tighter bounds
/// used to show sums and differences of two cross-products fit in `i128`.
proof fn lemma_i64_times_positive_fits(x: i64, y: i64)
    requires
        y > 0,
    ensures
        i64::MIN as int * i64::MAX as int <= (x as int) * (y as int),
        (x as int) * (y as int) <= i64::MAX as int * i64::MAX as int,
{
    assert(i64::MIN as int * i64::MAX as int <= (x as int) * (y as int)
        && (x as int) * (y as int) <= i64::MAX as int * i64::MAX as int) by (nonlinear_arith)
        requires
            i64::MIN as int <= x as int,
            x as int <= i64::MAX as int,
            0 < y as int,
            y as int <= i64::MAX as int,
    ;
}

/// Euclidean greatest common divisor of two naturals, mapping `(0, 0)` to `1`.
pub open spec fn gcd_nat(a: nat, b: nat) -> nat
    decreases b
{
    if b == 0 {
        if a == 0 {
            1
        } else {
            a
        }
    } else {
        gcd_nat(b, a % b)
    }
}

/// The gcd of natural `a` and `b` is positive and divides both arguments.
proof fn lemma_gcd_nat_divides(a: nat, b: nat)
    ensures
        gcd_nat(a, b) >= 1,
        divides_nat(gcd_nat(a, b), a),
        divides_nat(gcd_nat(a, b), b),
    decreases b
{
    if b == 0 {
        if a == 0 {
            assert(0 == 1 * 0);
            assert(divides_nat(1, 0));
        } else {
            assert(a == a * 1);
            assert(divides_nat(a, a));
            assert(0 == a * 0);
            assert(divides_nat(a, 0));
        }
    } else {
        lemma_gcd_nat_divides(b, a % b);
        let g = gcd_nat(b, a % b);
        assert(g >= 1);
        let qb = choose|q: nat| #[trigger] (g * q) == b;
        let qr = choose|q: nat| #[trigger] (g * q) == (a % b);
        assert(b == g * qb);
        assert((a % b) == g * qr);
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod(a as int, b as int);
        assert(a == (a / b) * b + (a % b));
        assert(a == g * (qb * (a / b) + qr)) by (nonlinear_arith)
            requires
                b == g * qb,
                (a % b) == g * qr,
                a == (a / b) * b + (a % b),
        ;
        assert(divides_nat(g, a));
        assert(divides_nat(g, b));
    }
}

/// Exact reduced rational number `num / den` with strictly positive denominator (`den > 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rational {
    num: i64,
    den: i64,
}



impl Rational {
    pub(crate) fn zero_value() -> (r: Self)
        ensures
            rational_wf(r),
            rational_num(r) == 0,
            rational_den(r) == 1,
    {
        Self { num: 0, den: 1 }
    }

    pub(crate) fn one_value() -> (r: Self)
        ensures
            rational_wf(r),
            rational_num(r) == 1,
            rational_den(r) == 1,
    {
        Self { num: 1, den: 1 }
    }

    /// Constructs a canonical reduced rational number with `den > 0`.
    pub fn new(num: i64, den: i64) -> (r: Result<Self, TimeError>)
        ensures
            den == 0 ==> r matches Err(TimeError::ZeroDenominator),
            den != 0 && num == 0 ==> (match r {
                Ok(v) => rational_wf(v) && rational_num(v) == 0 && rational_den(v) == 1,
                Err(_) => false,
            }),
            den > 0 ==> r matches Ok(_),
            match r {
                Ok(v) => rational_wf(v)
                    && (rational_num(v) as int) * (den as int)
                        == (num as int) * (rational_den(v) as int),
                Err(_) => true,
            },
    {
        Self::from_i128(i128::from(num), i128::from(den))
    }

    /// Constructs a canonical reduced rational from `i128` intermediates, rejecting zero
    /// denominator and values that do not fit in `i64` after reduction.
    pub(crate) fn from_i128(num: i128, den: i128) -> (r: Result<Self, TimeError>)
        ensures
            den == 0 ==> r matches Err(TimeError::ZeroDenominator),
            den != 0 ==> (r matches Ok(_) || r matches Err(TimeError::Overflow)),
            den != 0 && num == 0 ==> (r matches Ok(v) && rational_wf(v)
                && rational_num(v) == 0 && rational_den(v) == 1),
            r matches Ok(v) ==> rational_wf(v),
            r matches Ok(v) ==> (rational_num(v) as int) * (den as int)
                == (num as int) * (rational_den(v) as int),
            (den > 0 && den as int <= i64::MAX as int
                && num as int >= i64::MIN as int && num as int <= i64::MAX as int)
                ==> r matches Ok(_),
    {
        if den == 0 {
            return Err(TimeError::ZeroDenominator);
        }
        if num == 0 {
            return Ok(Self { num: 0, den: 1 });
        }
        let abs_num = num.unsigned_abs();
        let abs_den = den.unsigned_abs();
        proof {
            assert(abs_num as int == if num < 0 { -(num as int) } else { num as int });
            assert(abs_den as int == if den < 0 { -(den as int) } else { den as int });
            assert(abs_num > 0);
            assert(abs_den > 0);
        }
        let g = gcd_u128(abs_num, abs_den);
        let red_num_abs = abs_num / g;
        let red_den_abs = abs_den / g;
        proof {
            lemma_gcd_nat_divides(abs_num as nat, abs_den as nat);
            assert(divides_nat(g as nat, abs_num as nat));
            assert(divides_nat(g as nat, abs_den as nat));
            let qn = choose|q: nat| #[trigger] ((g as nat) * q) == abs_num as nat;
            let qd = choose|q: nat| #[trigger] ((g as nat) * q) == abs_den as nat;
            assert(abs_num as nat == (g as nat) * qn);
            assert(abs_den as nat == (g as nat) * qd);
            assert(qn >= 1);
            assert(qd >= 1);
            lemma_div_positive_multiple(abs_num as nat, g as nat, qn);
            lemma_div_positive_multiple(abs_den as nat, g as nat, qd);
            assert(red_num_abs == qn);
            assert(red_den_abs == qd);
            assert(red_num_abs > 0);
            assert(red_den_abs > 0);
            assert(abs_num as int == (g as int) * (red_num_abs as int));
            assert(abs_den as int == (g as int) * (red_den_abs as int));
            assert(red_num_abs as int <= abs_num as int) by (nonlinear_arith)
                requires
                    abs_num as int == (g as int) * (red_num_abs as int),
                    g >= 1,
            ;
            assert(red_den_abs as int <= abs_den as int) by (nonlinear_arith)
                requires
                    abs_den as int == (g as int) * (red_den_abs as int),
                    g >= 1,
            ;
        }
        let red_num_i128 = match i128::try_from(red_num_abs) {
            Ok(v) => v,
            Err(_) => return Err(TimeError::Overflow),
        };
        proof {
            assert(red_num_i128 as int == red_num_abs as int);
        }
        let signed_red_num = if (num < 0) != (den < 0) {
            -red_num_i128
        } else {
            red_num_i128
        };
        proof {
            assert(signed_red_num as int
                == if (num < 0) != (den < 0) { -(red_num_abs as int) } else { red_num_abs as int });
            assert(signed_red_num as int != 0);
        }
        let num_i64 = match i64::try_from(signed_red_num) {
            Ok(v) => v,
            Err(_) => return Err(TimeError::Overflow),
        };
        let den_i64 = match i64::try_from(red_den_abs) {
            Ok(v) => v,
            Err(_) => return Err(TimeError::Overflow),
        };
        proof {
            assert(den_i64 > 0);
            assert((num_i64 as int) == signed_red_num as int);
            assert((den_i64 as int) == red_den_abs as int);
            assert(num_i64 != 0);
            if num < 0 {
                assert(num as int == -(abs_num as int));
                if den < 0 {
                    assert(den as int == -(abs_den as int));
                    assert(signed_red_num as int == red_num_abs as int);
                    assert((num_i64 as int) * (den as int) == (num as int) * (den_i64 as int))
                        by (nonlinear_arith)
                        requires
                            num as int == -(abs_num as int),
                            den as int == -(abs_den as int),
                            num_i64 as int == red_num_abs as int,
                            den_i64 as int == red_den_abs as int,
                            abs_num as int == (g as int) * (red_num_abs as int),
                            abs_den as int == (g as int) * (red_den_abs as int),
                    ;
                } else {
                    assert(den > 0);
                    assert(den as int == abs_den as int);
                    assert(signed_red_num as int == -(red_num_abs as int));
                    assert((num_i64 as int) * (den as int) == (num as int) * (den_i64 as int))
                        by (nonlinear_arith)
                        requires
                            num as int == -(abs_num as int),
                            den as int == abs_den as int,
                            num_i64 as int == -(red_num_abs as int),
                            den_i64 as int == red_den_abs as int,
                            abs_num as int == (g as int) * (red_num_abs as int),
                            abs_den as int == (g as int) * (red_den_abs as int),
                    ;
                }
            } else {
                assert(num > 0);
                assert(num as int == abs_num as int);
                if den < 0 {
                    assert(den as int == -(abs_den as int));
                    assert(signed_red_num as int == -(red_num_abs as int));
                    assert((num_i64 as int) * (den as int) == (num as int) * (den_i64 as int))
                        by (nonlinear_arith)
                        requires
                            num as int == abs_num as int,
                            den as int == -(abs_den as int),
                            num_i64 as int == -(red_num_abs as int),
                            den_i64 as int == red_den_abs as int,
                            abs_num as int == (g as int) * (red_num_abs as int),
                            abs_den as int == (g as int) * (red_den_abs as int),
                    ;
                } else {
                    assert(den > 0);
                    assert(den as int == abs_den as int);
                    assert(signed_red_num as int == red_num_abs as int);
                    assert((num_i64 as int) * (den as int) == (num as int) * (den_i64 as int))
                        by (nonlinear_arith)
                        requires
                            num as int == abs_num as int,
                            den as int == abs_den as int,
                            num_i64 as int == red_num_abs as int,
                            den_i64 as int == red_den_abs as int,
                            abs_num as int == (g as int) * (red_num_abs as int),
                            abs_den as int == (g as int) * (red_den_abs as int),
                    ;
                }
            }
        }
        Ok(Self {
            num: num_i64,
            den: den_i64,
        })
    }

    pub const fn num(self) -> (r: i64)
        ensures
            r == rational_num(self),
    {
        self.num
    }

    pub const fn den(self) -> (r: i64)
        ensures
            r == rational_den(self),
    {
        self.den
    }

    pub const fn is_zero(self) -> (r: bool)
        ensures
            r == (rational_num(self) == 0),
    {
        self.num == 0
    }

    pub const fn is_positive(self) -> (r: bool)
        ensures
            r == (rational_num(self) > 0),
    {
        self.num > 0
    }

    pub const fn is_negative(self) -> (r: bool)
        ensures
            r == (rational_num(self) < 0),
    {
        self.num < 0
    }

    pub fn checked_add(self, rhs: Self) -> (r: Result<Self, TimeError>)
        requires
            rational_wf(self),
            rational_wf(rhs),
        ensures
            (rational_num(self) == 0 && rational_num(rhs) == 0) ==> (match r {
                Ok(v) => rational_wf(v) && rational_num(v) == 0 && rational_den(v) == 1,
                Err(_) => false,
            }),
            match r {
                Ok(v) => rational_wf(v)
                    && (rational_num(v) as int)
                        * ((rational_den(self) as int) * (rational_den(rhs) as int))
                        == ((rational_num(self) as int) * (rational_den(rhs) as int)
                            + (rational_num(rhs) as int) * (rational_den(self) as int))
                            * (rational_den(v) as int),
                Err(TimeError::Overflow) => true,
                Err(_) => false,
            },
    {
        proof {
            assert(self.num == rational_num(self));
            assert(self.den == rational_den(self));
            assert(rhs.num == rational_num(rhs));
            assert(rhs.den == rational_den(rhs));
            assert(self.den > 0);
            assert(rhs.den > 0);
            lemma_i64_times_positive_fits(self.num, rhs.den);
            lemma_i64_times_positive_fits(rhs.num, self.den);
            lemma_i64_times_positive_fits(self.den, rhs.den);
        }
        let a = match i128::from(self.num).checked_mul(i128::from(rhs.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let b = match i128::from(rhs.num).checked_mul(i128::from(self.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(a as int == (self.num as int) * (rhs.den as int));
            assert(b as int == (rhs.num as int) * (self.den as int));
            assert(i128::MIN as int <= (a as int) + (b as int)
                && (a as int) + (b as int) <= i128::MAX as int) by (nonlinear_arith)
                requires
                    i64::MIN as int * i64::MAX as int <= a as int,
                    a as int <= i64::MAX as int * i64::MAX as int,
                    i64::MIN as int * i64::MAX as int <= b as int,
                    b as int <= i64::MAX as int * i64::MAX as int,
            ;
        }
        let num = match a.checked_add(b) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let den = match i128::from(self.den).checked_mul(i128::from(rhs.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(self.num == rational_num(self));
            assert(self.den == rational_den(self));
            assert(rhs.num == rational_num(rhs));
            assert(rhs.den == rational_den(rhs));
            assert(self.den > 0);
            assert(rhs.den > 0);
            assert(a as int == (rational_num(self) as int) * (rational_den(rhs) as int));
            assert(b as int == (rational_num(rhs) as int) * (rational_den(self) as int));
            assert(num as int == (rational_num(self) as int) * (rational_den(rhs) as int)
                + (rational_num(rhs) as int) * (rational_den(self) as int));
            assert(den as int == (rational_den(self) as int) * (rational_den(rhs) as int));
            assert(den as int > 0) by (nonlinear_arith)
                requires
                    den as int == (rational_den(self) as int) * (rational_den(rhs) as int),
                    rational_den(self) > 0,
                    rational_den(rhs) > 0,
            ;
            assert(den != 0);
        }
        let res = Self::from_i128(num, den);
        proof {
            match res {
                Ok(v) => {
                    if (rational_num(self) == 0 && rational_num(rhs) == 0) {
                        assert(rational_num(v) == 0);
                        assert(rational_den(v) == 1);
                    }
                    assert((rational_num(v) as int) * (den as int)
                        == (num as int) * (rational_den(v) as int));
                    assert((rational_num(v) as int)
                            * ((rational_den(self) as int) * (rational_den(rhs) as int))
                        == ((rational_num(self) as int) * (rational_den(rhs) as int)
                            + (rational_num(rhs) as int) * (rational_den(self) as int))
                            * (rational_den(v) as int)) by (nonlinear_arith)
                        requires
                            (rational_num(v) as int) * (den as int)
                                == (num as int) * (rational_den(v) as int),
                            den as int == (rational_den(self) as int) * (rational_den(rhs) as int),
                            num as int == (rational_num(self) as int) * (rational_den(rhs) as int)
                                + (rational_num(rhs) as int) * (rational_den(self) as int),
                    ;
                }
                Err(TimeError::Overflow) => {
                    if (rational_num(self) == 0 && rational_num(rhs) == 0) {
                        assert(false);
                    }
                }
                Err(_) => {
                    assert(false);
                }
            }
        }
        res
    }

    pub fn checked_sub(self, rhs: Self) -> (r: Result<Self, TimeError>)
        requires
            rational_wf(self),
            rational_wf(rhs),
        ensures
            (rational_num(self) == 0 && rational_num(rhs) == 0) ==> (match r {
                Ok(v) => rational_wf(v) && rational_num(v) == 0 && rational_den(v) == 1,
                Err(_) => false,
            }),
            match r {
                Ok(v) => rational_wf(v)
                    && (rational_num(v) as int)
                        * ((rational_den(self) as int) * (rational_den(rhs) as int))
                        == ((rational_num(self) as int) * (rational_den(rhs) as int)
                            - (rational_num(rhs) as int) * (rational_den(self) as int))
                            * (rational_den(v) as int),
                Err(TimeError::Overflow) => true,
                Err(_) => false,
            },
    {
        proof {
            assert(self.num == rational_num(self));
            assert(self.den == rational_den(self));
            assert(rhs.num == rational_num(rhs));
            assert(rhs.den == rational_den(rhs));
            assert(self.den > 0);
            assert(rhs.den > 0);
            lemma_i64_times_positive_fits(self.num, rhs.den);
            lemma_i64_times_positive_fits(rhs.num, self.den);
            lemma_i64_times_positive_fits(self.den, rhs.den);
        }
        let a = match i128::from(self.num).checked_mul(i128::from(rhs.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let b = match i128::from(rhs.num).checked_mul(i128::from(self.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(a as int == (self.num as int) * (rhs.den as int));
            assert(b as int == (rhs.num as int) * (self.den as int));
            assert(i128::MIN as int <= (a as int) - (b as int)
                && (a as int) - (b as int) <= i128::MAX as int) by (nonlinear_arith)
                requires
                    i64::MIN as int * i64::MAX as int <= a as int,
                    a as int <= i64::MAX as int * i64::MAX as int,
                    i64::MIN as int * i64::MAX as int <= b as int,
                    b as int <= i64::MAX as int * i64::MAX as int,
            ;
        }
        let num = match a.checked_sub(b) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let den = match i128::from(self.den).checked_mul(i128::from(rhs.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(self.num == rational_num(self));
            assert(self.den == rational_den(self));
            assert(rhs.num == rational_num(rhs));
            assert(rhs.den == rational_den(rhs));
            assert(self.den > 0);
            assert(rhs.den > 0);
            assert(a as int == (rational_num(self) as int) * (rational_den(rhs) as int));
            assert(b as int == (rational_num(rhs) as int) * (rational_den(self) as int));
            assert(num as int == (rational_num(self) as int) * (rational_den(rhs) as int)
                - (rational_num(rhs) as int) * (rational_den(self) as int));
            assert(den as int == (rational_den(self) as int) * (rational_den(rhs) as int));
            assert(den as int > 0) by (nonlinear_arith)
                requires
                    den as int == (rational_den(self) as int) * (rational_den(rhs) as int),
                    rational_den(self) > 0,
                    rational_den(rhs) > 0,
            ;
            assert(den != 0);
        }
        let res = Self::from_i128(num, den);
        proof {
            match res {
                Ok(v) => {
                    if (rational_num(self) == 0 && rational_num(rhs) == 0) {
                        assert(rational_num(v) == 0);
                        assert(rational_den(v) == 1);
                    }
                    assert((rational_num(v) as int) * (den as int)
                        == (num as int) * (rational_den(v) as int));
                    assert((rational_num(v) as int)
                            * ((rational_den(self) as int) * (rational_den(rhs) as int))
                        == ((rational_num(self) as int) * (rational_den(rhs) as int)
                            - (rational_num(rhs) as int) * (rational_den(self) as int))
                            * (rational_den(v) as int)) by (nonlinear_arith)
                        requires
                            (rational_num(v) as int) * (den as int)
                                == (num as int) * (rational_den(v) as int),
                            den as int == (rational_den(self) as int) * (rational_den(rhs) as int),
                            num as int == (rational_num(self) as int) * (rational_den(rhs) as int)
                                - (rational_num(rhs) as int) * (rational_den(self) as int),
                    ;
                }
                Err(TimeError::Overflow) => {
                    if (rational_num(self) == 0 && rational_num(rhs) == 0) {
                        assert(false);
                    }
                }
                Err(_) => {
                    assert(false);
                }
            }
        }
        res
    }

    pub fn checked_mul(self, rhs: Self) -> (r: Result<Self, TimeError>)
        requires
            rational_wf(self),
            rational_wf(rhs),
        ensures
            (rational_num(self) == 0 || rational_num(rhs) == 0) ==> (match r {
                Ok(v) => rational_wf(v) && rational_num(v) == 0 && rational_den(v) == 1,
                Err(_) => false,
            }),
            match r {
                Ok(v) => rational_wf(v)
                    && (rational_num(v) as int)
                        * ((rational_den(self) as int) * (rational_den(rhs) as int))
                        == ((rational_num(self) as int) * (rational_num(rhs) as int))
                            * (rational_den(v) as int),
                Err(TimeError::Overflow) => true,
                Err(_) => false,
            },
    {
        proof {
            assert(self.num == rational_num(self));
            assert(self.den == rational_den(self));
            assert(rhs.num == rational_num(rhs));
            assert(rhs.den == rational_den(rhs));
            assert(self.den > 0);
            assert(rhs.den > 0);
            lemma_i64_mul_fits_i128(self.num, rhs.num);
            lemma_i64_times_positive_fits(self.den, rhs.den);
        }
        let num = match i128::from(self.num).checked_mul(i128::from(rhs.num)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let den = match i128::from(self.den).checked_mul(i128::from(rhs.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(self.num == rational_num(self));
            assert(self.den == rational_den(self));
            assert(rhs.num == rational_num(rhs));
            assert(rhs.den == rational_den(rhs));
            assert(self.den > 0);
            assert(rhs.den > 0);
            assert(num as int == (rational_num(self) as int) * (rational_num(rhs) as int));
            assert(den as int == (rational_den(self) as int) * (rational_den(rhs) as int));
            assert(den as int > 0) by (nonlinear_arith)
                requires
                    den as int == (rational_den(self) as int) * (rational_den(rhs) as int),
                    rational_den(self) > 0,
                    rational_den(rhs) > 0,
            ;
            assert(den != 0);
        }
        let res = Self::from_i128(num, den);
        proof {
            match res {
                Ok(v) => {
                    if (rational_num(self) == 0 || rational_num(rhs) == 0) {
                        assert(num == 0) by (nonlinear_arith)
                            requires
                                num as int == (rational_num(self) as int) * (rational_num(rhs) as int),
                                rational_num(self) == 0 || rational_num(rhs) == 0,
                        ;
                        assert(rational_num(v) == 0);
                        assert(rational_den(v) == 1);
                    }
                    assert((rational_num(v) as int) * (den as int)
                        == (num as int) * (rational_den(v) as int));
                    assert((rational_num(v) as int)
                            * ((rational_den(self) as int) * (rational_den(rhs) as int))
                        == ((rational_num(self) as int) * (rational_num(rhs) as int))
                            * (rational_den(v) as int)) by (nonlinear_arith)
                        requires
                            (rational_num(v) as int) * (den as int)
                                == (num as int) * (rational_den(v) as int),
                            den as int == (rational_den(self) as int) * (rational_den(rhs) as int),
                            num as int == (rational_num(self) as int) * (rational_num(rhs) as int),
                    ;
                }
                Err(TimeError::Overflow) => {
                    if (rational_num(self) == 0 || rational_num(rhs) == 0) {
                        assert(num == 0) by (nonlinear_arith)
                            requires
                                num as int == (rational_num(self) as int) * (rational_num(rhs) as int),
                                rational_num(self) == 0 || rational_num(rhs) == 0,
                        ;
                        assert(false);
                    }
                }
                Err(_) => {
                    assert(false);
                }
            }
        }
        res
    }

    pub fn checked_div(self, rhs: Self) -> (r: Result<Self, TimeError>)
        requires
            rational_wf(self),
            rational_wf(rhs),
        ensures
            (rational_num(self) == 0 && rational_num(rhs) != 0) ==> (match r {
                Ok(v) => rational_wf(v) && rational_num(v) == 0 && rational_den(v) == 1,
                Err(_) => false,
            }),
            rational_num(rhs) == 0 ==> r matches Err(TimeError::ZeroDenominator),
            match r {
                Ok(v) => rational_wf(v)
                    && (rational_num(v) as int)
                        * ((rational_den(self) as int) * (rational_num(rhs) as int))
                        == ((rational_num(self) as int) * (rational_den(rhs) as int))
                            * (rational_den(v) as int),
                Err(TimeError::ZeroDenominator) => rational_num(rhs) == 0,
                Err(TimeError::Overflow) => true,
                Err(_) => false,
            },
    {
        proof {
            assert(self.num == rational_num(self));
            assert(self.den == rational_den(self));
            assert(rhs.num == rational_num(rhs));
            assert(rhs.den == rational_den(rhs));
            assert(self.den > 0);
            assert(rhs.den > 0);
            lemma_i64_times_positive_fits(self.num, rhs.den);
            lemma_i64_mul_fits_i128(self.den, rhs.num);
        }
        if rhs.num == 0 {
            return Err(TimeError::ZeroDenominator);
        }
        let num = match i128::from(self.num).checked_mul(i128::from(rhs.den)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        let den = match i128::from(self.den).checked_mul(i128::from(rhs.num)) {
            Some(v) => v,
            None => return Err(TimeError::Overflow),
        };
        proof {
            assert(self.num == rational_num(self));
            assert(self.den == rational_den(self));
            assert(rhs.num == rational_num(rhs));
            assert(rhs.den == rational_den(rhs));
            assert(self.den > 0);
            assert(rhs.den > 0);
            assert(rhs.num != 0);
            assert(num as int == (rational_num(self) as int) * (rational_den(rhs) as int));
            assert(den as int == (rational_den(self) as int) * (rational_num(rhs) as int));
            assert(den as int != 0) by (nonlinear_arith)
                requires
                    den as int == (rational_den(self) as int) * (rational_num(rhs) as int),
                    rational_den(self) > 0,
                    rational_num(rhs) != 0,
            ;
            assert(den != 0);
        }
        let res = Self::from_i128(num, den);
        proof {
            match res {
                Ok(v) => {
                    if (rational_num(self) == 0 && rational_num(rhs) != 0) {
                        assert(num == 0) by (nonlinear_arith)
                            requires
                                num as int == (rational_num(self) as int) * (rational_den(rhs) as int),
                                rational_num(self) == 0,
                        ;
                        assert(rational_num(v) == 0);
                        assert(rational_den(v) == 1);
                    }
                    assert((rational_num(v) as int) * (den as int)
                        == (num as int) * (rational_den(v) as int));
                    assert((rational_num(v) as int)
                            * ((rational_den(self) as int) * (rational_num(rhs) as int))
                        == ((rational_num(self) as int) * (rational_den(rhs) as int))
                            * (rational_den(v) as int)) by (nonlinear_arith)
                        requires
                            (rational_num(v) as int) * (den as int)
                                == (num as int) * (rational_den(v) as int),
                            den as int == (rational_den(self) as int) * (rational_num(rhs) as int),
                            num as int == (rational_num(self) as int) * (rational_den(rhs) as int),
                    ;
                }
                Err(TimeError::Overflow) => {
                    if (rational_num(self) == 0 && rational_num(rhs) != 0) {
                        assert(num == 0) by (nonlinear_arith)
                            requires
                                num as int == (rational_num(self) as int) * (rational_den(rhs) as int),
                                rational_num(self) == 0,
                        ;
                        assert(false);
                    }
                }
                Err(_) => {
                    assert(false);
                }
            }
        }
        res
    }

    pub fn to_f64(self) -> f64 {
        (self.num as f64) / (self.den as f64)
    }
}

fn gcd_u128(a: u128, b: u128) -> (r: u128)
    ensures
        r >= 1,
        r as nat == gcd_nat(a as nat, b as nat),
        divides_nat(r as nat, a as nat),
        divides_nat(r as nat, b as nat),
{
    let mut x = a;
    let mut y = b;
    while y != 0
        invariant
            gcd_nat(x as nat, y as nat) == gcd_nat(a as nat, b as nat),
        decreases y
    {
        let r = x % y;
        assert(r == x % y);
        assert(y > 0);
        assert(r < y);
        proof {
            vstd::arithmetic::div_mod::lemma_fundamental_div_mod(x as int, y as int);
        }
        assert((x as nat) == (x as nat) / (y as nat) * (y as nat) + (x as nat) % (y as nat));
        assert(r as nat == (x as nat) % (y as nat));
        assert(gcd_nat(x as nat, y as nat) == gcd_nat(y as nat, r as nat));
        x = y;
        y = r;
    }
    let res = x.max(1);
    proof {
        lemma_gcd_nat_divides(a as nat, b as nat);
        if x == 0 {
            assert(res == 1);
            assert(gcd_nat(x as nat, y as nat) == 1);
        } else {
            assert(res == x);
            assert(gcd_nat(x as nat, y as nat) == x as nat);
        }
        assert(res as nat == gcd_nat(a as nat, b as nat));
        assert(divides_nat(res as nat, a as nat));
        assert(divides_nat(res as nat, b as nat));
    }
    res
}

} // verus!

// TRUSTED: Rational is canonically reduced with positive denominator, and cross-multiplied i64 products fit i128, so this ordering is exact; tests cover ordered comparisons.
impl Ord for Rational {
    fn cmp(&self, other: &Self) -> Ordering {
        let lhs = i128::from(self.num) * i128::from(other.den);
        let rhs = i128::from(other.num) * i128::from(self.den);
        lhs.cmp(&rhs)
    }
}

// TRUSTED: PartialOrd delegates to the exact Ord implementation and never fails, so every rational is totally ordered; tests cover comparisons.
impl PartialOrd for Rational {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// TRUSTED: RawRational is a transparent serde wire mirror of Rational; this conversion copies the two canonical fields unchanged and serde tests exercise it.
impl From<Rational> for RawRational {
    fn from(value: Rational) -> Self {
        let Rational { num, den } = value;
        Self { num, den }
    }
}

impl Rational {
    pub const ZERO: Self = Self { num: 0, den: 1 };
    pub const ONE: Self = Self { num: 1, den: 1 };
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawRational {
    num: i64,
    den: i64,
}

impl Serialize for Rational {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let raw = RawRational { num: self.num, den: self.den };
        raw.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Rational {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawRational::deserialize(deserializer)?;
        Rational::new(raw.num, raw.den).map_err(serde::de::Error::custom)
    }
}

// TRUSTED: this serde adapter delegates to the verified Rational::new, which validates the denominator and normalizes; serde tests cover invalid and unreduced inputs.
impl TryFrom<RawRational> for Rational {
    type Error = TimeError;

    fn try_from(raw: RawRational) -> Result<Self, Self::Error> {
        let RawRational { num, den } = raw;
        Self::new(num, den)
    }
}

// TRUSTED: Display only formats the canonical numerator and denominator for humans; no verified code reads its output.
impl fmt::Display for Rational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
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

#[cfg(test)]
mod spots {
    use super::*;
    use vstd::pervasive::runtime_assert;

    verus! {

    /// pdd_spot: zero over any nonzero denominator canonicalizes to 0/1.
    #[test]
    fn spot_new_zero_canonicalizes() {
        match Rational::new(0, 7) {
            Ok(r) => {
                runtime_assert(r.num() == 0);
                runtime_assert(r.den() == 1);
                runtime_assert(r.is_zero());
            }
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_spot: adding two canonical zeros returns canonical zero.
    #[test]
    fn spot_add_zeros() {
        match (Rational::new(0, 5), Rational::new(0, 9)) {
            (Ok(a), Ok(b)) => match a.checked_add(b) {
                Ok(s) => {
                    runtime_assert(s.num() == 0);
                    runtime_assert(s.den() == 1);
                }
                Err(_) => runtime_assert(false),
            },
            _ => runtime_assert(false),
        }
    }

    /// pdd_spot: subtracting zero from a zero value stays canonical zero.
    #[test]
    fn spot_sub_zeros() {
        match (Rational::new(0, 3), Rational::new(0, 11)) {
            (Ok(a), Ok(b)) => match a.checked_sub(b) {
                Ok(s) => {
                    runtime_assert(s.num() == 0);
                    runtime_assert(s.den() == 1);
                }
                Err(_) => runtime_assert(false),
            },
            _ => runtime_assert(false),
        }
    }

    /// pdd_spot: multiplying canonical zero by a positive rational stays canonical zero.
    #[test]
    fn spot_mul_zero() {
        match (Rational::new(0, 3), Rational::new(2, 5)) {
            (Ok(z), Ok(x)) => match z.checked_mul(x) {
                Ok(p) => {
                    runtime_assert(p.num() == 0);
                    runtime_assert(p.den() == 1);
                }
                Err(_) => runtime_assert(false),
            },
            _ => runtime_assert(false),
        }
    }

    /// pdd_spot: division by zero reports ZeroDenominator.
    #[test]
    fn spot_div_by_zero_errors() {
        match Rational::new(1, 2) {
            Ok(a) => match Rational::new(0, 4) {
                Ok(z) => match a.checked_div(z) {
                    Err(TimeError::ZeroDenominator) => runtime_assert(true),
                    _ => runtime_assert(false),
                },
                Err(_) => runtime_assert(false),
            },
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_spot: constructing a rational with zero denominator reports ZeroDenominator.
    #[test]
    fn spot_zero_denominator_errors() {
        match Rational::new(1, 0) {
            Err(TimeError::ZeroDenominator) => runtime_assert(true),
            _ => runtime_assert(false),
        }
    }

    /// pdd_refute: zero canonicalization forces denominator 1, never the raw input denominator.
    #[cfg(pdd_refute = "rational_zero_keeps_raw_denominator")]
    #[test]
    fn refute_rational_zero_keeps_raw_denominator() {
        match Rational::new(0, 5) {
            Ok(r) => runtime_assert(r.den() == 5),
            Err(_) => runtime_assert(false),
        }
    }

    /// pdd_refute: division by zero returns ZeroDenominator, so it cannot return Ok.
    #[cfg(pdd_refute = "rational_div_zero_succeeds")]
    #[test]
    fn refute_rational_div_zero_succeeds() {
        match Rational::new(1, 2) {
            Ok(a) => match Rational::new(0, 1) {
                Ok(z) => match a.checked_div(z) {
                    Ok(_) => runtime_assert(true),
                    Err(_) => runtime_assert(false),
                },
                Err(_) => runtime_assert(false),
            },
            Err(_) => runtime_assert(false),
        }
    }

    } // verus!
}

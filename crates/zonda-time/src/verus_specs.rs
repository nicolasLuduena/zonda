//! The crate's one spec module, compiled only by the verifier: the specs of outside types and functions, and the spec
//! functions and lemmas several files share. Nothing here runs, and it defines no macro. Each spec here is an
//! assumption: give it a `// TRUSTED: <why>` comment directly above it. A plan reuses a spec declared here and never
//! declares one again.
use vstd::prelude::*;

use crate::error::TimeError;

verus! {

// TRUSTED: TimeError is the crate's own plain error enum; Verus reads its variants and payloads transparently, and its thiserror Display impls run only in the shipped build.
#[verifier::external_type_specification]
pub struct ExTimeError(TimeError);

// TRUSTED: core's i128::unsigned_abs returns the exact magnitude without overflow, matching the spec; vstd has no spec for it and std implements two's-complement magnitude directly.
pub assume_specification[i128::unsigned_abs](x: i128) -> (r: u128)
    ensures
        r as int == if x < 0 { -(x as int) } else { x as int },
;

// TRUSTED: core's i128::checked_neg returns None only for i128::MIN and otherwise the exact negation, matching the spec; vstd has no spec for it.
pub assume_specification[i128::checked_neg](x: i128) -> (r: Option<i128>)
    ensures
        match r {
            Some(v) => v as int == -(x as int),
            None => x == i128::MIN,
        },
;

} // verus!

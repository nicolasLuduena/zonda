use crate::ticks::Ticks;

// TRUSTED: thiserror derives Display/Error for these plain error variants outside verus!; the text is for humans, no verified code reads it, and tests match variants structurally.
/// Structured errors returned by exact rational/integer time operations in `zonda-time`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TimeError {
    #[error("rational denominator cannot be zero")]
    ZeroDenominator,

    #[error("frame rate must be strictly positive, got {num}/{den}")]
    NonPositiveFrameRate { num: u32, den: u32 },

    #[error("time base must be strictly positive, got {num}/{den}")]
    NonPositiveTimeBase { num: i64, den: i64 },

    #[error("time range start ({}) cannot exceed end ({})", start.as_i64(), end.as_i64())]
    InvalidRange { start: Ticks, end: Ticks },

    #[error("duration cannot be negative: {} ticks", duration.as_i64())]
    NegativeDuration { duration: Ticks },

    #[error("exact time arithmetic overflowed i64 bounds")]
    Overflow,

    #[error("frame rate {num}/{den} does not divide TICKS_PER_SECOND evenly")]
    NonExactTicksPerFrame { num: u32, den: u32 },
}

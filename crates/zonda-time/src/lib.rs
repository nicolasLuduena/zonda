#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

#[cfg(verus_only)]
mod verus_specs;

mod error;
mod rational;
mod ticks;

pub use error::TimeError;
pub use rational::Rational;
pub use ticks::{FrameRate, TICKS_PER_SECOND, TimeRange, Ticks};

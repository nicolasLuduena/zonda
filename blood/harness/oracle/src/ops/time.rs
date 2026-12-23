//! `zonda-time`.

use zonda_time::{TICKS_PER_SECOND, Ticks, TimeError};

use super::{Table, answer, bad, int, ok, text};
use crate::{Args, Fail};

pub const OPS: Table = &[
    ("time.ticks_per_second", |_| ok(TICKS_PER_SECOND)),
    ("time.new", |a| ok(Ticks::new(int(a, "a")?))),
    ("time.display", |a| ok(ticks(a, "a")?.to_string())),
    (
        "time.cmp",
        |a| ok(ticks(a, "a")?.cmp(&ticks(a, "b")?) as i8),
    ),
    ("time.from_seconds", |a| {
        answer(Ticks::from_seconds(int(a, "a")?))
    }),
    ("time.from_millis", |a| {
        answer(Ticks::from_millis(int(a, "a")?))
    }),
    ("time.checked_add", |a| {
        answer(ticks(a, "a")?.checked_add(ticks(a, "b")?))
    }),
    ("time.checked_sub", |a| {
        answer(ticks(a, "a")?.checked_sub(ticks(a, "b")?))
    }),
    ("time.checked_mul", |a| {
        answer(ticks(a, "a")?.checked_mul(int(a, "b")?))
    }),
    ("time.checked_div", |a| {
        answer(ticks(a, "a")?.checked_div(int(a, "b")?))
    }),
    ("time.from_time_base", |a| {
        answer(Ticks::from_time_base(
            int(a, "a")?,
            int(a, "num")?,
            int(a, "den")?,
        ))
    }),
    ("time.to_time_base", |a| {
        answer(ticks(a, "a")?.to_time_base(int(a, "num")?, int(a, "den")?))
    }),
    ("time.error", |a| {
        let (x, y) = (int(a, "x")?, int(a, "y")?);
        let (num, den) = (x as u32, y as u32);
        let (start, end) = (Ticks::new(x), Ticks::new(y));
        answer::<(), _>(Err(match text(a, "kind")? {
            "ZeroDenominator" => TimeError::ZeroDenominator,
            "NonPositiveFrameRate" => TimeError::NonPositiveFrameRate { num, den },
            "InvalidRange" => TimeError::InvalidRange { start, end },
            "NegativeDuration" => TimeError::NegativeDuration { duration: start },
            "Overflow" => TimeError::Overflow,
            "NonExactTicksPerFrame" => TimeError::NonExactTicksPerFrame { num, den },
            other => return bad(format!("unknown TimeError {other}")),
        }))
    }),
];

fn ticks(a: &Args, key: &str) -> Result<Ticks, Fail> {
    int(a, key).map(Ticks::new)
}

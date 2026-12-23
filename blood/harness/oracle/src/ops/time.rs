//! `zonda-time`.

use zonda_time::{FrameRate, Rational, TICKS_PER_SECOND, Ticks, TimeError};

use super::{Table, answer, bad, int, ok, text};
use crate::{Args, Fail};

/// A JSON form failure as the caller of the time types sees it: serde_json's own error, wrapped
/// so the harness ignores its wording and compares only its class.
#[derive(Debug)]
enum TimeJsonError {
    MalformedJson { source: serde_json::Error },
}

impl std::fmt::Display for TimeJsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TimeJsonError::MalformedJson { source } => write!(f, "malformed time JSON: {source}"),
        }
    }
}

impl std::error::Error for TimeJsonError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TimeJsonError::MalformedJson { source } => Some(source),
        }
    }
}

fn decode_json<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, TimeJsonError> {
    serde_json::from_str(text).map_err(|source| TimeJsonError::MalformedJson { source })
}

fn encode_json<T: serde::Serialize>(value: &T) -> Result<String, TimeJsonError> {
    serde_json::to_string(value).map_err(|source| TimeJsonError::MalformedJson { source })
}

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
    ("time.rational_new", |a| {
        answer(Rational::new(int(a, "num")?, int(a, "den")?))
    }),
    ("time.rational_num", |a| {
        answer(Rational::new(int(a, "num")?, int(a, "den")?).map(|r| r.num()))
    }),
    ("time.rational_den", |a| {
        answer(Rational::new(int(a, "num")?, int(a, "den")?).map(|r| r.den()))
    }),
    ("time.rational_is_positive", |a| {
        answer(Rational::new(int(a, "num")?, int(a, "den")?).map(|r| r.is_positive()))
    }),
    ("time.rational_json", |a| {
        answer(decode_json::<Rational>(text(a, "text")?).and_then(|r| encode_json(&r)))
    }),
    ("time.frame_rate_new", |a| {
        answer(FrameRate::new(u32_arg(a, "num")?, u32_arg(a, "den")?))
    }),
    ("time.frame_rate_validate", |a| {
        let frame = FrameRate { num: u32_arg(a, "num")?, den: u32_arg(a, "den")? };
        answer(frame.validate())
    }),
    ("time.ticks_per_frame", |a| {
        let frame = FrameRate { num: u32_arg(a, "num")?, den: u32_arg(a, "den")? };
        answer(frame.ticks_per_frame())
    }),
    ("time.frame_to_ticks", |a| {
        let frame = FrameRate { num: u32_arg(a, "num")?, den: u32_arg(a, "den")? };
        answer(frame.frame_to_ticks(int(a, "frame")?))
    }),
    ("time.ticks_to_frame_floor", |a| {
        let frame = FrameRate { num: u32_arg(a, "num")?, den: u32_arg(a, "den")? };
        answer(frame.ticks_to_frame_floor(Ticks::new(int(a, "ticks")?)))
    }),
    ("time.frame_rate_json", |a| {
        answer(decode_json::<FrameRate>(text(a, "text")?).and_then(|f| encode_json(&f)))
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

fn u32_arg(a: &Args, key: &str) -> Result<u32, Fail> {
    let n = int(a, key)?;
    u32::try_from(n).map_err(|_| Fail::BadRequest(format!("missing or wrong argument `{key}`")))
}

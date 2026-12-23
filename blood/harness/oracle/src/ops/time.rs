//! `zonda-time`.

use zonda_time::{FrameRate, Rational, TICKS_PER_SECOND, Ticks, TimeError, TimeRange};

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
    ("time.range_new", |a| {
        answer(TimeRange::new(
            Ticks::new(int(a, "start")?),
            Ticks::new(int(a, "end")?),
        ))
    }),
    ("time.range_from_start_duration", |a| {
        answer(TimeRange::from_start_duration(
            Ticks::new(int(a, "start")?),
            Ticks::new(int(a, "duration")?),
        ))
    }),
    ("time.range_contains", |a| {
        let (start, end, t) = (int(a, "start")?, int(a, "end")?, int(a, "t")?);
        answer(
            TimeRange::new(Ticks::new(start), Ticks::new(end))
                .map(|range| range.contains(Ticks::new(t))),
        )
    }),
    ("time.range_intersects", |a| {
        let (a_start, a_end, b_start, b_end) = (
            int(a, "a_start")?,
            int(a, "a_end")?,
            int(a, "b_start")?,
            int(a, "b_end")?,
        );
        answer(
            TimeRange::new(Ticks::new(a_start), Ticks::new(a_end)).and_then(|left| {
                TimeRange::new(Ticks::new(b_start), Ticks::new(b_end))
                    .map(|right| left.intersects(right))
            }),
        )
    }),
    ("time.range_json", |a| {
        answer(decode_json::<TimeRange>(text(a, "text")?).and_then(|r| encode_json(&r)))
    }),
    ("time.checked_mul_rational", |a| {
        let ticks = Ticks::new(int(a, "ticks")?);
        let (num, den) = (int(a, "num")?, int(a, "den")?);
        answer(Rational::new(num, den).and_then(|rate| ticks.checked_mul_rational(rate)))
    }),
    ("time.ticks_json", |a| {
        answer(decode_json::<Ticks>(text(a, "text")?).and_then(|t| encode_json(&t)))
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

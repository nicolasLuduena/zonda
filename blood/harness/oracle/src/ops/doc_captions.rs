//! Caption and transcript operations for `zonda-doc`.

use zonda_doc::{DEFAULT_MAX_JSON_BYTES, DEFAULT_MAX_JSON_DEPTH, ParseLimits, TranscriptDocument};

use crate::{Args, Fail};
use super::{Table, answer, bytes};

pub const OPS: Table = &[("doc.transcript", |a| {
    let limits = limits(a)?;
    answer(
        TranscriptDocument::from_json_bytes_with_limits(&bytes(a)?, limits)
            .and_then(|doc| doc.to_json_pretty()),
    )
})];

fn limits(a: &Args) -> Result<ParseLimits, Fail> {
    let max_bytes = opt_u64(a, "max_bytes")?.unwrap_or(DEFAULT_MAX_JSON_BYTES as u64);
    let max_depth = opt_u64(a, "max_depth")?.unwrap_or(DEFAULT_MAX_JSON_DEPTH as u64);
    let max_bytes = usize::try_from(max_bytes)
        .map_err(|_| Fail::BadRequest("max_bytes is too large".to_string()))?;
    let max_depth = usize::try_from(max_depth)
        .map_err(|_| Fail::BadRequest("max_depth is too large".to_string()))?;
    Ok(ParseLimits { max_bytes, max_depth })
}

fn opt_u64(a: &Args, key: &str) -> Result<Option<u64>, Fail> {
    match a.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| Fail::BadRequest(format!("missing or wrong argument `{key}`"))),
    }
}

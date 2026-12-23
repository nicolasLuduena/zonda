//! Whisper transcript parsing operations for `zonda-plugin`.

use zonda_plugin::{
    DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES, PluginError, parse_whisper_output_bytes,
};

use crate::{Args, Fail};
use super::{Table, answer, bytes};

pub const OPS: Table = &[("whisper.words", |a| {
    let input = bytes(a)?;
    let max_output_bytes = opt_usize(a, "max_output_bytes")?
        .unwrap_or(DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES);
    let fallback_language = opt_str(a, "fallback_language")?.unwrap_or("en");
    let transcript_id = opt_str(a, "transcript_id")?.unwrap_or("tr-1");
    let source_media_id = opt_nullable_str(a, "source_media_id")?;

    answer(
        parse_whisper_output_bytes(
            &input,
            max_output_bytes,
            fallback_language,
            transcript_id,
            source_media_id,
        )
        .and_then(|doc| doc.to_json_pretty().map_err(PluginError::Doc)),
    )
})];

fn opt_usize(a: &Args, key: &str) -> Result<Option<usize>, Fail> {
    match a.get(key) {
        None => Ok(None),
        Some(v) => {
            let n = v
                .as_u64()
                .ok_or_else(|| Fail::BadRequest(format!("missing or wrong argument `{key}`")))?;
            usize::try_from(n)
                .map(Some)
                .map_err(|_| Fail::BadRequest(format!("`{key}` is too large")))
        }
    }
}

fn opt_str<'a>(a: &'a Args, key: &str) -> Result<Option<&'a str>, Fail> {
    match a.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| Fail::BadRequest(format!("missing or wrong argument `{key}`"))),
    }
}

fn opt_nullable_str<'a>(a: &'a Args, key: &str) -> Result<Option<&'a str>, Fail> {
    match a.get(key) {
        None => Ok(None),
        Some(v) if v.is_null() => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| Fail::BadRequest(format!("missing or wrong argument `{key}`"))),
    }
}

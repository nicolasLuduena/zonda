//! The operations the oracle offers. Each crate of Zonda has a file of its own here, so that two
//! tickets can add operations without touching the same file: write a function, add a row to `OPS`
//! of that file. This one holds what they share.

mod acp;
mod bus_variables;
mod canvas;
mod caption_styles;
mod chats;
mod doc;
mod doc_captions;
mod doc_copy;
mod doc_eval_page;
mod doc_eval_timed;
mod doc_layers;
mod doc_media;
mod doc_variables;
mod engine;
mod i18n;
mod mask;
mod plugins;
mod presets;
mod proto;
mod proto_layout;
mod skills;
mod snapshots;
mod time;
mod tool;
mod transcript_cut;
mod whisper;

use std::error::Error;
use std::fmt::Debug;

use serde::Serialize;
use serde_json::{Value, json};

use crate::{Answer, Args, Fail, files, tamper};

type Op = fn(&Args) -> Answer;
type Table = &'static [(&'static str, Op)];

const TABLES: &[Table] = &[
    acp::OPS,
    bus_variables::OPS,
    canvas::OPS,
    caption_styles::OPS,
    chats::OPS,
    doc::OPS,
    doc_captions::OPS,
    doc_copy::OPS,
    doc_eval_page::OPS,
    doc_eval_timed::OPS,
    doc_layers::OPS,
    doc_media::OPS,
    doc_variables::OPS,
    engine::OPS,
    i18n::OPS,
    mask::OPS,
    plugins::OPS,
    presets::OPS,
    proto::OPS,
    proto_layout::OPS,
    skills::OPS,
    snapshots::OPS,
    time::OPS,
    tool::OPS,
    transcript_cut::OPS,
    whisper::OPS,
    FILES,
];

/// The driver's own helpers, answered only by this program. They look at files, whoever wrote them.
const FILES: Table = &[
    ("files.inspect", files::inspect),
    ("files.png_diff", files::png_diff),
    ("files.samples", tamper::samples),
    ("files.snapshots", files::snapshots),
    ("files.tamper", tamper::tamper),
];

pub fn find(name: &str) -> Option<Op> {
    let mut rows = TABLES.iter().copied().flatten();
    rows.find(|(known, _)| *known == name).map(|(_, op)| *op)
}

pub fn ok<T: Serialize>(value: T) -> Answer {
    serde_json::to_string(&value).map_err(|e| Fail::BadRequest(e.to_string()))
}

fn answer<T: Serialize, E: Error + Debug + 'static>(result: Result<T, E>) -> Answer {
    ok(domain(result)?)
}

/// `kind` is the path of variant names (`Doc.Time.Overflow`), read from the derived `Debug`.
/// `foreign` holds what comes from another library: its text, which the driver may ignore, and its
/// class, which it may not.
fn domain<T, E: Error + Debug + 'static>(result: Result<T, E>) -> Result<T, Fail> {
    result.map_err(|err| {
        let mut out = format!(
            "{{\"kind\":{},\"message\":{}",
            json!(variants(&err)),
            json!(err.to_string())
        );
        if let Some(source) = err.source()
            && let Some(class) = foreign_class(source)
        {
            let text = source.to_string();
            out += &format!(
                ",\"foreign\":{{\"class\":{},\"text\":{}}}",
                json!(class),
                json!(text)
            );
        }
        Fail::Domain(out + "}")
    })
}

/// `Doc(Time(Overflow))` becomes `Doc.Time.Overflow`; fields are left out.
fn variants(err: &impl Debug) -> String {
    let debug = format!("{err:?}");
    let path = debug
        .split(|c: char| !c.is_alphanumeric() && c != '(')
        .next()
        .unwrap_or("");
    path.trim_end_matches('(').replace('(', ".")
}

/// What a library's error is about, in words that another library can say too. `../README.md` lists
/// the classes. An error without a class may be one of Zonda's own, so its text is compared.
fn foreign_class(source: &(dyn Error + 'static)) -> Option<String> {
    let class = if let Some(e) = source.downcast_ref::<serde_json::Error>() {
        format!("json {:?}", e.classify())
    } else if let Some(e) = source.downcast_ref::<std::io::Error>() {
        format!("io {:?}", e.kind())
    } else if let Some(e) = source.downcast_ref::<std::str::Utf8Error>() {
        format!("utf8 at {}", e.valid_up_to())
    } else {
        match source.downcast_ref::<rusqlite::Error>()? {
            // SQLite's own extended result code, the same whoever calls SQLite.
            rusqlite::Error::SqliteFailure(code, _) => format!("sqlite {}", code.extended_code),
            other => format!("sqlite {}", variants(other)),
        }
    };
    Some(class)
}

fn missing(key: &str) -> Fail {
    Fail::BadRequest(format!("missing or wrong argument `{key}`"))
}

pub fn bad<T>(why: String) -> Result<T, Fail> {
    Err(Fail::BadRequest(why))
}

fn part<'a>(a: &'a Args, key: &str) -> Result<&'a Value, Fail> {
    a.get(key).ok_or_else(|| missing(key))
}

pub fn text<'a>(a: &'a Args, key: &str) -> Result<&'a str, Fail> {
    a.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| missing(key))
}

/// Untrusted input: `text`, or `hex` for bytes that JSON can't carry because they aren't UTF-8.
fn bytes(a: &Args) -> Result<Vec<u8>, Fail> {
    if !a.contains_key("hex") {
        return Ok(text(a, "text")?.as_bytes().to_vec());
    }
    let hex = text(a, "hex")?.as_bytes();
    if !hex.len().is_multiple_of(2) {
        return Err(missing("hex"));
    }
    hex.chunks(2)
        .map(|pair| {
            let digits = std::str::from_utf8(pair).map_err(|_| missing("hex"))?;
            u8::from_str_radix(digits, 16).map_err(|_| missing("hex"))
        })
        .collect()
}

fn int(a: &Args, key: &str) -> Result<i64, Fail> {
    a.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| missing(key))
}

//! The Rust side of the comparison harness (`blood/docs/adr/0004-comparison-harness.md`).
//!
//! Reads one request per line, `{"id":7,"op":"time.checked_add","args":{..}}`, and answers with one
//! line: `{"id":7,"ok":..}` or `{"id":7,"err":{"kind":..,"message":..}}`. A request it can't
//! understand gets `bad_request`, which the driver counts as a failure even when both sides agree.
//! It catches no panic: a panic ends the process and the driver reports the case that caused it.

mod files;
mod ops;
mod tamper;
mod viewport;
mod zonda_render;

#[allow(dead_code, unused_imports)]
pub mod canvas_transform {
    include!(concat!(env!("OUT_DIR"), "/canvas_transform_frozen.rs"));
}

use std::io::{self, BufRead, BufReader, Write};

use serde::Deserialize;
use serde_json::{Map, Value, json};

/// Why an operation has no `ok`.
pub enum Fail {
    /// The code under test returned an error: part of the behaviour being compared.
    Domain(String),
    /// The harness itself is wrong (missing argument, unreadable folder).
    BadRequest(String),
}

/// An operation answers with JSON text, so that key order and number spelling survive.
pub type Answer = Result<String, Fail>;
pub type Args = Map<String, Value>;

#[derive(Deserialize)]
struct Request {
    id: u64,
    op: String,
    #[serde(default)]
    args: Args,
}

fn main() -> io::Result<()> {
    let mut input = BufReader::with_capacity(1 << 16, io::stdin().lock());
    let mut out = io::BufWriter::with_capacity(1 << 16, io::stdout().lock());
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return out.flush();
        }
        let request: Request = serde_json::from_str(&line).map_err(io::Error::other)?;
        let id = request.id;
        match run(&request) {
            Ok(ok) => writeln!(out, "{{\"id\":{id},\"ok\":{ok}}}")?,
            Err(Fail::Domain(err)) => writeln!(out, "{{\"id\":{id},\"err\":{err}}}")?,
            Err(Fail::BadRequest(why)) => {
                writeln!(out, "{{\"id\":{id},\"bad_request\":{}}}", json!(why))?;
            }
        }
        // Answer a whole batch in one write, but never sit on an answer while waiting for input.
        if !input.buffer().contains(&b'\n') {
            out.flush()?;
        }
    }
}

fn run(request: &Request) -> Answer {
    match ops::find(&request.op) {
        Some(op) => op(&request.args),
        None => Err(Fail::BadRequest(format!("unknown op {}", request.op))),
    }
}

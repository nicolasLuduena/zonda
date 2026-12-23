//! Every operation the oracle offers. To add one: write a function, add a row to [`OPS`].

use std::error::Error;
use std::fmt::Debug;
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};
use zonda_doc::{Project, init_project_in_dir};
use zonda_engine::{CommandBus, ProjectEngine, SnapshotKind};
use zonda_proto::{DocumentDiff, Transaction};
use zonda_time::{TICKS_PER_SECOND, Ticks, TimeError};

use crate::{Answer, Args, Fail, files, tamper};

type Op = fn(&Args) -> Answer;

pub const OPS: &[(&str, Op)] = &[
    // zonda-time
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
    // zonda-proto: untrusted text in, canonical text or an error out
    ("proto.transaction", |a| {
        answer(Transaction::from_json_str(text(a, "text")?).and_then(|tx| tx.to_json_pretty()))
    }),
    ("proto.diff", |a| {
        answer(DocumentDiff::from_json_str(text(a, "text")?).and_then(|diff| diff.to_json_pretty()))
    }),
    // zonda-engine, in memory: a list of transactions, undos and redos on one project
    ("bus.run", bus_run),
    // zonda-engine, on a project folder
    ("engine.init", engine_init),
    ("engine.open", engine_open),
    ("engine.commit", |a| {
        let tx = domain(Transaction::from_json_str(&part(a, "tx")?.to_string()))?;
        diff(open(a)?.commit(tx, text(a, "at")?))
    }),
    ("engine.undo", |a| diff(open(a)?.undo())),
    ("engine.redo", |a| diff(open(a)?.redo())),
    ("engine.snapshot", |a| {
        let kind = match text(a, "kind")? {
            "named" => SnapshotKind::Named,
            "auto" => SnapshotKind::Auto,
            other => return bad(format!("unknown snapshot kind {other}")),
        };
        answer(open(a)?.create_snapshot(text(a, "label")?, kind, text(a, "at")?))
    }),
    ("engine.restore", |a| {
        diff(open(a)?.restore_snapshot(text(a, "id")?))
    }),
    // The driver's own helpers, answered only by this program. They look at files, whoever wrote them.
    ("files.inspect", files::inspect),
    ("files.png_diff", files::png_diff),
    ("files.tamper", tamper::tamper),
];

fn bus_run(a: &Args) -> Answer {
    let project = domain(Project::from_json_str(&part(a, "project")?.to_string()))?;
    let mut bus = domain(CommandBus::new(project))?;
    let mut steps = Vec::new();
    for step in part(a, "steps")?
        .as_array()
        .ok_or_else(|| missing("steps"))?
    {
        let result = match (step.get("commit"), step.as_str()) {
            (Some(tx), _) => domain(Transaction::from_json_str(&tx.to_string()))
                .and_then(|tx| diff(bus.commit(tx, step["at"].as_str().unwrap_or_default()))),
            (None, Some("undo")) => diff(bus.undo()),
            (None, Some("redo")) => diff(bus.redo()),
            _ => return bad(format!("unknown step {step}")),
        };
        steps.push(match result {
            Ok(ok) => format!("{{\"ok\":{ok}}}"),
            Err(Fail::Domain(err)) => format!("{{\"err\":{err}}}"),
            Err(fail) => return Err(fail),
        });
    }
    Ok(format!(
        "{{\"steps\":[{}],\"project\":{},\"revision\":{},\"undo\":{},\"redo\":{}}}",
        steps.join(","),
        answer(bus.project().to_json_pretty())?,
        bus.revision(),
        ok(bus.undo_stack())?,
        ok(bus.redo_stack())?,
    ))
}

fn engine_init(a: &Args) -> Answer {
    let (dir, title, at) = (text(a, "dir")?, text(a, "title")?, text(a, "at")?);
    let (_, project) = domain(init_project_in_dir(Path::new(dir), title, at))?;
    answer(project.to_json_pretty())
}

/// Everything the engine can tell about a folder, whichever program wrote it.
fn engine_open(a: &Args) -> Answer {
    let engine = open(a)?;
    let mut snapshots = Vec::new();
    for meta in domain(engine.list_snapshots())? {
        let loaded = domain(engine.load_snapshot(&meta.snapshot_id))?;
        snapshots.push(json!({
            "meta": loaded.metadata,
            "project": domain(loaded.project.to_json_pretty())?,
            "copy_docs": loaded.copy_docs,
            "transcripts": loaded.transcript_docs,
        }));
    }
    ok(json!({
        "project": domain(engine.project().to_json_pretty())?,
        "copy_docs": engine.copy_docs(),
        "transcripts": engine.transcript_docs(),
        "revision": engine.revision(),
        "undo": engine.undo_len(),
        "redo": engine.redo_len(),
        "snapshots": snapshots,
    }))
}

fn open(a: &Args) -> Result<ProjectEngine, Fail> {
    domain(ProjectEngine::open(Path::new(text(a, "dir")?)))
}

/// Diffs are compared as the exact text `zonda --json` prints.
fn diff<E: Error + Debug + 'static>(result: Result<DocumentDiff, E>) -> Answer {
    answer(domain(result)?.to_json_pretty())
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
        let debug = format!("{err:?}");
        let variants = debug
            .split(|c: char| !c.is_alphanumeric() && c != '(')
            .next()
            .unwrap_or("");
        let kind = variants.trim_end_matches('(').replace('(', ".");
        let mut out = format!(
            "{{\"kind\":{},\"message\":{}",
            json!(kind),
            json!(err.to_string())
        );
        if let Some(source) = err.source() {
            let (class, text) = (foreign_class(source), source.to_string());
            out += &format!(
                ",\"foreign\":{{\"class\":{},\"text\":{}}}",
                json!(class),
                json!(text)
            );
        }
        Fail::Domain(out + "}")
    })
}

fn foreign_class(source: &(dyn Error + 'static)) -> String {
    if let Some(e) = source.downcast_ref::<serde_json::Error>() {
        format!("json {:?}", e.classify())
    } else if let Some(e) = source.downcast_ref::<std::io::Error>() {
        format!("io {:?}", e.kind())
    } else if source.is::<std::str::Utf8Error>() {
        "utf8".to_string()
    } else if source.is::<rusqlite::Error>() {
        "sqlite".to_string()
    } else {
        "unknown".to_string()
    }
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

fn int(a: &Args, key: &str) -> Result<i64, Fail> {
    a.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| missing(key))
}

fn ticks(a: &Args, key: &str) -> Result<Ticks, Fail> {
    int(a, key).map(Ticks::new)
}

//! `zonda-engine`.

use std::error::Error;
use std::fmt::Debug;
use std::path::Path;

use serde_json::{Value, json};
use zonda_doc::{INTERNALS_DIR_NAME, Project, init_project_in_dir, save_project_dir};
use zonda_engine::{
    CommandBus, EngineError, HistoryEntry, ProjectEngine, SnapshotKind, UNDO_HISTORY_FILE_NAME,
};
use zonda_proto::{DocumentDiff, Transaction};

use super::{Table, answer, bad, domain, missing, ok, part, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    // In memory: a list of transactions, undos and redos on one project
    ("bus.run", bus_run),
    // In memory: timed project + split_clip transactions, undos and redos
    ("bus.timeline", bus_timeline),
    // In memory: static layers and shape layers transactions, undos and redos
    ("bus.layers", bus_timeline),
    // In memory: E1 compositions, pages, deliverables, title, and project ext transactions
    ("bus.pages", bus_timeline),
    // In memory: Phase 2 E4 sound tracks, timed shapes & SmartMedia transactions, undos and redos
    ("bus.sound_media", bus_timeline),
    // On a project folder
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
    // Phase 1 disk-backed project store (without snapshots)
    ("store.seed", store_seed),
    ("store.state", store_state),
    ("store.commit", store_commit),
    ("store.undo", |a| diff(open(a)?.undo())),
    ("store.redo", |a| diff(open(a)?.redo())),
];

/// Answers `{"steps":[{"ok":..} or {"err":..}, ..], ..}`. The driver knows this form and counts the
/// error kinds of the steps, so another operation with steps should answer the same way.
fn bus_run(a: &Args) -> Answer {
    let project = domain(Project::from_json_str(&part(a, "project")?.to_string()))?;
    let mut bus = domain(CommandBus::new(project))?;
    let mut steps = Vec::new();
    for step in part(a, "steps")?
        .as_array()
        .ok_or_else(|| missing("steps"))?
    {
        let result = match (step.get("commit"), step.as_str()) {
            (Some(tx), _) => {
                let at = step["at"].as_str().ok_or_else(|| missing("at"))?;
                domain(Transaction::from_json_str(&tx.to_string()))
                    .and_then(|tx| diff(bus.commit(tx, at)))
            }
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
        "{{\"steps\":[{}],\"project\":{},\"copy_docs\":{},\"transcripts\":{},\"revision\":{},\"undo\":{},\"redo\":{}}}",
        steps.join(","),
        answer(bus.project().to_json_pretty())?,
        ok(bus.copy_docs())?,
        ok(bus.transcript_docs())?,
        bus.revision(),
        ok(bus.undo_stack())?,
        ok(bus.redo_stack())?,
    ))
}

/// Timed project + optional starting revision/history + list of commit/undo/redo steps ->
/// per-step diff or error, revisions, and final project and undo/redo stacks as pretty JSON text.
fn bus_timeline(a: &Args) -> Answer {
    let project_str = text(a, "project")?;
    let project = domain(Project::from_json_str(project_str).map_err(EngineError::Doc))?;
    let revision = match a.get("revision") {
        Some(value) => value.as_u64().ok_or_else(|| missing("revision"))?,
        None => 0,
    };
    let undo_stack = history_arg(a, "undo")?;
    let redo_stack = history_arg(a, "redo")?;
    let mut bus = domain(CommandBus::from_parts(
        project,
        revision,
        undo_stack,
        redo_stack,
    ))?;
    let mut steps = Vec::new();
    let mut revisions = Vec::new();
    for step in part(a, "steps")?
        .as_array()
        .ok_or_else(|| missing("steps"))?
    {
        let result = if let Some(s) = step.as_str() {
            match s {
                "undo" => diff(bus.undo()),
                "redo" => diff(bus.redo()),
                other => return bad(format!("unknown step {other}")),
            }
        } else if let Some(obj) = step.as_object() {
            let at = obj
                .get("at")
                .and_then(Value::as_str)
                .ok_or_else(|| missing("at"))?;
            let tx_bytes = if let Some(hex_val) = obj.get("commit_hex") {
                let hex_str = hex_val.as_str().ok_or_else(|| missing("commit_hex"))?;
                decode_hex(hex_str)?
            } else if let Some(commit_val) = obj.get("commit") {
                if let Some(s) = commit_val.as_str() {
                    s.as_bytes().to_vec()
                } else {
                    commit_val.to_string().into_bytes()
                }
            } else {
                return Err(missing("commit"));
            };
            let committed = Transaction::from_json_bytes(&tx_bytes)
                .map_err(EngineError::Proto)
                .and_then(|tx| bus.commit(tx, at));
            diff(committed)
        } else {
            return bad(format!("unknown step {step}"));
        };
        steps.push(match result {
            Ok(ok) => format!("{{\"ok\":{ok}}}"),
            Err(Fail::Domain(err)) => format!("{{\"err\":{err}}}"),
            Err(fail) => return Err(fail),
        });
        revisions.push(bus.revision());
    }
    let mut undo_text = serde_json::to_string_pretty(bus.undo_stack())
        .map_err(|e| Fail::BadRequest(e.to_string()))?;
    undo_text.push('\n');
    let mut redo_text = serde_json::to_string_pretty(bus.redo_stack())
        .map_err(|e| Fail::BadRequest(e.to_string()))?;
    redo_text.push('\n');
    Ok(format!(
        "{{\"steps\":[{}],\"revisions\":{},\"project\":{},\"revision\":{},\"undo\":{},\"redo\":{}}}",
        steps.join(","),
        ok(revisions)?,
        answer(bus.project().to_json_pretty())?,
        bus.revision(),
        ok(undo_text)?,
        ok(redo_text)?,
    ))
}

fn history_arg(a: &Args, key: &str) -> Result<Vec<HistoryEntry>, Fail> {
    let Some(raw) = a.get(key) else {
        return Ok(Vec::new());
    };
    let items = raw.as_array().ok_or_else(|| missing(key))?;
    items
        .iter()
        .map(|item| {
            let entry = item.as_str().ok_or_else(|| missing(key))?;
            serde_json::from_str::<HistoryEntry>(entry)
                .map_err(|e| Fail::BadRequest(format!("{key}: {e}")))
        })
        .collect()
}

fn decode_hex(hex: &str) -> Result<Vec<u8>, Fail> {
    let raw = hex.as_bytes();
    if !raw.len().is_multiple_of(2) {
        return Err(missing("commit_hex"));
    }
    raw.chunks(2)
        .map(|pair| {
            let digits = std::str::from_utf8(pair).map_err(|_| missing("commit_hex"))?;
            u8::from_str_radix(digits, 16).map_err(|_| missing("commit_hex"))
        })
        .collect()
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

fn json_text_arg(a: &Args, key: &str) -> Result<String, Fail> {
    let val = part(a, key)?;
    Ok(match val.as_str() {
        Some(s) => s.to_string(),
        None => val.to_string(),
    })
}

fn store_seed(a: &Args) -> Answer {
    let dir = Path::new(text(a, "dir")?);
    let project_str = json_text_arg(a, "project")?;
    let project = domain(Project::from_json_str(&project_str).map_err(EngineError::Doc))?;
    std::fs::create_dir_all(dir).map_err(|e| Fail::BadRequest(e.to_string()))?;
    domain(save_project_dir(dir, &project).map_err(EngineError::Doc))?;
    answer(project.to_json_pretty().map_err(EngineError::Doc))
}

fn store_state(a: &Args) -> Answer {
    let engine = open(a)?;
    let history_path = engine
        .project_dir()
        .join(INTERNALS_DIR_NAME)
        .join(UNDO_HISTORY_FILE_NAME);
    let history = if history_path.exists() {
        Some(std::fs::read_to_string(&history_path).map_err(|e| Fail::BadRequest(e.to_string()))?)
    } else {
        None
    };
    Ok(format!(
        "{{\"project\":{},\"revision\":{},\"can_undo\":{},\"can_redo\":{},\"undo_len\":{},\"redo_len\":{},\"history\":{}}}",
        answer(engine.project().to_json_pretty().map_err(EngineError::Doc))?,
        engine.revision(),
        engine.can_undo(),
        engine.can_redo(),
        engine.undo_len(),
        engine.redo_len(),
        ok(history)?,
    ))
}

fn store_commit(a: &Args) -> Answer {
    let tx_str = json_text_arg(a, "tx")?;
    let tx = domain(Transaction::from_json_str(&tx_str).map_err(EngineError::Proto))?;
    diff(open(a)?.commit(tx, text(a, "at")?))
}

/// Diffs are compared as the exact text `zonda --json` prints.
fn diff<E: Error + Debug + 'static>(result: Result<DocumentDiff, E>) -> Answer {
    answer(domain(result)?.to_json_pretty())
}

//! `zonda-engine`.

use std::error::Error;
use std::fmt::Debug;
use std::path::Path;

use serde_json::json;
use zonda_doc::{Project, init_project_in_dir};
use zonda_engine::{CommandBus, ProjectEngine, SnapshotKind};
use zonda_proto::{DocumentDiff, Transaction};

use super::{Table, answer, bad, domain, missing, ok, part, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    // In memory: a list of transactions, undos and redos on one project
    ("bus.run", bus_run),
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

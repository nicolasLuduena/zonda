//! `zonda-engine`: Variables, Layer bindings and Copy Docs, in memory and in a project folder.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use zonda_doc::{
    CopyDoc, Project, TranscriptDocument, Variable, VariableId, VariableValue, save_project_dir,
    sha256_bytes,
};
use zonda_engine::{CommandBus, EngineError, HistoryEntry, ProjectEngine};
use zonda_proto::{DocumentDiff, Transaction};

use super::{Table, domain, missing, ok, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("bus.variables_copy", bus_variables_copy),
    ("store.variables_copy", store_variables_copy),
];

/// Longer texts are answered as their hash, so that a case at a size limit stays small.
const LONGEST_TEXT: usize = 32 * 1024;

pub(super) fn brief(text: &str) -> String {
    if text.len() <= LONGEST_TEXT {
        json!(text).to_string()
    } else {
        json!(format!("sha256 {}", sha256_bytes(text.as_bytes()))).to_string()
    }
}

/// A project, its Copy Docs, a history and a list of commits, undos and redos -> every diff or
/// error, a hash of the whole state after each step, and the final state as text.
fn bus_variables_copy(a: &Args) -> Answer {
    let mut project = domain(Project::from_json_str(text(a, "project")?).map_err(EngineError::Doc))?;
    let mut docs = text_map(a, "copy_docs")?;
    fill(a, &mut project, &mut docs)?;
    let revision = a
        .get("revision")
        .map_or(Some(0), Value::as_u64)
        .ok_or_else(|| missing("revision"))?;
    let mut bus = domain(CommandBus::from_parts_with_copy_docs(
        project,
        docs,
        revision,
        history(a, "undo")?,
        history(a, "redo")?,
    ))?;
    let mut steps = Vec::new();
    let mut states = Vec::new();
    for step in list(a, "steps")? {
        let result = match step.as_str() {
            Some("undo") => bus.undo(),
            Some("redo") => bus.redo(),
            Some(other) => return super::bad(format!("unknown step {other}")),
            None => parse_tx(step)?.and_then(|(tx, at)| bus.commit(tx, at)),
        };
        steps.push(step_json(result)?);
        let whole = format!(
            "{}{}",
            domain(bus.project().to_json_pretty())?,
            ok(bus.copy_docs())?
        );
        states.push(format!(
            "{} {}",
            bus.revision(),
            sha256_bytes(whole.as_bytes())
        ));
    }
    let stack = |entries: &[HistoryEntry]| -> Answer {
        let text =
            serde_json::to_string_pretty(entries).map_err(|e| Fail::BadRequest(e.to_string()))?;
        Ok(brief(&(text + "\n")))
    };
    Ok(format!(
        "{{\"steps\":[{}],\"states\":{},\"project\":{},\"copy_docs\":{},\"undo\":{},\"redo\":{}}}",
        steps.join(","),
        ok(states)?,
        brief(&domain(bus.project().to_json_pretty())?),
        brief(&ok(bus.copy_docs())?),
        stack(bus.undo_stack())?,
        stack(bus.redo_stack())?,
    ))
}

/// Adds as many Variables and loose and attached Copy Docs as `fill` says: the limits are too high to
/// send that many.
fn fill(
    a: &Args,
    project: &mut Project,
    docs: &mut BTreeMap<String, String>,
) -> Result<(), Fail> {
    let count = |key: &str| a.get("fill").and_then(|f| f[key].as_u64()).unwrap_or(0);
    for i in 0..count("vars") {
        let id = domain(VariableId::new(format!("fill.{i}")).map_err(EngineError::Doc))?;
        let variable = Variable {
            id: id.clone(),
            name: None,
            value: VariableValue::Scalar(0.5),
            ext: BTreeMap::new(),
        };
        project.variables.insert(id, variable);
    }
    for i in 0..count("docs") {
        docs.insert(format!("docs/fill/{i}.md"), String::new());
    }
    for i in 0..count("attached") {
        let path = format!("docs/attached/{i}.md");
        docs.insert(path.clone(), String::new());
        if let Some(deliverable) = project.deliverables.get_mut("d1") {
            deliverable.copy_docs.push(CopyDoc {
                id: format!("fill-{i}"),
                title: "Fill".to_string(),
                path,
                language: None,
            });
        }
    }
    Ok(())
}

pub(super) fn list<'a>(a: &'a Args, key: &str) -> Result<&'a [Value], Fail> {
    match a.get(key) {
        None => Ok(&[]),
        Some(value) => Ok(value.as_array().ok_or_else(|| missing(key))?),
    }
}

fn text_map(a: &Args, key: &str) -> Result<BTreeMap<String, String>, Fail> {
    match a.get(key) {
        None => Ok(BTreeMap::new()),
        Some(value) => serde_json::from_value(value.clone()).map_err(|_| missing(key)),
    }
}

pub(super) fn history(a: &Args, key: &str) -> Result<Vec<HistoryEntry>, Fail> {
    list(a, key)?
        .iter()
        .map(|item| {
            serde_json::from_str(item.as_str().ok_or_else(|| missing(key))?)
                .map_err(|e| Fail::BadRequest(format!("{key}: {e}")))
        })
        .collect()
}

/// The Transaction of a `{"commit":..,"at":..}` step. `big` is how many letters stand for `@BIG@`.
pub(super) fn parse_tx(step: &Value) -> Result<Result<(Transaction, &str), EngineError>, Fail> {
    let commit = step["commit"].as_str().ok_or_else(|| missing("commit"))?;
    let at = step["at"].as_str().ok_or_else(|| missing("at"))?;
    let big = usize::try_from(step["big"].as_u64().unwrap_or(0)).map_err(|_| missing("big"))?;
    let commit = commit.replace("@BIG@", &"x".repeat(big));
    Ok(Transaction::from_json_str(&commit)
        .map(|tx| (tx, at))
        .map_err(EngineError::Proto))
}

pub(super) fn step_json(result: Result<DocumentDiff, EngineError>) -> Answer {
    let rendered = result.and_then(|diff| diff.to_json_pretty().map_err(EngineError::Proto));
    match domain(rendered) {
        Ok(text) => Ok(format!("{{\"ok\":{}}}", brief(&text))),
        Err(Fail::Domain(err)) => Ok(format!("{{\"err\":{err}}}")),
        Err(fail) => Err(fail),
    }
}

static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

/// A folder of its own, with what it locked, so that it can be deleted again.
struct Root {
    path: PathBuf,
    locked: Vec<PathBuf>,
}

impl Drop for Root {
    fn drop(&mut self) {
        for path in &self.locked {
            let _ = is_folder(path) && chmod(path, 0o755).is_ok();
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn chmod(path: &Path, mode: u32) -> std::io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// Not a link to one, so that a planted link is never followed.
fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn io<T>(result: std::io::Result<T>) -> Result<T, Fail> {
    result.map_err(|e| Fail::BadRequest(e.to_string()))
}

/// The same on a project folder, with other programs' edits, planted links and folders that refuse
/// writes in between. Every step also answers with a list of all files and their hashes.
pub(super) fn store_variables_copy(a: &Args) -> Answer {
    let project = domain(Project::from_json_str(text(a, "project")?).map_err(EngineError::Doc))?;
    let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("zonda-e6-rust-{}-{id}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    io(fs::create_dir_all(base.join("proj/docs")))?;
    io(fs::create_dir_all(base.join("outside")))?;
    let mut root = Root {
        path: io(fs::canonicalize(&base))?,
        locked: Vec::new(),
    };
    let dir = root.path.join("proj");
    domain(save_project_dir(&dir, &project))?;
    for (path, content) in text_map(a, "copy_docs")? {
        put(&dir.join(path), &content)?;
    }
    let mut engine = None;
    let mut steps = Vec::new();
    let mut files = Vec::new();
    let mut states = Vec::new();
    for step in list(a, "steps")? {
        let answer = store_step(step, &dir, &mut root, &mut engine)?;
        steps.push(normal(&root.path, &answer));
        let mut found = Vec::new();
        tree(&root.path, "", &mut found)?;
        files.push(found);
        // The state in memory is an answer too: a failed step must not have moved it.
        states.push(match &engine {
            Some(engine) => state(engine)?,
            None => "null".to_string(),
        });
    }
    drop(root);
    Ok(format!(
        "{{\"steps\":[{}],\"states\":[{}],\"files\":{}}}",
        steps.join(","),
        states.join(","),
        ok(files)?
    ))
}

fn store_step(
    step: &Value,
    dir: &Path,
    root: &mut Root,
    engine: &mut Option<ProjectEngine>,
) -> Answer {
    if let Some((action, path)) = step["do"].as_str().zip(step["path"].as_str()) {
        let target = dir.join(path);
        let done = match action {
            "put" => {
                !target.is_symlink() && put(&target, step["text"].as_str().unwrap_or("")).is_ok()
            }
            "remove" => fs::remove_file(&target).is_ok(),
            "folder" => fs::create_dir(&target).is_ok(),
            "link" => symlink(root.path.join(text_of(step, "to")?), &target).is_ok(),
            "lock" => {
                root.locked.push(target.clone());
                is_folder(&target) && chmod(&target, 0o555).is_ok()
            }
            "unlock" => is_folder(&target) && chmod(&target, 0o755).is_ok(),
            other => return super::bad(format!("unknown step {other}")),
        };
        return Ok(format!("{{\"ok\":{done}}}"));
    }
    if engine.is_none() || step.as_str() == Some("reopen") {
        *engine = None;
        match domain(ProjectEngine::open(dir)) {
            Ok(opened) => *engine = Some(opened),
            Err(Fail::Domain(err)) => return Ok(format!("{{\"err\":{err}}}")),
            Err(fail) => return Err(fail),
        }
    }
    let Some(engine) = engine else {
        return super::bad("no engine".to_string());
    };
    let result = match step.as_str() {
        Some("undo") => engine.undo(),
        Some("redo") => engine.redo(),
        Some("reopen") => return Ok("{\"ok\":true}".to_string()),
        Some(other) => return super::bad(format!("unknown step {other}")),
        None => parse_tx(step)?.and_then(|(tx, at)| engine.commit(tx, at)),
    };
    step_json(result)
}

fn text_of<'a>(step: &'a Value, key: &str) -> Result<&'a str, Fail> {
    step[key].as_str().ok_or_else(|| missing(key))
}

fn state(engine: &ProjectEngine) -> Answer {
    let whole = format!(
        "{}{}{}",
        domain(engine.project().to_json_pretty())?,
        ok(engine.copy_docs())?,
        transcripts_text(engine.transcript_docs())?
    );
    Ok(json!(format!(
        "{} {} {} {}",
        engine.revision(),
        engine.undo_len(),
        engine.redo_len(),
        sha256_bytes(whole.as_bytes())
    ))
    .to_string())
}

/// Every loaded transcript, by id.
pub(super) fn transcripts_text(docs: &BTreeMap<String, TranscriptDocument>) -> Answer {
    let mut out = String::new();
    for (id, doc) in docs {
        out += id;
        out += &domain(doc.to_json_pretty())?;
    }
    Ok(out)
}

fn put(path: &Path, content: &str) -> Result<(), Fail> {
    if let Some(parent) = path.parent() {
        io(fs::create_dir_all(parent))?;
    }
    io(fs::write(path, content))
}

/// Every file and folder below `dir`, by name; links are named and not followed.
fn tree(dir: &Path, rel: &str, into: &mut Vec<String>) -> Result<(), Fail> {
    let mut names = Vec::new();
    for entry in io(fs::read_dir(dir.join(rel)))? {
        names.push(io(entry)?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    for name in names {
        let child = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let kind = io(fs::symlink_metadata(dir.join(&child)))?.file_type();
        if kind.is_dir() {
            into.push(format!("{child}/"));
            tree(dir, &child, into)?;
        } else if kind.is_file() {
            let bytes = io(fs::read(dir.join(&child)))?;
            into.push(without_temp_number(&format!(
                "{child} {}",
                sha256_bytes(&bytes)
            )));
        } else {
            into.push(format!("{child} link"));
        }
    }
    Ok(())
}

/// The sides work in folders of their own, and name their temporary files after their own process.
fn normal(root: &Path, answer: &str) -> String {
    without_temp_number(&answer.replace(&*root.to_string_lossy(), "<root>"))
}

/// `.a.md.tmp.<pid>.<n>` becomes `.a.md.tmp.N`.
fn without_temp_number(text: &str) -> String {
    let mut parts = text.split(".tmp.");
    let mut out = parts.next().unwrap_or("").to_string();
    for part in parts {
        out += ".tmp.N";
        out += part.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    }
    out
}

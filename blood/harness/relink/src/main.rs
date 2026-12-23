//! Relinks and consolidates with the frozen crates, in the way of `zondad`'s two request handlers.
//!
//!     zonda-relink-oracle relink-file PROJECT TIME strict|any MEDIA_ID CANDIDATE
//!     zonda-relink-oracle relink-dir PROJECT TIME strict|any MEDIA_ID|- SEARCH_DIR
//!     zonda-relink-oracle consolidate PROJECT TIME [MEDIA_ID...]
//!
//! These print the result as a line of JSON and then the diff, or `ERR KIND MESSAGE`, as
//! `apps/media_import/main.blood` does. The driver has two more commands for itself:
//!
//!     zonda-relink-oracle describe FILE...   an imported record of each file, a line of JSON each
//!     zonda-relink-oracle new PROJECT        a new empty project
//!     zonda-relink-oracle open PROJECT       opens the project as the daemon does, prints what is missing

use std::fmt::Debug;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use zonda_doc::{Project, SmartMedia, inspect_missing_media, save_project_dir};
use zonda_engine::ProjectEngine;
use zonda_media::{
    ImportOptions, MediaError, RelinkOptions, RelinkOutcome, consolidate_project_media,
    relink_missing_media_from_dir, relink_smart_media, smart_media_import,
};
use zonda_proto::{Command, Transaction};

/// The path of variant names, and the message.
struct Failure(String, String);

/// `Doc(PathTraversal { .. })` becomes `Doc.PathTraversal`.
fn kind(err: &impl Debug) -> String {
    let text = format!("{err:?}");
    let word = |s: &str| -> String { s.chars().take_while(|c| c.is_alphanumeric()).collect() };
    let first = word(&text);
    let rest = &text[first.len()..];
    match rest.strip_prefix('(').map(word) {
        Some(second) if first == "Doc" || first == "Proto" => format!("{first}.{second}"),
        _ => first,
    }
}

fn media_failure(err: MediaError) -> Failure {
    Failure(kind(&err), err.to_string())
}

fn engine_failure(err: zonda_engine::EngineError) -> Failure {
    Failure(format!("Engine.{}", kind(&err)), err.to_string())
}

fn other(err: impl std::fmt::Display) -> Failure {
    Failure("Oracle".into(), err.to_string())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(Failure(kind, message)) => {
            println!("ERR {kind} {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<String, Failure> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["consolidate", dir, time, ..] => consolidate(Path::new(dir), time, &args[3..]),
        ["relink-file", dir, time, mode, id, candidate] => {
            let store = ProjectEngine::open(Path::new(dir)).map_err(engine_failure)?;
            let existing = store.project().media.get(*id).cloned().ok_or_else(|| {
                media_failure(MediaError::MediaNotFound {
                    media_id: (*id).into(),
                })
            })?;
            let outcome = relink_smart_media(
                Path::new(dir),
                &existing,
                Path::new(candidate),
                options(mode),
            )
            .map_err(media_failure)?;
            commit_relink(store, Path::new(dir), &[outcome], time)
        }
        ["relink-dir", dir, time, mode, id, search] => {
            let store = ProjectEngine::open(Path::new(dir)).map_err(engine_failure)?;
            let filter = (*id != "-").then_some(*id);
            let outcomes = relink_missing_media_from_dir(
                Path::new(dir),
                store.project(),
                Path::new(search),
                filter,
                options(mode),
            )
            .map_err(media_failure)?;
            commit_relink(store, Path::new(dir), &outcomes, time)
        }
        ["describe", files @ ..] => describe(files),
        ["new", dir] => {
            fs::create_dir_all(dir).map_err(other)?;
            let project = Project::new("relink", "2026-12-23T10:00:00Z").map_err(other)?;
            save_project_dir(Path::new(dir), &project).map_err(other)?;
            Ok(String::new())
        }
        ["open", dir] => {
            let store = ProjectEngine::open(Path::new(dir)).map_err(engine_failure)?;
            let missing = inspect_missing_media(Path::new(dir), store.project()).map_err(other)?;
            serde_json::to_string(&missing).map_err(other)
        }
        _ => Err(other("unknown command")),
    }
}

fn options(mode: &str) -> RelinkOptions {
    RelinkOptions {
        require_checksum_match: mode == "strict",
    }
}

fn update_commands<'a>(media: impl Iterator<Item = &'a SmartMedia>) -> Vec<Command> {
    media
        .map(|m| Command::UpdateSmartMedia { media: m.clone() })
        .collect()
}

fn commit_relink(
    mut store: ProjectEngine,
    dir: &Path,
    outcomes: &[RelinkOutcome],
    time: &str,
) -> Result<String, Failure> {
    let result = serde_json::to_string(outcomes).map_err(other)?;
    if outcomes.is_empty() {
        return Ok(result);
    }
    let label = match outcomes {
        [only] => format!("Relink missing media `{}`", only.media_id),
        _ => format!("Relink {} missing media assets", outcomes.len()),
    };
    let diff = Transaction::new(label, update_commands(outcomes.iter().map(|o| &o.media)))
        .map_err(zonda_engine::EngineError::from)
        .and_then(|tx| store.commit(tx, time))
        .inspect_err(|_| RelinkOutcome::rollback_created_files(outcomes, dir))
        .map_err(engine_failure)?;
    let diff = serde_json::to_string_pretty(&diff).map_err(other)?;
    Ok(format!("{result}\n{diff}"))
}

fn consolidate(dir: &Path, time: &str, ids: &[String]) -> Result<String, Failure> {
    let mut store = ProjectEngine::open(dir).map_err(engine_failure)?;
    let report = consolidate_project_media(dir, store.project(), ids).map_err(media_failure)?;
    let result = format!(
        r#"{{"already_local_count":{},"consolidated":{},"created_asset_files":{}}}"#,
        report.already_local_count,
        serde_json::to_string(&report.consolidated).map_err(other)?,
        serde_json::to_string(&report.created_asset_files).map_err(other)?,
    );
    if report.consolidated.is_empty() {
        return Ok(result);
    }
    let diff = Transaction::new(
        "Consolidate media into project",
        update_commands(report.consolidated.iter().map(|e| &e.media)),
    )
    .map_err(zonda_engine::EngineError::from)
    .and_then(|tx| store.commit(tx, time))
    .inspect_err(|_| report.rollback_created_files(dir))
    .map_err(engine_failure)?;
    let diff = serde_json::to_string_pretty(&diff).map_err(other)?;
    Ok(format!("{result}\n{diff}"))
}

fn describe(files: &[&str]) -> Result<String, Failure> {
    let dir: PathBuf = std::env::temp_dir().join(format!("zonda-relink-{}", std::process::id()));
    fs::create_dir_all(&dir).map_err(other)?;
    let project = Project::new("describe", "2026-12-23T10:00:00Z").map_err(other)?;
    save_project_dir(&dir, &project).map_err(other)?;
    let records: Result<Vec<String>, Failure> = files
        .iter()
        .map(|file| {
            let media = smart_media_import(&dir, Path::new(file), "m", ImportOptions::default())
                .map_err(media_failure)?;
            serde_json::to_string(&media).map_err(other)
        })
        .collect();
    fs::remove_dir_all(&dir).map_err(other)?;
    Ok(records?.join("\n"))
}

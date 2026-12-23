//! `zonda-engine` and `zonda-proto`: cutting a video by deleting words, and the deltas that undo it.

use std::collections::BTreeMap;

use serde_json::Value;
use zonda_doc::{
    AudioClip, Clip, Project, TrackKind, TranscriptDocument, TranscriptWord, sha256_bytes,
};
use zonda_engine::{CommandBus, EngineError, compile_transcript_cut_plan};
use zonda_proto::{
    TranscriptCutSpan, TranscriptDocDelta, apply_audio_track_clips_delta, apply_track_clips_delta,
    apply_transcript_words_delta, collapse_tick_across_removed_ranges,
    expand_tick_across_removed_ranges,
};
use zonda_time::{Ticks, TimeRange};

use super::bus_variables::{
    brief, history, list, parse_tx, step_json, store_variables_copy, transcripts_text,
};
use super::{Table, bad, domain, int, missing, ok, part, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("bus.transcript_cut", bus_transcript_cut),
    // The same steps in a project folder; `copy_docs` can hold any file, so transcripts too.
    ("store.transcript_cut", store_variables_copy),
    ("transcript.delta", transcript_delta),
];

/// A project, its loaded transcripts, a history and a list of commits, undos and redos -> every diff
/// or error, a hash of the whole state after each step, and the final state as text.
fn bus_transcript_cut(a: &Args) -> Answer {
    let project = domain(Project::from_json_str(text(a, "project")?).map_err(EngineError::Doc))?;
    let mut docs = BTreeMap::new();
    for (id, doc) in part(a, "transcripts")?
        .as_object()
        .ok_or_else(|| missing("transcripts"))?
    {
        docs.insert(id.clone(), json_value::<TranscriptDocument>(doc)?);
    }
    let revision = a.get("revision").and_then(Value::as_u64).unwrap_or(0);
    let mut bus = domain(CommandBus::from_parts_with_assets(
        project,
        BTreeMap::new(),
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
            Some(other) => return bad(format!("unknown step {other}")),
            None => parse_tx(step)?.and_then(|(tx, at)| bus.commit(tx, at)),
        };
        steps.push(step_json(result)?);
        let whole =
            domain(bus.project().to_json_pretty())? + &transcripts_text(bus.transcript_docs())?;
        states.push(format!(
            "{} {}",
            bus.revision(),
            sha256_bytes(whole.as_bytes())
        ));
    }
    let stack = |entries| -> Answer {
        let text =
            serde_json::to_string_pretty(entries).map_err(|e| Fail::BadRequest(e.to_string()))?;
        Ok(brief(&(text + "\n")))
    };
    Ok(format!(
        "{{\"steps\":[{}],\"states\":{},\"project\":{},\"transcripts\":{},\"undo\":{},\"redo\":{}}}",
        steps.join(","),
        ok(states)?,
        brief(&domain(bus.project().to_json_pretty())?),
        brief(&transcripts_text(bus.transcript_docs())?),
        stack(bus.undo_stack())?,
        stack(bus.redo_stack())?,
    ))
}

/// A value that the arguments hold as JSON text.
fn json_value<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, Fail> {
    let text = value.as_str().ok_or_else(|| missing("a JSON text"))?;
    serde_json::from_str(text).map_err(|e| Fail::BadRequest(e.to_string()))
}

fn json_list<T: serde::de::DeserializeOwned>(a: &Args, key: &str) -> Result<Vec<T>, Fail> {
    list(a, key)?.iter().map(json_value).collect()
}

/// `[[start, end], ..]`. Not checked, so a range may be backwards.
fn ranges(a: &Args, key: &str) -> Result<Vec<TimeRange>, Fail> {
    list(a, key)?
        .iter()
        .map(|pair| {
            let tick = |i: usize| pair[i].as_i64().map(Ticks::new).ok_or_else(|| missing(key));
            Ok(TimeRange {
                start: tick(0)?,
                end: tick(1)?,
            })
        })
        .collect()
}

fn maybe_doc(a: &Args, key: &str) -> Result<Option<TranscriptDocument>, Fail> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => json_value(value).map(Some),
    }
}

/// One function of `transcript_delta.rs`, or `compile_transcript_cut_plan`, chosen by `fn`.
fn transcript_delta(a: &Args) -> Answer {
    let reverted = a.get("reverted").and_then(Value::as_bool).unwrap_or(false);
    let delta = || json_value::<TranscriptDocDelta>(part(a, "delta")?);
    match text(a, "fn")? {
        "collapse" => {
            let tick = Ticks::new(int(a, "tick")?);
            ok(domain(collapse_tick_across_removed_ranges(
                tick,
                &ranges(a, "ranges")?,
            ))?)
        }
        "expand" => {
            let tick = Ticks::new(int(a, "tick")?);
            ok(domain(expand_tick_across_removed_ranges(
                tick,
                &ranges(a, "ranges")?,
            ))?)
        }
        "words" => {
            let doc = json_value(part(a, "doc")?)?;
            let removed = json_list::<TranscriptWord>(a, "removed_words")?;
            ok(domain(apply_transcript_words_delta(
                &doc,
                &ranges(a, "ranges")?,
                &removed,
                reverted,
            ))?)
        }
        "clips" => {
            let kind = match text(a, "kind")? {
                "video" => TrackKind::Video,
                "overlay" => TrackKind::Overlay,
                _ => TrackKind::Caption,
            };
            ok(domain(apply_track_clips_delta(
                &json_list::<Clip>(a, "clips")?,
                kind,
                "tr-1",
                &ranges(a, "ranges")?,
                &ranges(a, "transcript_ranges")?,
                &json_value(part(a, "delta")?)?,
                reverted,
            ))?)
        }
        "audio_clips" => ok(domain(apply_audio_track_clips_delta(
            &json_list::<AudioClip>(a, "clips")?,
            &ranges(a, "ranges")?,
            &json_value(part(a, "delta")?)?,
            reverted,
        ))?),
        "from_docs" => {
            let old = maybe_doc(a, "old")?;
            let new = maybe_doc(a, "new")?;
            let delta = domain(TranscriptDocDelta::from_docs(old.as_ref(), new.as_ref()))?;
            let inverse = domain(delta.invert())?;
            let there = domain(delta.apply(old.as_ref()))?;
            let back = domain(inverse.apply(there.as_ref()))?;
            Ok(format!(
                "{{\"delta\":{},\"inverse\":{},\"there\":{},\"back\":{}}}",
                ok(&delta)?,
                ok(&inverse)?,
                there == new,
                back == old
            ))
        }
        "apply" => ok(domain(delta()?.apply(maybe_doc(a, "doc")?.as_ref()))?),
        "invert" => ok(domain(delta()?.invert())?),
        "validate" => ok(domain(delta()?.validate("tr-1"))?),
        "plan" => {
            let mode = if text(a, "mode")? == "keep_spans" {
                zonda_proto::TranscriptCutMode::KeepSpans
            } else {
                zonda_proto::TranscriptCutMode::DeleteSpans
            };
            let plan = domain(compile_transcript_cut_plan(
                &json_value(part(a, "doc")?)?,
                mode,
                &json_list::<TranscriptCutSpan>(a, "spans")?,
                Ticks::new(int(a, "offset")?),
                Ticks::new(int(a, "duration")?),
            ))?;
            Ok(format!(
                "{{\"timeline\":{},\"transcript\":{},\"total\":{}}}",
                ok(&plan.timeline_removed_ranges)?,
                ok(&plan.transcript_removed_ranges)?,
                ok(plan.total_removed_ticks)?
            ))
        }
        other => bad(format!("unknown function {other}")),
    }
}

//! `zonda-doc` D8 operations: timed composition evaluation (`doc.eval_timed`) and
//! deterministic timeline audio mix plan evaluation (`doc.eval_audio_plan`).
//!
//! Serializes `EvaluatedFrame` and `EvaluatedAudioPlan` in the exact F7 `scene_json.rs` wire
//! schema so both the comparison harness and F7 reference pictures pin down the exact same JSON.

use serde::Serialize;
use serde_json::Value;
use zonda_doc::{
    DocError, EvaluatedAudioPlan, EvaluatedAudioSpan, MediaStorage, Project, eval,
    eval_audio_plan, eval_deliverable_at,
};
use zonda_time::{Rational, Ticks};

use super::doc_eval_page::{FrameJson, PictureJson};
use super::{Table, answer, bad, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("doc.eval_timed", eval_timed),
    ("doc.eval_audio_plan", eval_audio_plan_op),
];

#[derive(Serialize)]
struct AudioSpanJson {
    track_id: String,
    clip_id: String,
    media_id: String,
    storage: MediaStorage,
    asset_path: String,
    timeline_in: Ticks,
    duration: Ticks,
    source_in: Ticks,
    playback_rate: Rational,
    effective_gain: f32,
    optional_video_audio: bool,
}

#[derive(Serialize)]
struct AudioPlanJson {
    composition_id: String,
    duration: Ticks,
    has_explicit_audio_tracks: bool,
    spans: Vec<AudioSpanJson>,
}

impl From<&EvaluatedAudioSpan> for AudioSpanJson {
    fn from(v: &EvaluatedAudioSpan) -> Self {
        Self {
            track_id: v.track_id.clone(),
            clip_id: v.clip_id.clone(),
            media_id: v.media_id.clone(),
            storage: v.storage,
            asset_path: v.asset_path.clone(),
            timeline_in: v.timeline_in,
            duration: v.duration,
            source_in: v.source_in,
            playback_rate: v.playback_rate,
            effective_gain: v.effective_gain,
            optional_video_audio: v.optional_video_audio,
        }
    }
}

impl From<&EvaluatedAudioPlan> for AudioPlanJson {
    fn from(v: &EvaluatedAudioPlan) -> Self {
        Self {
            composition_id: v.composition_id.clone(),
            duration: v.duration,
            has_explicit_audio_tracks: v.has_explicit_audio_tracks,
            spans: v.spans.iter().map(AudioSpanJson::from).collect(),
        }
    }
}

fn opt_t(a: &Args) -> Result<Ticks, Fail> {
    match a.get("t") {
        None | Some(Value::Null) => Ok(Ticks::ZERO),
        Some(v) => v
            .as_i64()
            .map(Ticks::new)
            .ok_or_else(|| Fail::BadRequest("missing or wrong argument `t`".to_string())),
    }
}

fn eval_timed(a: &Args) -> Answer {
    let project_raw = text(a, "project")?;
    let mode = text(a, "mode")?;
    let id = text(a, "id")?;
    let t = opt_t(a)?;

    match mode {
        "eval" | "eval_deliverable_at" => {}
        other => return bad(format!("unknown eval_timed mode `{other}`")),
    }

    let res: Result<PictureJson, DocError> = (|| {
        let project: Project =
            serde_json::from_str(project_raw).map_err(|source| DocError::MalformedJson { source })?;
        let frame = match mode {
            "eval" => eval(&project, id, t)?,
            "eval_deliverable_at" => eval_deliverable_at(&project, id, t)?,
            _ => unreachable!(),
        };
        Ok(PictureJson::Frame(FrameJson::from(&frame)))
    })();
    answer(res)
}

fn eval_audio_plan_op(a: &Args) -> Answer {
    let project_raw = text(a, "project")?;
    let id = text(a, "id")?;

    let res: Result<AudioPlanJson, DocError> = (|| {
        let project: Project =
            serde_json::from_str(project_raw).map_err(|source| DocError::MalformedJson { source })?;
        let plan = eval_audio_plan(&project, id)?;
        Ok(AudioPlanJson::from(&plan))
    })();
    answer(res)
}

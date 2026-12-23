//! `zonda.snapshots` pure turn-diff and snapshot-id operations (`zonda-proto::turn_diff`).

use std::collections::BTreeMap;

use serde_json::Value;
use zonda_doc::Project;
use zonda_proto::{TurnSnapshotLink, compute_turn_diff_summary, validate_snapshot_id};

use super::{Table, answer, bad, domain, int, ok, part, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("snapshots.validate_id", |a| {
        answer(validate_snapshot_id(text(a, "id")?))
    }),
    ("snapshots.turn_link", turn_link),
    ("snapshots.turn_diff", turn_diff),
];

fn turn_link(a: &Args) -> Answer {
    let pre_rev = u64::try_from(int(a, "pre_revision")?)
        .map_err(|_| Fail::BadRequest("negative pre_revision".to_string()))?;
    let post_rev = u64::try_from(int(a, "post_revision")?)
        .map_err(|_| Fail::BadRequest("negative post_revision".to_string()))?;
    let link = TurnSnapshotLink {
        pre_snapshot_id: text(a, "pre_snapshot_id")?.to_string(),
        post_snapshot_id: text(a, "post_snapshot_id")?.to_string(),
        pre_revision: pre_rev,
        post_revision: post_rev,
    };
    domain(link.validate())?;
    ok(link)
}

fn copy_docs_map(a: &Args, key: &str) -> Result<BTreeMap<String, String>, Fail> {
    let Some(obj) = part(a, key)?.as_object() else {
        return bad(format!("`{key}` must be an object"));
    };
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let Some(s) = v.as_str() else {
            return bad(format!("`{key}.{k}` must be a string"));
        };
        out.insert(k.clone(), s.to_string());
    }
    Ok(out)
}

fn turn_diff(a: &Args) -> Answer {
    let before = domain(Project::from_json_str(&part(a, "before_project")?.to_string()))?;
    let after = domain(Project::from_json_str(&part(a, "after_project")?.to_string()))?;
    let before_docs = copy_docs_map(a, "before_copy_docs")?;
    let after_docs = copy_docs_map(a, "after_copy_docs")?;
    let summary = compute_turn_diff_summary(&before, &before_docs, &after, &after_docs);
    ok(summary)
}

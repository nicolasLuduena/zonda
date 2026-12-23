//! `zonda-doc`.

use zonda_doc::Project;

use super::{Table, answer, bytes};

pub const OPS: Table = &[("doc.project", |a| {
    answer(Project::from_json_bytes(&bytes(a)?).and_then(|project| project.to_json_pretty()))
})];

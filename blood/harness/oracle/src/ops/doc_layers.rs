//! `zonda-doc` D1: BCP-47 language tag validation.

use zonda_doc::validate_bcp47_language_tag;

use super::{Table, answer, text};

pub const OPS: Table = &[("doc.language_tag", |a| {
    answer(validate_bcp47_language_tag(text(a, "tag")?))
})];

//! `zonda-proto`: untrusted bytes in, canonical text or an error out.

use zonda_proto::{DocumentDiff, Transaction};

use super::{Table, answer, bytes};

pub const OPS: Table = &[
    ("proto.transaction", |a| {
        answer(Transaction::from_json_bytes(&bytes(a)?).and_then(|tx| tx.to_json_pretty()))
    }),
    ("proto.diff", |a| {
        answer(DocumentDiff::from_json_bytes(&bytes(a)?).and_then(|diff| diff.to_json_pretty()))
    }),
];

use zonda_doc::{
    TRANSCRIPT_SCHEMA_VERSION, TranscriptAsset, TranscriptDocument, TranscriptWord, sha256_bytes,
};
use zonda_proto::{
    Command, DiffKind, DiffOp, DocumentDiff, MAX_TRANSCRIPT_CUT_SPANS, ProtoError, Transaction,
    TranscriptCutMode, TranscriptCutSpan, TranscriptDocDelta, apply_transcript_words_delta,
};
use zonda_time::{Ticks, TimeRange};

fn sample_transcript_doc(id: &str, words: Vec<TranscriptWord>) -> (TranscriptDocument, TranscriptAsset) {
    let doc = TranscriptDocument {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        id: id.to_string(),
        source_media_id: Some("media-av".to_string()),
        language: "en".to_string(),
        words,
    };
    let json = doc.to_json_pretty().expect("serialize transcript doc");
    let asset = TranscriptAsset {
        id: doc.id.clone(),
        source_media_id: doc.source_media_id.clone(),
        language: doc.language.clone(),
        asset_path: format!("assets/transcripts/{id}.json"),
        sha256: sha256_bytes(json.as_bytes()),
        size_bytes: json.len() as u64,
        word_count: doc.words.len() as u32,
        duration: doc.duration(),
    };
    (doc, asset)
}

#[test]
fn transcript_cut_command_roundtrips_json_for_delete_and_keep_modes() {
    let delete_tx = Transaction::single(
        "Delete filler word and long silences",
        Command::TranscriptCut {
            composition_id: "comp-1".to_string(),
            transcript_id: "tr-en-1".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![
                TranscriptCutSpan::Words {
                    start_index: 1,
                    end_index: 2,
                },
                TranscriptCutSpan::Silence {
                    after_word_index: None,
                },
                TranscriptCutSpan::Silence {
                    after_word_index: Some(3),
                },
                TranscriptCutSpan::SilencesOver {
                    min_duration: Ticks::from_millis(250).expect("250ms"),
                },
            ],
            timeline_offset: Some(Ticks::from_millis(100).expect("100ms")),
        },
    )
    .expect("valid delete_spans tx");

    let json = delete_tx.to_json_pretty().expect("serialize delete tx");
    let parsed = Transaction::from_json_str(&json).expect("parse delete tx");
    assert_eq!(parsed, delete_tx);

    let keep_tx = Transaction::single(
        "Keep highlight clip",
        Command::TranscriptCut {
            composition_id: "comp-1".to_string(),
            transcript_id: "tr-es-1".to_string(),
            mode: TranscriptCutMode::KeepSpans,
            spans: vec![
                TranscriptCutSpan::Words {
                    start_index: 0,
                    end_index: 0,
                },
                TranscriptCutSpan::Words {
                    start_index: 3,
                    end_index: 5,
                },
            ],
            timeline_offset: None,
        },
    )
    .expect("valid keep_spans tx");

    let keep_json = keep_tx.to_json_pretty().expect("serialize keep tx");
    assert!(
        !keep_json.contains("timeline_offset"),
        "None timeline_offset should be omitted in canonical JSON"
    );
    let parsed_keep = Transaction::from_json_str(&keep_json).expect("parse keep tx");
    assert_eq!(parsed_keep, keep_tx);
}

#[test]
fn transcript_cut_command_rejects_invalid_spans_modes_and_bounds() {
    // 1. Empty spans list.
    let err = Command::TranscriptCut {
        composition_id: "comp-1".to_string(),
        transcript_id: "tr-1".to_string(),
        mode: TranscriptCutMode::DeleteSpans,
        spans: Vec::new(),
        timeline_offset: None,
    }
    .validate()
    .expect_err("empty spans must be rejected");
    assert!(matches!(err, ProtoError::InvalidField { field: "command.spans", .. }));

    // 2. Inverted word span (start_index > end_index).
    let err = Command::TranscriptCut {
        composition_id: "comp-1".to_string(),
        transcript_id: "tr-1".to_string(),
        mode: TranscriptCutMode::DeleteSpans,
        spans: vec![TranscriptCutSpan::Words {
            start_index: 4,
            end_index: 2,
        }],
        timeline_offset: None,
    }
    .validate()
    .expect_err("inverted word span must be rejected");
    assert!(matches!(err, ProtoError::InvalidField { field: "command.spans", .. }));

    // 3. Silence / SilencesOver in KeepSpans mode.
    for span in [
        TranscriptCutSpan::Silence {
            after_word_index: Some(0),
        },
        TranscriptCutSpan::SilencesOver {
            min_duration: Ticks::from_millis(100).expect("100ms"),
        },
    ] {
        let err = Command::TranscriptCut {
            composition_id: "comp-1".to_string(),
            transcript_id: "tr-1".to_string(),
            mode: TranscriptCutMode::KeepSpans,
            spans: vec![span],
            timeline_offset: None,
        }
        .validate()
        .expect_err("silence spans must be rejected in keep_spans mode");
        assert!(matches!(err, ProtoError::InvalidField { field: "command.spans", .. }));
    }

    // 4. Zero or negative SilencesOver min_duration.
    for bad_dur in [Ticks::ZERO, Ticks::new(-1)] {
        let err = Command::TranscriptCut {
            composition_id: "comp-1".to_string(),
            transcript_id: "tr-1".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::SilencesOver {
                min_duration: bad_dur,
            }],
            timeline_offset: None,
        }
        .validate()
        .expect_err("non-positive min_duration must be rejected");
        assert!(matches!(err, ProtoError::InvalidField { field: "command.spans", .. }));
    }

    // 5. Negative timeline_offset.
    let err = Command::TranscriptCut {
        composition_id: "comp-1".to_string(),
        transcript_id: "tr-1".to_string(),
        mode: TranscriptCutMode::DeleteSpans,
        spans: vec![TranscriptCutSpan::Words {
            start_index: 0,
            end_index: 0,
        }],
        timeline_offset: Some(Ticks::new(-5)),
    }
    .validate()
    .expect_err("negative timeline_offset must be rejected");
    assert!(matches!(
        err,
        ProtoError::InvalidField {
            field: "command.timeline_offset",
            ..
        }
    ));

    // 6. Excessive span count exceeds MAX_TRANSCRIPT_CUT_SPANS.
    let too_many = vec![
        TranscriptCutSpan::Words {
            start_index: 0,
            end_index: 0,
        };
        MAX_TRANSCRIPT_CUT_SPANS + 1
    ];
    let err = Command::TranscriptCut {
        composition_id: "comp-1".to_string(),
        transcript_id: "tr-1".to_string(),
        mode: TranscriptCutMode::DeleteSpans,
        spans: too_many,
        timeline_offset: None,
    }
    .validate()
    .expect_err("oversized spans list must be rejected");
    assert!(matches!(err, ProtoError::InvalidField { field: "command.spans", .. }));

    // 7. Unknown field rejected via deny_unknown_fields.
    let bad_json = r#"{
        "type": "transcript_cut",
        "composition_id": "comp-1",
        "transcript_id": "tr-1",
        "mode": "delete_spans",
        "spans": [{"kind": "words", "start_index": 0, "end_index": 0, "extra": 1}]
    }"#;
    let err = Command::from_json_str(bad_json).expect_err("unknown field must be rejected");
    assert!(matches!(err, ProtoError::MalformedJson { .. }));
}

#[test]
fn transcript_cut_applied_diff_roundtrips_and_validates_invariants() {
    let t200 = Ticks::from_millis(200).expect("200ms");
    let t450 = Ticks::from_millis(450).expect("450ms");
    let t700 = Ticks::from_millis(700).expect("700ms");
    let t1000 = Ticks::from_seconds(1).expect("1s");
    let t750 = Ticks::from_millis(750).expect("750ms");

    let (old_doc, old_asset) = sample_transcript_doc(
        "tr-1",
        vec![
            TranscriptWord {
                index: 0,
                text: "Hello".to_string(),
                start: Ticks::ZERO,
                end: t200,
                confidence_bps: Some(9900),
            },
            TranscriptWord {
                index: 1,
                text: "um".to_string(),
                start: t200,
                end: t450,
                confidence_bps: Some(9500),
            },
            TranscriptWord {
                index: 2,
                text: "world".to_string(),
                start: t450,
                end: t700,
                confidence_bps: Some(9800),
            },
        ],
    );
    let (new_doc, new_asset) = sample_transcript_doc(
        "tr-1",
        vec![
            TranscriptWord {
                index: 0,
                text: "Hello".to_string(),
                start: Ticks::ZERO,
                end: t200,
                confidence_bps: Some(9900),
            },
            TranscriptWord {
                index: 1,
                text: "world".to_string(),
                start: t200,
                end: t450,
                confidence_bps: Some(9800),
            },
        ],
    );

    let removed_word = old_doc.words[1].clone();
    let tr_removed = vec![TimeRange::new(t200, t450).expect("range")];

    let forward_doc = apply_transcript_words_delta(
        &old_doc,
        &tr_removed,
        std::slice::from_ref(&removed_word),
        false,
    )
    .expect("apply forward transcript delta");
    assert_eq!(forward_doc, new_doc);

    let restored_doc = apply_transcript_words_delta(
        &forward_doc,
        &tr_removed,
        std::slice::from_ref(&removed_word),
        true,
    )
    .expect("apply inverse transcript delta");
    assert_eq!(restored_doc, old_doc);

    let diff = DocumentDiff {
        base_revision: 0,
        revision: 1,
        kind: DiffKind::Commit,
        label: "Cut filler word".to_string(),
        ops: vec![DiffOp::TranscriptCutApplied {
            composition_id: "comp-1".to_string(),
            transcript_id: "tr-1".to_string(),
            removed_ranges: tr_removed.clone(),
            transcript_removed_ranges: tr_removed.clone(),
            old_timeline_duration: t1000,
            new_timeline_duration: t750,
            track_deltas: Vec::new(),
            audio_track_deltas: Vec::new(),
            timed_shape_transitions: Vec::new(),
            old_transcript_asset: Box::new(old_asset.clone()),
            new_transcript_asset: Box::new(new_asset.clone()),
            removed_words: vec![removed_word.clone()],
            reverted: false,
        }],
    };
    let json = diff.to_json_pretty().expect("serialize diff");
    let parsed = DocumentDiff::from_json_str(&json).expect("parse diff");
    assert_eq!(parsed, diff);

    // Mismatched word count between asset delta and removed_words must fail validation.
    let mut bad_asset = new_asset.clone();
    bad_asset.word_count = 99;
    let bad_op = DiffOp::TranscriptCutApplied {
        composition_id: "comp-1".to_string(),
        transcript_id: "tr-1".to_string(),
        removed_ranges: tr_removed.clone(),
        transcript_removed_ranges: tr_removed,
        old_timeline_duration: t1000,
        new_timeline_duration: t750,
        track_deltas: Vec::new(),
        audio_track_deltas: Vec::new(),
        timed_shape_transitions: Vec::new(),
        old_transcript_asset: Box::new(old_asset.clone()),
        new_transcript_asset: Box::new(bad_asset),
        removed_words: vec![removed_word.clone()],
        reverted: false,
    };
    assert!(bad_op.validate().is_err());

    // Non-empty removed_words with empty transcript_removed_ranges must fail validation.
    let empty_tr_bad_op = DiffOp::TranscriptCutApplied {
        composition_id: "comp-1".to_string(),
        transcript_id: "tr-1".to_string(),
        removed_ranges: vec![TimeRange::new(t200, t450).expect("range")],
        transcript_removed_ranges: Vec::new(),
        old_timeline_duration: t1000,
        new_timeline_duration: t750,
        track_deltas: Vec::new(),
        audio_track_deltas: Vec::new(),
        timed_shape_transitions: Vec::new(),
        old_transcript_asset: Box::new(old_asset),
        new_transcript_asset: Box::new(new_asset),
        removed_words: vec![removed_word],
        reverted: false,
    };
    assert!(empty_tr_bad_op.validate().is_err());

    // TranscriptDocDelta produces a compact shift-aware Patched delta that round-trips and inverts.
    let doc_delta =
        TranscriptDocDelta::from_docs(Some(&old_doc), Some(&new_doc)).expect("build doc delta");
    assert!(matches!(doc_delta, TranscriptDocDelta::Patched { .. }));
    doc_delta.validate("tr-1").expect("valid doc delta");
    let applied_new = doc_delta
        .apply(Some(&old_doc))
        .expect("apply forward doc delta");
    assert_eq!(applied_new.as_ref(), Some(&new_doc));
    let inv_delta = doc_delta.invert().expect("invert doc delta");
    let applied_old = inv_delta
        .apply(Some(&new_doc))
        .expect("apply inverse doc delta");
    assert_eq!(applied_old.as_ref(), Some(&old_doc));
}

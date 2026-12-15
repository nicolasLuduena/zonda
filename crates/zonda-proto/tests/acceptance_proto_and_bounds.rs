use zonda_doc::{Deliverable, ExportFormat, Layer, LayerKind, Transform2D};
use zonda_proto::{
    Command, DEFAULT_MAX_COMMANDS_PER_TX, DEFAULT_MAX_PROTO_JSON_BYTES,
    DEFAULT_MAX_PROTO_JSON_DEPTH, DiffKind, DiffOp, DocumentDiff, ProtoError, ProtoParseLimits,
    Transaction,
};

fn sample_deliverable() -> Deliverable {
    Deliverable {
        id: "deliv-poster".to_string(),
        name: "Poster PNG".to_string(),
        composition_id: "comp-main".to_string(),
        format: ExportFormat::Png,
        width: 128,
        height: 96,
        copy_docs: Vec::new(),
    }
}

fn sample_layer() -> Layer {
    Layer {
        id: "layer-hero".to_string(),
        name: "Hero Quad".to_string(),
        visible: true,
        locked: false,
        opacity: 0.9,
        transform: Transform2D {
            x: 64.0,
            y: 48.0,
            scale_x: 1.5,
            scale_y: 1.0,
            rotation_deg: 15.0,
        },
        content: LayerKind::Image {
            media_id: "media-quad".to_string(),
        },
    }
}

#[test]
fn command_transaction_and_diff_roundtrip_json_deterministically() {
    let commands = vec![
        Command::CreateDeliverable {
            deliverable: sample_deliverable(),
        },
        Command::RenameDeliverable {
            deliverable_id: "deliv-poster".to_string(),
            name: "Poster Final".to_string(),
        },
        Command::RenamePage {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            name: "Cover Slide".to_string(),
        },
        Command::AddLayer {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer: sample_layer(),
            index: Some(0),
        },
        Command::TransformLayer {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-hero".to_string(),
            transform: Transform2D {
                x: 80.0,
                y: 40.0,
                scale_x: 2.0,
                scale_y: 2.0,
                rotation_deg: 45.0,
            },
        },
        Command::ReorderLayer {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-hero".to_string(),
            to_index: 0,
        },
        Command::SetLayerVisibility {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-hero".to_string(),
            visible: false,
        },
        Command::SetLayerLock {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-hero".to_string(),
            locked: true,
        },
    ];

    for cmd in &commands {
        let json_a = cmd.to_json_pretty().expect("serialize command");
        assert!(json_a.ends_with('\n'));
        assert!(!json_a.ends_with("\n\n"));
        let decoded = Command::from_json_str(&json_a).expect("decode command");
        assert_eq!(&decoded, cmd);
        let json_b = decoded.to_json_pretty().expect("reserialize command");
        assert_eq!(json_a, json_b);
    }

    let tx = Transaction::new("Full A3 batch", commands).expect("build valid transaction");
    let tx_json_a = tx.to_json_pretty().expect("serialize tx");
    assert!(tx_json_a.ends_with('\n'));
    let tx_decoded = Transaction::from_json_bytes(tx_json_a.as_bytes()).expect("decode tx");
    assert_eq!(tx_decoded, tx);
    let tx_json_b = tx_decoded.to_json_pretty().expect("reserialize tx");
    assert_eq!(tx_json_a, tx_json_b);

    let diff = DocumentDiff {
        base_revision: 4,
        revision: 5,
        kind: DiffKind::Commit,
        label: "Full A3 batch".to_string(),
        ops: vec![
            DiffOp::DeliverableCreated {
                deliverable: sample_deliverable(),
            },
            DiffOp::DeliverableRenamed {
                deliverable_id: "deliv-poster".to_string(),
                old_name: "Poster PNG".to_string(),
                new_name: "Poster Final".to_string(),
            },
            DiffOp::PageRenamed {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                old_name: "Page 1".to_string(),
                new_name: "Cover Slide".to_string(),
            },
            DiffOp::LayerAdded {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                index: 0,
                layer: sample_layer(),
            },
            DiffOp::LayerTransformed {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-hero".to_string(),
                old_transform: sample_layer().transform,
                new_transform: Transform2D {
                    x: 80.0,
                    y: 40.0,
                    scale_x: 2.0,
                    scale_y: 2.0,
                    rotation_deg: 45.0,
                },
            },
            DiffOp::LayerReordered {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-hero".to_string(),
                from_index: 1,
                to_index: 0,
            },
            DiffOp::LayerVisibilityChanged {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-hero".to_string(),
                old_visible: true,
                new_visible: false,
            },
            DiffOp::LayerLockChanged {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-hero".to_string(),
                old_locked: false,
                new_locked: true,
            },
            DiffOp::LayerRemoved {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                index: 0,
                layer_id: "layer-hero".to_string(),
            },
            DiffOp::DeliverableRemoved {
                deliverable_id: "deliv-poster".to_string(),
            },
        ],
    };
    let diff_json_a = diff.to_json_pretty().expect("serialize diff");
    assert!(diff_json_a.ends_with('\n'));
    let diff_decoded = DocumentDiff::from_json_bytes(diff_json_a.as_bytes()).expect("decode diff");
    assert_eq!(diff_decoded, diff);
    assert_eq!(diff_decoded.to_json_pretty().expect("reserialize"), diff_json_a);
}

#[test]
fn untrusted_oversized_and_deeply_nested_proto_json_rejected_pre_decode() {
    // 1. Oversized payloads fail pre-decode with PayloadTooLarge.
    let oversized = vec![b' '; DEFAULT_MAX_PROTO_JSON_BYTES + 1];
    assert!(matches!(
        Transaction::from_json_bytes(&oversized),
        Err(ProtoError::PayloadTooLarge { actual, max }) if actual > max
    ));
    assert!(matches!(
        Command::from_json_bytes(&oversized),
        Err(ProtoError::PayloadTooLarge { actual, max }) if actual > max
    ));
    assert!(matches!(
        DocumentDiff::from_json_bytes(&oversized),
        Err(ProtoError::PayloadTooLarge { actual, max }) if actual > max
    ));

    // Custom tight limits also enforced pre-decode.
    let small_valid = Transaction::single(
        "Hide layer",
        Command::SetLayerVisibility {
            composition_id: "c1".to_string(),
            page_id: "p1".to_string(),
            layer_id: "l1".to_string(),
            visible: false,
        },
    )
    .expect("valid tx")
    .to_json_pretty()
    .expect("serialize");
    let strict_limits = ProtoParseLimits {
        max_bytes: 16,
        max_depth: DEFAULT_MAX_PROTO_JSON_DEPTH,
        max_commands: DEFAULT_MAX_COMMANDS_PER_TX,
    };
    assert!(matches!(
        Transaction::from_json_bytes_with_limits(small_valid.as_bytes(), strict_limits),
        Err(ProtoError::PayloadTooLarge { actual, max: 16 }) if actual > 16
    ));

    // 2. Extreme nesting (10_000 brackets) fails pre-decode with NestingTooDeep without stack overflow.
    let mut extreme = Vec::with_capacity(20_000);
    extreme.extend(std::iter::repeat_n(b'[', 10_000));
    extreme.extend(std::iter::repeat_n(b']', 10_000));
    assert!(matches!(
        Transaction::from_json_bytes(&extreme),
        Err(ProtoError::NestingTooDeep { .. })
    ));
    assert!(matches!(
        Command::from_json_bytes(&extreme),
        Err(ProtoError::NestingTooDeep { .. })
    ));
    assert!(matches!(
        DocumentDiff::from_json_bytes(&extreme),
        Err(ProtoError::NestingTooDeep { .. })
    ));

    // Just over DEFAULT_MAX_PROTO_JSON_DEPTH objects fails pre-decode.
    let over_depth = DEFAULT_MAX_PROTO_JSON_DEPTH + 1;
    let mut nested = String::new();
    for _ in 0..over_depth {
        nested.push_str(r#"{"a":"#);
    }
    nested.push('0');
    for _ in 0..over_depth {
        nested.push('}');
    }
    assert!(matches!(
        Transaction::from_json_bytes(nested.as_bytes()),
        Err(ProtoError::NestingTooDeep { max_depth }) if max_depth == DEFAULT_MAX_PROTO_JSON_DEPTH
    ));

    // 3. Braces inside JSON string literals must NOT trigger false NestingTooDeep.
    let braces_in_label = format!(
        r#"{{"label":"{}","commands":[{{"type":"set_layer_visibility","composition_id":"c1","page_id":"p1","layer_id":"l1","visible":false}}]}}"#,
        r#"\"{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{[["#
    );
    let parsed_tx = Transaction::from_json_str(&braces_in_label)
        .expect("braces inside string literals must not trigger depth error");
    assert!(parsed_tx.label.contains("{{{{"));

    // 4. Malformed, unknown fields, invalid UTF-8, empty tx, too many commands, and bad field values fail cleanly.
    for bad in [
        b"".as_slice(),
        b"{bad json",
        b"\xff\xfe\xfd",
        br#"{"label":"Empty","commands":[]}"#,
        br#"{"label":"   ","commands":[{"type":"set_layer_visibility","composition_id":"c1","page_id":"p1","layer_id":"l1","visible":true}]}"#,
        br#"{"label":"Unknown","commands":[{"type":"set_layer_visibility","composition_id":"c1","page_id":"p1","layer_id":"l1","visible":true}],"extra":1}"#,
        br#"{"label":"BadId","commands":[{"type":"set_layer_visibility","composition_id":"../escape","page_id":"p1","layer_id":"l1","visible":true}]}"#,
        br#"{"label":"NullByte","commands":[{"type":"rename_deliverable","deliverable_id":"d1","name":"bad\u0000name"}]}"#,
    ] {
        assert!(
            Transaction::from_json_bytes(bad).is_err(),
            "malformed/invalid payload must fail cleanly"
        );
    }

    // Exceeding max_commands fails with TooManyCommands.
    let too_many_cmds: Vec<Command> = (0..=DEFAULT_MAX_COMMANDS_PER_TX)
        .map(|_| Command::SetLayerLock {
            composition_id: "c1".to_string(),
            page_id: "p1".to_string(),
            layer_id: "l1".to_string(),
            locked: true,
        })
        .collect();
    assert!(matches!(
        Transaction::new("Too many", too_many_cmds),
        Err(ProtoError::TooManyCommands { actual, max }) if actual > max
    ));

    // Invalid DocumentDiff (non-monotonic revision jump) is rejected.
    let bad_diff = DocumentDiff {
        base_revision: 5,
        revision: 5,
        kind: DiffKind::Commit,
        label: "Bad rev".to_string(),
        ops: vec![DiffOp::DeliverableRemoved {
            deliverable_id: "d1".to_string(),
        }],
    };
    assert!(bad_diff.validate().is_err());
}

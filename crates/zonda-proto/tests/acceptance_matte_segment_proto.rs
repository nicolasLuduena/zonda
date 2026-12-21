//! Frozen acceptance tests for Issue #138 (`zonda-proto` typed `matte_segment` protocol models):
//! - `MatteApplyMode`, `MatteForegroundHint`, `MatteSegmentRequest`, and `MatteSegmentResult`.
//! - Strict serde (`deny_unknown_fields`), bounded JSON decoding, normalized foreground hint bounds,
//!   and adversarial validation checks.

use serde_json::{Value, json};
use zonda_doc::MAX_CANVAS_DIMENSION;
use zonda_proto::{
    DEFAULT_MAX_PROTO_JSON_BYTES, MatteApplyMode, MatteForegroundHint, MatteSegmentRequest,
    MatteSegmentResult, ProtoError,
};

#[test]
fn matte_apply_mode_serde_exhaustive_and_default_contract() {
    assert_eq!(MatteApplyMode::default(), MatteApplyMode::ImportOnly);

    let cases = [
        (MatteApplyMode::ImportOnly, "import_only"),
        (MatteApplyMode::ReplaceLayerAsset, "replace_layer_asset"),
        (MatteApplyMode::AddLayerAbove, "add_layer_above"),
    ];

    for (mode, expected_wire) in cases {
        let encoded = serde_json::to_value(mode).expect("serialize MatteApplyMode");
        assert_eq!(encoded, Value::String(expected_wire.to_string()));
        let decoded: MatteApplyMode =
            serde_json::from_value(encoded).expect("deserialize MatteApplyMode");
        assert_eq!(decoded, mode);

        // Exhaustive match guarantees no unexpected variants silently slip through.
        let roundtrip_tag = match decoded {
            MatteApplyMode::ImportOnly => "import_only",
            MatteApplyMode::ReplaceLayerAsset => "replace_layer_asset",
            MatteApplyMode::AddLayerAbove => "add_layer_above",
        };
        assert_eq!(roundtrip_tag, expected_wire);
    }

    assert!(
        serde_json::from_value::<MatteApplyMode>(json!("overwrite_source")).is_err(),
        "unknown apply_mode variant must be rejected"
    );
}

#[test]
fn matte_foreground_hint_serde_validation_and_adversarial_bounds() {
    let valid_hints = [
        (
            MatteForegroundHint::Point { x: 0.0, y: 0.0 },
            json!({ "kind": "point", "x": 0.0, "y": 0.0 }),
        ),
        (
            MatteForegroundHint::Point { x: 1.0, y: 1.0 },
            json!({ "kind": "point", "x": 1.0, "y": 1.0 }),
        ),
        (
            MatteForegroundHint::Point { x: 0.5, y: 0.25 },
            json!({ "kind": "point", "x": 0.5, "y": 0.25 }),
        ),
        (
            MatteForegroundHint::Box {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
            json!({ "kind": "box", "x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0 }),
        ),
        (
            MatteForegroundHint::Box {
                x: 0.25,
                y: 0.125,
                width: 0.5,
                height: 0.75,
            },
            json!({ "kind": "box", "x": 0.25, "y": 0.125, "width": 0.5, "height": 0.75 }),
        ),
    ];

    for (hint, expected_json) in valid_hints {
        hint.validate()
            .unwrap_or_else(|e| panic!("valid hint {hint:?} must validate: {e}"));
        let serialized = serde_json::to_value(hint).expect("serialize hint");
        assert_eq!(serialized, expected_json);
        let decoded: MatteForegroundHint =
            serde_json::from_value(serialized).expect("deserialize hint");
        assert_eq!(decoded, hint);
    }

    let invalid_hints = [
        MatteForegroundHint::Point { x: -0.01, y: 0.5 },
        MatteForegroundHint::Point { x: 1.01, y: 0.5 },
        MatteForegroundHint::Point { x: 0.5, y: -0.01 },
        MatteForegroundHint::Point { x: 0.5, y: 1.01 },
        MatteForegroundHint::Point {
            x: f64::NAN,
            y: 0.5,
        },
        MatteForegroundHint::Point {
            x: 0.5,
            y: f64::INFINITY,
        },
        MatteForegroundHint::Point {
            x: f64::NEG_INFINITY,
            y: 0.5,
        },
        MatteForegroundHint::Box {
            x: 0.1,
            y: 0.1,
            width: 0.0,
            height: 0.5,
        },
        MatteForegroundHint::Box {
            x: 0.1,
            y: 0.1,
            width: 0.5,
            height: 0.0,
        },
        MatteForegroundHint::Box {
            x: 0.1,
            y: 0.1,
            width: -0.2,
            height: 0.5,
        },
        MatteForegroundHint::Box {
            x: 0.1,
            y: 0.1,
            width: 0.5,
            height: -0.2,
        },
        MatteForegroundHint::Box {
            x: -0.1,
            y: 0.1,
            width: 0.5,
            height: 0.5,
        },
        MatteForegroundHint::Box {
            x: 0.1,
            y: -0.1,
            width: 0.5,
            height: 0.5,
        },
        MatteForegroundHint::Box {
            x: 0.6,
            y: 0.1,
            width: 0.5,
            height: 0.5,
        },
        MatteForegroundHint::Box {
            x: 0.1,
            y: 0.8,
            width: 0.5,
            height: 0.3,
        },
        MatteForegroundHint::Box {
            x: f64::NAN,
            y: 0.1,
            width: 0.5,
            height: 0.5,
        },
        MatteForegroundHint::Box {
            x: 0.1,
            y: 0.1,
            width: f64::INFINITY,
            height: 0.5,
        },
    ];

    for bad in invalid_hints {
        let err = bad
            .validate()
            .expect_err("out-of-bounds or non-finite foreground_hint must be rejected");
        assert!(
            matches!(err, ProtoError::InvalidField { .. }),
            "expected InvalidField for {bad:?}, got {err:?}"
        );
    }

    // Strict schema: unknown fields rejected.
    assert!(
        serde_json::from_value::<MatteForegroundHint>(json!({
            "kind": "point",
            "x": 0.5,
            "y": 0.5,
            "extra": true
        }))
        .is_err(),
        "MatteForegroundHint must deny unknown fields"
    );
}

#[test]
fn matte_segment_request_serde_bounded_parse_and_adversarial_validation() {
    // 1. Minimal asset-only request defaults apply_mode to ImportOnly.
    let minimal_bytes = br#"{ "asset_id": "media-hero" }"#;
    let minimal = MatteSegmentRequest::from_json_bytes(minimal_bytes)
        .expect("minimal asset_id request must parse and validate");
    assert_eq!(minimal.asset_id.as_deref(), Some("media-hero"));
    assert_eq!(minimal.composition_id, None);
    assert_eq!(minimal.page_id, None);
    assert_eq!(minimal.layer_id, None);
    assert_eq!(minimal.tool_id, None);
    assert_eq!(minimal.foreground_hint, None);
    assert_eq!(minimal.apply_mode, MatteApplyMode::ImportOnly);

    // 2. Full layer-targeted request with ReplaceLayerAsset & Box hint roundtrips cleanly.
    let full = MatteSegmentRequest {
        asset_id: None,
        composition_id: Some("comp-main".to_string()),
        page_id: Some("page-1".to_string()),
        layer_id: Some("layer-subject".to_string()),
        tool_id: Some("user.matte.birefnet".to_string()),
        foreground_hint: Some(MatteForegroundHint::Box {
            x: 0.1,
            y: 0.2,
            width: 0.5,
            height: 0.6,
        }),
        apply_mode: MatteApplyMode::ReplaceLayerAsset,
    };
    full.validate().expect("full request validates");
    let encoded = serde_json::to_vec(&full).expect("serialize full request");
    let decoded =
        MatteSegmentRequest::from_json_bytes(&encoded).expect("roundtrip full request");
    assert_eq!(decoded, full);

    // 3. AddLayerAbove with layer_id + Point hint validates cleanly.
    let add_above = MatteSegmentRequest {
        asset_id: Some("media-hero".to_string()),
        composition_id: Some("comp-main".to_string()),
        page_id: Some("page-1".to_string()),
        layer_id: Some("layer-subject".to_string()),
        tool_id: None,
        foreground_hint: Some(MatteForegroundHint::Point { x: 0.5, y: 0.5 }),
        apply_mode: MatteApplyMode::AddLayerAbove,
    };
    add_above.validate().expect("add_layer_above validates");

    // 4. Adversarial: neither asset_id nor layer_id specified.
    let empty_target = MatteSegmentRequest {
        asset_id: None,
        composition_id: None,
        page_id: None,
        layer_id: None,
        tool_id: None,
        foreground_hint: None,
        apply_mode: MatteApplyMode::ImportOnly,
    };
    assert!(
        matches!(empty_target.validate(), Err(ProtoError::InvalidField { .. })),
        "request with neither asset_id nor layer_id must fail validation"
    );

    // 5. Adversarial: ReplaceLayerAsset and AddLayerAbove without layer_id must be rejected.
    for mode in [
        MatteApplyMode::ReplaceLayerAsset,
        MatteApplyMode::AddLayerAbove,
    ] {
        let missing_layer = MatteSegmentRequest {
            asset_id: Some("media-hero".to_string()),
            composition_id: Some("comp-main".to_string()),
            page_id: Some("page-1".to_string()),
            layer_id: None,
            tool_id: None,
            foreground_hint: None,
            apply_mode: mode,
        };
        assert!(
            matches!(
                missing_layer.validate(),
                Err(ProtoError::InvalidField { .. })
            ),
            "apply_mode {mode:?} without layer_id must fail validation"
        );
    }

    // 6. Adversarial: invalid identifiers / traversal / NUL in any identifier field.
    for bad_id in ["", "   ", "../escape", "a/b", "a\\b", "..", "id\0nul"] {
        let bad_asset = MatteSegmentRequest {
            asset_id: Some(bad_id.to_string()),
            composition_id: None,
            page_id: None,
            layer_id: None,
            tool_id: None,
            foreground_hint: None,
            apply_mode: MatteApplyMode::ImportOnly,
        };
        assert!(
            bad_asset.validate().is_err(),
            "bad asset_id `{bad_id:?}` must fail validation"
        );

        let bad_layer = MatteSegmentRequest {
            asset_id: None,
            composition_id: Some("comp-1".to_string()),
            page_id: Some("page-1".to_string()),
            layer_id: Some(bad_id.to_string()),
            tool_id: None,
            foreground_hint: None,
            apply_mode: MatteApplyMode::ReplaceLayerAsset,
        };
        assert!(
            bad_layer.validate().is_err(),
            "bad layer_id `{bad_id:?}` must fail validation"
        );

        let bad_tool = MatteSegmentRequest {
            asset_id: Some("media-1".to_string()),
            composition_id: None,
            page_id: None,
            layer_id: None,
            tool_id: Some(bad_id.to_string()),
            foreground_hint: None,
            apply_mode: MatteApplyMode::ImportOnly,
        };
        assert!(
            bad_tool.validate().is_err(),
            "bad tool_id `{bad_id:?}` must fail validation"
        );
    }

    // 7. Adversarial: invalid foreground_hint inside request.
    let bad_hint_req = MatteSegmentRequest {
        asset_id: Some("media-1".to_string()),
        composition_id: None,
        page_id: None,
        layer_id: None,
        tool_id: None,
        foreground_hint: Some(MatteForegroundHint::Box {
            x: 0.7,
            y: 0.1,
            width: 0.4,
            height: 0.2,
        }),
        apply_mode: MatteApplyMode::ImportOnly,
    };
    assert!(bad_hint_req.validate().is_err());

    // 8. Adversarial: unknown fields denied and oversized payloads rejected before decode.
    assert!(
        MatteSegmentRequest::from_json_bytes(
            br#"{ "asset_id": "media-1", "rogue": 123 }"#
        )
        .is_err(),
        "unknown fields must be rejected"
    );

    let oversized = vec![b' '; DEFAULT_MAX_PROTO_JSON_BYTES + 1];
    assert!(
        matches!(
            MatteSegmentRequest::from_json_bytes(&oversized),
            Err(ProtoError::PayloadTooLarge { .. })
        ),
        "oversized payload must be rejected before decoding"
    );
}

#[test]
fn matte_segment_result_serde_and_validation_rules() {
    let valid_sha = "a".repeat(64);
    let replace_res = MatteSegmentResult {
        job_id: "media-job-1".to_string(),
        tool_id: "user.matte.birefnet".to_string(),
        source_asset_id: "media-src".to_string(),
        output_asset_id: "media-cutout-1".to_string(),
        relative_path: "assets/media-cutout-1.png".to_string(),
        width: 512,
        height: 512,
        sha256: valid_sha.clone(),
        apply_mode: MatteApplyMode::ReplaceLayerAsset,
        composition_id: Some("comp-main".to_string()),
        page_id: Some("page-1".to_string()),
        target_layer_id: Some("layer-subject".to_string()),
        created_layer_id: None,
        revision: Some(4),
    };
    replace_res.validate().expect("valid ReplaceLayerAsset result");
    let encoded = serde_json::to_value(&replace_res).expect("serialize result");
    let decoded: MatteSegmentResult =
        serde_json::from_value(encoded.clone()).expect("deserialize result");
    assert_eq!(decoded, replace_res);

    let add_above_res = MatteSegmentResult {
        job_id: "media-job-2".to_string(),
        tool_id: "user.matte.birefnet".to_string(),
        source_asset_id: "media-src".to_string(),
        output_asset_id: "media-cutout-2".to_string(),
        relative_path: "assets/media-cutout-2.png".to_string(),
        width: 64,
        height: 64,
        sha256: valid_sha.clone(),
        apply_mode: MatteApplyMode::AddLayerAbove,
        composition_id: Some("comp-main".to_string()),
        page_id: Some("page-1".to_string()),
        target_layer_id: Some("layer-subject".to_string()),
        created_layer_id: Some("layer-subject-cutout".to_string()),
        revision: Some(5),
    };
    add_above_res.validate().expect("valid AddLayerAbove result");

    // Adversarial: unknown fields rejected.
    let mut obj = encoded.as_object().cloned().expect("result object");
    obj.insert("unexpected".to_string(), json!(1));
    assert!(
        serde_json::from_value::<MatteSegmentResult>(Value::Object(obj)).is_err(),
        "MatteSegmentResult must deny unknown fields"
    );

    // Adversarial: invalid dimensions (zero or exceeding MAX_CANVAS_DIMENSION).
    let mut zero_w = replace_res.clone();
    zero_w.width = 0;
    assert!(zero_w.validate().is_err());

    let mut huge_h = replace_res.clone();
    huge_h.height = MAX_CANVAS_DIMENSION + 1;
    assert!(huge_h.validate().is_err());

    // Adversarial: invalid sha256 (wrong length or uppercase).
    let mut bad_sha = replace_res.clone();
    bad_sha.sha256 = "ABC".to_string();
    assert!(bad_sha.validate().is_err());

    let mut upper_sha = replace_res.clone();
    upper_sha.sha256 = "A".repeat(64);
    assert!(upper_sha.validate().is_err());

    // Adversarial: path traversal in relative_path.
    let mut traversal = replace_res.clone();
    traversal.relative_path = "../escape.png".to_string();
    assert!(traversal.validate().is_err());

    // Adversarial: ReplaceLayerAsset missing target_layer_id, AddLayerAbove missing created_layer_id.
    let mut missing_target = replace_res.clone();
    missing_target.target_layer_id = None;
    assert!(missing_target.validate().is_err());

    let mut missing_created = add_above_res;
    missing_created.created_layer_id = None;
    assert!(missing_created.validate().is_err());
}

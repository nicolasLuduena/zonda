//! Frozen acceptance tests for Issue #137 (`zonda-proto` `ImageGenRequest`, `ImageGenPlacement`,
//! `ImageGenResult` serde roundtrips, default optional fields, strict unknown-field rejection, and
//! adversarial parameter/bounds validation).

use serde_json::{Value, json};
use zonda_doc::MAX_CANVAS_DIMENSION;
use zonda_proto::{
    ImageGenPlacement, ImageGenRequest, ImageGenResult, MAX_IMAGE_GEN_ASPECT_RATIO_BYTES,
    MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES, MAX_IMAGE_GEN_PROMPT_BYTES,
    MAX_IMAGE_GEN_REFERENCE_ASSETS, ProtoError,
};

#[test]
fn image_gen_proto_constants_serde_roundtrip_defaults_and_deny_unknown_fields() {
    assert_eq!(MAX_IMAGE_GEN_PROMPT_BYTES, 8 * 1024);
    assert_eq!(MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES, 4 * 1024);
    assert_eq!(MAX_IMAGE_GEN_REFERENCE_ASSETS, 8);
    assert_eq!(MAX_IMAGE_GEN_ASPECT_RATIO_BYTES, 32);

    // Full request roundtrip with explicit dimensions, references, seed, and placement.
    let full_req = ImageGenRequest {
        tool_id: Some("user.cloud.image-gen".to_string()),
        prompt: "Editorial product hero shot with warm studio key light".to_string(),
        negative_prompt: Some("watermark, blurry text".to_string()),
        width: Some(1080),
        height: Some(1350),
        aspect_ratio: None,
        seed: Some(42_137),
        reference_asset_ids: vec!["media-ref-1".to_string(), "media-ref-2".to_string()],
        placement: Some(ImageGenPlacement {
            deliverable_id: "deliv-hero".to_string(),
            page_index: 2,
            layer_name: Some("Generated Backdrop".to_string()),
        }),
    };
    full_req.validate().expect("full ImageGenRequest must validate");

    let encoded_req = serde_json::to_value(&full_req).expect("serialize ImageGenRequest");
    let decoded_req: ImageGenRequest =
        serde_json::from_value(encoded_req.clone()).expect("deserialize ImageGenRequest");
    assert_eq!(decoded_req, full_req);

    // Minimal request defaults optional fields cleanly.
    let minimal_req: ImageGenRequest = serde_json::from_value(json!({
        "prompt": "Minimal warm ceramic still life"
    }))
    .expect("minimal ImageGenRequest must deserialize");
    assert_eq!(minimal_req.tool_id, None);
    assert_eq!(minimal_req.negative_prompt, None);
    assert_eq!(minimal_req.width, None);
    assert_eq!(minimal_req.height, None);
    assert_eq!(minimal_req.aspect_ratio, None);
    assert_eq!(minimal_req.seed, None);
    assert!(minimal_req.reference_asset_ids.is_empty());
    assert_eq!(minimal_req.placement, None);
    minimal_req
        .validate()
        .expect("minimal ImageGenRequest must validate");

    // ImageGenPlacement defaults `page_index` to 0 and `layer_name` to None.
    let minimal_placement: ImageGenPlacement = serde_json::from_value(json!({
        "deliverable_id": "deliv-main"
    }))
    .expect("minimal ImageGenPlacement must deserialize");
    assert_eq!(minimal_placement.deliverable_id, "deliv-main");
    assert_eq!(minimal_placement.page_index, 0);
    assert_eq!(minimal_placement.layer_name, None);
    minimal_placement
        .validate()
        .expect("minimal ImageGenPlacement must validate");

    // ImageGenResult roundtrips both with and without Layer placement metadata.
    let placed_result = ImageGenResult {
        job_id: "mjob-0001".to_string(),
        tool_id: "user.cloud.image-gen".to_string(),
        asset_id: "media-gen-0001".to_string(),
        relative_path: "assets/gen-0001.png".to_string(),
        width: 1080,
        height: 1350,
        sha256: "a".repeat(64),
        layer_id: Some("layer-gen-0001".to_string()),
        deliverable_id: Some("deliv-hero".to_string()),
        page_id: Some("page-1".to_string()),
        revision: Some(3),
    };
    let placed_val = serde_json::to_value(&placed_result).expect("serialize ImageGenResult");
    let decoded_placed: ImageGenResult =
        serde_json::from_value(placed_val.clone()).expect("deserialize placed ImageGenResult");
    assert_eq!(decoded_placed, placed_result);

    let unplaced_result = ImageGenResult {
        job_id: "mjob-0002".to_string(),
        tool_id: "user.local.image-gen".to_string(),
        asset_id: "media-gen-0002".to_string(),
        relative_path: "assets/gen-0002.webp".to_string(),
        width: 512,
        height: 512,
        sha256: "b".repeat(64),
        layer_id: None,
        deliverable_id: None,
        page_id: None,
        revision: None,
    };
    let unplaced_val = serde_json::to_value(&unplaced_result).expect("serialize unplaced result");
    let decoded_unplaced: ImageGenResult =
        serde_json::from_value(unplaced_val).expect("deserialize unplaced ImageGenResult");
    assert_eq!(decoded_unplaced, unplaced_result);

    // Strict `deny_unknown_fields` on all three protocol structs.
    let mut bad_req = encoded_req;
    bad_req
        .as_object_mut()
        .expect("req object")
        .insert("unexpected_field".to_string(), json!(true));
    assert!(
        serde_json::from_value::<ImageGenRequest>(bad_req).is_err(),
        "ImageGenRequest must reject unknown JSON fields"
    );

    let bad_placement = json!({
        "deliverable_id": "deliv-main",
        "page_index": 0,
        "extra_flag": "smuggled"
    });
    assert!(
        serde_json::from_value::<ImageGenPlacement>(bad_placement).is_err(),
        "ImageGenPlacement must reject unknown JSON fields"
    );

    let mut bad_result = placed_val;
    bad_result
        .as_object_mut()
        .expect("result object")
        .insert("secret_token".to_string(), Value::String("nope".to_string()));
    assert!(
        serde_json::from_value::<ImageGenResult>(bad_result).is_err(),
        "ImageGenResult must reject unknown JSON fields"
    );
}

fn base_request(prompt: &str) -> ImageGenRequest {
    ImageGenRequest {
        tool_id: None,
        prompt: prompt.to_string(),
        negative_prompt: None,
        width: None,
        height: None,
        aspect_ratio: None,
        seed: None,
        reference_asset_ids: Vec::new(),
        placement: None,
    }
}

#[test]
fn image_gen_request_and_placement_validation_rejects_malformed_bounds_and_hostile_inputs() {
    // 1. Prompt bounds & control-char guards.
    for bad_prompt in ["", "   ", "\t\n\r", "prompt\0with-nul"] {
        let err: ProtoError = base_request(bad_prompt)
            .validate()
            .expect_err("empty/whitespace/NUL prompt must fail validation");
        let _ = err.to_string();
    }

    let exact_max_prompt = "a".repeat(MAX_IMAGE_GEN_PROMPT_BYTES);
    base_request(&exact_max_prompt)
        .validate()
        .expect("prompt at exact MAX_IMAGE_GEN_PROMPT_BYTES must validate");

    let oversized_prompt = "a".repeat(MAX_IMAGE_GEN_PROMPT_BYTES + 1);
    assert!(
        base_request(&oversized_prompt).validate().is_err(),
        "prompt exceeding MAX_IMAGE_GEN_PROMPT_BYTES must be rejected"
    );

    // 2. Negative prompt bounds & NUL guard.
    let mut exact_neg = base_request("valid prompt");
    exact_neg.negative_prompt = Some("n".repeat(MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES));
    exact_neg
        .validate()
        .expect("negative_prompt at exact MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES must validate");

    let mut oversized_neg = base_request("valid prompt");
    oversized_neg.negative_prompt = Some("n".repeat(MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES + 1));
    assert!(
        oversized_neg.validate().is_err(),
        "negative_prompt exceeding MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES must be rejected"
    );

    let mut nul_neg = base_request("valid prompt");
    nul_neg.negative_prompt = Some("bad\0neg".to_string());
    assert!(
        nul_neg.validate().is_err(),
        "negative_prompt containing NUL must be rejected"
    );

    // 3. Pixel dimensions: must be paired and within 1..=MAX_CANVAS_DIMENSION.
    for (w, h) in [
        (Some(1), Some(1)),
        (Some(1024), Some(1024)),
        (Some(MAX_CANVAS_DIMENSION), Some(MAX_CANVAS_DIMENSION)),
    ] {
        let mut req = base_request("valid dimensions");
        req.width = w;
        req.height = h;
        req.validate()
            .unwrap_or_else(|e| panic!("dimensions ({w:?}, {h:?}) must validate: {e}"));
    }

    for (w, h) in [
        (Some(0), Some(512)),
        (Some(512), Some(0)),
        (Some(0), Some(0)),
        (Some(MAX_CANVAS_DIMENSION + 1), Some(512)),
        (Some(512), Some(MAX_CANVAS_DIMENSION + 1)),
        (Some(512), None),
        (None, Some(512)),
    ] {
        let mut req = base_request("invalid dimensions");
        req.width = w;
        req.height = h;
        assert!(
            req.validate().is_err(),
            "malformed dimensions ({w:?}, {h:?}) must be rejected"
        );
    }

    // 4. Aspect ratio validation.
    for good_ratio in ["1:1", "4:5", "9:16", "16:9", "3:2", "21:9"] {
        let mut req = base_request("valid aspect ratio");
        req.aspect_ratio = Some(good_ratio.to_string());
        req.validate()
            .unwrap_or_else(|e| panic!("aspect_ratio `{good_ratio}` must validate: {e}"));
    }
    let oversized_ratio = format!("{}:1", "9".repeat(MAX_IMAGE_GEN_ASPECT_RATIO_BYTES));
    for bad_ratio in [
        "",
        "   ",
        "0:1",
        "1:0",
        "-16:9",
        "16/9",
        "square",
        "16:9:1",
        "16:9\0",
        oversized_ratio.as_str(),
    ] {
        let mut req = base_request("invalid aspect ratio");
        req.aspect_ratio = Some(bad_ratio.to_string());
        assert!(
            req.validate().is_err(),
            "malformed aspect_ratio `{bad_ratio:?}` must be rejected"
        );
    }

    // 5. Optional tool_id validation.
    let mut valid_tool = base_request("valid tool id");
    valid_tool.tool_id = Some("user.image.local_v1".to_string());
    valid_tool
        .validate()
        .expect("valid tool_id must pass validation");
    for bad_tool in ["", "   ", "../evil", "bad/tool", "bad tool", "tool\0nul"] {
        let mut req = base_request("invalid tool id");
        req.tool_id = Some(bad_tool.to_string());
        assert!(
            req.validate().is_err(),
            "invalid tool_id `{bad_tool:?}` must be rejected"
        );
    }

    // 6. Reference Smart Media asset IDs: bounded count and valid identifiers.
    let mut max_refs = base_request("valid refs");
    max_refs.reference_asset_ids = (0..MAX_IMAGE_GEN_REFERENCE_ASSETS)
        .map(|i| format!("media-ref-{i}"))
        .collect();
    max_refs
        .validate()
        .expect("MAX_IMAGE_GEN_REFERENCE_ASSETS valid IDs must validate");

    let mut too_many_refs = base_request("too many refs");
    too_many_refs.reference_asset_ids = (0..=MAX_IMAGE_GEN_REFERENCE_ASSETS)
        .map(|i| format!("media-ref-{i}"))
        .collect();
    assert!(
        too_many_refs.validate().is_err(),
        "more than MAX_IMAGE_GEN_REFERENCE_ASSETS must be rejected"
    );

    for bad_ref in ["", "   ", "../etc/passwd", "assets/escape.png", "ref\0nul"] {
        let mut req = base_request("bad ref id");
        req.reference_asset_ids = vec![bad_ref.to_string()];
        assert!(
            req.validate().is_err(),
            "invalid reference_asset_id `{bad_ref:?}` must be rejected"
        );
    }

    // 7. ImageGenPlacement validation (deliverable_id + layer_name).
    for bad_deliverable in ["", "   ", "../escape", "deliv/bad", "deliv\0nul"] {
        let bad_placement = ImageGenPlacement {
            deliverable_id: bad_deliverable.to_string(),
            page_index: 0,
            layer_name: None,
        };
        assert!(
            bad_placement.validate().is_err(),
            "invalid placement.deliverable_id `{bad_deliverable:?}` must be rejected"
        );
        let mut req = base_request("bad placement");
        req.placement = Some(bad_placement);
        assert!(
            req.validate().is_err(),
            "request with invalid placement must be rejected"
        );
    }

    for bad_layer_name in ["", "   ", "layer\0nul"] {
        let bad_placement = ImageGenPlacement {
            deliverable_id: "deliv-main".to_string(),
            page_index: 0,
            layer_name: Some(bad_layer_name.to_string()),
        };
        assert!(
            bad_placement.validate().is_err(),
            "invalid placement.layer_name `{bad_layer_name:?}` must be rejected"
        );
    }
}

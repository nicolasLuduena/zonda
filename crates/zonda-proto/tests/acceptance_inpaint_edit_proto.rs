//! Frozen acceptance tests for Issue #141 (`zonda-proto` typed `inpaint_edit` request/mask/result
//! contract, bounds, serde strictness, mode derivation, and adversarial validation).

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use zonda_proto::{
    InpaintApplyMode, InpaintBrushStroke, InpaintEditRequest, InpaintEditResult, InpaintMask,
    InpaintMode, MAX_INPAINT_BRUSH_STROKES, MAX_INPAINT_MASK_RECTS, MAX_INPAINT_PROMPT_BYTES,
    MAX_INPAINT_STROKE_POINTS, NormalizedMaskPoint, NormalizedMaskRect, ProtoError,
};

fn assert_serde_strict<T>(value: T)
where
    T: Serialize + DeserializeOwned + Clone + std::fmt::Debug + PartialEq,
{
    let encoded = serde_json::to_value(&value).expect("serialize value");
    let decoded: T = serde_json::from_value(encoded.clone()).expect("deserialize value");
    assert_eq!(decoded, value);
    let _ = format!("{value:?}");
    assert_eq!(value.clone(), value);

    let mut obj = encoded
        .as_object()
        .cloned()
        .expect("value must serialize as a JSON object");
    obj.insert("unexpected_extra_field".to_string(), json!(true));
    assert!(
        serde_json::from_value::<T>(Value::Object(obj)).is_err(),
        "type `{}` must enforce deny_unknown_fields",
        std::any::type_name::<T>()
    );
}

fn valid_rect() -> NormalizedMaskRect {
    NormalizedMaskRect {
        x: 0.1,
        y: 0.2,
        width: 0.4,
        height: 0.3,
    }
}

fn valid_stroke() -> InpaintBrushStroke {
    InpaintBrushStroke {
        points: vec![
            NormalizedMaskPoint { x: 0.2, y: 0.25 },
            NormalizedMaskPoint { x: 0.5, y: 0.75 },
        ],
        radius: 0.05,
    }
}

#[test]
fn inpaint_enums_constants_and_serde_roundtrip_contract() {
    const {
        assert!(MAX_INPAINT_PROMPT_BYTES == 4_096);
        assert!(MAX_INPAINT_MASK_RECTS >= 16);
        assert!(MAX_INPAINT_BRUSH_STROKES >= 64);
        assert!(MAX_INPAINT_STROKE_POINTS >= 256);
    }

    assert_eq!(InpaintMode::Erase.as_str(), "erase");
    assert_eq!(InpaintMode::Inpaint.as_str(), "inpaint");
    assert_eq!(
        serde_json::to_value(InpaintMode::Erase).expect("ser erase"),
        json!("erase")
    );
    assert_eq!(
        serde_json::to_value(InpaintMode::Inpaint).expect("ser inpaint"),
        json!("inpaint")
    );

    assert_eq!(InpaintApplyMode::default(), InpaintApplyMode::ImportOnly);
    assert_eq!(
        serde_json::to_value(InpaintApplyMode::ImportOnly).expect("ser import_only"),
        json!("import_only")
    );
    assert_eq!(
        serde_json::to_value(InpaintApplyMode::ReplaceLayerAsset).expect("ser replace"),
        json!("replace_layer_asset")
    );
    assert_eq!(
        serde_json::to_value(InpaintApplyMode::AddLayerAbove).expect("ser add_above"),
        json!("add_layer_above")
    );

    assert_serde_strict(valid_rect());
    assert_serde_strict(NormalizedMaskPoint { x: 0.0, y: 1.0 });
    assert_serde_strict(valid_stroke());
    assert_serde_strict(InpaintMask::NormalizedRects {
        rects: vec![valid_rect()],
    });
    assert_serde_strict(InpaintMask::BrushStrokes {
        strokes: vec![valid_stroke()],
    });
    assert_serde_strict(InpaintMask::CacheMaskPath {
        path: ".zonda/cache/inpaint_masks/custom_mask.png".to_string(),
    });

    let full_req = InpaintEditRequest {
        asset_id: Some("media-hero".to_string()),
        composition_id: Some("comp-main".to_string()),
        page_id: Some("page-1".to_string()),
        layer_id: Some("layer-hero".to_string()),
        tool_id: Some("mock.inpaint.local".to_string()),
        mask: InpaintMask::NormalizedRects {
            rects: vec![valid_rect()],
        },
        prompt: Some("replace logo with clean matte ceramic texture".to_string()),
        seed: Some(42),
        apply_mode: InpaintApplyMode::ReplaceLayerAsset,
    };
    full_req.validate().expect("full request must validate");
    assert_serde_strict(full_req);

    // Default apply_mode when omitted from JSON is ImportOnly.
    let minimal: InpaintEditRequest = serde_json::from_value(json!({
        "asset_id": "media-hero",
        "mask": {
            "kind": "normalized_rects",
            "rects": [{ "x": 0.25, "y": 0.25, "width": 0.5, "height": 0.5 }]
        }
    }))
    .expect("minimal JSON request");
    minimal.validate().expect("minimal request valid");
    assert_eq!(minimal.apply_mode, InpaintApplyMode::ImportOnly);
    assert_eq!(minimal.effective_mode(), InpaintMode::Erase);
    assert_eq!(minimal.normalized_prompt(), None);

    let result = InpaintEditResult {
        job_id: "mjob-1".to_string(),
        tool_id: "mock.inpaint.local".to_string(),
        mode: InpaintMode::Inpaint,
        source_asset_id: "media-hero".to_string(),
        apply_mode: InpaintApplyMode::ReplaceLayerAsset,
        output_asset_id: Some("media-edited-1".to_string()),
        output_relative_path: Some("assets/media-edited-1.png".to_string()),
        applied_layer_id: Some("layer-hero".to_string()),
    };
    assert_serde_strict(result);
}

#[test]
fn effective_mode_and_normalized_prompt_distinguish_erase_and_inpaint() {
    let make_req = |prompt: Option<&str>| InpaintEditRequest {
        asset_id: Some("media-1".to_string()),
        composition_id: None,
        page_id: None,
        layer_id: None,
        tool_id: None,
        mask: InpaintMask::NormalizedRects {
            rects: vec![valid_rect()],
        },
        prompt: prompt.map(ToOwned::to_owned),
        seed: None,
        apply_mode: InpaintApplyMode::ImportOnly,
    };

    for empty_prompt in [None, Some(""), Some("   "), Some("\t\n  ")] {
        let req = make_req(empty_prompt);
        req.validate().expect("empty/whitespace prompt valid");
        assert_eq!(
            req.normalized_prompt(),
            None,
            "prompt `{empty_prompt:?}` must normalize to None"
        );
        assert_eq!(
            req.effective_mode(),
            InpaintMode::Erase,
            "prompt `{empty_prompt:?}` must signal InpaintMode::Erase"
        );
    }

    let filled = make_req(Some("  warm sunlit oak desk  "));
    filled.validate().expect("trimmed prompt valid");
    assert_eq!(filled.normalized_prompt(), Some("warm sunlit oak desk"));
    assert_eq!(filled.effective_mode(), InpaintMode::Inpaint);

    // Exact boundary at MAX_INPAINT_PROMPT_BYTES passes.
    let max_prompt = "a".repeat(MAX_INPAINT_PROMPT_BYTES);
    let boundary_req = make_req(Some(&max_prompt));
    boundary_req
        .validate()
        .expect("MAX_INPAINT_PROMPT_BYTES prompt must validate");
    assert_eq!(boundary_req.effective_mode(), InpaintMode::Inpaint);
}

#[test]
fn adversarial_mask_rects_reject_out_of_bounds_non_finite_zero_size_and_overflow() {
    // Exact boundary rect [0.0, 0.0, 1.0, 1.0] and [0.25, 0.25, 0.75, 0.75] must pass.
    for ok_rect in [
        NormalizedMaskRect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        },
        NormalizedMaskRect {
            x: 0.25,
            y: 0.25,
            width: 0.75,
            height: 0.75,
        },
    ] {
        ok_rect.validate().expect("boundary rect must be valid");
    }

    let bad_rects = [
        NormalizedMaskRect {
            x: -0.01,
            y: 0.0,
            width: 0.5,
            height: 0.5,
        },
        NormalizedMaskRect {
            x: 0.0,
            y: -0.01,
            width: 0.5,
            height: 0.5,
        },
        NormalizedMaskRect {
            x: 1.01,
            y: 0.0,
            width: 0.1,
            height: 0.1,
        },
        NormalizedMaskRect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.5,
        },
        NormalizedMaskRect {
            x: 0.0,
            y: 0.0,
            width: 0.5,
            height: 0.0,
        },
        NormalizedMaskRect {
            x: 0.0,
            y: 0.0,
            width: -0.2,
            height: 0.5,
        },
        NormalizedMaskRect {
            x: 0.6,
            y: 0.0,
            width: 0.5,
            height: 0.5,
        },
        NormalizedMaskRect {
            x: 0.0,
            y: 0.7,
            width: 0.5,
            height: 0.4,
        },
        NormalizedMaskRect {
            x: f32::NAN,
            y: 0.0,
            width: 0.5,
            height: 0.5,
        },
        NormalizedMaskRect {
            x: 0.0,
            y: f32::INFINITY,
            width: 0.5,
            height: 0.5,
        },
        NormalizedMaskRect {
            x: 0.0,
            y: 0.0,
            width: f32::NEG_INFINITY,
            height: 0.5,
        },
        NormalizedMaskRect {
            x: 0.0,
            y: 0.0,
            width: 0.5,
            height: f32::NAN,
        },
    ];
    for rect in bad_rects {
        let err = match rect.validate() {
            Err(err) => err,
            Ok(()) => panic!("invalid rect must be rejected: {rect:?}"),
        };
        assert!(matches!(err, ProtoError::InvalidField { .. }));
    }

    // Empty rects list or exceeding MAX_INPAINT_MASK_RECTS must fail.
    assert!(
        InpaintMask::NormalizedRects { rects: Vec::new() }
            .validate()
            .is_err()
    );
    assert!(
        InpaintMask::NormalizedRects {
            rects: vec![valid_rect(); MAX_INPAINT_MASK_RECTS + 1],
        }
        .validate()
        .is_err()
    );
}

#[test]
fn adversarial_brush_strokes_and_cache_mask_paths_are_rejected() {
    // Empty strokes or empty points list.
    assert!(
        InpaintMask::BrushStrokes {
            strokes: Vec::new()
        }
        .validate()
        .is_err()
    );
    assert!(
        InpaintBrushStroke {
            points: Vec::new(),
            radius: 0.05,
        }
        .validate()
        .is_err()
    );

    // Invalid brush radii: <= 0, > 1, NaN, Inf.
    for bad_radius in [0.0, -0.05, 1.01, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(
            InpaintBrushStroke {
                points: vec![NormalizedMaskPoint { x: 0.5, y: 0.5 }],
                radius: bad_radius,
            }
            .validate()
            .is_err(),
            "bad radius `{bad_radius}` must be rejected"
        );
    }

    // Invalid point coordinates.
    for bad_pt in [
        NormalizedMaskPoint { x: -0.001, y: 0.5 },
        NormalizedMaskPoint { x: 1.001, y: 0.5 },
        NormalizedMaskPoint { x: 0.5, y: -0.1 },
        NormalizedMaskPoint { x: 0.5, y: 1.5 },
        NormalizedMaskPoint { x: f32::NAN, y: 0.5 },
        NormalizedMaskPoint {
            x: 0.5,
            y: f32::INFINITY,
        },
    ] {
        assert!(
            bad_pt.validate().is_err(),
            "bad point `{bad_pt:?}` must be rejected"
        );
    }

    // Exceeding stroke count or point count limits.
    assert!(
        InpaintMask::BrushStrokes {
            strokes: vec![valid_stroke(); MAX_INPAINT_BRUSH_STROKES + 1],
        }
        .validate()
        .is_err()
    );
    assert!(
        InpaintBrushStroke {
            points: vec![NormalizedMaskPoint { x: 0.5, y: 0.5 }; MAX_INPAINT_STROKE_POINTS + 1],
            radius: 0.05,
        }
        .validate()
        .is_err()
    );

    // CacheMaskPath strict `.zonda/cache/**/*.png` validation.
    for valid_path in [
        ".zonda/cache/mask.png",
        ".zonda/cache/inpaint_masks/job-123.png",
    ] {
        InpaintMask::CacheMaskPath {
            path: valid_path.to_string(),
        }
        .validate()
        .unwrap_or_else(|e| panic!("valid cache mask path `{valid_path}` rejected: {e}"));
    }

    for bad_path in [
        "",
        "   ",
        "/etc/passwd.png",
        "/tmp/mask.png",
        "assets/hero.png",
        "zonda.json",
        ".zonda/cache/",
        ".zonda/cache/.png",
        ".zonda/cache/mask.jpg",
        ".zonda/cache/mask.webp",
        ".zonda/cache/../../../etc/passwd.png",
        ".zonda/cache/sub/../../assets/hero.png",
        "..\\.zonda\\cache\\mask.png",
        ".zonda/cache/mask\0.png",
        ".zonda/history.db",
        "C:\\temp\\mask.png",
    ] {
        assert!(
            InpaintMask::CacheMaskPath {
                path: bad_path.to_string(),
            }
            .validate()
            .is_err(),
            "hostile cache mask path `{bad_path:?}` must be rejected"
        );
    }
}

#[test]
fn adversarial_inpaint_edit_request_targets_prompts_and_apply_modes_are_validated() {
    // Missing both asset_id and layer_id must fail.
    let no_target = InpaintEditRequest {
        asset_id: None,
        composition_id: None,
        page_id: None,
        layer_id: None,
        tool_id: None,
        mask: InpaintMask::NormalizedRects {
            rects: vec![valid_rect()],
        },
        prompt: None,
        seed: None,
        apply_mode: InpaintApplyMode::ImportOnly,
    };
    assert!(no_target.validate().is_err());

    // ReplaceLayerAsset and AddLayerAbove require layer_id.
    for mode in [
        InpaintApplyMode::ReplaceLayerAsset,
        InpaintApplyMode::AddLayerAbove,
    ] {
        let missing_layer = InpaintEditRequest {
            asset_id: Some("media-hero".to_string()),
            composition_id: Some("comp-1".to_string()),
            page_id: Some("page-1".to_string()),
            layer_id: None,
            tool_id: None,
            mask: InpaintMask::NormalizedRects {
                rects: vec![valid_rect()],
            },
            prompt: None,
            seed: None,
            apply_mode: mode,
        };
        assert!(
            missing_layer.validate().is_err(),
            "apply_mode `{mode:?}` without layer_id must be rejected"
        );
    }

    // layer_id alone (without explicit asset_id) is valid so zondad resolves the Image Layer's media_id.
    let layer_only = InpaintEditRequest {
        asset_id: None,
        composition_id: Some("comp-1".to_string()),
        page_id: Some("page-1".to_string()),
        layer_id: Some("layer-hero".to_string()),
        tool_id: None,
        mask: InpaintMask::NormalizedRects {
            rects: vec![valid_rect()],
        },
        prompt: None,
        seed: None,
        apply_mode: InpaintApplyMode::ReplaceLayerAsset,
    };
    layer_only
        .validate()
        .expect("layer_id target with ReplaceLayerAsset must validate");

    // Oversized prompt (> MAX_INPAINT_PROMPT_BYTES) and NUL bytes rejected.
    let too_long = InpaintEditRequest {
        asset_id: Some("media-hero".to_string()),
        composition_id: None,
        page_id: None,
        layer_id: None,
        tool_id: None,
        mask: InpaintMask::NormalizedRects {
            rects: vec![valid_rect()],
        },
        prompt: Some("x".repeat(MAX_INPAINT_PROMPT_BYTES + 1)),
        seed: None,
        apply_mode: InpaintApplyMode::ImportOnly,
    };
    assert!(too_long.validate().is_err());

    let nul_prompt = InpaintEditRequest {
        prompt: Some("clean\0background".to_string()),
        ..too_long.clone()
    };
    assert!(nul_prompt.validate().is_err());

    // Hostile tool_id values rejected; dotted plugin IDs accepted.
    for bad_tool in ["", "   ", "../evil", "tool/slash", "tool\0nul", "bad tool"] {
        let req = InpaintEditRequest {
            tool_id: Some(bad_tool.to_string()),
            prompt: None,
            ..too_long.clone()
        };
        assert!(
            req.validate().is_err(),
            "hostile tool_id `{bad_tool:?}` must be rejected"
        );
    }
}

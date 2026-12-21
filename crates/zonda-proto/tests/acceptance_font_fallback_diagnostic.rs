//! Frozen acceptance tests for Issue #169 (`font_fallback` diagnostic wire contract):
//! - `{ "kind": "font_fallback", "layer_id", "requested", "resolved" }` parses, validates, and
//!   round-trips byte-for-byte as a `LayoutDiagnostic`.
//! - Unknown fields, missing fields, and empty or oversized names are rejected.

use serde_json::{Value, json};
use zonda_doc::MAX_FONT_FAMILY_BYTES;
use zonda_proto::{LayoutDiagnostic, LayoutDiagnosticReport};

fn fallback_json(layer_id: &str, requested: &str, resolved: &str) -> Value {
    json!({
        "kind": "font_fallback",
        "layer_id": layer_id,
        "requested": requested,
        "resolved": resolved,
    })
}

fn parse(value: Value) -> LayoutDiagnostic {
    serde_json::from_value(value.clone())
        .unwrap_or_else(|err| panic!("`{value}` must parse as a LayoutDiagnostic: {err}"))
}

#[test]
fn font_fallback_diagnostic_parses_validates_and_round_trips_in_a_report() {
    let wire = fallback_json("layer-title", "Inter", "Liberation Sans");
    let diag = parse(wire.clone());
    assert_eq!(diag.layer_id(), "layer-title");
    diag.validate().expect("well-formed font_fallback validates");
    assert_eq!(
        serde_json::to_value(&diag).expect("serialize font_fallback"),
        wire,
        "font_fallback must serialize to exactly the documented fields"
    );

    let report = LayoutDiagnosticReport {
        canvas_width: 1080,
        canvas_height: 1080,
        diagnostics: vec![diag],
        truncated: false,
        total_count: 1,
    };
    report.validate().expect("report with font_fallback validates");
}

#[test]
fn adversarial_font_fallback_rejects_malformed_and_unbounded_payloads() {
    // Anchor: the well-formed payload is accepted, so the rejections below are meaningful.
    parse(fallback_json("layer-title", "Inter", "Liberation Sans"))
        .validate()
        .expect("anchor font_fallback validates");

    for missing in ["layer_id", "requested", "resolved"] {
        let mut wire = fallback_json("layer-title", "Inter", "Liberation Sans");
        wire.as_object_mut().expect("object").remove(missing);
        assert!(
            serde_json::from_value::<LayoutDiagnostic>(wire).is_err(),
            "font_fallback without `{missing}` must be rejected"
        );
    }
    let mut extra = fallback_json("layer-title", "Inter", "Liberation Sans");
    extra["font_path"] = json!("/usr/share/fonts/secret.ttf");
    assert!(
        serde_json::from_value::<LayoutDiagnostic>(extra).is_err(),
        "font_fallback with an unknown field must be rejected"
    );

    let oversized = "F".repeat(MAX_FONT_FAMILY_BYTES + 1);
    for (label, wire) in [
        ("empty layer_id", fallback_json("", "Inter", "Liberation Sans")),
        ("empty requested", fallback_json("layer-title", "", "Liberation Sans")),
        ("empty resolved", fallback_json("layer-title", "Inter", "")),
        (
            "oversized requested",
            fallback_json("layer-title", &oversized, "Liberation Sans"),
        ),
    ] {
        assert!(
            parse(wire).validate().is_err(),
            "font_fallback with {label} must fail validation"
        );
    }
}

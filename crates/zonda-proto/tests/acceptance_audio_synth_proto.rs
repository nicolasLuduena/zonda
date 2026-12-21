//! Frozen acceptance tests for Issue #139 (`zonda-proto` `AudioSynthRequest` and
//! `AudioSynthResult` typed contract, generic BCP-47 language validation, bounded UTF-8 text,
//! strict `docs/*.md` Copy Doc path guards, mutual exclusivity, finite speed bounds, exact
//! `zonda-time::Ticks` placement invariants, and bounded JSON decoding).

use serde_json::{Value, json};
use zonda_doc::MAX_COPY_DOC_BYTES;
use zonda_proto::{
    AudioSynthRequest, AudioSynthResult, MAX_AUDIO_SYNTH_SPEED, MAX_AUDIO_SYNTH_TEXT_BYTES,
    MAX_AUDIO_SYNTH_VOICE_ID_BYTES, MIN_AUDIO_SYNTH_SPEED, ProtoError, ProtoParseLimits,
};
use zonda_time::Ticks;

fn inline_request(text: &str, language: &str) -> AudioSynthRequest {
    AudioSynthRequest {
        text: Some(text.to_string()),
        copy_doc_path: None,
        language: language.to_string(),
        tool_id: None,
        voice_id: None,
        speed: None,
        deliverable_id: None,
        track_id: None,
        timeline_start_ticks: None,
    }
}

fn copy_doc_request(path: &str, language: &str) -> AudioSynthRequest {
    AudioSynthRequest {
        text: None,
        copy_doc_path: Some(path.to_string()),
        language: language.to_string(),
        tool_id: Some("user.tts.piper".to_string()),
        voice_id: Some("narrator-warm".to_string()),
        speed: Some(1.0),
        deliverable_id: Some("deliv-reel".to_string()),
        track_id: Some("track-voiceover".to_string()),
        timeline_start_ticks: Some(Ticks::from_millis(500).expect("500ms")),
    }
}

#[test]
fn audio_synth_constants_and_valid_requests_roundtrip_strictly() {
    const {
        assert!(MAX_AUDIO_SYNTH_TEXT_BYTES > 0);
        assert!(MAX_AUDIO_SYNTH_TEXT_BYTES <= MAX_COPY_DOC_BYTES);
        assert!(MAX_AUDIO_SYNTH_VOICE_ID_BYTES >= 32);
        assert!(MIN_AUDIO_SYNTH_SPEED > 0.0);
        assert!(MAX_AUDIO_SYNTH_SPEED > MIN_AUDIO_SYNTH_SPEED);
    }
    assert_eq!(MAX_AUDIO_SYNTH_TEXT_BYTES, 64 * 1024);
    assert_eq!(MAX_AUDIO_SYNTH_VOICE_ID_BYTES, 128);
    assert!((MIN_AUDIO_SYNTH_SPEED - 0.25).abs() < f32::EPSILON);
    assert!((MAX_AUDIO_SYNTH_SPEED - 4.0).abs() < f32::EPSILON);

    // 1. Generic BCP-47 language tags (well beyond EN/ES) validate and roundtrip cleanly.
    for tag in [
        "en",
        "en-US",
        "es",
        "es-419",
        "ja",
        "fr-CA",
        "pt-BR",
        "zh-Hans-CN",
        "ar",
        "de-DE",
    ] {
        let req = inline_request("Hello Zonda! ¡Hola! こんにちは", tag);
        req.validate()
            .unwrap_or_else(|err| panic!("valid BCP-47 tag `{tag}` must pass: {err}"));

        let encoded = serde_json::to_vec(&req).expect("serialize AudioSynthRequest");
        let decoded =
            AudioSynthRequest::from_json_bytes(&encoded).expect("decode AudioSynthRequest");
        assert_eq!(decoded, req);
    }

    // 2. Copy Doc source + full optional timeline placement + exact integer Ticks.
    let full = copy_doc_request("docs/es/voiceover.md", "es-419");
    full.validate().expect("full Copy Doc request validates");
    let full_json = serde_json::to_value(&full).expect("serialize full request");
    assert!(
        full_json.get("text").is_none(),
        "omitted optional text must be skipped during serialization: {full_json}"
    );
    assert_eq!(full_json["copy_doc_path"], "docs/es/voiceover.md");
    assert_eq!(full_json["language"], "es-419");
    assert_eq!(full_json["tool_id"], "user.tts.piper");
    assert_eq!(full_json["voice_id"], "narrator-warm");
    assert_eq!(
        full_json["timeline_start_ticks"],
        Ticks::from_millis(500).expect("500ms").as_i64()
    );
    let parsed_full =
        AudioSynthRequest::from_json_str(&serde_json::to_string(&full).expect("to_string"))
            .expect("from_json_str full");
    assert_eq!(parsed_full, full);

    // 3. Exact boundary values for text length, voice_id length, speed, and zero start tick.
    let mut boundary = inline_request(&"a".repeat(MAX_AUDIO_SYNTH_TEXT_BYTES), "en");
    boundary.voice_id = Some("v".repeat(MAX_AUDIO_SYNTH_VOICE_ID_BYTES));
    boundary.speed = Some(MIN_AUDIO_SYNTH_SPEED);
    boundary.deliverable_id = Some("deliv-1".to_string());
    boundary.timeline_start_ticks = Some(Ticks::ZERO);
    boundary
        .validate()
        .expect("min speed and max text/voice bounds must pass");

    boundary.speed = Some(MAX_AUDIO_SYNTH_SPEED);
    boundary.validate().expect("max speed bound must pass");

    // Deliverable without explicit track_id or timeline_start_ticks is valid (defaults to 0 / auto track).
    let mut deliv_only = inline_request("Voiceover line", "pt-BR");
    deliv_only.deliverable_id = Some("deliv-reel".to_string());
    deliv_only
        .validate()
        .expect("deliverable_id alone without track_id/start_ticks must pass");
}

#[test]
fn audio_synth_request_rejects_mutual_exclusivity_bounds_traversal_and_invalid_placement() {
    // 1. Mutual exclusivity: neither `text` nor `copy_doc_path`, or both set.
    let neither = AudioSynthRequest {
        text: None,
        copy_doc_path: None,
        language: "en".to_string(),
        tool_id: None,
        voice_id: None,
        speed: None,
        deliverable_id: None,
        track_id: None,
        timeline_start_ticks: None,
    };
    assert!(
        neither.validate().is_err(),
        "request with neither text nor copy_doc_path must fail"
    );

    let both = AudioSynthRequest {
        text: Some("Inline voiceover".to_string()),
        copy_doc_path: Some("docs/script.md".to_string()),
        language: "en".to_string(),
        tool_id: None,
        voice_id: None,
        speed: None,
        deliverable_id: None,
        track_id: None,
        timeline_start_ticks: None,
    };
    assert!(
        both.validate().is_err(),
        "request with both text and copy_doc_path must fail"
    );

    // 2. Empty, whitespace-only, NUL-containing, or oversized inline text rejected.
    for bad_text in ["", "   \n\t  ", "hello\0world"] {
        assert!(
            inline_request(bad_text, "en").validate().is_err(),
            "invalid inline text `{bad_text:?}` must fail"
        );
    }
    let oversized_text = "x".repeat(MAX_AUDIO_SYNTH_TEXT_BYTES + 1);
    assert!(
        inline_request(&oversized_text, "en").validate().is_err(),
        "inline text exceeding MAX_AUDIO_SYNTH_TEXT_BYTES must fail"
    );

    // 3. Invalid BCP-47 language tags rejected.
    for bad_lang in [
        "",
        "   ",
        "123",
        "en_US",
        "en/es",
        "en\0",
        "a",
        "-en",
        "en-",
        "en--US",
        "not a tag",
    ] {
        assert!(
            inline_request("Hello", bad_lang).validate().is_err(),
            "invalid BCP-47 tag `{bad_lang:?}` must fail"
        );
    }

    // 4. Copy Doc path traversal, symlinks/outside docs/, backslashes, dotfiles, non-.md rejected.
    for bad_path in [
        "",
        "../secret.md",
        "docs/../zonda.json",
        "docs/../../etc/passwd",
        "docs/./script.md",
        "docs\\script.md",
        "/etc/passwd",
        "/docs/script.md",
        "assets/script.md",
        "zonda.json",
        "docs/.hidden.md",
        "docs/.md",
        "docs/script.txt",
        "docs/script.wav",
        "docs/sub//script.md",
        "docs/script\0.md",
    ] {
        let mut req = inline_request("tmp", "en");
        req.text = None;
        req.copy_doc_path = Some(bad_path.to_string());
        assert!(
            req.validate().is_err(),
            "unsafe copy_doc_path `{bad_path:?}` must fail"
        );
    }

    // 5. Out-of-bounds or non-finite speed rejected.
    for bad_speed in [
        0.0_f32,
        -1.0,
        0.24,
        4.01,
        10.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        let mut req = inline_request("Hello", "en");
        req.speed = Some(bad_speed);
        assert!(
            req.validate().is_err(),
            "invalid speed `{bad_speed:?}` must fail"
        );
    }

    // 6. Invalid voice_id and tool_id rejected.
    let too_long_voice = "v".repeat(MAX_AUDIO_SYNTH_VOICE_ID_BYTES + 1);
    for bad_voice in [
        "",
        "   ",
        "../voice",
        "voices/en",
        "voices\\en",
        "voice\0id",
        "voice\nid",
        too_long_voice.as_str(),
    ] {
        let mut req = inline_request("Hello", "en");
        req.voice_id = Some(bad_voice.to_string());
        assert!(
            req.validate().is_err(),
            "invalid voice_id `{bad_voice:?}` must fail"
        );
    }
    for bad_tool in ["", "   ", "../evil", "a/b", "a\\b", "tool\0id"] {
        let mut req = inline_request("Hello", "en");
        req.tool_id = Some(bad_tool.to_string());
        assert!(
            req.validate().is_err(),
            "invalid tool_id `{bad_tool:?}` must fail"
        );
    }

    // 7. Timeline placement consistency: track_id and timeline_start_ticks require deliverable_id,
    //    and timeline_start_ticks must be non-negative.
    let mut track_without_deliv = inline_request("Hello", "en");
    track_without_deliv.track_id = Some("track-vo".to_string());
    assert!(
        track_without_deliv.validate().is_err(),
        "track_id without deliverable_id must fail"
    );

    let mut start_without_deliv = inline_request("Hello", "en");
    start_without_deliv.timeline_start_ticks = Some(Ticks::ZERO);
    assert!(
        start_without_deliv.validate().is_err(),
        "timeline_start_ticks without deliverable_id must fail"
    );

    let mut negative_start = inline_request("Hello", "en");
    negative_start.deliverable_id = Some("deliv-1".to_string());
    negative_start.timeline_start_ticks = Some(Ticks::new(-1));
    assert!(
        negative_start.validate().is_err(),
        "negative timeline_start_ticks must fail"
    );

    let mut bad_deliv = inline_request("Hello", "en");
    bad_deliv.deliverable_id = Some("../escape".to_string());
    assert!(bad_deliv.validate().is_err());

    let mut bad_track = inline_request("Hello", "en");
    bad_track.deliverable_id = Some("deliv-1".to_string());
    bad_track.track_id = Some("../escape".to_string());
    assert!(bad_track.validate().is_err());
}

#[test]
fn audio_synth_request_and_result_enforce_strict_serde_exact_ticks_and_parse_limits() {
    // 1. Floating-point timeline_start_ticks must be rejected at decode time (exact integer ticks only).
    let float_ticks = json!({
        "text": "Hello",
        "language": "en",
        "deliverable_id": "deliv-1",
        "timeline_start_ticks": 1.5
    });
    assert!(
        AudioSynthRequest::from_json_bytes(&serde_json::to_vec(&float_ticks).expect("to_vec"))
            .is_err(),
        "float timeline_start_ticks must be rejected"
    );

    // 2. Unknown fields rejected strictly (`deny_unknown_fields`).
    let unknown_field = json!({
        "text": "Hello",
        "language": "en",
        "injected_shell": "rm -rf /"
    });
    assert!(
        AudioSynthRequest::from_json_bytes(&serde_json::to_vec(&unknown_field).expect("to_vec"))
            .is_err(),
        "AudioSynthRequest must deny unknown fields"
    );

    // 3. Pre-decode payload size & depth bounds enforced before serde allocation.
    let limits = ProtoParseLimits {
        max_bytes: 128,
        max_depth: 8,
        max_commands: 16,
    };
    let oversized_json = format!(r#"{{"text":"{}","language":"en"}}"#, "a".repeat(256));
    assert!(matches!(
        AudioSynthRequest::from_json_bytes_with_limits(oversized_json.as_bytes(), limits),
        Err(ProtoError::PayloadTooLarge { .. })
    ));

    let deep_json = format!("{}{}", "[".repeat(16), "]".repeat(16));
    assert!(matches!(
        AudioSynthRequest::from_json_bytes_with_limits(deep_json.as_bytes(), limits),
        Err(ProtoError::NestingTooDeep { .. })
    ));

    // 4. `AudioSynthResult` roundtrips with exact Ticks, skips None placement fields, and validates bounds.
    let result_without_placement = AudioSynthResult {
        job_id: "media-job-1".to_string(),
        tool_id: "user.tts.local".to_string(),
        asset_id: "gen-tts-1".to_string(),
        relative_path: "assets/gen-tts-1.wav".to_string(),
        duration_ticks: Ticks::from_millis(750).expect("750ms"),
        deliverable_id: None,
        composition_id: None,
        track_id: None,
        clip_id: None,
    };
    result_without_placement
        .validate()
        .expect("result without placement validates");
    let val_no_place: Value =
        serde_json::to_value(&result_without_placement).expect("serialize result");
    assert!(val_no_place.get("deliverable_id").is_none());
    assert!(val_no_place.get("composition_id").is_none());
    assert!(val_no_place.get("track_id").is_none());
    assert!(val_no_place.get("clip_id").is_none());
    assert_eq!(
        val_no_place["duration_ticks"],
        Ticks::from_millis(750).expect("750ms").as_i64()
    );
    let rt_no_place: AudioSynthResult =
        serde_json::from_value(val_no_place).expect("deserialize result");
    assert_eq!(rt_no_place, result_without_placement);

    let result_with_placement = AudioSynthResult {
        job_id: "media-job-2".to_string(),
        tool_id: "user.tts.cloud".to_string(),
        asset_id: "gen-tts-2".to_string(),
        relative_path: "assets/gen-tts-2.mp3".to_string(),
        duration_ticks: Ticks::from_seconds(2).expect("2s"),
        deliverable_id: Some("deliv-video".to_string()),
        composition_id: Some("comp-video".to_string()),
        track_id: Some("track-voiceover".to_string()),
        clip_id: Some("clip-vo-1".to_string()),
    };
    result_with_placement
        .validate()
        .expect("result with placement validates");
    let mut with_unknown = serde_json::to_value(&result_with_placement).expect("serialize");
    with_unknown["extra"] = json!(true);
    assert!(
        serde_json::from_value::<AudioSynthResult>(with_unknown).is_err(),
        "AudioSynthResult must deny unknown fields"
    );

    // Zero/negative duration or traversal relative_path fails AudioSynthResult::validate().
    let mut zero_dur = result_without_placement.clone();
    zero_dur.duration_ticks = Ticks::ZERO;
    assert!(zero_dur.validate().is_err());

    let mut neg_dur = result_without_placement.clone();
    neg_dur.duration_ticks = Ticks::new(-100);
    assert!(neg_dur.validate().is_err());

    let mut bad_rel = result_without_placement;
    bad_rel.relative_path = "../outside.wav".to_string();
    assert!(bad_rel.validate().is_err());
}

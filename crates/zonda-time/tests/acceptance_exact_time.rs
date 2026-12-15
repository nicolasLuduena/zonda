use zonda_time::{FrameRate, Rational, TICKS_PER_SECOND, Ticks, TimeError, TimeRange};

#[test]
fn supported_frame_rates_have_exact_integer_ticks_with_zero_drift() {
    assert_eq!(TICKS_PER_SECOND, 705_600_000);

    for (fps, expected_tpf) in [
        (FrameRate::FPS_24, TICKS_PER_SECOND / 24),
        (FrameRate::FPS_30, TICKS_PER_SECOND / 30),
        (FrameRate::FPS_60, TICKS_PER_SECOND / 60),
        (FrameRate::FPS_120, TICKS_PER_SECOND / 120),
    ] {
        let tpf = fps.ticks_per_frame().expect("exact ticks per frame");
        assert_eq!(tpf, Ticks::new(expected_tpf));
        assert_eq!(
            TICKS_PER_SECOND % i64::from(fps.num),
            0,
            "ticks per second must divide evenly by {fps:?}"
        );

        // Zero drift over 100_000 incremental frame additions vs direct multiplication.
        let mut accumulated = Ticks::ZERO;
        for frame in 0..100_000_i64 {
            assert_eq!(
                fps.frame_to_ticks(frame).expect("frame_to_ticks"),
                accumulated,
                "drift detected at frame {frame} for {fps:?}"
            );
            assert_eq!(
                fps.ticks_to_frame_exact(accumulated)
                    .expect("ticks_to_frame_exact"),
                Some(frame)
            );
            assert_eq!(
                fps.ticks_to_frame_floor(accumulated)
                    .expect("ticks_to_frame_floor"),
                frame
            );
            accumulated = accumulated.checked_add(tpf).expect("no overflow");
        }

        // Exact 24-hour calculation (86_400 seconds * fps frames) without drift or overflow.
        let frames_24h = 86_400_i64 * i64::from(fps.num);
        let ticks_24h = fps.frame_to_ticks(frames_24h).expect("24h ticks");
        assert_eq!(ticks_24h, Ticks::from_seconds(86_400).expect("24h seconds"));
        assert_eq!(
            fps.ticks_to_frame_exact(ticks_24h)
                .expect("24h exact frame"),
            Some(frames_24h)
        );
    }
}

#[test]
fn sub_frame_ticks_floor_and_exact_conversions_behave_deterministically() {
    let fps = FrameRate::FPS_30;
    let tpf = fps.ticks_per_frame().expect("30fps tpf");
    let mid_frame = Ticks::new(tpf.as_i64() + tpf.as_i64() / 2);

    assert_eq!(fps.ticks_to_frame_floor(mid_frame).expect("floor"), 1);
    assert_eq!(fps.ticks_to_frame_exact(mid_frame).expect("exact"), None);

    // Negative ticks floor toward -infinity (Euclidean floor).
    let neg_half = Ticks::new(-1);
    assert_eq!(fps.ticks_to_frame_floor(neg_half).expect("neg floor"), -1);
    assert_eq!(fps.ticks_to_frame_exact(neg_half).expect("neg exact"), None);

    let neg_one_frame = Ticks::new(-tpf.as_i64());
    assert_eq!(
        fps.ticks_to_frame_exact(neg_one_frame)
            .expect("neg exact -1"),
        Some(-1)
    );
}

#[test]
fn rational_and_time_base_arithmetic_is_exact_and_normalized() {
    let half = Rational::new(2, 4).expect("2/4");
    assert_eq!(half.num(), 1);
    assert_eq!(half.den(), 2);

    let neg = Rational::new(3, -6).expect("3/-6");
    assert_eq!(neg.num(), -1);
    assert_eq!(neg.den(), 2);

    let sum = half.checked_add(neg).expect("1/2 + (-1/2)");
    assert_eq!(sum, Rational::ZERO);

    // 1 second at 2x playback rate = 2 seconds; at 1/2x = 0.5 seconds.
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let double = one_sec
        .checked_mul_rational(Rational::new(2, 1).expect("2/1"))
        .expect("2x");
    assert_eq!(double, Ticks::from_seconds(2).expect("2s"));

    let half_sec = one_sec.checked_mul_rational(half).expect("0.5x");
    assert_eq!(half_sec, Ticks::from_millis(500).expect("500ms"));

    // Exact FFmpeg 90 kHz / 15360 Hz MP4 time_base roundtrip.
    let frame_15 = FrameRate::FPS_30.frame_to_ticks(15).expect("frame 15");
    let pts_90k = frame_15.to_time_base(1, 90_000).expect("to 90kHz");
    assert_eq!(pts_90k, 45_000);
    let back = Ticks::from_time_base(pts_90k, 1, 90_000).expect("from 90kHz");
    assert_eq!(back, frame_15);

    let pts_15360 = frame_15.to_time_base(1, 15_360).expect("to 15360Hz");
    assert_eq!(pts_15360, 7_680);
    assert_eq!(
        Ticks::from_time_base(pts_15360, 1, 15_360).expect("from 15360Hz"),
        frame_15
    );
}

#[test]
fn time_range_half_open_operations_and_serialization_are_exact() {
    let r1 = TimeRange::from_start_duration(
        Ticks::from_millis(100).expect("100ms"),
        Ticks::from_millis(400).expect("400ms"),
    )
    .expect("r1");
    assert_eq!(r1.start, Ticks::from_millis(100).expect("100ms"));
    assert_eq!(r1.end, Ticks::from_millis(500).expect("500ms"));
    assert_eq!(
        r1.duration().expect("dur"),
        Ticks::from_millis(400).expect("400ms")
    );
    assert!(!r1.is_empty());

    // Half-open [start, end): start is inside, end is outside.
    assert!(r1.contains(r1.start));
    assert!(!r1.contains(r1.end));

    // Adjacent ranges [100, 500) and [500, 900) do NOT intersect.
    let r2 = TimeRange::new(r1.end, Ticks::from_millis(900).expect("900ms")).expect("r2");
    assert!(!r1.intersects(r2));
    assert_eq!(r1.intersection(r2), None);

    // Overlapping ranges [100, 500) and [300, 700) intersect on [300, 500).
    let r3 = TimeRange::new(
        Ticks::from_millis(300).expect("300ms"),
        Ticks::from_millis(700).expect("700ms"),
    )
    .expect("r3");
    assert!(r1.intersects(r3));
    assert_eq!(
        r1.intersection(r3),
        Some(
            TimeRange::new(
                Ticks::from_millis(300).expect("300ms"),
                Ticks::from_millis(500).expect("500ms"),
            )
            .expect("overlap")
        )
    );

    let shifted = r1.shift(Ticks::from_millis(50).expect("50ms")).expect("shift");
    assert_eq!(shifted.start, Ticks::from_millis(150).expect("150ms"));
    assert_eq!(shifted.end, Ticks::from_millis(550).expect("550ms"));

    assert_eq!(r1.clamp(Ticks::ZERO), r1.start);
    assert_eq!(r1.clamp(Ticks::from_seconds(10).expect("10s")), r1.end);

    // JSON roundtrip preserves exact integer values.
    let json = serde_json::to_string(&r1).expect("serialize range");
    let decoded: TimeRange = serde_json::from_str(&json).expect("deserialize range");
    assert_eq!(decoded, r1);
}

#[test]
fn adversarial_invalid_denominators_ranges_and_overflows_return_errors_without_panicking() {
    assert!(matches!(Rational::new(1, 0), Err(TimeError::ZeroDenominator)));
    assert!(matches!(
        Rational::ONE.checked_div(Rational::ZERO),
        Err(TimeError::ZeroDenominator)
    ));
    assert!(matches!(
        FrameRate::new(0, 1),
        Err(TimeError::NonPositiveFrameRate { num: 0, den: 1 })
    ));
    assert!(matches!(
        FrameRate::new(30, 0),
        Err(TimeError::NonPositiveFrameRate { num: 30, den: 0 })
    ));
    assert!(matches!(
        TimeRange::new(Ticks::new(10), Ticks::new(5)),
        Err(TimeError::InvalidRange { .. })
    ));
    assert!(matches!(
        TimeRange::from_start_duration(Ticks::ZERO, Ticks::new(-1)),
        Err(TimeError::NegativeDuration { .. })
    ));
    assert!(matches!(
        Ticks::new(i64::MAX).checked_add(Ticks::new(1)),
        Err(TimeError::Overflow)
    ));
    assert!(matches!(
        Ticks::new(i64::MIN).checked_sub(Ticks::new(1)),
        Err(TimeError::Overflow)
    ));
    assert!(matches!(
        Ticks::from_seconds(i64::MAX),
        Err(TimeError::Overflow)
    ));
    assert!(matches!(
        FrameRate::FPS_60.frame_to_ticks(i64::MAX),
        Err(TimeError::Overflow)
    ));
    assert!(matches!(
        Ticks::from_time_base(1, 1, 0),
        Err(TimeError::ZeroDenominator)
    ));
}

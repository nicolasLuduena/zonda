//! Ticket #182: `Ticks::from_time_base` only accepts a strictly positive time base, as FFmpeg
//! defines one. Valid time bases keep their exact results.

use zonda_time::{TICKS_PER_SECOND, Ticks, TimeError};

const PTS_VALUES: [i64; 7] = [i64::MIN, -90_000, -1, 0, 1, 90_000, i64::MAX];

#[test]
fn zero_and_negative_numerators_are_refused_for_every_pts() {
    for pts in PTS_VALUES {
        for tb_num in [0, -1, -1_001, i64::MIN] {
            for tb_den in [1, 30_000, 90_000, i64::MAX] {
                let result = Ticks::from_time_base(pts, tb_num, tb_den);
                assert!(
                    result.is_err(),
                    "{pts} * {tb_num}/{tb_den} must be refused, got {result:?}"
                );
            }
        }
    }
}

#[test]
fn negative_denominators_are_refused_for_every_pts() {
    for pts in PTS_VALUES {
        for tb_num in [1, 1_001, i64::MAX] {
            for tb_den in [-1, -90_000, i64::MIN] {
                let result = Ticks::from_time_base(pts, tb_num, tb_den);
                assert!(
                    result.is_err(),
                    "{pts} * {tb_num}/{tb_den} must be refused, got {result:?}"
                );
            }
        }
    }
}

#[test]
fn two_negative_signs_do_not_cancel_into_a_valid_time_base() {
    for pts in PTS_VALUES {
        for tb_num in [0, -1, -1_001, i64::MIN] {
            for tb_den in [-1, -90_000, i64::MIN] {
                let result = Ticks::from_time_base(pts, tb_num, tb_den);
                assert!(
                    result.is_err(),
                    "{pts} * {tb_num}/{tb_den} must be refused, got {result:?}"
                );
            }
        }
    }
}

#[test]
fn a_zero_denominator_stays_zero_denominator_for_every_numerator() {
    for pts in PTS_VALUES {
        for tb_num in [i64::MIN, -1, 0, 1, i64::MAX] {
            assert_eq!(
                Ticks::from_time_base(pts, tb_num, 0),
                Err(TimeError::ZeroDenominator),
                "{pts} * {tb_num}/0"
            );
        }
    }
}

#[test]
fn positive_time_bases_keep_their_exact_results() {
    for (pts, tb_num, tb_den, expected) in [
        (0, 1, 90_000, 0),
        (0, i64::MAX, i64::MAX, 0),
        (1, 1, 1, TICKS_PER_SECOND),
        (45_000, 1, 90_000, TICKS_PER_SECOND / 2),
        // A negative pts stays valid: only the time base must be positive.
        (-45_000, 1, 90_000, -(TICKS_PER_SECOND / 2)),
        // The time base does not have to be in lowest terms.
        (45_000, 7, 630_000, TICKS_PER_SECOND / 2),
        // 29.97 fps: one frame of 1001/30000 s is exactly 23_543_520 ticks.
        (1, 1_001, 30_000, 23_543_520),
        // The smallest valid numerator and the largest valid denominator.
        (i64::MAX, 1, i64::MAX, TICKS_PER_SECOND),
        // Rounds to the nearest tick: 705_600_000 / 11 = 64_145_454.54…
        (1, 1, 11, 64_145_455),
        // 705_600_000 / 13 = 54_276_923.07…
        (1, 1, 13, 54_276_923),
    ] {
        assert_eq!(
            Ticks::from_time_base(pts, tb_num, tb_den),
            Ok(Ticks::new(expected)),
            "{pts} * {tb_num}/{tb_den}"
        );
    }

    // Too large for i64 ticks is still an overflow, not a refused time base.
    assert_eq!(
        Ticks::from_time_base(i64::MAX, 1, 1),
        Err(TimeError::Overflow)
    );
}

#[test]
fn time_bases_that_divide_into_whole_ticks_roundtrip_with_to_time_base() {
    for (tb_num, tb_den) in [(1, 90_000), (1_001, 30_000), (1, 48_000)] {
        for pts in [-90_000, -1, 0, 1, 15, 123_456] {
            let ticks = Ticks::from_time_base(pts, tb_num, tb_den).expect("positive time base");
            assert_eq!(
                ticks.to_time_base(tb_num, tb_den),
                Ok(pts),
                "{pts} * {tb_num}/{tb_den}"
            );
        }
    }
}

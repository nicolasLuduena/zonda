"""Unit tests for one-to-one flash-to-beep A/V sync pairing in sync_probe.py."""

from __future__ import annotations

import pathlib
import sys
import unittest

sys.dont_write_bytecode = True
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import sync_probe

MS = 1_000_000


def _flashes(*times_ms: float) -> list[dict[str, object]]:
    return [
        {"shown_ns": int(round(t * MS)), "frame": idx + 1, "mean_luma": 200.0}
        for idx, t in enumerate(times_ms)
    ]


def _beeps(*times_ms: float) -> list[int]:
    return [int(round(t * MS)) for t in times_ms]


class SyncProbePairingTests(unittest.TestCase):
    def test_healthy_one_to_one_passes(self) -> None:
        res = sync_probe.match_flashes_and_beeps(
            _flashes(1000, 1500, 2000),
            _beeps(1003, 1498, 2004),
        )
        self.assertTrue(res["complete"])
        self.assertEqual(res["flash_count"], 3)
        self.assertEqual(res["beep_count"], 3)
        self.assertEqual(res["matched_count"], 3)
        self.assertEqual(res["unpaired_flashes"], 0)
        self.assertEqual(res["unpaired_beeps"], 0)
        self.assertEqual(res["offsets_ms"], [3.0, -2.0, 4.0])
        self.assertEqual(res["max_abs_ms"], 4.0)
        self.assertIsNone(sync_probe.validate_sync(res, max_ms=10.0))

    def test_dropped_middle_beep_is_caught(self) -> None:
        # Three flashes spaced 350ms apart (< 400ms window), middle beep dropped.
        # One-to-one pairing must pair flash 0->beep 0 and flash 2->beep 1, leaving flash 1 unpaired.
        res = sync_probe.match_flashes_and_beeps(
            _flashes(1000, 1350, 1700),
            _beeps(1004, 1703),
            window_ms=400.0,
        )
        self.assertFalse(res["complete"])
        self.assertEqual(res["flash_count"], 3)
        self.assertEqual(res["beep_count"], 2)
        self.assertEqual(res["matched_count"], 2)
        self.assertEqual(res["unpaired_flashes"], 1)
        self.assertEqual(res["unpaired_beeps"], 0)
        self.assertIsNotNone(res["pairs"][0]["beep_ns"])
        self.assertIsNone(res["pairs"][1]["beep_ns"])
        self.assertIsNotNone(res["pairs"][2]["beep_ns"])
        self.assertEqual(res["offsets_ms"], [4.0, 3.0])

        err = sync_probe.validate_sync(res, max_ms=10.0)
        self.assertIsNotNone(err)
        self.assertIn("flashes=3", err)
        self.assertIn("beeps=2", err)

    def test_dropped_beep_never_reuses_neighbour_beep(self) -> None:
        # Two closely-spaced flashes with only a single beep between them.
        # Previously, nearest-neighbour matching reused the same beep for both flashes
        # and falsely reported matched_count=2, max_abs_ms=4.0.
        res = sync_probe.match_flashes_and_beeps(
            _flashes(1000, 1008),
            _beeps(1004),
            window_ms=400.0,
        )
        self.assertFalse(res["complete"])
        self.assertEqual(res["matched_count"], 1)
        self.assertEqual(res["unpaired_flashes"], 1)
        paired_beeps = [p["beep_ns"] for p in res["pairs"] if p["beep_ns"] is not None]
        self.assertEqual(len(paired_beeps), 1)
        self.assertEqual(len(set(paired_beeps)), 1)
        self.assertIsNotNone(sync_probe.validate_sync(res, max_ms=10.0))

    def test_dropped_first_or_last_beep_is_caught(self) -> None:
        res_first = sync_probe.match_flashes_and_beeps(
            _flashes(1000, 1500, 2000),
            _beeps(1502, 2001),
        )
        self.assertIsNone(res_first["pairs"][0]["beep_ns"])
        self.assertEqual(res_first["matched_count"], 2)
        self.assertIsNotNone(sync_probe.validate_sync(res_first, max_ms=10.0))

        res_last = sync_probe.match_flashes_and_beeps(
            _flashes(1000, 1500, 2000),
            _beeps(1002, 1501),
        )
        self.assertIsNone(res_last["pairs"][2]["beep_ns"])
        self.assertEqual(res_last["matched_count"], 2)
        self.assertIsNotNone(sync_probe.validate_sync(res_last, max_ms=10.0))

    def test_extra_spurious_beep_is_caught(self) -> None:
        res = sync_probe.match_flashes_and_beeps(
            _flashes(1000, 1500),
            _beeps(1002, 1250, 1503),
        )
        self.assertFalse(res["complete"])
        self.assertEqual(res["matched_count"], 2)
        self.assertEqual(res["unpaired_flashes"], 0)
        self.assertEqual(res["unpaired_beeps"], 1)
        self.assertEqual(res["unpaired_beeps_ns"], [1250 * MS])
        self.assertIsNotNone(sync_probe.validate_sync(res, max_ms=10.0))

    def test_offset_over_limit_fails(self) -> None:
        res = sync_probe.match_flashes_and_beeps(
            _flashes(1000, 1500),
            _beeps(1003, 1515),
        )
        self.assertTrue(res["complete"])
        self.assertEqual(res["max_abs_ms"], 15.0)
        err = sync_probe.validate_sync(res, max_ms=10.0)
        self.assertIsNotNone(err)
        self.assertIn("15.00 ms", err)

    def test_empty_or_out_of_window_fails(self) -> None:
        res_empty = sync_probe.match_flashes_and_beeps([], [])
        self.assertFalse(res_empty["complete"])
        self.assertIsNotNone(sync_probe.validate_sync(res_empty, max_ms=10.0))

        res_far = sync_probe.match_flashes_and_beeps(_flashes(1000), _beeps(2000), window_ms=400.0)
        self.assertEqual(res_far["matched_count"], 0)
        self.assertEqual(res_far["unpaired_flashes"], 1)
        self.assertEqual(res_far["unpaired_beeps"], 1)
        self.assertIsNotNone(sync_probe.validate_sync(res_far, max_ms=10.0))


if __name__ == "__main__":
    unittest.main()

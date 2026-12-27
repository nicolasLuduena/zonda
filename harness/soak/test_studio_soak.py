"""Unit tests for `harness/soak/studio_soak.py` metric parsing and flatness evaluation."""

import unittest

from daemon import Problem
from studio_soak import evaluate_soak_samples, parse_drm_memory_kib


def _sample(elapsed_s: float, **overrides) -> dict:
    base = {
        "minute": round(elapsed_s / 60.0, 2),
        "elapsed_s": elapsed_s,
        "ui_rss_mib": 170.0,
        "ui_anon_mib": 60.0,
        "ui_fds": 50,
        "ui_drm_vram_mib": 400.0,
        "ui_drm_gtt_mib": 100.0,
        "ui_drm_total_mib": 500.0,
        "ui_drm_clients": 6,
        "daemon_rss_mib": 160.0,
        "daemon_anon_mib": 70.0,
        "daemon_fds": 17,
        "daemon_drm_vram_mib": 0.0,
        "daemon_drm_gtt_mib": 0.0,
        "daemon_drm_total_mib": 0.0,
        "play_toggles": 10,
        "scrubs": 5,
        "ui_shots": 4,
        "ui_frame_changes": 2,
        "edits": 20,
        "undos": 6,
        "redos": 6,
        "chat_turns": 8,
        "exports_mp4": 2,
        "exports_png": 2,
    }
    base.update(overrides)
    return base


class StudioSoakTests(unittest.TestCase):
    def test_parse_drm_memory_kib_units(self) -> None:
        v, g = parse_drm_memory_kib("drm-memory-vram:\t2 GiB\ndrm-memory-gtt:\t512 MiB\n")
        self.assertEqual(v, 2.0 * 1024.0 * 1024.0)
        self.assertEqual(g, 512.0 * 1024.0)

        v2, g2 = parse_drm_memory_kib("drm-memory-vram: 4096 KiB\ndrm-memory-gtt: 2048 B\n")
        self.assertEqual(v2, 4096.0)
        self.assertEqual(g2, 2.0)

    def test_evaluate_passes_flat_series(self) -> None:
        samples = [
            _sample(0.0, ui_rss_mib=160.0),
            _sample(300.0, ui_rss_mib=168.0, daemon_rss_mib=160.0),
            _sample(1800.0, ui_rss_mib=170.0, daemon_rss_mib=210.0),
            _sample(3600.0, ui_rss_mib=170.5, daemon_rss_mib=180.0),
        ]
        summary = evaluate_soak_samples(samples, 3600.0)
        self.assertEqual(summary["deltas"]["ui_rss_mib"], 2.5)
        self.assertEqual(summary["peak_deltas"]["daemon_rss_mib"], 50.0)
        self.assertEqual(summary["totals"]["ui_shots"], 4)
        self.assertEqual(summary["totals"]["ui_frame_changes"], 2)

    def test_evaluate_rejects_mid_run_peak_spike(self) -> None:
        samples = [
            _sample(0.0),
            _sample(300.0, ui_drm_total_mib=500.0),
            _sample(1800.0, ui_drm_total_mib=650.0),
            _sample(3600.0, ui_drm_total_mib=505.0),
        ]
        with self.assertRaisesRegex(Problem, "peak GPU memory grew"):
            evaluate_soak_samples(samples, 3600.0)

    def test_evaluate_rejects_zero_redos(self) -> None:
        samples = [
            _sample(0.0, redos=0),
            _sample(15.0, redos=0),
            _sample(30.0, redos=0),
        ]
        with self.assertRaisesRegex(Problem, "no redos recorded"):
            evaluate_soak_samples(samples, 30.0)

    def test_evaluate_rejects_single_steady_sample(self) -> None:
        samples = [
            _sample(0.0),
            _sample(300.0),
        ]
        with self.assertRaisesRegex(Problem, "at least 2 steady-state samples"):
            evaluate_soak_samples(samples, 3600.0)

    def test_evaluate_rejects_zero_ui_shots(self) -> None:
        samples = [
            _sample(0.0, ui_shots=0, ui_frame_changes=0),
            _sample(15.0, ui_shots=0, ui_frame_changes=0),
            _sample(30.0, ui_shots=0, ui_frame_changes=0),
        ]
        with self.assertRaisesRegex(Problem, "no live UI frame captures recorded"):
            evaluate_soak_samples(samples, 30.0)

    def test_evaluate_rejects_zero_ui_frame_changes(self) -> None:
        samples = [
            _sample(0.0, ui_shots=2, ui_frame_changes=0),
            _sample(15.0, ui_shots=2, ui_frame_changes=0),
            _sample(30.0, ui_shots=2, ui_frame_changes=0),
        ]
        with self.assertRaisesRegex(Problem, "rendered no frame changes"):
            evaluate_soak_samples(samples, 30.0)


if __name__ == "__main__":
    unittest.main()

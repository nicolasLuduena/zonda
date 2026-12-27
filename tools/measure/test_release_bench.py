#!/usr/bin/env python3
"""Deterministic unit & CLI tests for tools/measure/release-bench (no GPU timing gates; CI-safe)."""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from release_bench_lib import budgets, hardware, runners, stats  # noqa: E402


def _make_hw(hw_id: str, gpu_name: str = "AMD Radeon RX 7700S", emulated: bool = False) -> dict:
    return {
        "hardware_id": hw_id,
        "arch": "x86_64",
        "os": "Linux",
        "kernel": "7.3.10",
        "cpu_model": "AMD Ryzen 9 7940HS",
        "cpu_cores_logical": 16,
        "ram_gb": 32.0,
        "primary_gpu": {
            "name": gpu_name,
            "driver": "radv",
            "driver_info": "Mesa 26.3.1",
            "device_type": "PHYSICAL_DEVICE_TYPE_CPU" if emulated else "PHYSICAL_DEVICE_TYPE_DISCRETE_GPU",
            "vendor_id": "0x1002",
            "device_id": "0x7480",
        },
        "gpus": [],
        "gpu_emulated": emulated,
        "compositor": "sway 1.10",
    }


def _make_passing_report(hw_id: str = "x86_64-amd-ryzen-9-7940hs-amd-radeon-rx-7700s-deadbeef") -> dict:
    return {
        "schema_version": 1,
        "timestamp_utc": "2026-12-27T00:00:00Z",
        "git_sha": "abc1234",
        "git_dirty": False,
        "repeat": 3,
        "host_load_start": 0.8,
        "host_load_end": 0.9,
        "hardware": _make_hw(hw_id),
        "benchmarks": {
            "cold_start": {
                "metrics": {
                    "first_frame_ms": stats.summarize_runs([210.0, 220.0, 215.0], decimals=2),
                },
                "runs": [],
            },
            "playback_120hz": {
                "metrics": {
                    "median_ms": stats.summarize_runs([1.20, 1.25, 1.22], decimals=3),
                    "p99_ms": stats.summarize_runs([4.80, 5.10, 4.95], decimals=3),
                    "missed_cuts": stats.summarize_runs([0.0, 0.0, 0.0], decimals=0),
                },
                "runs": [],
            },
            "av_sync": {
                "metrics": {
                    "max_abs_ms": stats.summarize_runs([0.50, 0.52, 0.51], decimals=3),
                    "wrong_pictures": stats.summarize_runs([0.0, 0.0, 0.0], decimals=0),
                },
                "runs": [],
            },
            "edit_during_playback": {
                "metrics": {
                    "median_ms": stats.summarize_runs([0.90, 0.92, 0.91], decimals=3),
                    "p99_ms": stats.summarize_runs([2.40, 2.55, 2.48], decimals=3),
                    "audio_gaps": stats.summarize_runs([0.0, 0.0, 0.0], decimals=0),
                },
                "runs": [],
            },
            "scroll_timeline_1h": {
                "metrics": {
                    "median_ms": stats.summarize_runs([1.10, 1.15, 1.12], decimals=3),
                    "p99_ms": stats.summarize_runs([3.20, 3.40, 3.30], decimals=3),
                },
                "runs": [],
            },
            "scroll_chat_500": {
                "metrics": {
                    "median_ms": stats.summarize_runs([0.85, 0.88, 0.86], decimals=3),
                    "p99_ms": stats.summarize_runs([2.10, 2.25, 2.15], decimals=3),
                },
                "runs": [],
            },
            "export_10min_1080p": {
                "metrics": {
                    "elapsed_s": stats.summarize_runs([230.0, 235.0, 232.0], decimals=2),
                    "peak_rss_mb": stats.summarize_runs([1150.0, 1170.0, 1160.0], decimals=2),
                    "steady_rss_growth_mb": stats.summarize_runs([4.2, 5.1, 4.8], decimals=2),
                    "steady_rss_slope_mb_per_min": stats.summarize_runs([0.6, 0.8, 0.7], decimals=3),
                },
                "runs": [],
            },
        },
    }


class HardwareTests(unittest.TestCase):
    def test_parse_vulkaninfo_and_primary_gpu(self) -> None:
        sample = """
Devices:
========
GPU0:
    deviceName = AMD Radeon RX 7700S (RADV NAVI33)
    driverName = radv
    driverInfo = Mesa 26.3.1
    deviceType = PHYSICAL_DEVICE_TYPE_DISCRETE_GPU
    vendorID = 0x1002
    deviceID = 0x7480
GPU1:
    deviceName = llvmpipe (LLVM 19.1.0, 256 bits)
    driverName = lvp
    driverInfo = Mesa 26.3.1
    deviceType = PHYSICAL_DEVICE_TYPE_CPU
    vendorID = 0x10005
    deviceID = 0x0000
"""
        gpus = hardware.parse_vulkaninfo_summary(sample)
        self.assertEqual(len(gpus), 2)
        self.assertFalse(hardware.is_gpu_emulated(gpus[0]))
        self.assertTrue(hardware.is_gpu_emulated(gpus[1]))
        primary = hardware.pick_primary_gpu(gpus)
        self.assertEqual(primary["name"], "AMD Radeon RX 7700S (RADV NAVI33)")

    def test_hardware_id_stable_across_kernel_and_distinct_across_gpu(self) -> None:
        gpu_a = {"name": "AMD Radeon RX 7700S", "driver": "radv", "vendor_id": "0x1002", "device_id": "0x7480"}
        gpu_b = {"name": "NVIDIA RTX 4090", "driver": "nvidia", "vendor_id": "0x10de", "device_id": "0x2684"}
        id1 = hardware.build_hardware_id("x86_64", "AMD Ryzen 9 7940HS", gpu_a)
        id2 = hardware.build_hardware_id("x86_64", "AMD Ryzen 9 7940HS", gpu_a)
        id3 = hardware.build_hardware_id("x86_64", "AMD Ryzen 9 7940HS", gpu_b)
        self.assertEqual(id1, id2)
        self.assertNotEqual(id1, id3)

    def test_ci_guard(self) -> None:
        self.assertIsNone(hardware.detect_ci_environment({}))
        self.assertIsNotNone(hardware.detect_ci_environment({"CI": "true"}))
        self.assertIsNotNone(hardware.detect_ci_environment({"GITHUB_ACTIONS": "true"}))


class StatsTests(unittest.TestCase):
    def test_summarize_runs_and_agreement(self) -> None:
        tight = stats.summarize_runs([100.0, 108.0, 104.0])
        self.assertEqual(tight["median"], 104.0)
        self.assertEqual(tight["min"], 100.0)
        self.assertEqual(tight["max"], 108.0)
        self.assertAlmostEqual(tight["spread_pct"], 7.69, places=2)
        self.assertTrue(tight["agrees_within_15pct"])

        noisy = stats.summarize_runs([100.0, 130.0, 102.0])
        self.assertFalse(noisy["agrees_within_15pct"])

    def test_rss_flatness_flat_vs_leaking(self) -> None:
        # Flat steady-state memory after initial ramp
        flat_samples = [(0.0, 120.0), (10.0, 900.0)] + [(20.0 + i * 10.0, 1100.0 + (i % 3) * 2.0) for i in range(25)]
        flat = stats.analyze_rss_flatness(flat_samples)
        self.assertLessEqual(flat["steady_growth_mb"], 5.0)
        self.assertLessEqual(flat["steady_slope_mb_per_min"], 1.0)

        # Leaking memory (+20 MB/min)
        leak_samples = [(float(i * 6), 500.0 + i * 2.0) for i in range(60)]
        leak = stats.analyze_rss_flatness(leak_samples)
        self.assertGreater(leak["steady_growth_mb"], 50.0)
        self.assertGreater(leak["steady_slope_mb_per_min"], 15.0)


class BudgetsAndComparisonTests(unittest.TestCase):
    def test_passing_report_against_same_hardware_baseline(self) -> None:
        base = _make_passing_report()
        cur = _make_passing_report()
        ev = budgets.evaluate_report(cur, base, baseline_path="tools/measure/baselines/test.json")
        self.assertTrue(ev["passed"])
        self.assertEqual(ev["baseline_status"], "compared")
        self.assertEqual(ev["budget_failures"], [])
        self.assertEqual(ev["regressions"], [])

    def test_refuses_different_hardware_baseline(self) -> None:
        base = _make_passing_report("hw-machine-a")
        cur = _make_passing_report("hw-machine-b")
        ev = budgets.evaluate_report(cur, base, baseline_path="tools/measure/baselines/hw-machine-a.json")
        self.assertFalse(ev["passed"])
        self.assertEqual(ev["baseline_status"], "hardware_mismatch")
        self.assertIn("refusing to compare different hardware", ev["hardware_mismatch"])

    def test_fails_when_regression_exceeds_15_percent_even_within_budget(self) -> None:
        base = _make_passing_report()
        cur = _make_passing_report()
        # Cold start regresses from 215 ms to 260 ms (+20.9%, still < 500 ms budget -> must still fail!)
        cur["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = stats.summarize_runs([258.0, 260.0, 262.0])
        ev = budgets.evaluate_report(cur, base)
        self.assertFalse(ev["passed"])
        self.assertEqual(ev["budget_failures"], [])
        self.assertEqual(len(ev["regressions"]), 1)
        self.assertEqual(ev["regressions"][0]["benchmark"], "cold_start")

    def test_passes_within_15_percent_regression_threshold(self) -> None:
        base = _make_passing_report()
        cur = _make_passing_report()
        # +10% slower (215 -> 236.5), within budget and <= 15%
        cur["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = stats.summarize_runs([235.0, 236.5, 238.0])
        ev = budgets.evaluate_report(cur, base)
        self.assertTrue(ev["passed"])

    def test_fails_when_any_budget_broken_without_baseline(self) -> None:
        # 1. Cold start >= 500 ms
        r1 = _make_passing_report()
        r1["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = stats.summarize_runs([505.0, 510.0, 512.0])
        ev1 = budgets.evaluate_report(r1, None)
        self.assertFalse(ev1["passed"])
        self.assertEqual(ev1["baseline_status"], "no_baseline_for_hardware")
        self.assertEqual(ev1["budget_failures"][0]["benchmark"], "cold_start")

        # 2. Single missed cut in 1 of 3 runs must fail zero-tolerance counter
        r2 = _make_passing_report()
        r2["benchmarks"]["playback_120hz"]["metrics"]["missed_cuts"] = stats.summarize_runs([0.0, 1.0, 0.0], decimals=0)
        ev2 = budgets.evaluate_report(r2, None)
        self.assertFalse(ev2["passed"])
        self.assertEqual(ev2["budget_failures"][0]["metric"], "missed_cuts")

        # 3. Export memory leak breaks memory-flat budget
        r3 = _make_passing_report()
        r3["benchmarks"]["export_10min_1080p"]["metrics"]["steady_rss_growth_mb"] = stats.summarize_runs([48.0, 52.0, 50.0])
        ev3 = budgets.evaluate_report(r3, None)
        self.assertFalse(ev3["passed"])
        self.assertEqual(ev3["budget_failures"][0]["benchmark"], "export_10min_1080p")

        # 4. Markdown clearly reports unmet budgets without loosening
        md = budgets.render_markdown(r1, ev1)
        self.assertIn("Unmet Budgets (Not Loosened)", md)
        self.assertIn("FAIL (budget)", md)


class ParserTests(unittest.TestCase):
    def test_parse_player_check_bench(self) -> None:
        sample = """600 frames in 5105.751 ms, 306 uploads, 3 cuts, 4 missed refreshes, 0 late pictures, sound on, 0 underruns
missed, in refreshes since a cut: 1115 2 133 140
frame gap: p50 8.308  p95 10.296  p99 16.909  max 26.175 ms
cpu + submit: p50 1.385  p95 4.120  p99 5.240  max 7.810 ms
upload: p50 1.032  p95 3.979  p99 4.531  max 6.586 ms
0.1 s after a cut: frame gap: p50 8.338  p95 8.660  p99 8.708  max 8.708 ms
0.1 s after a cut: cpu + submit: p50 1.423  p95 5.100  p99 5.607  max 5.607 ms
"""
        parsed = runners.parse_player_check_bench(sample)
        self.assertEqual(parsed["frames"], 600)
        self.assertEqual(parsed["cuts"], 3)
        self.assertEqual(parsed["missed_refreshes"], 4)
        self.assertEqual(parsed["missed_cuts"], 1)  # only `2` is < 12 refreshes after a cut
        self.assertAlmostEqual(parsed["median_ms"], 1.385)
        self.assertAlmostEqual(parsed["p99_ms"], 5.240)
        self.assertAlmostEqual(parsed["cut_p99_ms"], 5.607)

    def test_parse_bench_frames_jsonl(self) -> None:
        raw = (
            '{"event":"meta","boot_ns":1000,"window_open_ns":2000,"frame_count":2}\n'
            '{"event":"frame","idx":0,"t_ns":3500,"work_ns":1200000,"cpu_ns":800000,"gpu_us":400,"kind":"build","has_project":false,"playing":false,"revision":0,"underruns":0}\n'
            '{"event":"frame","idx":1,"t_ns":11833,"work_ns":500000,"cpu_ns":200000,"gpu_us":300,"kind":"paint","has_project":true,"playing":true,"revision":3,"underruns":0}\n'
        )
        meta, frames = runners.parse_bench_frames_jsonl(raw)
        self.assertEqual(meta["boot_ns"], 1000)
        self.assertEqual(len(frames), 2)
        self.assertEqual(frames[1]["revision"], 3)

    def test_parse_export_bench_line(self) -> None:
        out = "BENCH frames=18000 dims=1920x1080 elapsed_ms=235510 rss_before_kb=120000 rss_after_kb=980000 peak_rss_kb=1213440 audio_samples=28800000 out=bench.mp4\n"
        parsed = runners.parse_export_bench_line(out)
        self.assertEqual(parsed["frames"], 18000)
        self.assertAlmostEqual(parsed["elapsed_s"], 235.51)
        self.assertEqual(parsed["peak_rss_kb"], 1213440)


class CliSeamTests(unittest.TestCase):
    def test_compare_only_and_ci_guard(self) -> None:
        script = str(HERE / "release-bench")
        with tempfile.TemporaryDirectory(prefix="zonda-bench-cli-") as td:
            tmp = pathlib.Path(td)
            base_path = tmp / "baseline.json"
            cur_path = tmp / "report.json"
            md_out = tmp / "out.md"
            json_out = tmp / "out.json"

            base = _make_passing_report()
            cur = _make_passing_report()
            base_path.write_text(json.dumps(base))
            cur_path.write_text(json.dumps(cur))

            # Clean pass -> rc 0
            r_ok = subprocess.run(
                [sys.executable, script, "--compare-only", str(cur_path), "--baseline", str(base_path), "--md", str(md_out), "--json", str(json_out)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(r_ok.returncode, 0, r_ok.stderr)
            self.assertTrue(md_out.is_file() and json_out.is_file())
            self.assertIn("PASS", md_out.read_text())

            # Regressed >15% -> rc 1
            cur["benchmarks"]["scroll_chat_500"]["metrics"]["p99_ms"] = stats.summarize_runs([2.60, 2.70, 2.65])
            cur_path.write_text(json.dumps(cur))
            r_reg = subprocess.run(
                [sys.executable, script, "--compare-only", str(cur_path), "--baseline", str(base_path)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(r_reg.returncode, 1)
            self.assertIn("FAIL (>15% regression)", r_reg.stdout)

            # CI guard refuses live benchmark execution -> rc 2
            ci_env = dict(os.environ)
            ci_env["CI"] = "true"
            r_ci = subprocess.run(
                [sys.executable, script, "--only", "cold_start", "--repeat", "2"],
                env=ci_env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(r_ci.returncode, 2)
            self.assertIn("refusing to run GPU timing gates in CI", r_ci.stderr)


if __name__ == "__main__":
    unittest.main()

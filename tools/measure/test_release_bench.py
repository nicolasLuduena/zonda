#!/usr/bin/env python3
"""Deterministic unit & CLI tests for tools/measure/release-bench (no GPU timing gates; CI-safe)."""

from __future__ import annotations

import importlib.machinery
import importlib.util
import json
import math
import os
import pathlib
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.dont_write_bytecode = True

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from release_bench_lib import budgets, fixtures, hardware, runners, stats  # noqa: E402


def _load_release_bench_module():
    loader = importlib.machinery.SourceFileLoader("release_bench_cli", str(HERE / "release-bench"))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    assert spec is not None
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    return mod


def _make_hw(
    hw_id: str,
    *,
    cpu_model: str = "AMD Ryzen 9 7940HS",
    gpu_name: str = "AMD Radeon RX 7700S",
    gpu_driver: str = "radv",
    emulated: bool = False,
) -> dict:
    return {
        "hardware_id": hw_id,
        "arch": "x86_64",
        "os": "Linux",
        "kernel": "7.3.10",
        "cpu_model": cpu_model,
        "cpu_cores_logical": 16,
        "ram_gb": 32.0,
        "primary_gpu": {
            "name": gpu_name,
            "driver": gpu_driver,
            "driver_info": "Mesa 26.3.1",
            "device_type": "PHYSICAL_DEVICE_TYPE_CPU" if emulated else "PHYSICAL_DEVICE_TYPE_DISCRETE_GPU",
            "vendor_id": "0x1002",
            "device_id": "0x7480",
        },
        "gpus": [],
        "gpu_emulated": emulated,
        "compositor": "sway 1.12",
    }


def _make_passing_report(hw_id: str = "x86-64-amd-ryzen-9-7940hs-amd-radeon-rx-7700s-deadbeef") -> dict:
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
                    "max_ms": stats.summarize_runs([4.10, 4.30, 4.20], decimals=3),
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

    def test_emulated_gpu_markers_cover_virtual_adapters(self) -> None:
        for name in ("Red Hat Virtio GPU", "VMware SVGA II Adapter", "QEMU Standard VGA", "Bochs Display"):
            self.assertTrue(hardware.is_gpu_emulated({"name": name, "driver": "unknown", "device_type": "UNKNOWN"}))

    def test_hardware_id_validation_and_stability(self) -> None:
        gpu_a = {"name": "AMD Radeon RX 7700S", "driver": "radv", "vendor_id": "0x1002", "device_id": "0x7480"}
        gpu_b = {"name": "NVIDIA RTX 4090", "driver": "nvidia", "vendor_id": "0x10de", "device_id": "0x2684"}
        id1 = hardware.build_hardware_id("x86_64", "AMD Ryzen 9 7940HS", gpu_a)
        id2 = hardware.build_hardware_id("x86_64", "AMD Ryzen 9 7940HS", gpu_a)
        id3 = hardware.build_hardware_id("x86_64", "AMD Ryzen 9 7940HS", gpu_b)
        self.assertEqual(id1, id2)
        self.assertNotEqual(id1, id3)
        self.assertEqual(hardware.validate_hardware_id(id1), id1)

        for bad in ("", "../evil", "../../tmp/attacker", "/etc/passwd", "a/b", "bad..id", "UPPER", "safe-id\n", None, 123, True):
            with self.assertRaises(ValueError):
                hardware.validate_hardware_id(bad)

    def test_same_hardware_validates_fields_not_just_id(self) -> None:
        hw_a = _make_hw("hw-machine-a")
        hw_b = _make_hw("hw-machine-a")
        self.assertTrue(hardware.same_hardware(hw_a, hw_b))

        # Spoofed hardware_id with different GPU or CPU or emulated flag must be rejected.
        self.assertFalse(hardware.same_hardware(hw_a, _make_hw("hw-machine-a", gpu_name="NVIDIA RTX 4090")))
        self.assertFalse(hardware.same_hardware(hw_a, _make_hw("hw-machine-a", cpu_model="Intel Core i9")))
        self.assertFalse(hardware.same_hardware(hw_a, _make_hw("hw-machine-a", emulated=True)))
        self.assertFalse(hardware.same_hardware({"hardware_id": True}, {"hardware_id": True}))

    def test_ci_guard_covers_major_ci_providers(self) -> None:
        self.assertIsNone(hardware.detect_ci_environment({}))
        for env in (
            {"CI": " true "},
            {"CI": "1"},
            {"GITHUB_ACTIONS": "true"},
            {"GITLAB_CI": "yes"},
            {"BUILDKITE": "true"},
            {"CIRCLECI": "true"},
            {"TRAVIS": "true"},
            {"TF_BUILD": "True"},
            {"JENKINS_URL": "https://ci.example.test"},
        ):
            self.assertIsNotNone(hardware.detect_ci_environment(env), f"expected CI match for {env}")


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

    def test_negative_value_spread(self) -> None:
        neg = stats.summarize_runs([-10.0, -8.0, -9.0])
        self.assertEqual(neg["median"], -9.0)
        self.assertEqual(neg["spread_abs"], 2.0)
        self.assertAlmostEqual(neg["spread_pct"], 22.22, places=2)

        const_neg = stats.summarize_runs([-5.0, -5.0, -5.0])
        self.assertEqual(const_neg["spread_pct"], 0.0)

        zero_med = stats.summarize_runs([-1.0, 0.0, 1.0])
        self.assertEqual(zero_med["spread_pct"], 100.0)

    def test_rss_flatness_flat_vs_leaking(self) -> None:
        flat_samples = [(0.0, 120.0), (10.0, 900.0)] + [(20.0 + i * 10.0, 1100.0 + (i % 3) * 2.0) for i in range(25)]
        flat = stats.analyze_rss_flatness(flat_samples)
        self.assertLessEqual(flat["steady_growth_mb"], 5.0)
        self.assertLessEqual(flat["steady_slope_mb_per_min"], 1.0)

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
        self.assertEqual(ev["baseline_gaps"], [])

        md = budgets.render_markdown(cur, ev)
        self.assertIn("215.0 ms [210.0–220.0, spread 4.7%]", md)

    def test_refuses_different_hardware_baseline(self) -> None:
        base = _make_passing_report("hw-machine-a")
        cur = _make_passing_report("hw-machine-b")
        ev = budgets.evaluate_report(cur, base, baseline_path="tools/measure/baselines/hw-machine-a.json")
        self.assertFalse(ev["passed"])
        self.assertEqual(ev["baseline_status"], "hardware_mismatch")
        self.assertIn("refusing to compare different hardware", ev["hardware_mismatch"])

    def test_fails_when_regression_exceeds_15_percent_or_zero_baseline_regresses(self) -> None:
        base = _make_passing_report()
        cur = _make_passing_report()
        cur["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = stats.summarize_runs([258.0, 260.0, 262.0])
        ev = budgets.evaluate_report(cur, base)
        self.assertFalse(ev["passed"])
        self.assertEqual(ev["budget_failures"], [])
        self.assertEqual(len(ev["regressions"]), 1)
        self.assertEqual(ev["regressions"][0]["benchmark"], "cold_start")

        # 0.0 -> >0 regression must also fail closed
        base_zero = _make_passing_report()
        cur_zero = _make_passing_report()
        base_zero["benchmarks"]["av_sync"]["metrics"]["max_abs_ms"] = stats.summarize_runs([0.0, 0.0, 0.0])
        cur_zero["benchmarks"]["av_sync"]["metrics"]["max_abs_ms"] = stats.summarize_runs([0.2, 0.2, 0.2])
        ev_zero = budgets.evaluate_report(cur_zero, base_zero)
        self.assertFalse(ev_zero["passed"])
        self.assertEqual(len(ev_zero["regressions"]), 1)

    def test_passes_within_15_percent_regression_threshold(self) -> None:
        base = _make_passing_report()
        cur = _make_passing_report()
        cur["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = stats.summarize_runs([235.0, 236.5, 238.0])
        ev = budgets.evaluate_report(cur, base)
        self.assertTrue(ev["passed"])

    def test_av_sync_and_edit_during_playback_gate_worst_case(self) -> None:
        # One bad av_sync run (32.9 ms) among 3 runs must fail budget even though median is 0.52 ms!
        r_sync = _make_passing_report()
        r_sync["benchmarks"]["av_sync"]["metrics"]["max_abs_ms"] = stats.summarize_runs([32.9, 0.52, 0.51])
        ev_sync = budgets.evaluate_report(r_sync, None)
        self.assertFalse(ev_sync["passed"])
        self.assertEqual(ev_sync["budget_failures"][0]["benchmark"], "av_sync")

        # Edit-frame spike (20 ms max_ms) must fail edit_during_playback even when p99 is 4 ms!
        r_edit = _make_passing_report()
        r_edit["benchmarks"]["edit_during_playback"]["metrics"]["max_ms"] = stats.summarize_runs([20.2, 22.1, 21.0])
        ev_edit = budgets.evaluate_report(r_edit, None)
        self.assertFalse(ev_edit["passed"])
        self.assertEqual(ev_edit["budget_failures"][0]["metric"], "max_ms")

    def test_fails_closed_on_empty_unknown_bool_nan_inf_negative_and_missing_baseline_entries(self) -> None:
        # Empty benchmarks -> FAIL
        r_empty = _make_passing_report()
        r_empty["benchmarks"] = {}
        self.assertFalse(budgets.evaluate_report(r_empty, None)["passed"])

        # Unknown benchmark key -> FAIL
        r_unk = _make_passing_report()
        r_unk["benchmarks"]["bogus_bench"] = {"metrics": {}}
        self.assertFalse(budgets.evaluate_report(r_unk, None)["passed"])

        # Bool metric (`False == 0.0`) -> FAIL
        r_bool = _make_passing_report()
        r_bool["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = False
        self.assertFalse(budgets.evaluate_report(r_bool, None)["passed"])

        # NaN and Inf -> FAIL
        for bad_num in (math.nan, math.inf, -math.inf):
            r_bad = _make_passing_report()
            r_bad["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = {"median": bad_num, "min": bad_num, "max": bad_num}
            self.assertFalse(budgets.evaluate_report(r_bad, None)["passed"])

        # Negative latency -> FAIL
        r_neg = _make_passing_report()
        r_neg["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = stats.summarize_runs([-5.0, -5.0, -5.0])
        self.assertFalse(budgets.evaluate_report(r_neg, None)["passed"])

        # Matched baseline missing a benchmark -> FAIL (baseline_incomplete, not silently skipped)
        # Even when an earlier benchmark regressed, the missing-baseline benchmark keeps `baseline_incomplete`.
        base = _make_passing_report()
        del base["benchmarks"]["scroll_chat_500"]
        cur = _make_passing_report()
        cur["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = stats.summarize_runs([260.0, 265.0, 262.0])
        ev_gap = budgets.evaluate_report(cur, base)
        self.assertFalse(ev_gap["passed"])
        self.assertEqual(ev_gap["baseline_status"], "baseline_incomplete")
        self.assertEqual(ev_gap["benchmarks"]["cold_start"]["status"], "regression_failed")
        self.assertEqual(ev_gap["benchmarks"]["scroll_chat_500"]["status"], "baseline_incomplete")
        self.assertEqual(ev_gap["baseline_gaps"][0]["benchmark"], "scroll_chat_500")
        md_gap = budgets.render_markdown(cur, ev_gap)
        self.assertIn("Missing Baseline Entries", md_gap)
        self.assertIn("FAIL (missing baseline metric)", md_gap)

    def test_non_dict_json_shapes_fail_cleanly_without_attribute_error(self) -> None:
        # Malformed report["hardware"] = [], benchmarks["cold_start"] = "corrupt", metrics = []
        r_bad = _make_passing_report()
        r_bad["hardware"] = []
        r_bad["benchmarks"]["cold_start"] = "corrupt"
        r_bad["benchmarks"]["scroll_chat_500"] = {"metrics": []}
        ev = budgets.evaluate_report(r_bad, [])  # non-dict baseline too
        self.assertFalse(ev["passed"])
        self.assertEqual(ev["baseline_status"], "hardware_mismatch")
        self.assertEqual(ev["benchmarks"]["cold_start"]["status"], "error")
        self.assertEqual(ev["benchmarks"]["scroll_chat_500"]["status"], "budget_failed")
        md = budgets.render_markdown(r_bad, ev)
        self.assertIn("ERROR: malformed benchmark entry", md)

    def test_render_markdown_handles_nonfinite_counts_partial_dicts_and_bad_spread(self) -> None:
        # Count metrics with NaN, Inf, -Inf, None, bool, or non-numeric max must not crash render_markdown.
        for bad_val in (math.nan, math.inf, -math.inf, None, False, "bad"):
            rep = _make_passing_report()
            rep["benchmarks"]["playback_120hz"]["metrics"]["missed_cuts"] = {
                "median": 0.0,
                "min": 0.0,
                "max": bad_val,
                "values": [0.0, bad_val],
            }
            rep["benchmarks"]["av_sync"]["metrics"]["wrong_pictures"] = {
                "median": 0.0,
                "min": 0.0,
                "max": bad_val,
                "values": [0.0],
            }
            rep["benchmarks"]["edit_during_playback"]["metrics"]["audio_gaps"] = {
                "median": 0.0,
                "min": 0.0,
                "max": bad_val,
                "values": [0.0],
            }
            ev = budgets.evaluate_report(rep, None)
            self.assertFalse(ev["passed"])
            md = budgets.render_markdown(rep, ev)
            self.assertIn("`missed_cuts`: n/a", md)
            self.assertIn("`wrong_pictures`: n/a", md)
            self.assertIn("`audio_gaps`: n/a", md)

        # Partial summary dict (has "median", missing "min"/"max") and non-numeric spread_pct must not crash.
        rep_partial = _make_passing_report()
        rep_partial["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = {"median": 215.0}
        rep_partial["benchmarks"]["scroll_chat_500"]["metrics"]["p99_ms"] = {
            "median": 2.15,
            "min": 2.10,
            "max": 2.25,
            "spread_pct": "corrupt",
        }
        rep_partial["benchmarks"]["scroll_timeline_1h"]["metrics"]["p99_ms"] = {
            "median": 3.30,
            "min": 3.20,
            "max": 3.40,
            "spread_pct": math.nan,
        }
        ev_partial = budgets.evaluate_report(rep_partial, None)
        md_partial = budgets.render_markdown(rep_partial, ev_partial)
        self.assertIn("`first_frame_ms`: n/a", md_partial)
        self.assertIn("`p99_ms`: 2.15 ms [2.1–2.25, spread n/a]", md_partial)
        self.assertIn("`p99_ms`: 3.3 ms [3.2–3.4, spread n/a]", md_partial)

        # Huge JSON integer (10**400 overflows float()) and null/non-numeric host_load must fail closed without raising.
        huge = 10**400
        rep_huge = _make_passing_report()
        rep_huge["host_load_start"] = None
        rep_huge["host_load_end"] = "not-a-float"
        rep_huge["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = {
            "median": huge,
            "min": huge,
            "max": huge,
            "spread_pct": huge,
        }
        ev_huge = budgets.evaluate_report(rep_huge, None)
        self.assertFalse(ev_huge["passed"])
        md_huge = budgets.render_markdown(rep_huge, ev_huge)
        self.assertIn("`n/a` / `n/a`", md_huge)
        self.assertIn("`first_frame_ms`: n/a", md_huge)

    def test_fails_when_any_budget_broken_without_baseline(self) -> None:
        r1 = _make_passing_report()
        r1["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = stats.summarize_runs([505.0, 510.0, 512.0])
        ev1 = budgets.evaluate_report(r1, None)
        self.assertFalse(ev1["passed"])
        self.assertEqual(ev1["baseline_status"], "no_baseline_for_hardware")
        self.assertEqual(ev1["budget_failures"][0]["benchmark"], "cold_start")

        r2 = _make_passing_report()
        r2["benchmarks"]["playback_120hz"]["metrics"]["missed_cuts"] = stats.summarize_runs([0.0, 1.0, 0.0], decimals=0)
        ev2 = budgets.evaluate_report(r2, None)
        self.assertFalse(ev2["passed"])
        self.assertEqual(ev2["budget_failures"][0]["metric"], "missed_cuts")

        r3 = _make_passing_report()
        r3["benchmarks"]["export_10min_1080p"]["metrics"]["steady_rss_growth_mb"] = stats.summarize_runs([48.0, 52.0, 50.0])
        ev3 = budgets.evaluate_report(r3, None)
        self.assertFalse(ev3["passed"])
        self.assertEqual(ev3["budget_failures"][0]["benchmark"], "export_10min_1080p")

        md = budgets.render_markdown(r1, ev1)
        self.assertIn("Unmet Budgets (Not Loosened)", md)
        self.assertIn("FAIL (budget)", md)


class ParserAndFixtureTests(unittest.TestCase):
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
        self.assertEqual(parsed["missed_cuts"], 1)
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

    def test_judge_av_sync_aligned_drifted_and_wrong_picture(self) -> None:
        sec = runners.TICKS_PER_SECOND
        clips = [(0.0, 20.0, 0.0)]
        steps = [(5200, "quit")]
        # Flash at t=0..0.1s -> on at 1_000_000_000 ns, off at 1_100_000_000 ns
        log = [
            f"picture 990000000 0 0 0",
            f"start 1000000000 0",
            f"picture 1050000000 {sec // 20} 0 {sec // 20}",
            f"picture 1100000000 {sec // 10} 0 {sec // 10}",
        ]
        # Aligned (+0.5 ms)
        res_ok = runners.judge_av_sync(20.0, clips, steps, log, ["beep 1000500000", "quiet 1100200000"])
        self.assertEqual(res_ok["flash_count"], 1)
        self.assertEqual(res_ok["wrong_pictures"], 0)
        self.assertAlmostEqual(res_ok["max_abs_ms"], 0.5, places=2)

        # Drifted (+6.0 ms > 4.0 ms)
        res_drift = runners.judge_av_sync(20.0, clips, steps, log, ["beep 1006000000", "quiet 1106000000"])
        self.assertAlmostEqual(res_drift["max_abs_ms"], 6.0, places=2)

        # Wrong picture frame time reported
        bad_log = list(log)
        bad_log[2] = f"picture 1050000000 {sec // 20} 0 {5 * sec}"
        res_wrong = runners.judge_av_sync(20.0, clips, steps, bad_log, ["beep 1000500000", "quiet 1100200000"])
        self.assertEqual(res_wrong["wrong_pictures"], 1)

    def test_scratch_env_rejects_newline_injection(self) -> None:
        with mock.patch.dict(os.environ, {"ZONDA_HARNESS_SCRATCH": "/tmp/bad\nspan 0 1 0 /etc/passwd"}):
            with self.assertRaises(ValueError):
                fixtures.scratch_root()

    def test_export_project_rejects_nonpositive_duration(self) -> None:
        with self.assertRaises(ValueError):
            fixtures.ensure_export_1080p_project(duration_secs=0)


class CliSeamTests(unittest.TestCase):
    def test_compare_only_path_traversal_and_symlinks_rejected(self) -> None:
        script = str(HERE / "release-bench")
        with tempfile.TemporaryDirectory(prefix="zonda-bench-trav-") as td:
            tmp = pathlib.Path(td)
            evil = tmp / "attacker.json"
            evil.write_text(json.dumps(_make_passing_report("../../tmp/attacker")))

            for bad_id in ("../../tmp/attacker", "/etc/passwd", "a/b"):
                rep = _make_passing_report()
                rep["hardware"]["hardware_id"] = bad_id
                rep_path = tmp / "report.json"
                rep_path.write_text(json.dumps(rep))
                r = subprocess.run(
                    [sys.executable, script, "--compare-only", str(rep_path)],
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(r.returncode, 2, f"expected rc=2 for {bad_id!r}, got {r.returncode}: {r.stdout} {r.stderr}")
                self.assertIn("invalid hardware_id", r.stderr)

            # Symlink inside baselines dir must also be refused by _resolve_baseline_path
            cli_mod = _load_release_bench_module()
            fake_base = tmp / "baselines"
            fake_base.mkdir()
            link = fake_base / "safe-id-1234.json"
            link.symlink_to(evil)
            with self.assertRaises(ValueError):
                cli_mod._resolve_baseline_path("safe-id-1234", fake_base)

    def test_compare_only_ci_and_arg_validation(self) -> None:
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

            # Invalid CLI flags -> rc 2
            for bad_args in (
                ["--repeat", "1"],
                ["--only", ","],
                ["--export-secs", "0"],
                ["--playback-frames", "0"],
                ["--write-baseline", "--allow-emulated-gpu"],
            ):
                r_bad = subprocess.run([sys.executable, script, *bad_args], capture_output=True, text=True)
                self.assertEqual(r_bad.returncode, 2, f"expected rc=2 for {bad_args}, got {r_bad.returncode}")

            # Non-dict baseline JSON (`[]`) in --compare-only must exit 2 cleanly (no AttributeError)
            list_base = tmp / "list-baseline.json"
            list_base.write_text("[]\n")
            r_list = subprocess.run(
                [sys.executable, script, "--compare-only", str(cur_path), "--baseline", str(list_base)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(r_list.returncode, 2)
            self.assertIn("baseline JSON root must be an object", r_list.stderr)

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

            # --compare-only with NaN count metric & partial summary dict fails closed (rc 1) without crashing.
            nan_rep = _make_passing_report()
            nan_rep["benchmarks"]["playback_120hz"]["metrics"]["missed_cuts"] = {"median": 0.0, "min": 0.0, "max": math.nan}
            nan_rep["benchmarks"]["cold_start"]["metrics"]["first_frame_ms"] = {"median": 215.0}
            nan_path = tmp / "nan_report.json"
            nan_path.write_text(json.dumps(nan_rep, allow_nan=True), encoding="utf-8")
            r_nan = subprocess.run(
                [sys.executable, script, "--compare-only", str(nan_path)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(r_nan.returncode, 1, f"expected clean fail-closed rc=1, got {r_nan.returncode}: {r_nan.stderr}")
            self.assertNotIn("Traceback", r_nan.stderr)
            self.assertIn("`missed_cuts`: n/a", r_nan.stdout)

    def test_cli_refuses_emulated_gpu_outside_ci_and_blocks_broken_baseline_writes(self) -> None:
        cli_mod = _load_release_bench_module()
        # Emulated GPU outside CI must exit 2
        with mock.patch.object(cli_mod.hardware, "detect_ci_environment", return_value=None):
            with mock.patch.object(cli_mod.hardware, "detect_hardware", return_value=_make_hw("emulated-hw", emulated=True)):
                rc = cli_mod.main(["--only", "cold_start", "--repeat", "2"])
                self.assertEqual(rc, 2)

        # _check_baseline_writable refuses errored or incomplete runs
        bad_results = {bid: {"metrics": {}, "runs": [{}, {}]} for bid in budgets.ALL_BENCHMARK_IDS}
        self.assertIsNone(cli_mod._check_baseline_writable(bad_results, list(budgets.ALL_BENCHMARK_IDS), 2, 2))
        bad_results["cold_start"] = {"error": "boom", "metrics": {}, "runs": []}
        self.assertIsNotNone(cli_mod._check_baseline_writable(bad_results, list(budgets.ALL_BENCHMARK_IDS), 2, 2))

    def test_invalid_baseline_fails_before_building_or_running_benchmarks(self) -> None:
        cli_mod = _load_release_bench_module()
        with tempfile.TemporaryDirectory(prefix="zonda-bench-earlybase-") as td:
            tmp = pathlib.Path(td)
            missing_base = tmp / "does-not-exist.json"
            bad_json_base = tmp / "bad.json"
            bad_json_base.write_text("{not valid json\n", encoding="utf-8")
            list_json_base = tmp / "list.json"
            list_json_base.write_text("[]\n", encoding="utf-8")

            for explicit in (missing_base, bad_json_base, list_json_base):
                with (
                    mock.patch.object(cli_mod.hardware, "detect_ci_environment", return_value=None),
                    mock.patch.object(cli_mod.hardware, "detect_hardware", return_value=_make_hw("real-hw-1")),
                    mock.patch.object(cli_mod.runners, "ensure_binaries") as m_bins,
                    mock.patch.object(cli_mod.runners, "run_cold_start") as m_run,
                ):
                    rc = cli_mod.main(["--only", "cold_start", "--repeat", "2", "--baseline", str(explicit)])
                    self.assertEqual(rc, 2, f"expected rc=2 for bad baseline {explicit}")
                    m_bins.assert_not_called()
                    m_run.assert_not_called()

            # Also verify malformed auto-baseline fails before running benchmarks.
            fake_baselines = tmp / "baselines"
            fake_baselines.mkdir()
            (fake_baselines / "real-hw-1.json").write_text("{corrupt\n", encoding="utf-8")
            with (
                mock.patch.object(cli_mod, "BASELINES_DIR", fake_baselines),
                mock.patch.object(cli_mod.hardware, "detect_ci_environment", return_value=None),
                mock.patch.object(cli_mod.hardware, "detect_hardware", return_value=_make_hw("real-hw-1")),
                mock.patch.object(cli_mod.runners, "ensure_binaries") as m_bins,
                mock.patch.object(cli_mod.runners, "run_cold_start") as m_run,
            ):
                rc = cli_mod.main(["--only", "cold_start", "--repeat", "2"])
                self.assertEqual(rc, 2)
                m_bins.assert_not_called()
                m_run.assert_not_called()


class MeasureScriptsAndParityTests(unittest.TestCase):
    def _setup_fake_measure_repo(self, root: pathlib.Path) -> tuple[pathlib.Path, pathlib.Path]:
        """Copy bench/sync/latency into a temp repo with a stub tools/build-bin."""
        measure_dir = root / "tools" / "measure"
        measure_dir.mkdir(parents=True)
        for name in ("bench", "sync", "latency", "_player_bin.py"):
            src = HERE / name
            if src.exists():
                shutil.copy2(src, measure_dir / name)
        shutil.copytree(HERE / "release_bench_lib", measure_dir / "release_bench_lib")

        build_log = root / "build_bin.log"
        build_bin = root / "tools" / "build-bin"
        build_bin.write_text(
            "#!/bin/sh\n"
            "set -eu\n"
            f"printf '%s\\n' \"$*\" >> {shlex.quote(str(build_log))}\n"
            "entry=\"$1\"; shift\n"
            "out=''\n"
            "while [ $# -gt 0 ]; do\n"
            "  if [ \"$1\" = '-o' ]; then out=\"$2\"; shift 2; continue; fi\n"
            "  shift\n"
            "done\n"
            "mkdir -p \"$(dirname \"$out\")\"\n"
            "cat > \"$out\" <<'STUB'\n"
            "#!/bin/sh\n"
            "echo \"stub-player-check $*\"\n"
            "STUB\n"
            "chmod +x \"$out\"\n",
            encoding="utf-8",
        )
        build_bin.chmod(build_bin.stat().st_mode | stat.S_IXUSR)
        return measure_dir, build_log

    def test_bench_sync_latency_build_player_check_on_fresh_scratch(self) -> None:
        with tempfile.TemporaryDirectory(prefix="zonda-measure-fresh-") as td:
            tmp = pathlib.Path(td)
            repo = tmp / "repo"
            scratch = tmp / "empty-scratch"
            measure_dir, build_log = self._setup_fake_measure_repo(repo)
            spans = tmp / "sample.spans"
            spans.write_text("duration 705600000\n", encoding="utf-8")

            env = os.environ.copy()
            env["ZONDA_PRIVATE"] = "1"
            env["ZONDA_HARNESS_SCRATCH"] = str(scratch)
            env.pop("ZONDA_PLAYER_CHECK_BIN", None)

            # 1) bench must build out/player_check via tools/build-bin instead of crashing on missing $WORK/player_check.
            r_bench = subprocess.run(
                [sys.executable, str(measure_dir / "bench"), "--repeat", "1", "--frames", "10", str(spans)],
                env=env,
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(r_bench.returncode, 0, f"bench failed: {r_bench.stdout}\n{r_bench.stderr}")
            self.assertIn("stub-player-check", r_bench.stdout)
            self.assertTrue((repo / "out" / "player_check").is_file())
            self.assertIn("player_check.main -o", build_log.read_text(encoding="utf-8"))

            # 2) latency must also build and execute out/player_check on a fresh scratch dir.
            (repo / "out" / "player_check").unlink()
            r_lat = subprocess.run(
                [sys.executable, str(measure_dir / "latency"), str(spans)],
                env=env,
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(r_lat.returncode, 0, f"latency failed: {r_lat.stdout}\n{r_lat.stderr}")
            self.assertIn("stub-player-check", r_lat.stdout)
            self.assertTrue((repo / "out" / "player_check").is_file())

            # 3) sync must also build and execute out/player_check on a fresh scratch dir.
            (repo / "out" / "player_check").unlink()
            # Stub make-media, beep-probe.c, pkg-config, and cc so sync runs without PipeWire/FFmpeg.
            fake_bin = tmp / "fake_bin"
            fake_bin.mkdir()
            for fname, body in (
                ("pkg-config", "#!/bin/sh\nexit 0\n"),
                (
                    "cc",
                    "#!/bin/sh\n"
                    "out=''\n"
                    "while [ $# -gt 0 ]; do\n"
                    "  if [ \"$1\" = '-o' ]; then out=\"$2\"; shift 2; continue; fi\n"
                    "  shift\n"
                    "done\n"
                    "printf '#!/bin/sh\\nexec sleep 5\\n' > \"$out\"\n"
                    "chmod +x \"$out\"\n",
                ),
            ):
                p = fake_bin / fname
                p.write_text(body, encoding="utf-8")
                p.chmod(p.stat().st_mode | stat.S_IXUSR)
            make_media = measure_dir / "make-media"
            make_media.write_text("#!/bin/sh\nmkdir -p \"$1\"\n", encoding="utf-8")
            make_media.chmod(make_media.stat().st_mode | stat.S_IXUSR)
            (measure_dir / "beep-probe.c").write_text("int main(void){return 0;}\n", encoding="utf-8")

            # Dummy background process to act as ZONDA_PRIVATE_SPEAKER for os.kill(..., SIGCONT).
            speaker = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
            try:
                sync_env = dict(env)
                sync_env["PATH"] = f"{fake_bin}:{sync_env.get('PATH', '')}"
                sync_env["ZONDA_PRIVATE_SPEAKER"] = str(speaker.pid)
                r_sync = subprocess.run(
                    [sys.executable, str(measure_dir / "sync"), "start"],
                    env=sync_env,
                    capture_output=True,
                    text=True,
                    timeout=15,
                )
            finally:
                speaker.terminate()
                speaker.wait(timeout=5)
            # sync exits 1 because stub player_check logs no flashes, NOT FileNotFoundError (traceback / rc != 1)!
            self.assertNotIn("FileNotFoundError", r_sync.stderr)
            self.assertNotIn("Traceback", r_sync.stderr)
            self.assertTrue((repo / "out" / "player_check").is_file())

            # Running bench/sync/latency must not leave untracked __pycache__ in tools/measure.
            self.assertFalse((measure_dir / "__pycache__").exists(), "bench/sync/latency wrote __pycache__")

    def test_player_check_override_resolves_relative_path(self) -> None:
        import _player_bin  # type: ignore

        with tempfile.TemporaryDirectory(prefix="zonda-player-override-") as td:
            tmp = pathlib.Path(td)
            stub = tmp / "my_player_check"
            stub.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
            orig_cwd = os.getcwd()
            try:
                os.chdir(tmp)
                with mock.patch.dict(os.environ, {"ZONDA_PLAYER_CHECK_BIN": "my_player_check"}):
                    resolved = _player_bin.ensure_player_check(HERE.parent.parent)
            finally:
                os.chdir(orig_cwd)
            self.assertTrue(resolved.is_absolute(), f"expected absolute path, got {resolved}")
            self.assertEqual(resolved, stub.resolve())

    def test_ensure_beep_probe_hashes_source_honors_cc_and_rebuilds_non_exec(self) -> None:
        with tempfile.TemporaryDirectory(prefix="zonda-beep-cache-") as td:
            tmp = pathlib.Path(td)
            scratch = tmp / "scratch"
            measure_dir = tmp / "measure"
            measure_dir.mkdir()
            fake_bin = tmp / "bin"
            fake_bin.mkdir()

            src = measure_dir / "beep-probe.c"
            src.write_text("int main(void) { return 0; }\n", encoding="utf-8")

            compile_log = tmp / "cc.log"
            fake_cc = fake_bin / "custom-cc"
            fake_cc.write_text(
                "#!/bin/sh\n"
                f"printf '%s\\n' \"$*\" >> {shlex.quote(str(compile_log))}\n"
                "out=''\n"
                "while [ $# -gt 0 ]; do\n"
                "  if [ \"$1\" = '-o' ]; then out=\"$2\"; shift 2; continue; fi\n"
                "  shift\n"
                "done\n"
                "printf '#!/bin/sh\\nexit 0\\n' > \"$out\"\n",
                encoding="utf-8",
            )
            fake_cc.chmod(fake_cc.stat().st_mode | stat.S_IXUSR)

            pkg_cfg = fake_bin / "pkg-config"
            pkg_cfg.write_text("#!/bin/sh\necho '-I/fake/pw'\n", encoding="utf-8")
            pkg_cfg.chmod(pkg_cfg.stat().st_mode | stat.S_IXUSR)

            env_patch = {
                "ZONDA_HARNESS_SCRATCH": str(scratch),
                "CC": str(fake_cc),
                "PATH": f"{fake_bin}:{os.environ.get('PATH', '')}",
            }
            with mock.patch.dict(os.environ, env_patch):
                p1 = runners.ensure_beep_probe(measure_dir)
                self.assertTrue(p1.is_file() and os.access(p1, os.X_OK))
                self.assertRegex(p1.name, r"^beep-probe-[0-9a-f]{16}$")
                self.assertEqual(len(compile_log.read_text(encoding="utf-8").splitlines()), 1)

                # Second call with identical source hits cache without compiling.
                p2 = runners.ensure_beep_probe(measure_dir)
                self.assertEqual(p2, p1)
                self.assertEqual(len(compile_log.read_text(encoding="utf-8").splitlines()), 1)

                # Non-executable cached binary (0o644) must trigger a clean rebuild to 0o755.
                os.chmod(p1, 0o644)
                p3 = runners.ensure_beep_probe(measure_dir)
                self.assertEqual(p3, p1)
                self.assertTrue(os.access(p3, os.X_OK))
                self.assertEqual(len(compile_log.read_text(encoding="utf-8").splitlines()), 2)

                # Source content change invalidates cache even if mtime is moved backwards.
                old_mtime = src.stat().st_mtime - 3600
                src.write_text("int main(void) { return 1; }\n", encoding="utf-8")
                os.utime(src, (old_mtime, old_mtime))
                p4 = runners.ensure_beep_probe(measure_dir)
                self.assertNotEqual(p4, p1)
                self.assertTrue(p4.is_file() and os.access(p4, os.X_OK))
                self.assertEqual(len(compile_log.read_text(encoding="utf-8").splitlines()), 3)

    def test_run_isolated_zonda_ui_copies_project_parses_frames_and_cleans_up(self) -> None:
        with tempfile.TemporaryDirectory(prefix="zonda-iso-ui-") as td:
            tmp = pathlib.Path(td)
            src_proj = tmp / "src_proj"
            src_proj.mkdir()
            (src_proj / "zonda.json").write_text('{"schema_version":1}\n', encoding="utf-8")

            fake_ui = tmp / "zonda_ui"
            fake_ui.write_text(
                "#!/bin/sh\n"
                "printf '{\"event\":\"meta\",\"window_open_ns\":100}\\n' > \"$ZONDA_BENCH_FRAMES\"\n"
                "printf '{\"event\":\"frame\",\"t_ns\":200,\"work_ns\":500000,\"has_project\":true}\\n' >> \"$ZONDA_BENCH_FRAMES\"\n"
                "exit 0\n",
                encoding="utf-8",
            )
            fake_ui.chmod(fake_ui.stat().st_mode | stat.S_IXUSR)
            fake_daemon = tmp / "zondad"
            fake_daemon.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            fake_daemon.chmod(fake_daemon.stat().st_mode | stat.S_IXUSR)

            meta = {"env": {"PATH": os.environ.get("PATH", "/usr/bin:/bin")}}
            bins = {"zonda_ui": fake_ui, "zondad": fake_daemon}
            interacted = {"count": 0}
            stopped_rts: list[pathlib.Path] = []
            closed_procs: list[int] = []

            def do_interact() -> str:
                interacted["count"] += 1
                return "ok-result"

            with (
                mock.patch.object(runners, "_wait_for_window"),
                mock.patch.object(
                    runners,
                    "_close_window_cleanly",
                    side_effect=lambda _rt, _m, p: (p.wait(timeout=5), closed_procs.append(p.pid)),
                ),
                mock.patch.object(runners, "_stop_daemon_in_runtime", side_effect=lambda rt: stopped_rts.append(rt)),
            ):
                fmeta, frames, t_launch_ns, res = runners._run_isolated_zonda_ui(
                    None,
                    None,
                    meta,
                    bins,
                    src_proj,
                    prefix="zonda-test-iso-",
                    run_label="unit run 1",
                    interact=do_interact,
                    extra_args=["--autoplay"],
                )
            self.assertEqual(interacted["count"], 1)
            self.assertEqual(res, "ok-result")
            self.assertGreater(t_launch_ns, 0)
            self.assertEqual(fmeta["window_open_ns"], 100)
            self.assertEqual(len(frames), 1)
            self.assertEqual(len(closed_procs), 1)
            self.assertEqual(len(stopped_rts), 1)
            self.assertFalse(stopped_rts[0].exists(), "temp isolated directory must be cleaned up")

            # Missing frames.jsonl must surface stderr tail clearly.
            failing_ui = tmp / "zonda_ui_fail"
            failing_ui.write_text("#!/bin/sh\necho 'boom-stderr-line' >&2\nexit 1\n", encoding="utf-8")
            failing_ui.chmod(failing_ui.stat().st_mode | stat.S_IXUSR)
            with (
                mock.patch.object(runners, "_wait_for_window"),
                mock.patch.object(runners, "_close_window_cleanly", side_effect=lambda _rt, _m, p: p.wait(timeout=5)),
                mock.patch.object(runners, "_stop_daemon_in_runtime"),
            ):
                with self.assertRaises(RuntimeError) as cm:
                    runners._run_isolated_zonda_ui(
                        None,
                        None,
                        meta,
                        {"zonda_ui": failing_ui, "zondad": fake_daemon},
                        src_proj,
                        prefix="zonda-test-iso-fail-",
                        run_label="unit fail 1",
                        interact=lambda: None,
                    )
                self.assertIn("unit fail 1: missing frames.jsonl", str(cm.exception))
                self.assertIn("boom-stderr-line", str(cm.exception))

    def test_fixture_generators_cold_start_chat_500_and_export_1080p(self) -> None:
        with tempfile.TemporaryDirectory(prefix="zonda-fixtures-test-") as td:
            tmp = pathlib.Path(td)
            scratch = tmp / "scratch"
            fake_bin = tmp / "bin"
            fake_bin.mkdir()
            fake_ffmpeg = fake_bin / "ffmpeg"
            fake_ffmpeg.write_text(
                "#!/bin/sh\n"
                "last=''\n"
                "for a in \"$@\"; do last=\"$a\"; done\n"
                "printf 'FAKE_MP4' > \"$last\"\n",
                encoding="utf-8",
            )
            fake_ffmpeg.chmod(fake_ffmpeg.stat().st_mode | stat.S_IXUSR)

            env_patch = {
                "ZONDA_HARNESS_SCRATCH": str(scratch),
                "PATH": f"{fake_bin}:{os.environ.get('PATH', '')}",
            }
            with mock.patch.dict(os.environ, env_patch):
                cold_proj = fixtures.ensure_cold_start_project()
                cold_doc = json.loads((cold_proj / "zonda.json").read_text(encoding="utf-8"))
                self.assertEqual(cold_doc["title"], "Cold Start Bench")
                self.assertEqual(cold_doc["deliverables"]["deliv-cover"]["width"], 1080)
                self.assertEqual(cold_doc["deliverables"]["deliv-cover"]["height"], 1080)

                chat_proj = fixtures.ensure_chat_500_project()
                chat_doc = json.loads((chat_proj / "zonda.json").read_text(encoding="utf-8"))
                chat_thread = json.loads((chat_proj / ".zonda/chats/thread-500.json").read_text(encoding="utf-8"))
                self.assertEqual(chat_doc["title"], "Chat 500 Bench")
                self.assertEqual(chat_doc["deliverables"]["deliv-poster"]["height"], 1350)
                self.assertEqual(len(chat_thread["turns"]), 500)

                # Non-multiple of 10s (25s -> 10s + 10s + 5s) exercises exact remainder tiling.
                exp_proj = fixtures.ensure_export_1080p_project(duration_secs=25, fps=30)
                exp_doc = json.loads((exp_proj / "zonda.json").read_text(encoding="utf-8"))
                v_clips = exp_doc["compositions"]["comp-10min"]["body"]["timeline"]["tracks"][0]["clips"]
                self.assertEqual(len(v_clips), 3)
                self.assertEqual(
                    [c["duration"] for c in v_clips],
                    [10 * fixtures.TICKS_PER_SECOND, 10 * fixtures.TICKS_PER_SECOND, 5 * fixtures.TICKS_PER_SECOND],
                )
                self.assertEqual(sum(c["duration"] for c in v_clips), 25 * fixtures.TICKS_PER_SECOND)

    def test_make_media_only_builds_active_clip_recipes(self) -> None:
        make_media = HERE / "make-media"
        text = make_media.read_text(encoding="utf-8")
        for removed in ("aac-exact.mp4", "plain-2997.mp4", "sound-441.mp4", "open-gop.mkv", "far-start.mkv", "loud.mkv"):
            self.assertNotIn(removed, text)

        with tempfile.TemporaryDirectory(prefix="zonda-make-media-") as td:
            tmp = pathlib.Path(td)
            fake_bin = tmp / "bin"
            fake_bin.mkdir()
            fake_ffmpeg = fake_bin / "ffmpeg"
            fake_ffmpeg.write_text(
                "#!/bin/sh\n"
                "last=''\n"
                "for a in \"$@\"; do last=\"$a\"; done\n"
                "printf 'CLIP' > \"$last\"\n",
                encoding="utf-8",
            )
            fake_ffmpeg.chmod(fake_ffmpeg.stat().st_mode | stat.S_IXUSR)
            out_dir = tmp / "clips"
            env = dict(os.environ)
            env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
            r = subprocess.run([str(make_media), str(out_dir)], env=env, capture_output=True, text=True, timeout=10)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(
                sorted(p.name for p in out_dir.iterdir()),
                ["bench-1080p60.mp4", "flash-and-beep.mp4", "plain-30.mp4"],
            )


if __name__ == "__main__":
    unittest.main()

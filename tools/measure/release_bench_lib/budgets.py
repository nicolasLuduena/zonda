"""Fixed performance budgets (#248), same-hardware baseline comparison (+15% gate), and JSON/Markdown reporting."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from .hardware import same_hardware

REGRESSION_LIMIT_PCT = 15.0

# Exact budgets from issue #248 — NEVER loosen these to pass.
BUDGETS: dict[str, dict[str, Any]] = {
    "cold_start": {
        "title": "Cold start to first painted frame",
        "budget_text": "under 500 ms",
        "checks": [
            {"metric": "first_frame_ms", "op": "<", "limit": 500.0, "unit": "ms", "regression_gate": True},
        ],
    },
    "playback_120hz": {
        "title": "120 Hz playback, 1080p60 with 3 overlays",
        "budget_text": "median <= 1.5 ms, p99 < 8.33 ms, no missed cuts",
        "checks": [
            {"metric": "median_ms", "op": "<=", "limit": 1.5, "unit": "ms", "regression_gate": True},
            {"metric": "p99_ms", "op": "<", "limit": 8.33, "unit": "ms", "regression_gate": True},
            {"metric": "missed_cuts", "op": "==", "limit": 0.0, "unit": "count", "regression_gate": False},
        ],
    },
    "av_sync": {
        "title": "Audio and video sync across start, seek, cut and undo",
        "budget_text": "at most 4 ms off, 0 wrong pictures",
        "checks": [
            {"metric": "max_abs_ms", "op": "<=", "limit": 4.0, "unit": "ms", "regression_gate": True},
            {"metric": "wrong_pictures", "op": "==", "limit": 0.0, "unit": "count", "regression_gate": False},
        ],
    },
    "edit_during_playback": {
        "title": "Edit during playback",
        "budget_text": "frame < 8.33 ms, no audio gap",
        "checks": [
            {"metric": "p99_ms", "op": "<", "limit": 8.33, "unit": "ms", "regression_gate": True},
            {"metric": "audio_gaps", "op": "==", "limit": 0.0, "unit": "count", "regression_gate": False},
        ],
    },
    "scroll_timeline_1h": {
        "title": "Scrolling a one-hour timeline",
        "budget_text": "under 8 ms per refresh",
        "checks": [
            {"metric": "p99_ms", "op": "<", "limit": 8.0, "unit": "ms", "regression_gate": True},
        ],
    },
    "scroll_chat_500": {
        "title": "Scrolling a 500-turn chat",
        "budget_text": "under 8 ms per refresh",
        "checks": [
            {"metric": "p99_ms", "op": "<", "limit": 8.0, "unit": "ms", "regression_gate": True},
        ],
    },
    "export_10min_1080p": {
        "title": "Exporting 10 minutes of 1080p",
        "budget_text": "recorded, memory flat (steady RSS growth <= 32 MB, slope <= 5 MB/min)",
        "checks": [
            {"metric": "elapsed_s", "op": "recorded", "limit": None, "unit": "s", "regression_gate": True},
            {"metric": "peak_rss_mb", "op": "recorded", "limit": None, "unit": "MB", "regression_gate": True},
            {"metric": "steady_rss_growth_mb", "op": "<=", "limit": 32.0, "unit": "MB", "regression_gate": False},
            {"metric": "steady_rss_slope_mb_per_min", "op": "<=", "limit": 5.0, "unit": "MB/min", "regression_gate": False},
        ],
    },
}

ALL_BENCHMARK_IDS: tuple[str, ...] = tuple(BUDGETS.keys())


def _check_op(value: float, op: str, limit: float | None) -> bool:
    if op == "recorded" or limit is None:
        return True
    if op == "<":
        return value < limit
    if op == "<=":
        return value <= limit
    if op == "==":
        return value == limit
    raise ValueError(f"unsupported budget op: {op}")


def _extract_value(metric_entry: Any) -> float | None:
    if isinstance(metric_entry, (int, float)):
        return float(metric_entry)
    if isinstance(metric_entry, dict) and "median" in metric_entry:
        return float(metric_entry["median"])
    return None


def compute_regression_pct(current: float, baseline: float) -> float | None:
    """Percent worse vs baseline (positive = slower/larger/worse; negative = faster/better)."""
    if baseline > 0.0:
        return round(((current - baseline) / baseline) * 100.0, 2)
    if current == 0.0:
        return 0.0
    return None  # non-zero from a zero baseline


def evaluate_report(
    report: dict[str, Any],
    baseline: dict[str, Any] | None = None,
    *,
    regression_limit_pct: float = REGRESSION_LIMIT_PCT,
    baseline_path: str | None = None,
) -> dict[str, Any]:
    """Evaluate all budgets and (when hardware matches) compare against a repo baseline."""
    cur_hw = report.get("hardware") or {}
    benchmarks = report.get("benchmarks") or {}

    baseline_status = "no_baseline_for_hardware"
    baseline_matched = False
    baseline_benchmarks: dict[str, Any] = {}
    hardware_mismatch_reason: str | None = None

    if baseline is not None:
        base_hw = baseline.get("hardware") or {}
        if same_hardware(cur_hw, base_hw):
            baseline_status = "compared"
            baseline_matched = True
            baseline_benchmarks = baseline.get("benchmarks") or {}
        else:
            baseline_status = "hardware_mismatch"
            hardware_mismatch_reason = (
                f"refusing to compare different hardware: "
                f"current={cur_hw.get('hardware_id', 'unknown')} vs "
                f"baseline={base_hw.get('hardware_id', 'unknown')}"
            )

    budget_failures: list[dict[str, Any]] = []
    regressions: list[dict[str, Any]] = []
    per_benchmark: dict[str, dict[str, Any]] = {}

    for bid, result in benchmarks.items():
        spec = BUDGETS.get(bid)
        if spec is None:
            continue
        if result.get("error"):
            err_entry = {
                "benchmark": bid,
                "metric": "execution",
                "reason": str(result["error"]),
            }
            budget_failures.append(err_entry)
            per_benchmark[bid] = {
                "status": "error",
                "budget_ok": False,
                "regression_ok": True,
                "checks": [],
                "error": str(result["error"]),
            }
            continue

        metrics = result.get("metrics") or {}
        base_metrics = (baseline_benchmarks.get(bid) or {}).get("metrics") or {}
        check_rows: list[dict[str, Any]] = []
        b_ok = True
        r_ok = True

        for chk in spec["checks"]:
            mname = chk["metric"]
            val = _extract_value(metrics.get(mname))
            if val is None:
                b_ok = False
                reason = f"missing metric '{mname}'"
                budget_failures.append({"benchmark": bid, "metric": mname, "reason": reason})
                check_rows.append(
                    {
                        "metric": mname,
                        "value": None,
                        "unit": chk["unit"],
                        "budget_op": chk["op"],
                        "budget_limit": chk["limit"],
                        "budget_ok": False,
                        "baseline": None,
                        "delta_pct": None,
                        "regression_ok": True,
                    }
                )
                continue

            # For zero-tolerance counters, check the worst (max) across all runs too,
            # not just median, so a missed cut or audio gap in 1 of 3 runs never hides.
            raw_entry = metrics.get(mname)
            eval_val = float(raw_entry["max"]) if (chk["op"] == "==" and isinstance(raw_entry, dict) and "max" in raw_entry) else val
            ok = _check_op(eval_val, chk["op"], chk["limit"])
            if not ok:
                b_ok = False
                budget_failures.append(
                    {
                        "benchmark": bid,
                        "title": spec["title"],
                        "metric": mname,
                        "value": eval_val,
                        "op": chk["op"],
                        "limit": chk["limit"],
                        "unit": chk["unit"],
                        "reason": f"{mname}={eval_val} {chk['unit']} violates budget ({chk['op']} {chk['limit']} {chk['unit']})",
                    }
                )

            base_val = _extract_value(base_metrics.get(mname)) if baseline_matched else None
            delta_pct: float | None = None
            reg_ok = True
            if baseline_matched and chk.get("regression_gate") and base_val is not None:
                delta_pct = compute_regression_pct(val, base_val)
                if delta_pct is None:
                    # Non-zero value where baseline was strictly 0.0
                    reg_ok = False
                    r_ok = False
                    regressions.append(
                        {
                            "benchmark": bid,
                            "title": spec["title"],
                            "metric": mname,
                            "value": val,
                            "baseline": base_val,
                            "delta_pct": None,
                            "limit_pct": regression_limit_pct,
                            "reason": f"{mname}={val} {chk['unit']} regressed from baseline 0.0",
                        }
                    )
                elif delta_pct > regression_limit_pct:
                    reg_ok = False
                    r_ok = False
                    regressions.append(
                        {
                            "benchmark": bid,
                            "title": spec["title"],
                            "metric": mname,
                            "value": val,
                            "baseline": base_val,
                            "delta_pct": delta_pct,
                            "limit_pct": regression_limit_pct,
                            "reason": (
                                f"{mname}={val} {chk['unit']} is +{delta_pct:.2f}% worse than "
                                f"baseline {base_val} {chk['unit']} (limit +{regression_limit_pct:.0f}%)"
                            ),
                        }
                    )

            check_rows.append(
                {
                    "metric": mname,
                    "value": eval_val if chk["op"] == "==" else val,
                    "unit": chk["unit"],
                    "budget_op": chk["op"],
                    "budget_limit": chk["limit"],
                    "budget_ok": ok,
                    "baseline": base_val,
                    "delta_pct": delta_pct,
                    "regression_ok": reg_ok,
                }
            )

        status = "pass"
        if not b_ok:
            status = "budget_failed"
        elif not r_ok:
            status = "regression_failed"

        per_benchmark[bid] = {
            "status": status,
            "budget_ok": b_ok,
            "regression_ok": r_ok,
            "checks": check_rows,
        }

    overall_ok = (
        len(budget_failures) == 0
        and len(regressions) == 0
        and hardware_mismatch_reason is None
    )
    return {
        "passed": overall_ok,
        "regression_limit_pct": regression_limit_pct,
        "baseline_status": baseline_status,
        "baseline_path": baseline_path,
        "hardware_mismatch": hardware_mismatch_reason,
        "budget_failures": budget_failures,
        "regressions": regressions,
        "benchmarks": per_benchmark,
    }


def _fmt_spread(summary: Any, unit: str) -> str:
    if not isinstance(summary, dict) or "median" not in summary:
        return "n/a"
    med = summary["median"]
    lo = summary["min"]
    hi = summary["max"]
    sp = summary.get("spread_pct", 0.0)
    if unit == "count":
        return f"{int(hi)} (runs: {summary.get('values', [])})"
    return f"{med} {unit} [{lo}–{hi}, spread {sp:.1f}%]"


def render_markdown(report: dict[str, Any], evaluation: dict[str, Any]) -> str:
    hw = report.get("hardware") or {}
    gpu = hw.get("primary_gpu") or {}
    verdict = "PASS" if evaluation["passed"] else "FAIL"

    lines = [
        f"# Zonda Release Performance Benchmark Report — **{verdict}**",
        "",
        f"- **Timestamp (UTC):** `{report.get('timestamp_utc', '')}`",
        f"- **Git commit:** `{report.get('git_sha', 'unknown')}` (dirty: `{report.get('git_dirty', False)}`)",
        f"- **Repeats per benchmark:** `{report.get('repeat', 0)}`",
        f"- **Host load (1m avg at start / end):** `{report.get('host_load_start', 0.0):.2f}` / `{report.get('host_load_end', 0.0):.2f}`",
        f"- **Baseline status:** `{evaluation.get('baseline_status')}`"
        + (f" (`{evaluation.get('baseline_path')}`)" if evaluation.get("baseline_path") else ""),
        "",
        "## Hardware",
        "",
        f"- **Hardware ID:** `{hw.get('hardware_id', 'unknown')}`",
        f"- **CPU:** {hw.get('cpu_model', 'unknown')} ({hw.get('cpu_cores_logical', 0)} logical cores)",
        f"- **RAM:** {hw.get('ram_gb', 0.0)} GB",
        f"- **Primary GPU:** {gpu.get('name', 'unknown')} (`{gpu.get('driver', 'unknown')}`, `{gpu.get('device_type', 'UNKNOWN')}`, emulated: `{hw.get('gpu_emulated', False)}`)",
        f"- **OS / Kernel:** {hw.get('os', '')} {hw.get('kernel', '')} ({hw.get('arch', '')})",
        f"- **Compositor:** {hw.get('compositor', 'unknown')}",
        "",
        "## Summary",
        "",
        "| Benchmark | Budget | Measured (median [min–max, spread]) | Baseline | Delta | Verdict |",
        "|---|---|---|---|---:|---|",
    ]

    benchmarks = report.get("benchmarks") or {}
    eval_map = evaluation.get("benchmarks") or {}

    for bid in ALL_BENCHMARK_IDS:
        if bid not in benchmarks:
            continue
        spec = BUDGETS[bid]
        res = benchmarks[bid]
        ev = eval_map.get(bid) or {}
        metrics = res.get("metrics") or {}
        if res.get("error"):
            lines.append(
                f"| **{spec['title']}** (`{bid}`) | {spec['budget_text']} | ERROR: {res['error']} | — | — | **ERROR** |"
            )
            continue

        measured_parts: list[str] = []
        base_parts: list[str] = []
        delta_parts: list[str] = []
        for chk in ev.get("checks", []):
            m = chk["metric"]
            u = chk["unit"]
            measured_parts.append(f"`{m}`: {_fmt_spread(metrics.get(m), u)}")
            if chk.get("baseline") is not None:
                base_parts.append(f"`{m}`: {chk['baseline']} {u}")
            if chk.get("delta_pct") is not None:
                sign = "+" if chk["delta_pct"] > 0 else ""
                delta_parts.append(f"`{m}`: {sign}{chk['delta_pct']:.1f}%")
            elif chk.get("baseline") == 0.0 and chk.get("value", 0.0) > 0.0:
                delta_parts.append(f"`{m}`: +inf%")

        status_label = {
            "pass": "**PASS**",
            "budget_failed": "**FAIL (budget)**",
            "regression_failed": "**FAIL (>15% regression)**",
            "error": "**ERROR**",
        }.get(ev.get("status", "error"), "**FAIL**")

        lines.append(
            f"| **{spec['title']}** (`{bid}`) | {spec['budget_text']} | "
            f"{'<br>'.join(measured_parts)} | "
            f"{'<br>'.join(base_parts) if base_parts else '—'} | "
            f"{'<br>'.join(delta_parts) if delta_parts else '—'} | "
            f"{status_label} |"
        )

    if evaluation.get("hardware_mismatch"):
        lines.extend(
            [
                "",
                "## Hardware Mismatch",
                "",
                f"> **Refused comparison:** {evaluation['hardware_mismatch']}",
            ]
        )

    if evaluation.get("budget_failures"):
        lines.extend(
            [
                "",
                "## Unmet Budgets (Not Loosened)",
                "",
                "Per issue #248, budgets are never loosened to pass. Any unmet budget below requires its own tracking issue:",
                "",
            ]
        )
        for bf in evaluation["budget_failures"]:
            lines.append(f"- `{bf['benchmark']}`: {bf['reason']}")

    if evaluation.get("regressions"):
        lines.extend(
            [
                "",
                f"## Regressions (>{evaluation['regression_limit_pct']:.0f}% Worse Than Same-Hardware Baseline)",
                "",
            ]
        )
        for reg in evaluation["regressions"]:
            lines.append(f"- `{reg['benchmark']}`: {reg['reason']}")

    # Repeatability check across runs
    noisy: list[str] = []
    for bid, res in benchmarks.items():
        for mname, entry in (res.get("metrics") or {}).items():
            if isinstance(entry, dict) and entry.get("count", 0) >= 2 and not entry.get("agrees_within_15pct", True):
                noisy.append(f"`{bid}.{mname}`: runs={entry.get('values')} (spread {entry.get('spread_pct')}%)")
    lines.extend(["", "## Repeatability", ""])
    if noisy:
        lines.append("Adjacent runs diverged by >15% on the following metrics (check host load):")
        lines.append("")
        for item in noisy:
            lines.append(f"- {item}")
    else:
        lines.append("All consecutive repeated runs agreed within 15%.")

    lines.append("")
    return "\n".join(lines)

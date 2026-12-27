"""Fixed performance budgets (#248), same-hardware baseline comparison (+15% gate), and JSON/Markdown reporting."""

from __future__ import annotations

import math
from typing import Any

from .hardware import same_hardware

REGRESSION_LIMIT_PCT = 15.0

# Exact budgets from issue #248 — NEVER loosen these to pass.
# `budget_stat`: "median" (default) or "max" (worst run across all repeats, e.g. zero-tolerance or hard ceilings).
# `non_negative`: True for latencies/counts/sizes that can never legitimately be < 0.
BUDGETS: dict[str, dict[str, Any]] = {
    "cold_start": {
        "title": "Cold start to first painted frame",
        "budget_text": "under 500 ms",
        "checks": [
            {"metric": "first_frame_ms", "op": "<", "limit": 500.0, "unit": "ms", "regression_gate": True, "non_negative": True},
        ],
    },
    "playback_120hz": {
        "title": "120 Hz playback, 1080p60 with 3 overlays",
        "budget_text": "median <= 1.5 ms, p99 < 8.33 ms, no missed cuts",
        "checks": [
            {"metric": "median_ms", "op": "<=", "limit": 1.5, "unit": "ms", "regression_gate": True, "non_negative": True},
            {"metric": "p99_ms", "op": "<", "limit": 8.33, "unit": "ms", "regression_gate": True, "non_negative": True},
            {"metric": "missed_cuts", "op": "==", "limit": 0.0, "unit": "count", "regression_gate": False, "budget_stat": "max", "non_negative": True},
        ],
    },
    "av_sync": {
        "title": "Audio and video sync across start, seek, cut and undo",
        "budget_text": "at most 4 ms off (worst run), 0 wrong pictures",
        "checks": [
            {"metric": "max_abs_ms", "op": "<=", "limit": 4.0, "unit": "ms", "regression_gate": True, "budget_stat": "max", "non_negative": True},
            {"metric": "wrong_pictures", "op": "==", "limit": 0.0, "unit": "count", "regression_gate": False, "budget_stat": "max", "non_negative": True},
        ],
    },
    "edit_during_playback": {
        "title": "Edit during playback",
        "budget_text": "frame < 8.33 ms (max), no audio gap",
        "checks": [
            {"metric": "max_ms", "op": "<", "limit": 8.33, "unit": "ms", "regression_gate": True, "non_negative": True},
            {"metric": "audio_gaps", "op": "==", "limit": 0.0, "unit": "count", "regression_gate": False, "budget_stat": "max", "non_negative": True},
        ],
    },
    "scroll_timeline_1h": {
        "title": "Scrolling a one-hour timeline",
        "budget_text": "under 8 ms per refresh",
        "checks": [
            {"metric": "p99_ms", "op": "<", "limit": 8.0, "unit": "ms", "regression_gate": True, "non_negative": True},
        ],
    },
    "scroll_chat_500": {
        "title": "Scrolling a 500-turn chat",
        "budget_text": "under 8 ms per refresh",
        "checks": [
            {"metric": "p99_ms", "op": "<", "limit": 8.0, "unit": "ms", "regression_gate": True, "non_negative": True},
        ],
    },
    "export_10min_1080p": {
        "title": "Exporting 10 minutes of 1080p",
        "budget_text": "recorded, memory flat (steady RSS growth <= 32 MB, slope <= 5 MB/min)",
        "checks": [
            {"metric": "elapsed_s", "op": "recorded", "limit": None, "unit": "s", "regression_gate": True, "non_negative": True},
            {"metric": "peak_rss_mb", "op": "recorded", "limit": None, "unit": "MB", "regression_gate": True, "non_negative": True},
            {"metric": "steady_rss_growth_mb", "op": "<=", "limit": 32.0, "unit": "MB", "regression_gate": False, "non_negative": False},
            {"metric": "steady_rss_slope_mb_per_min", "op": "<=", "limit": 5.0, "unit": "MB/min", "regression_gate": False, "non_negative": False},
        ],
    },
}

ALL_BENCHMARK_IDS: tuple[str, ...] = tuple(BUDGETS.keys())


def _is_valid_number(value: Any) -> bool:
    if isinstance(value, bool):
        return False
    if not isinstance(value, (int, float)):
        return False
    try:
        return math.isfinite(float(value))
    except OverflowError:
        return False


def _check_op(value: float, op: str, limit: float | None) -> bool:
    if not math.isfinite(value):
        return False
    if op == "recorded" or limit is None:
        return True
    if op == "<":
        return value < limit
    if op == "<=":
        return value <= limit
    if op == "==":
        return value == limit
    raise ValueError(f"unsupported budget op: {op}")


def _extract_value(metric_entry: Any, *, field: str = "median") -> float | None:
    if _is_valid_number(metric_entry):
        return float(metric_entry)
    if isinstance(metric_entry, dict) and field in metric_entry:
        v = metric_entry[field]
        if _is_valid_number(v):
            return float(v)
    return None


def compute_regression_pct(current: float, baseline: float) -> float | None:
    """Percent worse vs baseline (positive = slower/larger/worse; negative = faster/better)."""
    if not (math.isfinite(current) and math.isfinite(baseline)):
        return None
    if baseline > 0.0:
        return round(((current - baseline) / baseline) * 100.0, 2)
    if current == 0.0:
        return 0.0
    return None  # non-zero from a zero (or negative) baseline


def evaluate_report(
    report: dict[str, Any],
    baseline: dict[str, Any] | None = None,
    *,
    regression_limit_pct: float = REGRESSION_LIMIT_PCT,
    baseline_path: str | None = None,
) -> dict[str, Any]:
    """Evaluate all budgets and (when hardware matches) compare against a repo baseline."""
    raw_hw = report.get("hardware") if isinstance(report, dict) else None
    cur_hw = raw_hw if isinstance(raw_hw, dict) else {}
    benchmarks = report.get("benchmarks") if isinstance(report, dict) else None

    baseline_status = "no_baseline_for_hardware"
    baseline_matched = False
    baseline_benchmarks: dict[str, Any] = {}
    hardware_mismatch_reason: str | None = None

    if baseline is not None:
        raw_base_hw = baseline.get("hardware") if isinstance(baseline, dict) else None
        base_hw = raw_base_hw if isinstance(raw_base_hw, dict) else {}
        if same_hardware(cur_hw, base_hw):
            baseline_status = "compared"
            baseline_matched = True
            raw_bb = baseline.get("benchmarks") if isinstance(baseline, dict) else None
            baseline_benchmarks = raw_bb if isinstance(raw_bb, dict) else {}
        else:
            baseline_status = "hardware_mismatch"
            hardware_mismatch_reason = (
                f"refusing to compare different hardware: "
                f"current={cur_hw.get('hardware_id', 'unknown')} vs "
                f"baseline={base_hw.get('hardware_id', 'unknown')}"
            )

    budget_failures: list[dict[str, Any]] = []
    regressions: list[dict[str, Any]] = []
    baseline_gaps: list[dict[str, Any]] = []
    per_benchmark: dict[str, dict[str, Any]] = {}

    if not isinstance(benchmarks, dict) or len(benchmarks) == 0:
        budget_failures.append(
            {
                "benchmark": "report",
                "metric": "benchmarks",
                "reason": "report contains no benchmark results (failing closed)",
            }
        )
        benchmarks = {}

    for bid, result in benchmarks.items():
        spec = BUDGETS.get(bid)
        if spec is None:
            budget_failures.append(
                {
                    "benchmark": str(bid),
                    "metric": "schema",
                    "reason": f"unknown benchmark key '{bid}' (failing closed)",
                }
            )
            per_benchmark[str(bid)] = {
                "status": "error",
                "budget_ok": False,
                "regression_ok": True,
                "checks": [],
                "error": f"unknown benchmark key '{bid}'",
            }
            continue
        if not isinstance(result, dict) or result.get("error"):
            err_msg = str(result.get("error")) if isinstance(result, dict) else "malformed benchmark entry"
            budget_failures.append({"benchmark": bid, "metric": "execution", "reason": err_msg})
            per_benchmark[bid] = {
                "status": "error",
                "budget_ok": False,
                "regression_ok": True,
                "checks": [],
                "error": err_msg,
            }
            continue

        raw_metrics = result.get("metrics")
        metrics = raw_metrics if isinstance(raw_metrics, dict) else {}
        base_bench = baseline_benchmarks.get(bid) if isinstance(baseline_benchmarks, dict) else None
        raw_base_metrics = base_bench.get("metrics") if isinstance(base_bench, dict) else None
        base_metrics = raw_base_metrics if isinstance(raw_base_metrics, dict) else {}
        check_rows: list[dict[str, Any]] = []
        b_ok = True
        r_ok = True

        for chk in spec["checks"]:
            mname = chk["metric"]
            raw_entry = metrics.get(mname)
            med_val = _extract_value(raw_entry, field="median")
            budget_field = chk.get("budget_stat", "median")
            eval_val = _extract_value(raw_entry, field=budget_field)
            if eval_val is None and budget_field == "max" and med_val is not None and not isinstance(raw_entry, dict):
                eval_val = med_val

            if med_val is None or eval_val is None:
                b_ok = False
                reason = f"missing or invalid metric '{mname}'"
                budget_failures.append({"benchmark": bid, "metric": mname, "reason": reason})
                check_rows.append(
                    {
                        "metric": mname,
                        "value": None,
                        "unit": chk["unit"],
                        "budget_op": chk["op"],
                        "budget_limit": chk["limit"],
                        "budget_stat": budget_field,
                        "budget_ok": False,
                        "baseline": None,
                        "delta_pct": None,
                        "regression_ok": True,
                    }
                )
                continue

            if chk.get("non_negative", False) and (med_val < 0.0 or eval_val < 0.0):
                b_ok = False
                reason = f"invalid negative value for non-negative metric '{mname}': {eval_val} {chk['unit']}"
                budget_failures.append({"benchmark": bid, "metric": mname, "value": eval_val, "reason": reason})
                check_rows.append(
                    {
                        "metric": mname,
                        "value": eval_val,
                        "unit": chk["unit"],
                        "budget_op": chk["op"],
                        "budget_limit": chk["limit"],
                        "budget_stat": budget_field,
                        "budget_ok": False,
                        "baseline": None,
                        "delta_pct": None,
                        "regression_ok": True,
                    }
                )
                continue

            ok = _check_op(eval_val, chk["op"], chk["limit"])
            if not ok:
                b_ok = False
                stat_note = f" ({budget_field})" if budget_field != "median" else ""
                budget_failures.append(
                    {
                        "benchmark": bid,
                        "title": spec["title"],
                        "metric": mname,
                        "value": eval_val,
                        "op": chk["op"],
                        "limit": chk["limit"],
                        "unit": chk["unit"],
                        "reason": f"{mname}{stat_note}={eval_val} {chk['unit']} violates budget ({chk['op']} {chk['limit']} {chk['unit']})",
                    }
                )

            base_val = _extract_value(base_metrics.get(mname), field="median") if baseline_matched else None
            delta_pct: float | None = None
            reg_ok = True
            missing_in_baseline = False
            if baseline_matched and chk.get("regression_gate"):
                if base_val is None or (chk.get("non_negative", False) and base_val < 0.0):
                    reg_ok = False
                    r_ok = False
                    missing_in_baseline = True
                    baseline_gaps.append(
                        {
                            "benchmark": bid,
                            "title": spec["title"],
                            "metric": mname,
                            "reason": f"matched baseline is missing valid metric '{bid}.{mname}' (cannot verify <= {regression_limit_pct:.0f}% regression)",
                        }
                    )
                else:
                    delta_pct = compute_regression_pct(med_val, base_val)
                    if delta_pct is None:
                        reg_ok = False
                        r_ok = False
                        regressions.append(
                            {
                                "benchmark": bid,
                                "title": spec["title"],
                                "metric": mname,
                                "value": med_val,
                                "baseline": base_val,
                                "delta_pct": None,
                                "limit_pct": regression_limit_pct,
                                "reason": f"{mname}={med_val} {chk['unit']} regressed from baseline {base_val}",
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
                                "value": med_val,
                                "baseline": base_val,
                                "delta_pct": delta_pct,
                                "limit_pct": regression_limit_pct,
                                "reason": (
                                    f"{mname}={med_val} {chk['unit']} is +{delta_pct:.2f}% worse than "
                                    f"baseline {base_val} {chk['unit']} (limit +{regression_limit_pct:.0f}%)"
                                ),
                            }
                        )

            check_rows.append(
                {
                    "metric": mname,
                    "value": eval_val,
                    "median": med_val,
                    "unit": chk["unit"],
                    "budget_op": chk["op"],
                    "budget_limit": chk["limit"],
                    "budget_stat": budget_field,
                    "budget_ok": ok,
                    "baseline": base_val,
                    "missing_in_baseline": missing_in_baseline,
                    "delta_pct": delta_pct,
                    "regression_ok": reg_ok,
                }
            )

        status = "pass"
        if not b_ok:
            status = "budget_failed"
        elif not r_ok:
            has_bench_reg = any(
                not c["regression_ok"] and not c.get("missing_in_baseline") for c in check_rows
            )
            status = "regression_failed" if has_bench_reg else "baseline_incomplete"

        per_benchmark[bid] = {
            "status": status,
            "budget_ok": b_ok,
            "regression_ok": r_ok,
            "checks": check_rows,
        }

    if baseline_matched and baseline_gaps:
        baseline_status = "baseline_incomplete"

    overall_ok = (
        len(budget_failures) == 0
        and len(regressions) == 0
        and len(baseline_gaps) == 0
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
        "baseline_gaps": baseline_gaps,
        "benchmarks": per_benchmark,
    }


def _fmt_spread(summary: Any, unit: str) -> str:
    if not isinstance(summary, dict):
        return "n/a"
    med = summary.get("median")
    lo = summary.get("min")
    hi = summary.get("max")
    if unit == "count":
        if not _is_valid_number(hi):
            return "n/a"
        return f"{int(hi)} (runs: {summary.get('values', [])})"
    if not (_is_valid_number(med) and _is_valid_number(lo) and _is_valid_number(hi)):
        return "n/a"
    sp = summary.get("spread_pct", 0.0)
    sp_str = f"{float(sp):.1f}%" if _is_valid_number(sp) else "n/a"
    return f"{med} {unit} [{lo}–{hi}, spread {sp_str}]"


def _fmt_float(value: Any, fmt: str = ".2f") -> str:
    if not _is_valid_number(value):
        return "n/a"
    return format(float(value), fmt)


def render_markdown(report: dict[str, Any], evaluation: dict[str, Any]) -> str:
    raw_hw = report.get("hardware") if isinstance(report, dict) else None
    hw = raw_hw if isinstance(raw_hw, dict) else {}
    raw_gpu = hw.get("primary_gpu")
    gpu = raw_gpu if isinstance(raw_gpu, dict) else {}
    verdict = "PASS" if evaluation["passed"] else "FAIL"
    raw_reg_limit = evaluation.get("regression_limit_pct", REGRESSION_LIMIT_PCT)
    reg_limit = float(raw_reg_limit) if _is_valid_number(raw_reg_limit) else REGRESSION_LIMIT_PCT

    lines = [
        f"# Zonda Release Performance Benchmark Report — **{verdict}**",
        "",
        f"- **Timestamp (UTC):** `{report.get('timestamp_utc', '')}`",
        f"- **Git commit:** `{report.get('git_sha', 'unknown')}` (dirty: `{report.get('git_dirty', False)}`)",
        f"- **Repeats per benchmark:** `{report.get('repeat', 0)}`",
        f"- **Host load (1m avg at start / end):** `{_fmt_float(report.get('host_load_start', 0.0))}` / `{_fmt_float(report.get('host_load_end', 0.0))}`",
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

    raw_benchmarks = report.get("benchmarks") if isinstance(report, dict) else None
    benchmarks = raw_benchmarks if isinstance(raw_benchmarks, dict) else {}
    eval_map = evaluation.get("benchmarks") if isinstance(evaluation.get("benchmarks"), dict) else {}

    for bid in ALL_BENCHMARK_IDS:
        if bid not in benchmarks:
            continue
        spec = BUDGETS[bid]
        res = benchmarks[bid]
        ev = eval_map.get(bid) if isinstance(eval_map.get(bid), dict) else {}
        if not isinstance(res, dict) or res.get("error"):
            err_text = res.get("error") if isinstance(res, dict) else "malformed benchmark entry"
            lines.append(
                f"| **{spec['title']}** (`{bid}`) | {spec['budget_text']} | ERROR: {err_text} | — | — | **ERROR** |"
            )
            continue
        raw_metrics = res.get("metrics")
        metrics = raw_metrics if isinstance(raw_metrics, dict) else {}

        measured_parts: list[str] = []
        base_parts: list[str] = []
        delta_parts: list[str] = []
        for chk in ev.get("checks", []):
            m = chk["metric"]
            u = chk["unit"]
            measured_parts.append(f"`{m}`: {_fmt_spread(metrics.get(m), u)}")
            if chk.get("missing_in_baseline"):
                base_parts.append(f"`{m}`: MISSING")
                delta_parts.append(f"`{m}`: n/a")
            elif chk.get("baseline") is not None:
                base_parts.append(f"`{m}`: {chk['baseline']} {u}")
                if chk.get("delta_pct") is not None:
                    sign = "+" if chk["delta_pct"] > 0 else ""
                    delta_parts.append(f"`{m}`: {sign}{chk['delta_pct']:.1f}%")
                elif chk.get("baseline") == 0.0 and chk.get("median", 0.0) > 0.0:
                    delta_parts.append(f"`{m}`: +inf%")

        status_label = {
            "pass": "**PASS**",
            "budget_failed": "**FAIL (budget)**",
            "regression_failed": f"**FAIL (>{reg_limit:.0f}% regression)**",
            "baseline_incomplete": "**FAIL (missing baseline metric)**",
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
                f"## Regressions (>{reg_limit:.0f}% Worse Than Same-Hardware Baseline)",
                "",
            ]
        )
        for reg in evaluation["regressions"]:
            lines.append(f"- `{reg['benchmark']}`: {reg['reason']}")

    if evaluation.get("baseline_gaps"):
        lines.extend(
            [
                "",
                "## Missing Baseline Entries",
                "",
            ]
        )
        for gap in evaluation["baseline_gaps"]:
            lines.append(f"- `{gap['benchmark']}`: {gap['reason']}")

    # Repeatability check across runs
    noisy: list[str] = []
    for bid, res in benchmarks.items():
        if not isinstance(res, dict):
            continue
        rm = res.get("metrics")
        if not isinstance(rm, dict):
            continue
        for mname, entry in rm.items():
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

"""Statistical aggregation, spread metrics, and RSS flatness analysis."""

from __future__ import annotations

import math
import statistics
from typing import Any


def percentile(values: list[float], pct: float) -> float:
    """Nearest-rank percentile matching player_check's `at(xs, percent)`."""
    if not values:
        return 0.0
    xs = sorted(values)
    idx = min(int(len(xs) * pct / 100.0), len(xs) - 1)
    return float(xs[max(0, idx)])


def summarize_runs(values: list[float], *, decimals: int = 3) -> dict[str, Any]:
    """Summarize repeated-run measurements including spread and repeatability."""
    if not values:
        return {
            "count": 0,
            "values": [],
            "median": 0.0,
            "mean": 0.0,
            "min": 0.0,
            "max": 0.0,
            "stdev": 0.0,
            "spread_abs": 0.0,
            "spread_pct": 0.0,
            "agrees_within_15pct": True,
        }
    clean = [float(v) for v in values]
    med = float(statistics.median(clean))
    mean = float(statistics.mean(clean))
    lo = float(min(clean))
    hi = float(max(clean))
    sd = float(statistics.stdev(clean)) if len(clean) >= 2 else 0.0
    spread_abs = hi - lo
    if spread_abs == 0.0:
        spread_pct = 0.0
    elif abs(med) > 0.0:
        spread_pct = (spread_abs / abs(med)) * 100.0
    else:
        spread_pct = 100.0

    # Two runs in a row agree within 15%: max |b - a| / max(|a|, |b|) <= 0.15 for adjacent runs.
    agrees = True
    for a, b in zip(clean, clean[1:]):
        denom = max(abs(a), abs(b))
        if denom > 0.0 and (abs(b - a) / denom) > 0.15:
            agrees = False
            break

    return {
        "count": len(clean),
        "values": [round(v, decimals) for v in clean],
        "median": round(med, decimals),
        "mean": round(mean, decimals),
        "min": round(lo, decimals),
        "max": round(hi, decimals),
        "stdev": round(sd, decimals),
        "spread_abs": round(spread_abs, decimals),
        "spread_pct": round(spread_pct, 2),
        "agrees_within_15pct": agrees,
    }


def analyze_rss_flatness(samples: list[tuple[float, float]]) -> dict[str, Any]:
    """Analyze `(elapsed_s, rss_mb)` samples for steady-state memory flatness.

    Ignores the initial warmup (first 25% of elapsed time) and final teardown
    (last 5% of elapsed time) so decoder/encoder pool allocation doesn't look
    like a leak while any linear memory growth during steady-state export is
    caught directly.
    """
    if not samples:
        return {
            "sample_count": 0,
            "peak_rss_mb": 0.0,
            "steady_start_mb": 0.0,
            "steady_end_mb": 0.0,
            "steady_growth_mb": 0.0,
            "steady_slope_mb_per_min": 0.0,
        }
    ordered = sorted(samples, key=lambda s: s[0])
    total_t = ordered[-1][0] - ordered[0][0]
    t0 = ordered[0][0]
    peak = max(s[1] for s in ordered)

    if total_t <= 0.0 or len(ordered) < 4:
        first_rss = ordered[0][1]
        last_rss = ordered[-1][1]
        return {
            "sample_count": len(ordered),
            "peak_rss_mb": round(peak, 2),
            "steady_start_mb": round(first_rss, 2),
            "steady_end_mb": round(last_rss, 2),
            "steady_growth_mb": round(last_rss - first_rss, 2),
            "steady_slope_mb_per_min": 0.0,
        }

    steady = [
        (t - t0, rss)
        for (t, rss) in ordered
        if 0.25 * total_t <= (t - t0) <= 0.95 * total_t
    ]
    if len(steady) < 2:
        steady = [(t - t0, rss) for (t, rss) in ordered]

    q = max(1, len(steady) // 4)
    start_med = float(statistics.median(rss for _, rss in steady[:q]))
    end_med = float(statistics.median(rss for _, rss in steady[-q:]))
    growth = end_med - start_med

    # Robust Theil-Sen median pairwise slope (MB/min) over the steady-state window:
    # immune to single warmup/teardown edge samples while accurately measuring any linear leak.
    # Downsample to at most 80 points so pairwise slope stays O(1) even for long exports.
    if len(steady) > 80:
        stride = max(1, len(steady) // 80)
        pts = steady[::stride]
        if pts[-1] != steady[-1]:
            pts.append(steady[-1])
    else:
        pts = steady

    slopes: list[float] = []
    for i in range(len(pts)):
        ti, yi = pts[i]
        for j in range(i + 1, len(pts)):
            tj, yj = pts[j]
            dt_min = (tj - ti) / 60.0
            if dt_min > 1e-6:
                slopes.append((yj - yi) / dt_min)
    slope = float(statistics.median(slopes)) if slopes else 0.0
    if not math.isfinite(slope):
        slope = 0.0

    return {
        "sample_count": len(ordered),
        "peak_rss_mb": round(peak, 2),
        "steady_start_mb": round(start_med, 2),
        "steady_end_mb": round(end_med, 2),
        "steady_growth_mb": round(growth, 2),
        "steady_slope_mb_per_min": round(slope, 3),
    }

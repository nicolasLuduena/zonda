"""Two apps, same steps: run one script on two apps using project copies and lay screenshots side by side."""

from __future__ import annotations

import json
import pathlib
import shutil
import subprocess
from typing import Any

import observe
import runner


def _make_side_by_side(
    left_png: pathlib.Path | None,
    right_png: pathlib.Path | None,
    out_png: pathlib.Path,
    left_label: str,
    right_label: str,
) -> None:
    """Compose two screenshots side-by-side with clear headers for a human reviewer."""
    out_png.parent.mkdir(parents=True, exist_ok=True)
    magick = shutil.which("magick") or shutil.which("convert")
    if magick and left_png and right_png and left_png.is_file() and right_png.is_file():
        subprocess.run(
            [
                magick,
                "(",
                str(left_png),
                "-background",
                "#181a1f",
                "-fill",
                "#f0f2f5",
                "-gravity",
                "North",
                "-pointsize",
                "18",
                "-splice",
                "0x34",
                "-annotate",
                "+0+7",
                left_label,
                ")",
                "-size",
                "4x1",
                "xc:#2b303a",
                "(",
                str(right_png),
                "-background",
                "#181a1f",
                "-fill",
                "#f0f2f5",
                "-gravity",
                "North",
                "-pointsize",
                "18",
                "-splice",
                "0x34",
                "-annotate",
                "+0+7",
                right_label,
                ")",
                "-background",
                "#2b303a",
                "+append",
                str(out_png),
            ],
            check=True,
        )
        return

    # Fallback using ffmpeg hstack when ImageMagick is unavailable.
    if left_png and right_png and left_png.is_file() and right_png.is_file():
        subprocess.run(
            [
                "ffmpeg",
                "-y",
                "-loglevel",
                "error",
                "-i",
                str(left_png),
                "-i",
                str(right_png),
                "-filter_complex",
                "[0:v][1:v]hstack=inputs=2",
                str(out_png),
            ],
            check=True,
        )
        return

    # If only one side produced a screenshot, copy it so the reviewer still sees it.
    src = left_png if (left_png and left_png.is_file()) else right_png
    if src and src.is_file():
        shutil.copyfile(src, out_png)


def _split_app_spec(spec: str) -> tuple[str, str]:
    if "=" not in spec:
        raise ValueError(f"app spec must be NAME=COMMAND (got '{spec}')")
    name, cmd = spec.split("=", 1)
    return name.strip(), cmd.strip()


def run_compare(
    script_path: pathlib.Path,
    *,
    app_a: str,
    app_b: str,
    out_dir: pathlib.Path,
    project_dir: pathlib.Path | None = None,
    variables: dict[str, str] | None = None,
    size: str = "1280x800",
    scale: str = "1",
    hz: int = 120,
    layout: str = "us",
    portal_enabled: bool = True,
) -> dict[str, Any]:
    name_a, cmd_a = _split_app_spec(app_a)
    name_b, cmd_b = _split_app_spec(app_b)

    out_dir = out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    dir_a = out_dir / "a"
    dir_b = out_dir / "b"
    sbs_dir = out_dir / "side-by-side"
    sbs_dir.mkdir(parents=True, exist_ok=True)

    proj_a: pathlib.Path | None = None
    proj_b: pathlib.Path | None = None
    if project_dir is not None:
        src_proj = project_dir.resolve()
        proj_a = out_dir / "project-a"
        proj_b = out_dir / "project-b"
        if proj_a.exists():
            shutil.rmtree(proj_a)
        if proj_b.exists():
            shutil.rmtree(proj_b)
        shutil.copytree(src_proj, proj_a, symlinks=True)
        shutil.copytree(src_proj, proj_b, symlinks=True)

    base_vars = dict(variables or {})
    vars_a = {**base_vars, "APP": cmd_a, "APP_NAME": name_a}
    vars_b = {**base_vars, "APP": cmd_b, "APP_NAME": name_b}

    res_a = runner.run_script(
        script_path,
        out_dir=dir_a,
        project_dir=proj_a,
        variables=vars_a,
        size=size,
        scale=scale,
        hz=hz,
        layout=layout,
        portal_enabled=portal_enabled,
    )
    res_b = runner.run_script(
        script_path,
        out_dir=dir_b,
        project_dir=proj_b,
        variables=vars_b,
        size=size,
        scale=scale,
        hz=hz,
        layout=layout,
        portal_enabled=portal_enabled,
    )

    shots_a: dict[str, str] = res_a.get("shots") or {}
    shots_b: dict[str, str] = res_b.get("shots") or {}
    all_names = list(dict.fromkeys([*shots_a.keys(), *shots_b.keys()]))

    comparisons: list[dict[str, Any]] = []
    for sname in all_names:
        pa = pathlib.Path(shots_a[sname]) if sname in shots_a else None
        pb = pathlib.Path(shots_b[sname]) if sname in shots_b else None
        sbs_png = sbs_dir / f"{sname}.png"
        _make_side_by_side(
            pa,
            pb,
            sbs_png,
            f"{name_a} — {sname}",
            f"{name_b} — {sname}",
        )
        entry: dict[str, Any] = {
            "shot": sname,
            "left": str(pa) if pa else None,
            "right": str(pb) if pb else None,
            "side_by_side": str(sbs_png),
        }
        if pa and pb and pa.is_file() and pb.is_file():
            diff_png = sbs_dir / f"{sname}.diff.png"
            entry["diff"] = observe.compare_images(pa, pb, diff_png=diff_png)
        comparisons.append(entry)

    both_ok = res_a["status"] == "passed" and res_b["status"] == "passed"
    report = {
        "status": "passed" if both_ok else "failed",
        "script": str(script_path.resolve()),
        "app_a": {"name": name_a, "command": cmd_a, "result": res_a},
        "app_b": {"name": name_b, "command": cmd_b, "result": res_b},
        "comparisons": comparisons,
    }
    (out_dir / "compare.json").write_text(json.dumps(report, indent=2) + "\n")

    lines = [
        f"# Side-by-side comparison: {name_a} vs {name_b}",
        "",
        f"- Script: `{script_path.resolve()}`",
        f"- {name_a}: **{res_a['status']}**",
        f"- {name_b}: **{res_b['status']}**",
        "",
    ]
    for c in comparisons:
        lines.append(f"## {c['shot']}")
        lines.append(f"![{c['shot']}]({c['side_by_side']})")
        if "diff" in c:
            d = c["diff"]
            lines.append(
                f"Changed pixels: {d['changed_fraction']*100:.2f}% "
                f"(max channel delta {d['max_channel_diff']}, "
                f"sizes {d['a_size']} vs {d['b_size']})"
            )
        lines.append("")
    (out_dir / "report.md").write_text("\n".join(lines))
    return report

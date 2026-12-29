"""Entrypoint for Zonda's release hardening harness (crash, full-disk, read-only, damaged-file, forward-compat)."""

import argparse
import json
import os
import sys
import time

from damaged_and_compat_suite import run_damaged_files_suite, run_forward_compat_suite
from fault import HardeningFailure, build_preload_so, expect
from fs_limits_suite import run_enospc_preload_suite, run_enospc_tmpfs_suite, run_readonly_suite
from sigkill_suite import run_sigkill_suite


def resolve_mock_acp(zondad_bin, explicit):
    if explicit:
        return os.path.abspath(explicit)
    env_bin = os.environ.get("ZONDA_MOCK_ACP_BIN")
    if env_bin and os.path.isfile(env_bin):
        return os.path.abspath(env_bin)
    sibling = os.path.join(os.path.dirname(os.path.abspath(zondad_bin)), "zonda-mock-acp")
    if os.path.isfile(sibling):
        return sibling
    raise HardeningFailure(
        "could not find zonda-mock-acp; pass --mock-acp BIN or build out/zonda-mock-acp"
    )


def main():
    parser = argparse.ArgumentParser(
        description="Run reproducible SIGKILL, full-disk, read-only, damaged-file, and forward-compat suites."
    )
    parser.add_argument(
        "suite",
        choices=("all", "sigkill", "enospc", "readonly", "damaged", "forward-compat"),
        help="Which hardening suite to run",
    )
    parser.add_argument("zondad", help="Path to built zondad binary (e.g. out/zondad)")
    parser.add_argument("--mock-acp", dest="mock_acp", default=None, help="Path to zonda-mock-acp binary")
    parser.add_argument("--seed", type=int, default=246, help="Deterministic seed for reproducible kill selection")
    parser.add_argument("--json", dest="as_json", action="store_true", help="Emit JSON summary")
    args = parser.parse_args()

    expect(os.path.isfile(args.zondad), f"zondad binary not found: {args.zondad}")
    scratch = os.environ.get(
        "ZONDA_HARDENING_SCRATCH",
        os.path.join(os.environ.get("ZONDA_HARNESS_SCRATCH", os.path.expanduser("~/.cache/zonda/harness")), "hardening"),
    )
    os.makedirs(scratch, exist_ok=True)
    run_dir = os.path.join(scratch, f"run-{os.getpid()}")
    os.makedirs(run_dir, exist_ok=True)

    started = time.monotonic()
    summary = {"suite": args.suite, "seed": args.seed, "results": {}}
    preload_so = build_preload_so(scratch)

    need_mock = args.suite in ("all", "sigkill", "enospc", "readonly", "damaged")
    mock_acp = resolve_mock_acp(args.zondad, args.mock_acp) if need_mock else None

    if args.suite in ("all", "sigkill"):
        summary["results"]["sigkill"] = run_sigkill_suite(args.zondad, mock_acp, preload_so, run_dir, seed=args.seed)
    if args.suite in ("all", "enospc"):
        summary["results"]["enospc_preload"] = run_enospc_preload_suite(args.zondad, mock_acp, preload_so, run_dir)
        summary["results"]["enospc_tmpfs"] = run_enospc_tmpfs_suite(args.zondad, mock_acp, run_dir)
    if args.suite in ("all", "readonly"):
        summary["results"]["readonly"] = run_readonly_suite(args.zondad, mock_acp, run_dir)
    if args.suite in ("all", "damaged"):
        summary["results"]["damaged"] = run_damaged_files_suite(args.zondad, mock_acp, run_dir)
    if args.suite in ("all", "forward-compat"):
        summary["results"]["forward_compat"] = run_forward_compat_suite(args.zondad, run_dir)

    summary["elapsed_seconds"] = round(time.monotonic() - started, 2)
    if args.as_json:
        print(json.dumps(summary, indent=2))
    else:
        print(f"hardening ({args.suite}, seed={args.seed}) PASSED in {summary['elapsed_seconds']}s")
        for key, val in summary["results"].items():
            if isinstance(val, list):
                total_kills = sum(item["sigkills"] for item in val)
                total_pts = sum(item["tested_kills"] for item in val)
                print(f"  {key}: {len(val)} scenarios, {total_kills}/{total_pts} SIGKILL points verified")
                for item in val:
                    print(f"    - {item['name']}: {item['sigkills']} kills "
                          f"(before={item['before_hits']}, after={item['after_hits']}, trace_ops={item['trace_ops']})")
            else:
                print(f"  {key}: {val}")


if __name__ == "__main__":
    try:
        main()
    except HardeningFailure as err:
        print(f"HARDENING FAILURE: {err}", file=sys.stderr)
        sys.exit(1)

"""See `run`."""

import argparse
import os
import shutil
import sys
import tempfile

from check import check
from daemon import Problem
from soak import soak
from studio_soak import studio_soak

parser = argparse.ArgumentParser(prog="run")
parser.add_argument("what", choices=("check", "soak", "studio"))
parser.add_argument("zondad", type=os.path.abspath, help="the Blood daemon")
parser.add_argument("--minutes", type=float, default=10)
parser.add_argument("--projects", type=int, default=2)
parser.add_argument("--seed", type=int, default=1)
parser.add_argument("--cli", type=os.path.abspath, action="append", default=[], help="a `zonda` that edits too; may be given again")
parser.add_argument("--ui", type=os.path.abspath, default=None, help="for `studio`: path to `zonda_ui` binary")
parser.add_argument("--mock-acp", type=os.path.abspath, default=None, help="for `studio`: path to `zonda-mock-acp` binary")
parser.add_argument("--sample-seconds", type=float, default=60.0, help="for `studio`: metric sampling cadence in seconds")
parser.add_argument("--out", type=os.path.abspath, default=None, help="for `studio`: directory to keep metrics.jsonl/csv and summary.json")
args = parser.parse_args()
scratch = tempfile.mkdtemp(prefix=args.what + "-", dir=os.environ["ZONDA_SOAK_SCRATCH"])
try:
    {"check": check, "soak": soak, "studio": studio_soak}[args.what](args, scratch)
except Problem as problem:
    print(f"{args.what}: FAILED: {problem}\nthe files are in {scratch}", file=sys.stderr)
    sys.exit(1)
shutil.rmtree(scratch)

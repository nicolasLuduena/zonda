"""See `run`."""

import argparse
import os
import shutil
import sys
import tempfile

from check import check
from daemon import Problem
from soak import soak

parser = argparse.ArgumentParser(prog="run")
parser.add_argument("what", choices=("check", "soak"))
parser.add_argument("zondad", type=os.path.abspath, help="the Blood daemon")
parser.add_argument("rust", type=os.path.abspath, help="the Rust daemon it runs (`replay/run build-rust` makes one)")
parser.add_argument("--minutes", type=float, default=10)
parser.add_argument("--projects", type=int, default=2)
parser.add_argument("--seed", type=int, default=1)
parser.add_argument("--cli", type=os.path.abspath, action="append", default=[], help="a `zonda` that edits too; may be given again")
args = parser.parse_args()
scratch = tempfile.mkdtemp(prefix=args.what + "-", dir=os.environ["ZONDA_SOAK_SCRATCH"])
try:
    {"check": check, "soak": soak}[args.what](args, scratch)
except Problem as problem:
    print(f"{args.what}: FAILED: {problem}\nthe files are in {scratch}", file=sys.stderr)
    sys.exit(1)
shutil.rmtree(scratch)

# X2 Seed Fixtures

All fixtures for Phase 2 Ticket X2 are generated deterministically on demand into
ephemeral per-run work directories by `make_fixtures.py` (using cached synthetic
`ffmpeg` clips under `$ZONDA_HARNESS_SCRATCH/x2/media-cache` and pure-Python PNGs
from `mock_tools/mock_media_tool.py`).

No binary videos, generated PNGs, or mutable project folders are committed to git,
and tracked fixtures are never mutated during runs.

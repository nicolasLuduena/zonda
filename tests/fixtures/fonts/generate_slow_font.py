"""Regenerates zonda-fixture-slow.ttf (needs `fonttools`): a valid font of 1.5 KB that keeps text
shaping busy. It is zonda-fixture-block.ttf with one rule, applied 20 times over, for a word joiner
(U+2060) before a space. HarfBuzz skips the word joiners in between to find that space, so the work
grows with the square of their number: 16,000 of them take a few seconds unless there is a limit.
"""

from pathlib import Path
from struct import pack

from fontTools.ttLib import TTFont, newTable

HERE = Path(__file__).resolve().parent
TIMES = 20
SPACE, BLOCK = 1, 2


def shorts(*values):
    return pack(f">{len(values)}H", *values)


# A contextual substitution that substitutes nothing.
rule = shorts(5, 0, 1, 8) + shorts(1, 8, 1, 14) + shorts(1, 1, BLOCK) + shorts(1, 4, 2, 0, SPACE)
scripts = shorts(1) + b"DFLT" + shorts(8, 4, 0, 0, 0xFFFF, 1, 0)
features = shorts(1) + b"ccmp" + shorts(8, 0, TIMES, *range(TIMES))
lookups = shorts(TIMES, *[2 + 2 * TIMES] * TIMES) + rule
header = shorts(1, 0, 10, 10 + len(scripts), 10 + len(scripts) + len(features))

font = TTFont(HERE / "zonda-fixture-block.ttf", recalcTimestamp=False)
for record in font["name"].names:
    record.string = record.toUnicode().replace("Block", "Slow")
for table in font["cmap"].tables:
    table.cmap[0x2060] = "block"
font["GSUB"] = newTable("GSUB")
font["GSUB"].compile = lambda _: header + scripts + features + lookups
font.save(HERE / "zonda-fixture-slow.ttf")

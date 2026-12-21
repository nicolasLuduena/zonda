"""Regenerates the synthetic test fonts in this directory (needs `fonttools`).

The outlines are original rectangles, so no third-party font data or Reserved Font Name is used.
Every printable ASCII character maps to one solid rectangle with a 1 em advance, which makes the
face trivially distinguishable from any real typeface in rendered pixels.
"""

from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.t2CharStringPen import T2CharStringPen
from fontTools.pens.ttGlyphPen import TTGlyphPen

EM = 1000
HERE = Path(__file__).resolve().parent
EPOCH_1904_TO_2026 = 3_850_000_000


def draw(pen, height):
    pen.moveTo((0, 0))
    pen.lineTo((0, height))
    pen.lineTo((EM, height))
    pen.lineTo((EM, 0))
    pen.closePath()


def build(file_name, family, height, is_ttf):
    names = [".notdef", "space", "block"]
    fb = FontBuilder(EM, isTTF=is_ttf)
    fb.setupGlyphOrder(names)
    cmap = {code: "block" for code in range(0x21, 0x7F)}
    cmap[0x20] = "space"
    fb.setupCharacterMap(cmap)
    ps_name = f"{family.replace(' ', '')}-Regular"
    if is_ttf:
        glyphs = {}
        for name in names:
            pen = TTGlyphPen(None)
            if name == "block":
                draw(pen, height)
            glyphs[name] = pen.glyph()
        fb.setupGlyf(glyphs)
    else:
        charstrings = {}
        for name in names:
            pen = T2CharStringPen(EM, None)
            if name == "block":
                draw(pen, height)
            charstrings[name] = pen.getCharString()
        fb.setupCFF(ps_name, {"FullName": f"{family} Regular"}, charstrings, {})
    fb.setupHorizontalMetrics({name: (EM, 0) for name in names})
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupNameTable(
        {
            "familyName": family,
            "styleName": "Regular",
            "uniqueFontIdentifier": f"{ps_name}-{height}",
            "fullName": f"{family} Regular",
            "psName": ps_name,
            "version": "Version 1.000",
        }
    )
    fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
    fb.setupPost()
    fb.font["head"].created = EPOCH_1904_TO_2026
    fb.font["head"].modified = EPOCH_1904_TO_2026
    fb.font.recalcTimestamp = False
    fb.save(HERE / file_name)


build("zonda-fixture-block.ttf", "Zonda Fixture Block", 700, True)
# Same family name, different outlines: used to prove per-Project isolation.
build("zonda-fixture-block-alt.ttf", "Zonda Fixture Block", 100, True)
build("zonda-fixture-slab.otf", "Zonda Fixture Slab", 400, False)

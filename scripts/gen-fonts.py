#!/usr/bin/env python3
"""Makes the desktop's fonts (assets/fonts/*-sub.ttf and *-more.ttf): the characters below, taken out of the full fonts.

    python3 scripts/gen-fonts.py <Inter-Regular> <Inter-SemiBold> <JetBrainsMono-Regular> [--check]

Needs fonttools (and brotli for woff2). The sources in use, all under the SIL Open Font License:
  Inter 4.001 (git-9221beed3): npm package inter-ui 4.1.1, web/Inter-Regular.woff2 and web/Inter-SemiBold.woff2
  JetBrains Mono 2.304: Ubuntu package fonts-jetbrains-mono, JetBrainsMono-Regular.ttf
A glyph that was there before keeps its outline and its width: a source of another version is refused.
"""
import os, sys
from fontTools import subset
from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.ttLib import TTFont

DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "assets", "fonts")

# In the main fonts (`-sub`), which every program unpacks when it starts: Western European languages with their punctuation, and
# what the desktop itself uses.
MAIN = [(0x20, 0x7E), (0xA0, 0xFF), (0x152, 0x153), (0x160, 0x161), (0x178, 0x178), (0x17D, 0x17E), (0x192, 0x192), (0x2C6, 0x2C6), (0x2DC, 0x2DC),
        (0x2010, 0x2015), (0x2018, 0x2022), (0x2026, 0x2026), (0x202F, 0x2030), (0x2039, 0x203A), (0x20AC, 0x20AC), (0x2122, 0x2122),
        (0x2190, 0x2193), (0x2212, 0x2212), (0x2248, 0x2248), (0x2260, 0x2260), (0x2264, 0x2265), (0xFFFD, 0xFFFD)]
# In the second ones (`-more`), read when one of them is first needed (gfx/src/text.rs, `wide`): Central and Eastern European
# languages, Turkish, Vietnamese, Greek and Cyrillic, and signs.
MORE = [(0x100, 0x17F), (0x18F, 0x18F), (0x1A0, 0x1A1), (0x1AF, 0x1B0), (0x1CD, 0x1D4), (0x1E6, 0x1E7),
        (0x1FC, 0x1FF), (0x218, 0x21B), (0x237, 0x237), (0x259, 0x259), (0x2BB, 0x2BC), (0x2C7, 0x2C7), (0x2D8, 0x2DD),
        (0x300, 0x304), (0x306, 0x30C), (0x31B, 0x31B), (0x323, 0x323), (0x326, 0x328),
        (0x37E, 0x37E), (0x384, 0x38A), (0x38C, 0x38C), (0x38E, 0x3A1), (0x3A3, 0x3CE), (0x400, 0x45F), (0x48A, 0x4FF),
        (0x1E80, 0x1E85), (0x1E9E, 0x1E9E), (0x1EA0, 0x1EF9), (0x2002, 0x200A), (0x2023, 0x2025), (0x2032, 0x2033), (0x2044, 0x2044),
        (0x2070, 0x2070), (0x2074, 0x2079), (0x2080, 0x2089), (0x20A0, 0x20BF), (0x2113, 0x2113), (0x2116, 0x2116), (0x2126, 0x2126),
        (0x2153, 0x2154), (0x215B, 0x215E), (0x2194, 0x2199), (0x2202, 0x2202), (0x2206, 0x2206), (0x220F, 0x220F), (0x2211, 0x2211),
        (0x221A, 0x221A), (0x221E, 0x221E), (0x222B, 0x222B),
        (0x25A0, 0x25A1), (0x25B2, 0x25B6), (0x25BC, 0x25C0), (0x25CA, 0x25CB), (0x25CF, 0x25CF)]
# The Terminal and the editor also show frames and bars.
LINES = [(0x2500, 0x259F)]
FONTS = [("Inter-Regular", MORE), ("Inter-SemiBold", MORE), ("JetBrainsMono-Regular", MORE + LINES)]


def outline(font, glyphs, name):
    pen = DecomposingRecordingPen(glyphs)
    glyphs[name].draw(pen)
    # A contour may start at another of its points and go round the other way: the points and the width say whether it is the
    # same drawing.
    return glyphs[name].width, {(float(p[0]), float(p[1])) for _, args in pen.value for p in args if p}


def alike(a, b):
    """The same drawing, up to a unit (one 1000th or 2048th of the size) that hinting may have moved a point by."""
    near = lambda p, q: abs(p[0] - q[0]) <= 1 and abs(p[1] - q[1]) <= 1
    return a[0] == b[0] and all(any(near(p, q) for q in y) for x, y in [(a[1], b[1]), (b[1], a[1])] for p in x)


def make(source, ranges, skip=()):
    font = TTFont(source)
    have = font.getBestCmap()
    options = subset.Options(hinting=False, notdef_outline=True, glyph_names=False, name_IDs=[0, 1, 2, 3, 4, 5, 6, 13, 14], layout_features=[])
    s = subset.Subsetter(options)
    s.populate(unicodes=[c for lo, hi in ranges for c in range(lo, hi + 1) if c in have and c not in skip])
    s.subset(font)
    font.flavor = None
    font.recalcTimestamp = False
    return font


def same(before, font, target):
    old, new = before.getBestCmap(), font.getBestCmap()
    a, b = before.getGlyphSet(), font.getGlyphSet()
    for c in old:
        if c not in new: raise SystemExit(f"{target}: U+{c:04X} would be lost")
        if not alike(outline(before, a, old[c]), outline(font, b, new[c])): raise SystemExit(f"{target}: U+{c:04X} is drawn differently in the source")


def main():
    files = [a for a in sys.argv[1:] if not a.startswith("--")]
    if len(files) != len(FONTS): raise SystemExit(__doc__)
    for source, (name, ranges) in zip(files, FONTS):
        font = make(source, MAIN)
        for part, f in [("sub", font), ("more", make(source, ranges, font.getBestCmap()))]:
            target = os.path.join(DIR, f"{name}-{part}.ttf")
            if os.path.exists(target): same(TTFont(target), f, target)
            if "--check" not in sys.argv: f.save(target)
            print(f"{name}-{part}.ttf: {len(f.getBestCmap())} characters, {os.path.getsize(target)} bytes")


main()

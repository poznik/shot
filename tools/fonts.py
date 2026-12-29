"""Build the fonts embedded in shot-core from the upstream Inter variable font.

    python tools/fonts.py <Inter-Variable.ttf>  # replace the two TTF subsets and tables
    python tools/fonts.py                       # rebuild tables from the committed subsets
    python tools/fonts.py --check               # verify the tables without writing

Source: Inter 4.001 (https://github.com/rsms/inter), SIL Open Font License 1.1, no reserved
font name. Writes static Regular (400) and Semi Bold (600) instances at the text optical size,
subset to Latin and Cyrillic, into crates/shot-core/assets/fonts/.

Shot does no OpenType shaping, so the subset carries no layout tables. Digits are mapped
straight to the tabular glyphs (`tnum`): sizes and counters do not jitter while they change.
Only the generated .bin files are embedded. Generation requires fontTools
(`python -m pip install fonttools`, tested with 4.62.1); ordinary builds do not need Python.
"""

import struct
import sys
from pathlib import Path

from fontTools import subset
from fontTools.pens.basePen import BasePen
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

OUT = Path(__file__).resolve().parent.parent / "crates" / "shot-core" / "assets" / "fonts"

WEIGHTS = {"Regular": 400, "SemiBold": 600}

DIGITS = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"]

UNICODES = [
    *range(0x20, 0x7F),  # Basic Latin
    *range(0xA0, 0x100),  # Latin-1: ×, ·, «», №-like signs
    *range(0x400, 0x460),  # Cyrillic
    *range(0x2010, 0x2028),  # dashes, quotes, bullet, ellipsis
    *range(0x2030, 0x203B),  # per mille, angle quotes
    0x2116,  # №
    *range(0x2190, 0x2194),  # arrows
    0x2212,  # minus
    0x2264,  # ≤
    0x2265,  # ≥
]


def build(source: Path, style: str, weight: int) -> Path:
    font = instancer.instantiateVariableFont(TTFont(source), {"wght": weight, "opsz": 14})

    tabular = {digit: f"{digit}.tf" for digit in DIGITS}
    for table in font["cmap"].tables:
        if table.isUnicode():
            for code, glyph in table.cmap.items():
                if glyph in tabular:
                    table.cmap[code] = tabular[glyph]

    options = subset.Options()
    options.layout_features = []
    options.drop_tables += ["GSUB", "GPOS", "GDEF", "STAT"]
    options.hinting = False
    options.name_IDs = ["*"]
    subsetter = subset.Subsetter(options)
    subsetter.populate(unicodes=UNICODES)
    subsetter.subset(font)

    path = OUT / f"Inter-{style}.ttf"
    font.recalcTimestamp = False
    font.save(path)
    return path


class OutlinePen(BasePen):
    """Resolve composites and implied midpoints once. See shot-core/src/text.rs."""

    def __init__(self, glyphs):
        super().__init__(glyphs)
        self.points = bytearray()

    def point(self, op, point):
        # Half font units retain quadratic midpoints exactly. Use two low bits of x
        # for the command. pack() also checks that the result fits signed 16 bits.
        x, y = point
        if int(x * 2) != x * 2 or int(y * 2) != y * 2:
            raise ValueError(f"unrepresentable outline point {point}")
        self.points += struct.pack("<hh", int(x * 2) * 4 + op, int(y * 2))

    def _moveTo(self, point):
        self.point(0, point)

    def _lineTo(self, point):
        self.point(1, point)

    def _qCurveToOne(self, control, end):
        self.point(2, control)
        self.point(3, end)


def tables(path: Path) -> bytes:
    """A fixed-size header, sorted glyph index and points, all little-endian."""
    font = TTFont(path)
    glyphs = font.getGlyphSet()
    cmap = font.getBestCmap()
    cap = font["glyf"][cmap[ord("H")]].yMax
    stem = font["glyf"][cmap[ord("I")]]
    metrics = font["hhea"]
    # Glyph zero retains the font's spacing and outline for unsupported characters.
    entries = [(0, ".notdef"), *sorted(cmap.items())]
    header = struct.pack(
        "<HHhhHH", len(entries), font["head"].unitsPerEm, metrics.ascent,
        metrics.descent, cap, stem.xMax - stem.xMin,
    )
    index = bytearray()
    pen = OutlinePen(glyphs)
    for code, name in entries:
        start = len(pen.points) // 4
        glyphs[name].draw(pen)
        end = len(pen.points) // 4
        index += struct.pack("<HHHH", code, font["hmtx"][name][0], start, end)
    return header + index + pen.points


def main() -> None:
    if len(sys.argv) > 2:
        sys.exit(__doc__)
    check = sys.argv[1:] == ["--check"]
    OUT.mkdir(parents=True, exist_ok=True)
    for style, weight in WEIGHTS.items():
        path = OUT / f"Inter-{style}.ttf"
        if len(sys.argv) == 2 and not check:
            path = build(Path(sys.argv[1]), style, weight)
        target = path.with_suffix(".bin")
        data = tables(path)
        if check:
            if not target.is_file() or target.read_bytes() != data:
                sys.exit(f"{target.name} is stale; run python tools/fonts.py")
        else:
            target.write_bytes(data)
        print(f"{target.name}: {len(data)} bytes")


if __name__ == "__main__":
    main()

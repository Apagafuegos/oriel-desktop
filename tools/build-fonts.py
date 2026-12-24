"""Makes the static TTF files that the desktop app embeds from the web fonts of oriel-design.

uv run --with fonttools --with brotli python tools/build-fonts.py <oriel-design>/fonts crates/oriel-ui/fonts
"""

import sys
import tempfile
from pathlib import Path

from fontTools.merge import Merger
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

FAMILIES = {
    "Albert Sans": (
        ["albert-sans-latin", "albert-sans-latin-ext"],
        {"Regular": 400, "Medium": 500, "SemiBold": 600, "Bold": 700},
    ),
    "JetBrains Mono": (
        ["jetbrains-mono-latin", "jetbrains-mono-latin-ext", "jetbrains-mono-cyrillic"],
        {"Regular": 400, "Medium": 500},
    ),
}

source, target = (Path(it) for it in sys.argv[1:3])
target.mkdir(parents=True, exist_ok=True)
for family, (parts, weights) in FAMILIES.items():
    for style, weight in weights.items():
        with tempfile.TemporaryDirectory() as folder:
            files = []
            for part in parts:
                font = instancer.instantiateVariableFont(TTFont(source / f"{part}.woff2"), {"wght": weight})
                font.flavor = None
                files.append(f"{folder}/{part}.ttf")
                font.save(files[-1])
            merged = Merger().merge(files)
        postscript = f"{family.replace(' ', '')}-{style}"
        legacy = family if style in ("Regular", "Bold") else f"{family} {style}"
        names = {1: legacy, 2: style if style == "Bold" else "Regular", 3: postscript, 4: f"{family} {style}", 6: postscript, 16: family, 17: style}
        for name_id, text in names.items():
            merged["name"].removeNames(nameID=name_id)
            merged["name"].setName(text, name_id, 3, 1, 0x409)
            merged["name"].setName(text, name_id, 1, 0, 0)
        merged["OS/2"].usWeightClass = weight
        merged["head"].macStyle = 1 if style == "Bold" else 0
        merged["OS/2"].fsSelection = (merged["OS/2"].fsSelection & ~0x61) | (0x20 if style == "Bold" else 0x40)
        merged.save(target / f"{postscript}.ttf")
        print(postscript, len(merged.getBestCmap()), "characters")

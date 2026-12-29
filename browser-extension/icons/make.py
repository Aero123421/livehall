"""Draws the icons: python3 icons/make.py (needs Pillow).

A black square with a hall in white: the arch of the roof, the two hangs of
the PA and the stage.
"""
from pathlib import Path
from PIL import Image, ImageDraw

HERE = Path(__file__).parent


def icon(n: int) -> Image.Image:
    s = n * 8
    im = Image.new("L", (s, s), 0)
    d = ImageDraw.Draw(im)
    w = max(int(round(s * 0.07)), 1)
    # The roof of a hall: an arch from wall to wall.
    d.arc([s * 0.14, s * 0.16, s * 0.86, s * 1.10], 180, 360, fill=255, width=w)
    # The two hangs of the PA under it.
    for x in (0.30, 0.62):
        d.rectangle([s * x, s * 0.40, s * (x + 0.08), s * 0.60], fill=255)
    # The stage.
    d.rectangle([s * 0.14, s * 0.74, s * 0.86, s * 0.84], fill=255)
    return im.resize((n, n), Image.LANCZOS).convert("RGBA")


for size in (16, 32, 48, 128):
    icon(size).save(HERE / f"{size}.png", optimize=True)

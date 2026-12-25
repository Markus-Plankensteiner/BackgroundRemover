"""Draws the program's icon: a figure lifted off a checkerboard. Usage: make_icon.py (writes into assets/)"""
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

S = 1024
out = Path(__file__).resolve().parent.parent / "assets"


def rounded(size, r):
    m = Image.new("L", (size, size), 0)
    ImageDraw.Draw(m).rounded_rectangle((0, 0, size - 1, size - 1), r, fill=255)
    return m


base = Image.new("RGBA", (S, S))
grad = Image.new("RGB", (1, S))
for y in range(S):
    t = y / S
    grad.putpixel((0, y), tuple(int(a + (b - a) * t) for a, b in zip((104, 170, 255), (54, 96, 226))))
grad = grad.resize((S, S))
# The right half has lost its background.
board = Image.new("RGB", (S, S), (46, 49, 57))
d = ImageDraw.Draw(board)
c = S // 8
for y in range(8):
    for x in range(8):
        if (x + y) % 2:
            d.rectangle((x * c, y * c, x * c + c - 1, y * c + c - 1), fill=(66, 70, 81))
grad.paste(board, (S // 2, 0), Image.new("L", (S, S), 255).crop((0, 0, S, S)))
base.paste(grad, (0, 0), rounded(S, 230))
figure = Image.new("L", (S, S), 0)
d = ImageDraw.Draw(figure)
d.ellipse((352, 190, 672, 510), fill=255)
d.rounded_rectangle((222, 560, 802, 1200), 270, fill=255)
figure = Image.composite(figure, Image.new("L", (S, S), 0), rounded(S, 230))
shadow = figure.filter(ImageFilter.GaussianBlur(26)).point(lambda v: v * 0.45)
base.paste((10, 16, 34), (0, 14), shadow)
base.paste((255, 255, 255), (0, 0), figure)
base.putalpha(Image.composite(base.getchannel("A"), Image.new("L", (S, S), 0), rounded(S, 230)))
base.resize((256, 256), Image.LANCZOS).save(out / "icon.png")
base.save(out / "icon.ico", sizes=[(n, n) for n in (16, 20, 24, 32, 40, 48, 64, 128, 256)])

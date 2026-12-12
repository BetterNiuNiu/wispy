"""Regenerate the placeholder icon set: a soft gradient orb.

Usage: python generate.py   (needs Pillow; writes files next to this script)
"""
import math
import os

from PIL import Image, ImageFilter

HERE = os.path.dirname(os.path.abspath(__file__))
TOP = (122, 196, 255)     # soft sky
BOTTOM = (148, 126, 240)  # quiet lavender


def orb(size: int) -> Image.Image:
    s = size * 4  # supersample for clean edges
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    px = img.load()
    c = (s - 1) / 2
    r = s * 0.44
    for y in range(s):
        for x in range(s):
            dx, dy = x - c, y - c
            d = math.hypot(dx, dy)
            if d > r:
                continue
            t = min(max((dx + dy) / (2 * r) + 0.5, 0), 1)  # diagonal gradient
            col = [TOP[i] + (BOTTOM[i] - TOP[i]) * t for i in range(3)]
            # soft highlight towards the upper left
            h = max(0.0, 1 - math.hypot(dx + r * 0.35, dy + r * 0.4) / (r * 0.9))
            col = [min(255, v + (255 - v) * 0.55 * h * h) for v in col]
            px[x, y] = (int(col[0]), int(col[1]), int(col[2]), 255)
    img = img.filter(ImageFilter.GaussianBlur(s / 400))
    return img.resize((size, size), Image.LANCZOS)


def main() -> None:
    big = orb(512)
    big.save(os.path.join(HERE, "icon.png"))
    orb(32).save(os.path.join(HERE, "32x32.png"))
    orb(128).save(os.path.join(HERE, "128x128.png"))
    orb(256).save(os.path.join(HERE, "128x128@2x.png"))
    big.save(
        os.path.join(HERE, "icon.ico"),
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )


if __name__ == "__main__":
    main()

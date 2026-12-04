"""Draw the Alt Hub icons (original artwork, no third-party logos).

A rounded dark tile with a hub: one core node and three satellite nodes on an arc,
joined by short spokes. Three accent colours mark the tray state.
Run: python -I assets/make_icons.py   (needs Pillow)
"""
import math
import os
import sys
from PIL import Image, ImageDraw

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "icons")
SS = 4  # supersampling
BASE = 256

VARIANTS = {
    "app": (182, 242, 58),       # lime: running
    "suspended": (255, 176, 32), # amber: G HUB running, writes suspended
    "official": (138, 143, 152), # grey: official tool in use
}


def draw(accent, size=BASE):
    S = size * SS
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    pad = int(S * 0.06)
    r = int(S * 0.22)
    d.rounded_rectangle([pad, pad, S - pad, S - pad], radius=r, fill=(20, 22, 27, 255))
    # subtle inner rim
    d.rounded_rectangle([pad, pad, S - pad, S - pad], radius=r, outline=(255, 255, 255, 22), width=max(2, S // 128))

    cx, cy = S * 0.5, S * 0.56
    core = S * 0.13
    orbit = S * 0.27
    node = S * 0.065
    spoke = max(3, int(S * 0.035))
    angles = [-150, -90, -30]
    for a in angles:
        t = math.radians(a)
        x, y = cx + orbit * math.cos(t), cy + orbit * math.sin(t)
        d.line([cx, cy, x, y], fill=accent + (255,), width=spoke)
    for a in angles:
        t = math.radians(a)
        x, y = cx + orbit * math.cos(t), cy + orbit * math.sin(t)
        d.ellipse([x - node, y - node, x + node, y + node], fill=accent + (255,))
    # core: ring with dark centre, reads well at 16 px
    d.ellipse([cx - core, cy - core, cx + core, cy + core], fill=accent + (255,))
    hole = core * 0.45
    d.ellipse([cx - hole, cy - hole, cx + hole, cy + hole], fill=(20, 22, 27, 255))
    return img.resize((size, size), Image.Resampling.LANCZOS)


def main():
    os.makedirs(OUT, exist_ok=True)
    for name, accent in VARIANTS.items():
        big = draw(accent)
        big.save(os.path.join(OUT, f"{name}.png"))
        sizes = [(16, 16), (20, 20), (24, 24), (32, 32), (40, 40), (48, 48), (64, 64), (128, 128), (256, 256)]
        # Render each size from scratch for crisp small icons.
        frames = [draw(accent, s[0]) for s in sizes]
        frames[-1].save(os.path.join(OUT, f"{name}.ico"), sizes=sizes, append_images=frames[:-1])
    print("ok", OUT)


if __name__ == "__main__":
    sys.exit(main())

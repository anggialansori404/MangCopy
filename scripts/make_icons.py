#!/usr/bin/env python3
"""Generate MangCopy app icons: two overlapping rounded squares (the copy
metaphor) — flat solid colors, no text. Renders a 1024px master with PIL
and downscales to the sizes Tauri needs in src-tauri/icons/.

Run: python3 scripts/make_icons.py
"""
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "src-tauri" / "icons"
MASTER = 1024

BACK = (100, 116, 139, 255)    # slate — the "original"
FRONT = (15, 118, 110, 255)    # deep teal — the "copy"
EDGE = (255, 255, 255, 255)    # separation stroke around the front square


def rounded(draw, box, radius, **kw):
    draw.rounded_rectangle(box, radius=radius, **kw)


def render_master() -> Image.Image:
    img = Image.new("RGBA", (MASTER, MASTER), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    # Back square: upper-left. Front square: lower-right, overlapping.
    size = 640
    back_xy = (96, 96)
    front_xy = (MASTER - 96 - size, MASTER - 96 - size)
    radius = 128
    rounded(draw, [back_xy, (back_xy[0] + size, back_xy[1] + size)], radius, fill=BACK)
    # White edge first (slightly larger), then the front square on top, so
    # the overlap reads cleanly at small sizes on any background.
    edge = 28
    rounded(
        draw,
        [(front_xy[0] - edge, front_xy[1] - edge),
         (front_xy[0] + size + edge, front_xy[1] + size + edge)],
        radius + edge,
        fill=EDGE,
    )
    rounded(draw, [front_xy, (front_xy[0] + size, front_xy[1] + size)], radius, fill=FRONT)
    return img


TEAL_BG = (15, 118, 110)       # solid brand background for installer art
MARK_BACK = (148, 180, 175)    # pale slate-teal "original" square
MARK_FRONT = (255, 255, 255)   # white "copy" square


def draw_mark(draw: ImageDraw.ImageDraw, cx: int, cy: int, size: int) -> None:
    """Overlapping rounded squares centred at (cx, cy), `size` px across."""
    sq = int(size * 0.72)
    off = (size - sq) // 2
    radius = int(sq * 0.2)
    x0, y0 = cx - size // 2, cy - size // 2
    draw.rounded_rectangle([x0, y0, x0 + sq, y0 + sq], radius=radius, fill=MARK_BACK)
    fx, fy = x0 + off * 2, y0 + off * 2
    draw.rounded_rectangle([fx, fy, fx + sq, fy + sq], radius=radius, fill=MARK_FRONT)


def installer_images() -> None:
    """NSIS header (150x57) and sidebar (164x314) BMPs, flat brand color."""
    out = ROOT / "installer"
    out.mkdir(parents=True, exist_ok=True)
    header = Image.new("RGB", (150, 57), TEAL_BG)
    draw_mark(ImageDraw.Draw(header), 32, 28, 44)
    header.save(out / "header.bmp", format="BMP")
    print("wrote installer/header.bmp (150x57)")
    sidebar = Image.new("RGB", (164, 314), TEAL_BG)
    draw_mark(ImageDraw.Draw(sidebar), 82, 92, 104)
    sidebar.save(out / "sidebar.bmp", format="BMP")
    print("wrote installer/sidebar.bmp (164x314)")


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    master = render_master()
    targets = {
        "32x32.png": 32,
        "128x128.png": 128,
        "128x128@2x.png": 256,
        "icon.png": 512,
    }
    for name, size in targets.items():
        master.resize((size, size), Image.LANCZOS).save(OUT / name)
        print(f"wrote {name} ({size}x{size})")
    ico_sizes = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    master.save(OUT / "icon.ico", format="ICO", sizes=ico_sizes)
    print("wrote icon.ico", ico_sizes)
    installer_images()


if __name__ == "__main__":
    main()

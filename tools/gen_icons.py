#!/usr/bin/env python3
"""Generate mdx Sculptural Monolith (建筑切面) SVG, PNG, and multi-size ICO assets."""

import re
from pathlib import Path
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"

MONOLITH_PATHS = [
    "M 19.8 3.0 H 54.4 C 57.5 3.0 58.0 4.9 55.7 7.2 L 18.2 44.7 C 15.8 47.1 12.8 47.1 10.0 45.2 L 5.0 41.8 C 3.4 40.7 3.0 39.0 3.0 36.8 V 22.8 C 3.0 16.0 10.5 6.8 19.8 3.0 Z",
    "M 39.1 29.8 V 54.5 C 39.1 58.6 36.2 61.0 32.0 61.0 H 9.5 C 6.6 61.0 6.1 59.2 8.2 57.1 L 36.6 28.7 C 37.9 27.4 39.1 28.0 39.1 29.8 Z",
    "M 42.1 25.0 C 42.1 22.2 44.0 19.4 46.8 17.8 C 48.6 16.8 50.8 17.2 52.8 18.6 L 58.8 22.8 C 60.2 23.8 61.0 25.4 61.0 27.6 V 38.5 C 61.0 47.8 52.6 57.0 44.8 60.3 C 43.1 61.0 42.1 60.1 42.1 58.3 Z",
]

LOGO_SVG = (
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">\n'
    + "\n".join(f'  <path d="{d}" fill="currentColor"/>' for d in MONOLITH_PATHS)
    + "\n</svg>\n"
)


def tile_svg(bg: str, fg: str, stroke: str) -> str:
    paths = "\n".join(f'    <path d="{d}"/>' for d in MONOLITH_PATHS)
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512">
  <rect x="8" y="8" width="496" height="496" rx="112" fill="{bg}" stroke="{stroke}" stroke-width="4"/>
  <g transform="translate(88 88) scale(5.25)" fill="{fg}">
{paths}
  </g>
</svg>
"""


def sample_svg_path(d: str, offset: float, scale: float) -> list[tuple[float, float]]:
    tokens = re.findall(r"[MLHVQCZmlhvqcz]|[-+]?(?:\d*\.\d+|\d+)", d)
    pts: list[tuple[float, float]] = []
    i = 0
    cmd = ""
    cx, cy = 0.0, 0.0
    while i < len(tokens):
        if tokens[i].isalpha():
            cmd = tokens[i]
            i += 1
            if cmd in ("Z", "z"):
                continue
        if cmd == "M":
            cx, cy = float(tokens[i]), float(tokens[i + 1])
            pts.append((offset + cx * scale, offset + cy * scale))
            i += 2
            cmd = "L"
        elif cmd == "L":
            cx, cy = float(tokens[i]), float(tokens[i + 1])
            pts.append((offset + cx * scale, offset + cy * scale))
            i += 2
        elif cmd == "H":
            cx = float(tokens[i])
            pts.append((offset + cx * scale, offset + cy * scale))
            i += 1
        elif cmd == "V":
            cy = float(tokens[i])
            pts.append((offset + cx * scale, offset + cy * scale))
            i += 1
        elif cmd == "C":
            x1, y1, x2, y2, x3, y3 = map(float, tokens[i : i + 6])
            i += 6
            for s in range(1, 41):
                t = s / 40.0
                mt = 1.0 - t
                px = mt**3 * cx + 3 * mt**2 * t * x1 + 3 * mt * t**2 * x2 + t**3 * x3
                py = mt**3 * cy + 3 * mt**2 * t * y1 + 3 * mt * t**2 * y2 + t**3 * y3
                pts.append((offset + px * scale, offset + py * scale))
            cx, cy = x3, y3
        elif cmd == "Q":
            x1, y1, x2, y2 = map(float, tokens[i : i + 4])
            i += 4
            for s in range(1, 31):
                t = s / 30.0
                mt = 1.0 - t
                px = mt**2 * cx + 2 * mt * t * x1 + t**2 * x2
                py = mt**2 * cy + 2 * mt * t * y1 + t**2 * y2
                pts.append((offset + px * scale, offset + py * scale))
            cx, cy = x2, y2
    return pts


def render_tile_png(
    size: int,
    bg: tuple[int, int, int, int],
    fg: tuple[int, int, int, int],
    border: tuple[int, int, int, int],
    *,
    margin_ratio: float = 8.0 / 512.0,
    radius_ratio: float = 112.0 / 512.0,
    mark_ratio: float = 336.0 / 512.0,
    border_ratio: float = 4.0 / 512.0,
    supersample: int = 4,
) -> Image.Image:
    canvas_size = size * supersample
    img = Image.new("RGBA", (canvas_size, canvas_size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)

    margin = margin_ratio * canvas_size
    radius = radius_ratio * canvas_size
    border_w = max(1, round(border_ratio * canvas_size))

    draw.rounded_rectangle(
        [margin, margin, canvas_size - margin - 1, canvas_size - margin - 1],
        radius=radius,
        fill=bg,
        outline=border,
        width=border_w,
    )

    mark_box = mark_ratio * canvas_size
    offset = (canvas_size - mark_box) * 0.5
    scale = mark_box / 64.0
    for d in MONOLITH_PATHS:
        draw.polygon(sample_svg_path(d, offset, scale), fill=fg)

    return img.resize((size, size), Image.Resampling.LANCZOS)


def main() -> None:
    ASSETS.mkdir(parents=True, exist_ok=True)

    (ASSETS / "logo.svg").write_text(LOGO_SVG, encoding="utf-8")
    (ASSETS / "icon-light.svg").write_text(
        tile_svg("#FAF9F6", "#141413", "rgba(20,20,19,0.12)"),
        encoding="utf-8",
    )
    (ASSETS / "icon-dark.svg").write_text(
        tile_svg("#141413", "#FAF9F6", "rgba(250,249,246,0.14)"),
        encoding="utf-8",
    )

    light_bg = (250, 249, 246, 255)
    light_fg = (20, 20, 19, 255)
    light_border = (20, 20, 19, 30)

    dark_bg = (20, 20, 19, 255)
    dark_fg = (250, 249, 246, 255)
    dark_border = (250, 249, 246, 36)

    render_tile_png(512, light_bg, light_fg, light_border, supersample=4).save(
        ASSETS / "icon-light.png", format="PNG"
    )
    render_tile_png(512, dark_bg, dark_fg, dark_border, supersample=4).save(
        ASSETS / "icon-dark.png", format="PNG"
    )

    ico_sizes = [256, 128, 64, 48, 32, 24, 16]
    ico_frames: list[Image.Image] = []
    for s in ico_sizes:
        if s <= 32:
            frame = render_tile_png(
                s,
                light_bg,
                light_fg,
                (20, 20, 19, 44),
                margin_ratio=1.0 / 64.0,
                radius_ratio=0.22,
                mark_ratio=0.72,
                border_ratio=1.0 / 32.0,
                supersample=8,
            )
        else:
            frame = render_tile_png(
                s,
                light_bg,
                light_fg,
                light_border,
                supersample=4,
            )
        ico_frames.append(frame)

    ico_frames[0].save(
        ASSETS / "icon.ico",
        format="ICO",
        append_images=ico_frames[1:],
        bitmap_format="bmp",
    )


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Generate mdx Folded Wing (折锋) SVG, PNG, and multi-size ICO assets."""

from pathlib import Path
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"

MARK_POLYGONS = [
    [(11.0, 13.0), (20.0, 13.0), (32.0, 25.0), (44.0, 13.0), (53.0, 13.0), (53.0, 16.0), (32.0, 37.0), (11.0, 16.0)],
    [(11.0, 21.5), (19.5, 30.0), (19.5, 50.0), (11.0, 50.0)],
    [(53.0, 21.5), (44.5, 30.0), (44.5, 50.0), (53.0, 50.0)],
]

LOGO_SVG = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <path d="M 11 13 H 20 L 32 25 L 44 13 H 53 V 16 L 32 37 L 11 16 Z" fill="currentColor"/>
  <path d="M 11 21.5 L 19.5 30 V 50 H 11 Z" fill="currentColor"/>
  <path d="M 53 21.5 L 44.5 30 V 50 H 53 Z" fill="currentColor"/>
</svg>
"""


def tile_svg(bg: str, fg: str, stroke: str) -> str:
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512">
  <rect x="8" y="8" width="496" height="496" rx="112" fill="{bg}" stroke="{stroke}" stroke-width="4"/>
  <g transform="translate(88 88) scale(5.25)" fill="{fg}">
    <path d="M 11 13 H 20 L 32 25 L 44 13 H 53 V 16 L 32 37 L 11 16 Z"/>
    <path d="M 11 21.5 L 19.5 30 V 50 H 11 Z"/>
    <path d="M 53 21.5 L 44.5 30 V 50 H 53 Z"/>
  </g>
</svg>
"""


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
    for poly in MARK_POLYGONS:
        pts = [(offset + x * scale, offset + y * scale) for (x, y) in poly]
        draw.polygon(pts, fill=fg)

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
                mark_ratio=0.74,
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

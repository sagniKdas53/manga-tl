"""Draw the browser release gate's synthetic page: four speech bubbles of invented filler text.

No corpus image is used or needed. The page is a white sheet with two panel borders and four
outlined elliptical bubbles, each holding one vertical column of the filler text the gate's
mock-router scenario knows (targets A-D of ``mock-router/scenarios/refusal-gate.json``). The
local detectors (YOLO bubbles, text detection) find them; the scripted OCR model then reads them.

``--variant`` changes a few pixels in the margin so each run's upload is a fresh image: the app
treats a byte-identical upload as a duplicate and clones the earlier page instead of processing it.

    python validation/fixtures/synthetic_page.py --out page.png --variant 1 [--font /path/to/cjk.ttf]
"""

from __future__ import annotations

import argparse
import json
import subprocess
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

WIDTH, HEIGHT = 1200, 1700
SCENARIO = Path(__file__).resolve().parent.parent / "mock-router" / "scenarios" / "refusal-gate.json"
# Bubble centres, right to left and top to bottom as a manga page reads.
CENTRES = [(880, 420), (330, 420), (880, 1230), (330, 1230)]
GLYPH = 64


def find_cjk_font(explicit: str | None) -> str:
    if explicit:
        return explicit
    try:
        out = subprocess.run(["fc-list", ":lang=ja", "file"], capture_output=True, text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError) as exc:
        raise SystemExit(f"no Japanese font found (fc-list failed: {exc}); pass --font") from exc
    paths = sorted(line.split(":")[0].strip() for line in out.splitlines() if line.strip())
    # Prefer a real outline font (Noto CJK, IPA, WenQuanYi) over a bitmap one.
    for keyword in ("NotoSansCJK", "NotoSerifCJK", "ipag", "wqy", ""):
        for path in paths:
            if keyword.lower() in path.lower() and not path.lower().endswith((".pcf", ".pcf.gz")):
                return path
    raise SystemExit("no Japanese font found; install fonts-noto-cjk or pass --font")


def draw_page(font_path: str, variant: int) -> Image.Image:
    sources = [t["source"] for _, t in sorted(json.loads(SCENARIO.read_text(encoding="utf-8"))["targets"].items())]
    image = Image.new("RGB", (WIDTH, HEIGHT), "white")
    draw = ImageDraw.Draw(image)
    font = ImageFont.truetype(font_path, GLYPH)
    # Two panels.
    draw.rectangle((40, 40, WIDTH - 40, 830), outline="black", width=6)
    draw.rectangle((40, 870, WIDTH - 40, HEIGHT - 40), outline="black", width=6)
    for (cx, cy), text in zip(CENTRES, sources, strict=True):
        half_h = (len(text) * (GLYPH + 8)) // 2 + 70
        draw.ellipse((cx - 150, cy - half_h, cx + 150, cy + half_h), fill="white", outline="black", width=5)
        y = cy - (len(text) * (GLYPH + 8)) // 2
        for ch in text:
            draw.text((cx, y), ch, font=font, fill="black", anchor="mt")
            y += GLYPH + 8
    # The variant mark: a short row of light-grey pixels in the bottom margin.
    for bit in range(16):
        if variant >> bit & 1:
            image.putpixel((60 + bit * 3, HEIGHT - 20), (200, 200, 200))
    image.putpixel((56, HEIGHT - 20), (201, 200, 200))
    return image


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", required=True)
    parser.add_argument("--variant", type=int, default=0)
    parser.add_argument("--font")
    args = parser.parse_args()
    draw_page(find_cjk_font(args.font), args.variant).save(args.out, "PNG")


if __name__ == "__main__":
    main()

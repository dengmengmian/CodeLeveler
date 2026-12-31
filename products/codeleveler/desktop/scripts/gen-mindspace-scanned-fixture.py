#!/usr/bin/env python3
"""Generate the deterministic synthetic scanned-PDF fixture used by the
MindSpace visual/OCR acceptance (`mindspace-final-visual.mjs`).

The fixture is an image-only PDF page (no text layer) so the in-app PDF.js
reader renders it and the OCR/visual path is exercised through the human
consent flow. Output path defaults to `docs/dev/mindspace-r4/fixtures/scanned.pdf`
under the repository root. No user data is read.
"""
from __future__ import annotations

import argparse
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

CJK_FONTS = [
    "/System/Library/Fonts/PingFang.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/System/Library/Fonts/STHeiti Light.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
]
LATIN_FONTS = [
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
]


def load_font(size: int, prefer_cjk: bool) -> ImageFont.FreeTypeFont:
    paths = (CJK_FONTS + LATIN_FONTS) if prefer_cjk else (LATIN_FONTS + CJK_FONTS)
    for path in paths:
        if Path(path).exists():
            try:
                return ImageFont.truetype(path, size)
            except OSError:
                continue
    return ImageFont.load_default()


def build_page(output: Path) -> None:
    width, height = 1240, 1754  # A4 at ~150 dpi
    image = Image.new("RGB", (width, height), "white")
    draw = ImageDraw.Draw(image)
    title_font = load_font(64, prefer_cjk=True)
    body_font = load_font(36, prefer_cjk=True)
    small_font = load_font(26, prefer_cjk=False)
    lines = [
        ("ALPHA_R4_PDF", title_font, 160),
        ("部署窗口 2026 年生效", body_font, 300),
        ("Synthetic scanned fixture for MindSpace OCR acceptance.", small_font, 420),
        ("No real document or personal data is present in this page.", small_font, 470),
    ]
    for text, font, y in lines:
        draw.text((90, y), text, fill="black", font=font)
    draw.rectangle((80, 120, width - 80, height - 120), outline="black", width=3)
    # A slight gray tint simulates a scanned page background without OCR text layer.
    overlay = Image.new("RGB", (width, height), (244, 244, 240))
    blended = Image.blend(image, overlay, 0.12)
    blended.save(output, "PDF", resolution=150.0)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--out",
        default=str(
            Path(__file__).resolve().parents[4]
            / "docs/dev/mindspace-r4/fixtures/scanned.pdf"
        ),
    )
    args = parser.parse_args()
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    build_page(out)
    print(f"wrote {out} ({out.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

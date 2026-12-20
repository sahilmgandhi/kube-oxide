#!/usr/bin/env python3
"""Regenerate docs/images/social-preview.png (1280x640, #102).

Run: python3 docs/images/social-preview.py
Needs Pillow and DejaVu fonts. Claims are deliberately soft:
startup figures in docs/index.html were measured on the
pre-multicall builds, so no size/speed multiplier is printed
here until the single binary is re-measured. The PNG itself is
gitignored (docs/images/*.png); upload it in the GitHub repo
settings (Social preview) by hand after regenerating.
"""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

W, H = 1280, 640
BG = (13, 17, 23)
FG = (230, 237, 243)
MUTED = (139, 148, 158)
ACCENT = (57, 197, 207)
GREEN = (63, 185, 80)
CARD = (22, 27, 34)
BORDER = (48, 54, 61)

FONT_DIR = Path("/usr/share/fonts/truetype/dejavu")


def font(name: str, size: int) -> ImageFont.FreeTypeFont:
    return ImageFont.truetype(str(FONT_DIR / name), size)


def main() -> None:
    img = Image.new("RGB", (W, H), BG)
    draw = ImageDraw.Draw(img)

    draw.text((72, 64), "kube-", font=font("DejaVuSans-Bold.ttf", 84), fill=FG)
    oxide_x = 72 + draw.textlength("kube-", font=font("DejaVuSans-Bold.ttf", 84))
    draw.text((oxide_x, 64), "oxide", font=font("DejaVuSans-Bold.ttf", 84), fill=ACCENT)
    draw.text(
        (72, 176),
        "k9s · kubectl · helm · krew",
        font=font("DejaVuSans.ttf", 40),
        fill=GREEN,
    )
    draw.text(
        (72, 240),
        "The Kubernetes tools you",
        font=font("DejaVuSans.ttf", 34),
        fill=MUTED,
    )
    draw.text(
        (72, 288),
        "use every day, in Rust.",
        font=font("DejaVuSans.ttf", 34),
        fill=MUTED,
    )

    rows = [
        ("k9s-oxide", "k9so"),
        ("kubectl-oxide", "ko-ctl"),
        ("helm-oxide", "h-o"),
        ("krew-oxide", "k-o"),
    ]
    mono = font("DejaVuSansMono.ttf", 30)
    for i, (name, short) in enumerate(rows):
        y = 384 + i * 48
        draw.text((72, y), name, font=mono, fill=FG)
        draw.text((420, y), short, font=mono, fill=MUTED)

    # Right-hand card: what else rides along, no unverified stats.
    draw.rounded_rectangle([760, 96, 1208, 544], radius=16, fill=CARD, outline=BORDER)
    draw.text((800, 132), "$ kube-oxide k9s -A", font=mono, fill=GREEN)
    lines = [
        "one multicall binary",
        "ms-scale startup",
        "JSON CLI + MCP server",
        "read-only by default",
        "conform · stern · tree",
        "popeye · capacity · kubecm",
    ]
    for i, line in enumerate(lines):
        draw.text(
            (800, 208 + i * 52),
            line,
            font=font("DejaVuSans.ttf", 27),
            fill=FG if i % 2 == 0 else MUTED,
        )

    out = Path(__file__).with_name("social-preview.png")
    img.save(out)
    print(f"wrote {out} ({W}x{H})")


if __name__ == "__main__":
    main()

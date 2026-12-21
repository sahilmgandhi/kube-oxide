#!/usr/bin/env python3
"""Regenerate README screenshots: run the TUI (demo data) in tmux,
capture panes with escape sequences, render to SVG (for the repo)
and PNG (for eyeballing)."""
import os, re, shlex, shutil, subprocess, sys, time
try:
    from PIL import Image, ImageDraw, ImageFont
except ImportError:
    Image = ImageDraw = ImageFont = None

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "docs", "images")
BIN = os.environ.get("K9S_OXIDE_BIN",
                     os.path.join(ROOT, "target", "debug", "kube-oxide"))

def find_font(env_var, candidates):
    override = os.environ.get(env_var)
    if override:
        return override
    for path in candidates:
        if os.path.isfile(path):
            return path
    return None

FONT = find_font("SCREENSHOT_FONT", [
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/System/Library/Fonts/Menlo.ttc",
    "/Library/Fonts/DejaVuSansMono.ttf",
    os.path.expanduser("~/Library/Fonts/DejaVuSansMono.ttf"),
])
FONT_BOLD = find_font("SCREENSHOT_FONT_BOLD", [
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
    "/System/Library/Fonts/Menlo.ttc",
    "/Library/Fonts/DejaVuSansMono-Bold.ttf",
    os.path.expanduser("~/Library/Fonts/DejaVuSansMono-Bold.ttf"),
]) or FONT

def check_prereqs():
    problems = []
    if not os.path.isfile(BIN) or not os.access(BIN, os.X_OK):
        problems.append(f"{BIN} not found/executable; run `cargo build` "
                        "first (or set K9S_OXIDE_BIN)")
    if shutil.which("tmux") is None:
        problems.append("tmux not found on PATH")
    if Image is None:
        problems.append("Pillow not installed (pip install pillow); "
                        "PNG rendering needs it")
    if not FONT or not os.path.isfile(FONT):
        problems.append("no monospace font found; set SCREENSHOT_FONT "
                        "(and SCREENSHOT_FONT_BOLD)")
    if problems:
        for problem in problems:
            print("error:", problem, file=sys.stderr)
        sys.exit(2)
COLS, ROWS = 132, 36
CELL_W, CELL_H, FONT_SIZE, PAD = 9, 18, 15, 14
BG, FG = (10, 12, 16), (220, 220, 220)

ANSI = re.compile(r"\x1b\[([0-9;]*)m")
COLORS_256 = []
for i in range(16):
    COLORS_256.append([(0,0,0),(205,0,0),(0,205,0),(205,205,0),(0,0,238),(205,0,205),
                       (0,205,205),(229,229,229),(127,127,127),(255,0,0),(0,255,0),
                       (255,255,0),(92,92,255),(255,0,255),(0,255,255),(255,255,255)][i])
levels = [0, 95, 135, 175, 215, 255]
for r in levels:
    for g in levels:
        for b in levels:
            COLORS_256.append((r, g, b))
for i in range(24):
    v = 8 + 10 * i
    COLORS_256.append((v, v, v))

def parse_line(line):
    """Yield (text, fg, bg, bold) runs from one ANSI line."""
    fg, bg, bold = FG, BG, False
    pos = 0
    for m in ANSI.finditer(line):
        if m.start() > pos:
            yield line[pos:m.start()], fg, bg, bold
        codes = [int(c) if c else 0 for c in m.group(1).split(";")]
        i = 0
        while i < len(codes):
            c = codes[i]
            if c == 0: fg, bg, bold = FG, BG, False
            elif c == 1: bold = True
            elif c == 22: bold = False
            elif 30 <= c <= 37: fg = COLORS_256[c - 30]
            elif 40 <= c <= 47: bg = COLORS_256[c - 40]
            elif 90 <= c <= 97: fg = COLORS_256[c - 90 + 8]
            elif 100 <= c <= 107: bg = COLORS_256[c - 100 + 8]
            elif c == 39: fg = FG
            elif c == 49: bg = BG
            elif c in (38, 48) and i + 1 < len(codes):
                if codes[i+1] == 5 and i + 2 < len(codes):
                    col = COLORS_256[codes[i+2] % 256]; i += 2
                elif codes[i+1] == 2 and i + 4 < len(codes):
                    col = tuple(codes[i+2:i+5]); i += 4
                else:
                    col = FG if c == 38 else BG
                if c == 38: fg = col
                else: bg = col
            i += 1
        pos = m.end()
    if pos < len(line):
        yield line[pos:], fg, bg, bold

def render(lines, path):
    img = Image.new("RGB", (COLS * CELL_W + PAD * 2, ROWS * CELL_H + PAD * 2), BG)
    draw = ImageDraw.Draw(img)
    font = ImageFont.truetype(FONT, FONT_SIZE)
    bold_font = ImageFont.truetype(FONT_BOLD, FONT_SIZE)
    for row, line in enumerate(lines[:ROWS]):
        x = PAD
        y = PAD + row * CELL_H
        for text, fg, bg, bold in parse_line(line):
            for ch in text:
                if bg != BG:
                    draw.rectangle([x, y, x + CELL_W, y + CELL_H], fill=bg)
                if ch != " ":
                    draw.text((x, y + 1), ch, font=bold_font if bold else font, fill=fg)
                x += CELL_W
    img.save(path)
    print("wrote", path)

def esc(text):
    return (text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;"))

def render_svg(lines, path):
    w, h = COLS * CELL_W + PAD * 2, ROWS * CELL_H + PAD * 2
    parts = [f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" '
             f'viewBox="0 0 {w} {h}" font-family="ui-monospace, SFMono-Regular, Menlo, Consolas, monospace" '
             f'font-size="{FONT_SIZE}">',
             f'<rect width="{w}" height="{h}" fill="rgb{BG}"/>']
    for row, line in enumerate(lines[:ROWS]):
        x = PAD
        y = PAD + row * CELL_H
        for text, fg, bg, bold in parse_line(line):
            if bg != BG:
                parts.append(f'<rect x="{x}" y="{y}" width="{len(text) * CELL_W}" '
                             f'height="{CELL_H}" fill="rgb{bg}"/>')
            if text.strip():
                weight = ' font-weight="bold"' if bold else ""
                parts.append(f'<text x="{x}" y="{y + FONT_SIZE}" fill="rgb{fg}"{weight} '
                             f'xml:space="preserve">{esc(text)}</text>')
            x += len(text) * CELL_W
    parts.append("</svg>")
    with open(path, "w") as f:
        f.write("\n".join(parts))
    print("wrote", path)

def tmux(*args):
    subprocess.run(["tmux", *args], check=False, capture_output=True)

def capture(name, keys):
    tmux("kill-session", "-t", "ko-shots")
    tmux("new-session", "-d", "-s", "ko-shots", "-x", str(COLS), "-y", str(ROWS),
         f"TERM=xterm-256color COLORTERM=truecolor {shlex.quote(BIN)} --demo -A --splashless")
    time.sleep(2)
    for key in keys:
        if key == "Enter":
            tmux("send-keys", "-t", "ko-shots", "Enter")
        else:
            tmux("send-keys", "-t", "ko-shots", "-l", key)
        time.sleep(0.9)
    out = subprocess.run(["tmux", "capture-pane", "-t", "ko-shots", "-p", "-e"],
                         capture_output=True, text=True).stdout
    tmux("kill-session", "-t", "ko-shots")
    lines = out.splitlines()
    render(lines, os.path.join(OUT, name))
    render_svg(lines, os.path.join(OUT, name.replace(".png", ".svg")))

check_prereqs()
os.makedirs(OUT, exist_ok=True)
capture("pods.png", [])
capture("describe.png", ["d"])
capture("logs.png", ["j", "l"])
capture("pulse.png", [":pulse", "Enter"])

# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Draw the README's result charts as SVG, in a light and a dark version.

    python tests/readme_charts.py

The numbers are the measured results in docs/performance.md; change them there and here together.
The charts are written to docs/images.
"""
from pathlib import Path
from xml.sax.saxutils import escape

OUT = Path(__file__).resolve().parent.parent / "docs" / "images"

THEMES = {
    "light": {"surface": "#ffffff", "text": "#191919", "muted": "#666666", "grid": "#e6e6e6",
              "without": "#f47230", "with": "#257de0"},
    "dark": {"surface": "#191919", "text": "#efefef", "muted": "#9c9c9c", "grid": "#333333",
             "without": "#e76624", "with": "#338ced"},
}

# name: (title, note, axis maximum, value format, rows of (label, without, with))
CHARTS = {
    "answers": ("Questions about the code answered correctly",
                "8 questions on SIECode's own source, each answer checked against the code", 100,
                lambda v: f"{v:g}%",
                [("Claude Sonnet (Claude Code)", 81, 100),
                 ("GPT-6.1-Sol (Codex)", 86, 96),
                 ("GPT-6-Luna (Codex)", 62, 96),
                 ("Local Qwen3.6 35B, SIECode's agent", 63, 96)]),
    "sessions": ("A fresh session finishes work an earlier session started",
                 "3 tasks each, checked by hidden tests; without SIECode the new session starts blind", 3,
                 lambda v: f"{v:g}/3",
                 [("Claude Haiku", 0, 3),
                  ("Claude Sonnet", 0, 3),
                  ("GPT-6.1-Sol (Codex)", 0, 3),
                  ("GPT-6-Luna (Codex)", 0, 2),
                  ("Local Qwen3.6 35B", 0, 2)]),
    "calls": ("Tool calls Claude needed for the same 8 questions",
              "Fewer calls means less reading, fewer tokens and a lower bill: the cost fell by half", 60,
              lambda v: f"{v:g}",
              [("Claude Haiku", 53, 27),
               ("Claude Sonnet", 28, 15)]),
    "context": ("Largest context the local model needed in one task",
                "Thousands of tokens. The model's memory must hold this much, so a smaller need leaves room for a larger model", 110,
                lambda v: f"{v:g}k",
                [("Answering a question", 13, 18),
                 ("Changing the code", 68, 34),
                 ("Continuing earlier work", 105, 37)]),
}

WIDTH, LABEL, RIGHT, BAR, GAP, ROW_GAP = 820, 290, 70, 18, 2, 18


def svg(chart, theme):
    title, note, top, fmt, rows = chart
    c = THEMES[theme]
    plot = WIDTH - LABEL - RIGHT
    head = 92
    height = head + len(rows) * (2 * BAR + GAP + ROW_GAP) + 10
    font = 'font-family="-apple-system,BlinkMacSystemFont,Segoe UI,Helvetica,Arial,sans-serif"'
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{height}" viewBox="0 0 {WIDTH} {height}" {font} role="img">',
           f'<title>{escape(title)}</title>',
           f'<rect width="{WIDTH}" height="{height}" rx="8" fill="{c["surface"]}"/>',
           f'<text x="20" y="30" font-size="17" font-weight="600" fill="{c["text"]}">{escape(title)}</text>',
           f'<text x="20" y="51" font-size="12.5" fill="{c["muted"]}">{escape(note)}</text>']
    # The legend: a swatch beside each name, the names in the text color.
    x = 20
    for key, name in (("without", "Without SIECode"), ("with", "With SIECode")):
        out.append(f'<rect x="{x}" y="66" width="12" height="12" rx="3" fill="{c[key]}"/>')
        out.append(f'<text x="{x + 18}" y="76.5" font-size="12.5" fill="{c["text"]}">{name}</text>')
        x += 150
    for step in range(5):
        gx = LABEL + plot * step / 4
        out.append(f'<line x1="{gx:.1f}" y1="{head - 6}" x2="{gx:.1f}" y2="{height - 12}" stroke="{c["grid"]}" stroke-width="1"/>')
    y = head
    for label, without, with_ in rows:
        out.append(f'<text x="{LABEL - 12}" y="{y + BAR + 5}" font-size="13" text-anchor="end" fill="{c["text"]}">{escape(label)}</text>')
        for offset, key, value in ((0, "without", without), (BAR + GAP, "with", with_)):
            length = max(plot * value / top, 3)
            by = y + offset
            # Square at the baseline, a 4px rounded data end.
            out.append(f'<path d="M{LABEL},{by} h{length - 4:.1f} a4,4 0 0 1 4,4 v{BAR - 8} a4,4 0 0 1 -4,4 h{-(length - 4):.1f} z" fill="{c[key]}"/>'
                       if length > 8 else f'<rect x="{LABEL}" y="{by}" width="{length:.1f}" height="{BAR}" fill="{c[key]}"/>')
            weight = ' font-weight="600"' if key == "with" else ""
            out.append(f'<text x="{LABEL + length + 6:.1f}" y="{by + BAR - 4}" font-size="12.5"{weight} fill="{c["text"]}">{fmt(value)}</text>')
        y += 2 * BAR + GAP + ROW_GAP
    out.append('</svg>')
    return "\n".join(out) + "\n"


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    for name, chart in CHARTS.items():
        for theme in THEMES:
            (OUT / f"{name}-{theme}.svg").write_text(svg(chart, theme), encoding="utf8", newline="\n")
    print("wrote", len(CHARTS) * len(THEMES), "charts to", OUT)


if __name__ == "__main__":
    main()

"""Rebuild Kitty's embedded transparent PNGs from the adjacent SVG sources (librsvg)."""
import base64
import re
import subprocess
from pathlib import Path


def render(source, color, size):
    svg = source.read_text()
    if color:
        svg = re.sub(r' color="#[0-9a-fA-F]{6}"', f' color="{color}"', svg, count=1)
        if source.stem in {"skip-back", "skip-forward"}:
            svg = svg.replace("</svg>", '<circle cx="16" cy="16" r="15" fill="none" stroke="currentColor"/></svg>')
    return subprocess.check_output(
        ["rsvg-convert", "--width", str(size), "--height", str(size)],
        input=svg.encode(),
    )


if __name__ == "__main__":
    for source in sorted(Path(__file__).parent.glob("*.svg")):
        transport = source.stem in {"play", "pause", "skip-back", "skip-forward"}
        states = {"": None, "-focus": "#93F1F1" if transport else "#151020"}
        if source.stem in {"thumbs-up", "thumbs-down"}:
            states["-selected"] = "#BD99FF"
        for suffix, color in states.items():
            png = render(source, color, 128 if transport else 80)
            source.with_name(source.stem + suffix + ".b64").write_bytes(base64.b64encode(png))

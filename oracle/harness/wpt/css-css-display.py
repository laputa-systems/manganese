"""Compare font availability and glyph advances with the pinned engines."""

import hashlib
import os
from pathlib import Path

from dom_replay import Case, run

# test-web serves text tests under Text/input and exposes its pinned fonts here.
FONT = Path('Ref/input/wpt-import/fonts/Ahem.ttf')


def prepare(pages: Path) -> None:
    if not (filename := os.getenv('AHEM_TTF')):
        raise ValueError('set AHEM_TTF to the pinned WPT fonts/Ahem.ttf')
    data = Path(filename).read_bytes()
    if hashlib.sha256(data).hexdigest() != 'b719ecb31c5b21fc573c03f6421c74ac63c271a5a3ff841e34f9705fb94b8448':
        raise ValueError('unexpected Ahem.ttf digest')
    target = pages / FONT
    target.parent.mkdir(parents=True)
    target.write_bytes(data)


if __name__ == '__main__':
    cases = [
        Case(name, "[a.offsetWidth, Array.from(document.fonts).map(f => f.status)].join('|')",
             '128|loaded', f"""<style>
                @font-face {{font-family: Probe; src: url('../../{FONT}{query}') format('truetype')}}
                #a {{font: 32px Probe, serif}}
             </style><span id="a">iiii</span>""")
        for name, query in [('font-metrics', ''), ('font-metrics-query', '?v=42')]
    ]
    run('Compare TrueType loading and layout. Set AHEM_TTF to the pinned WPT fonts/Ahem.ttf.', cases, prepare=prepare)

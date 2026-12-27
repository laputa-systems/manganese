"""Check the syntax probe's computed color expectations in two independent browsers."""

import json
import os
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE.parent / 'wpt'))
import capture
import local


class Colors(unittest.TestCase):
    def test_computed_colors(self) -> None:
        local.prepare_loopback()
        hydrogen = local.hydrogen()
        bird = Path(os.environ['LADYBIRD_ROOT']).resolve(strict=True)
        cases = json.loads((HERE / 'cases.json').read_text(encoding='utf-8'))
        rows = [dict(name=case['name'], required=True,
                     markup=f'<style>{case["css"]}</style><p id=probe class=box>text</p>',
                     read="getComputedStyle(document.getElementById('probe')).color",
                     expected='rgb(%d, %d, %d)' % tuple(case['rgb'])) for case in cases]
        with local.workspace() as root:
            pages = root / 'pages'
            pages.mkdir()
            expected, _ = local.write_pages(pages, rows)
            names = sorted(expected)
            with capture.serve(pages) as origin:
                results = local.repeated('Hydrogen',
                                         capture.replay(hydrogen, root / 'one', origin, names, local.read),
                                         capture.replay(hydrogen, root / 'two', origin, names, local.read))
            comparison = local.ladybird(bird, root, pages, names)
            for name in names:
                with self.subTest(page=name):
                    self.assertEqual(results[name], expected[name])
                    self.assertEqual(comparison[name], expected[name])
            print(f'{len(names)} CSS documents per browser per run')


if __name__ == '__main__':
    capture.run_interruptible(unittest.main, force_on_second=True)

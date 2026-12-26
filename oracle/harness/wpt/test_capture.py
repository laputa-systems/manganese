import hashlib
from http.client import HTTPConnection
import json
from pathlib import Path
import tempfile
import unittest
from urllib.parse import urlsplit

from capture import encode, results, serve, verify_browser


class CaptureTest(unittest.TestCase):
    def test_rejects_incomplete_harness_and_ambiguous_cases(self):
        for report in (None, {}, {'harness': 1, 'cases': [['a', 0]]},
                       {'harness': False, 'cases': [['a', 0]]}, {'harness': 0}):
            with self.subTest(report=report), self.assertRaises(ValueError):
                results(report)
        for cases in ([], ['a'], [['a']], [['', 0]], [['a', True]], [['a', 5]],
                      [['a', 0], ['a', 1]]):
            with self.subTest(cases=cases), self.assertRaises(ValueError):
                results({'harness': 0, 'cases': cases})

    def test_replay_covers_failures_and_pins(self):
        cases = results({'harness': 0, 'cases': [['pass', 0], ['fail', 1]]})
        first = {'page.html': cases}
        second = {'page.html': {'fail': 1, 'pass': 0}}
        encoded = encode('revision', 'browser', first, second, None)
        self.assertEqual(json.loads(encoded)['documents'], second)
        digest = hashlib.sha256(encoded.encode()).hexdigest()
        self.assertEqual(encode('revision', 'browser', second, first, digest), encoded)
        changed = {'page.html': {'pass': 0}}
        with self.assertRaisesRegex(ValueError, 'fresh profiles'):
            encode('revision', 'browser', first, changed, None)
        for pin, browser, data in [('new', 'browser', first), ('revision', 'new', first),
                                   ('revision', 'browser', changed)]:
            with self.subTest(pin=pin, browser=browser), self.assertRaisesRegex(ValueError, 'changed'):
                encode(pin, browser, data, data, digest)

    def test_rejects_unpinned_binary_before_launch(self):
        with self.assertRaisesRegex(ValueError, 'frozen Hydrogen'):
            verify_browser(Path(__file__))

    def test_missing_resources_invalidate_run_and_symlinks_cannot_escape_tree(self):
        with tempfile.TemporaryDirectory() as scratch:
            base = Path(scratch).resolve()
            tree = base / 'tree'
            tree.mkdir()
            (tree / 'page.html').write_bytes(b'fixture')
            (base / 'secret.html').write_bytes(b'outside tree')
            (tree / 'outside.html').symlink_to(base / 'secret.html')
            with self.assertRaisesRegex(ValueError, 'missing WPT resource'), serve(tree) as origin:
                for path, status in [('page.html', 200), ('resources/testharnessreport.js', 200),
                                     ('absent.js', 404), ('outside.html', 404)]:
                    client = HTTPConnection(urlsplit(origin).netloc, timeout=5)
                    try:
                        client.request('GET', '/' + path)
                        response = client.getresponse()
                        self.assertEqual(response.status, status)
                        response.read()
                    finally:
                        client.close()


if __name__ == '__main__':
    unittest.main()

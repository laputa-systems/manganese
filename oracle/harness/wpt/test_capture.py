import hashlib
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch
from urllib.parse import urlsplit

from capture import capture, documents, encode, results, run_interruptible, serve, verify_browser

ROOT = Path(__file__).resolve().parent


def interrupt_probe() -> None:
    def run() -> None:
        client = Mock()
        client.send.side_effect = lambda *_args: os.kill(os.getpid(), signal.SIGINT)
        with subprocess.Popen([sys.executable, '-c', 'import signal; signal.pause()'],
                              start_new_session=True) as child:
            with patch('capture.start', return_value=(child, client)):
                try:
                    capture(Path(), Path(), 'http://127.0.0.1', ['a.html', 'b.html'])
                finally:
                    print(f'closed={client.close.call_count} sends={client.send.call_count} child={child.returncode}',
                          file=sys.stderr)
                    if child.poll() is None:
                        child.kill()

    run_interruptible(run, force_on_second=True)


class CaptureTest(unittest.TestCase):
    def cli(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run([sys.executable, '-B', 'capture.py', *args], cwd=ROOT,
                              capture_output=True, text=True, timeout=10)

    def test_offline_help_version_and_invalid_arguments(self):
        help_text = self.cli('-h')
        self.assertEqual(help_text.returncode, 0)
        self.assertEqual(help_text.stderr, '')
        self.assertIn('capture.py --engine ../vanadium', help_text.stdout)
        self.assertIn('Ctrl-C', help_text.stdout)
        self.assertIn('https://github.com/laputa-systems/manganese', help_text.stdout)
        for args in ([], ['--help']):
            self.assertEqual(self.cli(*args).stdout, help_text.stdout)
        version = self.cli('--version')
        self.assertEqual(version.returncode, 0)
        self.assertRegex(version.stdout, r'^capture\.py 1 \(source sha256 [0-9a-f]{12}\)\n$')
        self.assertEqual(self.cli('-v').stdout, version.stdout)
        for args in (['--engine', 'missing'], ['--engine', '.', '--engine', '.'], ['--unknown']):
            error = self.cli(*args)
            self.assertEqual(error.returncode, 2)
            self.assertEqual(error.stdout, '')
            self.assertIn('capture.py -h', error.stderr)
            self.assertNotIn('Traceback', error.stderr)

    def test_only_canonical_static_documents(self):
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch).resolve()
            (tree / 'page.html').touch()
            (tree / 'other.sub.html').touch()
            self.assertEqual(documents(tree, ['page.html']), (['page.html'], None))
            for paths in (['page.html', 'page.html'], ['other.sub.html'], ['./page.html'],
                          ['not-found.html'], [str(tree / 'page.html')]):
                with self.subTest(paths=paths), self.assertRaises(ValueError):
                    documents(tree, paths)

    def test_sigint_reaps_the_browser_before_signal_death(self):
        probe = 'from test_capture import interrupt_probe; interrupt_probe()'
        result = subprocess.run([sys.executable, '-B', '-c', probe], cwd=ROOT,
                                capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, -signal.SIGINT)
        self.assertEqual(result.stdout, '')
        self.assertIn(f'closed=1 sends=1 child={-signal.SIGKILL}\nInterrupted.', result.stderr)
        self.assertNotIn('Traceback', result.stderr)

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

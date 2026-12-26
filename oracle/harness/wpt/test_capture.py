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

from capture import REPORT, Status, capture, document, documents, encode, results, run_interruptible, serve, verify_browser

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
        for args in (['--engine', 'missing'], ['--engine', '.', '--engine', '.'], ['--unknown'],
                     ['--engine', '.', '--target', 'page.html'], ['--engine', '.', '--target', '--target']):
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
            (tree / 'other.https.html').touch()
            (tree / 'dynamic.html').touch()
            (tree / 'dynamic.html.sub.headers').write_text('Origin: {{host}}')
            (tree / 'broken.html').touch()
            (tree / 'broken.html.sub.headers').symlink_to('missing')
            (tree / 'linked.html').touch()
            (tree / 'linked.html.headers').symlink_to('page.html')
            (tree / 'directory.html').touch()
            (tree / 'directory.html.headers').mkdir()
            self.assertEqual(documents(tree, ['page.html']), (['page.html'], None))
            for paths in (['page.html', 'page.html'], ['other.sub.html'], ['./page.html'],
                          ['broken.html'], ['linked.html'], ['directory.html'],
                          ['other.https.html'], ['dynamic.html'], ['not-found.html'], [str(tree / 'page.html')]):
                with self.subTest(paths=paths), self.assertRaises(ValueError):
                    documents(tree, paths)

    def test_navigation_errors_report_the_document_and_stop(self):
        client = Mock()
        client.send.side_effect = [{'targetId': 'a'}, {'sessionId': 'p'}, {}, {}, {'errorText': 'failed'}]
        process = Mock()
        with patch('capture.start', return_value=(process, client)):
            with self.assertRaisesRegex(RuntimeError, 'first profile, a.html: could not navigate'):
                capture(Path(), Path('first'), 'http://localhost', ['a.html', 'b.html'])
        client.evaluate.assert_not_called()
        client.close.assert_called_once()

    def test_waits_for_matching_load_and_detachment(self):
        client = Mock()
        client.send.side_effect = [{'targetId': 'a'}, {'sessionId': 'p'}, {}, {}, {'loaderId': 'l'}, {}]
        client.wait_event.side_effect = [{'loaderId': 'old', 'name': 'load'}, {'loaderId': 'l', 'name': 'load'},
                                         {'sessionId': 'unrelated'}]
        client.evaluate.return_value = {'harness': 0, 'cases': [['ok', 0]]}
        with self.assertRaisesRegex(RuntimeError, 'unexpected page session'):
            document(client, 'http://localhost/a.html')
        self.assertEqual(client.wait_event.call_count, 3)

    def test_renderer_crash_cannot_be_a_harness_result(self):
        client = Mock()
        client.events = [{'method': 'Inspector.targetCrashed'}]
        client.send.side_effect = TimeoutError()
        with patch('capture.start', return_value=(Mock(), client)):
            with self.assertRaisesRegex(RuntimeError, 'page.html: renderer crashed'):
                capture(Path(), Path('first'), 'http://localhost', ['page.html'])
        client.close.assert_called_once()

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
        for cases in ([], ['a'], [['a']], [['', 0]], [['a', True]], [['a', 5]], [['a', -1]], [['a', 0.0]],
                      [['a', 0], ['a', 1]]):
            with self.subTest(cases=cases), self.assertRaises(ValueError):
                results({'harness': 0, 'cases': cases})

    def test_replay_covers_failures_and_pins(self):
        cases = results({'harness': 0, 'cases': [['pass', 0], ['fail', 1]]})
        first = {'page.html': cases}
        self.assertIs(cases['pass'], Status.PASS)
        self.assertIs(cases['fail'], Status.FAIL)
        second = {'page.html': {'fail': Status.FAIL, 'pass': Status.PASS}}
        encoded = encode('revision', 'browser', first, second, None)
        self.assertEqual(json.loads(encoded)['documents'], second)
        digest = hashlib.sha256(encoded.encode()).hexdigest()
        self.assertEqual(encode('revision', 'browser', second, first, digest), encoded)
        changed = {'page.html': {'pass': Status.PASS}}
        with self.assertRaisesRegex(ValueError, 'fresh profiles: page.html'):
            encode('revision', 'browser', first, changed, None)
        for pin, browser, data in [('new', 'browser', first), ('revision', 'new', first),
                                   ('revision', 'browser', changed)]:
            with self.subTest(pin=pin, browser=browser), self.assertRaisesRegex(ValueError, 'changed'):
                encode(pin, browser, data, data, digest)

    def test_rejects_unpinned_binary_before_launch(self):
        with self.assertRaisesRegex(ValueError, 'frozen Hydrogen'):
            verify_browser(Path(__file__))

    def test_target_preserves_code_units_and_distinguishes_requirements(self):
        cases = {'a.html': {'e': Status.TIMEOUT, 'a\t\n😀': Status.PASS, 'b': Status.FAIL, 'c': Status.FAIL,
                            'd': Status.FAIL, '\ud800': Status.PASS}}
        report = encode('pin', 'browser', cases, cases, None)
        with tempfile.TemporaryDirectory() as scratch:
            decisions = Path(scratch) / 'standard.tsv'
            decisions.write_text('require\ta.html\tb\ndefer\ta.html\tc\n')
            digest = hashlib.sha256(report.encode()).hexdigest()
            with self.assertRaisesRegex(ValueError, 'only a recorded result'):
                encode('pin', 'browser', cases, cases, None, decisions=decisions)
            with self.assertRaisesRegex(ValueError, 'changed'):
                encode('pin', 'other', cases, cases, digest, decisions=decisions)
            lines = encode('pin', 'browser', cases, cases, digest, decisions=decisions).splitlines()
            self.assertEqual(lines, [f'wpt-v1\tpin\tbrowser\t{digest}', 'a.html\thydrogen\t00610009000ad83dde00',
                                     'a.html\tstandard\t0062', 'a.html\tobserve\t0063', 'a.html\tobserve\t0064',
                                     'a.html\tobserve\t0065', 'a.html\thydrogen\td800'])
            for line in ('require\ta.html\tmissing', 'require\ta.html\te', 'unknown\ta.html\tb',
                         'require\ta.html\tb\ndefer\ta.html\tb', 'require\ta.html\ta', 'require\tother\tc'):
                decisions.write_text(line)
                with self.subTest(line=line), self.assertRaises(ValueError):
                    encode('pin', 'browser', cases, cases, digest, decisions=decisions)

    def test_static_response_headers_follow_the_pinned_files(self):
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch).resolve()
            (tree / 'page.html').write_bytes(b'<meta charset=windows-1250>')
            (tree / 'page.html.headers').write_text("Content-Security-Policy: img-src 'self'\n")
            (tree / 'resources').mkdir()
            (tree / 'resources/testharnessreport.js').write_bytes(b'original')
            (tree / 'resources/testharnessreport.js.headers').write_text(
                'Content-Type: text/javascript; charset=utf-8\nCache-Control: max-age=3600\n')
            with serve(tree) as origin:
                client = HTTPConnection(urlsplit(origin).netloc, timeout=5)
                try:
                    client.request('GET', '/page.html')
                    response = client.getresponse()
                    self.assertEqual(response.getheader('Content-Type'), 'text/html')
                    self.assertEqual(response.getheader('Content-Security-Policy'), "img-src 'self'")
                    self.assertEqual(response.read(), b'<meta charset=windows-1250>')
                    client.request('GET', '/resources/testharnessreport.js')
                    response = client.getresponse()
                    self.assertEqual(response.getheader('Content-Type'), 'text/javascript; charset=utf-8')
                    self.assertEqual(response.getheader('Cache-Control'), 'max-age=3600')
                    self.assertEqual(response.read(), REPORT)
                finally:
                    client.close()

    def test_missing_resources_invalidate_run_and_symlinks_cannot_escape_tree(self):
        with tempfile.TemporaryDirectory() as scratch:
            base = Path(scratch).resolve()
            tree = base / 'tree'
            tree.mkdir()
            (tree / 'page.html').write_bytes(b'fixture')
            (tree / 'bad.js').touch()
            (tree / 'bad.js.headers').write_text('Content-Length: 500')
            (base / 'secret.html').write_bytes(b'outside tree')
            (tree / 'outside.html').symlink_to(base / 'secret.html')
            with self.assertRaisesRegex(ValueError, 'missing WPT resource'), serve(tree) as origin:
                for path, status in [('page.html', 200), ('bad.js', 404),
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

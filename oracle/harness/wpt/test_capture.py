import base64
import errno
import hashlib
from io import StringIO
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import signal
import struct
import subprocess
import sys
import tempfile
from threading import Event
import unittest
from unittest.mock import Mock, patch
from urllib.parse import urlsplit
import zlib

import local
from capture import REPORT, Status, document, documents, encode, frame, recorded, replay, results, run_interruptible, serve, standard_cases, verify_browser, visit, read_pages
from references import Pair, Relation, encode_pairs, inventory, pair
from resources_linux import require_host, resource

ROOT = Path(__file__).resolve().parent


def interrupt_probe() -> None:
    def run() -> None:
        client = Mock()
        client.send.side_effect = lambda *_args: os.kill(os.getpid(), signal.SIGINT)
        with subprocess.Popen([sys.executable, '-c', 'import signal; signal.pause()'],
                              start_new_session=True) as child:
            with patch('capture.start', return_value=(child, client)):
                try:
                    replay(Path(), Path(), 'http://127.0.0.1', ['a.html', 'b.html'], document)
                finally:
                    print(f'closed={client.close.call_count} sends={client.send.call_count} child={child.returncode}',
                          file=sys.stderr)
                    if child.poll() is None:
                        child.kill()

    run_interruptible(run, force_on_second=True)


class LinuxJobTest(unittest.TestCase):
    def test_job_preserves_failure_in_a_conditional(self):
        result = subprocess.run(
            ['sh', '-ec', '. "$1"; run_job sh -c "exit 71" || exit "$?"; echo unexpected', 'owner', ROOT / 'linux/jobs.sh'],
            capture_output=True, text=True, timeout=5)
        self.assertEqual((result.returncode, result.stdout), (71, ''), result.stderr)

    def test_interruption_stops_the_job_group_before_removing_staging(self):
        child = """
            trap 'test -d "$stage" && echo stopped; wait; exit 0' TERM
            sleep 8 &
            kill -s "$interrupt" "$owner"
            wait
        """
        owner = """
            ulimit -c 0
            . "$1"
            wpt_stage=$2
            wpt_temp=$2.ready
            : >"$wpt_temp"
            export owner=$$ stage=$2 interrupt=$3
            run_job sh -ec 'trap "wait" TERM; sh -ec "$1" & wait' group "$4"
        """
        for sig in signal.SIGHUP, signal.SIGINT, signal.SIGQUIT, signal.SIGTERM:
            with self.subTest(sig=sig), tempfile.TemporaryDirectory() as root:
                stage = Path(root) / 'work'
                stage.mkdir()
                result = subprocess.run(
                    ['sh', '-ec', owner, 'owner', ROOT / 'linux/jobs.sh', stage, sig.name[3:], child],
                    capture_output=True, text=True, timeout=12)
                self.assertEqual(result.returncode, -sig, result.stderr)
                self.assertEqual(result.stdout, 'stopped\n', result.stderr)
                self.assertIn('Run again to resume', result.stderr)
                self.assertEqual(list(Path(root).iterdir()), [])

    def test_interrupt_before_start_never_launches_the_job(self):
        result = subprocess.run(
            ['sh', '-ec', '. "$1"; kill -s TERM "$$"; run_job echo unexpected', 'owner', ROOT / 'linux/jobs.sh'],
            capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, -signal.SIGTERM, result.stderr)
        self.assertIn('Interrupted.', result.stderr)
        self.assertEqual(result.stdout, '')

    def test_job_preserves_input_and_failure_status(self):
        result = subprocess.run(
            ['sh', '-ec', '. "$1"; run_job sh -ec "cat; exit 71"; echo unexpected', 'owner', ROOT / 'linux/jobs.sh'],
            input='port data\n', capture_output=True, text=True, timeout=5)
        self.assertEqual((result.returncode, result.stdout), (71, 'port data\n'), result.stderr)


class LocalComparisonTest(unittest.TestCase):
    def test_local_cli_requires_an_explicit_browser_and_accepts_one_comparison(self):
        def invoke(*args):
            return subprocess.run([sys.executable, '-B', 'local.py', *args], cwd=ROOT,
                                  capture_output=True, text=True, timeout=5)

        usage = invoke('-h')
        self.assertIn('local.py --browser ./manganese --ladybird ./ladybird', usage.stdout)
        self.assertIn('Ctrl-C', usage.stdout)
        self.assertIn('https://github.com/laputa-systems/manganese', usage.stdout)
        for result in [usage, invoke(), invoke('--help')]:
            self.assertEqual(result.returncode, 0)
            self.assertEqual(result.stderr, '')
            self.assertEqual(result.stdout, usage.stdout)
        for option in ['--version', '-v']:
            version = invoke(option)
            self.assertEqual(version.returncode, 0)
            self.assertEqual(version.stderr, '')
            self.assertRegex(version.stdout, r'^local\.py 1 \(source sha256 [0-9a-f]{12}\)\n$')
        with patch('sys.argv', ['local.py', '--version']), patch('sys.stdout', new_callable=StringIO) as out:
            with patch.object(out, 'isatty', return_value=True), self.assertRaises(SystemExit) as exit_status:
                local.main()
            self.assertEqual(exit_status.exception.code, 0)
            self.assertIn('https://github.com/laputa-systems/manganese', out.getvalue())
        for flags in [['--browser'], ['--ladybird', 'src'], ['--browser', 'a', '--browser', 'b'],
                      ['--browser', 'a', '--ladybird', 'src', '--ladybird', 'src']]:
            result = invoke(*flags)
            self.assertEqual(result.returncode, 2)
            self.assertEqual(result.stdout, '')
            self.assertIn('local.py -h', result.stderr)

    def test_malformed_contracts_are_rejected_before_replay(self):
        row = {'name': 'page', 'markup': '', 'read': '1', 'expected': '1', 'required': True}
        with tempfile.TemporaryDirectory() as directory:
            for invalid in [[{}], [row | {'name': 1}], [row | {'required': 1}], [row, row],
                            [row | {'read': None}], [row | {'disabled': True}], {'page': row}]:
                with patch('local.json.loads', return_value=invalid), self.assertRaises(ValueError):
                    local.fixtures(Path(directory))

    def test_disagreement_is_visible_and_a_missing_observation_is_fatal(self):
        expected = {'one.html': 'yes', 'two.html': 'yes'}
        candidate = {'one.html': 'yes', 'two.html': None}
        observations = {'manganese': candidate, 'hydrogen': dict(expected), 'ladybird': dict(candidate)}
        with patch('builtins.print') as lines:
            local.report(expected, {'one.html'}, observations)
            self.assertEqual(json.loads(lines.call_args_list[1].args[0])['manganese'], None)
            with self.assertRaisesRegex(ValueError, 'lost browser contracts.*two.html'):
                local.report(expected, {'one.html', 'two.html'}, observations)
            observations['ladybird'].pop('two.html')
            with self.assertRaisesRegex(ValueError, 'incomplete.*ladybird'):
                local.report(expected, {'one.html'}, observations)
        with self.assertRaisesRegex(ValueError, 'changed across profiles'):
            local.repeated('candidate', candidate, expected)

    def test_only_unsupported_navigation_is_a_scored_observation(self):
        for message, detached, unsupported in [('unsupported page feature', 'p', True), ('failed', 'p', False),
                                                ('unsupported page feature', 'stale', False),
                                                ('unknown', 'p', False), (None, 'p', False)]:
            client = Mock()
            client.send.side_effect = [{'targetId': 'a'}, {'sessionId': 'p'}, {}, {}, {}, {'errorText': message}, {}]
            client.wait_event.return_value = {'sessionId': detached}
            if not unsupported:
                with self.assertRaisesRegex(RuntimeError, 'could not navigate'):
                    local.read(client, 'http://localhost/a.html')
            else:
                self.assertIsNone(local.read(client, 'http://localhost/a.html'))
            client.send.assert_called_with('Target.closeTarget', {'targetId': 'a'})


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
                     ['--engine', '.', '--target', 'page.html'], ['--engine', '.', '--target', '--target'],
                     ['--engine', '.', '--references', '--references']):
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
            documents(tree, ['page.html'])
            for paths in ([], ['page.html', 'page.html'], ['other.sub.html'], ['./page.html'],
                          ['broken.html'], ['linked.html'], ['directory.html'],
                          ['other.https.html'], ['dynamic.html'], ['not-found.html'], [str(tree / 'page.html')]):
                with self.subTest(paths=paths), self.assertRaises(ValueError):
                    documents(tree, paths)

    def test_navigation_errors_report_the_document_and_stop(self):
        client = Mock(events=[])
        client.send.side_effect = [{'targetId': 'a'}, {'sessionId': 'p'}, {}, {}, {}, {'errorText': 'failed'}, {}]
        client.wait_event.return_value = {'sessionId': 'p'}
        process = Mock()
        with patch('capture.start', return_value=(process, client)):
            with self.assertRaisesRegex(RuntimeError, 'first profile, a.html: could not navigate'):
                replay(Path(), Path('first'), 'http://localhost', ['a.html', 'b.html'], document)
        client.evaluate.assert_not_called()
        client.send.assert_called_with('Target.closeTarget', {'targetId': 'a'})
        client.wait_event.assert_called_once_with('Target.detachedFromTarget', timeout=10)
        client.close.assert_called_once()

    def test_waits_for_matching_load_and_detachment(self):
        client = Mock()
        client.send.side_effect = [{'targetId': 'a'}, {'sessionId': 'p'}, {}, {}, {}, {'loaderId': 'l'}, {}]
        client.wait_event.side_effect = [{'loaderId': 'old', 'name': 'load'}, {'loaderId': 'l', 'name': 'load'},
                                         {'sessionId': 'unrelated'}]
        client.evaluate.return_value = {'harness': 0, 'cases': [['ok', 0]]}
        with self.assertRaisesRegex(RuntimeError, 'unexpected page session'):
            document(client, 'http://localhost/a.html')
        self.assertEqual(client.wait_event.call_count, 3)
        client.send.assert_any_call('Emulation.setDeviceMetricsOverride',
                                    {'width': 800, 'height': 600, 'deviceScaleFactor': 1, 'mobile': False}, session='p')

    def test_cleanup_diagnostic_survives_navigation_failure(self):
        client = Mock(events=[])
        client.send.side_effect = [{'targetId': 'a'}, {'sessionId': 'p'}, {}, {}, {},
                                   {'errorText': 'unsupported page feature'}, RuntimeError('failed to close')]
        with patch('capture.start', return_value=(Mock(), client)), self.assertRaises(RuntimeError) as failure:
            replay(Path(), Path('first'), 'http://localhost', ['a.html'], local.read)
        self.assertIn('first profile, a.html: could not navigate', str(failure.exception))
        self.assertIn('\nclosing page also failed: failed to close', str(failure.exception))
        client.close.assert_called_once()

    def test_crash_during_a_visit_rejects_timeout_and_apparent_success(self):
        for observed in [TimeoutError(), 'ok']:
            with self.subTest(observed=observed):
                client = Mock(events=[])
                client.send.side_effect = [{'targetId': 'a'}, {'sessionId': 'p'}, {}, {}, {}, {'loaderId': 'l'}, {}]
                client.wait_event.side_effect = [{'loaderId': 'l', 'name': 'load'}, {'sessionId': 'p'}]

                def read(client, url):
                    with visit(client, url):
                        client.events.append({'method': 'Inspector.targetCrashed'})
                        if isinstance(observed, Exception):
                            raise observed
                        return observed

                with patch('capture.start', return_value=(Mock(), client)), self.assertRaisesRegex(
                        RuntimeError, 'first profile, page.html: renderer crashed'):
                    replay(Path(), Path('first'), 'http://localhost', ['page.html'], read)
                client.send.assert_called_with('Target.closeTarget', {'targetId': 'a'})
                client.close.assert_called_once()

    def test_each_native_read_consumes_only_its_own_events(self):
        client = Mock(events=[])

        def read(client, url):
            self.assertEqual(client.events, [])
            client.events.append({'method': 'Page.lifecycleEvent'})
            return url

        rows = read_pages(client, 'Manganese', 'http://localhost', ['one', 'two'], read)
        self.assertEqual(rows, {'one': 'http://localhost/one', 'two': 'http://localhost/two'})
        self.assertEqual(client.events, [])

    def test_crash_and_cleanup_failure_are_reported_together(self):
        client = Mock(events=[{'method': 'Inspector.targetCrashed'}])
        client.send.side_effect = [{'targetId': 'a'}, {'sessionId': 'p'}, {}, {}, {}, {'loaderId': 'l'},
                                   RuntimeError('close failed')]
        client.wait_event.side_effect = TimeoutError()
        with self.assertRaises(RuntimeError) as failure:
            read_pages(client, 'Manganese', 'http://localhost', ['a.html', 'b.html'], local.read)
        self.assertEqual(str(failure.exception),
                         'Manganese profile, a.html: renderer crashed: timed out\nclosing page also failed: close failed')
        self.assertEqual(client.events, [])

    def test_renderer_crash_cannot_be_a_harness_result(self):
        client = Mock()
        client.events = [{'method': 'Inspector.targetCrashed'}]
        client.send.side_effect = TimeoutError()
        with patch('capture.start', return_value=(Mock(), client)):
            with self.assertRaisesRegex(RuntimeError, 'page.html: renderer crashed'):
                replay(Path(), Path('first'), 'http://localhost', ['page.html'], document)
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
            first = hashlib.sha256(b'["b"]').hexdigest()
            second = hashlib.sha256(b'["c"]').hexdigest()
            decisions.write_text(f'require\ta.html\t1\t{first}\ndefer\ta.html\t2\t{second}\n')
            digest = hashlib.sha256(report.encode()).hexdigest()
            with self.assertRaisesRegex(ValueError, 'only a recorded result'):
                encode('pin', 'browser', cases, cases, None, decisions=decisions.read_text())
            with self.assertRaisesRegex(ValueError, 'changed'):
                encode('pin', 'other', cases, cases, digest, decisions=decisions.read_text())
            lines = encode('pin', 'browser', cases, cases, digest, decisions=decisions.read_text()).splitlines()
            self.assertEqual(lines, [f'wpt-v1\tpin\tbrowser\t{digest}', 'a.html\thydrogen\t00610009000ad83dde00',
                                     'a.html\tstandard\t0062', 'a.html\tobserve\t0063', 'a.html\tobserve\t0064',
                                     'a.html\tobserve\t0065', 'a.html\thydrogen\td800'])
            for line in (f'require\ta.html\t4\t{first}', f'require\ta.html\t2\t{first}', f'unknown\ta.html\t1\t{first}',
                         f'require\ta.html\t1\t{first}\ndefer\ta.html\t1\t{first}', f'require\tother\t2\t{second}'):
                with self.subTest(line=line), self.assertRaises(ValueError):
                    encode('pin', 'browser', cases, cases, digest, decisions=line)

    def test_failure_positions_are_sorted_and_bound_to_exact_names(self):
        names = ['A', 'B\n', 'C', '😀', '\ud800']
        page = dict.fromkeys(reversed(names), Status.FAIL)
        page['AB'] = Status.TIMEOUT
        page['a'] = Status.PASS
        pages = {'test': page}
        selected = [names[0], names[1], names[3]]
        digest = hashlib.sha256('["A","B\\n","😀"]'.encode()).hexdigest()
        valid = f'require\ttest\t1-2,5\t{digest}'
        self.assertEqual(standard_cases(pages, valid), {('test', name) for name in selected})
        for span in ('', '1,', '0', '-1', '1-0', '2-1', '1-1,2,5', '1-2,05', '1-2,2', '2,1,5', '1-2,5-6'):
            with self.subTest(span=span), self.assertRaises(ValueError):
                standard_cases(pages, f'require\ttest\t{span}\t{digest}')
        page['AA'] = Status.FAIL
        with self.assertRaisesRegex(ValueError, 'names changed'):
            standard_cases(pages, valid)

    def test_reference_inventory_keeps_single_static_local_edges(self):
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch).resolve()
            root = tree / 'css/box'
            root.mkdir(parents=True)
            ref = tree / 'css/ref.html'
            ref.write_text('<div></div>')
            file = root / 'sample.html'
            link = '<link rel="alternate MATCH" href="../ref.html">'
            file.write_text(link)
            (root / 'other.html').write_text('<link rel=mismatch href="/css/ref.html">')
            (root / 'linked.html').symlink_to(file)
            first = Pair('css/box/other.html', Relation.MISMATCH, 'css/ref.html')
            last = Pair('css/box/sample.html', Relation.MATCH, 'css/ref.html')
            self.assertEqual(inventory(tree, ['css/box']), [first, last])
            self.assertEqual(inventory(tree, [first.path]), [first])
            self.assertEqual(inventory(tree, ['css/box', '!' + last.path]), [first])
            for inputs in ([], ['css/box', last.path], ['css/../css/box'], [str(file)], ['css/box/linked.html'],
                           ['css/box', '!no-such-test'], [first.path, '!' + first.path]):
                with self.subTest(inputs=inputs), self.assertRaises(ValueError):
                    inventory(tree, inputs)
            for href in ('sample.html', 'absent.html', '../ref.html?query', '../ref.html#fragment',
                         '//outside/ref.html', 'https://outside/ref.html', '%2e%2e/ref.html'):
                file.write_text(link.replace('../ref.html', href))
                self.assertIsNone(pair(tree, last.path), href)
            for dynamic in ('<script></script>', '<svg onload="foo()">', '<meta name=fuzzy content="0-1;0-1">',
                            '<html class=reftest-wait>', '<base href="/">', '<style>@keyframes slide {}</style>'):
                file.write_text(link + dynamic)
                self.assertIsNone(pair(tree, last.path), dynamic)
                file.write_text(link)
                ref.write_text(dynamic)
                self.assertIsNone(pair(tree, last.path), dynamic)
                ref.write_text('')
            file.write_text(link * 2)
            self.assertIsNone(pair(tree, last.path))

    def test_reference_result_requires_complete_repeatable_pixels_and_pinned_decisions(self):
        pairs = [
            Pair('a.html', Relation.MATCH, 'r.html'), Pair('b.html', Relation.MISMATCH, 'r.html'),
            Pair('c.html', Relation.MATCH, 'r.html'), Pair('d.html', Relation.MISMATCH, 'r.html'),
        ]
        pixels = {'a.html': 'x', 'b.html': 'y', 'c.html': 'y', 'd.html': 'x', 'r.html': 'x'}
        report = encode_pairs('pin', 'browser', pairs, pixels, pixels, None)
        digest = hashlib.sha256(report.encode()).hexdigest()
        self.assertEqual([row[-1] for row in json.loads(report)['pairs']], [True, True, False, False])
        for change, reason in [({'a.html': 'y'}, 'verdicts'), ({'b.html': 'z'}, 'pixels'),
                               ({'extra.html': 'x'}, 'incomplete')]:
            with self.assertRaisesRegex(ValueError, reason):
                encode_pairs('pin', 'browser', pairs, pixels, pixels | change, None)
        with self.assertRaisesRegex(ValueError, 'incomplete'):
            encode_pairs('pin', 'browser', pairs, pixels, {}, None)
        with self.assertRaisesRegex(ValueError, 'changed'):
            encode_pairs('other-pin', 'browser', pairs, pixels, pixels, digest)
        with tempfile.TemporaryDirectory() as scratch:
            decisions = Path(scratch) / 'standard.tsv'
            decisions.write_text('require\tc.html\ndefer\td.html\n')
            with self.assertRaisesRegex(ValueError, 'only recorded'):
                encode_pairs('pin', 'browser', pairs, pixels, pixels, None, decisions=decisions.read_text())
            rows = encode_pairs('pin', 'browser', pairs, pixels, pixels, digest, decisions=decisions.read_text()).splitlines()
            self.assertEqual(rows, [f'wpt-ref-v1\tpin\tbrowser\t{digest}', 'a.html\thydrogen\tmatch\tr.html',
                                    'b.html\thydrogen\tmismatch\tr.html', 'c.html\tstandard\tmatch\tr.html',
                                    'd.html\tobserve\tmismatch\tr.html'])
            for bad in ('require\ta.html', 'defer\tmissing.html', 'wrong\td.html', 'defer\td.html\nrequire\td.html'):
                decisions.write_text(bad)
                with self.subTest(row=bad), self.assertRaises(ValueError):
                    encode_pairs('pin', 'browser', pairs, pixels, pixels, digest, decisions=decisions.read_text())

    def test_reviewed_decisions_are_pinned_with_each_selection(self):
        for name, table in [('references.txt', 'standard-refs.tsv'), ('static.txt', 'standard.tsv')]:
            selection = ROOT / name
            rows = ROOT / table
            paths, _, verified = recorded(selection, rows)
            self.assertTrue(paths)
            self.assertEqual(verified.encode(), rows.read_bytes())
            with tempfile.TemporaryDirectory() as scratch:
                changed = Path(scratch) / table
                changed.write_bytes(b''.join(rows.read_bytes().splitlines(keepends=True)[1:]))
                with self.assertRaisesRegex(ValueError, 'decisions changed'):
                    recorded(selection, changed)

    def test_reference_capture_completes_and_closes_after_decode_error(self):
        def chunk(name: bytes, data: bytes) -> bytes:
            return struct.pack('>I', len(data)) + name + data + struct.pack('>I', zlib.crc32(name + data))

        pixels = b'\xff' * (800 * 600 * 4)
        header = struct.pack('>IIBBBBB', 800, 600, 8, 6, 0, 0, 0)
        rows = (b'\0' + b'\xff' * 3200) * 600
        png = (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header) + chunk(b'IDAT', zlib.compress(rows))
               + chunk(b'IEND', b''))
        digest = hashlib.sha256(pixels).hexdigest()
        screenshot = {'data': base64.b64encode(png).decode('ascii')}
        for decode in (digest, RuntimeError('image decode failed')):
            client = Mock()
            client.events = []
            client.send.side_effect = [{'targetId': 't'}, {'sessionId': 'p'}, {}, {}, {}, {'loaderId': 'l'},
                                       screenshot, {}]
            client.wait_event.side_effect = [{'name': 'load', 'loaderId': 'l'}, {'sessionId': 'p'}]
            client.evaluate.side_effect = [True, decode]
            if isinstance(decode, str):
                self.assertEqual(frame(client, 'http://localhost/a.html'), digest)
            else:
                with self.assertRaisesRegex(RuntimeError, 'image decode failed'):
                    frame(client, 'http://localhost/a.html')
            client.send.assert_called_with('Target.closeTarget', {'targetId': 't'})
            client.wait_event.assert_called_with('Target.detachedFromTarget', timeout=10)

    def test_reference_capture_rejects_failed_readiness_png_or_pixel_decode(self):
        with patch('capture.visit') as visit:
            visit.return_value.__enter__.return_value = 'page'
            for ready, data, digest, reason in [(False, '', '', 'animated'), (True, 'aW1hZ2U=', '', 'PNG'),
                                                (True, 'iVBORw0KGgo=', None, 'pixels')]:
                client = Mock()
                client.evaluate.side_effect = [ready, digest]
                client.send.return_value = {'data': data}
                with self.assertRaisesRegex(ValueError, reason):
                    frame(client, 'http://localhost/a.html')
                visit.assert_called_with(client, 'http://localhost/a.html')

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

    def test_form_post_returns_escaped_bytes_as_text(self):
        data = b'\0\t\r\n\\ A~\x7f\x80\xff\rX\n\\x0d\n'
        with tempfile.TemporaryDirectory() as scratch, serve(Path(scratch)) as origin:
            client = HTTPConnection(urlsplit(origin).netloc, timeout=5)
            try:
                client.request('POST', '/FileAPI/file/resources/echo-content-escaped.py', data,
                               {'Content-Type': 'multipart/form-data; boundary=b'})
                response = client.getresponse()
                self.assertEqual(response.status, 200)
                self.assertEqual(response.getheader('Content-Type'), 'text/plain; charset=UTF-8')
                self.assertEqual(response.getheader('X-Request-Method'), 'POST')
                self.assertEqual(response.getheader('X-Request-Content-Length'), str(len(data)))
                self.assertEqual(response.getheader('X-Request-Content-Type'), 'multipart/form-data; boundary=b')
                self.assertEqual(response.read(), b'\\x00\\x09\r\n\\\\ A~\\x7f\\x80\\xff\\x0dX\\x0a\\\r\n')
            finally:
                client.close()

    def test_unsupported_methods_and_invalid_uploads_invalidate_replay(self):
        endpoint = '/FileAPI/file/resources/echo-content-escaped.py'
        for method, path, length, status in [('POST', endpoint, '1048577', 413), ('POST', endpoint, '-1', 400),
                                             ('POST', '/page.html', '0', 404), ('PUT', endpoint, '0', 501)]:
            with self.subTest(method=method, path=path, length=length), tempfile.TemporaryDirectory() as scratch:
                with self.assertRaisesRegex(ValueError, f'{method} {path}'), serve(Path(scratch)) as origin:
                    client = HTTPConnection(urlsplit(origin).netloc, timeout=5)
                    try:
                        client.request(method, path, headers={'Content-Length': length})
                        response = client.getresponse()
                        self.assertEqual(response.status, status)
                        response.read()
                    finally:
                        client.close()

    def test_resource_host(self):
        with patch('resources_linux.sys.platform', 'darwin'):
            with self.assertRaisesRegex(RuntimeError, 'requires Linux'):
                require_host()

    def test_font_headers_and_media_types(self):
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch)
            for name, mime in [('sound.mp3', 'audio/mpeg'), ('clip.mp4', 'video/mp4'),
                               ('clip.webm', 'video/webm'), ('main.mjs', 'text/javascript')]:
                (tree / name).write_bytes(b'contents')
                self.assertEqual(resource(tree, name), ({'content-type': mime}, b'contents'))
            (tree / 'font.woff').write_bytes(b'font')
            sidecar = tree / 'font.woff.headers'
            sidecar.write_text('Access-Control-Allow-Origin: *\nTiming-Allow-Origin: *\n')
            self.assertEqual(resource(tree, 'font.woff'),
                             ({'content-type': 'font/woff', 'access-control-allow-origin': '*',
                               'timing-allow-origin': '*'}, b'font'))
            for field in ('Access-Control-Allow-Origin', 'Timing-Allow-Origin'):
                for lines in (f'{field}: *\n{field}: *\n', f'{field}: https://example.test\n'):
                    sidecar.write_text(lines)
                    self.assertIsNone(resource(tree, 'font.woff'))

            for data in ('Content-Type: ' + 'x' * 65536, 'Cache-Control: private\n' * 102):
                sidecar.write_text(data)
                self.assertIsNone(resource(tree, 'font.woff'))

    def test_file_reads_keep_the_directory_open_across_replacement(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            tree = root / 'tree'
            parent = tree / 'css'
            parent.mkdir(parents=True)
            (parent / 'test.html').write_bytes(b'inside')
            (root / 'test.html').write_bytes(b'outside')
            opened = os.open

            def swap(name, flags, **kwargs):
                if name == 'test.html':
                    parent.rename(tree / 'saved')
                    parent.symlink_to(root)
                return opened(name, flags, **kwargs)

            with patch('resources_linux.os.open', side_effect=swap):
                self.assertEqual(resource(tree, 'css/test.html'), ({'content-type': 'text/html'}, b'inside'))
            self.assertIsNone(resource(tree, 'css/test.html'))
            self.assertIsNone(pair(tree, 'css/test.html'))
            with self.assertRaises(ValueError):
                inventory(tree, ['css/test.html'])
            os.mkfifo(tree / 'pipe.html')
            self.assertIsNone(resource(tree, 'pipe.html'))
            self.assertIsNone(pair(tree, 'pipe.html'))

    def test_directory_loop_errors_reject_both_script_and_reference_inputs(self):
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch)
            error = OSError(errno.ELOOP, 'linked directory')
            with patch('resources_linux.os.open', side_effect=error):
                self.assertIsNone(resource(tree, 'css/test.html'))
                self.assertIsNone(pair(tree, 'css/test.html'))
                with self.assertRaisesRegex(ValueError, 'linked WPT directory'):
                    inventory(tree, ['css/subdir'])

    def test_file_errors_invalidate_replay(self):
        with tempfile.TemporaryDirectory() as scratch:
            with self.assertRaisesRegex(ValueError, 'mock read error'), serve(Path(scratch)) as origin:
                client = HTTPConnection(urlsplit(origin).netloc, timeout=5)
                try:
                    with patch('capture.resource', side_effect=OSError('mock read error')):
                        client.request('GET', '/script.js')
                        response = client.getresponse()
                        self.assertEqual(response.status, 500)
                        response.read()
                finally:
                    client.close()

    def test_trickle_sends_headers_before_delaying_the_body(self):
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch)
            (tree / 'test.css').write_bytes(b'body{}')
            received = Event()
            headers_first = []
            with serve(tree) as origin, patch('capture.time') as clock:
                clock.sleep.side_effect = lambda seconds: headers_first.append(received.wait(2))
                client = HTTPConnection(urlsplit(origin).netloc, timeout=5)
                try:
                    client.request('GET', '/test.css?id=5&%70ipe=trickle(d1.25)')
                    response = client.getresponse()
                    received.set()
                    self.assertEqual(response.status, 200)
                    self.assertIsNone(response.getheader('Content-Length'))
                    self.assertEqual(response.getheader('Cache-Control'), 'no-cache, no-store, must-revalidate')
                    self.assertEqual(response.getheader('Expires'), '0')
                    self.assertEqual(response.getheader('Pragma'), 'no-cache')
                    self.assertEqual(response.read(), b'body{}')
                    clock.sleep.assert_called_once_with(1.25)
                    self.assertEqual(headers_first, [True])
                finally:
                    received.set()
                    client.close()

    def test_server_pipes_cannot_turn_into_static_requests(self):
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch)
            (tree / 'test.css').write_bytes(b'body{}')
            with self.assertRaisesRegex(ValueError, 'GET /test.css.*501'), serve(tree) as origin:
                for method, path, status in [('GET', '/test.css?cache=pipe', 200),
                                             ('GET', '/test.css?pipe=trickle(d6)', 501),
                                             ('GET', '/test.css?pipe=trickle(d1:2:d1)', 501),
                                             ('GET', '/test.css?pipe=trickle(d1)&pipe=trickle(d2)', 501),
                                             ('GET', '/test.css?pipe=trickle(dnan)', 501),
                                             ('GET', '/test.css?x&%70ipe=', 501),
                                             ('POST', '/FileAPI/file/resources/echo-content-escaped.py?pipe', 501)]:
                    client = HTTPConnection(urlsplit(origin).netloc, timeout=5)
                    try:
                        client.request(method, path)
                        response = client.getresponse()
                        self.assertEqual(response.status, status)
                        response.read()
                    finally:
                        client.close()

    def test_page_and_resource_losses_are_reported_together(self):
        with tempfile.TemporaryDirectory() as scratch:
            with self.assertRaisesRegex(ValueError, r'page process lost\n.*GET /absent.css .*404') as failure:
                with serve(Path(scratch)) as origin:
                    client = HTTPConnection(urlsplit(origin).netloc, timeout=5)
                    try:
                        client.request('GET', '/absent.css')
                        self.assertEqual(client.getresponse().status, 404)
                    finally:
                        client.close()
                    raise RuntimeError('page process lost')
            self.assertIsInstance(failure.exception.__cause__, RuntimeError)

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
            (tree / 'linked').symlink_to(base)
            with self.assertRaisesRegex(ValueError, 'missing WPT resource'), serve(tree) as origin:
                for path, status in [('page.html', 200), ('bad.js', 404),
                                     ('absent.js', 404), ('outside.html', 404), ('linked/secret.html', 404)]:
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

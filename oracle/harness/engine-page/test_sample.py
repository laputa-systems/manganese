"""Controls for the small paired browser sample."""
import hashlib
import io
import json
import os
import pty
import shlex
import signal
import subprocess
import sys
from contextlib import nullcontext
from pathlib import Path
from queue import Empty
import runpy
import tempfile
import unittest
import zlib
from unittest.mock import Mock, patch

import closure
import loupe
import managed
import pixels
from sample import Canary, Protocol, browser_digest, controls, coverage, frame, report, verify_canary
from corpus import chunk, filtered
from pool import address_space, expect_request, initial_session, kill_browser
from sample import Basis, CdpError, Document, Outcome, Pair, Reference, Relation, Result, Scope, capture, compare, grade, journey, required_passes, run, select, summary

HERE = Path(__file__).resolve().parent


def interrupt_probe(ignore_term: bool) -> None:
    def execute() -> None:
        client = Mock()
        client.send.side_effect = lambda *args: os.kill(os.getpid(), signal.SIGINT)
        setup = 'signal.signal(signal.SIGTERM, signal.SIG_IGN);' if ignore_term else ''
        source = f'import signal; signal.alarm(8); {setup} print("ready", flush=True); signal.pause()'
        with subprocess.Popen([sys.executable, '-c', source], process_group=0, stdout=subprocess.PIPE) as child, \
                subprocess.Popen([sys.executable, '-c', 'import signal; signal.alarm(8); signal.pause()'],
                                 process_group=child.pid) as sibling:
            if child.stdout.readline() != b'ready\n':
                raise RuntimeError('interrupt control did not start')
            with patch('journey.subprocess.Popen', return_value=child), patch('capture.Cdp', return_value=client), \
                    patch('journey.local.endpoint', return_value='endpoint'):
                try:
                    with journey.connected(Path()) as browser:
                        run(browser, '', Document('sample.html', {'case': Basis.HYDROGEN}))
                finally:
                    print(f'peer={sibling.wait(timeout=2)}', file=sys.stderr)
                    print(f'closed={client.close.call_count} sends={client.send.call_count} child={child.returncode}',
                          file=sys.stderr)
                    if child.poll() is None:
                        child.kill()

    capture.run_interruptible(execute, force_on_second=True)


def write_targets(engine: Path) -> Path:
    (engine / '.work').mkdir()
    conf = engine / 'conformance'
    conf.mkdir()
    (conf / 'web.tsv').write_text('dom/a\tunit\ttestharness\ncss/b\tunit\treftest\n')

    def write_target(name, rows):
        data = f'{name}-v1\tpin\tbrowser\ttarget\n{rows}'.encode()
        (engine / '.work' / f'{name}.tsv').write_bytes(data)
        digest = hashlib.sha1(f'blob {len(data)}\0'.encode() + data).hexdigest()
        (conf / f'{name}.digest').write_text(digest)

    write_target('wpt', 'dom/a/a.html\tobserve\t0078\n'
                 'dom/a/b.html\tobserve\t0061\n'
                 'dom/a/b.html\tstandard\t00620063\n'
                 'dom/a/c.html\thydrogen\t0065\n')
    write_target('wpt-ref', 'css/b/a.html\tobserve\tmatch\tcss/b/ref.html\n'
                 'css/b/b.html\thydrogen\tmismatch\tcss/b/ref.html\n')
    return conf


def contracts_probe(reference: str) -> None:
    with patch('capture.pinned_tree', return_value=(HERE, 'pin')), patch('capture.documents'), \
            patch('journey.prepare_loopback'), patch('capture.serve', return_value=nullcontext('http://fixture')), \
            patch('journey.connected', return_value=nullcontext(Mock(events=[]))), patch('capture.visit', return_value=nullcontext()), \
            patch('journey.text', side_effect=['waiting', '{"harness":0,"cases":[["e",0]]}'] * 2), \
            patch('journey.screenshot', side_effect=['first', reference] * 2):
        runpy.run_path(str(HERE / 'sample.py'), run_name='__main__')


class SampleTests(unittest.TestCase):
    def test_musl_loader_listing_for_sdk_process_lookup(self) -> None:
        listing = (
            '\t/lib/ld-musl-x86_64.so.1 (0x7f3f57f89000)\n'
            '\tlibproc2.so.1 => /usr/lib/libproc2.so.1 (0x7f3f57f20000)\n'
            '\tlibc.musl-x86_64.so.1 => /lib/ld-musl-x86_64.so.1 (0x7f3f57f89000)\n'
        )
        self.assertEqual(closure.loader_files(listing), {closure.LOADER, Path('/usr/lib/libproc2.so.1')})
        for invalid in ['', 'libproc2.so.1 => /usr/lib/libproc2.so.1 (0x1)', listing + 'libbroken => not found',
                        listing + 'libbroken => relative.so (0x5)', listing + '/usr/lib/libbad.so (unknown)']:
            with self.subTest(listing=invalid), self.assertRaises(ValueError):
                closure.loader_files(invalid)

    def test_managed_suite_requires_the_exact_test_count(self) -> None:
        report = {'type': 'suite', 'event': 'ok', 'passed': 1, 'failed': 0, 'ignored': 0, 'measured': 0, 'filtered_out': 3}
        target = managed.Target.CRAWLER
        good = json.dumps(report)
        managed.verify(subprocess.CompletedProcess([], 0, stdout='test output\n' + good + '\n'), target)
        with self.assertRaises(subprocess.CalledProcessError):
            managed.verify(subprocess.CompletedProcess([], 101, stdout=good), target)
        for invalid in ['', 'bad JSON', '[]', json.dumps({**report, 'passed': 0}), json.dumps({**report, 'passed': True}),
                        json.dumps({**report, 'failed': 1}), good + '\ntrailing output']:
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                managed.verify(subprocess.CompletedProcess([], 0, stdout=invalid), target)
        with self.assertRaises(ValueError):
            managed.verify(subprocess.CompletedProcess([], 0, stdout=good), managed.Target.TABS)

    def test_loupe_reader_rejects_wrong_or_trailing_module_bytes(self):
        with tempfile.TemporaryDirectory() as root:
            module = Path(root) / 'reader.wasm'
            original = b'\0asm'
            expected = hashlib.sha256(original).hexdigest()
            module.write_bytes(original)
            self.assertEqual(loupe.pinned(module, 4, expected), original)
            for data in (b'\0asy', b'\0as', b'\0asm\xff'):
                module.write_bytes(data)
                with self.subTest(data=data):
                    with self.assertRaises(loupe.InputMismatch) as error:
                        loupe.pinned(module, 4, expected)
                    self.assertEqual(error.exception.file, module)

    def test_canary_counts_include_observations_and_blocked_areas(self):
        with tempfile.TemporaryDirectory() as folder:
            engine = Path(folder)
            conf = write_targets(engine)
            areas = conf / 'web.tsv'
            areas.write_text('dom/a\tunit\ttestharness\t3\t1\t1\t2\ncss/b\tunit\treftest\t2\t1\t0\t1\n')
            plans = select(engine, 'pin', Scope.CANARY)
            self.assertEqual(len(plans), 5)
            results = dict.fromkeys(plans, Result(Outcome.UNSUPPORTED))
            results[('css/b', 'css/b/a.html')] = Result(Outcome.MATCH)
            results[('dom/a', 'dom/a/b.html')] = Result(Outcome.COMPLETE, 1)
            self.assertEqual(coverage(plans, results), '0/2 complete areas, equal-weight mean 25.00%, 1/3 required')
            results[('css/b', 'css/b/b.html')] = Result(Outcome.MATCH)
            self.assertEqual(coverage(plans, results), '1/2 complete areas, equal-weight mean 75.00%, 2/3 required')
            results.pop(('dom/a', 'dom/a/a.html'))
            with self.assertRaisesRegex(ValueError, 'incomplete canary'):
                coverage(plans, results)
            areas.write_text(areas.read_text().replace('testharness\t3', 'testharness\t2'))
            with self.assertRaisesRegex(ValueError, 'disagree'):
                select(engine, 'pin', Scope.CANARY)

    def test_canary_allows_a_two_second_page_timer_but_bounds_a_pending_result(self):
        doc = Document('delayed.html', {'finished': Basis.STANDARD})
        done = json.dumps({'harness': 0, 'cases': [['finished', 0]]})
        for canary, elapsed, outcome in [
            (False, 2.1, Outcome.TIMEOUT),
            (True, 2.1, Outcome.COMPLETE),
            (True, 20, Outcome.TIMEOUT),
        ]:
            with patch('capture.visit', return_value=nullcontext('page')), patch('sample.time.sleep'), \
                    patch('sample.time.monotonic', side_effect=[0, 0, elapsed]), \
                    patch('journey.text', side_effect=['waiting', 'undefined', done]):
                result = run(Mock(), 'http://control', doc, canary=canary)
                self.assertEqual(result.outcome, outcome)
                self.assertEqual(required_passes(doc, result), int(outcome == Outcome.COMPLETE))

    def test_controls_require_both_named_statuses_and_correct_pixels(self):
        client = Mock(events=[])
        with tempfile.TemporaryDirectory() as folder, patch('capture.serve', return_value=nullcontext('http://control')):
            tree = Path(folder)
            (tree / 'resources').mkdir()
            for name in ['testharness.js', 'testharnessreport.js']:
                (tree / 'resources' / name).touch()
            for actual in [[['pass', 1], ['fail', 0]], [['pass', 0], ['fail', 0]], [['pass', 0]]]:
                with patch('sample.secrets.token_hex', side_effect=['pass', 'fail']), \
                        patch('capture.visit', return_value=nullcontext('page')), \
                        patch('journey.text', side_effect=['waiting', json.dumps({'harness': 0, 'cases': actual})]):
                    with self.assertRaisesRegex(ValueError, 'named pass or failure'):
                        controls(client, tree, {Protocol.TESTHARNESS})
            with patch('capture.visit', return_value=nullcontext('page')), patch('sample.frame', return_value='wrong'):
                with self.assertRaisesRegex(ValueError, 'wrong pixels'):
                    controls(client, tree, {Protocol.REFTEST})
            results = json.dumps({'harness': 0, 'cases': [['pass', 0], ['fail', 1]]})
            images = []
            for strip in [b'\0\0\0\xff', b'\x40\0\0\xff' * 2]:
                white = b'\xff' * (pixels.WIDTH * 4)
                raw = b'\0' + strip + white[len(strip):] + (b'\0' + white) * (pixels.HEIGHT - 1)
                images.append(pixels.HEADER + chunk(b'IDAT', zlib.compress(raw)) + pixels.END)
            with patch('sample.secrets.token_hex', side_effect=['pass', 'fail']), \
                    patch('sample.secrets.randbelow', return_value=0), \
                    patch('capture.visit', return_value=nullcontext('page')), \
                    patch('journey.text', side_effect=['waiting', results, 'started', 'ready', 'started', 'ready']), \
                    patch('journey.screenshot_png', side_effect=images) as shots:
                controls(client, tree, {Protocol.TESTHARNESS, Protocol.REFTEST})
                self.assertEqual(shots.call_count, 2)

    def test_canary_rejects_lost_pages_and_a_changed_binary_before_scoring(self):
        with tempfile.TemporaryDirectory() as folder:
            browser = Path(folder) / 'browser'
            browser.write_bytes(b'before')
            digest = browser_digest(browser)
            key = ('dom/a', 'one.html')
            plans = {key: Document(key[1], {'required': Basis.HYDROGEN})}
            complete = {key: Result(Outcome.COMPLETE, 1)}
            with patch('sys.stderr', new_callable=io.StringIO) as diagnostics:
                verify_canary(browser, digest, plans, complete, complete)
                self.assertEqual(diagnostics.getvalue().count('1/1 complete areas'), 2)
            for outcome in [Outcome.CRASH, Outcome.DISCONNECTED]:
                for profile in [1, 2]:
                    rows = [complete, complete]
                    rows[profile - 1] = {key: Result(outcome)}
                    with patch('sys.stderr', new_callable=io.StringIO) as diagnostics, \
                            self.assertRaisesRegex(ValueError, f'page process lost.*profile {profile} one.html'):
                        verify_canary(browser, digest, plans, *rows)
                    self.assertIn(f'diagnostic profile {profile}: 0/1 complete areas', diagnostics.getvalue())
                    self.assertIn(outcome.value, diagnostics.getvalue())
            browser.write_bytes(b'after')
            with patch('sys.stderr', new_callable=io.StringIO) as diagnostics, self.assertRaisesRegex(ValueError, 'browser changed'):
                verify_canary(browser, digest, plans, complete, complete)
            self.assertEqual(diagnostics.getvalue(), '')

    def test_canary_describes_both_profiles_without_averaging_out_disagreement(self):
        browser = Path(__file__)
        doc = Document('dom/a.html', {'one': Basis.HYDROGEN})
        plans = {('dom', doc.path): doc}
        rows = [Result(Outcome.COMPLETE, 1), Result(Outcome.INCOMPLETE, 1)]
        with patch('journey.connected', return_value=nullcontext(Mock(events=[]))), patch('sample.controls'), \
                patch('sample.run', side_effect=rows), patch('sys.stderr', new_callable=io.StringIO) as diagnostics, \
                patch('sys.stdout', new_callable=io.StringIO) as output, self.assertRaisesRegex(ValueError, 'profiles differed'):
            compare(browser, 'origin', plans, canary=Canary(HERE, browser_digest(browser)))
        self.assertIn('diagnostic profile 1: 1/1 complete areas', diagnostics.getvalue())
        self.assertIn('diagnostic profile 2: 0/1 complete areas', diagnostics.getvalue())
        self.assertNotIn('both profiles', output.getvalue())

    def test_unknown_or_pending_states_cannot_produce_a_report_or_frame(self):
        with patch('journey.text', return_value='unknown'), self.assertRaisesRegex(ValueError, 'testharness state'):
            report(Mock(), 'page', Document('x', {}), timeout=20)
        with patch('journey.text', side_effect=['started', 'unknown']), self.assertRaisesRegex(ValueError, 'reference state'):
            frame(Mock(), 'page')
        with patch('journey.text', side_effect=['started', 'pending']), patch('sample.time.sleep'), \
                patch('sample.time.monotonic', side_effect=[0, 0, 15]), patch('journey.screenshot_png') as shots:
            self.assertEqual(frame(Mock(), 'page').outcome, Outcome.TIMEOUT)
            shots.assert_not_called()

    def test_nonready_frame_never_meets_a_relation(self):
        for state in ['error', 'unready']:
            with patch('capture.visit', return_value=nullcontext('page')), \
                    patch('journey.text', side_effect=['started', state]), patch('journey.screenshot_png') as capture_png:
                result = run(Mock(), 'origin', Pair('test', Relation.MISMATCH, 'ref'), canary=True)
                self.assertEqual(result.outcome, Outcome.INCOMPLETE)
                capture_png.assert_not_called()

    def test_decoded_pixels_ignore_compression_and_filters(self):
        line = bytes(range(256)) * 12 + bytes(range(128))
        self.assertEqual(len(line), pixels.WIDTH * 4)
        expected = hashlib.sha256(line * pixels.HEIGHT).hexdigest()
        first = b'\0' + line
        up = b'\2' + bytes(len(line))
        for mode in range(5):
            raw = first + filtered(line, line, 4, mode) + up * (pixels.HEIGHT - 2)
            body = zlib.compress(raw, level=mode)
            image = pixels.HEADER + chunk(b'IDAT', body[:5]) + chunk(b'IDAT', body[5:]) + pixels.END
            self.assertEqual(pixels.digest(image), expected)
        bad = bytearray(image)
        bad[-13] ^= 1
        for data in [image[:-1], bad, image + b'x', image[1:]]:
            with self.assertRaises(ValueError):
                pixels.digest(data)
        for packed in [body[:-1], body + zlib.compress(b''), zlib.compress(raw + b'x'),
                       zlib.compress(raw[:-1]), zlib.compress(b'\5' + raw[1:]), b'corrupt']:
            with self.assertRaises(ValueError):
                pixels.digest(pixels.HEADER + chunk(b'IDAT', packed) + pixels.END)

    def test_todo_observations(self):
        observation = journey.todo_observation
        self.assertEqual(observation('{"status":null,"errors":[],"count":0}'),
                         journey.TodoObservation(None, 0, ()))
        self.assertIs(observation('{"status":"complete","errors":[],"count":1}').status,
                      journey.TodoState.COMPLETE)
        with self.assertRaises(ValueError):
            observation('{"status":"unknown","errors":[],"count":0}')
        for field, invalid in [('status', []), ('status', {}), ('status', False),
                               ('count', False), ('count', -1), ('errors', {}), ('errors', [False])]:
            record = {'status': 'empty', 'errors': [], 'count': 0}
            record[field] = invalid
            with self.subTest(record=record), self.assertRaisesRegex(ValueError, 'invalid TodoMVC observation'):
                observation(json.dumps(record))

    def test_contracts_exit_after_both_profiles(self):
        with tempfile.TemporaryDirectory() as directory:
            conf = write_targets(Path(directory))
            (conf / 'web-contracts.tsv').write_text(
                '# protocol\tWPT document\ntestharness\tdom/a/c.html\nreftest\tcss/b/b.html\n')
            for reference, status in [('first', 1), ('second', 0)]:
                probe = f'from test_sample import contracts_probe; contracts_probe({reference!r})'
                result = subprocess.run([sys.executable, '-B', '-c', probe, '--engine', directory,
                                         '--browser', sys.executable, '--contracts'], cwd=HERE,
                                        capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, status, result.stderr)
                self.assertIn(f'protected both profiles 2 documents, {2 - status}/2 required', result.stdout, result.stderr)
                if status:
                    self.assertEqual(result.stderr, 'sample.py: protected documents missed (1): css/b/b.html\n')
                else:
                    self.assertEqual(result.stderr, '')

    def test_origin_request_errors(self):
        requests = Mock()
        requests.get.side_effect = [Empty, ('/next', 'Browser')]
        with self.assertRaisesRegex(TimeoutError, '/menu'):
            expect_request(requests, '/menu')
        with self.assertRaisesRegex(ValueError, '/replacement, got /next'):
            expect_request(requests, '/replacement')

    def test_wasm_artifacts(self):
        engine = 'libwasm_engine'
        jit = 'libwasm_jit'
        for names, accepted in [([], False), ([engine], True), ([jit], False), ([engine, jit], False)]:
            with self.subTest(names=names):
                artifacts = [{'reason': 'compiler-artifact', 'target': {'name': name}} for name in names]
                for name in (jit, engine):
                    artifacts.append({'reason': 'compiler-message', 'target': {'name': name}})
                artifacts.append({'reason': 'build-finished', 'success': True})
                result = subprocess.run(['jaq', '-ne', '-f', HERE / 'interpreter.jaq'],
                                        input='\n'.join(map(json.dumps, artifacts)), text=True, check=False,
                                        capture_output=True, timeout=5)
                self.assertEqual(result.returncode, 0 if accepted else 1, result.stderr)
                self.assertEqual(json.loads(result.stdout), accepted)

    def test_static_link_inputs(self):
        rows = """               VMA       Size Align Out     In      Symbol
             0x100         12     4         /build/libweb-probe.a(probe.o):(.text.startup)
             0x110         14     4         /build/libweb-probe.a(probe.o):(.text.first)
             0x120          2     1         /build/libweb-probe.a(local-raster.o):(.text)
             0x130         48    16         /build/Libraries/LibGC/Heap.cpp.o:(.text.Heap)
             0x160         10    16         /lib/liblibweb_bindings_rust.a(libjs_rust-123.0.rcgu.o):(.text.js)
             0x170         15    16         /lib/liblibgc_rust.a(libgc_rust-456.1.rcgu.o):(.text.gc)
             0x180         18    16         /lib/liblibweb_bindings_rust.a(libwasm_engine-abc.0.rcgu.o):(.text.wasm)
             0x1a0          7     1         /lib/libsample.rlib(sample.0.rcgu.o):(.text)
             0x1a8          6     1         /lib/libimg_jpeg-42.rlib(img_jpeg.0.rcgu.o):(.text)
             0x1b0          0     1         /lib/empty.cpp.o:(.text)
             0x1b0          9     1         /lib/libwebpkit-5a.rlib(webpkit.0.rcgu.o):(.text)
             0x1c0         27     1         /lib/data.cpp.o:(.rodata)
             0x1e0         34     4         /build/Libraries/LibRequests/CMakeFiles/LibRequests.dir/Request.cpp.o:(.text.stop)
"""
        def measure(data):
            return subprocess.run(['sh', HERE / 'measure.sh', '-'], input=data, text=True, capture_output=True, timeout=5)

        result = measure(rows)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, '')
        self.assertCountEqual(result.stdout.splitlines(), [
            'input\tobjects\ttext_bytes', 'libweb-probe.a\t2\t28', 'cpp/LibGC\t1\t48',
            'liblibweb_bindings_rust.a\t2\t28', 'liblibgc_rust.a\t1\t15', 'libsample.rlib\t1\t7',
            'cpp/LibRequests\t1\t34', 'libimg_jpeg.rlib\t1\t6', 'libwebpkit.rlib\t1\t9',
        ])
        for old, new in [('VMA', 'Addr'), ('libimg_jpeg', 'libother'), ('libwebpkit', 'libother'),
                         ('14     4', '0xe    4'), ('Heap.cpp.o:', 'Heap.o:'),
                         ('libwasm_engine-abc', 'libother-abc'), ('libgc_rust-456', 'libother-456'), ('libjs_rust-123', 'libother-123')]:
            with self.subTest(old=old):
                self.assertNotEqual(measure(rows.replace(old, new)).returncode, 0)
        for forbidden in ['libwasm_jit-b.0.o', 'libjs_jit-a.0.o', 'libvulkan.a(loader.o)', 'libfontconfig.a(font.o)',
                          'libwebp.a(webp_dec.o)', 'libjpeg.a(jcapimin.o)', 'libturbojpeg.a(api.o)', 'Libraries/LibGfx/ImageFormats/JPEGWriter.cpp.o',
                          'libpsl.a(psl.o)', 'libidn2.a(lookup.o)', 'libunistring.a(fold.o)',
                          'libjs_engine-a.rlib(control.o)', 'libfont_match.rlib(control.o)',
                          'Libraries/LibRequests/CMakeFiles/LibRequests.dir/RequestClient.cpp.o',
                          'Libraries/LibRequests/CMakeFiles/LibRequests.dir/WebSocket.cpp.o',
                          'Services/RequestServer/RequestClientEndpoint.cpp.o',
                          'Libraries/LibCamera/Devices.cpp.o', 'Services/WebRTCClient/ReceivedAudioReaderEndpoint.cpp.o',
                          'Libraries/LibWeb/MediaCapture/CameraVideoSource.cpp.o',
                          'Services/Compositor/CompositorWebContentClientEndpoint.cpp.o',
                          'Services/Compositor/RenderClockClientEndpoint.cpp.o',
                          'Services/Compositor/RenderClockServerEndpoint.cpp.o',
                          'Libraries/LibWebCommon/Page/InputTraceCodecs.cpp.o',
                          'Libraries/LibWeb/MediaCapture/MediaStream.cpp.o',
                          'liblibgc_api_test.a(ffi.o)', 'standalone-random.o', 'lifetime.o', 'Tests/LibGC/api.cpp.o']:
            with self.subTest(forbidden=forbidden):
                self.assertNotEqual(measure(rows + f'0x1e0 11 1 /lib/{forbidden}:(.text)\n').returncode, 0)

    def test_gc_inputs_must_come_from_the_page_build(self):
        rows = [
            '/build/objects/Libraries/LibGC/CMakeFiles/LibGC.dir/HeapBlock.cpp.o:(.text.startup)',
            'liblibgc_rust.a(libgc_rust-1.o):(.text.10block_pool9BlockPool7reclaim)',
            ' 0000 GC::g_block_descriptors',
            ' 0008 gc_card_table',
        ]
        with tempfile.TemporaryDirectory() as scratch:
            path = Path(scratch) / 'link.map'

            def check(content: list[str] | None, root: str = '/build') -> subprocess.CompletedProcess[str]:
                if content is not None:
                    path.write_text('\n'.join(content))
                return subprocess.run(['sh', '-ec', '. "$1"; require_gc_link "$2" "$3"',
                                       'check', HERE / 'gc-link.sh', path, root],
                                      capture_output=True, text=True, timeout=5)

            missing_map = check(None)
            self.assertEqual(missing_map.returncode, 2)
            self.assertNotIn('missing page table setup', missing_map.stderr)
            self.assertEqual(check(rows).returncode, 0)
            self.assertNotEqual(check(rows, '/different').returncode, 0)
            for missing in rows:
                with self.subTest(missing=missing):
                    failure = check([row for row in rows if row != missing])
                    self.assertNotEqual(failure.returncode, 0)
                    self.assertIn('missing page table setup or block reclamation', failure.stderr)

    def test_worker_mapping_must_fit_the_hard_limit(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            (proc / 'status').write_text('VmSize:\t4096 kB\n')
            (proc / 'limits').write_text('Max address space   8388608   8388608   bytes\n')
            self.assertEqual(address_space(proc), (4194304, 8388608))
            for sizes in ['1024 1024', '8388608 unlimited', '8388608 16777216', '0 0']:
                (proc / 'limits').write_text(f'Max address space   {sizes}  bytes\n')
                with self.subTest(sizes=sizes), self.assertRaises(ValueError):
                    address_space(proc)

    def test_initial_session_requires_blank_tab_and_ids(self):
        tab = {'url': 'about:blank', 'targetId': 'tab'}
        client = Mock()
        client.send.side_effect = [{'targetInfos': [tab]}, {'sessionId': 'session'}]
        self.assertEqual(initial_session(client), 'session')
        for targets, session in [([], 'ok'), ([tab, tab], 'ok'), ([{'url': 'about:blank'}], 'ok'),
                                 ([dict(tab, url='data:,')], 'ok'), ([tab], 1), ([tab], '')]:
            client = Mock()
            client.send.side_effect = [{'targetInfos': targets}, {'sessionId': session}]
            with self.subTest(targets=targets, session=session), self.assertRaises(ValueError):
                initial_session(client)

    def test_timeout_stops_surviving_worker(self):
        sleeper = [sys.executable, '-c', 'import signal; signal.pause()']
        with subprocess.Popen(sleeper) as browser, subprocess.Popen(sleeper) as worker:
            try:
                with self.assertRaisesRegex(TimeoutError, f'workers survived the browser: .*{worker.pid}'):
                    kill_browser(browser, [worker.pid], timeout=0)
                self.assertEqual(browser.returncode, -signal.SIGKILL)
                self.assertEqual(worker.wait(timeout=5), -signal.SIGKILL)
            finally:
                for process in (browser, worker):
                    if process.poll() is None:
                        process.kill()

    def test_current_suite_checks_every_path_and_byte(self) -> None:
        import settings

        digest = hashlib.sha256(b'original').hexdigest()
        with tempfile.TemporaryDirectory() as tmp, patch.object(settings, 'CURRENT_SUITE', {'chunks/test.js': digest}):
            root = Path(tmp)
            suite = root / 'suite'
            asset = suite / 'chunks/test.js'
            asset.parent.mkdir(parents=True)
            asset.write_bytes(b'original')
            settings.install_current(suite, root / 'clean')
            self.assertEqual((root / 'clean/chunks/test.js').read_bytes(), b'original')
            (suite / 'extra').touch()
            with self.assertRaisesRegex(ValueError, 'extra'):
                settings.install_current(suite, root / 'extra')
            (suite / 'extra').unlink()
            asset.write_bytes(b'changed')
            with self.assertRaisesRegex(ValueError, 'asset differs'):
                settings.install_current(suite, root / 'changed')
            asset.unlink()
            with self.assertRaisesRegex(ValueError, 'missing'):
                settings.install_current(suite, root / 'missing')
            asset.symlink_to(root / 'clean/chunks/test.js')
            with self.assertRaisesRegex(ValueError, 'invalid current suite path'):
                settings.install_current(suite, root / 'linked')

    def test_hacker_news_recording_must_match_before_launch(self) -> None:
        import hacker_news
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            with self.assertRaises(FileNotFoundError):
                hacker_news.recording(directory)
            (directory / 'hn.html').write_bytes(b'<title>wrong thread</title>')
            with self.assertRaisesRegex(ValueError, 'hn.html'):
                hacker_news.recording(directory)

    def test_hacker_news_terminal_version(self) -> None:
        master, slave = pty.openpty()
        try:
            subprocess.run([sys.executable, '-B', 'hacker_news.py', '-v'], cwd=HERE, stdout=slave,
                           check=True, timeout=10)
            self.assertIn(capture.FOOTER, os.read(master, 8192).decode().replace('\r\n', '\n'))
        finally:
            os.close(slave)
            os.close(master)

    def test_help_version_and_usage(self):
        for script in ('sample.py', 'pool.py', 'closure.py', 'journey.py', 'hacker_news.py', 'current_suite.py', 'suite_worker.py'):
            def cli(*args):
                return subprocess.run([sys.executable, '-B', script, *args], cwd=HERE, capture_output=True,
                                      text=True, timeout=10)
            usage = cli('-h')
            self.assertIn('oracle/harness/engine-page/' + script, usage.stdout)
            for text in ['Ctrl-C', '130', 'CPU_SLOT_COUNT', 'https://github.com/laputa-systems/manganese']:
                self.assertIn(text, usage.stdout)
            for result in [usage, cli(), cli('--help')]:
                self.assertEqual((result.returncode, result.stdout, result.stderr), (0, usage.stdout, ''))
            for option in ['--version', '-v']:
                version = cli(option)
                self.assertEqual((version.returncode, version.stderr), (0, ''))
                self.assertTrue(version.stdout.startswith(script + ' 1 '))
                self.assertRegex(version.stdout, r'\(source sha256 [0-9a-f]{12}\)\n$')
            required = ['--engine', '.', '--browser', '.'] if script == 'sample.py' else ['.']
            if script == 'journey.py':
                required = ['--browser', '.']
            if script == 'hacker_news.py':
                example = shlex.split(next(line for line in usage.stdout.splitlines() if line.startswith('  unshare ')))
                self.assertEqual(example[:5], ['unshare', '-Urn', 'python3', '-B', 'oracle/harness/engine-page/hacker_news.py'])
                required = example[5:]
                self.assertEqual(required, ['$HOME/.local/share/manganese/signed-out/hn-8863', '--browser', '$BROWSER'])
            if script == 'current_suite.py':
                example = shlex.split(next(line for line in usage.stdout.splitlines() if line.startswith('  python3 ')))
                self.assertEqual(example[:3], ['python3', '-B', 'oracle/harness/engine-page/current_suite.py'])
                required = example[3:]
                self.assertEqual(required, ['$HOME/repos/extensions', '.work/tmp/extension-suite'])
            if script == 'suite_worker.py':
                example = shlex.split(next(line for line in usage.stdout.splitlines() if line.startswith('  unshare ')))
                self.assertEqual(example[:5], ['unshare', '-Urn', 'python3', '-B', 'oracle/harness/engine-page/suite_worker.py'])
                required = example[5:]
                self.assertEqual(required, ['--browser', '$BROWSER', '--suite', '$SUITE'])
            cases = [([*required, '--bad'], '--bad')]
            if script == 'hacker_news.py':
                cases.append(([*required, '--hydrogen', './chromium'], '--hydrogen'))
            if script == 'sample.py':
                cases += [([*required, '--area', 'dom/a', '--area', 'dom/a'], '--area'),
                          ([*required, '--contracts', '--contracts'], '--contracts'),
                          ([*required, '--canary', '--canary'], '--canary'),
                          ([*required, '--area', 'dom/a', '--contracts'], '--contracts')]
            if script in ('sample.py', 'journey.py'):
                cases.append(([*required, '--limits', 'none'], '--limits'))
            if script == 'pool.py':
                cases.append(([*required, '--linkage', 'mixed'], '--linkage'))
            if script == 'sample.py':
                cases += [(['--engine', '.', '--browser', 'missing'], '--browser'),
                          (['--engine', '.', '--browser', sys.executable], '--engine'),
                          (['--engine', '.', '--browser', '.'], '--browser'),
                          (['--engine', '.', '--engine', '.', '--browser', '.'], '--engine')]
            for flags, flag in cases:
                result = cli(*flags)
                self.assertEqual((result.returncode, result.stdout), (2, ''), result.stderr)
                self.assertIn(flag, result.stderr)
                self.assertIn(script + ' -h', result.stderr)

    def test_interrupt_reaps_browser_during_sample(self):
        for ignore_term, expected in ((False, signal.SIGTERM), (True, signal.SIGKILL)):
            with self.subTest(ignore_term=ignore_term):
                probe = f'from test_sample import interrupt_probe; interrupt_probe({ignore_term})'
                result = subprocess.run([sys.executable, '-B', '-c', probe], cwd=HERE,
                                        capture_output=True, text=True, timeout=12)
                self.assertEqual(result.returncode, -signal.SIGINT, result.stderr)
                self.assertIn(f'peer={-signal.SIGKILL}\nclosed=1 sends=1 child={-expected}\nInterrupted.', result.stderr)
                self.assertNotIn('Traceback', result.stderr)

    def test_protocol_errors_and_profile_differences_prevent_grading(self):
        doc = Document('dom/a.html', {'one': Basis.HYDROGEN})
        plans = {('dom', doc.path): doc}
        success = Result(Outcome.COMPLETE, 1)
        error = CdpError('Runtime.evaluate', {'code': -32000, 'message': 'lost renderer'})
        with patch('journey.connected', return_value=nullcontext(Mock(events=[]))), patch('sample.run') as execute, \
                patch('builtins.print'):
            for reason in [error, TimeoutError('no reply')]:
                execute.side_effect = [success, reason]
                with self.assertRaisesRegex(RuntimeError, doc.path):
                    compare(Path(), 'origin', plans)
            execute.side_effect = [success, Result(Outcome.COMPLETE, 0)]
            with self.assertRaisesRegex(ValueError, 'profiles differed'):
                compare(Path(), 'origin', plans)
            execute.side_effect = [success, success]
            self.assertEqual(compare(Path(), 'origin', plans), {('dom', doc.path): success})

    def test_first_required_document_includes_observations(self):
        with tempfile.TemporaryDirectory() as directory:
            engine = Path(directory)
            conf = write_targets(engine)
            mixed = Document('dom/a/b.html', {'a': Basis.OBSERVE, 'bc': Basis.STANDARD})
            reference = Reference('css/b/b.html', Relation.MISMATCH, 'css/b/ref.html', Basis.HYDROGEN)
            self.assertEqual(select(engine, 'pin'), {
                ('dom/a', 'dom/a/b.html'): mixed,
                ('css/b', 'css/b/b.html'): reference})
            area = select(engine, 'pin', 'dom/a')
            self.assertEqual(list(area.values()), [
                Document('dom/a/a.html', {'x': Basis.OBSERVE}), mixed,
                Document('dom/a/c.html', {'e': Basis.HYDROGEN})])
            results = dict(zip(area, [Result(Outcome.COMPLETE), Result(Outcome.COMPLETE, 1),
                                      Result(Outcome.UNSUPPORTED)], strict=True))
            self.assertEqual(summary('dom/a', area, results),
                             'dom/a both profiles 3 documents, 1/2 required, observations 2')
            css = select(engine, 'pin', 'css/b')
            self.assertEqual(list(css.values()), [
                Reference('css/b/a.html', Relation.MATCH, 'css/b/ref.html', Basis.OBSERVE), reference])
            frames = dict(zip(css, [Result(Outcome.MATCH), Result(Outcome.MISS)], strict=True))
            self.assertEqual(summary('css/b', css, frames),
                             'css/b both profiles 2 documents, 0/1 required, observations 1')
            contracts = conf / 'web-contracts.tsv'
            header = '# protocol\tWPT document\n'
            second = 'testharness\tdom/a/c.html\n'
            contracts.write_text(header + second + 'reftest\tcss/b/b.html\ntestharness\tdom/a/b.html\n')
            self.assertEqual(select(engine, 'pin', Scope.CONTRACTS), {
                ('dom/a', 'dom/a/b.html'): mixed,
                ('dom/a', 'dom/a/c.html'): Document('dom/a/c.html', {'e': Basis.HYDROGEN}),
                ('css/b', 'css/b/b.html'): reference,
            })
            self.assertEqual(required_passes(mixed, Result(Outcome.COMPLETE, 1)), 1)
            self.assertEqual(required_passes(mixed, Result(Outcome.CRASH, 1)), 0)
            self.assertEqual(required_passes(reference, Result(Outcome.MATCH)), 1)
            self.assertEqual(required_passes(reference, Result(Outcome.UNSUPPORTED)), 0)
            for bad in ['', second + second, 'reftest\tdom/a/b.html\n', 'testharness\tdom/a/missing.html\n',
                        'testharness\tdom/a/a.html\n', 'reftest\tcss/b/a.html\n']:
                contracts.write_text(header + bad)
                with self.subTest(contracts=bad), self.assertRaises(ValueError):
                    select(engine, 'pin', Scope.CONTRACTS)
            for partial in ['', 'dom', 'dom/a/']:
                with self.assertRaisesRegex(ValueError, 'unknown web area'):
                    select(engine, 'pin', partial)
            with self.assertRaisesRegex(ValueError, 'wrong pin'):
                select(engine, 'other')
            (engine / '.work/wpt.tsv').write_bytes(b'')
            with self.assertRaisesRegex(ValueError, 'wrong target digest'):
                select(engine, 'pin')
            (conf / 'web.tsv').write_text('dom/a\tunit\tother\n')
            with self.assertRaisesRegex(ValueError, 'unknown protocol.*other.*dom/a'):
                select(engine, 'pin')
            (conf / 'web.tsv').write_text('dom/a\tunit\treftest\ndom/a\tunit\ttestharness\n')
            with self.assertRaisesRegex(ValueError, 'duplicate web area dom/a'):
                select(engine, 'pin')

    def test_exact_names_and_statuses(self):
        doc = Document('p', {'one': Basis.HYDROGEN, 'two': Basis.STANDARD, 'extra': Basis.OBSERVE})
        rows = [['one', 0], ['two', 1], ['extra', 0]]
        complete = grade(doc, {'harness': 0, 'cases': rows})
        self.assertEqual(complete.outcome, Outcome.COMPLETE)
        self.assertEqual(complete.passes, 1)
        self.assertEqual(json.loads(complete.details), {'PASS': 1, 'FAIL': 1})
        self.assertEqual(complete, grade(doc, {'harness': 0, 'cases': rows[::-1]}))
        swapped = [['one', 1], ['two', 0], ['extra', 0]]
        self.assertNotEqual(complete, grade(doc, {'harness': 0, 'cases': swapped}))
        for cases in [rows[:2], rows + [['new', 0]], rows + rows, [*rows[:2], ['other', 0]]]:
            incomplete = grade(doc, {'harness': 0, 'cases': cases})
            self.assertEqual((incomplete.outcome, incomplete.passes), (Outcome.INCOMPLETE, 0))
        self.assertEqual(grade(doc, {'harness': 1, 'cases': rows}).outcome, Outcome.INCOMPLETE)

    def test_mismatch_needs_different_screenshots(self):
        pair = Pair('test', Relation.MISMATCH, 'ref')
        with patch('capture.visit', return_value=nullcontext('page')), patch('journey.screenshot',
                side_effect=['same', 'same', 'first', 'second']):
            self.assertEqual(run(None, '', pair).outcome, Outcome.MISS)
            self.assertEqual(run(None, '', pair).outcome, Outcome.MATCH)

    def test_control_multicol_reply_with_and_without_close_failure(self):
        pair = Pair('css/css-multicol/abspos-containing-block-outside-spanner.html', Relation.MATCH, 'ref')
        for fail_close in [False, True]:
            client = Mock()
            failure = CdpError('Page.captureScreenshot', {'code': -32000, 'message': 'unsupported page feature'})
            client.send.side_effect = [{'targetId': 'id'}, {'sessionId': 'tab'}, {}, {}, {}, {'loaderId': 'loader'},
                                       failure, RuntimeError('close failed') if fail_close else {}]
            client.wait_event.side_effect = [{'loaderId': 'loader', 'name': 'load'}, {'sessionId': 'tab'}]
            if fail_close:
                with self.assertRaises(CdpError) as result:
                    run(client, '', pair)
                self.assertTrue(result.exception.cleanup_failed)
            else:
                self.assertEqual(run(client, '', pair).outcome, Outcome.UNSUPPORTED)
            self.assertEqual(client.send.call_args_list[-2].args[0], 'Page.captureScreenshot')

    def test_canary_records_a_lost_renderer_only_during_observation(self):
        doc = Document('page', {'one': Basis.HYDROGEN})
        pair = Pair('test', Relation.MATCH, 'ref')
        for item, observer, method in [(doc, 'journey.text', 'Runtime.evaluate'),
                                        (pair, 'sample.frame', 'Page.captureScreenshot')]:
            for message in ('Broken pipe (os error 32)', 'unexpected end of file'):
                failure = CdpError(method, {'code': -32000, 'message': message})
                with patch('capture.visit', side_effect=failure), self.assertRaises(CdpError):
                    run(None, '', item, canary=True)
                with patch('capture.visit', return_value=nullcontext('page')), patch(observer, side_effect=failure):
                    self.assertEqual(run(None, '', item, canary=True).outcome, Outcome.DISCONNECTED)
                    if item == doc:
                        with self.assertRaises(CdpError):
                            run(None, '', item)
                    failure.cleanup_failed = True
                    with self.assertRaises(CdpError):
                        run(None, '', item, canary=True)

    def test_only_classify_recognized_renderer_errors(self):
        doc = Document('page', {'one': Basis.HYDROGEN})
        for method, code in [('Page.navigate', -32000), ('Runtime.evaluate', -32602)]:
            failure = CdpError(method, {'code': code, 'message': 'unexpected end of file'})
            with patch('capture.visit', return_value=nullcontext('page')), patch('journey.text', side_effect=failure):
                with self.assertRaises(CdpError):
                    run(None, '', doc, canary=True)
        for method, code, message in [('Page.captureScreenshot', -32602, 'unsupported page feature'),
                                      ('Page.captureScreenshot', -32000, 'unknown failure'),
                                      ('Runtime.evaluate', -32000, 'unsupported page feature')]:
            with patch('sample.script', side_effect=CdpError(method, {'code': code, 'message': message})):
                with self.assertRaises(CdpError):
                    run(None, '', doc)

    def test_missing_documents_never_earn_credit(self):
        doc = Document('page', {'one': Basis.HYDROGEN})
        for message, kind in [('unexpected end of file', Outcome.DISCONNECTED), ('timed out', Outcome.TIMEOUT),
                              ('unsupported page feature', Outcome.UNSUPPORTED), ('unknown', Outcome.FAILED)]:
            failure = capture.NavigationError({'errorText': message})
            with patch('sample.script', side_effect=failure):
                self.assertEqual(run(None, '', doc).outcome, kind)
                failure.cleanup_failed = True
                with self.assertRaises(capture.NavigationError):
                    run(None, '', doc)


if __name__ == '__main__':
    unittest.main()

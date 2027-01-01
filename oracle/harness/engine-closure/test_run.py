import contextlib
import hashlib
import io
import json
import mmap
import os
import pty
import shlex
import signal
import subprocess
import sys
import unittest
import zipfile
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import check_hydrogen
import link_trace
import resources
import run
import sections


class EmbeddedResources(unittest.TestCase):
    def test_keyword_inventories_and_report(self) -> None:
        names = ('kLocaleInventory', 'kCalendarInventory', 'kAllNumberSystems', 'kAllCurrencies', 'kAllCollations')
        self.assertEqual(resources.KEYWORD_INVENTORIES, names)
        values = [b'af en-US', b'buddhist gregory', b'arab latn', b'AED USD', b'emoji stroke']
        header = b'\n'.join(b'constexpr std::string_view ' + name.encode() + b' = "' + data + b'";'
                            for name, data in zip(names, values, strict=True)) + b'\n'
        digest = hashlib.sha256(header).hexdigest()
        with TemporaryDirectory() as directory, patch.object(resources, 'KEYWORD_VALUES_SHA256', digest):
            root = Path(directory)
            ladybird, source = root / 'ladybird', root / 'source'
            for relative in ('Base/res/fonts/SerenitySans-Regular.ttf', 'Base/res/fonts/NotoEmoji.ttf',
                             'Libraries/LibWeb/CSS/Default.css', 'Libraries/LibWeb/CSS/QuirksMode.css',
                             'Libraries/LibWeb/MathML/Default.css', 'Libraries/LibWeb/SVG/Default.css'):
                path = ladybird / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(relative.encode())
            for relative in ('crates/url/src/effective_tld_names.dat', 'crates/jpeg-encode/data/srgb-icc.bin',
                             'oracle/harness/engine-page/extension-test.js'):
                path = source / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(relative.encode())
            atlas = root / 'address.gray'
            atlas.write_bytes(b'x' * (95 * 481))
            image, generated, saved = root / 'browser', root / 'keyword-values.h', root / 'report.json'
            generated.write_bytes(header)
            image.write_bytes(b'!'.join(path.read_bytes() for _, _, path in resources.assets(ladybird, atlas, source))
                              + b'!' + b'!'.join(values))
            args = ['resources.py', str(image), str(ladybird), str(atlas), '--source', str(source)]

            def report(extra: list[str]) -> str:
                output = io.StringIO()
                with patch.object(sys, 'argv', args + extra), contextlib.redirect_stdout(output):
                    resources.main()
                return output.getvalue()

            old = json.loads(report([]))
            self.assertEqual(set(old), {'binary_sha256', 'resources'})
            self.assertEqual(len(old['resources']), 10)
            result = report(['--keyword-values', str(generated)])
            saved.write_text(result)
            self.assertEqual(report(['--keyword-values', str(generated), '--verify', str(saved)]), result)
            parsed = json.loads(result)
            self.assertEqual(parsed['keyword_values_sha256'], digest)
            self.assertEqual(parsed['resources'][:10], old['resources'])
            for match, name, value in zip(parsed['resources'][10:], names, values, strict=True):
                self.assertEqual(match['source'], f'keyword-values.h:{name}')
                self.assertEqual((match['size'], match['count'], match['sha256']),
                                 (len(value), 2, hashlib.sha256(value).hexdigest()))
                self.assertIn('LICENSE-Unicode', match['notice'])
            generated.write_bytes(header + b' ')
            with self.assertRaisesRegex(ValueError, 'differs from the replay-generated input'):
                report(['--keyword-values', str(generated)])
            generated.unlink()
            with self.assertRaises(FileNotFoundError):
                report(['--keyword-values', str(generated)])
            generated.write_bytes(header)
            data = image.read_bytes()
            for name, value in zip(names, values, strict=True):
                image.write_bytes(data.replace(value, b'?' + value[1:]))
                with self.assertRaisesRegex(ValueError, f'resource missing or changed: .*{name}'):
                    report(['--keyword-values', str(generated)])
            image.write_bytes(data + b'changed')
            with self.assertRaisesRegex(ValueError, 'inventory differs'):
                report(['--keyword-values', str(generated), '--verify', str(saved)])
            for malformed in (header.replace(b'constexpr std::string_view kAllCurrencies', b'// missing'),
                              header + header.splitlines()[0] + b'\n'):
                with (
                    patch.object(resources, 'KEYWORD_VALUES_SHA256', hashlib.sha256(malformed).hexdigest()),
                    image.open('rb') as stream,
                    mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as binary,
                    self.assertRaisesRegex(ValueError, 'expected one keyword inventory'),
                ):
                    list(resources.keyword_assets(binary, malformed))

    def test_emoji_tables(self) -> None:
        def export(override: str = '') -> bytes:
            data = io.BytesIO()
            with zipfile.ZipFile(data, 'w') as archive:
                for index, name in enumerate(resources.EMOJI_PROPERTIES, start=65):
                    ranges = '[[9200,9200]]' if index in (65, 71) else '[]'
                    if index == 71 and override:
                        ranges = override
                    archive.writestr(f'uprops/small/{name}.toml', f"""
                        [[binary_property]]
                        uproperty_discr = {index}
                        long_name = "{name}"
                        strings = ["☂️{index}", "ab"]
                        ranges = {ranges}
                    """)
            return data.getvalue()

        with mmap.mmap(-1, 128) as binary:
            binary.write(b'prefix\xf0\x23\0\0\xf0\x23\0\0')
            for index in range(65, 72):
                binary.write(f'☂️{index}\0ab'.encode())
            archive = export()
            matches = list(resources.emoji_assets(binary, archive))
            self.assertEqual(len(matches), 8)
            self.assertEqual((matches[0]['offset'], matches[0]['size']), (6, 8))
            self.assertEqual((matches[1]['offset'], matches[1]['size']), (14, 11))
            with self.assertRaisesRegex(ValueError, 'inconsistent emoji ranges: .*RGI_Emoji'):
                list(resources.emoji_assets(binary, export('[]')))
            binary[14 + 8] = 1
            with self.assertRaisesRegex(ValueError, 'resource missing or changed: .*Basic_Emoji.toml:strings'):
                list(resources.emoji_assets(binary, archive))
            binary[14 + 8] = 0
            binary[6] = 0
            with self.assertRaisesRegex(ValueError, 'resource missing or changed: .*Basic_Emoji.toml:ranges'):
                list(resources.emoji_assets(binary, archive))

    def test_suffix_tables(self) -> None:
        with TemporaryDirectory() as directory, mmap.mmap(-1, 64) as binary:
            obj = Path(directory) / 'url.o'

            def compile_index(second: int) -> None:
                body = f"""
                    const char names[5] __attribute__((section(".rodata..Lanon.abcdef.0"))) = "abcde";
                    const char index_bytes[] __attribute__((section(".rodata..Lanon.abcdef.1"))) =
                        {{0,0,0,0,2,0,1,0, {second},0,0,0,3,0,0,1}};
                """
                subprocess.run(['clang', '-x', 'c', '-c', '-', '-o', obj], input=body, text=True, check=True)

            binary.write(b'prefix:abcde\0\0\0\0\2\0\1\0\2\0\0\0\3\0\0\1')
            compile_index(2)
            matches = list(resources.suffix_assets(binary, obj))
            self.assertEqual([(m['source'], m['offset'], m['size']) for m in matches],
                             [('SUFFIX_NAMES', 7, 5), ('SUFFIX_ENTRIES', 12, 16)])
            binary[27] = 0
            with self.assertRaisesRegex(ValueError, 'resource missing or changed: SUFFIX_ENTRIES'):
                list(resources.suffix_assets(binary, obj))
            compile_index(1)
            with self.assertRaisesRegex(ValueError, 'invalid suffix record'):
                list(resources.suffix_assets(binary, obj))

    def test_compiled_resources(self) -> None:
        with TemporaryDirectory() as directory:
            root = Path(directory)
            for name, body in [
                ('icudt78l_dat.o', 'const char icu[] = "unicode";'),
                ('HSTSPreloadData.cpp.o',
                 'const char hosts[] __attribute__((section(".rodata._ZN4HTTPL20s_hsts_preload_namesE"))) = "names";'
                 'const char indices[] __attribute__((section(".rodata._ZN4HTTPL22s_hsts_preload_offsetsE"))) = "offsets";'),
            ]:
                subprocess.run(['clang', '-x', 'c', '-c', '-', '-o', root / name], input=body, text=True, check=True)
            with mmap.mmap(-1, 64) as binary:
                binary.write(b'prefix:unicode\0names\0offsets\0')
                matches = list(resources.compiled_assets(binary, root))
                self.assertEqual([item['offset'] for item in matches], [7, 15, 21])
                binary[21] = ord('x')
                with self.assertRaisesRegex(ValueError, 'resource missing or changed: .*preload_offsets'):
                    list(resources.compiled_assets(binary, root))
                (root / 'icudt78l_dat.o').unlink()
                with self.assertRaises(FileNotFoundError):
                    list(resources.compiled_assets(binary, root))

    def test_changed_atlas(self) -> None:
        with TemporaryDirectory() as directory:
            atlas = Path(directory) / 'address.gray'
            image = Path(directory) / 'browser'
            data = bytes(95 * 481)
            atlas.write_bytes(data)
            image.write_bytes(b'prefix' + data + b'suffix')
            with image.open('rb') as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as binary:
                match = resources.locate(binary, atlas.name, 'fixture', atlas)
                self.assertEqual(match['offset'], len(b'prefix'))
                atlas.write_bytes(b'\xff' + data[1:])
                with self.assertRaisesRegex(ValueError, 'resource missing or changed: address.gray'):
                    resources.locate(binary, atlas.name, 'fixture', atlas)


class LikelySubtags(unittest.TestCase):
    def test_interrupted_comparison_discards_staged_files(self):
        root = Path(__file__).resolve().parents[3]
        probe = Path(__file__).with_name('likely-subtags.sh').resolve()
        for sig in (signal.SIGHUP, signal.SIGINT, signal.SIGQUIT, signal.SIGTERM):
            with self.subTest(signal=sig), TemporaryDirectory() as directory:
                git = Path(directory) / 'git'
                git.write_text(f'#!/bin/sh\nkill -s {sig.name[3:]} "$PPID"\n')
                git.chmod(0o700)
                env = {**os.environ, 'PATH': directory + os.pathsep + os.environ['PATH'],
                       'LADYBIRD_ROOT': directory, 'NODE_BUILD': directory, 'TMPDIR': directory}
                command = ['prlimit', '--core=0:0', '--', 'sh', probe]
                result = subprocess.run(command, cwd=root, env=env, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, -sig, result.stderr)
                self.assertIn('Interrupted.', result.stderr)
                self.assertIn('proof_dir=', result.stdout)
                self.assertEqual(list(Path(directory).iterdir()), [git])


class Hydrogen(unittest.TestCase):
    def test_patch_states(self):
        self.assertEqual(set(check_hydrogen.PATCH_TARGETS), set(check_hydrogen.PatchState))
        for state, targets in [('apply', 'HDW'), ('not-applicable', '-'), ('superseded', '-')]:
            self.assertEqual(check_hydrogen.PATCH_TARGETS[check_hydrogen.PatchState(state)], targets)
        with self.assertRaises(ValueError):
            check_hydrogen.PatchState('skipped')

    def test_inputs(self):
        command = [sys.executable, '-B', check_hydrogen.__file__]
        help_text = subprocess.check_output(command, text=True)
        for flag in ('-h', '--help'):
            self.assertEqual(subprocess.check_output([*command, flag], text=True), help_text)
        self.assertIn('Example:', help_text)
        self.assertIn(check_hydrogen.WORKSTATION, help_text)
        invalid = subprocess.run([*command, 'recipe'], capture_output=True, text=True)
        self.assertEqual(invalid.returncode, 2)
        self.assertIn('ungoogled', invalid.stderr)

    def test_cancel_after_staging(self):
        for sig in (signal.SIGINT, signal.SIGTERM):
            with self.subTest(signal=sig), TemporaryDirectory() as directory:
                staged = f"""import check_hydrogen as audit
import signal

def stage(repository, archive, desktop):
    (desktop / 'recipe.tar').touch()
    signal.raise_signal({int(sig)})
    raise AssertionError('continued after cancellation')

audit.check = stage
audit.run_interruptible(audit.main)
"""
                result = subprocess.run(
                    [sys.executable, '-B', '-c', staged, 'recipe', 'archive'],
                    cwd=check_hydrogen.HERE, env={**os.environ, 'TMPDIR': directory},
                    capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(result.returncode, -sig, result.stderr)
                self.assertIn('Interrupted.', result.stderr)
                self.assertEqual(list(Path(directory).iterdir()), [])


STATUS = """reason: completed
completed: 21/21
pass: 21
fail: 0
timeout: 0
crashed: 0
skipped: 0
remaining: 0
active views:
  - View 1 (pid 36): about:blank (no active test)
"""
BINARY = Path('/source/Build/release/bin/test-web')
MISSING = 'liblagom-webview.so.0'


class Replay(unittest.TestCase):
    def test_final_status(self):
        run.check_status(STATUS, 21)
        run.check_status(STATUS.split('  - View')[0], 21)
        for status in [
            STATUS.replace('completed: 21/21', 'completed: 21/22'),
            STATUS.replace('pass: 21', 'pass: 21\npass: 20'),
            STATUS.replace('crashed: 0\n', ''),
            STATUS.replace('remaining: 0', 'remaining: 1'),
            STATUS.replace('no active test', 'duration: 2s'),
            STATUS + 'timeout: 1\n',
        ]:
            with self.subTest(status=status), self.assertRaises(RuntimeError):
                run.check_status(status, 21)
        with self.assertRaises(RuntimeError):
            run.check_status(STATUS, 22)

    def test_loader_requires_the_withheld_library_and_test_web(self):
        error = f'Error loading shared library {MISSING}: No such file or directory (needed by {BINARY})\n'
        run.check_exit(127, error + 'Error relocating test-web: symbol not found\n', BINARY, MISSING)
        for code, output in [
            (0, error), (127, ''), (127, 'wrong executable\n' + error),
            (127, error.replace(MISSING, 'libother.so')),
            (127, error.replace(str(BINARY), 'ladybird-net')),
            (127, error.replace('No such file or directory', 'Permission denied')),
        ]:
            with self.subTest(code=code, output=output), self.assertRaises(RuntimeError):
                run.check_exit(code, output, BINARY, MISSING)

    def test_all_traced_tasks_need_exit_records(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            trace = root / 'trace.4'
            trace.write_text('execve("/usr/bin/python3", [], []) = 0\n')
            with self.assertRaisesRegex(ValueError, 'missing task exit'):
                run.observe(root)

    def test_fixture_failure_even_with_zero_exit(self):
        run.check_exit(0, 'normal output', BINARY, None)
        for label in ['', 'HTTPS ']:
            output = f"Failed to read {label}echo server port from buffer: ''"
            with self.assertRaises(RuntimeError):
                run.check_exit(0, output, BINARY, None)
        with self.assertRaises(RuntimeError):
            run.check_exit(127, '', BINARY, None)


class LinkTrace(unittest.TestCase):
    def test_section_accounting(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary, trace, store = root / 'browser', root / 'trace', root / 'inputs'
            archive, lazy = root / 'test.a', root / 'lazy.a'
            for name in ('keep', 'discard', 'unused'):
                source = f'#![no_std]\n#[unsafe(no_mangle)] pub fn {name}() {{}}'
                subprocess.run(['rustc', '--edition=2024', '--crate-type=lib', '--emit=obj',
                                '-Cpanic=abort', '-o', root / f'{name}.o', '-'],
                               input=source, text=True, check=True)
            subprocess.run(['llvm-ar', 'rcs', archive, root / 'keep.o', root / 'discard.o'], check=True)
            subprocess.run(['llvm-ar', 'rcsT', lazy, root / 'unused.o'], check=True)
            link_map = root / 'browser.map'
            with trace.open('wb') as output:
                subprocess.run(['mold', '-static', '-pie', '-e', 'keep', '--gc-sections', '--trace',
                                '--Map', link_map, f'--print-gc-sections={root}/browser.gc', '-o', binary,
                                '--whole-archive', archive, '--no-whole-archive', lazy], stdout=output, check=True)
            link_trace.retained(binary, trace, store, verify=False, diagnostics=True)
            link_trace.retained(binary, trace, store, verify=True)
            keep, discard, unused = f'{archive}(keep.o)', f'{archive}(discard.o)', f'{lazy}({root}/unused.o)'
            names = {keep, discard, unused}
            report = sections.account(binary, store, names)
            self.assertEqual(report['retained'], {keep: {'.text': sections.allocated(binary)['.text'].size}})
            self.assertEqual(report['discarded_only'], [discard])
            self.assertEqual(report['trace_only'], [unused])
            with self.assertRaisesRegex(ValueError, 'unknown input'):
                sections.account(binary, store, names - {keep})
            (store / 'browser.map').write_text(link_map.read_text().replace(' .text\n', ' .other\n'))
            with self.assertRaisesRegex(ValueError, 'unexpected allocated output'):
                sections.account(binary, store, names)
            (store / 'browser.map').write_text(link_map.read_text().split(' .text\n')[0].rsplit('\n', 1)[0] + '\n')
            with self.assertRaisesRegex(ValueError, 'missing allocated'):
                sections.account(binary, store, names)
            with self.assertRaisesRegex(ValueError, 'differ'):
                link_trace.retained(binary, trace, store, verify=True)

    def test_cli_help_and_documented_example(self):
        command = [sys.executable, '-B', link_trace.__file__]
        bare = subprocess.run(command, capture_output=True, text=True, check=True)
        self.assertEqual(bare.stderr, '')
        for flag in ('-h', '--help'):
            result = subprocess.run([*command, flag], capture_output=True, text=True, check=True)
            self.assertEqual(result.stdout, bare.stdout)
            self.assertEqual(result.stderr, '')
        positions = [bare.stdout.index(section) for section in
                     ('usage:', 'positional arguments:', 'options:', 'Example:', 'Maintained by Joshua Li:')]
        self.assertEqual(positions, sorted(positions))
        example = shlex.split(bare.stdout.split('Example:\n', 1)[1].splitlines()[0])
        self.assertEqual(example[:3], ['python3', '-B', 'oracle/harness/engine-closure/link_trace.py'])
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'manganese-crabc').write_bytes(b'browser')
            (root / 'browser-crabc.trace').write_text('trace: /absent.o\n')
            result = subprocess.run([sys.executable, '-B', link_trace.__file__, *example[3:]], cwd=root,
                                    capture_output=True, text=True, check=True)
            self.assertEqual(result.stderr, '')
            output = json.loads(result.stdout)
            self.assertEqual(output['observations'], 1)
            self.assertEqual(output['inputs'][0]['container'], '/absent.o')
            self.assertNotIn('Maintained by Joshua Li:', result.stdout)

    def test_cli_version_and_terminal_footer(self):
        command = [sys.executable, '-B', link_trace.__file__]
        redirected = subprocess.run([*command, '--version'], capture_output=True, text=True, check=True)
        self.assertRegex(redirected.stdout, r'^link_trace.py 1 \(source sha256 [0-9a-f]{12}\)\n$')
        self.assertEqual(redirected.stderr, '')
        short = subprocess.run([*command, '-v'], capture_output=True, text=True, check=True)
        self.assertEqual(short.stdout, redirected.stdout)
        master, slave = pty.openpty()
        try:
            process = subprocess.run([*command, '--version'], stdout=slave, stderr=subprocess.PIPE, timeout=10)
            os.close(slave)
            slave = -1
            output = os.read(master, 8192).decode().replace('\r\n', '\n')
            self.assertEqual(process.returncode, 0)
            self.assertEqual(process.stderr, b'')
            self.assertEqual(output, redirected.stdout + link_trace.capture.FOOTER + '\n')
        finally:
            os.close(master)
            if slave != -1:
                os.close(slave)

    def test_cli_errors_use_stderr_and_distinct_exit_codes(self):
        command = [sys.executable, '-B', link_trace.__file__]
        for args in (['--unknown'], ['only-one'], ['a', 'b', 'extra']):
            with self.subTest(args=args):
                result = subprocess.run([*command, *args], capture_output=True, text=True)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(result.stdout, '')
                self.assertIn('link_trace.py: error:', result.stderr)
                self.assertIn('link_trace.py -h', result.stderr)
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary, trace = root / 'browser', root / 'trace'
            binary.write_bytes(b'browser')
            for text in ('', 'invalid\n'):
                trace.write_text(text)
                result = subprocess.run([*command, str(binary), str(trace)], capture_output=True, text=True)
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stdout, '')
                self.assertIn('link_trace.py:', result.stderr)
                self.assertNotIn('Traceback', result.stderr)
            result = subprocess.run([*command, str(root / 'missing'), str(trace)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stdout, '')
            self.assertIn('missing', result.stderr)
            self.assertNotIn('Traceback', result.stderr)

    def test_inventory_preserves_members_duplicates_and_missing_containers(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary = root / 'browser'
            binary.write_bytes(b'browser')
            archive = root / 'lib.a'
            archive.write_bytes(b'archive')
            missing = root / 'missing.o'
            trace = root / 'trace'
            trace.write_text(f'trace: {archive}(a.o)\ntrace: {missing}\ntrace: {archive}(a.o)\n'
                             f'trace: {archive}(lib.rmeta)\n')
            result = link_trace.inventory(binary, trace)
            self.assertEqual(result['binary_sha256'], 'd4c3e8a11256ab82a4fc72560eb4a2b0e87bad820c290dd9b03616de240aa6db')
            self.assertEqual(result['observations'], 4)
            self.assertEqual(result['inputs'], [
                {'container': str(archive), 'member': 'a.o', 'observations': 2, 'container_present': True},
                {'container': str(archive), 'member': 'lib.rmeta', 'observations': 1, 'container_present': True},
                {'container': str(missing), 'member': None, 'observations': 1, 'container_present': False},
            ])

    def test_retained_inputs_survive_cleanup_and_reject_drift(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary, trace, store = root / 'browser', root / 'trace', root / 'inputs'
            binary.write_bytes(b'browser')
            obj, archive, thin = root / 'a.o', root / 'lib.a', root / 'thin.a'
            for data in (b'one', b'two'):
                obj.write_bytes(data)
                subprocess.run(['llvm-ar', 'qc', archive, obj], check=True)
            subprocess.run(['llvm-ar', 'rcsT', thin, obj], check=True)
            trace.write_text(f'trace: {archive}(a.o)\n')
            before = set(root.iterdir())
            with self.assertRaisesRegex(ValueError, 'unresolved archive member'):
                link_trace.retained(binary, trace, store, verify=False)
            self.assertEqual(set(root.iterdir()), before)
            trace.write_text(f'trace: {archive}(a.o)\n' * 2 + f'trace: {thin}({obj})\n')
            saved = link_trace.retained(binary, trace, store, verify=False)
            with self.assertRaises(FileExistsError):
                link_trace.retained(binary, trace, store, verify=False)
            manifest = json.loads((store / 'manifest.json').read_text())
            self.assertEqual(manifest['archive_positions'][str(archive)]['a.o'], [1, 2])
            self.assertEqual(set(manifest['sha256']), {str(obj), str(archive), str(thin)})
            for path in (obj, archive, thin):
                path.unlink()
            self.assertEqual(link_trace.retained(binary, trace, store, verify=True), saved)
            member = next(path for path in store.iterdir() if path.read_bytes() == b'two')
            member.write_bytes(b'new')
            with self.assertRaisesRegex(ValueError, 'differ'):
                link_trace.retained(binary, trace, store, verify=True)
            member.unlink()
            with self.assertRaises(FileNotFoundError):
                link_trace.retained(binary, trace, store, verify=True)

    def test_refuses_empty_and_malformed_traces(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary = root / 'browser'
            binary.write_bytes(b'browser')
            trace = root / 'trace'
            for text in ('', 'warning: /a.o\n', 'trace: relative.o\n', 'trace: /lib.a()\n'):
                trace.write_text(text)
                with self.subTest(text=text), self.assertRaises(ValueError):
                    link_trace.inventory(binary, trace)


if __name__ == '__main__':
    unittest.main()

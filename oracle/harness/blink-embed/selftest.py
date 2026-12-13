import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import bindings
import reference


class CargoLink(unittest.TestCase):
    def test_rejects_unrelated_section_reports(self) -> None:
        collect = runpy.run_path(str(Path(__file__).with_name('private-engine.py')))['collected_inputs']
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'sections.log').write_text('removing unused section one.o:(.text)\n')
            (root / 'blink-host.map').write_text('VMA LMA Size Align Out In Symbol\n1 1 1 1         two.o:(.data)\n')
            with self.assertRaisesRegex(ValueError, 'no shared inputs'):
                collect(root)

    def test_engine_uses_only_witness_members_without_host_unwinder(self) -> None:
        select = runpy.run_path(str(Path(__file__).with_name('private-engine.py')))['selected_inputs']
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'sections.log').write_text(
                'removing unused section blink_host.lto.used.o:(.text)\n'
                'removing unused section blink_host.lto.idle.o:(.text)\n'
                'removing unused section blink_host.lto.engine.a(dead.o at 90).o:(.text)\n'
                'removing unused section blink_host.lto.engine.a(selected.o at 150).o:(.text)\n')
            (root / 'blink-host.map').write_text(
                'VMA LMA Size Align Out In Symbol\n'
                '1 1 1 1         blink_host.lto.used.o:(.text.f)\n'
                '2 2 1 1         blink_host.lto.engine.a(selected.o at 150).o:(.data.g)\n')
            (root / 'engine.a').write_bytes(b'!<thin>\n')
            (root / 'production-link.rsp').write_text(
                '-flto=thin -Wl,--start-lib used.o idle.o obj/libunwind/UnwindLevel1.o '
                '-Wl,--end-lib engine.a other.a -lm')
            report = root / 'extracted.tsv'
            report.write_text('reference\textracted\tsymbol\nbridge.o\tused.o\tf\n'
                              'used.o\tidle.o\tunused\n'
                              'used.o\tengine.a(lib/dead.o)\tdead\n'
                              'used.o\tengine.a(lib/selected.o)\tg\n'
                              'std.o\t/static-unwind/libgcc_s.a(unwind-dw2.o)\t_Unwind_GetCFA\n'
                              'used.o\tobj/libunwind/UnwindLevel1.o\t_Unwind_Resume\n')
            self.assertEqual(select(root, root, root, root, root / 'shim.a'),
                             ['-flto=thin', 'used.o', str(root / 'lib/selected.o')])
            report.write_text(report.read_text() + 'used.o\tmissing.o\th\n')
            with self.assertRaisesRegex(ValueError, 'unmatched witness inputs'):
                select(root, root / 'members', root, root, root / 'shim.a')

    def test_rejects_missing_or_changed_campaign_std(self) -> None:
        linker = Path(__file__).resolve().with_name('cargo-link.sh')
        with tempfile.TemporaryDirectory() as directory:
            archive = Path(directory) / 'libstd-d20800c0e0538567.rlib'
            archive.write_bytes(b'changed')
            for arguments, expected in [([], b'expected one pinned campaign std archive'),
                                        ([str(archive)], b'FAILED')]:
                result = subprocess.run([str(linker), *arguments], capture_output=True, timeout=5,
                                        env={'BLINK_GN_OUTPUT': directory, 'BLINK_STAGE': directory})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(expected, result.stderr)
                self.assertFalse((Path(directory) / 'host-std.rlib').exists())


class RuntimeDeadline(unittest.TestCase):
    def test_stalled_child_is_terminated(self):
        with self.assertRaises(subprocess.TimeoutExpired):
            reference.run([sys.executable, '-c', 'import time; time.sleep(60)'], Path.cwd(), timeout=0.1)


class AllocatorProviders(unittest.TestCase):
    def test_rejects_allocator_references_across_domains(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            trace = Path(directory) / 'trace'
            engine = Path(directory) / 'engine.a'
            host = {'malloc', 'calloc', 'realloc', 'free', 'posix_memalign'}
            names = host | {'_Znwm', '_ZdlPv'}
            baseline = 'trace-symbol: alloc.rlib(a.o) keeps libgcc_s.a(unwind-dw2.o) for _Unwind_Resume\n'
            baseline += ''.join(
                f'trace-symbol: /lib/libc.so: definition of {symbol}\n'
                f'trace-symbol: /host-std.rlib(std.o): reference to {symbol}\n' for symbol in host)
            baseline += ''.join(
                f'trace-symbol: {engine}(shim.o): definition of mn_pa_{symbol}\n'
                f'trace-symbol: {engine}(blink.o): reference to mn_pa_{symbol}\n' for symbol in names)
            wrapper = Path(directory) / 'private-libc.o'
            baseline += ''.join(
                f'trace-symbol: /lib/libc.so: definition of {symbol}\n'
                f'trace-symbol: {wrapper}: definition of mn_pa_{symbol}\n'
                f'trace-symbol: {engine}(blink.o): reference to mn_pa_{symbol}\n' for symbol in bindings.WRAPPED)
            baseline += ''.join(f'trace-symbol: {wrapper}: reference to {symbol}\n'
                                for symbol in bindings.WRAPPED | {'free', 'mn_pa_malloc'})
            trace.write_text(baseline)
            bindings.check_private_bindings(trace, engine, names)
            for leak in ('/host-std.rlib(std.o): reference to mn_pa_malloc',
                         f'{engine}(blink.o): reference to free',
                         f'{engine}(fontconfig.o): reference to strdup',
                         f'{wrapper}: reference to mn_pa_free'):
                trace.write_text(baseline + f'trace-symbol: {leak}\n')
                with self.assertRaisesRegex(ValueError, 'cross-domain allocator reference'):
                    bindings.check_private_bindings(trace, engine, names)

    def test_rejects_allocator_symbols_from_other_objects(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            shim = Path(directory) / reference.ALLOCATOR_SHIM_ARCHIVE
            provider = shim.with_name('blink-host.lto.' + shim.name)
            link_map = Path(directory) / 'blink-host.map'
            header = 'VMA LMA Size Align Out In Symbol\n'
            baseline = (f'100 100 18 16         {provider}(allocator_shim.o at 176).o:(.text)\n'
                        '100 100 08 1                 malloc\n'
                        '108 108 08 1                 free\n'
                        '110 110 08 1                 operator new(unsigned long)\n')
            interposer = '118 118 10 16         unplanned.o:(.text)\n'
            link_map.write_text(header + baseline + interposer +
                                '118 118 08 1                 operator new(unsigned long, void*)\n')
            reference.check_allocator_providers(link_map, shim)
            with self.assertRaisesRegex(ValueError, 'unexpected renderer allocator provider'):
                reference.check_allocator_providers(link_map, shim, 'partial.o')
            link_map.write_text(header + baseline.replace('blink-host.lto.', 'partial.o.lto.'))
            reference.check_allocator_providers(link_map, shim, 'partial.o')
            with self.assertRaisesRegex(ValueError, 'unexpected renderer allocator provider'):
                reference.check_allocator_providers(link_map, shim)
            for symbol in ('malloc', 'free', 'operator new[](unsigned long, std::align_val_t)'):
                with self.subTest(symbol=symbol):
                    link_map.write_text(header + baseline + interposer + f'118 118 08 1                 {symbol}\n')
                    with self.assertRaisesRegex(ValueError, 'unexpected renderer allocator provider') as failure:
                        reference.check_allocator_providers(link_map, shim)
                    self.assertIn(f'for {symbol}: unplanned.o', str(failure.exception))
            link_map.write_text(header + interposer + '118 118 08 1                 entry\n')
            with self.assertRaisesRegex(ValueError, 'missing renderer allocator symbols'):
                reference.check_allocator_providers(link_map, shim)


class NativeSupport(unittest.TestCase):
    def test_rejects_glib_family_and_transitive_support(self) -> None:
        libraries = {'libglib-2.0': '0', 'libgio-2.0': '0', 'libintl': '8', 'libpcre2-8': '0'}
        musl = 'libc.musl-x86_64.so.1'
        with tempfile.TemporaryDirectory() as directory:
            stage = Path(directory)
            report = stage / 'extracted.tsv'
            header = 'reference\textracted\tsymbol\n'
            for name, version in libraries.items():
                with self.subTest(library=name):
                    shared = f'{name}.so.{version}'
                    with self.assertRaisesRegex(ValueError, 'unexpected renderer DT_NEEDED'):
                        reference.check_native_support(stage, [musl, shared], set(), True, stage)
                    archive = f'{name}.a'
                    report.write_text(f'{header}bridge.o\t/usr/lib/{archive}(support.o)\tsupport\n')
                    with self.assertRaisesRegex(ValueError, 'unexpected renderer archive'):
                        reference.check_native_support(stage, [musl], set(), True, stage)
                    report.write_text(header)
                    dependencies = f'/lib/{musl}\n{shared} => /usr/lib/{shared} (0x1000)\n'.encode()
                    with patch.object(reference, 'run', return_value=dependencies):
                        with self.assertRaisesRegex(ValueError, 'unexpected renderer loader dependency'):
                            reference.check_native_support(stage, [musl], set(), True, stage)

    def test_rejects_shared_libffi(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            stage = Path(directory)
            with self.assertRaisesRegex(ValueError, r'unexpected renderer DT_NEEDED:.*libffi\.so\.8'):
                reference.check_native_support(stage, ['libc.musl-x86_64.so.1', 'libffi.so.8'], set(), True, stage)

    def test_rejects_extracted_libffi(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            stage = Path(directory)
            (stage / 'extracted.tsv').write_text(
                'reference\textracted\tsymbol\nbridge.o\t/usr/lib/libffi.a(prep_cif.o)\tffi_prep_cif\n'
            )
            with self.assertRaisesRegex(ValueError, r'unexpected renderer archive:.*libffi\.a'):
                reference.check_native_support(stage, ['libc.musl-x86_64.so.1'], {'libffi.a'}, True, stage)


if __name__ == '__main__':
    unittest.main()

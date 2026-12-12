import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import reference


class CargoLink(unittest.TestCase):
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

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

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


if __name__ == '__main__':
    unittest.main()

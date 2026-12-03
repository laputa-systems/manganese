"""Exercise renderer capture interruption without launching Chromium."""

import hashlib
import io
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import live


class CaptureLifecycleTest(unittest.TestCase):
    def test_sigterm_reaps_owned_browser_group(self):
        with tempfile.TemporaryDirectory() as directory:
            ready = Path(directory) / 'ready'
            child = "import os, pathlib, sys, time; pathlib.Path(sys.argv[1]).write_text(str(os.getpid())); time.sleep(60)"
            driver = '''import os, sys
from live import browser_process
from witness_signals import run_interruptible

def run():
    with browser_process([sys.executable, '-c', sys.argv[1], sys.argv[2]], os.environ.copy(), sys.stderr):
        os.read(0, 1)
run_interruptible(run)
'''
            process = subprocess.Popen([sys.executable, '-c', driver, child, str(ready)], stdin=subprocess.PIPE,
                                       stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, cwd=Path(__file__).resolve().parent)
            try:
                deadline = time.monotonic() + 10
                while not ready.exists():
                    if process.poll() is not None or time.monotonic() >= deadline:
                        self.fail('controlled browser did not start')
                    time.sleep(.01)
                child_pid = int(ready.read_text())
                process.send_signal(signal.SIGTERM)
                _, stderr = process.communicate(timeout=10)
                self.assertEqual(process.returncode, -signal.SIGTERM, stderr.decode())
                with self.assertRaises(ProcessLookupError):
                    os.kill(child_pid, 0)
            finally:
                if process.poll() is None:
                    process.kill()
                process.communicate(timeout=10)

    def test_preservation_error_does_not_mask_capture_error(self):
        output = io.StringIO()
        with patch.object(live, 'capture', side_effect=ValueError('capture failed')), \
             patch.object(live, 'preserve_binary', side_effect=OSError('insufficient disk')), \
             patch.object(sys, 'stderr', output):
            with self.assertRaisesRegex(ValueError, 'capture failed'):
                live.capture_and_preserve()
        self.assertIn('insufficient disk', output.getvalue())
        self.assertIn('ValueError: capture failed', output.getvalue())

    def test_insufficient_headroom_fails_without_partial_binary(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'source'
            source.write_bytes(b'linked binary')
            (root / 'chrome').write_bytes(b'previous binary')
            (root / 'chrome.sha256').write_text('previous digest\n')
            with patch.object(live.os, 'statvfs', return_value=SimpleNamespace(f_bavail=0, f_frsize=4096)):
                with self.assertRaisesRegex(OSError, 'insufficient disk headroom'):
                    live.preserve_binary(source, root)
            self.assertEqual((root / 'chrome').read_bytes(), b'previous binary')
            self.assertEqual((root / 'chrome.sha256').read_text(), 'previous digest\n')
            with patch.object(live.os, 'statvfs', return_value=SimpleNamespace(f_bavail=2**30, f_frsize=4096)), \
                 patch.object(live.shutil, 'copyfile', side_effect=OSError('copy failed')):
                with self.assertRaisesRegex(OSError, 'copy failed'):
                    live.preserve_binary(source, root)
            self.assertEqual((root / 'chrome').read_bytes(), b'previous binary')
            self.assertEqual((root / 'chrome.sha256').read_text(), 'previous digest\n')

    def test_preserved_binary_keeps_executable_mode(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'source'
            source.write_bytes(b'linked binary')
            source.chmod(0o751)
            with patch.object(live.os, 'statvfs', return_value=SimpleNamespace(f_bavail=2**30, f_frsize=4096)):
                live.preserve_binary(source, root)
            self.assertEqual((root / 'chrome').stat().st_mode & 0o777, 0o751)
            self.assertEqual((root / 'chrome').read_bytes(), b'linked binary')
            self.assertEqual((root / 'chrome.sha256').read_text(), hashlib.sha256(b'linked binary').hexdigest() + '\n')


if __name__ == '__main__':
    unittest.main()

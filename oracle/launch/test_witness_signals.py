"""Exercise graceful and forced interruption of synchronous witnesses."""

import os
from pathlib import Path
import selectors
import signal
import subprocess
import sys
import time
import unittest


CHILD = r'''
import signal
import sys
from witness_signals import run_interruptible

def run():
    try:
        print('ready', flush=True)
        signal.pause()
    finally:
        print('cleanup', flush=True)
        sys.stdin.readline()
        print('cleaned', flush=True)

run_interruptible(run, force_on_second=FORCE)
'''


class WitnessSignalsTest(unittest.TestCase):
    def read_line(self, child: subprocess.Popen[str]) -> str:
        deadline = time.monotonic() + 5
        data = bytearray()
        with selectors.DefaultSelector() as selector:
            selector.register(child.stdout, selectors.EVENT_READ)
            while not data.endswith(b'\n'):
                self.assertTrue(selector.select(timeout=max(0, deadline - time.monotonic())), 'child did not reach the next synchronization point')
                part = os.read(child.stdout.fileno(), 1)
                self.assertTrue(part, 'child closed its output before the synchronization point')
                data.extend(part)
        return data.decode()

    def start_child(self, force: bool) -> subprocess.Popen[str]:
        env = os.environ.copy()
        env['PYTHONPATH'] = str(Path(__file__).resolve().parent)
        child = subprocess.Popen([sys.executable, '-B', '-c', CHILD.replace('FORCE', str(force))],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 text=True, env=env)
        self.addCleanup(self.stop_child, child)
        self.assertEqual(self.read_line(child), 'ready\n')
        child.send_signal(signal.SIGINT)
        self.assertEqual(self.read_line(child), 'cleanup\n')
        return child

    def stop_child(self, child: subprocess.Popen[str]) -> None:
        if child.poll() is None:
            child.kill()
        child.communicate(timeout=5)

    def test_first_interrupt_finishes_cleanup_then_dies_by_signal(self) -> None:
        child = self.start_child(True)
        out, err = child.communicate('\n', timeout=5)
        self.assertEqual(child.returncode, -signal.SIGINT)
        self.assertEqual(out, 'cleaned\n')
        self.assertIn('Interrupted.', err)

    def test_second_interrupt_forces_exit_during_cleanup(self) -> None:
        child = self.start_child(True)
        child.send_signal(signal.SIGINT)
        self.assertEqual(child.wait(timeout=5), -signal.SIGINT)
        out, _ = child.communicate(timeout=5)
        self.assertEqual(out, '')

    def test_default_still_ignores_additional_interrupts(self) -> None:
        child = self.start_child(False)
        child.send_signal(signal.SIGINT)
        out, err = child.communicate('\n', timeout=5)
        self.assertEqual(child.returncode, -signal.SIGINT)
        self.assertEqual(out, 'cleaned\n')
        self.assertIn('Interrupted.', err)


if __name__ == '__main__':
    unittest.main()

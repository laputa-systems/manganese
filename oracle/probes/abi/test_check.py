import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import census

CHECKER = Path(__file__).with_name('check.py')
EXECUTABLE = '/fixture/chrome'


class Admission(unittest.TestCase):
    def test_candidate_trace_must_have_completed_and_stay_in_the_census(self) -> None:
        scratch = census.ROOT / '.work/tmp'
        scratch.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=scratch) as temporary:
            root = Path(temporary)
            run = root / 'network'
            run.mkdir()
            status = run / 'status'
            status.write_text('0\n')
            trace = run / 'trace.42'
            executed = f'execve("{EXECUTABLE}", ["{EXECUTABLE}", "--network-role"], 0x0) = 0\n'
            trace.write_text(executed + 'getpid() = 42\n')
            command = [sys.executable, '-B', CHECKER, root, '--executable', EXECUTABLE]

            def check(*options: str) -> subprocess.CompletedProcess[str]:
                return subprocess.run([*command, *options], capture_output=True, text=True, check=False, timeout=10)

            result = check('--role', 'network')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('0 outside the frozen census', result.stdout)

            result = check('--role', 'renderer')
            self.assertEqual(result.returncode, 1)
            self.assertIn('omitted roles renderer', result.stderr)

            trace.write_text(executed + 'timerfd_create(CLOCK_MONOTONIC, TFD_CLOEXEC) = 3\n')
            result = check()
            self.assertEqual(result.returncode, 1)
            self.assertIn('syscall\ttimerfd_create\tnetwork', result.stdout)

            status.write_text('1\n')
            result = check()
            self.assertEqual(result.returncode, 1)
            self.assertIn('tracer did not complete', result.stderr)

            empty = root / 'empty'
            empty.mkdir()
            result = subprocess.run([*command[:3], empty, *command[4:]], capture_output=True, text=True, check=False, timeout=10)
            self.assertEqual(result.returncode, 1)
            self.assertIn('no observed roles', result.stderr)


if __name__ == '__main__':
    unittest.main()

import subprocess
import sys
import unittest
from pathlib import Path

import reference


class RuntimeDeadline(unittest.TestCase):
    def test_stalled_child_is_terminated(self):
        with self.assertRaises(subprocess.TimeoutExpired):
            reference.run([sys.executable, '-c', 'import time; time.sleep(60)'], Path.cwd(), timeout=0.1)


if __name__ == '__main__':
    unittest.main()

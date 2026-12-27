"""Check the direct-host launcher's session lifetime with a controlled driver."""

from contextlib import redirect_stderr
from http.client import HTTPException
import io
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import driver


class Descendants(unittest.TestCase):
    def test_reap_waits_for_last_child(self) -> None:
        with patch.object(driver.os, 'waitpid', side_effect=[(0, 0), (11, 0), ChildProcessError()]) as wait:
            driver.reap()
        self.assertEqual(wait.call_count, 3)
        wait.assert_called_with(-1, driver.os.WNOHANG)

    def test_reap_is_bounded(self) -> None:
        with patch.object(driver.os, 'waitpid', return_value=(0, 0)), \
                patch.object(driver.time, 'monotonic', side_effect=[0, 4]), \
                self.assertRaisesRegex(TimeoutError, 'descendants'):
            driver.reap()


class DriverSession(unittest.TestCase):
    def setUp(self) -> None:
        self.driver = SimpleNamespace(stdout=io.BytesIO(b'Listening on 127.0.0.1:9222\n'))
        self.started = {'sessionId': 'trial', 'capabilities': {
            'webSocketUrl': 'ws://127.0.0.1:9222/session/trial',
            'userAgent': 'agent', 'browserVersion': 'test',
        }}
        self.enterContext(patch.object(driver.select, 'select', return_value=([self.driver.stdout], [], [])))
        self.request = self.enterContext(patch.object(driver, 'request'))

    def test_failed_cleanup_preserves_command_error(self) -> None:
        self.request.side_effect = [self.started, HTTPException('driver stopped')]
        log = io.StringIO()
        with redirect_stderr(log), self.assertRaisesRegex(ValueError, 'command failed'):
            with driver.session(self.driver):
                raise ValueError('command failed')
        self.request.assert_called_with(9222, 'DELETE', '/session/trial')
        self.assertIn('driver stopped', log.getvalue())

    def test_setup_failure_also_releases_a_created_session(self) -> None:
        self.request.side_effect = [{'sessionId': 'trial'}, None]
        with self.assertRaisesRegex(ValueError, 'missing driver capabilities'):
            with driver.session(self.driver):
                self.fail('invalid session started')
        self.request.assert_called_with(9222, 'DELETE', '/session/trial')

    def test_failed_cleanup_after_success_is_a_failure(self) -> None:
        self.request.side_effect = [self.started, OSError('driver stopped')]
        with self.assertRaisesRegex(OSError, 'driver stopped'):
            with driver.session(self.driver) as (_, agent, version):
                self.assertEqual((agent, version), ('agent', 'test'))
        self.assertEqual(self.request.call_count, 2)


if __name__ == '__main__':
    unittest.main()

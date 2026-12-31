"""Exercise the CDP cleanup boundary without depending on guest timing."""
import unittest
from unittest.mock import Mock, patch

import reactor_aggregate as aggregate
from cdp import CdpError


def refusal() -> CdpError:
    return CdpError('Target.createTarget', {'code': -32000, 'message': 'net::ERR_INSUFFICIENT_RESOURCES'})


class Admission(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Mock()
        self.remaining = {'targetInfos': [{'targetId': 'initial'}]}
        self.closed = {'success': True}
        workload = patch.object(aggregate, 'load', return_value=['closed'])
        workload.start()
        self.addCleanup(workload.stop)

    def test_exact_refusal_once_then_working_page(self) -> None:
        self.client.send.side_effect = [
            self.closed, self.remaining, refusal(), self.remaining, {'targetId': 'new'},
            {'sessionId': 'new-page'}, {'result': {'value': '42'}}, self.closed,
        ]
        aggregate.recover(self.client)
        self.assertEqual([call.args[0] for call in self.client.send.call_args_list], [
            'Target.closeTarget', 'Target.getTargets', 'Target.createTarget', 'Target.getTargets',
            'Target.createTarget', 'Target.attachToTarget', 'Runtime.evaluate', 'Target.closeTarget',
        ])

    def test_refusal_must_be_specific_to_target_creation(self) -> None:
        for error in (
            CdpError('Page.navigate', refusal().error),
            CdpError('Target.createTarget', dict(refusal().error, code=-32602)),
            CdpError('Target.createTarget', dict(refusal().error, message='unrelated failure')),
        ):
            with self.subTest(error=error):
                self.client.send.side_effect = [self.closed, self.remaining, error]
                with self.assertRaises(CdpError) as raised:
                    aggregate.recover(self.client)
                self.assertIs(raised.exception, error)

    def test_refusal_after_registry_change_is_terminal(self) -> None:
        self.client.send.side_effect = [self.closed, self.remaining, refusal(), {'targetInfos': []}]
        with self.assertRaises(CdpError):
            aggregate.recover(self.client)

    def test_expired_cleanup_window_is_terminal(self) -> None:
        self.client.send.side_effect = [self.closed, self.remaining, refusal()]
        with patch.object(aggregate.time, 'monotonic', side_effect=[0., 2.]), self.assertRaises(CdpError):
            aggregate.recover(self.client)


if __name__ == '__main__':
    unittest.main()

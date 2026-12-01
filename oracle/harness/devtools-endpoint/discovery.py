"""Exercise discovery through the appliance contract's CDP client."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp


def discover(endpoint: str) -> None:
    client = Cdp.connect(endpoint)
    try:
        client.send('Target.setDiscoverTargets', {'discover': True})
        initial = list(client.events)
        if not initial or any(event.get('method') != 'Target.targetCreated' for event in initial):
            raise ValueError(f'unexpected initial inventory: {initial}')
        target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
        created = [event for event in client.events if event.get('method') == 'Target.targetCreated'
                   and event['params']['targetInfo']['targetId'] == target]
        if len(created) != 1:
            raise ValueError(f'missing created target: {client.events}')
        session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
        client.wait_event('Target.attachedToTarget')
        client.send('Target.detachFromTarget', {'sessionId': session})
        client.send('Target.closeTarget', {'targetId': target})
        destroyed = client.wait_event('Target.targetDestroyed', timeout=5)
        if destroyed['targetId'] != target:
            raise ValueError(f'unexpected destroyed target: {destroyed}')
    finally:
        client.close()


if __name__ == '__main__':
    discover(sys.argv[1])

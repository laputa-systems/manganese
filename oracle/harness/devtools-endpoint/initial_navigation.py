"""Create a page with its initial URL through the appliance CDP client."""

import json
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp


def create(endpoint: str, url: str, attach: bool) -> None:
    client = Cdp.connect(endpoint)
    try:
        session = None
        if attach:
            session = client.page(url)
            attached = next(event for event in client.events if event.get('method') == 'Target.attachedToTarget'
                            and event['params']['sessionId'] == session)
            target = attached['params']['targetInfo']['targetId']
        else:
            target = client.send('Target.createTarget', {'url': url})['targetId']
        print(target, flush=True)
        action = input()
        while action.startswith('navigate-to '):
            if session is None:
                raise ValueError('navigation needs an attached session')
            reply = client.send('Page.navigate', {'url': action.removeprefix('navigate-to ')}, session=session)
            if reply.get('errorText'):
                raise ValueError(f'navigation failed: {reply}')
            print('navigated', flush=True)
            action = input()
        if action == 'inspect':
            info = client.send('Target.getTargetInfo', {'targetId': target})['targetInfo']
            if info['targetId'] != target or info['url'] != url:
                raise ValueError(f'target is not reachable at its requested URL: {info}')
        if action == 'inspect-session':
            if session is None:
                raise ValueError('session inspection needs an attached session')
            info = client.send('Target.getTargetInfo', session=session)['targetInfo']
            if info['targetId'] != target or info['url'] != url or info['type'] != 'page':
                raise ValueError(f'session does not refer to its page: {info}')
        if action == 'navigate':
            if session is None:
                raise ValueError('navigation needs an attached session')
            client.send('Page.navigate', {'url': url + '?replacement'}, session=session)
        if action == 'supersede':
            if session is None:
                raise ValueError('navigation needs an attached session')
            first = client.next_id + 1
            for call_id in (first, first + 1):
                message = {'id': call_id, 'method': 'Page.navigate', 'params': {'url': url + f'?{call_id}'}, 'sessionId': session}
                client.socket.send_text(json.dumps(message))
            while True:
                reply = client._receive(time.monotonic() + 5)
                if reply.get('id') == first:
                    if reply.get('result', {}).get('errorText') != 'net::ERR_ABORTED':
                        raise ValueError(f'queued navigation was not aborted: {reply}')
                    break
        if action == 'close':
            result = client.send('Target.closeTarget', {'targetId': target})
            if result != {'success': True}:
                raise ValueError(f'target did not close: {result}')
    finally:
        client.close()


if __name__ == '__main__':
    create(sys.argv[1], sys.argv[2], sys.argv[3] == 'attach')

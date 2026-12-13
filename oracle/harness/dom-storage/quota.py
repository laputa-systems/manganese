"""Compare CDP storage quota admission with the pinned browser."""

import json
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import witness
from witness_signals import run_interruptible


def exercise(client: witness.Cdp, origins: list[str], _local_only: bool = False, candidate: bool = False) -> None:
    expected = [json.loads(line) for line in Path(__file__).with_name('quota-hydrogen.jsonl').read_text().splitlines()]

    def open_page(origin: str) -> str:
        page = client.page()
        client.send('Network.enable' if candidate else 'Page.enable', session=page)
        client.send('Page.navigate', {'url': origin + '/'}, session=page)
        client.wait_event('Network.loadingFinished' if candidate else 'Page.loadEventFired', session=page)
        return page

    page = open_page(origins[0])
    same_origin_page = open_page(origins[0])
    other_origin_page = open_page(origins[1])
    client.send('DOMStorage.enable', session=page)
    for local in (True, False):
        sid = {'securityOrigin': origins[0], 'isLocalStorage': local}
        peer_sid = {'securityOrigin': origins[1] if local else origins[0], 'isLocalStorage': local}
        peer = other_origin_page if local else same_origin_page

        def call(method: str, **params: object) -> dict:
            return client.send('DOMStorage.' + method, {'storageId': sid, **params}, session=page)

        def peer_entries() -> list[list[str]]:
            return client.send('DOMStorage.getDOMStorageItems', {'storageId': peer_sid}, session=peer)['entries']

        def barrier() -> None:
            if candidate:
                client.send('Target.getTargetInfo', session=page)
            else:
                client.evaluate(page, '0')
        assert peer_entries() == []
        result = client.send('DOMStorage.setDOMStorageItem', {'storageId': peer_sid, 'key': 'z', 'value': 'retained'}, session=peer)
        assert result == {}
        result = call('setDOMStorageItem', key='😀', value='x' * (5242880 - 2))
        assert result == {}
        client.wait_event('DOMStorage.domStorageItemAdded', session=page, timeout=10)
        barrier()
        assert not [e for e in client.events if str(e.get('method', '')).startswith('DOMStorage.')]
        client.events.clear()
        result = call('setDOMStorageItem', key='z', value='')
        assert result == {}
        result = call('setDOMStorageItem', key='😀', value='x' * (5242880 - 1))
        assert result == {}
        barrier()
        assert not [e for e in client.events if str(e.get('method', '')).startswith('DOMStorage.')]
        entries = call('getDOMStorageItems')['entries']
        assert entries == [['😀', 'x' * (5242880 - 2)]]
        assert peer_entries() == [['z', 'retained']]
        result = client.send('DOMStorage.setDOMStorageItem', {'storageId': peer_sid, 'key': 'z', 'value': 'independent'}, session=peer)
        assert result == {}
        result = call('setDOMStorageItem', key='😀', value='short')
        assert result == {}
        result = call('setDOMStorageItem', key='z', value='ok')
        assert result == {}
        result = call('removeDOMStorageItem', key='z')
        assert result == {}
        result = call('clear')
        assert result == {}
        events = ['DOMStorage.domStorageItemUpdated', 'DOMStorage.domStorageItemAdded', 'DOMStorage.domStorageItemRemoved', 'DOMStorage.domStorageItemsCleared']
        for event in events:
            client.wait_event(event, session=page, timeout=10)
        barrier()
        assert not [e for e in client.events if str(e.get('method', '')).startswith('DOMStorage.')]
        entries = call('getDOMStorageItems')['entries']
        assert entries == []
        assert peer_entries() == [['z', 'independent']]
        client.events.clear()
        observation = {'area': 'local' if local else 'session', 'boundary': 'accepted', 'over': 'unchanged', 'events': events}
        assert observation == expected[0 if local else 1]
        print(json.dumps(observation), flush=True)


def main() -> None:
    scratch = os.environ.get('MANGANESE_QUOTA_SCRATCH')
    root = Path(scratch) if scratch else witness.ROOT
    witness.main(exercise, root)


if __name__ == '__main__':
    run_interruptible(main, force_on_second=True)

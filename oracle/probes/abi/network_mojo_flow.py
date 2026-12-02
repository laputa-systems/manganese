"""Match typed network Mojo dispatches to their sending processes."""

from collections import defaultdict
import hashlib
from typing import TypeVar

T = TypeVar('T')


def unique(entries: list[T], description: str) -> T:
    if len(entries) != 1:
        raise ValueError(f'expected one {description}, found {len(entries)}')
    return entries[0]


def method_names(events: list[dict], interface: str, method: str, sender: int, receiver: int,
                 dispatch: dict | None = None, *,
                 payload_size: int | None = None, wire_identity: tuple[int, int] | None = None) -> set[tuple[int, int]]:
    stable = int.from_bytes(hashlib.sha256(f'network::mojom::{interface}::{method}'.encode()).digest()[:4], 'big')
    flows = defaultdict(list)
    local = defaultdict(list)
    dispatches = []
    for event in events:
        name, phase = event['name'], event['ph']
        key = (event['pid'], event['tid'], event['ts'])
        if 'id' in event:
            flows[name, phase, event['id']].append(key)
        local[key, name, phase].append(event)
        info = event.get('args', {}).get('chrome_mojo_event_info', {})
        if (event['pid'] == receiver and name == 'Receive mojo message' and info.get('ipc_hash') == stable
                and info.get('mojo_interface_tag') == f'network.mojom.{interface}'
                and (payload_size is None or info.get('data_num_bytes') == payload_size)):
            dispatches.append((key, event is dispatch))
    results = set()
    selected = set()
    for key, matches in dispatches:
        for name in ('Connector::DispatchMessage', 'Send mojo message', 'mojo::Message::Message'):
            end = unique(local[key, name, 'f'], f'{name} flow end')
            key = unique(flows[name, 's', end['id']], f'{name} flow start')
        args = unique(local[key, 'mojo::Message::Message', 'X'], 'Mojo construction')['args']
        identity = (args['name'], args['trace_nonce'])
        if wire_identity is not None and identity != wire_identity:
            continue
        if key[0] != sender:
            raise ValueError(f'{method} originated in an unexpected process')
        if identity in results:
            raise ValueError(f'duplicate {method} dispatch identity')
        results.add(identity)
        if matches:
            selected.add(identity)
    if not results:
        raise ValueError(f'missing distinct {method} dispatches')
    if dispatch is not None and not selected:
        raise ValueError(f'missing selected {method} dispatch')
    return results if dispatch is None else selected

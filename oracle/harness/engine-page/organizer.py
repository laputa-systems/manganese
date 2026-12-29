"""Exercise the installed Organizer against three local, read-only fixture chats."""

import base64
import json
from pathlib import Path
import time
from urllib.parse import parse_qs, urlsplit

from journey import capture, click, peer_click, presented_png, screenshot_png


# extension-chatgpt/test/browser/extension-runtime.spec.ts at extensions 7e3cbdc
ORIGIN = 'https://chatgpt.com'
CHATS = {'c1': 'Sourdough starter', 'c3': 'Tax questions', 'c6': 'Redacted output'}
REDACTED = 'The output of this plugin was redacted.'


def summary(key: str) -> dict[str, object]:
    stamp = f'2024-01-0{key[1]}T00:00:00.000Z'
    project = 'g-p-work' if key == 'c3' else None
    return {
        'id': key, 'title': CHATS[key], 'create_time': stamp, 'update_time': stamp,
        'gizmo_id': project, 'conversation_template_id': project,
        'is_archived': False, 'pinned_time': None, 'is_starred': None,
    }


def conversation(key: str) -> dict[str, object]:
    data = summary(key)
    messages = [
        ('u1', 'user', [f'About {CHATS[key]}']),
        ('a1', 'assistant', [f'Notes on {CHATS[key]}.']),
    ]
    if key == 'c6':
        messages.extend([('a2', 'assistant', [REDACTED, 'Real note after redaction.']), ('a3', 'assistant', [REDACTED])])
    mapping = {'root': {'id': 'root', 'parent': None, 'children': ['u1'], 'message': None}}
    parent = 'root'
    for index, (node, role, parts) in enumerate(messages, 1):
        mapping[node] = {
            'id': node, 'parent': parent, 'children': [messages[index][0]] if index < len(messages) else [],
            'message': {
                'author': {'role': role}, 'create_time': data['create_time'],
                'content': {'content_type': 'text', 'parts': parts}, 'metadata': {},
            },
        }
        parent = node
    return dict(data, current_node=parent, mapping=mapping)


def reply(address: str) -> dict[str, object]:
    url = urlsplit(address)
    if (url.scheme, url.netloc, url.fragment) != ('https', 'chatgpt.com', ''):
        raise ValueError('expected the fixture origin')
    if url.path == '/api/auth/session':
        return {'user': {'id': 'u-e2e', 'name': 'Fixture'}, 'accessToken': 'fixture-only', 'expires': '2099-01-01T00:00:00Z'}
    if url.path == '/backend-api/gizmos/snorlax/sidebar':
        project = {'id': 'g-p-work', 'gizmo_type': 'snorlax', 'display': {'name': 'Work'}}
        return {'items': [{'gizmo': {'gizmo': project}, 'conversations': {'items': []}}], 'cursor': None}
    if url.path == '/backend-api/conversations':
        fields = parse_qs(url.query, strict_parsing=True)
        offset = int(fields['offset'][0])
        limit = int(fields['limit'][0])
        rows = [] if fields.get('is_archived') == ['true'] else [summary(key) for key in CHATS]
        if offset not in (0, len(rows)) or limit != 100:
            raise ValueError(f'unexpected pagination {offset} / {limit}')
        return {
            'items': rows[offset:offset + limit], 'total': len(rows), 'limit': limit,
            'offset': offset, 'has_missing_conversations': False,
        }
    if url.path.startswith('/backend-api/conversation/'):
        return conversation(url.path.removeprefix('/backend-api/conversation/'))
    raise ValueError(f'unexpected Organizer request for {url.path}')


def exercise(client: capture.Cdp, worker: str, page: str, desktop: tuple[Path, Path] | None) -> None:
    def expect(expression: str, expected: object) -> None:
        deadline = time.monotonic() + 20
        while (value := client.evaluate(page, expression)) != expected:
            if time.monotonic() >= deadline:
                raise ValueError(f'expected {expected!r}, got {value!r}')
            event = next((item for item in client.events if item.get('method') == 'Fetch.requestPaused'
                          and item.get('sessionId') == worker), None)
            if event is None:
                time.sleep(.04)
                continue
            client.events.remove(event)
            params = event['params']
            request = params['request']
            if request['method'] != 'GET':
                raise ValueError('the fixture only supports reading chats')
            body = json.dumps(reply(request['url'])).encode()
            client.send('Fetch.fulfillRequest', {
                'requestId': params['requestId'], 'responseCode': 200,
                'responseHeaders': [{'name': 'Content-Type', 'value': 'application/json'}],
                'body': base64.b64encode(body).decode(),
            }, session=worker)

    if desktop is None:
        client.send('Emulation.setDeviceMetricsOverride', {
            'width': 800, 'height': 600, 'deviceScaleFactor': 1, 'mobile': False,
        }, session=page)
    expect("[document.querySelector('.status')?.textContent,document.querySelectorAll('.row').length]", ['Ready', 3])
    links = client.evaluate(page, """Array.from(document.querySelectorAll('.row'), row => [
        row.querySelector('a.open')?.getAttribute('href'), row.querySelector('a.open use')?.getAttribute('href'),
        row.querySelector('.badge.project')?.textContent ?? null
    ])""")
    expected = [[f'{ORIGIN}/c/{key}', '#chatgpt-logo', 'Work' if key == 'c3' else None] for key in CHATS]
    if sorted(links) != expected:
        raise ValueError(f'unexpected Organizer links and project badges: {links!r}')
    x, y = client.evaluate(page, """(() => {
        const row = Array.from(document.querySelectorAll('.row')).find(r => r.textContent.includes('Redacted output'));
        const box = row.getBoundingClientRect();
        return [box.x + box.width / 2, box.y + box.height / 2];
    })()""")
    if desktop is None:
        click(client, page, x, y)
    else:
        presented_png(desktop[1], screenshot_png(client, page))
        peer_click(desktop[0], round(x), round(y))
    expect("""[
        Array.from(document.querySelectorAll('#preview .msg.assistant .body'), el => el.textContent),
        document.querySelectorAll('#preview .msg .who').length,
        document.querySelectorAll('#preview .msg.user .body').length,
        document.getElementById('preview').textContent.includes('was redacted')
    ]""", [['Notes on Redacted output.', 'Real note after redaction.'], 0, 1, False])
    frame = screenshot_png(client, page)
    if desktop is not None:
        presented_png(desktop[1], frame)
    for index in range(1, 128):
        if screenshot_png(client, page) != frame:
            raise ValueError(f'Organizer preview changed during capture {index + 1}')
    print('Organizer displayed three chat links, the project and the filtered preview in 128 identical captures', flush=True)

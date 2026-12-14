"""Compare the document/download decision and suggested filename for declared media types."""

from cdp import Cdp, CdpError

MULTIPLE_DISPOSITIONS = 'attachment; filename="a,b.txt", inline; filename=second.txt'

CASES = [
    ('application/octet-stream', None, 'report%20name', 'report name'),
    ('application/octet-stream', 'inline; filename=mine.bin', 'report', 'mine.bin'),
    ('application/pdf', None, 'report', 'report.pdf'),
    ('application/pdf', None, 'report.txt?v=2', 'report.pdf'),
    ('application/pdf', 'inline; filename=mine', 'report', 'mine'),
    ('application/zip', None, 'report', 'report.zip'),
    ('text/csv', None, 'report', 'report.csv'),
    ('application/x-unrecognized', None, 'report', 'report'),
    ('message/rfc822', None, 'report', 'report.eml'),
    ('multipart/related', None, 'report', 'report.mht'),
    ('application/wasm', None, 'report', 'report.wasm'),
    ('text/plain', 'unrecognized; filename=other.bin', 'report', 'other.bin'),
    ('application/json', None, 'report', None),
    ('application/problem+json', None, 'report', None),
    ('application/javascript', None, 'report', None),
    ('text/html', None, 'report', None),
    ('image/png', None, 'report', None),
    ('image/jxl', None, 'report', None),
    ('application/xml', None, 'report', None),
    ('text/x-unknown', None, 'report', None),
    ('application/ogg', None, 'report', None),
    ('application/octet-stream', 'attachment; filename="one;two\\.txt"', 'report', 'one;two.txt'),
    ('application/octet-stream', "attachment; filename=old.txt; filename*=ISO-8859-1'en'caf%E9.txt", 'report', 'café.txt'),
    ('application/octet-stream', "attachment; filename=old.txt; filename*=UTF-8''broken%ZZ.txt", 'report', 'broken%ZZ.txt'),
    ('application/octet-stream', 'attachment; filename=caf%E9.txt', 'report', 'report'),
    ('application/octet-stream', 'attachment; filename=caf%C3%A9.txt', 'report', 'café.txt'),
    ('application/octet-stream', 'attachment; filename="../../escape.txt"', 'report', '_.._escape.txt'),
    ('application/octet-stream', 'attachment; filename=first.txt; filename=second.txt', 'report', 'first.txt'),
    ('application/octet-stream', 'attachment', 'report', 'report'),
    ('application/pdf', None, 'report.PDF?v=2', 'report.pdf'),
    ('application/pdf', 'filename=missing-type.pdf', 'report', 'missing-type.pdf'),
    ('text/plain', 'attachment; filename="a,b.txt"', 'report', 'a,b.txt'),
    ('text/plain', MULTIPLE_DISPOSITIONS, 'report', None),
    ('application/octet-stream', 'attachment; filename=""; filename=second.txt', 'report', 'second.txt'),
    ('application/octet-stream', 'attachment; filename=ordinary.txt; filename*="UTF-8\'\'extended.txt"', 'report', 'ordinary.txt'),
]

SNIFF_CASES = [
    (None, None, b'plain text\n', False, None),
    (None, None, b'plain text\x00', False, 'report'),
    ('text/plain', None, b'plain text\x00', False, 'report'),
    ('text/plain', None, b'plain text\x00', True, None),
    (None, 'attachment', b'plain text\n', False, 'report.txt'),
    (None, 'attachment', b'%PDF-1.7\n', False, 'report.pdf'),
    ('application/octet-stream', 'attachment', b'%PDF-1.7\n', False, 'report'),
    (None, None, b'%PDF-1.7\n', False, 'report.pdf'),
    (None, None, b'%PDF-1.7\n', True, None),
    (None, None, b'PK\x03\x04\x00\x00', False, 'report.zip'),
    (None, None, b'\x1f\x8b\x08\x00', False, 'report.gz'),
    (None, None, b'%!PS-Adobe-3.0\n', False, 'report.ps'),
    (None, 'attachment', b'\x89PNG\r\n\x1a\n', False, 'report.png'),
    (None, 'attachment', b'GIF89a', False, 'report.gif'),
    (None, 'attachment', b'\xff\xd8\xff', False, 'report.jpeg'),
    ('text/plain', 'attachment', b'<html>plain</html>', False, 'report.txt'),
    (None, 'attachment', b'   <html>document</html>', False, 'report.html'),
]


def close_target(client: Cdp, target: str) -> None:
    try:
        client.send('Target.closeTarget', {'targetId': target})
    except CdpError as error:
        if error.error != {'code': -32602, 'message': 'No target with given id found'}:
            raise


def finish_unannounced(client: Cdp, page: str) -> None:
    """The frozen browser creates a download after it answers the navigation, and announces it to the
    browser session if events are enabled by then. Its page session reports when that is over."""
    try:
        while client.wait_event('Page.downloadProgress', session=page, timeout=2)['state'] == 'inProgress':
            pass
    except TimeoutError:
        # The candidate has no page download events.
        return


def compare_types(client: Cdp, base: str) -> None:
    client.send('Browser.setDownloadBehavior', {'behavior': 'deny', 'eventsEnabled': False})
    page = client.page()
    target = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
    try:
        client.send('Page.enable', session=page)
        disabled = client.send('Page.navigate', {'url': base + '/media/0/events-disabled'}, session=page)
        if not disabled.get('isDownload'):
            raise ValueError(f'disabling events changed download delivery: {disabled}')
        finish_unannounced(client, page)
    finally:
        close_target(client, target)

    client.send('Browser.setDownloadBehavior', {'behavior': 'deny', 'eventsEnabled': True})
    cases = [(mime, disposition, f'/media/{index}/{tail}', expected)
             for index, (mime, disposition, tail, expected) in enumerate(CASES)]
    cases.extend((mime, disposition, f'/sniff/{index}/report', expected)
                 for index, (mime, disposition, _, _, expected) in enumerate(SNIFF_CASES))
    differences = []
    for mime, disposition, path, expected in cases:
        page = client.page()
        target = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
        try:
            result = client.send('Page.navigate', {'url': base + path}, session=page)
            observed = None
            if result.get('isDownload'):
                begin = client.wait_event('Browser.downloadWillBegin', timeout=10)
                if result.get('errorText') != 'net::ERR_ABORTED' or begin['url'] != base + path or begin['frameId'] != result['frameId']:
                    raise ValueError(f'{path}: download did not abort its own navigation: {result}, {begin}')
                observed = begin['suggestedFilename']
                while True:
                    progress = client.wait_event('Browser.downloadProgress', timeout=10)
                    if progress['guid'] != begin['guid']:
                        raise ValueError(f'{mime}: progress belongs to a different download')
                    if progress['state'] != 'inProgress':
                        if progress['state'] != 'canceled':
                            raise ValueError(f'{mime}: deny did not cancel {progress}')
                        break
            if observed != expected:
                differences.append(f'{path} ({mime}): expected {expected!r}, got {observed!r}')
            if disposition == MULTIPLE_DISPOSITIONS and result.get('errorText') != 'net::ERR_RESPONSE_HEADERS_MULTIPLE_CONTENT_DISPOSITION':
                differences.append(f'{path}: multiple dispositions did not fail with their network error: {result}')
        finally:
            close_target(client, target)
    if differences:
        raise ValueError('\n'.join(differences))

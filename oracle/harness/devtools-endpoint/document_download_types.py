"""Compare the document/download decision and suggested filename for declared media types."""

from cdp import Cdp, CdpError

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
]


def close_target(client: Cdp, target: str) -> None:
    try:
        client.send('Target.closeTarget', {'targetId': target})
    except CdpError as error:
        if error.error != {'code': -32602, 'message': 'No target with given id found'}:
            raise


def compare_types(client: Cdp, base: str) -> None:
    client.send('Browser.setDownloadBehavior', {'behavior': 'deny', 'eventsEnabled': True})
    for index, (mime, _, tail, expected) in enumerate(CASES):
        page = client.page()
        target = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
        try:
            result = client.send('Page.navigate', {'url': f'{base}/media/{index}/{tail}'}, session=page)
            if result.get('isDownload') != (expected is not None):
                raise ValueError(f'{mime}: wrong document delivery {result}')
            if expected is not None:
                begin = client.wait_event('Browser.downloadWillBegin', timeout=10)
                if result.get('errorText') != 'net::ERR_ABORTED' or begin['suggestedFilename'] != expected:
                    raise ValueError(f'{mime}: expected {expected}, got {begin}')
                while True:
                    progress = client.wait_event('Browser.downloadProgress', timeout=10)
                    if progress['guid'] != begin['guid']:
                        raise ValueError(f'{mime}: progress belongs to a different download')
                    if progress['state'] != 'inProgress':
                        if progress['state'] != 'canceled':
                            raise ValueError(f'{mime}: deny did not cancel {progress}')
                        break
        finally:
            close_target(client, target)

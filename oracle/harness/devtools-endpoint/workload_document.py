"""Serve the appliance workload fixture and return the independently fetched document to the assembly test."""

import http.client
import json
import sys
import tempfile
import threading
from pathlib import Path

from document_navigation import navigate
from contract import fixture


class WorkloadOrigin(fixture.HTTP):
    def do_GET(self):
        if self.path == '/go':
            self.send_response(302)
            self.send_header('Location', 'http://forms.test/workload')
            self.send_header('Content-Length', '0')
            self.end_headers()
        else:
            super().do_GET()


def main() -> None:
    with (tempfile.TemporaryDirectory() as scratch,
          fixture.Server(('127.0.0.1', 0), WorkloadOrigin) as origin):
        fixture.LOG = Path(scratch) / 'connects.jsonl'
        fixture.READY = Path(scratch) / 'readiness'
        fixture.Socks.http_address = origin.server_address
        with fixture.Server(('127.0.0.1', 0), fixture.Socks) as relay:
            for server in (origin, relay):
                threading.Thread(target=server.serve_forever, daemon=True).start()
            print(f'127.0.0.1:{relay.server_address[1]}', flush=True)
            endpoint = input()
            navigate(endpoint, 'http://forms.test/workload', 200, 'http/1.0')
            frame = navigate(endpoint, 'http://frame.test/go#form', 200, 'http/1.0',
                             'http://forms.test/workload#form', redirect_status=302)
            connects = [json.loads(line) for line in fixture.LOG.read_text().splitlines()]
            if [(c['address_type'], c['host'], c['port']) for c in connects] != [
                (3, 'forms.test', 80), (3, 'frame.test', 80), (3, 'forms.test', 80),
            ]:
                raise ValueError(f'unexpected SOCKS destinations: {connects}')
            client = http.client.HTTPConnection(*origin.server_address, timeout=5)
            try:
                client.request('GET', '/workload', headers={'Host': 'forms.test'})
                reply = client.getresponse()
                body = reply.read()
                if reply.status != 200 or b'<form action="/submit"' not in body:
                    raise ValueError('the appliance fixture did not serve its workload document')
            finally:
                client.close()
            print(frame, flush=True)
            sys.stdout.buffer.write(body)


if __name__ == '__main__':
    main()

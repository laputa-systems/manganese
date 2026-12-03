import json
import pathlib
import sys

root = pathlib.Path.cwd()
sys.path.insert(0, str(root / 'oracle/harness/https'))
import fixture
import launch

original = launch.Session.sidecar
scratch = root / '.work/tmp/stream-reference/redirect'
def sidecar(self, command, mounts=None, **kwargs):
    if mounts and root / 'oracle/harness/https' in mounts:
        mounts = dict(mounts)
        dest = mounts.pop(root / 'oracle/harness/https')
        mounts[scratch] = dest
    return original(self, command, mounts, **kwargs)
launch.Session.sidecar = sidecar
for status in (301, 302):
    cases, policy, trust, moment = fixture.sample()
    block = b'\x00\x07:status\x03' + str(status).encode() + b'\x00\x08location\x06/after'
    cases[0].update(path='/witness', stream_chunks=['first streamed bytes\n', 'second streamed bytes'],
                    h2_response=[(1, 5, block.hex())])
    result = fixture.run(cases, policy, trust, label=f'https-stream-redirect-correct-{status}', pinned_time=moment,
                         http2_cases=('verified',), capture_network=True, bypass_cache=False)
    observed = json.loads(result['output'])
    print(json.dumps({'status': status, 'observed': observed['observed']['verified'],
        'requests': [(e['method'], e['params'].get('request', {}).get('method'), e['params'].get('errorText'))
                     for e in observed['network']['verified'] if e['method'] in ('Network.requestWillBeSent', 'Network.loadingFailed')],
        'run_dir': str(result['run_dir'])}), flush=True)
scratch = root / '.work/tmp/stream-reference/early'
cases, policy, trust, moment = fixture.sample()
cases[0].update(path='/witness', stream_chunks=['first'], h2_response=None)
result = fixture.run(cases, policy, trust, label='https-stream-early-correct', pinned_time=moment,
                     http2_cases=('verified',), capture_network=True, bypass_cache=False)
observed = json.loads(result['output'])
print(json.dumps({'early': observed['observed']['verified'], 'network': observed['network']['verified'],
                  'run_dir': str(result['run_dir'])}), flush=True)

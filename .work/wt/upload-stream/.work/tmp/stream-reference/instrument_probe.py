import json
import pathlib
import sys
root = pathlib.Path.cwd()
sys.path.insert(0, str(root / 'oracle/harness/https'))
import fixture
import launch
original = launch.Session.sidecar
scratch = root / '.work/tmp/stream-reference/instrument'
def sidecar(self, command, mounts=None, **kwargs):
    if mounts and root / 'oracle/harness/https' in mounts:
        mounts = dict(mounts)
        dest = mounts.pop(root / 'oracle/harness/https')
        mounts[scratch] = dest
    return original(self, command, mounts, **kwargs)
launch.Session.sidecar = sidecar
cases, policy, trust, moment = fixture.sample()
cases[0].update(path='/witness', stream_chunks=['first'], stream_pending=True, stream_early_close_secs=2, h2_response=None)
result = fixture.run(cases, policy, trust, label='https-stream-early-instrument', pinned_time=moment,
                     http2_cases=('verified',), capture_network=True, bypass_cache=False)
observed = json.loads(result['output'])
print(json.dumps({'early': observed['observed']['verified'],
                  'methods': [event['method'] for event in observed['network']['verified']],
                  'peer': observed['http2_server']['verified'], 'run_dir': str(result['run_dir'])}), flush=True)

import json
import pathlib
import sys
root = pathlib.Path.cwd()
sys.path.insert(0, str(root / 'oracle/harness/https'))
import fixture
cases, policy, trust, moment = fixture.sample()
cases[0].update(path='/witness', stream_chunks=['first'], stream_pending=True, stream_early_close_secs=2, stream_early_drain=True)
result = fixture.run(cases, policy, trust, label='https-stream-clean-eof', pinned_time=moment,
                     http2_cases=('verified',), capture_network=True, bypass_cache=False)
observed = json.loads(result['output'])
print(json.dumps({'browser': observed['observed']['verified'], 'peer': observed['http2_server']['verified'], 'run_dir': str(result['run_dir'])}))

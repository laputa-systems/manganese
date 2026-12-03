import sys
from pathlib import Path
root=Path.cwd()
sys.path.insert(0,str(root/'oracle/harness/https'))
import fixture
sidecar=fixture.launch.Session.sidecar
def observe(self,command,mounts=None,**kwargs):
    if '/https-fixture/sidecar.py' in command:
        command=list(command)
        command[command.index('/https-fixture/sidecar.py')]='/observation/observe.py'
        mounts={**mounts,root/'.work/tmp/page-navigation-events':'/observation'}
    return sidecar(self,command,mounts,**kwargs)
fixture.launch.Session.sidecar=observe
cases,policy,trust,moment=fixture.sample()
case=cases[0]
case['http1_routes']={'/':b'HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n'}
result=fixture.run(cases,policy,trust,label='document-page-events',pinned_time=moment,capture_network=True)
print(result['run_dir'])

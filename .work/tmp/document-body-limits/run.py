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
        mounts={**mounts,root/'.work/tmp/document-body-limits':'/observation'}
    return sidecar(self,command,mounts,**kwargs)
fixture.launch.Session.sidecar=observe
cases,policy,trust,moment=fixture.sample()
fixture.run(cases,policy,trust,label='cdp-body-limits',pinned_time=moment,capture_network=True)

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
        mounts={**mounts,root/'.work/tmp/document-body-retention':'/observation'}
    return sidecar(self,command,mounts,**kwargs)
fixture.launch.Session.sidecar=observe
cases,policy,trust,moment=fixture.sample()

import gzip
template=cases.pop()
cases_and_bodies=[
 ('utf8','text/html; charset=utf-8','café 🥥'.encode(),False),
 ('latin','text/html',b'<p>caf\xe9</p>',False),
 ('gzip','text/html; charset=utf-8',gzip.compress(b'<p>decoded</p>'),True),
 ('plain','text/plain; charset=windows-1252',b'caf\xe9 \x80',False),
 ('binary','image/png',b'\x89PNG\r\n\x1a\n',False),
 ('zero','text/plain',b'',False),
]
for name,mime,data,compressed in cases_and_bodies:
    host=name+'.body.test'
    intermediate=template['chain'][1]
    leaf=fixture.issue(host,template['key'],intermediate,names=[('dns',host)],nb=moment-fixture.DAY,na=moment+fixture.DAY)
    headers=f'HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {len(data)}\r\nConnection: close\r\n'.encode()
    if compressed: headers+=b'Content-Encoding: gzip\r\n'
    cases.append({**template,'host':host,'name':name,'chain':[leaf,intermediate],'http1_response':headers+b'\r\n'+data})
fixture.run(cases,policy,trust,label='cdp-response-bodies',pinned_time=moment,capture_network=True)

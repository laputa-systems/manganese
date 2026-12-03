import sys,json
from pathlib import Path
root=Path.cwd()
scratch=root/'.work/tmp/document-cache'
sys.path.insert(0,str(root/'oracle/harness/https'))
import fixture
source=(root/'oracle/harness/https/sidecar.py').read_text()
extra='''
first_observe=observe
def observe(client,page,url,events,**kwargs):
    rows=[]
    for step in ('cold','warm','bypass','after'):
        current=page if step=='cold' else client.page()
        if step!='cold':
            client.send('Network.enable',session=current)
        if step=='bypass':
            client.send('Network.setCacheDisabled',{'cacheDisabled':True},session=current)
        trace=[]
        result=first_observe(client,current,url,trace,**kwargs)
        if step=='cold': initial=result
        rows.append({'step':step,'result':result,'trace':trace,'requests':len(HANDSHAKES[CONFIG['cases'][0]['name']])})
        if current!=page:
            target=client.send('Target.getTargetInfo',session=current)['targetInfo']
            client.send('Target.closeTarget',{'targetId':target['targetId']})
    with open('/observation/cache.json','w') as f: json.dump(rows,f)
    return initial
'''
(scratch/'sidecar.py').write_text(source.replace('def wait_event_any(',extra+'\ndef wait_event_any('))
sidecar=fixture.launch.Session.sidecar
def mount(self,command,mounts=None,**kwargs):
    if '/https-fixture/sidecar.py' in command:
        command=[('/observation/sidecar.py' if c=='/https-fixture/sidecar.py' else c) for c in command]
        mounts={**mounts,scratch:'/observation'}
    return sidecar(self,command,mounts,**kwargs)
fixture.launch.Session.sidecar=mount
cases,policy,trust,moment=fixture.sample()
case=cases[-1]
case['http1_response']=b'HTTP/1.1 200 OK\r\nCache-Control: public, max-age=3600\r\nContent-Type: text/html\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello'
fixture.run([case],policy,trust,capture_response_body=True,bypass_cache=False,label='document-cache',pinned_time=moment,capture_network=True)

import json,runpy,sys
from pathlib import Path
sys.path.insert(0,'/launch')
from cdp import Cdp,CdpError
receive,send=Cdp._receive,Cdp.send
seen={}
def read(self,deadline):
    msg=receive(self,deadline)
    if msg.get('method')=='Network.loadingFinished': seen[msg.get('sessionId')]=msg['params']['requestId']
    return msg
def query(self,method,params=None,session=None,**kwargs):
    if method=='Network.getCertificate' and session in seen:
        def body(i):
            try: return send(self,'Network.getResponseBody',{'requestId':i},session)
            except CdpError as e: return str(e)
        i=seen[session]
        result={'initial':body(i)}
        for limit in ({},{'maxResourceBufferSize':3,'maxTotalBufferSize':12},{'maxResourceBufferSize':0,'maxTotalBufferSize':0}):
            send(self,'Network.enable',limit,session)
            url=params['origin']+'/next?'+str(len(result))
            ident=send(self,'Page.navigate',{'url':url},session)['loaderId']
            while self.wait_event('Network.loadingFinished',session,timeout=10)['requestId']!=ident: pass
            result[str(limit)]={'old':body(i),'current':body(ident)}
            i=ident
        print(json.dumps(result),file=open('/observation/limits.json','w'))
    return send(self,method,params,session,**kwargs)
Cdp.send,Cdp._receive=query,read
runpy.run_path('/https-fixture/sidecar.py',run_name='__main__')

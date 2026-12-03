import json
import runpy
import sys
from pathlib import Path
sys.path.insert(0,'/launch')
from cdp import Cdp, CdpError
read,send=Cdp._receive,Cdp.send
requests={}
def receive(self,deadline):
    msg=read(self,deadline)
    if msg.get('method')=='Network.loadingFinished':
        requests[msg.get('sessionId')]=msg['params']['requestId']
    return msg
def query(self, method, params=None, session=None, **kwargs):
    if method=='Network.getCertificate' and session in requests:
        def body(identifier, sid=session):
            try: return send(self,'Network.getResponseBody',{'requestId':identifier},session=sid)
            except CdpError as e: return str(e)
        request=requests[session]
        observed={'url':params['origin'],'request':request,'body':body(request),'missing':body('missing-document-id')}
        info=send(self,'Target.getTargetInfo',session=session)['targetInfo']['targetId']
        fresh=send(self,'Target.attachToTarget',{'targetId':info,'flatten':True})['sessionId']
        observed['new_session']=body(request,fresh)
        send(self,'Network.enable',session=fresh)
        observed['late_enable']=body(request,fresh)
        send(self,'Network.disable',session=session)
        observed['disabled']=body(request)
        with Path('/observation/bodies.jsonl').open('a') as f: print(json.dumps(observed),file=f)
    return send(self,method,params,session,**kwargs)
Cdp.send,Cdp._receive=query,receive
runpy.run_path('/https-fixture/sidecar.py',run_name='__main__')

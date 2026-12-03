import json
import runpy
import sys
from pathlib import Path
sys.path.insert(0, '/launch')
from cdp import Cdp
page, receive = Cdp.page, Cdp._receive
def open_page(self,*args,**kwargs):
    result=page(self,*args,**kwargs)
    self.send('Page.enable',session=result)
    return result
def read(self,deadline):
    message=receive(self,deadline)
    if message.get('method','').startswith(('Page.','Network.')):
        with Path('/observation/events.jsonl').open('a') as output:
            print(json.dumps(message),file=output)
    return message
Cdp.page, Cdp._receive=open_page,read
runpy.run_path('/https-fixture/sidecar.py',run_name='__main__')

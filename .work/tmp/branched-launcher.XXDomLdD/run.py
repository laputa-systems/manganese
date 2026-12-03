import os, sys, subprocess, socketserver, threading, pathlib, time, signal, json, hashlib
from restore import Page, ThreadingHTTPServer
from cdp import Cdp, CdpError
from contextlib import ExitStack
root=pathlib.Path.cwd()
scratch=pathlib.Path(__file__).parent
profile=scratch/'profile'
profile.mkdir()
binary=root/'.work/tmp/target/x86_64-unknown-linux-musl/debug/examples/document_service'
browser=os.environ['MANGANESE_FROZEN_BROWSER']
server=ThreadingHTTPServer(('127.0.0.1',0), Page)
base=f'http://127.0.0.1:{server.server_port}/'
os.environ['HISTORY_BASE']=base
requests=[]
class Relay(socketserver.StreamRequestHandler):
    def handle(self):
        f=self.rfile
        ver,n=f.read(2)
        assert ver==5 and 0 in f.read(n)
        self.wfile.write(bytes([5,0]))
        ver,cmd,_,kind=f.read(4)
        host=f.read(f.read(1)[0]).decode() if kind==3 else '.'.join(map(str,f.read(4)))
        port=int.from_bytes(f.read(2),'big')
        assert (ver,cmd,host,port)==(5,1,'127.0.0.1',server.server_port)
        self.wfile.write(bytes([5,0,0,1,127,0,0,1,0,0]))
        request=f.readline().decode().split()
        assert request[0]=='GET'
        requests.append(request[1])
        while f.readline().strip(): pass
        self.wfile.write(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok')
with ExitStack() as stack:
    relay=socketserver.ThreadingTCPServer(('127.0.0.1',1080),Relay)
    for peer in (server,relay):
        t=threading.Thread(target=peer.serve_forever)
        t.start()
        stack.callback(peer.server_close)
        stack.callback(t.join)
        stack.callback(peer.shutdown)
    def reference(mode):
        subprocess.run([sys.executable,'-B',str(root/'oracle/harness/session-storage/history.py'),browser,str(profile),mode,base],check=True)
    reference('capture')
    cmd=['bwrap','--die-with-parent']
    for path in ['/bin','/lib','/usr']: cmd.extend(['--ro-bind',path,path])
    cmd+=['--proc','/proc','--dev','/dev','--tmpfs','/tmp','--dir','/etc','--dir','/home/browser/Downloads','--bind',str(profile),'/profile','--ro-bind',str(binary),'/document_service','--ro-bind',str(root/'crates/asm-headless-fetch/data/root.der'),'/fixture.der','/document_service','/fixture.der','--restore-last-session']
    p=subprocess.Popen(cmd,start_new_session=True)
    try:
        client=Cdp.connect_when_ready(deadline_seconds=25)
        try:
            target=next(t for t in client.send('Target.getTargets')['targetInfos'] if t['url']==base+'first')
            sid=client.send('Target.attachToTarget',{'targetId':target['targetId'],'flatten':True})['sessionId']
            deadline=time.monotonic()+20
            while True:
                try: client.send('DOMStorage.getDOMStorageItems',{'storageId':{'securityOrigin':base.rstrip('/'),'isLocalStorage':False}},session=sid); break
                except CdpError:
                    if time.monotonic()>deadline: raise
                    time.sleep(.05)
            client.send('Network.enable',session=sid)
            client.send('Page.navigate',{'url':base+'third'},session=sid)
            client.wait_event('Network.loadingFinished',session=sid)
            client.send('Browser.close')
            assert p.wait(timeout=15)==0
        finally: client.close()
    finally:
        if p.poll() is None: os.killpg(p.pid,signal.SIGKILL);p.wait()
    reference('verify')
    assert requests==['/first','/third'], requests
    print(json.dumps({'requests':requests,'sha256':hashlib.file_digest(binary.open('rb'),'sha256').hexdigest(),'history':['first','third']}))

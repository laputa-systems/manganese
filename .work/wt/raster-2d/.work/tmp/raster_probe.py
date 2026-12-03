import json, os, sys, time, signal, tempfile, subprocess
from pathlib import Path
sys.path.insert(0, 'oracle/launch')
from cdp import Cdp
browser=Path('/REPO_ROOT/.work/tmp/winddown-lane-evidence-20261202/indexeddb-scope-recovery/tmp/browser-roots/0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7/browser/chrome')
with tempfile.TemporaryDirectory(dir='/REPO_ROOT/.work/tmp') as profile:
 env={**os.environ,'LD_LIBRARY_PATH':str(browser.parent/'lib')}; p=subprocess.Popen([str(browser),'--headless','--no-sandbox','--disable-gpu','--no-proxy-server','--remote-debugging-port=0',f'--user-data-dir={profile}','about:blank'],env=env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,start_new_session=True)
 try:
  active=Path(profile)/'DevToolsActivePort'; deadline=time.monotonic()+30
  while not active.exists():
   if p.poll() is not None or time.monotonic()>deadline: raise RuntimeError('browser startup failed')
   time.sleep(.05)
  port,path=active.read_text().splitlines()[:2]; c=Cdp(f'ws://127.0.0.1:{port}{path}'); page=c.page(); c.send('Emulation.setDeviceMetricsOverride',{'width':16,'height':16,'deviceScaleFactor':1,'mobile':False},session=page); c.send('Page.enable',session=page); c.send('LayerTree.enable',session=page)
  html='data:text/html,<style>html,body{margin:0;background:white}.clip{position:absolute;left:2px;top:2px;width:9px;height:9px;overflow:hidden}.a,.b{position:absolute;width:8px;height:7px}.a{left:-2px;top:1px;background:rgba(255,0,0,0.5)}.b{left:3px;top:4px;background:rgba(0,0,255,0.5)}</style><div class=clip><div class=a></div><div class=b></div></div>'
  c.send('Page.navigate',{'url':html},session=page);c.wait_event('Page.loadEventFired',session=page);c.send('LayerTree.enable',session=page)
  c.send('Page.captureScreenshot',session=page); c.evaluate(page, '0')
  print(json.dumps({'pending': list(c.events)}), flush=True)
  for _ in range(1):
   event=c.wait_event('LayerTree.layerTreeDidChange',session=page,timeout=5)
   print(json.dumps({'event': event}), flush=True)
   for layer in event.get('layers',[]):
    if not layer.get('drawsContent'): continue
    try:
     snap=c.send('LayerTree.makeSnapshot',{'layerId':layer['layerId']},session=page)['snapshotId']; log=c.send('LayerTree.snapshotCommandLog',{'snapshotId':snap},session=page);print(json.dumps({'layer':layer,'log':log}),flush=True); data=c.send('LayerTree.replaySnapshot',{'snapshotId':snap},session=page); open('.work/tmp/raster.png','wb').write(__import__('base64').b64decode(data['dataURL'].split(',')[1])); c.send('LayerTree.releaseSnapshot',{'snapshotId':snap},session=page)
    except Exception as e: print('error',repr(e),flush=True)
  c.send('Browser.close');p.wait(timeout=15);c.close()
 finally:
  if p.poll() is None: os.killpg(p.pid,signal.SIGKILL);p.wait()

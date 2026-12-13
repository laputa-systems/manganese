import json
import sys
from contextlib import closing
from pathlib import Path

sys.path.insert(0, "/launch")
import probe
from cdp import Cdp

with closing(Cdp.connect()) as client:
    page = client.page()
    client.send("Network.enable", session=page, timeout=5)
    client.send("Network.clearBrowserCache", session=page, timeout=10)
    client.send("Network.getCookies", {"urls": ["https://forms.test/"]}, session=page, timeout=5)
    processes = []
    for process in probe.browser_processes():
        try:
            threads = [int(entry.name) for entry in Path(f"/proc/{process['pid']}/task").iterdir()]
        except FileNotFoundError:
            continue
        processes.append(dict(process, threads=threads))
    print(json.dumps(processes))

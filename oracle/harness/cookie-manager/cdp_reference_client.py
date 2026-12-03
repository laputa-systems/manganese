"""Capture ordinary Network.getCookies behavior against the controlled profile origin."""
import json
import sys
import time

sys.path.insert(0, '/launch')
from cdp import Cdp, CdpError

c = Cdp.connect()
p = c.page('http://forms.test/profile?seed')
for _ in range(200):
    try:
        if c.evaluate(p, "location.host === 'forms.test' && document.readyState === 'complete'"):
            break
    except CdpError:
        pass
    time.sleep(0.1)
else:
    raise RuntimeError('profile origin did not load')
result = {}
for label, params in [('explicit', {'urls': ['http://forms.test/']}), ('default', {}),
                      ('empty', {'urls': []}), ('other', {'urls': ['http://other.test/']})]:
    result[label] = c.send('Network.getCookies', params, session=p)
print(json.dumps(result, sort_keys=True))
c.close()

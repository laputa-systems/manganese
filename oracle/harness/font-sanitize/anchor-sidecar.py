import json
import pathlib
import sys

sys.path.insert(0, '/launch')
from cdp import Cdp

cases = json.loads(pathlib.Path('/inputs/inputs.json').read_text())
program = pathlib.Path('/font-sanitize/anchor.js').read_text()
client = Cdp.connect_when_ready()
try:
    page = client.page()
    result = [client.evaluate(page, f'({program})({json.dumps(case)})', timeout=45) for case in cases]
    print(json.dumps(result))
finally:
    client.close()

import json
import pathlib
import sys

sys.path.insert(0, '/launch')
from cdp import Cdp

inputs = pathlib.Path('/inputs/inputs.json').read_text()
client = Cdp.connect_when_ready()
try:
    page = client.page()
    client.send('DOM.enable', session=page)
    client.send('CSS.enable', session=page)
    program = pathlib.Path('/font-match/anchor.js').read_text()
    canvas = client.evaluate(page, f'({program})({inputs})')
    document = client.send('DOM.getDocument', session=page)['root']['nodeId']
    identities = []
    for index, _ in enumerate(json.loads(inputs)['styles']):
        node = client.send('DOM.querySelector', {'nodeId': document, 'selector': f'#font-{index}'}, session=page)
        result = client.send('CSS.getPlatformFontsForNode', {'nodeId': node['nodeId']}, session=page)
        identities.append(result['fonts'])
    print(json.dumps({'fonts': identities, 'canvas': canvas}))
finally:
    client.close()

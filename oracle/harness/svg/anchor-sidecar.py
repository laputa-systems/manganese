from base64 import b64encode
import json
import sys

from cases import anchors

sys.path.insert(0, '/launch')
from cdp import Cdp

client = Cdp.connect_when_ready()
try:
    page = client.page()
    records = []
    for xml, _ in anchors():
        url = 'data:image/svg+xml;base64,' + b64encode(xml).decode('ascii')
        pixels = client.evaluate(page, f'''
            (async () => {{
                const image = new Image()
                image.src = {json.dumps(url)}
                await image.decode()
                if (image.width !== 16 || image.height !== 16)
                    throw new Error('unexpected SVG dimensions')
                const ctx = new OffscreenCanvas(16, 16).getContext('2d')
                ctx.drawImage(image, 0, 0)
                const data = ctx.getImageData(0, 0, 16, 16).data
                for (let i = 0; i < data.length; i += 4)
                    for (let j = 0; j < 3; ++j)
                        data[i+j] = Math.round(data[i+j] * data[i+3] / 255)
                return new Uint8Array(data.buffer).toBase64()
            }})()
        ''')
        records.append(pixels)
    print(json.dumps(records))
finally:
    client.close()

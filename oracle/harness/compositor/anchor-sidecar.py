import json
from pathlib import Path
import sys
from urllib.parse import quote

sys.path.insert(0, '/launch')
from cdp import Cdp

SIZE = 24

client = Cdp.connect_when_ready()
try:
    page = client.page()
    client.send('Page.enable', session=page)
    client.send('Emulation.setDeviceMetricsOverride', {
        'width': SIZE, 'height': SIZE, 'deviceScaleFactor': 1, 'mobile': False,
    }, session=page)
    html = Path('/compositor/anchor.html').read_text()
    client.send('Page.navigate', {'url': 'data:text/html,' + quote(html)}, session=page)
    client.wait_event('Page.loadEventFired', session=page)
    screenshots = []
    for update in (
        'scroller.scrollTo(4, 3)',
        'patch.style.backgroundColor = "#00ffff"',
        'scroller.scrollTo(8, 6)',
    ):
        client.evaluate(page, f'''
            new Promise(resolve => {{
                {update}
                requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))
            }})
        ''')
        screenshot = client.send('Page.captureScreenshot', {'format': 'png'}, session=page)
        if not isinstance(screenshot, dict) or not isinstance(screenshot.get('data'), str):
            raise ValueError('Hydrogen did not return a PNG screenshot')
        pixels = client.evaluate(page, f'''
            (async () => {{
                const image = new Image()
                image.src = 'data:image/png;base64,' + {json.dumps(screenshot['data'])}
                await image.decode()
                if (image.width !== {SIZE} || image.height !== {SIZE})
                    throw new Error('unexpected screenshot dimensions')
                const canvas = new OffscreenCanvas(image.width, image.height)
                const context = canvas.getContext('2d')
                context.drawImage(image, 0, 0)
                return new Uint8Array(context.getImageData(0, 0, image.width, image.height).data.buffer)
                    .toBase64()
            }})()
        ''')
        if not isinstance(pixels, str):
            raise ValueError('Hydrogen screenshot decode did not return RGBA bytes')
        screenshots.append(pixels)
    print(json.dumps(screenshots))
finally:
    client.close()

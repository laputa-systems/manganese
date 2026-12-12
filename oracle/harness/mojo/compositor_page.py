import json
from urllib.parse import quote

from cdp import Cdp


def main() -> None:
    cdp = Cdp.connect_when_ready()
    try:
        page = cdp.page()
        cdp.send('Page.enable', session=page)
        cdp.send('Emulation.setDeviceMetricsOverride',
                 {'width': 32, 'height': 32, 'deviceScaleFactor': 1, 'mobile': False},
                 session=page)
        # Distinct translucent surfaces keep this on the ordinary compositing route.
        layers = ''.join(f'<div style="position:absolute;left:{i % 32}px;top:{i // 32}px;'
                         f'width:4px;height:4px;background:rgba(30,80,160,.5);'
                         f'will-change:transform"></div>' for i in range(128))
        cdp.send('Page.navigate', {'url': 'data:text/html,' + quote(layers)}, session=page)
        cdp.wait_event('Page.loadEventFired', session=page)
        screenshot = cdp.send('Page.captureScreenshot', session=page)
        if not screenshot.get('data'):
            raise ValueError('frozen compositor did not deliver a screenshot')
        cdp.send('Browser.close')
        print(json.dumps({'screenshot': True}))
    finally:
        cdp.close()


if __name__ == '__main__':
    main()

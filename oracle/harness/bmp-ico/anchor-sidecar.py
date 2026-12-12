import base64
import json
import sys

sys.path.insert(0, '/launch')
from cdp import Cdp


def main(encoded: str) -> None:
    inputs = json.loads(encoded)
    client = Cdp.connect_when_ready()
    try:
        page = client.page()
        client.send('Fetch.enable', {'patterns': [{'urlPattern': 'https://bmp-ico.test/*'}]}, session=page)
        client.evaluate(page, "location.href='https://bmp-ico.test/'; 'navigating'")
        event = client.wait_event('Fetch.requestPaused', session=page)
        client.send('Fetch.fulfillRequest', {
            'requestId': event['requestId'], 'responseCode': 200,
            'responseHeaders': [{'name': 'Content-Type', 'value': 'text/html'}],
            'body': base64.b64encode(b'<!doctype html><title>BMP and icon anchor</title>').decode('ascii'),
        }, session=page)
        client.send('Fetch.disable', session=page)
        script = '''(async () => {
            const inputs = INPUTS;
            const results = [];
            for (const [kind, input] of inputs) {
                const image = new Image();
                const mime = kind === 0 ? 'image/bmp' : 'image/x-icon';
                image.src = 'data:' + mime + ';base64,' + input;
                try {
                    await image.decode();
                } catch (_) {
                    results.push([true, image.naturalWidth, image.naturalHeight, null]);
                    continue;
                }
                const canvas = document.createElement('canvas');
                canvas.width = image.naturalWidth;
                canvas.height = image.naturalHeight;
                const context = canvas.getContext('2d', {willReadFrequently: true, colorSpace: 'srgb'});
                context.drawImage(image, 0, 0);
                const pixels = context.getImageData(0, 0, canvas.width, canvas.height).data;
                results.push([false, canvas.width, canvas.height, btoa(String.fromCharCode(...pixels))]);
            }
            return results;
        })()'''.replace('INPUTS', json.dumps(inputs))
        print(json.dumps(client.evaluate(page, script, timeout=90)))
    finally:
        client.close()


if __name__ == '__main__':
    main(sys.argv[1])

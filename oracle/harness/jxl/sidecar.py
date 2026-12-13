import base64
import json
import sys
sys.path.insert(0, '/launch')
from cdp import Cdp

client = Cdp.connect_when_ready()
try:
    page = client.page()
    client.send('Fetch.enable', {'patterns': [{'urlPattern': 'https://jxl.test/*'}]}, session=page)
    client.evaluate(page, "location.href='https://jxl.test/'; 'navigating'")
    event = client.wait_event('Fetch.requestPaused', session=page)
    client.send('Fetch.fulfillRequest', {'requestId': event['requestId'], 'responseCode': 200, 'responseHeaders': [{'name': 'Content-Type', 'value': 'text/html'}], 'body': base64.b64encode(b'<!doctype html><title>jxl</title>').decode()}, session=page)
    client.send('Fetch.disable', session=page)
    source = '''(async () => {
        const results = [];
        const encode = bytes => btoa(String.fromCharCode(...bytes));
        for (const input of INPUTS) {
            const data = Uint8Array.from(atob(input), c => c.charCodeAt(0));
            const type = 'image/jxl';
            const bitmap = await createImageBitmap(new Blob([data], {type}), {premultiplyAlpha:'none'});
            const {width, height} = bitmap;
            const canvas = new OffscreenCanvas(width, height);
            const ctx = canvas.getContext('2d', {willReadFrequently:true});
            ctx.drawImage(bitmap, 0, 0);
            bitmap.close();
            const pixels = encode(ctx.getImageData(0, 0, width, height).data);
            const decoder = new ImageDecoder({data, type, colorSpaceConversion:'none'});
            await decoder.tracks.ready;
            const frames = [];
            for (let i = 0; i < decoder.tracks.selectedTrack.frameCount; ++i) {
                const {image} = await decoder.decode({frameIndex:i});
                const rgba = new Uint8Array(width * height * 4);
                await image.copyTo(rgba);
                if (!['RGBA','RGBX','BGRA','BGRX'].includes(image.format)) throw Error(image.format);
                if (image.format.startsWith('B')) {
                    for (let c=0; c<rgba.length; c+=4) {
                        [rgba[c],rgba[c+2]] = [rgba[c+2],rgba[c]];
                    }
                }
                frames.push([image.duration ?? 0, encode(rgba)]);
                image.close();
            }
            decoder.close();
            results.push({width,height,pixels,frames});
        }
        return results;
    })()'''.replace('INPUTS', sys.argv[1])
    print(json.dumps(client.evaluate(page, source, timeout=90)))
finally:
    client.close()

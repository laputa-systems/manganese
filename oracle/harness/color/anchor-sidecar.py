import json
import pathlib
import sys

sys.path.insert(0, '/launch')
from cdp import Cdp

inputs = pathlib.Path('/inputs/inputs.json').read_text()
program = """
async images => {
    const result = [];
    for (const data of images) {
        const image = new Image();
        image.src = 'data:image/png;base64,' + data;
        await image.decode();
        const canvas = document.createElement('canvas');
        canvas.width = image.naturalWidth;
        canvas.height = image.naturalHeight;
        const context = canvas.getContext('2d', { colorSpace: 'srgb' });
        context.drawImage(image, 0, 0);
        result.push(Array.from(context.getImageData(0, 0, canvas.width, canvas.height).data));
    }
    return result;
}
"""
client = Cdp.connect_when_ready()
try:
    page = client.page()
    print(json.dumps(client.evaluate(page, f'({program})({inputs})', timeout=100)))
finally:
    client.close()

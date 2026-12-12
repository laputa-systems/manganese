import json
import sys
from pathlib import Path

sys.path.insert(0, '/launch')
from cdp import Cdp

source = '''async (cases) => {
  const observed = [];
  for (const [name, data] of cases) {
    const image = new Image();
    image.src = 'data:image/avif;base64,' + data;
    try {
      await image.decode();
    } catch (_) {
      observed.push([name, 0, 0, '']);
      continue;
    }
    const canvas = document.createElement('canvas');
    canvas.width = image.naturalWidth;
    canvas.height = image.naturalHeight;
    const context = canvas.getContext('2d', {willReadFrequently: true});
    context.drawImage(image, 0, 0);
    const pixels = context.getImageData(0, 0, canvas.width, canvas.height).data;
    let binary = '';
    for (let offset = 0; offset < pixels.length; offset += 8192)
      binary += String.fromCharCode(...pixels.subarray(offset, offset + 8192));
    observed.push([name, canvas.width, canvas.height, btoa(binary)]);
  }
  return observed;
}'''


def main() -> None:
    cases = Path('/inputs/cases.json').read_text()
    client = Cdp.connect_when_ready()
    try:
        print(json.dumps(client.evaluate(client.page(), f'({source})({cases})', timeout=90)))
    finally:
        client.close()


if __name__ == '__main__':
    main()

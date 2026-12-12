import json
import pathlib
import sys

sys.path.insert(0, '/launch')
from cdp import Cdp

cases = pathlib.Path('/inputs/inputs.json').read_text()
script = '''(async ({fonts, cases}) => {
    for (const [name, bytes] of Object.entries(fonts)) {
        const buffer = Uint8Array.from(atob(bytes), ch => ch.charCodeAt(0));
        const face = new FontFace('shape-' + name, buffer, {weight: '100 900'});
        document.fonts.add(await face.load());
    }
    return cases.map(({font, text, direction, language, features, axes, size}) => {
        const span = document.createElement('span');
        span.lang = language;
        span.dir = direction;
        span.style.cssText = 'display:inline-block;white-space:pre;font-optical-sizing:none;font-synthesis:none';
        span.style.fontSize = size + 'px';
        span.style.fontFamily = 'shape-' + font;
        span.style.fontFeatureSettings = features.map(([tag, value]) => '"' + tag + '" ' + value).join(',') || 'normal';
        span.style.fontVariationSettings = axes.map(([tag, value]) => '"' + tag + '" ' + value).join(',') || 'normal';
        span.textContent = text;
        document.body.append(span);
        const width = span.getBoundingClientRect().width;
        span.remove();
        return width;
    });
})(''' + cases + ')'

client = Cdp.connect_when_ready()
try:
    print(json.dumps(client.evaluate(client.page(), script, timeout=90)))
finally:
    client.close()

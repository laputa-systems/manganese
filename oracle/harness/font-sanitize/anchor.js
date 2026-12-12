async function verify(test) {
    const canvas = document.createElement('canvas');
    canvas.width = 192;
    canvas.height = 96;
    const ctx = canvas.getContext('2d', {willReadFrequently: true});

    function observe(font) {
        ctx.clearRect(0, 0, canvas.width, canvas.height);
        ctx.font = font;
        ctx.fillText(test.text, 8, 64);
        const m = ctx.measureText(test.text);
        return {
            metrics: [
                m.width, m.actualBoundingBoxLeft, m.actualBoundingBoxRight, m.actualBoundingBoxAscent,
                m.actualBoundingBoxDescent, m.fontBoundingBoxAscent, m.fontBoundingBoxDescent
            ],
            pixels: ctx.getImageData(0, 0, canvas.width, canvas.height).data
        };
    }

    function equal(a, b) {
        return a.metrics.every((value, index) => value === b.metrics[index]) &&
            a.pixels.every((value, index) => value === b.pixels[index]);
    }

    if (!test.accept) {
        const data = Uint8Array.from(atob(test.inputs[0]), ch => ch.charCodeAt(0));
        const face = new FontFace('reject_test', data);
        try {
            await face.load();
        } catch (error) {
            if (error.name === 'SyntaxError' && face.status === 'error') return test.name;
            throw error;
        }
        throw new Error(test.name + ' was accepted');
    }

    const fallback = observe('32px sans-serif');
    let previousVariation;
    for (const [variation, settings] of test.variations.entries()) {
        const observations = [];
        for (const [i, encoded] of test.inputs.entries()) {
            const family = 'font_sanitize_' + test.name.replaceAll('-', '_') + '_' + variation + '_' + i;
            const data = Uint8Array.from(atob(encoded), ch => ch.charCodeAt(0));
            const face = new FontFace(family, data, {variationSettings: settings});
            document.fonts.add(await face.load());
            try {
                observations.push(observe('32px ' + family + ', sans-serif'));
            } finally {
                document.fonts.delete(face);
            }
        }
        const [original, oracle, candidate] = observations;
        if (!equal(original, oracle) || !equal(original, candidate)) {
            throw new Error(test.name + ' differs from sanitized output at ' + settings);
        }
        const painted = original.pixels.some((value, index) => index % 4 === 3 && value !== 0);
        if (!painted || equal(original, fallback)) {
            throw new Error(test.name + ' did not render a distinguishable glyph');
        }
        if (test.color && !original.pixels.some((value, index, pixels) =>
            index % 4 === 0 && (value !== pixels[index + 1] || value !== pixels[index + 2]))) {
            throw new Error(test.name + ' rendered without color');
        }
        if (previousVariation && equal(original, previousVariation)) {
            throw new Error(test.name + ' produced the same glyphs for different variation values');
        }
        previousVariation = original;
    }
    return test.name;
}

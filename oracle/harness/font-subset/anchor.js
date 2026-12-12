async function run(cases) {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 128;
    const context = canvas.getContext('2d', {willReadFrequently: true});
    context.fontKerning = 'none';
    context.textBaseline = 'alphabetic';

    function draw(family, character, size, weight) {
        context.font = `${weight} ${size}px ${family}, monospace`;
        context.clearRect(0, 0, 128, 128);
        context.fillText(character, 16, 80);
        const m = context.measureText(character);
        return {
            metrics: [m.width, m.actualBoundingBoxLeft, m.actualBoundingBoxRight,
                m.actualBoundingBoxAscent, m.actualBoundingBoxDescent,
                m.fontBoundingBoxAscent, m.fontBoundingBoxDescent],
            pixels: context.getImageData(0, 0, 128, 128).data,
        };
    }

    function samePixels(first, second) {
        return first.pixels.every((value, i) => value === second.pixels[i]);
    }

    function equal(first, second) {
        return first.metrics.every((value, i) => value === second.metrics[i]) &&
            samePixels(first, second);
    }

    const results = [];
    for (const [index, test] of cases.entries()) {
        const families = [];
        for (const [role, data] of test.fonts.entries()) {
            const family = `subset-${index}-${role}`;
            const bytes = Uint8Array.from(atob(data), char => char.charCodeAt(0));
            const descriptor = test.variable ? {weight: '1 2'} : {};
            const face = new FontFace(family, bytes, descriptor);
            await face.load();
            document.fonts.add(face);
            families.push(family);
        }

        let comparisons = 0;
        let varied = false;
        const originalDifferences = [];
        for (const character of test.text) {
            for (const size of [16, 31, 49]) {
                for (const weight of test.variable ? [1, 2] : [400]) {
                    const [original, oracle, candidate] = families.map(
                        family => draw(family, character, size, weight));
                    if (!equal(oracle, candidate)) {
                        const metrics = [oracle.metrics, candidate.metrics];
                        throw new Error(`${test.name}: subsets differ for ${character} at ${size}px, weight ${weight}: metrics ${JSON.stringify(metrics)}`);
                    }
                    for (const metric of [0, 5, 6]) {
                        if (original.metrics[metric] !== candidate.metrics[metric]) {
                            throw new Error(`${test.name}: advance or face metrics changed for ${character} at ${size}px`);
                        }
                    }
                    if (!equal(original, oracle)) {
                        originalDifferences.push([character, size, weight, original.metrics, oracle.metrics]);
                    }
                    if (weight === 2) {
                        varied ||= !equal(candidate, draw(families[2], character, size, 1));
                    }
                    comparisons++;
                }
            }
        }
        if (test.variable && !varied) {
            throw new Error(`${test.name}: variation control did not change rendering`);
        }
        if (test.absent) {
            const weight = test.variable ? 1 : 400;
            const [original, oracle, candidate] = families.map(family => draw(family, test.absent, 31, weight));
            const fallback = draw('monospace', test.absent, 31, weight);
            if (samePixels(original, fallback) || !samePixels(oracle, fallback) || !samePixels(candidate, fallback)) {
                throw new Error(`${test.name}: removed character did not fall back`);
            }
        }
        results.push([test.name, comparisons, Boolean(test.absent), originalDifferences]);
    }
    return results;
}

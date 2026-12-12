async function run(input) {
    const families = {};
    for (const [name, data] of Object.entries(input.fonts)) {
        const family = 'glyph-fixture-' + Object.keys(families).length;
        const bytes = Uint8Array.from(atob(data), char => char.charCodeAt(0));
        const font = new FontFace(family, bytes);
        document.fonts.add(await font.load());
        families[name] = family;
    }

    function canvas() {
        const element = document.createElement('canvas');
        element.width = element.height = 128;
        return element.getContext('2d', {willReadFrequently: true});
    }
    const text = canvas();
    const path = canvas();
    const methods = {0: 'moveTo', 1: 'lineTo', 2: 'quadraticCurveTo', 4: 'bezierCurveTo', 5: 'closePath'};
    return input.cases.map(test => {
        text.font = test.size + 'px ' + families[test.font];
        text.textBaseline = 'alphabetic';
        text.textAlign = 'left';
        const metrics = text.measureText(test.character);
        let same = true;
        if (test.path !== null) {
            text.clearRect(0, 0, 128, 128);
            text.fillText(test.character, 32, 64);
            path.clearRect(0, 0, 128, 128);
            path.save();
            path.translate(32, 64);
            path.beginPath();
            for (const [verb, ...coords] of test.path) {
                path[methods[verb]](...coords);
            }
            path.fill();
            path.restore();
            const actual = text.getImageData(0, 0, 128, 128).data;
            const expected = path.getImageData(0, 0, 128, 128).data;
            same = actual.every((value, index) => value === expected[index]);
        }
        return [metrics.width, metrics.fontBoundingBoxAscent, metrics.fontBoundingBoxDescent, same];
    });
}

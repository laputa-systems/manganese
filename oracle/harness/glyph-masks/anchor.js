async function run(input) {
    const families = new Map();
    for (const [name, data] of Object.entries(input.fonts)) {
        const family = 'mask-fixture-' + families.size;
        const bytes = Uint8Array.from(atob(data), character => character.charCodeAt(0));
        const descriptors = name === 'Distortable.ttf' ? {variationSettings: '"wght" 1'} : {};
        const face = await new FontFace(family, bytes, descriptors).load();
        document.fonts.add(face);
        families.set(name, face.family);
    }

    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = input.surface;
    const context = canvas.getContext('2d', {willReadFrequently: true});
    return input.cases.map(({font, character, size, origin}) => {
        context.clearRect(0, 0, canvas.width, canvas.height);
        context.font = size + 'px ' + families.get(font);
        context.textAlign = 'left';
        context.textRendering = 'geometricPrecision';
        context.textBaseline = 'alphabetic';
        context.fillText(character, ...origin);
        const rgba = context.getImageData(0, 0, canvas.width, canvas.height).data;
        let alpha = '';
        for (let i = 3; i < rgba.length; i += 4) {
            alpha += String.fromCharCode(rgba[i]);
        }
        return btoa(alpha);
    });
}

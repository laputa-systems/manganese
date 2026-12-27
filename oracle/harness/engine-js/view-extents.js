(() => {
    const buffer = new ArrayBuffer(8, {maxByteLength: 16});
    const fixed = new DataView(buffer, 2, 4);
    const tracking = new DataView(buffer, 2);
    const bytes = new Uint8Array(buffer, 2, 4);
    function check(view, length) {
        if (view.buffer !== buffer || view.byteLength !== length || view.byteOffset !== 2)
            throw new Error('wrong DataView extent');
    }
    function invalid(view) {
        if (view.buffer !== buffer)
            throw new Error('buffer identity changed');
        for (const key of ['byteLength', 'byteOffset']) {
            try {
                const value = view[key];
                throw new Error(key + ' returned ' + value);
            } catch (error) {
                if (!(error instanceof TypeError)) throw error;
            }
        }
    }
    check(fixed, 4);
    check(tracking, 6);
    buffer.resize(2);
    invalid(fixed);
    check(tracking, 0);
    if (bytes.byteLength !== 0 || bytes.byteOffset !== 0)
        throw new Error('out-of-bounds typed array');
    buffer.resize(1);
    invalid(tracking);
    buffer.resize(10);
    check(fixed, 4);
    check(tracking, 8);
    const moved = buffer.transfer();
    if (moved.byteLength !== 10) throw new Error('wrong transfer length');
    invalid(fixed);
    invalid(tracking);
    return 'view extents checked';
})()

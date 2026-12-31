(() => {
    const terms = Array(32).fill(2 ** -27);
    const expected = 1 + 4 * Number.EPSILON;
    if (Math.hypot(-1, ...terms) !== expected || Math.hypot(...terms, -1) !== expected)
        throw new Error('lost small squares');
    for (const scale of [Number.MIN_VALUE, 1, 2 ** 1020]) {
        if (Math.hypot(2 * scale, -2 * scale, scale) !== 3 * scale)
            throw new Error('wrong norm at scale ' + scale);
    }
    if (!Object.is(Math.hypot(-0, 0, -0), 0) || Math.hypot(NaN, 0, -Infinity) !== Infinity)
        throw new Error('wrong special value');
    return 'hypot checked';
})()

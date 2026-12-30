(() => {
    const compare = (locale, value) => {
        const time = new Intl.RelativeTimeFormat(locale, {numeric: 'always'});
        const parts = time.formatToParts(value, 'days');
        const expected = new Intl.NumberFormat(locale).formatToParts(Math.abs(value));
        const actual = parts.filter(part => part.type !== 'literal');
        if (parts.map(part => part.value).join('') !== time.format(value, 'days') ||
            parts.some(part => part.type === 'literal' && 'unit' in part) ||
            expected.length !== actual.length ||
            !expected.every(({type, value}, i) => type === actual[i].type &&
                value === actual[i].value && actual[i].unit === 'day')) {
            throw new Error(locale + ' ' + value + ' ' + JSON.stringify(parts));
        }
        return actual.filter(part => part.type === 'group').length;
    };
    for (const locale of ['en-US', 'fr-FR', 'hi-IN']) {
        if (compare(locale, 7) !== 0 || compare(locale, -4321.125) !== 1 ||
            compare(locale, 9876543210.25) < 3 || compare(locale, -9876543210.25) < 3) {
            throw new Error('unexpected grouping for ' + locale);
        }
    }
    return 'relative time parts checked';
})()

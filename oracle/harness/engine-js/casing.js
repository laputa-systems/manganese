(() => {
    for (const [method, text, locale, expected] of [
        ['toUpperCase', 'straße ﬃ', undefined, 'STRASSE FFI'],
        ['toLowerCase', 'İ', undefined, 'i\u0307'],
        ['toLocaleUpperCase', 'istanbul Iİıi', 'tr-TR', 'İSTANBUL IİIİ'],
        ['toLocaleLowerCase', 'I\u0307 I\u0301', 'tr', 'i ı\u0301'],
        ['toLocaleUpperCase', 'i', 'az-Latn-AZ-u-co-standard', 'İ'],
        ['toLocaleLowerCase', 'I\u0301 J\u0300', 'lt-LT', 'i\u0307\u0301 j\u0307\u0300'],
        ['toLocaleUpperCase', 'i\u0307', 'lt', 'I'],
        ['toLocaleUpperCase', 'άι ή', 'el', 'ΑΪ Ή'],
        ['toLowerCase', 'ΟΣ ΟΣΑ ΟΣ\ud800Α', undefined, 'ος οσα ος\ud800α'],
        ['toLocaleLowerCase', 'I\ud800\u0307', 'tr', 'ı\ud800\u0307'],
        ['toLocaleUpperCase', 'i\ud800\u0307', 'lt', 'I\ud800\u0307'],
        ['toUpperCase', '\ud801\udc28\udc00\ud801\udc00', undefined, '\ud801\udc00\udc00\ud801\udc00'],
        ['toUpperCase', '\ud800\ud800\udc00\udc00', undefined, '\ud800\ud800\udc00\udc00'],
    ]) {
        if (text[method](locale) !== expected)
            throw new Error(`incorrect ${method} mapping for ${JSON.stringify(text)} in ${locale}`);
    }
    for (const method of ['toLocaleLowerCase', 'toLocaleUpperCase']) {
        let threw = false;
        try { 'x'[method]('not_a_locale'); } catch (error) { threw = error instanceof RangeError; }
        if (!threw)
            throw new Error(`${method} did not reject an invalid locale`);
    }
})()

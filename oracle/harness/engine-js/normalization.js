(() => {
    for (const [text, form, expected] of [
        ['e\u0301', undefined, 'é'],
        ['é', 'NFD', 'e\u0301'],
        ['\ud800e\u0301\udc00', 'NFC', '\ud800é\udc00'],
        ['e\ud800\u0301', 'NFC', 'e\ud800\u0301'],
        ['\ud800\ud800\udc00\udc00', 'NFC', '\ud800\ud800\udc00\udc00'],
        ['\ufb01é', 'NFKD', 'fie\u0301'],
        ['\ufb01e\u0301', 'NFKC', 'fié'],
        ['\ufdfa', 'NFKC', 'صلى الله عليه وسلم'],
    ]) {
        if (text.normalize(form) !== expected)
            throw new Error('incorrect UTF-16 normalization in ' + form);
    }
})()

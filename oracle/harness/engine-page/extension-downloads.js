request => {
    const prefix = 'blob:chrome-extension://' + chrome.runtime.id + '/';
    chrome.downloads = {
        async download(options) {
            if (arguments.length !== 1 || !options || typeof options.url !== 'string' ||
                !options.url.startsWith(prefix) || !/^[0-9a-f-]+$/i.test(options.url.slice(prefix.length)) ||
                options.url.length > 2048 || typeof options.filename !== 'string' ||
                !options.filename || options.filename.startsWith('.') || /[\\/\p{Cc}]/u.test(options.filename) ||
                new TextEncoder().encode(options.filename).length > 255 ||
                ![false, undefined].includes(options.saveAs) || ![undefined, 'uniquify'].includes(options.conflictAction) ||
                Object.keys(options).some(name => !['url', 'filename', 'saveAs', 'conflictAction'].includes(name)))
                throw new TypeError('Expected a local extension blob and a file name');
            return request(undefined, 19, options.filename + '\n' + options.url);
        }
    };
}

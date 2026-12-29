request => {
    const runtime = chrome.runtime;
    const origin = 'chrome-extension://' + runtime.id + '/';
    runtime.getContexts = async function (filter) {
        if (arguments.length !== 1 || !filter || typeof filter !== 'object' ||
            Object.keys(filter).some(name => name !== 'contextTypes' && name !== 'documentUrls') ||
            !Array.isArray(filter.contextTypes) || filter.contextTypes.length !== 1 ||
            filter.contextTypes[0] !== 'OFFSCREEN_DOCUMENT' ||
            (filter.documentUrls !== undefined && (!Array.isArray(filter.documentUrls) ||
                filter.documentUrls.some(value => typeof value !== 'string'))))
            throw new TypeError('Expected an offscreen document filter');
        const urls = filter.documentUrls?.slice();
        const contexts = await request(undefined, 16, '');
        return urls ? contexts.filter(item => urls.includes(item.documentUrl)) : contexts;
    };
    chrome.offscreen = {
        async createDocument(options) {
            if (arguments.length !== 1 || !options || typeof options.url !== 'string' || !options.url ||
                !Array.isArray(options.reasons) || options.reasons.length !== 1 || options.reasons[0] !== 'BLOBS' ||
                typeof options.justification !== 'string' || !options.justification.trim() ||
                Object.keys(options).some(name => !['url', 'reasons', 'justification'].includes(name)))
                throw new TypeError('Expected a local document for blob operations');
            const url = new URL(options.url, origin).href;
            if (!url.startsWith(origin)) throw new TypeError('Expected an installed page');
            await request(undefined, 17, url);
        },
        async closeDocument() {
            if (arguments.length !== 0) throw new TypeError('Expected no arguments');
            await request(undefined, 18, '');
        }
    };
}

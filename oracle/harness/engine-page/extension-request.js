// Adapted from Ladybird Libraries/LibWeb/WebExtensions/ExtensionAPI.js.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause. See ../engine-js/LICENSE.ladybird.
() => {
    const listeners = new Map();
    function matchPattern(pattern) {
        if (typeof pattern !== 'string' || !/^https?:\/\/[\w.-]+\/[^*#]*\*?$/.test(pattern))
            throw new TypeError('Expected an exact host and path or path prefix');
        const url = new URL(pattern);
        const path = url.pathname + url.search;
        return candidate => {
            if (url.protocol !== candidate.protocol || url.hostname !== candidate.hostname) return false;
            const target = candidate.pathname + candidate.search;
            return path.endsWith('*') ? target.startsWith(path.slice(0, -1)) : target === path;
        };
    }
    chrome.webRequest = {onSendHeaders: {
        addListener(callback, filter, options = []) {
            const {urls, types, tabId} = filter;
            if (typeof callback !== 'function' || !Array.isArray(urls) || !urls.length ||
                Object.keys(filter).some(key => !['urls', 'types', 'tabId'].includes(key)) ||
                (types !== undefined && (!Array.isArray(types) || types.some(t => !['xmlhttprequest', 'other'].includes(t)))) ||
                (tabId !== undefined && !Number.isInteger(tabId)) ||
                !Array.isArray(options) || options.some(item => !['requestHeaders', 'extraHeaders'].includes(item)))
                throw new TypeError('Unsupported onSendHeaders listener');
            const matches = urls.map(matchPattern);
            if (!listeners.has(callback)) listeners.set(callback, {
                matches, tabId, types: types?.slice(), headers: options.includes('requestHeaders'),
            });
        },
        hasListener(callback) { return listeners.has(callback); },
        hasListeners() { return listeners.size !== 0; },
        removeListener(callback) { listeners.delete(callback); }
    }};
    return (tabId, text) => {
        const details = JSON.parse(text);
        const url = new URL(details.url);
        for (const [callback, filter] of [...listeners]) {
            if (filter.tabId !== undefined && filter.tabId !== tabId) continue;
            if (filter.types && !filter.types.includes(details.type)) continue;
            if (!filter.matches.some(match => match(url))) continue;
            const event = JSON.parse(text);
            event.tabId = tabId;
            if (!filter.headers) delete event.requestHeaders;
            try { callback(event); } catch {}
        }
    };
}

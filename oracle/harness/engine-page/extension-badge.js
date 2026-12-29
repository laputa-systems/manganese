// Adapted from LibWeb/WebExtensions/ExtensionAPI.js at Ladybird 1f8ec02e.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause. See ../engine-js/LICENSE.ladybird.
request => {
    function color(value) {
        if (typeof value === 'string' && /^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/.test(value))
            return value.slice(1) + (value.length === 7 ? 'ff' : '');
        if (Array.isArray(value) && value.length === 4 &&
            [...value].every(n => Number.isInteger(n) && n >= 0 && n <= 255))
            return value.map(n => n.toString(16).padStart(2, '0')).join('');
        throw new TypeError('Expected RGB or RGBA hex or four RGBA bytes');
    }
    function method(kind, key) {
        return async function (details) {
            const tab = details?.tabId;
            if (arguments.length !== 1 || !Number.isInteger(tab) || tab <= 0 || tab > 0x7fffffff ||
                Object.keys(details).some(field => field !== 'tabId' && field !== key))
                throw new TypeError('Expected a tab ID and action details');
            if (!key) return request(tab, kind, '');
            const text = key === 'color' ? color(details.color) : details[key];
            if (typeof text !== 'string') throw new TypeError('Expected action text');
            await request(tab, kind, text);
        };
    }
    chrome.action = {
        getTitle: method(5), setTitle: method(6, 'title'),
        getBadgeText: method(7), setBadgeText: method(8, 'text'),
        getBadgeBackgroundColor: method(9), setBadgeBackgroundColor: method(10, 'color')
    };
}

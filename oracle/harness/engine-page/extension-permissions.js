// Adapted from LibWeb/WebExtensions/ExtensionAPI.js at Ladybird 1f8ec02e.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause. See ../engine-js/LICENSE.ladybird.
request => {
    function operation(kind) {
        return async function (details) {
            const origins = details?.origins;
            if (arguments.length !== 1 || !Array.isArray(origins) || origins.length !== 1 ||
                Object.keys(details).length !== 1 || !Object.hasOwn(details, 'origins'))
                throw new TypeError('Expected one optional HTTPS origin');
            const pattern = origins[0];
            if (typeof pattern !== 'string' || !pattern.startsWith('https://') || !pattern.endsWith('/*') ||
                pattern.length > 263) throw new TypeError('Invalid HTTPS match pattern');
            const host = pattern.slice(8, -2);
            if (host !== '*' && host.split('.').some(label => !label || label.length > 63 ||
                label.startsWith('-') || label.endsWith('-') || /[^a-z0-9-]/i.test(label)))
                throw new TypeError('Invalid HTTPS host');
            if (kind === 25 && !globalThis.navigator.userActivation?.isActive)
                throw new Error('permissions.request may only be called from a user input handler');
            return request(undefined, kind, pattern);
        };
    }
    chrome.permissions = {contains: operation(24), request: operation(25), remove: operation(26)};
}

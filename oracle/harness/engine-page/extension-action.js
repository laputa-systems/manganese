// Adapted from LibWeb/WebExtensions/ExtensionAPI.js at Ladybird 1f8ec02e.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause. See ../engine-js/LICENSE.ladybird.
installStorage => (storage, query, options) => {
    const {parse} = JSON;
    const {keys} = Object;
    const Invalid = TypeError;
    if (installStorage) installStorage(storage);
    chrome.tabs = {
        async query(info) {
            if (arguments.length !== 1 || !info || info.active !== true || info.currentWindow !== true
                || keys(info).length !== 2)
                throw new Invalid('Expected the active tab in the current window');
            return parse(query());
        }
    };
    chrome.runtime.openOptionsPage = async function () {
        if (arguments.length) throw new Invalid('Expected no arguments');
        options();
    };
}

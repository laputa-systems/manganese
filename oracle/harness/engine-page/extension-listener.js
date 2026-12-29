// Event objects adapted from LibWeb/WebExtensions/ExtensionAPI.js at Ladybird 1f8ec02e.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause. See ../engine-js/LICENSE.ladybird.
(createPorts, installStorage, installScripting, installAction) => (storage, _query, _options, post) => {
    const pending = new Map();
    let next = 0;
    function request(tab, kind, text) {
        if (pending.size >= 16 || next >= 0xffffffff) throw new Error('Too many worker requests');
        return new Promise((resolve, reject) => {
            const serial = ++next;
            post(0, serial, text, tab, kind);
            pending.set(serial, {resolve, reject});
        });
    }
    if (installScripting) installScripting(request);
    if (installAction) installAction(request);
    if (installStorage) installStorage(storage);
    const {parse, stringify} = JSON;
    const id = chrome.runtime.id;
    const {open: connect, receive, event} = createPorts(post, 0);
    const connections = new Set();
    chrome.runtime.onConnect = event(connections);
    function sender(tab) {
        return tab === undefined ? {id} : {id, tab: {id: tab}, frameId: 0};
    }
    const messages = new Set();
    const updated = new Set();
    const removed = new Set();
    chrome.runtime.onMessage = event(messages);
    chrome.tabs = {
        onUpdated: event(updated), onRemoved: event(removed),
        async get(tab) {
            if (arguments.length !== 1 || !Number.isInteger(tab) || tab <= 0 || tab > 0x7fffffff)
                throw new TypeError('Expected one tab ID');
            return request(tab, 11, '');
        }
    };
    return (serial, json, tab, result, status, windowId) => {
        if (status === 'connect') {
            const port = connect(serial, json, sender(tab));
            if (!connections.size) port.disconnect();
            for (const listener of [...connections]) {
                try { listener(port); } catch {}
            }
            return;
        }
        if (status === 'post' || status === 'disconnect') {
            receive(serial, status, json);
            return;
        }
        if (status !== undefined) {
            const closing = status === 'removed';
            for (const callback of [...(closing ? removed : updated)]) {
                try {
                    if (closing) callback(tab, {windowId, isWindowClosing: false});
                    else callback(tab, {status}, {id: tab, windowId, status});
                } catch {}
            }
            return;
        }
        if (result) {
            const item = pending.get(serial);
            if (!item) return;
            pending.delete(serial);
            if (!json) item.reject(new Error('Operation not permitted for this tab'));
            else {
                try { item.resolve(parse(json)); }
                catch (error) { item.reject(error); }
            }
            return;
        }
        let open = true;
        function finish(text) {
            if (!open) return;
            open = false;
            try { post(0, serial, text); }
            catch { post(0, serial, ''); }
        }
        function reply(value) {
            try { finish(stringify(value) ?? 'null'); }
            catch { finish(''); }
        }
        let deferred = false;
        for (const callback of [...messages]) {
            try {
                const result = callback(parse(json), sender(tab), reply);
                if (result === true) deferred = true;
                if (result instanceof Promise) {
                    deferred = true;
                    result.then(reply, () => finish(''));
                }
            } catch {}
        }
        if (!deferred) finish('');
    };
}

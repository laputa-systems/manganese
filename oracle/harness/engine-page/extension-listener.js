// Event objects adapted from LibWeb/WebExtensions/ExtensionAPI.js at Ladybird 1f8ec02e.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause. See ../engine-js/LICENSE.ladybird.
(createPorts, installStorage, installScripting, installAction, installWebRequest, installOffscreen, installDownloads, installNotifications, installAlarms, installPermissions, hasCommand) => (storage, _query, _options, post) => {
    const pending = new Map();
    let next = 0;
    function request(tab, kind, text) {
        if (pending.size >= 16 || next >= 0xffffffff) throw new Error('Too many worker requests');
        return new Promise((resolve, reject) => {
            const serial = ++next;
            if (tab === undefined) post(0, serial, text, kind);
            else post(0, serial, text, tab, kind);
            pending.set(serial, {resolve, reject, kind});
        });
    }
    if (installScripting) installScripting(request);
    if (installAction) installAction(request);
    if (installStorage) installStorage(storage);
    installOffscreen?.(request);
    installDownloads?.(request);
    installNotifications?.(request);
    installPermissions?.(request);
    const sent = installWebRequest?.();
    const {parse, stringify} = JSON;
    const id = chrome.runtime.id;
    const {open: connect, receive, event, deliver} = createPorts(post, 0);
    const fired = installAlarms?.(request, event);
    const commands = new Set();
    if (hasCommand) chrome.commands = {onCommand: event(commands)};
    const connections = new Set();
    chrome.runtime.onConnect = event(connections);
    function sender(tab) {
        return tab === undefined ? {id} : {id, tab: {id: tab}, frameId: 0};
    }
    const messages = new Set();
    const updated = new Set();
    const removed = new Set();
    chrome.runtime.sendMessage = async function (message) {
        if (arguments.length !== 1) throw new TypeError('Expected one internal message');
        const json = stringify(message);
        if (!json) throw new TypeError('Expected a JSON message');
        return request(undefined, 5, json);
    };
    chrome.runtime.onMessage = event(messages);
    const external = new Set();
    chrome.runtime.onMessageExternal = event(external);
    function target(number) {
        return Number.isInteger(number) && number > 0 && number <= 0x7fffffff;
    }
    chrome.windows = {
        async update(windowId, properties) {
            if (arguments.length !== 2 || !target(windowId) || properties?.focused !== true ||
                Object.keys(properties).length !== 1)
                throw new TypeError('Expected a window ID and focused: true');
            return request(windowId, 15, '');
        }
    };
    chrome.tabs = {
        onUpdated: event(updated), onRemoved: event(removed),
        async get(tab) {
            if (arguments.length !== 1 || !target(tab))
                throw new TypeError('Expected one tab ID');
            return request(tab, 11, '');
        },
        async query(info) {
            if (arguments.length !== 1 || !info || typeof info !== 'object' ||
                Array.isArray(info) || Object.keys(info).length)
                throw new TypeError('Expected an empty tab query');
            return request(undefined, 12, '');
        },
        async create(properties) {
            const url = properties?.url;
            if (arguments.length !== 1 || typeof url !== 'string' || !url.startsWith('chrome-extension://' + id + '/') ||
                properties.active !== true || Object.keys(properties).length !== 2 || /[\x00-\x1f\x7f-\x9f]/.test(url))
                throw new TypeError('Expected an active tab with an installed page URL');
            return request(undefined, 13, url);
        },
        async update(tab, properties) {
            if (arguments.length !== 2 || !target(tab) || properties?.active !== true || Object.keys(properties).length !== 1)
                throw new TypeError('Expected a tab ID and active: true');
            return request(tab, 14, '');
        }
    };
    function respond(serial, value) {
        if (value === undefined) post(0, serial, '', 4);
        else post(0, serial, value);
    }
    return (serial, json, tab, result, status, detail) => {
        if (status === 'command') {
            for (const callback of [...commands]) {
                try { callback(json, {id: tab, windowId: detail, active: true}); } catch {}
            }
            return;
        }
        if (status === 'alarm') {
            fired(json);
            return;
        }
        if (status === 'sent') {
            sent(tab, json);
            return;
        }
        if (status === 'external') {
            const url = detail;
            const origin = new URL(url).origin;
            deliver(external, json, () => ({url, origin, tab: {id: tab, url}, frameId: 0}), value => respond(serial, value));
            return;
        }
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
            const windowId = detail;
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
            if (!json && item.kind === 19) item.reject(new Error('Download refused'));
            else if (!json && item.kind === 20) item.reject(new Error('Notification refused'));
            else if (!json && (item.kind === 22 || item.kind === 23)) item.reject(new Error('Alarm request refused'));
            else if (!json) item.reject(new Error(item.kind === 5 ?
                'Could not establish connection. Receiving end does not exist.' : 'Operation not permitted for this tab'));
            else {
                try { item.resolve(parse(json)); }
                catch (error) { item.reject(error); }
            }
            return;
        }
        deliver(messages, json, () => sender(tab), value => respond(serial, value));
    };
}

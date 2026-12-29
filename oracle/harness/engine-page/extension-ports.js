// Adapted from LibWeb/WebExtensions/ExtensionAPI.js at Ladybird 1f8ec02e.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause. See ../engine-js/LICENSE.ladybird.
(post, slot) => {
    const {parse, stringify} = JSON;
    const ports = new Map();
    function event(listeners) {
        return {
            addListener(callback) {
                if (typeof callback !== 'function' || arguments.length !== 1)
                    throw new TypeError('Expected one listener');
                listeners.add(callback);
            },
            removeListener(callback) { listeners.delete(callback); },
            hasListener(callback) { return listeners.has(callback); },
            hasListeners() { return listeners.size !== 0; }
        };
    }
    function open(serial, name, sender) {
        if (ports.has(serial) || ports.size >= 16)
            throw new TypeError('Invalid or over-budget extension port');
        const messages = new Set();
        const disconnects = new Set();
        const port = {
            name,
            onMessage: event(messages),
            onDisconnect: event(disconnects),
            postMessage(message) {
                if (!ports.has(serial)) throw new Error('Port disconnected');
                const json = stringify(message);
                if (!json) throw new TypeError('Expected a JSON value');
                post(slot, serial, json, 2);
            },
            disconnect() {
                if (!ports.has(serial)) return;
                post(slot, serial, '', 3);
                ports.delete(serial);
            }
        };
        if (sender) port.sender = sender;
        ports.set(serial, {port, messages, disconnects});
        return port;
    }
    function receive(serial, operation, text) {
        const entry = ports.get(serial);
        if (!entry) return;
        if (operation === 'disconnect') {
            ports.delete(serial);
            for (const listener of [...entry.disconnects]) {
                try { listener(entry.port); } catch {}
            }
        } else if (operation === 'post') {
            for (const listener of [...entry.messages]) {
                try { listener(parse(text), entry.port); } catch {}
            }
        }
    }
    function deliver(messages, json, sender, respond) {
        let open = true;
        function finish(text) {
            if (!open) return;
            open = false;
            try { respond(text); }
            catch { respond(''); }
        }
        function reply(value) {
            try { finish(stringify(value) ?? 'null'); }
            catch { finish(''); }
        }
        let deferred = false;
        for (const callback of [...messages]) {
            try {
                const result = callback(parse(json), sender(), reply);
                if (result === true) deferred = true;
                if (result instanceof Promise) {
                    deferred = true;
                    result.then(reply, () => finish(''));
                }
            } catch {}
        }
        if (open && !deferred) {
            open = false;
            respond(undefined);
        }
    }
    return {open, receive, event, deliver, full: () => ports.size >= 16};
}

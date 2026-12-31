// Adapted from LibWeb/WebExtensions/ExtensionAPI.js at Ladybird 1f8ec02e.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause. See ../engine-js/LICENSE.ladybird.
send => {
    const {parse, stringify} = JSON;
    const {keys, defineProperty} = Object;
    const {isArray} = Array;
    const Invalid = TypeError;
    const {create, setPrototypeOf} = Object;
    const finite = Number.isFinite;
    const WeakKeys = WeakSet;
    const has = Function.call.bind(WeakSet.prototype.has);
    const push = Function.call.bind(WeakSet.prototype.add);
    const pop = Function.call.bind(WeakSet.prototype.delete);

    function copy(value, ancestors, depth) {
        if (value === null || typeof value === 'string' || typeof value === 'boolean') return value;
        if (typeof value === 'number' && finite(value)) return value;
        if (typeof value !== 'object') return undefined;
        if (has(ancestors, value)) return null;
        if (depth >= 64) throw new Invalid('Settings are too deeply nested');
        push(ancestors, value);
        const list = isArray(value);
        const result = list ? setPrototypeOf([], null) : create(null);
        if (list) result.length = value.length;
        for (const name of keys(value)) {
            let member;
            try { member = value[name]; } catch { member = null; }
            const saved = copy(member, ancestors, depth + 1);
            if (saved !== undefined) result[name] = saved;
        }
        pop(ancestors, value);
        return result;
    }

    chrome.storage = {
        local: {
            async setAccessLevel(options) {
                // The browser only grants local storage to the package's pages and worker.
                if (arguments.length !== 1 || !options || typeof options !== 'object' || isArray(options))
                    throw new Invalid('Expected storage access options');
                const fields = keys(options);
                if (fields.length !== 1 || fields[0] !== 'accessLevel' || options.accessLevel !== 'TRUSTED_CONTEXTS')
                    throw new Invalid('Expected TRUSTED_CONTEXTS for local storage');
            },
            async get(selection) {
                if (arguments.length !== 1 || selection === null)
                    throw new Invalid('Expected a key, key list or defaults');
                const result = {};
                const read = (name, defaults) => {
                    if (typeof name !== 'string') throw new Invalid('Expected a string key');
                    const data = send(name);
                    if (data !== undefined || defaults !== undefined) {
                        const value = data === undefined ? defaults[name] : parse(data);
                        defineProperty(result, name, {value, enumerable: true, configurable: true, writable: true});
                    }
                };
                if (typeof selection === 'string') read(selection);
                else if (isArray(selection)) {
                    for (const name of selection) read(name);
                } else if (typeof selection === 'object') {
                    for (const name of keys(selection)) read(name, selection);
                } else throw new Invalid('Expected a key, key list or defaults');
                return result;
            },
            async set(items) {
                if (arguments.length !== 1 || !items || typeof items !== 'object' || isArray(items))
                    throw new Invalid('Expected a settings object');
                send(null, stringify(copy(items, new WeakKeys(), 0)));
            },
            async remove(key) {
                if (arguments.length !== 1 || typeof key !== 'string')
                    throw new Invalid('Expected a string key');
                send(null, stringify(key));
            }
        }
    };
}

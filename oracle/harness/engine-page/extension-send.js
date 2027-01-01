(createPorts, installPage, clipboardWrite, installPermissions) => (storage, query, options, post, slot) => {
    if (slot === 0 && installPage) installPage(storage, query, options);
    const {parse, stringify} = JSON;
    const pending = new Map();
    let serial = 0;
    const external = !createPorts;
    const ports = createPorts?.(post, slot);
    if (external) (globalThis.chrome ??= {}).runtime = {};
    if (slot === 0 && installPage && installPermissions) {
        installPermissions((_, kind, pattern) => new Promise((resolve, reject) => {
            if (pending.size >= 16 || serial >= 0xffffffff) throw new Error('Too many extension requests');
            const id = ++serial;
            post(slot, id, pattern, kind);
            pending.set(id, {resolve, reject});
        }));
    }
    if (clipboardWrite && slot && globalThis.isSecureContext) {
        const encoder = new TextEncoder();
        const denied = () => new DOMException('Clipboard write denied', 'NotAllowedError');
        const clipboard = {
            async writeText(text) {
                if (typeof text !== 'string' || !text || text.length > 4096 || encoder.encode(text).length > 4096 ||
                    /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/.test(text) || pending.size >= 16 || serial >= 0xffffffff)
                    throw denied();
                const ok = await new Promise((resolve, reject) => {
                    const id = ++serial;
                    post(slot, id, text, 21);
                    pending.set(id, {resolve, reject});
                });
                if (ok !== true) throw denied();
            }
        };
        Object.defineProperty(navigator, 'clipboard', {value: clipboard});
    }
    const messages = new Set();
    const packageId = chrome.runtime.id;
    if (slot === 0 && installPage) chrome.runtime.onMessage = ports.event(messages);
    if (!external) chrome.runtime.connect = function (info = {}) {
        if (arguments.length > 1 || !info || typeof info !== 'object' || Array.isArray(info)
            || Object.keys(info).some(key => key !== 'name') || (info.name !== undefined && typeof info.name !== 'string')
            || ports.full() || serial >= 0xffffffff)
            throw new TypeError('Expected an internal extension port and an optional name');
        const name = info.name ?? '';
        const id = ++serial;
        post(slot, id, name, 1);
        return ports.open(id, name);
    };
    const enqueue = globalThis.queueMicrotask.bind(globalThis);
    let lastError;
    Object.defineProperty(chrome.runtime, 'lastError', {get: () => lastError});
    function report(callback, message) {
        const error = {message};
        lastError = error;
        try { callback(); }
        finally {
            // Hydrogen exposes lastError to the callback's immediate microtask.
            enqueue(() => { if (lastError === error) lastError = undefined; });
        }
    }
    chrome.runtime.sendMessage = function (...args) {
        const destination = external ? args.shift() : '';
        if (external && (typeof destination !== 'string' || !/^[a-p]{32}$/.test(destination)))
            throw new TypeError('Expected an extension ID');
        const [message, callback] = args;
        if (args.length !== 1 && (args.length !== 2 || typeof callback !== 'function'))
            throw new TypeError('Expected a message and optional callback');
        const reply = new Promise((resolve, reject) => {
            const json = stringify(message);
            if (!json || serial >= 0xffffffff || pending.size >= 16)
                throw new TypeError('Invalid or over-budget extension message');
            const id = ++serial;
            post(slot, id, destination + json);
            pending.set(id, {resolve, reject});
        });
        if (callback === undefined) return reply;
        reply.then(value => {
            if (value === undefined) report(callback, 'The message port closed before a response was received.');
            else callback(value);
        }, error => report(callback, error.message));
    };
    return (id, json, _tab, _result, operation) => {
        if (operation === 'broadcast') {
            ports.deliver(messages, json, () => ({id: packageId}), value => post(0, id, value ?? '', 6));
            return;
        }
        if (operation !== undefined && operation !== 'unanswered') {
            ports.receive(id, operation, json);
            return;
        }
        const result = pending.get(id);
        if (!result) return;
        pending.delete(id);
        if (operation === 'unanswered') return result.resolve(undefined);
        if (!json) {
            result.reject(new Error(external ? 'Could not establish connection. Receiving end does not exist.' :
                'The message port closed before a response was received.'));
            return;
        }
        try { result.resolve(parse(json)); }
        catch (error) { result.reject(error); }
    };
}

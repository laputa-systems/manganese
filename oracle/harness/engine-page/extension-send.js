(createPorts, installPage) => (storage, query, options, post, slot) => {
    if (slot === 0 && installPage) installPage(storage, query, options);
    const {parse, stringify} = JSON;
    const pending = new Map();
    let serial = 0;
    const ports = createPorts(post, slot);
    const messages = new Set();
    const packageId = chrome.runtime.id;
    if (slot === 0 && installPage) chrome.runtime.onMessage = ports.event(messages);
    chrome.runtime.connect = function (info = {}) {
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
    chrome.runtime.sendMessage = function (message, callback) {
        if (arguments.length !== 1 && (arguments.length !== 2 || typeof callback !== 'function'))
            throw new TypeError('Expected an internal message and optional callback');
        const reply = new Promise((resolve, reject) => {
            const json = stringify(message);
            if (!json || serial >= 0xffffffff || pending.size >= 16)
                throw new TypeError('Invalid or over-budget extension message');
            const id = ++serial;
            post(slot, id, json);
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
            result.reject(new Error('The message port closed before a response was received.'));
            return;
        }
        try { result.resolve(parse(json)); }
        catch (error) { result.reject(error); }
    };
}

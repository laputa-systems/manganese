(createPorts, installPage) => (storage, query, options, post, slot) => {
    if (slot === 0 && installPage) installPage(storage, query, options);
    const {parse, stringify} = JSON;
    const pending = new Map();
    let serial = 0;
    const ports = createPorts(post, slot);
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
    chrome.runtime.sendMessage = function (message) {
        if (arguments.length !== 1)
            return Promise.reject(new TypeError('Expected a single internal message'));
        return new Promise((resolve, reject) => {
            const json = stringify(message);
            if (!json || serial >= 0xffffffff || pending.size >= 16)
                throw new TypeError('Invalid or over-budget extension message');
            const id = ++serial;
            post(slot, id, json);
            pending.set(id, {resolve, reject});
        });
    };
    return (id, json, _tab, _result, operation) => {
        if (operation !== undefined) {
            ports.receive(id, operation, json);
            return;
        }
        const result = pending.get(id);
        if (!result) return;
        pending.delete(id);
        if (!json) {
            result.reject(new Error('The message port closed before a response was received.'));
            return;
        }
        try { result.resolve(parse(json)); }
        catch (error) { result.reject(error); }
    };
}

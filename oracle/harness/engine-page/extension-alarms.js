(request, event) => {
    const listeners = new Set();
    const size = value => new TextEncoder().encode(value).length;
    function validName(name) {
        return typeof name === 'string' && name.length > 0 && size(name) <= 512;
    }
    function milliseconds(minutes) {
        const value = minutes * 60000;
        if (typeof minutes !== 'number' || !Number.isInteger(value) || value < 30000 || value > 0xffffffff)
            throw new TypeError('Expected a delay of at least 30 seconds');
        return value;
    }
    chrome.alarms = {
        onAlarm: event(listeners),
        async get(name) {
            if (arguments.length !== 1 || !validName(name)) throw new TypeError('Expected an alarm name');
            return (await request(undefined, 22, name)) ?? undefined;
        },
        async create(name, options) {
            if (arguments.length !== 2 || !validName(name) || !options || typeof options !== 'object' ||
                Array.isArray(options) || Object.keys(options).some(key => !['delayInMinutes', 'periodInMinutes'].includes(key)))
                throw new TypeError('Expected an alarm name and schedule');
            const delay = milliseconds(options.delayInMinutes);
            const period = options.periodInMinutes === undefined ? 0 : milliseconds(options.periodInMinutes);
            await request(undefined, 23, `${delay}\n${period}\n${name}`);
        }
    };
    return json => {
        const alarm = JSON.parse(json);
        for (const listener of [...listeners]) {
            try { listener(alarm); } catch {}
        }
    };
}

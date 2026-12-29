request => {
    const encoder = new TextEncoder();
    const size = value => encoder.encode(value).length;
    function line(text, limit) {
        return typeof text === 'string' && text.length <= limit && text.trim() && !/\p{Cc}/u.test(text) && size(text) <= limit;
    }
    chrome.notifications = {
        async create(options) {
            if (arguments.length !== 1 || !options || options.type !== 'basic' ||
                Object.keys(options).some(key => !['type', 'title', 'message', 'iconUrl'].includes(key)))
                throw new TypeError('Expected one basic notification');
            const {title, message, iconUrl} = options;
            if (!line(title, 128) || !line(message, 1024) || !line(iconUrl, 4096) ||
                !iconUrl.startsWith(chrome.runtime.getURL('')) || /[#?\\]/.test(iconUrl))
                throw new TypeError('Expected notification text and a packaged icon');
            const text = title + '\n' + message + '\n' + iconUrl;
            if (size(text) > 4096) throw new RangeError('Notification too large');
            return request(undefined, 20, text);
        }
    };
}

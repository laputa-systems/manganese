(async () => {
    if (!isSecureContext || location.hostname !== '127.0.0.1') throw new Error('expected secure loopback origin');
    const subtle = crypto.subtle, text = new TextEncoder(), out = {};
    const hex = data => Array.from(new Uint8Array(data), n => n.toString(16).padStart(2, '0')).join('');
    const capture = async (name, fn) => { try { out[name] = String(await fn()); } catch (error) { out[name] = error.name; } };
    const password = text.encode('password'), salt = text.encode('salt');
    const key = await subtle.importKey('raw', password, 'PBKDF2', false, ['deriveBits']);
    for (const hash of ['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512']) {
        for (const iterations of [1, 2, 4096]) {
            await capture(`${hash}-${iterations}`, async () => hex(await subtle.deriveBits({name:'PBKDF2', hash, salt, iterations}, key, 256)));
        }
    }
    const derive = (iterations, length, base = key, saltValue = salt) => subtle.deriveBits({name:'PBKDF2', hash:'SHA-256', salt:saltValue, iterations}, base, length);
    await capture('multiblock', async () => hex(await derive(2, 520)));
    await capture('empty_salt', async () => hex(await derive(1, 128, key, new Uint8Array())));
    await capture('zero_iterations', async () => hex(await derive(0, 128)));
    await capture('zero_length', async () => hex(await derive(1, 0)));
    await capture('odd_length', async () => hex(await derive(1, 7)));
    await capture('null_length', async () => hex(await derive(1, null)));
    await capture('invalid_usage', async () => subtle.importKey('raw', password, 'PBKDF2', false, ['sign']));
    await capture('empty_usage', async () => subtle.importKey('raw', password, 'PBKDF2', false, []));
    await capture('extractable', async () => subtle.importKey('raw', password, 'PBKDF2', true, ['deriveBits']));
    const emptyKey = await subtle.importKey('raw', new Uint8Array(), 'PBKDF2', false, ['deriveBits']);
    await capture('empty_password', async () => hex(await derive(1, 128, emptyKey)));
    const deriveKey = await subtle.importKey('raw', password, 'PBKDF2', false, ['deriveKey']);
    await capture('wrong_usage', async () => hex(await derive(1, 128, deriveKey)));
    await capture('export', async () => subtle.exportKey('raw', key));
    return out;
})()

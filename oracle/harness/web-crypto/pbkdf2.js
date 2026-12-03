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
    for (const hash of ['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512']) {
        const source = {name:'PBKDF2', hash, salt, iterations:2};
        for (const algorithm of ['AES-GCM', 'AES-CBC']) {
            for (const length of [128, 256]) {
                await capture(`key-${hash}-${algorithm}-${length}`, async () => {
                    const derived = await subtle.deriveKey(source, deriveKey, {name:algorithm, length}, true, ['encrypt']);
                    return hex(await subtle.exportKey('raw', derived));
                });
            }
        }
        for (const target of ['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512']) {
            await capture(`key-${hash}-HMAC-${target}`, async () => {
                const derived = await subtle.deriveKey(source, deriveKey, {name:'HMAC', hash:target}, true, ['sign']);
                return hex(await subtle.exportKey('raw', derived));
            });
        }
    }
    const source = {name:'PBKDF2', hash:'SHA-1', salt, iterations:2};
    for (const length of [0, 7, 8, 9, 128]) {
        await capture(`key-hmac-length-${length}`, async () => {
            const derived = await subtle.deriveKey(source, deriveKey, {name:'HMAC', hash:'SHA-256', length}, true, ['sign']);
            return hex(await subtle.exportKey('raw', derived));
        });
    }
    await capture('key-wrong-usage', async () => subtle.deriveKey(source, key, {name:'AES-GCM', length:128}, true, ['encrypt']));
    await capture('key-invalid-usage', async () => subtle.deriveKey(source, deriveKey, {name:'AES-GCM', length:128}, true, ['sign']));
    await capture('key-empty-usage', async () => subtle.deriveKey(source, deriveKey, {name:'AES-GCM', length:128}, true, []));
    await capture('key-invalid-length', async () => subtle.deriveKey(source, deriveKey, {name:'AES-GCM', length:64}, true, ['encrypt']));
    for (const algorithm of ['AES-GCM', 'AES-CBC']) {
        await capture(`key-${algorithm}-192`, async () => {
            const derived = await subtle.deriveKey(source, deriveKey, {name:algorithm, length:192}, true, ['encrypt']);
            return hex(await subtle.exportKey('raw', derived));
        });
    }
    await capture('key-nonextractable', async () => {
        const derived = await subtle.deriveKey(source, deriveKey, {name:'HMAC', hash:'SHA-1', length:128}, false, ['sign']);
        return subtle.exportKey('raw', derived);
    });
    await capture('key-hmac-sha1-alg', async () => {
        const derived = await subtle.deriveKey(source, deriveKey, {name:'HMAC', hash:'SHA-1', length:128}, true, ['sign']);
        return (await subtle.exportKey('jwk', derived)).alg;
    });
    await capture('key-aes-gcm-encrypt', async () => {
        const derived = await subtle.deriveKey(source, deriveKey, {name:'AES-GCM', length:128}, false, ['encrypt']);
        return hex(await subtle.encrypt({name:'AES-GCM', iv:new Uint8Array(12)}, derived, text.encode('message')));
    });
    await capture('key-aes-cbc-encrypt', async () => {
        const derived = await subtle.deriveKey(source, deriveKey, {name:'AES-CBC', length:128}, false, ['encrypt']);
        return hex(await subtle.encrypt({name:'AES-CBC', iv:new Uint8Array(16)}, derived, text.encode('message')));
    });
    await capture('key-hmac-sha1-sign', async () => {
        const derived = await subtle.deriveKey(source, deriveKey, {name:'HMAC', hash:'SHA-1', length:128}, false, ['sign']);
        return hex(await subtle.sign('HMAC', derived, text.encode('message')));
    });
    return out;
})()

(async () => {
    if (!isSecureContext || location.hostname !== '127.0.0.1') throw new Error('expected secure loopback origin');
    const s = crypto.subtle, out = {};
    const hex = data => Array.from(new Uint8Array(data), n => n.toString(16).padStart(2, '0')).join('');
    const capture = async (name, fn) => { try { out[name] = String(await fn()); } catch (error) { out[name] = error.name; } };
    const iv = new Uint8Array(16);
    for (const bits of [128, 192, 256]) {
        await capture(`import${bits}`, async () => (await s.importKey('raw', new Uint8Array(bits / 8), 'AES-CBC', true, ['encrypt', 'decrypt'])).algorithm.length);
        await capture(`generate${bits}`, async () => (await s.generateKey({name:'AES-CBC', length:bits}, true, ['encrypt', 'decrypt'])).algorithm.length);
        await capture(`cipher${bits}`, async () => { const key = await s.importKey('raw', new Uint8Array(bits / 8), 'AES-CBC', true, ['encrypt', 'decrypt']); return hex(await s.encrypt({name:'AES-CBC', iv}, key, new Uint8Array(16))); });
    }
    const key = await s.importKey('raw', new Uint8Array(16), 'AES-CBC', true, ['encrypt', 'decrypt']);
    const cipher = await s.encrypt({name:'AES-CBC', iv}, key, new Uint8Array(16));
    await capture('decrypt', async () => hex(await s.decrypt({name:'AES-CBC', iv}, key, cipher)));
    await capture('empty', async () => hex(await s.encrypt({name:'AES-CBC', iv}, key, new Uint8Array())));
    await capture('bad_iv_encrypt', async () => s.encrypt({name:'AES-CBC', iv:new Uint8Array(15)}, key, new Uint8Array()));
    await capture('bad_iv_decrypt', async () => s.decrypt({name:'AES-CBC', iv:new Uint8Array(17)}, key, cipher));
    await capture('empty_cipher', async () => s.decrypt({name:'AES-CBC', iv}, key, new Uint8Array()));
    await capture('short_cipher', async () => s.decrypt({name:'AES-CBC', iv}, key, new Uint8Array(31)));
    const broken = new Uint8Array(cipher.slice(0)); broken[15] ^= 1;
    await capture('bad_padding', async () => s.decrypt({name:'AES-CBC', iv}, key, broken));
    await capture('bad_key_length', async () => s.importKey('raw', new Uint8Array(15), 'AES-CBC', true, ['encrypt']));
    await capture('bad_usage', async () => s.importKey('raw', new Uint8Array(16), 'AES-CBC', true, ['sign']));
    await capture('empty_usage', async () => s.importKey('raw', new Uint8Array(16), 'AES-CBC', true, []));
    const jwk = {kty:'oct', k:'AAAAAAAAAAAAAAAAAAAAAA', alg:'A128CBC', key_ops:['encrypt'], ext:true};
    await capture('jwk_export', async () => JSON.stringify(await s.exportKey('jwk', await s.importKey('jwk', jwk, 'AES-CBC', true, ['encrypt']))));
    await capture('jwk_bad_alg', async () => s.importKey('jwk', {...jwk, alg:'A128GCM'}, 'AES-CBC', true, ['encrypt']));
    await capture('jwk_bad_ops', async () => s.importKey('jwk', {...jwk, key_ops:['decrypt']}, 'AES-CBC', true, ['encrypt']));
    await capture('jwk_bad_ext', async () => s.importKey('jwk', {...jwk, ext:false}, 'AES-CBC', true, ['encrypt']));
    const hidden = await s.generateKey({name:'AES-CBC', length:256}, false, ['decrypt']);
    await capture('hidden_export', async () => s.exportKey('jwk', hidden));
    await capture('wrong_usage', async () => s.encrypt({name:'AES-CBC', iv}, hidden, new Uint8Array()));
    return out;
})()

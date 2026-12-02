(async () => {
    if (!isSecureContext || location.hostname !== '127.0.0.1') throw new Error('expected secure loopback origin');
    const subtle = crypto.subtle;
    const hex = data => Array.from(new Uint8Array(data), n => n.toString(16).padStart(2, '0')).join('');
    const text = new TextEncoder();
    const result = {};
    for (const bits of [256, 384, 512]) {
        result[`sha${bits}`] = hex(await subtle.digest(`SHA-${bits}`, text.encode('abc')));
    }
    const hmac = await subtle.importKey('raw', new Uint8Array(20).fill(0x0b), {name: 'HMAC', hash: 'SHA-256'}, false, ['sign', 'verify']);
    const signature = await subtle.sign('HMAC', hmac, text.encode('Hi There'));
    result.hmac = hex(signature);
    result.hmac_verify = String(await subtle.verify('HMAC', hmac, signature, text.encode('Hi There')));
    result.hmac_reject = String(await subtle.verify('HMAC', hmac, signature, text.encode('wrong')));
    const iv = new Uint8Array(12);
    for (const bits of [128, 256]) {
        const key = await subtle.importKey('raw', new Uint8Array(bits / 8), 'AES-GCM', false, ['encrypt', 'decrypt']);
        const params = {name: 'AES-GCM', iv, tagLength: 128};
        const cipher = await subtle.encrypt(params, key, new Uint8Array(16));
        result[`aes${bits}`] = hex(cipher);
        result[`aes${bits}_decrypt`] = hex(await subtle.decrypt(params, key, cipher));
        const altered = new Uint8Array(cipher.slice(0));
        altered[0] ^= 1;
        try {
            await subtle.decrypt(params, key, altered);
            result[`aes${bits}_tamper`] = 'unexpected';
        } catch (error) {
            result[`aes${bits}_tamper`] = error.name;
        }
        if (bits === 256) {
            const aadParams = {name: 'AES-GCM', iv, additionalData: text.encode('header'), tagLength: 128};
            const aadCipher = await subtle.encrypt(aadParams, key, text.encode('message'));
            result.aes_aad = hex(aadCipher);
            result.aes_aad_decrypt = hex(await subtle.decrypt(aadParams, key, aadCipher));
        }
    }
    const hkdf = await subtle.importKey('raw', new Uint8Array(22).fill(0x0b), 'HKDF', false, ['deriveBits']);
    result.hkdf = hex(await subtle.deriveBits({name: 'HKDF', hash: 'SHA-256', salt: Uint8Array.from({length: 13}, (_, i) => i), info: Uint8Array.from({length: 10}, (_, i) => 0xf0 + i)}, hkdf, 336));
    return result;
})()

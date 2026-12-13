async (cases) => {
    if (!isSecureContext) throw new Error('fixture requires a secure origin');
    const subtle = crypto.subtle;
    const bytes = (input) => Uint8Array.from(input);
    const array = (input) => Array.from(new Uint8Array(input));
    const observe = async ({name, operation, key, input, iv, aad, tag, hash, bits, target}) => {
        if (operation === 'uuid') {
            const uuid = crypto.randomUUID();
            return /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(uuid);
        }
        if (operation === 'derive_bits' || operation === 'derive_key') {
            const params = {name, hash, salt: bytes(aad), info: bytes(input), iterations: 2};
            const usage = operation === 'derive_bits' ? 'deriveBits' : 'deriveKey';
            const base = await subtle.importKey('raw', bytes(key), name, false, [usage]);
            if (operation === 'derive_bits') return array(await subtle.deriveBits(params, base, bits));
            const algorithm = {name: target, hash};
            if (bits !== null) algorithm.length = bits;
            const targetUsage = target === 'HMAC' ? 'sign' : target === 'AES-KW' ? 'wrapKey' : 'encrypt';
            const derived = await subtle.deriveKey(params, base, algorithm, true, [targetUsage]);
            return array(await subtle.exportKey('raw', derived));
        }

        const algorithm = {name, iv: bytes(iv), additionalData: bytes(aad), tagLength: tag};
        if (operation === 'wrap') {
            const wrapping = await subtle.importKey('raw', bytes(key), name, true, ['wrapKey', 'unwrapKey']);
            const targetAlgorithm = {name: 'HMAC', hash: 'SHA-256'};
            const targetKey = await subtle.importKey('raw', bytes(input), targetAlgorithm, true, ['sign']);
            const wrapped = await subtle.wrapKey('raw', targetKey, wrapping, algorithm);
            const imported = await subtle.unwrapKey('raw', wrapped, wrapping, algorithm, targetAlgorithm, true, ['sign']);
            return [array(wrapped), array(await subtle.exportKey('raw', imported))];
        }
        const cipher = await subtle.importKey('raw', bytes(key), name, true, ['encrypt', 'decrypt']);
        if (operation === 'decrypt') return array(await subtle.decrypt(algorithm, cipher, bytes(input)));
        const encrypted = await subtle.encrypt(algorithm, cipher, bytes(input));
        const decrypted = await subtle.decrypt(algorithm, cipher, encrypted);
        const rejected = new Uint8Array(encrypted.slice(0));
        rejected[rejected.length - 1] ^= 1;
        let tampered;
        try {
            await subtle.decrypt(algorithm, cipher, rejected);
            tampered = true;
        } catch (error) {
            if (error.name !== 'OperationError') throw error;
            tampered = false;
        }
        return [array(encrypted), array(decrypted), tampered];
    };
    return Promise.all(cases.map(async (test) => {
        try {
            return {ok: await observe(test)};
        } catch (error) {
            return {error: error.name};
        }
    }));
}

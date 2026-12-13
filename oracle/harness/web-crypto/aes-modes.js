async (cases) => {
    if (!isSecureContext) throw new Error('fixture requires a secure origin');
    const subtle = crypto.subtle;
    const bytes = (input) => Uint8Array.from(input);
    const array = (input) => Array.from(new Uint8Array(input));
    const observe = async (test) => {
        const {mode, operation, key, uses, input, counter, bits, extractable} = test;
        const algorithm = mode === 'AES-CTR' ? {name: mode, counter: bytes(counter), length: bits} : mode;
        if (operation === 'generate') {
            const generated = await subtle.generateKey({name: mode, length: bits}, extractable, uses);
            return [generated.algorithm.length, generated.extractable, generated.usages];
        }
        const wrappingKey = await subtle.importKey('raw', bytes(key), mode, extractable, uses);
        if (operation === 'jwk') {
            const jwk = await subtle.exportKey('jwk', wrappingKey);
            const imported = await subtle.importKey('jwk', jwk, mode, true, uses);
            return [jwk, array(await subtle.exportKey('raw', imported))];
        }
        if (operation === 'encrypt' || operation === 'decrypt') {
            return array(await subtle[operation](algorithm, wrappingKey, bytes(input)));
        }
        if (operation === 'wrapKey') {
            const target = await subtle.importKey('raw', bytes(input), {name: 'HMAC', hash: 'SHA-256'}, true, ['sign']);
            return array(await subtle.wrapKey('raw', target, wrappingKey, algorithm));
        }
        const target = await subtle.unwrapKey('raw', bytes(input), wrappingKey, algorithm, {name: 'HMAC', hash: 'SHA-256'}, true, ['sign']);
        return array(await subtle.exportKey('raw', target));
    };
    return Promise.all(cases.map(async (test) => {
        try {
            return {ok: await observe(test)};
        } catch (error) {
            return {error: error.name};
        }
    }));
}

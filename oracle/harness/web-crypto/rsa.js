async (cases, anchor) => {
    if (!isSecureContext) throw new Error('fixture requires a secure origin');
    const subtle = crypto.subtle;
    const bytes = (input) => Uint8Array.from(input);
    const array = (input) => Array.from(new Uint8Array(input));
    const fromHex = (input) => bytes(input.match(/../g).map((byte) => parseInt(byte, 16)));
    const anchorPrivate = fromHex(anchor.pkcs8);
    const anchorPublic = fromHex(anchor.spki);

    const observe = async ({name, operation, hash, exponent, input, label, salt, flag, bits, artifact, components}) => {
        const oaep = name === 'RSA-OAEP';
        const algorithm = {name, hash};
        const params = {name, label: bytes(label), saltLength: salt};
        const publicUsages = oaep ? ['encrypt', 'wrapKey'] : ['verify'];
        const privateUsages = oaep ? ['decrypt', 'unwrapKey'] : ['sign'];
        const privateKey = () => subtle.importKey('pkcs8', anchorPrivate, algorithm, true, privateUsages);
        const publicKey = () => subtle.importKey('spki', anchorPublic, algorithm, true, publicUsages);
        const targetAlgorithm = {name: 'HMAC', hash: 'SHA-256'};
        const equal = (left, right) => left.length === right.length && left.every((byte, index) => byte === right[index]);
        switch (operation) {
            case 'generate': {
                const keys = await subtle.generateKey(
                    {...algorithm, modulusLength: bits, publicExponent: bytes(exponent)}, false, [...privateUsages, ...publicUsages],
                );
                return [keys.publicKey.algorithm.modulusLength, Array.from(keys.publicKey.algorithm.publicExponent),
                    keys.publicKey.usages, keys.privateKey.usages, keys.publicKey.extractable, keys.privateKey.extractable];
            }
            case 'private_formats': {
                const key = await privateKey();
                const jwk = await subtle.exportKey('jwk', key);
                const imported = await subtle.importKey('jwk', flag ? {...jwk, qi: jwk.dp} : jwk, algorithm, true, privateUsages);
                return [jwk, array(await subtle.exportKey('pkcs8', imported))];
            }
            case 'public_formats': {
                const der = flag ? new Uint8Array([...anchorPublic, 0]) : anchorPublic;
                const key = await subtle.importKey('spki', der, algorithm, true, publicUsages);
                const jwk = await subtle.exportKey('jwk', key);
                const imported = await subtle.importKey('jwk', jwk, algorithm, true, publicUsages);
                return [jwk, array(await subtle.exportKey('spki', imported))];
            }
            case 'public_components': {
                const key = await subtle.importKey('jwk', {kty: 'RSA', ...components}, algorithm, false, publicUsages);
                return [key.algorithm.modulusLength, Array.from(key.algorithm.publicExponent)];
            }
            case 'cross_sign': {
                const pub = await publicKey();
                const valid = await subtle.verify(params, pub, bytes(artifact), bytes(input));
                const tampered = await subtle.verify(params, pub, bytes(artifact), new Uint8Array([...input, 1]));
                const output = await subtle.sign(params, await privateKey(), bytes(input));
                return {valid, tampered, artifact: array(output)};
            }
            case 'cross_encrypt':
            case 'cross_wrap': {
                const priv = await privateKey();
                const pub = await publicKey();
                const decrypt = async (options) => {
                    if (operation === 'cross_encrypt') return subtle.decrypt(options, priv, bytes(artifact));
                    const key = await subtle.unwrapKey('raw', bytes(artifact), priv, options, targetAlgorithm, true, ['sign']);
                    return subtle.exportKey('raw', key);
                };
                const valid = equal(array(await decrypt(params)), input);
                let tampered;
                try {
                    await decrypt({...params, label: new Uint8Array([...label, 1])});
                    tampered = true;
                } catch (error) {
                    if (error.name !== 'OperationError') throw error;
                    tampered = false;
                }
                let output;
                if (operation === 'cross_encrypt') {
                    output = await subtle.encrypt(params, pub, bytes(input));
                } else {
                    const target = await subtle.importKey('raw', bytes(input), targetAlgorithm, true, ['sign']);
                    output = await subtle.wrapKey('raw', target, pub, params);
                }
                return {valid, tampered, artifact: array(output)};
            }
            case 'verify':
                return subtle.verify(params, await publicKey(), bytes(input), bytes([]));
            case 'sign':
                return array(await subtle.sign(params, await privateKey(), bytes(input)));
            case 'decrypt':
                return array(await subtle.decrypt(params, await privateKey(), bytes(input)));
            case 'encrypt':
                return array(await subtle.encrypt(params, await publicKey(), bytes(input)));
            default:
                throw new Error('unknown fixture operation');
        }
    };

    return Promise.all(cases.map(async (test) => {
        try {
            return {ok: await observe(test)};
        } catch (error) {
            return {error: error.name};
        }
    }));
}

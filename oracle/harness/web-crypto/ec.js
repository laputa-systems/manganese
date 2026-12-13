async (cases) => {
    if (!isSecureContext) throw new Error('fixture requires a secure origin');
    const subtle = crypto.subtle;
    const bytes = (input) => Uint8Array.from(input);
    const array = (input) => Array.from(new Uint8Array(input));
    const observe = async ({name, curve, operation, private_der, public_raw, input, hash, bits, flag, signature}) => {
        const algorithm = {name, namedCurve: curve};
        const signing = {name, hash};
        const ecdsa = name === 'ECDSA';
        const publicUsages = ecdsa ? ['verify'] : [];
        const privateUsages = ecdsa ? ['sign'] : ['deriveKey', 'deriveBits'];
        const privateKey = () => subtle.importKey('pkcs8', bytes(private_der), algorithm, true, privateUsages);
        const publicKey = () => subtle.importKey('raw', bytes(public_raw), algorithm, true, publicUsages);
        switch (operation) {
            case 'generate': {
                const keys = await subtle.generateKey(algorithm, false, [...publicUsages, ...privateUsages]);
                let works;
                if (ecdsa) {
                    const sig = await subtle.sign(signing, keys.privateKey, bytes(input));
                    works = await subtle.verify(signing, keys.publicKey, sig, bytes(input));
                } else {
                    const params = {name, public: keys.publicKey};
                    works = (await subtle.deriveBits(params, keys.privateKey, 256)).byteLength === 32;
                }
                return [keys.publicKey.usages, keys.privateKey.usages, keys.publicKey.extractable, keys.privateKey.extractable, works];
            }
            case 'private_formats': {
                const priv = await privateKey();
                const jwk = await subtle.exportKey('jwk', priv);
                const imported = await subtle.importKey('jwk', flag ? {...jwk, x: jwk.y} : jwk, algorithm, true, privateUsages);
                return [jwk, array(await subtle.exportKey('pkcs8', imported))];
            }
            case 'public_formats': {
                const pub = await publicKey();
                const spki = array(await subtle.exportKey('spki', pub));
                if (flag) spki.push(0);
                const fromSpki = await subtle.importKey('spki', bytes(spki), algorithm, true, publicUsages);
                const jwk = await subtle.exportKey('jwk', fromSpki);
                const imported = await subtle.importKey('jwk', jwk, algorithm, true, publicUsages);
                return [spki, jwk, array(await subtle.exportKey('raw', imported))];
            }
            case 'cross_sign': {
                const pub = await publicKey();
                const msg = bytes(input);
                const valid = await subtle.verify(signing, pub, bytes(signature), msg);
                const changed = new Uint8Array([...msg, 1]);
                const tampered = await subtle.verify(signing, pub, bytes(signature), changed);
                const output = await subtle.sign(signing, await privateKey(), msg);
                return {valid, tampered, signature: array(output)};
            }
            case 'derive_bits':
                return array(await subtle.deriveBits({name, public: await publicKey()}, await privateKey(), bits));
            case 'derive_key': {
                const key = await subtle.deriveKey(
                    {name, public: await publicKey()}, await privateKey(),
                    {name: 'AES-GCM', length: bits}, true, ['encrypt'],
                );
                return array(await subtle.exportKey('raw', key));
            }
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

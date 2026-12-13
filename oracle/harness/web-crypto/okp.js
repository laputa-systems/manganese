async (cases) => {
    if (!isSecureContext) throw new Error('fixture requires a secure origin');
    const subtle = crypto.subtle;
    const bytes = (input) => Uint8Array.from(input);
    const array = (input) => Array.from(new Uint8Array(input));
    const observe = async ({algorithm, operation, private_der, public_raw, input, bits, flag}) => {
        const ed = algorithm === 'Ed25519';
        const publicUsages = ed ? ['verify'] : [];
        const privateUsages = ed ? ['sign'] : ['deriveKey', 'deriveBits'];
        const privateKey = () => subtle.importKey('pkcs8', bytes(private_der), algorithm, true, privateUsages);
        const publicKey = () => subtle.importKey('raw', bytes(public_raw), algorithm, true, publicUsages);
        switch (operation) {
            case 'generate': {
                const keys = await subtle.generateKey(algorithm, false, [...publicUsages, ...privateUsages]);
                let works;
                if (ed) {
                    const sig = await subtle.sign(algorithm, keys.privateKey, bytes(input));
                    works = await subtle.verify(algorithm, keys.publicKey, sig, bytes(input));
                } else {
                    const params = {name: algorithm, public: keys.publicKey};
                    works = (await subtle.deriveBits(params, keys.privateKey, 256)).byteLength === 32;
                }
                return [keys.publicKey.usages, keys.privateKey.usages, keys.publicKey.extractable, keys.privateKey.extractable, works];
            }
            case 'private_formats': {
                const priv = await privateKey();
                const jwk = await subtle.exportKey('jwk', priv);
                const imported = await subtle.importKey('jwk', flag ? {...jwk, x: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'} : jwk, algorithm, true, privateUsages);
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
            case 'sign':
                return array(await subtle.sign(algorithm, await privateKey(), bytes(input)));
            case 'verify':
                return subtle.verify(algorithm, await publicKey(), bytes(private_der), bytes(input));
            case 'derive_bits':
                return array(await subtle.deriveBits({name: algorithm, public: await publicKey()}, await privateKey(), bits));
            case 'derive_key': {
                const key = await subtle.deriveKey(
                    {name: algorithm, public: await publicKey()}, await privateKey(),
                    {name: 'AES-CTR', length: bits}, true, ['encrypt'],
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

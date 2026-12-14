async (cases) => {
    if (!isSecureContext) throw new Error('fixture requires a secure origin');
    const subtle = crypto.subtle;
    const run = async (steps) => {
        const keys = new Map();
        const results = [];
        const bytes = (value) => {
            if (value.ref === undefined) return Uint8Array.from(value);
            const found = results[value.ref].ok;
            const source = value.member === undefined ? found : found[value.member];
            return Uint8Array.from(source.slice(0, value.take ?? source.length).concat(value.append ?? []));
        };
        const array = (buffer) => Array.from(new Uint8Array(buffer));
        const key = (name) => keys.get(name);
        const algorithm = (input) => {
            if (typeof input === 'string') return input;
            const output = {...input};
            for (const member of ['iv', 'counter', 'additionalData', 'label', 'salt', 'info', 'context']) {
                if (output[member] !== undefined) output[member] = bytes(output[member]);
            }
            if (output.publicExponent !== undefined) output.publicExponent = bytes(output.publicExponent);
            if (output.public !== undefined) output.public = key(output.public);
            return output;
        };
        const describe = (value) => {
            const shape = {...value.algorithm};
            if (shape.hash !== undefined) shape.hash = shape.hash.name;
            if (shape.publicExponent !== undefined) shape.publicExponent = Array.from(shape.publicExponent);
            return {type: value.type, extractable: value.extractable, usages: value.usages, algorithm: shape};
        };
        const store = (name, value) => {
            if (value.privateKey !== undefined) {
                keys.set(`${name}.public`, value.publicKey);
                keys.set(`${name}.private`, value.privateKey);
                return [describe(value.publicKey), describe(value.privateKey)];
            }
            keys.set(name, value);
            return describe(value);
        };
        const data = (format, value) => {
            if (format !== 'jwk') return bytes(value);
            if (value.ref === undefined) return value;
            const members = {...results[value.ref].ok, ...value.set};
            for (const name of value.omit ?? []) delete members[name];
            return members;
        };
        const output = (value) => value instanceof ArrayBuffer ? array(value) : value;
        // Keeps the shape of a random value and drops its content.
        const redact = (value) => {
            if (Array.isArray(value)) return value.length;
            if (value === null || typeof value !== 'object') return value;
            return Object.fromEntries(Object.entries(value).map(([name, member]) =>
                ['k', 'x', 'y', 'd', 'n', 'pub', 'priv', 'ciphertext', 'sharedKey'].includes(name) && (typeof member === 'string' || Array.isArray(member))
                    ? [name, member.length] : [name, member]));
        };
        const observe = async (step) => {
            switch (step.do) {
                case 'import':
                    return store(step.as, await subtle.importKey(step.format, data(step.format, step.data),
                        algorithm(step.alg), step.extractable, step.usages));
                case 'generate':
                    return store(step.as, await subtle.generateKey(algorithm(step.alg), step.extractable, step.usages));
                case 'export':
                    return output(await subtle.exportKey(step.format, key(step.key)));
                case 'publicKey':
                    return store(step.as, await subtle.getPublicKey(key(step.key), step.usages));
                case 'digest':
                    return array(await subtle.digest(algorithm(step.alg), bytes(step.data)));
                case 'encrypt':
                case 'decrypt':
                case 'sign':
                    return array(await subtle[step.do](algorithm(step.alg), key(step.key), bytes(step.data)));
                case 'verify':
                    return subtle.verify(algorithm(step.alg), key(step.key), bytes(step.signature), bytes(step.data));
                case 'deriveBits':
                    return array(await subtle.deriveBits(algorithm(step.alg), key(step.key), step.length));
                case 'deriveKey':
                    return store(step.as, await subtle.deriveKey(algorithm(step.alg), key(step.key),
                        algorithm(step.derived), step.extractable, step.usages));
                case 'wrap':
                    return array(await subtle.wrapKey(step.format, key(step.key), key(step.wrapping), algorithm(step.alg)));
                case 'unwrap':
                    return store(step.as, await subtle.unwrapKey(step.format, bytes(step.data), key(step.unwrapping),
                        algorithm(step.alg), algorithm(step.keyAlg), step.extractable, step.usages));
                case 'encapsulateBits': {
                    const made = await subtle.encapsulateBits(algorithm(step.alg), key(step.key));
                    return {sharedKey: array(made.sharedKey), ciphertext: array(made.ciphertext)};
                }
                case 'encapsulateKey': {
                    const made = await subtle.encapsulateKey(algorithm(step.alg), key(step.key),
                        algorithm(step.shared), step.extractable, step.usages);
                    return {sharedKey: store(step.as, made.sharedKey), ciphertext: array(made.ciphertext)};
                }
                case 'decapsulateBits':
                    return array(await subtle.decapsulateBits(algorithm(step.alg), key(step.key), bytes(step.data)));
                case 'decapsulateKey':
                    return store(step.as, await subtle.decapsulateKey(algorithm(step.alg), key(step.key), bytes(step.data),
                        algorithm(step.shared), step.extractable, step.usages));
                case 'supports':
                    return SubtleCrypto.supports(step.operation, algorithm(step.alg),
                        ...(step.extra === undefined ? [] : [step.extra]));
                case 'randomValues':
                    return crypto.getRandomValues(new Uint8Array(step.length)).length;
                default:
                    throw new Error('unknown fixture step');
            }
        };
        const observations = [];
        for (const step of steps) {
            try {
                const value = await observe(step);
                results.push({ok: value});
                observations.push({ok: step.opaque ? redact(value) : value});
            } catch (error) {
                observations.push({error: error.name, message: error.message});
                break;
            }
        }
        return observations;
    };
    const observations = [];
    for (const steps of cases) observations.push(await run(steps));
    return observations;
}

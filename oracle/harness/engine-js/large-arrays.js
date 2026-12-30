(() => {
    const check = (condition, detail) => {
        if (!condition) throw new Error(detail);
    };

    const n = 4_000_000_000;
    const sparse = new Array(n);
    const prototype = [];
    prototype[123] = 'inherited';
    prototype[124] = 'hidden';
    Object.setPrototypeOf(sparse, prototype);
    sparse[124] = 'own';
    sparse.push('last');
    const copy = sparse.concat(['tail']);
    delete prototype[123];
    check(copy.length === n + 2 && !(122 in copy) && Object.hasOwn(copy, 123)
        && copy[123] === 'inherited' && copy[124] === 'own' && copy[n] === 'last'
        && copy[n + 1] === 'tail', 'sparse copy');

    const changes = new Array(300);
    const inherited = [];
    Object.setPrototypeOf(changes, inherited);
    Object.defineProperty(inherited, 1, {get() { changes[290] = 'added'; return 'first'; }});
    const result = changes.concat([]);
    check(result[1] === 'first' && result[290] === 'added', 'getter changed later elements');

    const exposed = new Array(300);
    exposed[0] = 'first';
    exposed.constructor = {
        [Symbol.species]: function() {
            return new Proxy([], {
                defineProperty(target, key, descriptor) {
                    if (key === '0') exposed[298] = 'observed';
                    return Reflect.defineProperty(target, key, descriptor);
                },
            });
        },
    };
    const constructed = exposed.concat();
    check(constructed[298] === 'observed' && constructed.length === 300, 'custom result observed later writes');

    const logged = [];
    const proxy = new Proxy([], {has(target, key) { logged.push(key); return false; }});
    const child = new Array(3);
    Object.setPrototypeOf(child, proxy);
    check(child.concat([]).length === 3 && logged.join() === '0,1,2', 'missing prototype traps');

    check(new Array(2 ** 32 - 1).join('') === '', 'empty sparse join');
    const holes = new Array(4);
    check(holes.join({toString() { holes[2] = 'next'; return ''; }}) === 'next', 'separator side effects');

    const inheritedText = new Array(5);
    check(inheritedText.join({toString() {
        const proto = [];
        proto[3] = 'late';
        Object.setPrototypeOf(inheritedText, proto);
        return '';
    }}) === 'late', 'separator changed prototype');

    let length = 7;
    const reads = [];
    const huge = new Proxy([], {
        get(_, key) {
            if (reads.length >= 9) throw new Error('unexpected array read');
            reads.push(key);
            return key === 'length' ? length : 0;
        },
    });
    check(JSON.stringify([huge]) === '[[0,0,0,0,0,0,0]]', 'small array');
    check(reads.join() === 'toJSON,length,0,1,2,3,4,5,6', 'small array access order');
    reads.length = 0;
    length = 1e40;
    let overflow = false;
    try {
        JSON.stringify([huge]);
    } catch (error) {
        if (!(error instanceof RangeError)) throw error;
        overflow = true;
    }
    check(overflow && reads.join() === 'toJSON,length', 'impossible array length');
    return 'large arrays checked';
})()

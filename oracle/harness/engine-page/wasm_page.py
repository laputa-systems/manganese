"""Wasm import, streaming and late completion fixtures for the page journey."""

# (module (import "m" "f" (func (result i32))) (export "f" (func 0)))
MODULE = bytes([
    0, 97, 115, 109, 1, 0, 0, 0,
    1, 5, 1, 96, 0, 1, 127,
    2, 7, 1, 1, 109, 1, 102, 0, 0,
    7, 5, 1, 1, 102, 0, 0,
])

CHECK = """(async () => {
    const bytes = new Uint8Array(%s);
    const imports = {m: {f: () => document.title.length}};
    const module = await WebAssembly.compile(bytes);
    const direct = await WebAssembly.instantiate(module, imports);
    const {instance} = await WebAssembly.instantiate(bytes, imports);
    const linked = await WebAssembly.instantiateStreaming(fetch('/module.wasm'), imports);
    const compiled = await WebAssembly.compileStreaming(fetch('/module.wasm'));
    const streamed = new WebAssembly.Instance(compiled, imports);
    async function failure(action) {
        try { await action(); return 'accepted'; }
        catch (e) { return e.name; }
    }
    return [direct.exports.f(), instance.exports.f(), linked.instance.exports.f(), streamed.exports.f(),
            await failure(() => WebAssembly.compile(bytes.slice(0, -1))),
            await failure(() => WebAssembly.instantiate(module, {m: {}})),
            await failure(() => WebAssembly.compileStreaming(fetch('/wrong-type'))),
            sessionStorage.getItem('late')].join('|');
})()""" % list(MODULE)

PENDING = """(async () => {
    const title = document.title;
    let outcome;
    try {
        await WebAssembly.compileStreaming(fetch('/next'));
        outcome = 'compiled';
    } catch (error) {
        outcome = error.name;
    }
    sessionStorage.setItem('late', title);
    await fetch('/callback');
    return outcome;
})()"""

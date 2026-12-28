// Adapted from LibWeb/WebExtensions/ExtensionAPI.js at Ladybird 1f8ec02e.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause. See ../engine-js/LICENSE.ladybird.
((id, manifest) => {
    const base = 'chrome-extension://' + id + '/';
    const URLConstructor = URL;
    const TypeErrorConstructor = TypeError;
    const slice = Function.call.bind(String.prototype.slice);
    const parse = JSON.parse;
    globalThis.chrome = {
        runtime: {
            id,
            getManifest() {
                return parse(manifest);
            },
            getURL(path) {
                if (typeof path !== 'string') throw new TypeErrorConstructor('Expected an extension path');
                // Absolute URLs stay beneath this extension's base, including their scheme and host.
                return new URLConstructor(base + (path[0] === '/' ? slice(path, 1) : path)).href;
            }
        }
    };
})

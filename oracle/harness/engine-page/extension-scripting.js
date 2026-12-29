// Adapted from LibWeb/WebExtensions/ExtensionAPI.js at Ladybird 1f8ec02e.
// Copyright (c) 2026-present, the Ladybird developers.
// SPDX-License-Identifier: BSD-2-Clause. See ../engine-js/LICENSE.ladybird.
request => {
    const {parse, stringify} = JSON;
    const source = Function.call.bind(Function.prototype.toString);
    chrome.scripting = {
        async executeScript(details) {
            if (arguments.length !== 1) throw new TypeError('Expected script details');
            const {target, func, files, args, world, injectImmediately} = details;
            const {tabId, frameIds, allFrames} = target;
            if (!Number.isInteger(tabId) || tabId <= 0 || tabId > 0x7fffffff ||
                (frameIds !== undefined && (!Array.isArray(frameIds) || frameIds.length !== 1 || frameIds[0] !== 0)) ||
                (allFrames !== undefined && (typeof allFrames !== 'boolean' || frameIds !== undefined)) ||
                (allFrames && (world === 'MAIN' || files === undefined)) ||
                Object.keys(target).some(k => !['tabId', 'frameIds', 'allFrames'].includes(k)) ||
                (world !== undefined && world !== 'ISOLATED' && (world !== 'MAIN' || files === undefined)) ||
                (injectImmediately !== undefined && typeof injectImmediately !== 'boolean'))
                throw new TypeError('Unsupported script target');
            let text;
            if (files !== undefined) {
                if (func !== undefined || args !== undefined || !Array.isArray(files) ||
                    files.length !== 1 || typeof files[0] !== 'string' || !files[0])
                    throw new TypeError('Expected one packaged file');
                text = files[0];
            } else {
                if (typeof func !== 'function' || (args !== undefined && !Array.isArray(args)))
                    throw new TypeError('Expected a function with serializable arguments');
                const argsJSON = stringify(args ?? []);
                text = '(' + source(func) + ').apply(undefined, JSON.parse(' + stringify(argsJSON) + '));';
            }
            const kind = files === undefined ? 1 : world === 'MAIN' ? 4 : allFrames ? 3 : 2;
            return [{frameId: 0, result: await request(tabId, kind, text)}];
        }
    };
}

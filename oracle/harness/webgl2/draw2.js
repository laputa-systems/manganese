() => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 16;
    const gl = canvas.getContext('webgl2', {antialias: false, depth: true, preserveDrawingBuffer: true});
    if (!gl) throw Error('WebGL2 unavailable');
    const debug = gl.getExtension('WEBGL_debug_renderer_info');
    const renderer = debug ? gl.getParameter(debug.UNMASKED_RENDERER_WEBGL) : '';
    if (!renderer.includes('ANGLE') || !renderer.includes('SwiftShader')) throw Error(renderer);
    gl.disable(gl.DITHER);
    const modes = [gl.POINTS, gl.LINES, gl.LINE_STRIP, gl.LINE_LOOP, gl.TRIANGLES, gl.TRIANGLE_STRIP, gl.TRIANGLE_FAN];
    const validUniformSpec = spec => {
        if (!spec) return true;
        for (const entry of spec.split(';')) {
            if (!entry) continue;
            const equal = entry.split('=');
            if (equal.length !== 2) return false;
            const [lhs, rhs] = equal;
            const colon = lhs.split(':');
            if (colon.length !== 2) return false;
            const [kind, name] = colon;
            if (!name) return false;
            const counts = {f1:1, f2:2, f3:3, f4:4, i1:1, i2:2, i3:3, i4:4, m2:4};
            if (!(kind in counts)) return false;
            if (rhs.split(',').length !== counts[kind]) return false;
        }
        return true;
    };
    const subnormalBuffer = new ArrayBuffer(4);
    const subnormalView = new DataView(subnormalBuffer);
    const isSubnormalFloat = value => {
        const f = Math.fround(value);
        if (!Number.isFinite(f) || f === 0) return false;
        subnormalView.setFloat32(0, f, true);
        const bits = subnormalView.getUint32(0, true);
        return (bits & 0x7f800000) === 0 && (bits & 0x007fffff) !== 0;
    };
    const activeUniformTypes = program => {
        const types = new Map();
        const count = gl.getProgramParameter(program, gl.ACTIVE_UNIFORMS);
        for (let i = 0; i < count; i++) {
            const info = gl.getActiveUniform(program, i);
            if (info) types.set(info.name, info.type);
        }
        return types;
    };
    const floatUniformTypes = new Map([
        [gl.FLOAT, 1], [gl.FLOAT_VEC2, 2], [gl.FLOAT_VEC3, 3], [gl.FLOAT_VEC4, 4],
        [gl.BOOL, 1], [gl.BOOL_VEC2, 2], [gl.BOOL_VEC3, 3], [gl.BOOL_VEC4, 4],
    ]);
    const intUniformTypes = new Map([
        [gl.INT, 1], [gl.INT_VEC2, 2], [gl.INT_VEC3, 3], [gl.INT_VEC4, 4],
        [gl.BOOL, 1], [gl.BOOL_VEC2, 2], [gl.BOOL_VEC3, 3], [gl.BOOL_VEC4, 4],
        [gl.SAMPLER_2D, 1], [gl.SAMPLER_CUBE, 1],
    ]);
    const uniformCounts = {f1: 1, f2: 2, f3: 3, f4: 4, i1: 1, i2: 2, i3: 3, i4: 4, m2: 4};
    const applyUniforms = (program, spec) => {
        if (!spec) return true;
        const active = activeUniformTypes(program);
        for (const entry of spec.split(';')) {
            if (!entry) continue;
            const [lhs, rhs] = entry.split('=');
            const [kind, name] = lhs.split(':');
            const vals = rhs.split(',').map(Number);
            const isFloat = kind[0] === 'f' || kind === 'm2';
            if (isFloat && vals.some(isSubnormalFloat)) return false;
            if (!active.has(name)) continue;
            const activeType = active.get(name);
            if (kind === 'm2') {
                if (activeType !== gl.FLOAT_MAT2 || vals.length !== 4) return false;
            } else if (kind[0] === 'f') {
                if (floatUniformTypes.get(activeType) !== uniformCounts[kind]) return false;
            } else {
                if (intUniformTypes.get(activeType) !== uniformCounts[kind]) return false;
                if ((activeType === gl.SAMPLER_2D || activeType === gl.SAMPLER_CUBE)
                    && ((vals[0] | 0) < 0 || (vals[0] | 0) >= 64)) return false;
            }
            const loc = gl.getUniformLocation(program, name);
            if (!loc) continue;
            if (kind === 'f1') gl.uniform1f(loc, vals[0]);
            else if (kind === 'f2') gl.uniform2f(loc, vals[0], vals[1]);
            else if (kind === 'f3') gl.uniform3f(loc, vals[0], vals[1], vals[2]);
            else if (kind === 'f4') gl.uniform4f(loc, vals[0], vals[1], vals[2], vals[3]);
            else if (kind === 'i1') gl.uniform1i(loc, vals[0] | 0);
            else if (kind === 'i2') gl.uniform2i(loc, vals[0] | 0, vals[1] | 0);
            else if (kind === 'i3') gl.uniform3i(loc, vals[0] | 0, vals[1] | 0, vals[2] | 0);
            else if (kind === 'i4') gl.uniform4i(loc, vals[0] | 0, vals[1] | 0, vals[2] | 0, vals[3] | 0);
            else if (kind === 'm2') gl.uniformMatrix2fv(loc, false, vals);
        }
        return true;
    };
    window.draw2 = data => {
        if (!Array.isArray(data) || data.length < 17) return [0];
        for (const v of data) if (!Number.isInteger(v) || v < 0 || v > 255) return [0];
        const bytes = new Uint8Array(data);
        let p = 0;
        const need = n => {
            if (p + n > bytes.length) throw Error('short request');
        };
        const take = () => {
            need(1);
            return bytes[p++];
        };
        const u16 = () => {
            need(2);
            const value = bytes[p] | (bytes[p + 1] << 8);
            p += 2;
            return value;
        };
        const text = n => {
            need(n);
            const slice = bytes.slice(p, p + n);
            p += n;
            for (const b of slice) if (b > 127) throw Error('non-ASCII text');
            return String.fromCharCode(...slice);
        };
        let parsed;
        try {
            p = 0;
            if (take() !== 1) return [0];
            const rx = take(), ry = take(), rw = take(), rh = take();
            const clear = [take(), take(), take(), take()];
            const instances = take();
            const topology = take();
            const vertexCount = take();
            const indexCount = take();
            const indexType = take();
            const attrCount = take();
            if (!rw || !rh || rx + rw > 16 || ry + rh > 16) return [0];
            if (topology > 6 || indexType > 1 || attrCount > 8) return [0];
            if (indexCount === 0 && indexType !== 0) return [0];
            const attrs = [];
            const locations = new Set();
            for (let i = 0; i < attrCount; i++) {
                const location = take(), size = take(), stride = take(), offset = take(), divisor = take();
                if (location >= 16 || locations.has(location) || size < 1 || size > 4) return [0];
                if (offset % 4 !== 0 || stride > 64 || (stride !== 0 && (stride < 4 || stride % 4 !== 0))) return [0];
                locations.add(location);
                attrs.push({location, size, stride, offset, divisor});
            }
            const bufferLength = u16();
            need(bufferLength);
            const buffer = bytes.slice(p, p + bufferLength);
            p += bufferLength;
            const uniformLength = u16();
            const uniformSpec = text(uniformLength);
            const vertexLength = u16();
            const vertexSource = text(vertexLength);
            const fragmentLength = u16();
            const fragmentSource = text(fragmentLength);
            const indices = [];
            for (let i = 0; i < indexCount; i++) {
                const index = indexType === 0 ? take() : u16();
                indices.push(index);
            }
            if (p !== bytes.length) return [0];
            parsed = {
                rx, ry, rw, rh, clear, instances, topology, vertexCount, indexCount, indexType,
                attrs, buffer, uniformSpec, vertexSource, fragmentSource, indices,
            };
        } catch (_error) {
            return [0];
        }
        if (!validUniformSpec(parsed.uniformSpec)) return [0];
        const program = gl.createProgram();
        const shaders = [];
        let ok = true;
        for (const [type, source] of [[gl.VERTEX_SHADER, parsed.vertexSource], [gl.FRAGMENT_SHADER, parsed.fragmentSource]]) {
            const shader = gl.createShader(type);
            gl.shaderSource(shader, source);
            gl.compileShader(shader);
            shaders.push(shader);
            if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) ok = false;
            gl.attachShader(program, shader);
        }
        if (ok) {
            gl.linkProgram(program);
            if (!gl.getProgramParameter(program, gl.LINK_STATUS)) ok = false;
        }
        if (!ok) {
            for (const shader of shaders) gl.deleteShader(shader);
            gl.deleteProgram(program);
            gl.getError();
            return [0];
        }
        gl.disable(gl.SCISSOR_TEST);
        gl.disable(gl.BLEND);
        gl.disable(gl.DEPTH_TEST);
        gl.disable(gl.CULL_FACE);
        gl.disable(gl.STENCIL_TEST);
        gl.disable(gl.DITHER);
        gl.depthRange(0, 1);
        gl.depthMask(true);
        gl.colorMask(true, true, true, true);
        gl.depthFunc(gl.LESS);
        gl.useProgram(program);
        if (!applyUniforms(program, parsed.uniformSpec)) {
            for (const shader of shaders) gl.deleteShader(shader);
            gl.deleteProgram(program);
            return [0];
        }
        gl.clearColor(parsed.clear[0] / 255, parsed.clear[1] / 255, parsed.clear[2] / 255, parsed.clear[3] / 255);
        gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
        const vao = gl.createVertexArray();
        gl.bindVertexArray(vao);
        const vbo = gl.createBuffer();
        gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
        let needed = parsed.buffer.length;
        if (parsed.instances > 0) {
            let maxVertexRow = -1;
            if (parsed.indexCount > 0) {
                const restart = parsed.indexType === 0 ? 255 : 65535;
                for (const index of parsed.indices) {
                    if (index !== restart && index > maxVertexRow) maxVertexRow = index;
                }
            } else if (parsed.vertexCount > 0) {
                maxVertexRow = parsed.vertexCount - 1;
            }
            for (const attr of parsed.attrs) {
                const stride = attr.stride === 0 ? attr.size * 4 : attr.stride;
                const row = attr.divisor > 0 ? Math.floor((parsed.instances - 1) / attr.divisor) : maxVertexRow;
                if (row >= 0) {
                    const end = row * stride + attr.offset + attr.size * 4;
                    if (end > needed) needed = end;
                }
            }
        }
        let bufferBytes = new Uint8Array(parsed.buffer);
        if (needed > bufferBytes.length) {
            const padded = new Uint8Array(needed);
            padded.set(bufferBytes);
            bufferBytes = padded;
        }
        gl.bufferData(gl.ARRAY_BUFFER, bufferBytes, gl.STREAM_DRAW);
        for (const attr of parsed.attrs) {
            gl.enableVertexAttribArray(attr.location);
            gl.vertexAttribPointer(attr.location, attr.size, gl.FLOAT, false, attr.stride, attr.offset);
            if (attr.divisor) gl.vertexAttribDivisor(attr.location, attr.divisor);
        }
        let ebo = null;
        const cleanup = () => {
            gl.bindVertexArray(null);
            gl.deleteVertexArray(vao);
            gl.deleteBuffer(vbo);
            if (ebo) gl.deleteBuffer(ebo);
            for (const shader of shaders) gl.deleteShader(shader);
            gl.deleteProgram(program);
        };
        if (gl.getError() !== 0) {
            cleanup();
            return [0];
        }
        if (parsed.indexCount > 0) {
            ebo = gl.createBuffer();
            gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ebo);
            const indices = parsed.indexType === 0 ? new Uint8Array(parsed.indices) : new Uint16Array(parsed.indices);
            gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, indices, gl.STREAM_DRAW);
            gl.drawElementsInstanced(modes[parsed.topology], parsed.indexCount,
                parsed.indexType === 0 ? gl.UNSIGNED_BYTE : gl.UNSIGNED_SHORT, 0, parsed.instances);
        } else {
            gl.drawArraysInstanced(modes[parsed.topology], 0, parsed.vertexCount, parsed.instances);
        }
        const drawError = gl.getError();
        if (drawError) {
            cleanup();
            return [0];
        }
        const out = new Uint8Array(parsed.rw * parsed.rh * 4);
        gl.readPixels(parsed.rx, parsed.ry, parsed.rw, parsed.rh, gl.RGBA, gl.UNSIGNED_BYTE, out);
        const error = gl.getError();
        cleanup();
        if (error || gl.isContextLost()) throw Error('WebGL error ' + error);
        return [1, ...out];
    };
    window.release = () => gl.getExtension('WEBGL_lose_context').loseContext();
    return renderer;
}

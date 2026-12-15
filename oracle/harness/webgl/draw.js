(basicVertex, basicFragment, transform, modulate, dualFragment, controlFragment, perspectiveVertex) => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 16;
    const gl = canvas.getContext('webgl', {antialias: false, depth: true, preserveDrawingBuffer: true});
    if (!gl) throw Error('WebGL1 unavailable');
    const renderer = gl.getParameter(gl.getExtension('WEBGL_debug_renderer_info').UNMASKED_RENDERER_WEBGL);
    if (!renderer.includes('ANGLE') || !renderer.includes('SwiftShader')) throw Error(renderer);
    function link(vertex, fragment) {
        const program = gl.createProgram();
        for (const [stage, source] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]]) {
            const shader = gl.createShader(stage);
            gl.shaderSource(shader, source);
            gl.compileShader(shader);
            if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(shader));
            gl.attachShader(program, shader);
        }
        gl.bindAttribLocation(program, 0, 'position');
        gl.bindAttribLocation(program, 1, 'texcoord');
        gl.linkProgram(program);
        if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw Error(gl.getProgramInfoLog(program));
        gl.useProgram(program);
        gl.uniform1i(gl.getUniformLocation(program, 'image'), 0);
        return program;
    }
    const perspective = link(perspectiveVertex, basicFragment);
    const control = link(basicVertex, controlFragment);
    const basic = link(basicVertex, basicFragment);
    const dual = link(basicVertex, dualFragment);
    gl.uniform1i(gl.getUniformLocation(dual, 'detail'), 1);
    const rotated = link(transform, modulate);
    gl.uniformMatrix4fv(gl.getUniformLocation(rotated, 'transform'), false,
        [0,1,0,0, -1,0,0,0, 0,0,1,0, 0,0,0,1]);
    gl.uniform4f(gl.getUniformLocation(rotated, 'probe'), -1, 1+1/8192, 1, 1-1/8192);
    const tint = gl.getUniformLocation(rotated, 'tint');
    gl.disable(gl.DITHER);
    if (!gl.getParameter(gl.DEPTH_BITS)) throw Error('missing depth buffer');
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer());
    for (const [index, offset] of [[0, 0], [1, 8]]) {
        gl.enableVertexAttribArray(index);
        gl.vertexAttribPointer(index, 2, gl.FLOAT, false, 16, offset);
    }
    const target = gl.TEXTURE_2D;
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(target, gl.createTexture());
    for (const filter of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER])
        gl.texParameteri(target, filter, gl.LINEAR);
    gl.texParameteri(target, gl.TEXTURE_WRAP_S, gl.REPEAT);
    gl.texParameteri(target, gl.TEXTURE_WRAP_T, gl.MIRRORED_REPEAT);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(target, gl.createTexture());
    for (const filter of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER])
        gl.texParameteri(target, filter, gl.NEAREST);
    for (const wrap of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T])
        gl.texParameteri(target, wrap, gl.CLAMP_TO_EDGE);
    window.draw = data => {
        if (data[0] === 251) {
            if (data.slice(1).some(x => x > 127)) return [0];
            const parts = String.fromCharCode(...data.slice(1)).split('\0');
            if (parts.length !== 2 && parts.length !== 3) return [0];
            const [vsSrc, fsSrc, uniSpec = ''] = parts;
            const program = gl.createProgram();
            const statuses = [];
            for (const [type, src] of [[gl.VERTEX_SHADER, vsSrc], [gl.FRAGMENT_SHADER, fsSrc]]) {
                const shader = gl.createShader(type);
                gl.shaderSource(shader, src);
                gl.compileShader(shader);
                statuses.push(+gl.getShaderParameter(shader, gl.COMPILE_STATUS));
                gl.attachShader(program, shader);
                gl.deleteShader(shader);
            }
            gl.bindAttribLocation(program, 0, 'position');
            gl.bindAttribLocation(program, 1, 'texcoord');
            gl.linkProgram(program);
            statuses.push(+gl.getProgramParameter(program, gl.LINK_STATUS));
            if (statuses[0] && statuses[1] && statuses[2]) {
                gl.disable(gl.SCISSOR_TEST);
                gl.disable(gl.BLEND);
                gl.disable(gl.DEPTH_TEST);
                gl.depthRange(0, 1);
                gl.depthMask(true);
                gl.colorMask(true, true, true, true);
                gl.clearColor(0, 0, 0, 0);
                gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
                gl.activeTexture(gl.TEXTURE0);
                gl.texImage2D(target, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array([255, 128, 64, 255]));
                gl.useProgram(program);
                const imgLoc = gl.getUniformLocation(program, 'image');
                if (imgLoc) gl.uniform1i(imgLoc, 0);
                if (uniSpec) {
                    for (const entry of uniSpec.split(';')) {
                        if (!entry) continue;
                        const [lhs, rhs] = entry.split('=');
                        const [kind, name] = lhs.split(':');
                        const vals = rhs.split(',').map(Number);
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
                }
                const quad = new Float32Array([
                    -1, -1, 0, 0,  1, -1, 1, 0,  -1, 1, 0, 1,
                     1,  1, 1, 1, -1,  1, 0, 1,   1,-1, 1, 0,
                ]);
                gl.bufferData(gl.ARRAY_BUFFER, quad, gl.STREAM_DRAW);
                gl.drawArrays(gl.TRIANGLES, 0, 6);
                const out = new Uint8Array(16 * 16 * 4);
                gl.readPixels(0, 0, 16, 16, gl.RGBA, gl.UNSIGNED_BYTE, out);
                gl.deleteProgram(program);
                const err = gl.getError();
                if (err || gl.isContextLost()) throw Error('WebGL error ' + err);
                return [...statuses, ...out];
            }
            gl.deleteProgram(program);
            gl.getError();
            return statuses;
        }
        if (data[0] === 255 || data[0] === 252) {
            const exact = data[0] === 252;
            if (data.slice(1).some(x => x > 127)) return [0];
            const sources = String.fromCharCode(...data.slice(1)).split('\0');
            if (sources.length !== 2) return [0];
            const program = gl.createProgram();
            const result = [];
            const encoder = new TextEncoder();
            function report(status, log) {
                result.push(+status);
                if (exact) {
                    const code = gl.getError();
                    const bytes = encoder.encode(log ?? '');
                    result.push(code >> 8, code & 255, ...bytes, 0);
                } else {
                    result.push(+!!log);
                }
            }
            for (const type of [gl.VERTEX_SHADER, gl.FRAGMENT_SHADER]) {
                const shader = gl.createShader(type);
                gl.shaderSource(shader, sources.shift());
                gl.compileShader(shader);
                report(gl.getShaderParameter(shader, gl.COMPILE_STATUS), gl.getShaderInfoLog(shader));
                gl.attachShader(program, shader);
                gl.deleteShader(shader);
            }
            gl.linkProgram(program);
            report(gl.getProgramParameter(program, gl.LINK_STATUS), gl.getProgramInfoLog(program));
            gl.deleteProgram(program);
            return result;
        }
        const extended = data[0] === 253;
        if (extended) data = data.slice(1);
        const projected = data[0] === 254;
        if (projected) data = data.slice(1);
        const [flags,h,x,y,rw,rh] = data;
        const w = flags & 15;
        const indexed = flags & 16;
        const width = indexed ? 16 : 7;
        const stride = width + (extended ? 7 : 0);
        const equations = [gl.FUNC_ADD,gl.FUNC_SUBTRACT,gl.FUNC_REVERSE_SUBTRACT];
        const factors = [gl.ZERO,gl.ONE,gl.SRC_COLOR,gl.ONE_MINUS_SRC_COLOR,gl.DST_COLOR,gl.ONE_MINUS_DST_COLOR,
            gl.SRC_ALPHA,gl.ONE_MINUS_SRC_ALPHA,gl.DST_ALPHA,gl.ONE_MINUS_DST_ALPHA,gl.CONSTANT_COLOR,
            gl.ONE_MINUS_CONSTANT_COLOR,gl.CONSTANT_ALPHA,gl.ONE_MINUS_CONSTANT_ALPHA,gl.SRC_ALPHA_SATURATE];
        const depth = [gl.NEVER,gl.LESS,gl.EQUAL,gl.LEQUAL,gl.GREATER,gl.NOTEQUAL,gl.GEQUAL,gl.ALWAYS];
        if (projected && (flags & 160)) return [0];
        const flow = (flags & 160) === 160;
        const state = flags & 64;
        const start = 10 + 4*w*h;
        if (data.length < 10 || !w || !h || w > 8 || h > 8 || !rw || !rh ||
            x+rw > 16 || y+rh > 16 || data.length < start || (data.length-start)%stride) return [0];
        for (let i=start; i<data.length; i+=stride) {
            if (extended) {
                for (const offset of [i+width,i+width+3]) {
                    const [op,s,d] = data.slice(offset,offset+3);
                    if (op > 2 || s > 14 || d > 13 ||
                        (s >= 10 && s <= 13 && d >= 10 && (s>>1) !== (d>>1))) return [0];
                }
            }
            if (data[i] > (state ? 127 : 3)) return [0];
            if (indexed && (data[i+1] > 13 || data.slice(i+10,i+16).some(v => v >= 4))) return [0];
            if (data.slice(i+(indexed ? 2 : 1),i+(indexed ? 10 : 7)).some(v => v > 16)) return [0];
        }
        gl.disable(gl.SCISSOR_TEST);
        gl.disable(gl.BLEND);
        gl.disable(gl.DEPTH_TEST);
        gl.depthRange(0,1);
        gl.depthMask(true);
        gl.colorMask(true,true,true,true);
        gl.depthFunc(gl.LESS);
        gl.blendEquation(gl.FUNC_ADD);
        gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
        gl.blendColor(...data.slice(6,10).map(v => v/256));
        gl.useProgram(projected ? perspective : flow ? control : flags & 128 ? rotated : flags & 32 ? dual : basic);
        if (!flow && flags & 128) gl.uniform4fv(tint, data.slice(6,10).map(v => v/256));
        gl.clearColor(...data.slice(6,10).map(v => v/255));
        gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
        gl.scissor(data[6]%16, data[7]%16, data[8]%17, data[9]%17);
        gl.texImage2D(target, 0, gl.RGBA, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(data.slice(10,start)));
        if (!flow && flags & 32) {
            const detail = Uint8Array.from({length:64}, (_,i) => data[start-1-i%(4*w*h)]);
            gl.activeTexture(gl.TEXTURE1);
            gl.texImage2D(target, 0, gl.RGBA, 4, 4, 0, gl.RGBA, gl.UNSIGNED_BYTE, detail);
            gl.activeTexture(gl.TEXTURE0);
        }
        for (let i=start; i<data.length; i+=stride) {
            if (extended) {
                const [rgb,s,d,alpha,sa,da,mask] = data.slice(i+width,i+stride);
                gl.blendEquationSeparate(equations[rgb],equations[alpha]);
                gl.blendFuncSeparate(factors[s],factors[d],factors[sa],factors[da]);
                gl.colorMask(mask&1,mask&2,mask&4,mask&8);
                gl.depthMask(mask&16);
                gl.depthFunc(depth[mask>>5]);
            }
            if (state) {
                for (const [bit, cap] of [[4,gl.BLEND], [8,gl.DEPTH_TEST], [16,gl.SCISSOR_TEST]]) {
                    if (data[i] & bit) gl.enable(cap);
                    else gl.disable(cap);
                }
                const z = (data[i] >> 5)/4;
                gl.depthRange(z,z);
            }
            const vertices = [];
            for (let j=i+(indexed ? 2 : 1); j<i+(indexed ? 10 : 7); j+=2) {
                const u = data[j]/16, v = data[j+1]/16;
                vertices.push(2*u-1, 2*v-1, data[i]&1 ? 1-u : u, data[i]&2 ? 1-v : v);
            }
            gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(vertices), gl.STREAM_DRAW);
            if (indexed) {
                const kind = data[i+1];
                const mode = kind >= 6 ? [gl.POINTS,gl.LINES,gl.LINE_STRIP,gl.LINE_LOOP][(kind-6)%4] : [gl.TRIANGLES, gl.TRIANGLE_STRIP, gl.TRIANGLE_FAN][kind%3];
                const bytes = kind < 3 || (kind >= 6 && kind < 10);
                const Index = bytes ? Uint8Array : Uint16Array;
                gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Index(data.slice(i+10,i+16)), gl.STREAM_DRAW);
                gl.drawElements(mode, 6, bytes ? gl.UNSIGNED_BYTE : gl.UNSIGNED_SHORT, 0);
            } else {
                gl.drawArrays(gl.TRIANGLES, 0, 3);
            }
        }
        const out = new Uint8Array(rw*rh*4);
        gl.readPixels(x,y,rw,rh,gl.RGBA,gl.UNSIGNED_BYTE,out);
        const error = gl.getError();
        if (error || gl.isContextLost()) throw Error('WebGL error '+error);
        return [1,...out];
    };
    window.release = () => gl.getExtension('WEBGL_lose_context').loseContext();
    return renderer;
}

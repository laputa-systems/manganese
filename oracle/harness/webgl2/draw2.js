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
    function compile(type, source) {
        const shader = gl.createShader(type);
        gl.shaderSource(shader, source);
        gl.compileShader(shader);
        if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(shader));
        return shader;
    }

    const fragment = compile(gl.FRAGMENT_SHADER, `#version 300 es
        precision highp float;
        in vec4 tint;
        out vec4 result;
        void main() { result = tint; }`);
    const programs = ['color', 'color + vec4(float(gl_InstanceID) * 0.125, 0., 0., 0.)'].map(expr => {
        const program = gl.createProgram();
        gl.attachShader(program, fragment);
        gl.attachShader(program, compile(gl.VERTEX_SHADER, `#version 300 es
            layout(location=0) in vec2 pos;
            layout(location=1) in vec2 shift;
            layout(location=2) in vec4 color;
            out vec4 tint;
            void main() {
                gl_Position = vec4(pos + shift, 0., 1.);
                gl_PointSize = 1.;
                tint = ${expr};
            }`));
        gl.linkProgram(program);
        if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw Error(gl.getProgramInfoLog(program));
        return program;
    });

    window.draw2 = bytes => {
        const [shader, instances, mode, count, n, width, x, y, w, h, r, g, b, a] = bytes;
        const end = bytes.length - n * width;
        if (end < 30 || (end - 26) % 4 || !programs[shader - 1] || instances < 1 || instances > 5 ||
            mode > 6 || (n ? width !== 1 && width !== 2 : width !== 0) ||
            !w || !h || x + w > 16 || y + h > 16) return [0];
        const data = new Float32Array(Uint8Array.from(bytes.slice(26, end)).buffer);
        if (!data.every(v => Math.abs(v) <= 1 && Number.isInteger(v * 16))) return [0];
        const indices = new (width === 2 ? Uint16Array : Uint8Array)(Uint8Array.from(bytes.slice(end)).buffer);
        const restart = width === 2 ? 65535 : 255;
        const lastVertex = n ? Math.max(-1, ...indices.filter(v => v !== restart)) : count - 1;
        const attrs = [14, 18, 22].map(i => bytes.slice(i, i + 4));
        for (const [location, [size, stride, offset, divisor]] of attrs.entries()) {
            if (size < 1 || size > 4 || (location < 2 && size !== 2) || stride > 64 ||
                stride % 4 || offset % 4 || (location === 0) !== (divisor === 0)) return [0];
            const last = divisor ? Math.floor((instances - 1) / divisor) : lastVertex;
            if (last >= 0 && offset + last * (stride || size * 4) + size * 4 > data.byteLength) return [0];
        }

        gl.useProgram(programs[shader - 1]);
        const vao = gl.createVertexArray();
        const vertices = gl.createBuffer();
        const elements = n ? gl.createBuffer() : null;
        gl.bindVertexArray(vao);
        gl.bindBuffer(gl.ARRAY_BUFFER, vertices);
        gl.bufferData(gl.ARRAY_BUFFER, data, gl.STREAM_DRAW);
        for (const [location, [size, stride, offset, divisor]] of attrs.entries()) {
            gl.vertexAttribPointer(location, size, gl.FLOAT, false, stride, offset);
            gl.enableVertexAttribArray(location);
            gl.vertexAttribDivisor(location, divisor);
        }
        gl.clearColor(r / 255, g / 255, b / 255, a / 255);
        gl.clear(gl.COLOR_BUFFER_BIT);
        if (n) {
            gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, elements);
            gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, indices, gl.STREAM_DRAW);
            gl.drawElementsInstanced(modes[mode], n, width === 2 ? gl.UNSIGNED_SHORT : gl.UNSIGNED_BYTE, 0, instances);
        } else {
            gl.drawArraysInstanced(modes[mode], 0, count, instances);
        }
        const pixels = new Uint8Array(w * h * 4);
        gl.readPixels(x, y, w, h, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
        gl.bindVertexArray(null);
        gl.deleteVertexArray(vao);
        gl.deleteBuffer(vertices);
        if (elements) gl.deleteBuffer(elements);
        const error = gl.getError();
        if (error || gl.isContextLost()) throw Error('WebGL error ' + error);
        return [1, ...pixels];
    };
    window.release = () => gl.getExtension('WEBGL_lose_context').loseContext();
    return renderer;
}

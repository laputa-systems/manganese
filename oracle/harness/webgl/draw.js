(basicVertex, basicFragment, transform, modulate) => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 16;
    const gl = canvas.getContext('webgl', {antialias: false, depth: false, preserveDrawingBuffer: true});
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
    const basic = link(basicVertex, basicFragment);
    const rotated = link(transform, modulate);
    gl.uniformMatrix4fv(gl.getUniformLocation(rotated, 'transform'), false,
        [0,1,0,0, -1,0,0,0, 0,0,1,0, 0,0,0,1]);
    gl.uniform4f(gl.getUniformLocation(rotated, 'probe'), -1, 1+1/8192, 1, 1-1/8192);
    const tint = gl.getUniformLocation(rotated, 'tint');
    gl.disable(gl.DITHER);
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    for (const [index, offset] of [[0, 0], [1, 8]]) {
        gl.enableVertexAttribArray(index);
        gl.vertexAttribPointer(index, 2, gl.FLOAT, false, 16, offset);
    }
    const target = gl.TEXTURE_2D;
    gl.bindTexture(target, gl.createTexture());
    for (const filter of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER])
        gl.texParameteri(target, filter, gl.NEAREST);
    for (const wrap of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T])
        gl.texParameteri(target, wrap, gl.CLAMP_TO_EDGE);
    window.draw = data => {
        const [flags,h,x,y,rw,rh] = data;
        const w = flags & 127;
        const start = 10 + 4*w*h;
        if (data.length < 10 || !w || !h || w > 8 || h > 8 || !rw || !rh ||
            x+rw > 16 || y+rh > 16 || data.length < start || (data.length-start)%7 ||
            data.slice(start).some((v,i) => v > (i%7 === 0 ? 3 : 16))) return [0];
        gl.useProgram(flags & 128 ? rotated : basic);
        if (flags & 128) gl.uniform4fv(tint, data.slice(6,10).map(v => v/256));
        gl.clearColor(...data.slice(6,10).map(v => v/255));
        gl.clear(gl.COLOR_BUFFER_BIT);
        gl.texImage2D(target, 0, gl.RGBA, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(data.slice(10,start)));
        for (let i=start; i<data.length; i+=7) {
            const vertices = [];
            for (let j=i+1; j<i+7; j+=2) {
                const u = data[j]/16, v = data[j+1]/16;
                vertices.push(2*u-1, 2*v-1, data[i]&1 ? 1-u : u, data[i]&2 ? 1-v : v);
            }
            gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(vertices), gl.STREAM_DRAW);
            gl.drawArrays(gl.TRIANGLES, 0, 3);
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

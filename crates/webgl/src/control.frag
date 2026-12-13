#version 100
precision highp float;
varying highp vec2 uv;
uniform sampler2D image;
vec4 combine(vec4 color, float x) {
    vec4 parts[2];
    parts[0] = color;
    if (x < 0.5) {
        parts[1] = color.bgra;
    } else {
        parts[1] = color.grba;
    }
    vec4 total = vec4(0.0);
    for (int i = 0; i < 2; i++) {
        total += parts[i];
    }
    return total * 0.5;
}
void main() {
    if (uv.y < 0.25) discard;
    gl_FragColor = combine(texture2D(image, uv), uv.x);
}

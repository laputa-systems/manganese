#version 100
precision highp float;
varying highp vec2 uv;
uniform sampler2D image, detail;
void main() {
    vec2 tiled = uv * 2.0 - 0.5;
    gl_FragColor = vec4(texture2D(image, uv).rg, texture2D(detail, tiled).ba);
}

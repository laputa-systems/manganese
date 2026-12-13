#version 100
attribute vec2 position;
attribute vec2 texcoord;
varying highp vec2 uv;
void main() {
    gl_Position = vec4(position * 2.0, (position.x + position.y) * 1.5, 1.0 + texcoord.x);
    gl_PointSize = 1.0 + texcoord.x * 4.0;
    uv = texcoord;
}

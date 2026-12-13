#version 100
attribute vec2 position, texcoord;
uniform mat4 transform;
varying highp vec2 uv;
varying highp vec3 shade;
void main() {
    gl_Position = transform * vec4(position, 0.0, 1.0);
    gl_PointSize = 1.0 + texcoord.x * 4.0;
    uv = texcoord;
    shade = vec3(texcoord.yx, 1.0);
}

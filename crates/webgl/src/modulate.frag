#version 100
precision highp float;
varying highp vec2 uv;
varying highp vec3 shade;
uniform sampler2D image;
uniform vec4 tint;
uniform vec4 probe;
void main() {
    vec3 color = texture2D(image, uv).bgr;
    float fused = -67108864.0 * dot(probe.xy, probe.zw);
    vec3 rgb = mix(color, shade, tint.a) * tint.rgb;
    gl_FragColor = vec4(floor(clamp(rgb, 0.0, 1.0) * 15.0 + 0.5) / 15.0, 1.0 - fused);
}

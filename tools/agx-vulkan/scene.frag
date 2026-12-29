#version 450
layout(set=0,binding=1) uniform sampler2D colors;
layout(location=0) in vec2 uv;
layout(location=0) out vec4 pixel;
void main() { pixel = texture(colors, uv); }

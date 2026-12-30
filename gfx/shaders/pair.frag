#version 450
// A colour, and what is missing from it to white.
layout(location = 0) in vec4 smooth_color;
layout(location = 0) out vec4 color;
layout(location = 1) out vec4 rest;
void main() { color = smooth_color; rest = vec4(1.0 - smooth_color.rgb, smooth_color.a); }

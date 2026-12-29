#version 450
// Another picture's pixels, each at its place or moved.
layout(set = 0, binding = 0) uniform sampler2D from;
layout(push_constant) uniform Push { vec2 scale; vec2 by; } push;
layout(location = 0) out vec4 color;
void main() { color = textureLod(from, (gl_FragCoord.xy + push.by) * push.scale, 0.0); }

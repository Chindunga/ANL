#version 450
// Another picture's pixels, so much of it in each pixel, in the size that fits that.
layout(set = 0, binding = 0) uniform sampler2D from;
layout(push_constant) uniform Push { vec2 scale; vec2 by; } push;
layout(location = 0) out vec4 color;
void main() { color = texture(from, (gl_FragCoord.xy + push.by) * push.scale); }

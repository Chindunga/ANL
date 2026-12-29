#version 450
// A picture drawn twice as large, made as large as the screen has it: between four pixels the sampler mixes them.
layout(set = 0, binding = 0) uniform sampler2D fine;
layout(location = 0) in vec2 place;
layout(location = 0) out vec4 color;
void main() { color = textureLod(fine, place, 0.0); }

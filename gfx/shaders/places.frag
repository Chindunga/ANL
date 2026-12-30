#version 450
layout(location = 0) flat in uvec4 said;
layout(location = 0) out vec4 color;
void main() { color = vec4(said) / 255.0; }

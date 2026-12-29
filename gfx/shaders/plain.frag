#version 450
layout(push_constant) uniform Push { uint way; } push;
layout(location = 0) in vec4 smooth_color;
layout(location = 1) flat in vec4 flat_color;
layout(location = 2) noperspective in vec4 even_color;
layout(location = 0) out vec4 color;
void main() { color = push.way == 0u ? smooth_color : push.way == 1u ? flat_color : even_color; }

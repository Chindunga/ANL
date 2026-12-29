#version 450
// A corner as it is given, with one colour in all three ways to go over a triangle.
layout(location = 0) in vec4 at;
layout(location = 1) in vec4 color;
layout(location = 0) out vec4 smooth_color;
layout(location = 1) flat out vec4 flat_color;
layout(location = 2) noperspective out vec4 even_color;
void main() { gl_Position = at; smooth_color = flat_color = even_color = color; }

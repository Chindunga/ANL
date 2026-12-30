#version 460
// Each corner says which it is and which was the first of its draw: a point of the picture for each three of them.
layout(push_constant) uniform Push { uvec2 size; };
layout(location = 0) flat out uvec4 said;

void main() {
    int n = gl_VertexIndex - gl_BaseVertex, copy = gl_InstanceIndex - gl_BaseInstance;
    said = uvec4(gl_BaseVertex, gl_BaseInstance, n / 3, copy);
    vec2 at = vec2(n / 3 + 4 * copy, gl_BaseInstance) + vec2(n % 3 == 1 ? 1.5 : 0.0, n % 3 == 2 ? 1.5 : 0.0);
    gl_Position = vec4(at * 2.0 / vec2(size) - 1.0, 0.5, 1.0);
}

#version 450
// A solid thing with light on it.
layout(set = 0, binding = 0, std140) uniform View { mat4 project; vec4 light; } view;
layout(push_constant) uniform Push { vec4 tint; } push;
layout(location = 0) in vec3 at;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec2 uv;
layout(location = 3) in vec4 offset;
layout(location = 0) out vec3 o_normal;
layout(location = 1) out vec2 o_uv;
layout(location = 2) flat out uint o_copy;
layout(location = 3) noperspective out vec2 o_screen;
layout(location = 4) out vec4 o_tint;
void main() {
    vec4 p = view.project * vec4(at * offset.w + offset.xyz, 1.0);
    gl_Position = p;
    o_normal = normal; o_uv = uv; o_copy = uint(gl_InstanceIndex); o_screen = p.xy / p.w; o_tint = push.tint;
}

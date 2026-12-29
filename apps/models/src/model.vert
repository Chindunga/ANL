#version 450
// A corner of the model, and what the light needs to know of it as the eye sees it.
//   glslangValidator -V --target-env vulkan1.1 -g0 -o model.vert.spv model.vert, then spirv-opt -O --strip-debug
layout(push_constant) uniform Push { mat4 project; vec4 right; vec4 up; vec4 front; vec4 color; } push;
layout(location = 0) in vec3 at;
layout(location = 1) in vec4 normal;
layout(location = 0) out vec3 o_normal;
layout(location = 1) out vec3 o_to_eye;
vec3 seen(vec3 v) { return vec3(dot(push.right.xyz, v), dot(push.up.xyz, v), dot(push.front.xyz, v)); }
void main() {
    gl_Position = push.project * vec4(at, 1.0);
    o_normal = seen(normal.xyz);
    o_to_eye = vec3(0.0, 0.0, push.front.w) - seen(at);
}

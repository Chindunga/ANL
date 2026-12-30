#version 450
// A thing seen, how its sides are turned, and where on its texture each place is: three pictures at once. The third of four stays as it was.
layout(set = 0, binding = 0, std140) uniform View { mat4 project; vec4 light; } view;
layout(set = 1, binding = 0) uniform sampler2D skin;
layout(location = 0) in vec3 normal;
layout(location = 1) in vec2 uv;
layout(location = 2) flat in uint copy;
layout(location = 4) in vec4 tint;
layout(location = 0) out vec4 color;
layout(location = 1) out vec4 side;
layout(location = 3) out vec4 place;
void main() {
    if (copy % 2u == 1u && distance(fract(uv * 2.0), vec2(0.5)) < 0.2) discard;
    vec3 n = normalize(normal);
    color = vec4(textureLod(skin, uv, 0.0).rgb * tint.rgb * (max(dot(n, view.light.xyz), 0.0) * 0.8 + 0.2), tint.a);
    side = vec4(n * 0.5 + 0.5, gl_FrontFacing ? 1.0 : 0.5);
    place = vec4(fract(uv), float(copy) / 4.0, tint.a * 0.75);
}

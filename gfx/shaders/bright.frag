#version 450
// Light as it is: a picture that is brighter than white where it shines, the same for an eye, and one of the finest shades of what is dark.
layout(set = 0, binding = 0, std140) uniform View { mat4 project; vec4 light; } view;
layout(set = 1, binding = 0) uniform sampler2D skin;
layout(location = 0) in vec3 normal;
layout(location = 1) in vec2 uv;
layout(location = 2) flat in uint copy;
layout(location = 4) in vec4 tint;
layout(location = 0) out vec4 color;
layout(location = 1) out vec4 seen;
layout(location = 2) out vec4 dark;
void main() {
    if (copy % 2u == 1u && distance(fract(uv * 2.0), vec2(0.5)) < 0.2) discard;
    float l = dot(normalize(normal), view.light.xyz);
    vec3 c = textureLod(skin, uv, float(copy) * 0.5).rgb * tint.rgb * (max(l, 0.0) * 12.0 + 0.01);
    color = vec4(c, tint.a);
    seen = vec4(c / (c + 1.0), tint.a);
    dark = vec4(vec3(c.r, -c.g, c.b) / 4096.0, tint.a / 16.0);
}

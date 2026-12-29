#version 450
layout(set = 0, binding = 0, std140) uniform View { mat4 project; vec4 light; } view;
layout(set = 1, binding = 0) uniform sampler2D skin;
layout(location = 0) in vec3 normal;
layout(location = 1) in vec2 uv;
layout(location = 2) flat in uint copy;
layout(location = 3) noperspective in vec2 screen;
layout(location = 4) in vec4 tint;
layout(location = 0) out vec4 color;
void main() {
    // Holes in every second one.
    if (copy % 2u == 1u && distance(fract(uv * 2.0), vec2(0.5)) < 0.2) discard;
    float lit = max(dot(normalize(normal), view.light.xyz), 0.0) * 0.8 + 0.2;
    vec4 c = textureLod(skin, uv, 0.0) * tint;
    if (!gl_FrontFacing) lit *= 0.5;
    vec3 place = view.light.w > 0.0 ? view.light.w * (screen.xyx * 0.5 + 0.5) : vec3(0.0);
    color = vec4(c.rgb * lit + place, c.a);
}

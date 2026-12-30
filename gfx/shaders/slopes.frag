#version 450
#extension GL_ARB_derivative_control : require
// Lines that are as wide far away as they are near, and how steep what is seen is: how values change from pixel to pixel.
layout(set = 0, binding = 0, std140) uniform View { mat4 project; vec4 light; } view;
layout(set = 1, binding = 0) uniform sampler2D skin;
layout(location = 1) in vec2 uv;
layout(location = 2) flat in uint copy;
layout(location = 3) noperspective in vec2 screen;
layout(location = 4) in vec4 tint;
layout(location = 0) out vec4 color;
float lines(vec2 at) {
    vec2 far = abs(fract(at - 0.5) - 0.5) / fwidth(at);
    return 1.0 - min(min(far.x, far.y), 1.0);
}
void main() {
    vec2 steep = vec2(0.0);
    for (uint i = 1u; i <= copy; i++) steep += vec2(dFdxFine(uv.x * float(i)), dFdyCoarse(uv.y * float(i)));
    vec3 z = vec3(gl_FragCoord.z, screen);
    // (All pixels of a block go the same way.)
    float bend = copy == 2u ? length(fwidthFine(z)) * 4.0 : dot(dFdx(z) - dFdy(z), vec3(1.0, 3.0, -2.0)) * 4.0;
    color = vec4(mix(texture(skin, uv).rgb * tint.rgb * 0.5, vec3(steep * 4.0 + 0.5, bend + 0.25), 0.6) + lines(uv * 4.0) * 0.4, tint.a);
}

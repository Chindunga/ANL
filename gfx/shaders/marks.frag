#version 450
// Counts what is drawn where, and shows what was there before.
layout(set = 0, binding = 0, std430) buffer Marks { uint marks[]; };
layout(push_constant) uniform Push { uint width; uint step; } push;
layout(location = 0) out vec4 color;
void main() {
    uvec2 at = uvec2(gl_FragCoord.xy);
    uint i = at.y * push.width + at.x;
    uint before = marks[i];
    marks[i] = before * 3u + push.step;
    color = vec4(float(before) / 255.0, float(push.step) / 255.0, float(at.x) / 255.0, 1.0);
}

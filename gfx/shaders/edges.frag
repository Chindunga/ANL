#version 450
// Counts what is drawn where, by how much a value changes there. What is only there for its neighbours to compare with does not count.
layout(set = 0, binding = 0, std430) buffer Marks { uint all; uint marks[]; };
layout(push_constant) uniform Push { uint width; uint holes; } push;
layout(location = 0) in vec4 smooth_color;
layout(location = 0) out vec4 color;
void main() {
    uvec2 at = uvec2(gl_FragCoord.xy);
    // (A device may do with what comes after a hole, and next to it, as it likes.)
    if (push.holes != 0u && at.x % 4u == 1u && at.y % 4u == 0u) discard;
    float steep = fwidth(gl_FragCoord.x * 3.0 + gl_FragCoord.y * 5.0);
    atomicAdd(all, 1u);
    marks[at.y * push.width + at.x] += uint(steep + 0.5);
    color = vec4(steep / 255.0, smooth_color.rgb);
}

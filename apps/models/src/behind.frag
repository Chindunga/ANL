#version 450
// What is behind the model: from one colour at the top to another below, a little lighter in the middle.
layout(push_constant) uniform Push { vec4 above; vec4 below; } push;
layout(location = 0) in vec2 place;
layout(location = 0) out vec4 color;
void main() {
    vec3 c = mix(push.above.rgb, push.below.rgb, smoothstep(0.0, 1.0, place.y));
    vec2 off = (place - vec2(0.5, 0.45)) * vec2(1.5, 1.7);
    color = vec4(c * (1.0 + push.above.a * max(1.0 - dot(off, off), 0.0)), 1.0);
}

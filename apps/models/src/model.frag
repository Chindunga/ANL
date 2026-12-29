#version 450
// Light from the upper left, a little from the right, and some from all around: more from above than from below.
layout(push_constant) uniform Push { mat4 project; vec4 right; vec4 up; vec4 front; vec4 color; } push;
layout(location = 0) in vec3 normal;
layout(location = 1) in vec3 to_eye;
layout(location = 0) out vec4 color;
const vec3 KEY = vec3(-0.4767, 0.6674, 0.5721);
const vec3 FILL = vec3(0.8480, 0.0, 0.5300);
void main() {
    vec3 eye = normalize(to_eye);
    // Many files do not say reliably which side of a triangle is outside: the one that is seen is. The normal is on the side from which
    // the corners go around against the clock (`read.rs` sees to that).
    vec3 n = normalize(gl_FrontFacing ? normal : -normal);
    vec3 around = mix(vec3(0.10, 0.09, 0.09), vec3(0.26, 0.29, 0.34), n.y * 0.5 + 0.5);
    vec3 light = around + vec3(0.86, 0.83, 0.78) * max(dot(n, KEY), 0.0) + vec3(0.13, 0.16, 0.20) * max(dot(n, FILL), 0.0);
    float shine = pow(max(dot(n, normalize(KEY + eye)), 0.0), 40.0) * 0.18;
    color = vec4(push.color.rgb * light + shine, 1.0);
}

#version 450
// The floor below the model: a round one, of triangles around its middle, without any corners from a buffer.
//   glslangValidator -V --target-env vulkan1.1 -g0 -o grid.vert.spv grid.vert, then spirv-opt -O --strip-debug
layout(push_constant) uniform Push { mat4 project; vec4 line; vec4 squares; vec4 floor_; } push;
layout(location = 0) out vec2 square;
layout(location = 1) out vec2 off;
const float PART = 6.2831853 / 24.0;
void main() {
    int corner = gl_VertexIndex % 3;
    vec2 at = vec2(0.0);
    if (corner > 0) { float a = float(gl_VertexIndex / 3 + corner) * PART; at = vec2(cos(a), sin(a)); }
    // The triangles reach over the circle, whose end is at 1.
    off = at / cos(PART * 0.5);
    at = off * push.floor_.y;
    square = at * push.squares.x + push.squares.yz;
    gl_Position = push.project * vec4(push.floor_.z > 0.5 ? vec3(at, push.floor_.x) : vec3(at.x, push.floor_.x, at.y), 1.0);
}

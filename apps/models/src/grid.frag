#version 450
// The lines of the floor, as wide far away as near, and fainter towards its end.
layout(push_constant) uniform Push { mat4 project; vec4 line; vec4 squares; vec4 floor_; } push;
layout(location = 0) in vec2 square;
layout(location = 1) in vec2 off;
layout(location = 0) out vec4 color;
// How much of the pixel is on a line, where lines are 1 apart and a pixel is `wide`. Lines that would run into each other are not drawn.
float lines(vec2 at, vec2 wide) {
    vec2 far = abs(fract(at + 0.5) - 0.5) / wide;
    vec2 on = clamp(push.floor_.w * 0.5 + 0.5 - far, 0.0, 1.0) * (1.0 - smoothstep(0.12, 0.4, wide * push.floor_.w));
    return max(on.x, on.y);
}
void main() {
    vec2 wide = max(fwidth(square), vec2(1e-6));
    float seen = max(lines(square, wide) * 0.5, lines(square / push.squares.w, wide / push.squares.w));
    color = vec4(push.line.rgb, push.line.a * seen * (1.0 - smoothstep(0.25, 1.0, length(off))));
}

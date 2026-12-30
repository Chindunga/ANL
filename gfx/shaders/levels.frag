#version 450
#extension GL_EXT_samplerless_texture_functions : require
// A floor that goes far away, so that one pixel holds more and more of it: its texture in the size that fits, six times,
// each time chosen in another way.
layout(set = 0, binding = 0) uniform sampler2D tiles;
layout(set = 0, binding = 1) uniform texture2D map;
layout(set = 0, binding = 2) uniform sampler plain;
layout(push_constant) uniform How { float more; } how;
layout(location = 0) out vec4 color;
const uvec2 PART = uvec2(32, 36);
void main() {
    uvec2 part = uvec2(gl_FragCoord.xy) / PART;
    vec2 at = fract(gl_FragCoord.xy / vec2(PART));
    vec2 place = vec2(at.x - 0.5, 1.0) / (at.y * 0.95 + 0.05) * vec2(3.0, 1.0);
    vec4 fits = texture(tiles, place), nearer = texture(tiles, place, how.more), nearest = texture(sampler2D(map, plain), place);
    // Not all pixels of a block go this way, so only a size that is asked for outright is allowed here.
    vec4 told = vec4(0.0);
    if (at.x + at.y > 0.6) told = textureLod(tiles, place, at.x * 6.0 - 0.5) * 0.5 + textureGrad(sampler2D(map, plain), place, vec2(at.x * 0.3, 0.02), vec2(0.0, at.y * 0.1)) * 0.5;
    // (One for eight pixels next to each other: there are devices that tell the size of a level to all of a group at once.)
    int level = (int(at.x * 4.0) + int(at.y * 2.0) * 4) % textureQueryLevels(map);
    ivec2 size = textureSize(map, level);
    vec4 one = texelFetch(map, ivec2(at * vec2(size)), level);
    vec4 facts = vec4(vec2(size) / 32.0, float(textureQueryLevels(tiles)) / 8.0, 1.0);
    vec4 all[6] = vec4[6](fits, nearer, nearest, told, one, facts);
    color = all[min(part.y * 3u + part.x, 5u)];
}

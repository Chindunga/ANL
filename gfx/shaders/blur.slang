// A computing shader with a function that takes any kind of weight.
interface IWeight { float at(int d); }
struct Tent : IWeight { float reach; float at(int d) { return max(0.0, 1.0 - abs(float(d)) / reach); } }
struct Bell : IWeight { float width; float at(int d) { return exp(-float(d * d) / (2.0 * width * width)); } }
struct Push { int radius; uint bell; };
[[vk::push_constant]] ConstantBuffer<Push> push;
[[vk::binding(0, 0)]] Texture2D<float4> from;
[[vk::binding(1, 0)]] [[vk::image_format("rgba8")]] RWTexture2D<float4> to;
[[vk::binding(2, 0)]] RWStructuredBuffer<uint> counts;
float4 blur<W : IWeight>(W w, int2 p, int2 size) {
    float4 sum = 0; float all = 0;
    for (int d = -push.radius; d <= push.radius; d++) {
        float k = w.at(d);
        sum += k * from.Load(int3(clamp(p + int2(d, 0), int2(0), size - 1), 0));
        all += k;
    }
    return sum / all;
}
[shader("compute")] [numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID, uint3 g : SV_GroupID) {
    uint w, h; to.GetDimensions(w, h);
    if (any(id.xy >= uint2(w, h))) return;
    float4 c;
    if (push.bell != 0) { Bell b; b.width = float(push.radius) * 0.5; c = blur(b, int2(id.xy), int2(w, h)); }
    else { Tent t; t.reach = float(push.radius) + 1.0; c = blur(t, int2(id.xy), int2(w, h)); }
    to[id.xy] = c;
    uint old; InterlockedAdd(counts[g.x], 1, old);
}

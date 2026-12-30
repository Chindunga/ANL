// Corners and pixels in one file.
struct Light { float3 towards; float strength; };
struct World { float4x4 turn; Light lights[2]; float4 tint; };
struct Push { uint which; float shift; };
[[vk::binding(0, 0)]] ConstantBuffer<World> world;
[[vk::binding(1, 0)]] Sampler2D paint;
[[vk::push_constant]] ConstantBuffer<Push> push;
struct Corner { [[vk::location(0)]] float3 place : POSITION; [[vk::location(1)]] float3 up : NORMAL; [[vk::location(2)]] float2 uv : TEXCOORD; };
struct Between { float4 place : SV_Position; float3 up : NORMAL; float2 uv : TEXCOORD; nointerpolation uint copy : COPY; };
[shader("vertex")]
Between corners(Corner c, uint copy : SV_InstanceID) {
    Between o;
    o.place = mul(world.turn, float4(c.place + float3(push.shift * float(copy), 0, 0), 1));
    o.up = normalize(mul((float3x3)world.turn, c.up));
    o.uv = c.uv; o.copy = copy;
    return o;
}
[shader("fragment")]
float4 pixels(Between b, bool front : SV_IsFrontFace) : SV_Target {
    float sum = 0.1;
    for (int i = 0; i < 2; i++) sum += saturate(dot(front ? b.up : -b.up, world.lights[i].towards)) * world.lights[i].strength;
    float4 c = paint.Sample(b.uv) * world.tint;
    if (c.a < 0.5) discard;
    switch (push.which) { case 1: c.rgb = c.bgr; break; case 2: c.rgb = float3(fwidth(b.uv) * 8, 0); break; default: break; }
    return float4(c.rgb * sum, 1);
}

#include <metal_stdlib>
using namespace metal;

struct IxrTriangleVertex {
    float4 position [[position]];
    float4 color;
};

vertex IxrTriangleVertex ixr_triangle_vertex(uint vertex_id [[vertex_id]]) {
    constexpr float2 positions[3] = {
        float2(0.0, 0.72),
        float2(-0.72, -0.68),
        float2(0.72, -0.68)
    };
    constexpr float4 colors[3] = {
        float4(0.20, 0.82, 1.00, 1.00),
        float4(0.72, 0.42, 1.00, 1.00),
        float4(0.30, 1.00, 0.62, 1.00)
    };

    IxrTriangleVertex out;
    out.position = float4(positions[vertex_id], 0.0, 1.0);
    out.color = colors[vertex_id];
    return out;
}

fragment float4 ixr_triangle_fragment(IxrTriangleVertex in [[stage_in]]) {
    return in.color;
}

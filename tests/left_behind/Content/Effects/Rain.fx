// Rain streaks over the scene.

float4x4 WorldViewProjection;
float2 Wind;
float Streak = 1;

texture StreakTexture;
sampler StreakSampler = sampler_state { Texture = <StreakTexture>; };

struct VertexInput
{
    float4 Position : POSITION0;
    float2 Uv : TEXCOORD0;
};

struct VertexOutput
{
    float4 Position : SV_POSITION;
    float2 Uv : TEXCOORD0;
};

VertexOutput RainVertex(VertexInput input)
{
    VertexOutput output;
    output.Position = mul(input.Position, WorldViewProjection);
    output.Uv = input.Uv * float2(1, Streak);
    return output;
}

float4 RainPixel(VertexOutput input) : COLOR0
{
    return tex2D(StreakSampler, input.Uv) * 0.7;
}

technique Rain
{
    pass Streaks
    {
        VertexShader = compile vs_3_0 RainVertex();
        PixelShader = compile ps_3_0 RainPixel();
    }
}

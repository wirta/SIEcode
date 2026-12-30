// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

// The window's triangles: a colour times a picture. build.rs compiles both parts.

cbuffer Window : register(b0) {
    // What a place in the window is multiplied by: from 0 at the left and the top to 2.
    float2 to_clip;
};
Texture2D picture : register(t0);
SamplerState sampling : register(s0);

struct Point {
    float4 place : SV_Position;
    float2 at : TEXCOORD;
    float4 color : COLOR;
};

Point corner(float2 place : POSITION, float2 at : TEXCOORD, float4 color : COLOR) {
    Point made;
    made.place = float4(place.x * to_clip.x - 1, 1 - place.y * to_clip.y, 0, 1);
    made.at = at;
    made.color = color;
    return made;
}

float4 pixel(Point point_) : SV_Target {
    return point_.color * picture.Sample(sampling, point_.at);
}

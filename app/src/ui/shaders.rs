//! The programs that run on the graphics card for watched streams: colour conversion, AMD's
//! FSR 1 upscaler, and the in-between pictures of "smooth motion".

pub const VERTEX: &str = r#"
const vec2 corners[4] = vec2[4](vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0), vec2(1.0, 1.0));
uniform float u_flip;
out vec2 v_pos;
void main() {
    vec2 p = corners[gl_VertexID];
    // 0,0 is the picture's top left. On the screen that's the top; in a texture, the first row.
    v_pos = vec2((p.x + 1.0) * 0.5, (u_flip * p.y + 1.0) * 0.5);
    gl_Position = vec4(p, 0.0, 1.0);
}
"#;

/// Colours from NV12. BT.709, limited range: what every Hearth encoder is told to produce.
/// u_part is the part of the picture shown (left, top, width, height; 0 to 1).
pub const CONVERT: &str = r#"
uniform sampler2D u_a;
uniform sampler2D u_b;
uniform vec4 u_part;
in vec2 v_pos;
out vec4 out_color;
void main() {
    vec2 at = u_part.xy + v_pos * u_part.zw;
    float y = (texture(u_a, at).r - 16.0 / 255.0) * (255.0 / 219.0);
    vec2 c = (texture(u_b, at).rg - 128.0 / 255.0) * (255.0 / 224.0);
    vec3 rgb = vec3(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x);
    out_color = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
"#;

/// Show a finished picture.
pub const COPY: &str = r#"
uniform sampler2D u_a;
uniform vec4 u_part;
in vec2 v_pos;
out vec4 out_color;
void main() {
    out_color = vec4(textureLod(u_a, u_part.xy + v_pos * u_part.zw, 0.0).rgb, 1.0);
}
"#;

// EASU and RCAS are from AMD FidelityFX Super Resolution 1 (ffx_fsr1.h), adapted for OpenGL:
//
// Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.

/// Edge-adaptive upscaling: looks at 12 pixels and stretches its filter along edges.
pub const EASU: &str = r#"
uniform sampler2D u_a;
uniform vec4 u_part;
uniform vec2 u_size;
in vec2 v_pos;
out vec4 out_color;
vec3 px(ivec2 p) { return texelFetch(u_a, clamp(p, ivec2(0), ivec2(u_size) - 1), 0).rgb; }
float luma(vec3 c) { return c.b * 0.5 + (c.r * 0.5 + c.g); }
void tap(inout vec3 aC, inout float aW, vec2 off, vec2 dir, vec2 len, float lob, float clp, vec3 c) {
    vec2 v = vec2(off.x * dir.x + off.y * dir.y, off.x * -dir.y + off.y * dir.x) * len;
    float d2 = min(dot(v, v), clp);
    float wB = 2.0 / 5.0 * d2 - 1.0;
    float wA = lob * d2 - 1.0;
    wB *= wB;
    wA *= wA;
    wB = 25.0 / 16.0 * wB - (25.0 / 16.0 - 1.0);
    float w = wB * wA;
    aC += c * w;
    aW += w;
}
void edge(inout vec2 dir, inout float len, float w, float lA, float lB, float lC, float lD, float lE) {
    float dirX = lD - lB;
    float lenX = clamp(abs(dirX) / max(max(abs(lD - lC), abs(lC - lB)), 1e-5), 0.0, 1.0);
    float dirY = lE - lA;
    float lenY = clamp(abs(dirY) / max(max(abs(lE - lC), abs(lC - lA)), 1e-5), 0.0, 1.0);
    dir += vec2(dirX, dirY) * w;
    len += (lenX * lenX + lenY * lenY) * w;
}
void main() {
    vec2 pp = (u_part.xy + v_pos * u_part.zw) * u_size - 0.5;
    vec2 fp = floor(pp);
    pp -= fp;
    ivec2 f0 = ivec2(fp);
    vec3 b = px(f0 + ivec2(0, -1)), c = px(f0 + ivec2(1, -1));
    vec3 e = px(f0 + ivec2(-1, 0)), f = px(f0), g = px(f0 + ivec2(1, 0)), h = px(f0 + ivec2(2, 0));
    vec3 i = px(f0 + ivec2(-1, 1)), j = px(f0 + ivec2(0, 1)), k = px(f0 + ivec2(1, 1)), l = px(f0 + ivec2(2, 1));
    vec3 n = px(f0 + ivec2(0, 2)), o = px(f0 + ivec2(1, 2));
    float bL = luma(b), cL = luma(c), eL = luma(e), fL = luma(f), gL = luma(g), hL = luma(h);
    float iL = luma(i), jL = luma(j), kL = luma(k), lL = luma(l), nL = luma(n), oL = luma(o);
    vec2 dir = vec2(0.0);
    float len = 0.0;
    edge(dir, len, (1.0 - pp.x) * (1.0 - pp.y), bL, eL, fL, gL, jL);
    edge(dir, len, pp.x * (1.0 - pp.y), cL, fL, gL, hL, kL);
    edge(dir, len, (1.0 - pp.x) * pp.y, fL, iL, jL, kL, nL);
    edge(dir, len, pp.x * pp.y, gL, jL, kL, lL, oL);
    float dirR = dot(dir, dir);
    bool zro = dirR < 1.0 / 32768.0;
    dir = zro ? vec2(1.0, 0.0) : dir / sqrt(dirR);
    len *= 0.5;
    len *= len;
    float stretch = dot(dir, dir) / max(abs(dir.x), abs(dir.y));
    vec2 len2 = vec2(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    float lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    float clp = 1.0 / lob;
    vec3 min4 = min(min(f, g), min(j, k)), max4 = max(max(f, g), max(j, k));
    vec3 aC = vec3(0.0);
    float aW = 0.0;
    tap(aC, aW, vec2(0.0, -1.0) - pp, dir, len2, lob, clp, b);
    tap(aC, aW, vec2(1.0, -1.0) - pp, dir, len2, lob, clp, c);
    tap(aC, aW, vec2(-1.0, 1.0) - pp, dir, len2, lob, clp, i);
    tap(aC, aW, vec2(0.0, 1.0) - pp, dir, len2, lob, clp, j);
    tap(aC, aW, vec2(0.0, 0.0) - pp, dir, len2, lob, clp, f);
    tap(aC, aW, vec2(-1.0, 0.0) - pp, dir, len2, lob, clp, e);
    tap(aC, aW, vec2(1.0, 1.0) - pp, dir, len2, lob, clp, k);
    tap(aC, aW, vec2(2.0, 1.0) - pp, dir, len2, lob, clp, l);
    tap(aC, aW, vec2(2.0, 0.0) - pp, dir, len2, lob, clp, h);
    tap(aC, aW, vec2(1.0, 0.0) - pp, dir, len2, lob, clp, g);
    tap(aC, aW, vec2(1.0, 2.0) - pp, dir, len2, lob, clp, o);
    tap(aC, aW, vec2(0.0, 2.0) - pp, dir, len2, lob, clp, n);
    out_color = vec4(min(max4, max(min4, aC / aW)), 1.0);
}
"#;

/// Contrast-adaptive sharpening, going easy on noise (compressed video has plenty).
pub const RCAS: &str = r#"
uniform sampler2D u_a;
uniform vec2 u_size;
in vec2 v_pos;
out vec4 out_color;
uniform float u_sharp;
float luma(vec3 c) { return c.b * 0.5 + (c.r * 0.5 + c.g); }
vec3 px(ivec2 p) { return texelFetch(u_a, clamp(p, ivec2(0), ivec2(u_size) - 1), 0).rgb; }
void main() {
    ivec2 p = ivec2(v_pos * u_size);
    vec3 b = px(p + ivec2(0, -1)), d = px(p + ivec2(-1, 0)), e = px(p), f = px(p + ivec2(1, 0)), h = px(p + ivec2(0, 1));
    float bL = luma(b), dL = luma(d), eL = luma(e), fL = luma(f), hL = luma(h);
    float range = max(max(max(bL, dL), max(eL, fL)), hL) - min(min(min(bL, dL), min(eL, fL)), hL);
    float nz = 0.25 * (bL + dL + fL + hL) - eL;
    nz = 1.0 - 0.5 * clamp(abs(nz) / max(range, 1e-5), 0.0, 1.0);
    vec3 mn4 = min(min(b, d), min(f, h)), mx4 = max(max(b, d), max(f, h));
    vec3 hitMin = min(mn4, e) / max(4.0 * mx4, vec3(1e-5));
    vec3 hitMax = (1.0 - max(mx4, e)) / min(4.0 * mn4 - 4.0, vec3(-1e-5));
    vec3 lobes = max(-hitMin, hitMax);
    float lobe = max(-(0.25 - 1.0 / 16.0), min(max(lobes.r, max(lobes.g, lobes.b)), 0.0)) * u_sharp * nz;
    out_color = vec4((lobe * (b + d + h + f) + e) / (4.0 * lobe + 1.0), 1.0);
}
"#;

/// Where things move between two pictures, from coarse to fine. For each block of the picture
/// halfway between them: the motion (in pixels) that makes the older picture, moved half of it
/// forward, look most like the newer one, moved half of it back.
pub const MOTION: &str = r#"
uniform sampler2D u_a;
uniform sampler2D u_b;
uniform sampler2D u_coarse;
uniform vec2 u_size;
uniform float u_level;
uniform float u_first;
in vec2 v_pos;
out vec4 out_color;
float cost(vec2 v) {
    float px = exp2(u_level), sum = 0.0;
    for (int y = -2; y <= 2; y++) {
        for (int x = -2; x <= 2; x++) {
            vec2 at = v_pos + vec2(x, y) * px / u_size;
            vec3 d = textureLod(u_a, at - 0.5 * v / u_size, u_level).rgb - textureLod(u_b, at + 0.5 * v / u_size, u_level).rgb;
            sum += dot(abs(d), vec3(0.3, 0.5, 0.2));
        }
    }
    return sum / 25.0;
}
void main() {
    float px = exp2(u_level);
    vec2 best = vec2(0.0);
    // Standing still wins ties: text and menus over a moving game stay put.
    float low = cost(best) * 0.95 - 0.0005;
    vec2 near = vec2(0.0);
    if (u_first < 0.5) {
        vec2 cell = 1.0 / vec2(textureSize(u_coarse, 0));
        near = texture(u_coarse, v_pos).xy;
        for (int y = -1; y <= 1; y++) {
            for (int x = -1; x <= 1; x++) {
                vec2 v = textureLod(u_coarse, v_pos + vec2(x, y) * cell, 0.0).xy;
                float c = cost(v) + 0.0004 * min(length(v - near) / px, 8.0);
                if (c < low) { low = c; best = v; }
            }
        }
    } else {
        for (int y = -4; y <= 4; y++) {
            for (int x = -4; x <= 4; x++) {
                vec2 v = vec2(x, y) * px;
                float c = cost(v) + 0.0004 * length(vec2(x, y));
                if (c < low) { low = c; best = v; }
            }
        }
    }
    for (float stride = 1.0; stride > 0.2; stride *= 0.5) {
        vec2 from = best;
        for (int y = -1; y <= 1; y++) {
            for (int x = -1; x <= 1; x++) {
                if (x == 0 && y == 0) continue;
                vec2 v = from + vec2(x, y) * stride * px;
                float c = cost(v) + 0.0004;
                if (c < low) { low = c; best = v; }
            }
        }
    }
    out_color = vec4(best, low, 1.0);
}
"#;

/// The picture at time u_t between the older (0) and the newer one (1).
pub const BETWEEN: &str = r#"
uniform sampler2D u_a;
uniform sampler2D u_b;
uniform sampler2D u_coarse;
uniform vec2 u_size;
uniform float u_t;
// How far the two may differ before one of them is taken, and whether still outlines stay put.
uniform float u_mix;
uniform float u_still;
in vec2 v_pos;
out vec4 out_color;
vec3 older(vec2 v, float lod) { return textureLod(u_a, v_pos - v * u_t / u_size, lod).rgb; }
vec3 newer(vec2 v, float lod) { return textureLod(u_b, v_pos + v * (1.0 - u_t) / u_size, lod).rgb; }
float differ(vec2 v) {
    vec3 d = abs(older(v, 1.0) - newer(v, 1.0)), e = abs(older(v, 0.0) - newer(v, 0.0));
    return dot(d + 0.5 * e, vec3(0.3, 0.5, 0.2));
}
void main() {
    vec2 cell = 1.0 / vec2(textureSize(u_coarse, 0));
    // At the edge of something moving, the right motion is one of the neighbouring blocks'.
    vec2 v = texture(u_coarse, v_pos).xy;
    float low = differ(v) - 0.01;
    for (int i = 0; i < 5; i++) {
        vec2 o = i == 0 ? vec2(-1.0, 0.0) : i == 1 ? vec2(1.0, 0.0) : i == 2 ? vec2(0.0, -1.0) : vec2(0.0, 1.0);
        vec2 w = i == 4 ? vec2(0.0) : textureLod(u_coarse, v_pos + o * cell, 0.0).xy;
        float c = differ(w);
        if (c < low) { low = c; v = w; }
    }
    // Exactly the same in both pictures at the same place: a game's gauges, text, a pointer. Those
    // stay whole, whatever moves behind them.
    // (Only where there's an outline to keep: plain areas look the same even when they move.)
    const vec3 lum = vec3(0.3, 0.5, 0.2);
    float same = 0.0, lo = 1.0, hi = 0.0;
    for (int i = 0; i < 9; i++) {
        vec2 at = v_pos + vec2(i % 3 - 1, i / 3 - 1) * 2.0 / u_size;
        vec3 p = textureLod(u_a, at, 0.0).rgb, q = textureLod(u_b, at, 0.0).rgb;
        same += step(dot(abs(p - q), lum), 0.03);
        lo = min(lo, dot(p, lum));
        hi = max(hi, dot(p, lum));
    }
    vec3 here = abs(textureLod(u_a, v_pos, 0.0).rgb - textureLod(u_b, v_pos, 0.0).rgb);
    if (u_still > 0.5 && hi - lo > 0.2 && same > 4.5 && dot(here, lum) < 0.02) v = vec2(0.0);
    vec3 a = older(v, 0.0), b = newer(v, 0.0);
    // Seen in only one of the two pictures (just uncovered, or a cut): take the nearer picture
    // rather than a ghostly mix.
    float odd = smoothstep(0.12 * u_mix, 0.35 * u_mix, dot(abs(a - b), vec3(0.3, 0.5, 0.2)));
    out_color = vec4(mix(a, b, mix(u_t, step(0.5, u_t), odd)), 1.0);
}
"#;

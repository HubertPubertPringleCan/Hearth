// What never moves in the koi pond, painted once for each size of the window, so it can take its
// time. u_part 0: the bottom (how much light falls there is in the alpha). 1: what stands over the
// water, rocks and path (how much of it covers the water is in the alpha).
uniform float u_part;

vec2 turn(vec2 p, float a) { float s = sin(a), c = cos(a); return vec2(p.x * c - p.y * s, p.x * s + p.y * c); }
// Cracks and folds.
float ridged(vec2 p) {
    float a = 0.5, s = 0.0;
    for (int i = 0; i < 5; i++) { s += a * (1.0 - abs(2.0 * noise(p) - 1.0)); p = turn(p, 0.7) * 2.07 + 9.3; a *= 0.5; }
    return s;
}

// ---- The bottom: river stones of three sizes, one layer in the gaps of the other.
// How high (x) and which one (y).
vec2 stones(vec2 p, float full) {
    p += 0.16 * vec2(noise(p * 1.7 + 3.0), noise(p * 1.7 + 41.0));
    vec2 i = floor(p), f = fract(p), best = vec2(0.0);
    for (int y = -1; y <= 1; y++) for (int x = -1; x <= 1; x++) {
        vec2 g = vec2(x, y), k = i + g;
        float id = hash(k + 7.3);
        if (id > full) continue;
        vec2 o = turn(g + vec2(hash(k), hash(k + 31.7)) * 0.6 + 0.2 - f, 6.28 * hash(k + 3.1));
        o /= vec2(0.66, 0.46) * (0.72 + 0.38 * hash(k + 5.9));
        float d = dot(o, o), h = sqrt(max(1.0 - d, 0.0)) * (0.55 + 0.45 * hash(k + 17.0));
        if (h > best.x) best = vec2(h, id / full);
    }
    return best;
}
// Height, which, size.
vec3 bottom(vec2 q) {
    vec2 a = stones(q * 11.0, 0.42), b = stones(q * 23.0 + 5.0, 0.85), c = stones(q * 52.0 + 9.0, 1.0);
    vec3 r = vec3(c.x * 0.016, c.y, 2.0);
    float hb = b.x * 0.034, ha = a.x * 0.070;
    if (hb > r.x) r = vec3(hb, b.y, 1.0);
    if (ha > r.x) r = vec3(ha, a.y, 0.0);
    return r;
}
vec4 bed(vec2 q) {
    float e = 0.0011;
    vec3 h = bottom(q);
    vec2 g = vec2(bottom(q + vec2(e, 0)).x - bottom(q - vec2(e, 0)).x, bottom(q + vec2(0, e)).x - bottom(q - vec2(0, e)).x) / (2.0 * e);
    g += 0.25 * (vec2(noise(q * 190.0), noise(q * 190.0 + 50.0)) - 0.5);
    vec3 n = normalize(vec3(-g * 0.75, 1.0));
    float id = fract(h.y * 7.31 + h.z * 0.37);
    vec3 tone = mix(vec3(0.20, 0.21, 0.21), vec3(0.31, 0.29, 0.25), id);
    if (id > 0.62) tone = vec3(0.34, 0.25, 0.18);
    if (id > 0.80) tone = vec3(0.16, 0.19, 0.20);
    if (id > 0.94) tone = vec3(0.52, 0.50, 0.45);
    tone *= 0.72 + 0.56 * fbm(q * 90.0 + id * 40.0);
    // A little algae where it's sheltered.
    tone = mix(tone, vec3(0.13, 0.19, 0.10), 0.55 * smoothstep(0.45, 0.75, fbm(q * 7.0)) * (1.0 - 0.5 * n.z));
    float lit = 0.34 + 0.95 * max(dot(n, normalize(vec3(-0.45, -0.60, 0.62))), 0.0);
    lit *= mix(0.30, 1.0, smoothstep(0.0, 0.022, h.x));
    // Lamps under water: by the falls, and the candles. The rest stays deep and dark.
    float lamps = 0.75 * exp(-length((q - vec2(0.27, 0.27)) * vec2(0.8, 1.0)) * 3.2);
    lamps += 0.60 * min(candlelight(q, 0.0), 1.1);
    lamps += 0.48 * exp(-length(q - vec2(0.10, 0.98)) * 3.2);
    float deep = fbm(q * 1.9 + 4.0);
    float light = clamp(0.36 + lamps - 0.22 * smoothstep(0.35, 0.65, deep), 0.10, 1.0);
    vec3 c = tone * lit * light * mix(vec3(0.62, 0.95, 0.95), vec3(1.10, 1.0, 0.82), clamp(lamps, 0.0, 1.0));
    c = mix(c, vec3(0.010, 0.066, 0.076), 0.62 - 0.44 * light);
    return vec4(c, light);
}

// ---- Rocks at the top left: piled slate, worn round by the water.
float rock(vec2 q, vec2 at, vec2 size, float a, float high, float id) {
    vec2 o = turn(q - at, a) / size;
    if (dot(o, o) > 2.6) return 0.0;
    o += 0.20 * (vec2(noise(o * 2.1 + id * 7.0), noise(o * 2.1 + id * 13.0 + 20.0)) - 0.5);
    float d = pow(pow(abs(o.x), 3.0) + pow(abs(o.y), 3.0), 1.0 / 3.0);
    d += 0.10 * (ridged(o * 1.6 + id * 5.0) - 0.5);
    // Steep at the sides and nearly flat on top.
    return d < 1.0 ? high * pow(1.0 - pow(d, 3.2), 0.5) : 0.0;
}
float pile(vec2 q) {
    float h = 0.0;
    // Behind, higher up.
    h = max(h, rock(q, vec2(0.045, 0.030), vec2(0.105, 0.075), 0.15, 0.085, 1.0));
    h = max(h, rock(q, vec2(0.235, -0.012), vec2(0.120, 0.050), -0.03, 0.080, 2.0));
    h = max(h, rock(q, vec2(0.400, 0.012), vec2(0.092, 0.058), -0.22, 0.072, 3.0));
    h = max(h, rock(q, vec2(0.515, -0.008), vec2(0.060, 0.045), 0.20, 0.050, 4.0));
    // The ledge in the middle of the falls.
    h = max(h, rock(q, vec2(0.235, 0.070), vec2(0.088, 0.046), 0.04, 0.058, 5.0));
    // On either side of the water.
    h = max(h, rock(q, vec2(0.128, 0.108), vec2(0.064, 0.056), 0.35, 0.060, 6.0));
    h = max(h, rock(q, vec2(0.345, 0.092), vec2(0.064, 0.052), -0.30, 0.056, 7.0));
    h = max(h, rock(q, vec2(0.030, 0.142), vec2(0.062, 0.050), -0.25, 0.046, 8.0));
    h = max(h, rock(q, vec2(0.440, 0.076), vec2(0.045, 0.034), 0.30, 0.036, 9.0));
    // Small ones at the water's edge.
    h = max(h, rock(q, vec2(0.145, 0.182), vec2(0.036, 0.027), 0.2, 0.026, 10.0));
    h = max(h, rock(q, vec2(0.090, 0.192), vec2(0.030, 0.023), -0.4, 0.022, 11.0));
    h = max(h, rock(q, vec2(0.338, 0.160), vec2(0.034, 0.024), 0.5, 0.024, 12.0));
    h = max(h, rock(q, vec2(0.390, 0.134), vec2(0.026, 0.020), -0.2, 0.020, 13.0));
    h = max(h, rock(q, vec2(0.020, 0.212), vec2(0.036, 0.026), 0.1, 0.022, 14.0));
    h = max(h, rock(q, vec2(0.505, 0.060), vec2(0.026, 0.019), -0.5, 0.018, 15.0));
    return h;
}
float rough(vec2 q) { return pile(q) + 0.0075 * ridged(q * 19.0) + 0.0022 * fbm(q * 120.0); }

// How far out q is on slab i: 1 at its edge. Cut by hand, so no two are alike.
float edge(vec2 q, int i) {
    vec4 b = slab(i);
    float k = float(i) + 1.0;
    vec2 o = turn(q - b.xy, -slab_turn(i)) / b.zw;
    if (dot(o, o) > 3.5) return 9.0;
    // (One end narrower than the other.)
    o.y *= 1.0 + 0.16 * (hash(vec2(k, 1.0)) - 0.5) * 2.0 * o.x;
    o.x *= 1.0 + 0.14 * (hash(vec2(k, 2.0)) - 0.5) * 2.0 * o.y;
    o += 0.15 * (vec2(noise(o * 1.5 + k * 7.0), noise(o * 1.5 + k * 11.0 + 40.0)) - 0.5) + 0.035 * (vec2(noise(o * 7.0 + k), noise(o * 7.0 + k + 20.0)) - 0.5);
    return pow(pow(abs(o.x), 4.2) + pow(abs(o.y), 4.2), 1.0 / 4.2);
}
// And how high it is there: nearly flat, with worn edges.
float top(vec2 q, int i) {
    float d = min(edge(q, i), 1.0);
    return 0.016 * sqrt(max(1.0 - pow(d, 9.0), 0.0)) + 0.0030 * fbm(q * 17.0) + 0.0003 * noise(q * 210.0);
}

// A fern's frond, from `from` towards angle a: how much covers (x), how light (y).
vec2 frond(vec2 q, vec2 from, float a, float len, float bow) {
    vec2 o = turn(q - from, -a) / len;
    if (o.x < 0.0 || o.x > 1.0 || abs(o.y) > 0.55) return vec2(0.0);
    o.y -= bow * o.x * o.x;
    float side = sign(o.y), y = abs(o.y), reach = 0.27 * pow(sin(3.1416 * pow(o.x * 0.94 + 0.03, 0.72)), 0.8);
    // Leaflets lean forward.
    float u = (o.x - y * 0.55) * 21.0 + 0.25 * side, g = abs(fract(u) - 0.5) * 2.0;
    float shape = 0.86 * sqrt(max(1.0 - pow(y / max(reach, 0.001), 1.7), 0.0));
    float leaf = y < reach ? smoothstep(0.10, -0.10, g - shape) : 0.0;
    float stem = smoothstep(0.010, 0.005, y);
    return vec2(max(leaf, stem), 0.50 + 0.38 * (1.0 - g) + 0.20 * side + 0.25 * o.x - 0.5 * exp(-y * 40.0) * (1.0 - stem));
}

void main() {
    vec2 q = wide(v_pos);
    if (u_part < 0.5) { out_color = bed(q); return; }
    float px = abs(dFdy(q.y));
    vec4 c = vec4(0.0);
    // Rocks.
    float base = pile(q);
    if (base > 0.0 || q.x < 0.7 && q.y < 0.35) {
        float e = 0.0010, h = rough(q);
        vec2 g = vec2(rough(q + vec2(e, 0)) - rough(q - vec2(e, 0)), rough(q + vec2(0, e)) - rough(q - vec2(0, e))) / (2.0 * e);
        vec3 n = normalize(vec3(-g * 0.85, 1.0));
        vec3 tone = mix(vec3(0.115, 0.120, 0.128), vec3(0.235, 0.220, 0.200), fbm(q * 15.0 + 3.0));
        tone *= 0.70 + 0.60 * noise(vec2(q.x * 30.0, q.y * 240.0 + 14.0 * noise(q * 20.0)));
        float shade = 0.20 + 1.10 * max(dot(n, normalize(vec3(0.42, -0.45, 0.62))), 0.0);
        // Dark where they meet.
        float round_ = 0.0;
        for (int i = 0; i < 8; i++) { float a = float(i) * 0.785; round_ += max(pile(q + 0.016 * vec2(cos(a), sin(a))) - base, 0.0); }
        shade *= exp(-round_ * 9.0) * mix(0.45, 1.0, smoothstep(0.0, 0.030, base));
        vec3 warm = vec3(1.0, 0.80, 0.56);
        vec3 r = tone * shade * mix(vec3(0.75, 0.88, 1.0), warm, 0.65);
        // Lit from the foot of the falls.
        vec2 to = q - vec2(0.235, 0.215);
        r += tone * warm * 1.5 * exp(-length(to) * 11.0) * (0.35 + 0.65 * max(dot(n.xy, -normalize(to)), 0.0));
        // Wet near the water: darker, and it shines.
        float wet = smoothstep(0.045, 0.012, base) + 0.9 * exp(-pow((q.x - 0.235) / 0.095, 2.0)) * smoothstep(0.24, 0.16, q.y);
        wet = clamp(wet, 0.0, 1.0);
        r *= 1.0 - 0.42 * wet;
        r += warm * (0.10 + 0.55 * wet) * pow(max(dot(n, normalize(vec3(0.30, -0.42, 0.85))), 0.0), 38.0) * shade;
        // Moss, on top and in the shade.
        float moss = smoothstep(0.50, 0.66, fbm(q * 13.0 + 20.0) + 0.16 * n.z - 0.08) * (1.0 - wet * 0.8) * smoothstep(0.004, 0.02, base);
        vec3 green = mix(vec3(0.045, 0.085, 0.022), vec3(0.17, 0.24, 0.065), noise(q * 260.0) * 0.6 + 0.4 * noise(q * 90.0));
        r = mix(r, green * (0.35 + 0.85 * shade), moss * 0.88);
        c = vec4(r, 1.0) * smoothstep(0.0, 0.006, base);
    }
    // Ferns growing out between them.
    for (int i = 0; i < 13; i++) {
        float k = float(i), left = step(k, 5.5);
        vec2 from = left > 0.5 ? vec2(0.072, 0.072) : vec2(0.418, 0.030);
        float n = left > 0.5 ? k / 5.0 : (k - 6.0) / 6.0;
        float a = left > 0.5 ? mix(-0.35, 2.75, n) : mix(-0.30, 2.60, n);
        a += 0.25 * (hash(vec2(k, 4.0)) - 0.5);
        float len = (left > 0.5 ? 0.105 : 0.115) * (0.75 + 0.5 * hash(vec2(k, 9.0)));
        float bow = 0.30 * (hash(vec2(k, 2.0)) - 0.5);
        vec2 s = frond(q - vec2(-0.005, 0.009), from, a, len, bow);
        c.rgb *= 1.0 - 0.55 * s.x;
        c.a = max(c.a, 0.5 * s.x);
        vec2 f = frond(q, from, a, len, bow);
        vec3 green = mix(vec3(0.020, 0.060, 0.022), vec3(0.155, 0.270, 0.085), clamp(f.y, 0.0, 1.0)) * (0.75 + 0.4 * hash(vec2(k, 6.0)));
        c = mix(c, vec4(green, 1.0), f.x);
    }
    // The path: thick slabs of pale limestone, standing just out of the water.
    for (int i = 0; i < SLABS; i++) {
        float e = 0.0009, d = edge(q, i);
        if (d > 1.05) continue;
        vec4 b = slab(i);
        float k = float(i) + 1.0, id = hash(vec2(k, 5.0)), on = smoothstep(px / b.w, -px / b.w, d - 1.0);
        vec2 g = vec2(top(q + vec2(e, 0), i) - top(q - vec2(e, 0), i), top(q + vec2(0, e), i) - top(q - vec2(0, e), i)) / (2.0 * e);
        vec3 n = normalize(vec3(-g, 1.0));
        // Cloudy, with a few fine veins and pores.
        vec2 w = turn(q, slab_turn(i) + id) + k * 3.0;
        vec3 tone = mix(vec3(0.80, 0.81, 0.81), vec3(0.97, 0.96, 0.94), smoothstep(0.25, 0.70, fbm(w * vec2(16.0, 30.0))));
        float vein = abs(fbm(w * vec2(9.0, 15.0) + 30.0) - 0.47);
        tone *= 1.0 - 0.34 * smoothstep(0.014, 0.0, vein) * noise(w * 21.0);
        tone *= 0.94 + 0.10 * noise(w * 230.0) - 0.12 * smoothstep(0.84, 0.95, noise(w * 190.0 + 9.0));
        tone *= mix(vec3(1.0), vec3(1.03, 0.98, 0.91), id);
        float lit = 0.22 + 0.72 * max(dot(n, normalize(vec3(-0.40, -0.55, 0.73))), 0.0);
        vec3 r = tone * lit * vec3(0.74, 0.79, 0.81);
        // The sides go down into the water: wet, and a little green.
        float low = smoothstep(0.90, 1.0, d);
        r *= 1.0 - 0.62 * low;
        r = mix(r, r * vec3(0.72, 0.92, 0.70), smoothstep(0.84, 0.97, d + 0.14 * (noise(q * 60.0) - 0.5)) * 0.7);
        c = mix(c, vec4(r, 1.0), on);
    }
    // Candles of thick wax, burnt down a little.
    for (int i = 0; i < CANDLES; i++) {
        vec3 b = candle(i);
        vec2 o = q - b.xy;
        float r = 0.0135 * b.z, d = length(o) / r, m = px / r;
        if (d > 3.0) continue;
        // (Wax that ran down and set.)
        float run = 1.0 + 0.22 * smoothstep(0.45, 0.8, noise(vec2(atan(o.y, o.x) * 1.9 + float(i) * 7.0, 2.0)));
        c.rgb *= 1.0 - 0.45 * smoothstep(run * 1.35, run * 0.8, d) * c.a;
        c.rgb = mix(c.rgb, vec3(0.36, 0.33, 0.28), smoothstep(run + m, run - m, d));
        c.rgb = mix(c.rgb, vec3(0.44, 0.39, 0.31), smoothstep(1.0 + m, 1.0 - m, d));
        c.rgb = mix(c.rgb, vec3(0.40, 0.27, 0.13), smoothstep(0.80, 0.55, d));
    }
    // (Not multiplied by the cover, so it can be blended as it is.)
    out_color = vec4(c.rgb, c.a);
}

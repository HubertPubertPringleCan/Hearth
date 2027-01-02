// The koi pond: a dark pool in the lobby of a hotel at night, seen from above. u_a has the bottom
// and u_b the rocks and the path (see still.glsl); here is the water, what the light does in it,
// and who lives there.
uniform sampler2D u_a;
uniform sampler2D u_b;

const vec2 FOOT = vec2(0.235, 0.208);
vec2 turn(vec2 p, float a) { float s = sin(a), c = cos(a); return vec2(p.x * c - p.y * s, p.x * s + p.y * c); }

// Threads of light on the bottom.
float caustic(vec2 p, float t) {
    vec2 q = mod(p, 6.28318) - 250.0, i = q;
    float c = 1.0;
    for (int n = 0; n < 4; n++) {
        float k = t * (1.0 - 3.5 / float(n + 1));
        i = q + vec2(cos(k - i.x) + sin(k + i.y), sin(k - i.y) + cos(k + i.x));
        c += 1.0 / length(vec2(q.x / (sin(i.x + k) * 200.0), q.y / (cos(i.y + k) * 200.0)));
    }
    c = 1.17 - pow(c / 4.0, 1.4);
    return min(pow(abs(c), 8.0), 1.6);
}
// A ring running outwards: which way and how steep the water stands.
vec2 wave(vec2 o, float front, float thin, float many) {
    float d = length(o), x = d - front;
    return o / max(d, 1e-4) * cos(x * many) * exp(-x * x * thin);
}
// How the surface slopes.
vec2 slope(vec2 q, float t) {
    vec2 s = vec2(0.0);
    float bend = 2.2 * noise(q * 3.1 + t * 0.10);
    s += vec2(0.80, 0.60) * cos(dot(q, vec2(0.80, 0.60)) * 17.0 + t * 0.9 + bend);
    s += vec2(-0.50, 0.87) * cos(dot(q, vec2(-0.50, 0.87)) * 24.0 + t * 1.1 - bend * 1.3);
    s += vec2(0.26, -0.97) * 0.7 * cos(dot(q, vec2(0.26, -0.97)) * 39.0 + t * 1.5 + bend * 1.7);
    s += vec2(-0.97, -0.22) * 0.5 * cos(dot(q, vec2(-0.97, -0.22)) * 61.0 + t * 1.9 - bend * 2.0);
    s *= 0.16;
    // From the falls.
    vec2 o = (q - FOOT) * vec2(0.85, 1.0);
    float d = length(o), wob = 1.3 * noise(q * 9.0 + t * 0.3);
    s += o / max(d, 1e-4) * (sin(d * 92.0 - t * 6.0 + wob * 2.0) + 0.6 * sin(d * 147.0 - t * 8.3 - wob * 3.0)) * 0.42 * exp(-d * 7.5);
    // From the last click: a few rings, one after the other.
    vec2 k = q - wide(u_click.xy);
    float age = u_click.z;
    if (age < 5.0) s += wave(k, age * 0.21, 700.0, 150.0) * 1.5 * exp(-age * 1.25) * smoothstep(0.0, 0.08, age);
    return s;
}

// ---- Koi. Lengths are in units of the koi, x runs from the tip of the tail (-1.35) to the nose (1).
// Where its spine is: it bends into a turn, and a wave runs down it, wider towards the tail.
float spine(float x, float phase, float bend) {
    float b = 1.0 - x, far = b / 2.35;
    return bend * 0.15 * (x + 0.05) * (x + 0.05) + (0.016 + 0.20 * far * far) * sin(phase + x * 2.5);
}
// Half as wide as it is at x.
float girth(float x) {
    float u = clamp((1.0 - x) / 1.62, 0.0, 1.0);
    return 0.475 * pow(u, 0.50) * pow(1.0 - u, 0.80) + 0.046 * smoothstep(0.0, 0.7, u);
}
// A fin like a fan, from its root: how much covers (x) and how light (y).
vec2 fan(vec2 o, float a, float len, float open, float soft) {
    o = turn(o, -a);
    float d = length(o) / len, v = atan(o.y, o.x) / open;
    if (abs(v) > 1.25 || d > 1.2) return vec2(0.0);
    float end = 1.0 - 0.30 * v * v - 0.12 * v;
    float in_ = smoothstep(soft / len, -soft / len, d - end) * smoothstep(1.0, 0.86, abs(v));
    float rays = 0.5 + 0.5 * cos(v * 30.0);
    return vec2(in_ * mix(0.86, 0.34, smoothstep(0.1, 1.0, d)), (0.72 + 0.28 * rays) * mix(1.0, 0.82, d));
}
struct Koi { float body; vec2 fins; vec2 tail; float x; float y; float w; };
Koi koi(vec2 f, float phase, float bend, float soft) {
    Koi k;
    float s = spine(f.x, phase, bend), lean = (spine(f.x + 0.02, phase, bend) - s) / 0.02;
    k.x = f.x;
    k.y = (f.y - s) / sqrt(1.0 + lean * lean);
    k.w = girth(f.x);
    float ends = smoothstep(1.0 + soft * 0.5, 1.0 - soft, f.x) * smoothstep(-0.70, -0.60, f.x);
    k.body = smoothstep(soft, -soft, abs(k.y) - k.w) * ends;
    // Breast and belly fins paddle slowly.
    float side = k.y < 0.0 ? -1.0 : 1.0;
    vec2 m = vec2(k.x, abs(k.y));
    k.fins = fan(m - vec2(0.43, 0.17), 2.08 + 0.24 * sin(phase * 0.5 + side * 0.7), 0.44, 0.52, soft);
    vec2 belly = fan(m - vec2(-0.10, 0.15), 2.45 + 0.14 * sin(phase * 0.5 + 1.5 + side), 0.25, 0.42, soft);
    if (belly.x > k.fins.x) k.fins = belly;
    // The tail: two long lobes, thin as silk.
    k.tail = vec2(0.0);
    float t = (-0.52 - f.x) / 0.84;
    if (t > 0.0 && t < 1.05) {
        float wide_ = 0.045 + 0.25 * pow(t, 0.85) * (1.0 - 0.18 * t), v = k.y / wide_;
        float end = 0.50 + 0.50 * pow(min(abs(v) * 1.12, 1.0), 1.5) - 0.20 * smoothstep(0.80, 1.05, abs(v));
        float in_ = smoothstep(1.0 + soft * 5.0, 1.0 - soft * 5.0, abs(v)) * smoothstep(soft * 1.4, -soft * 1.4, t - end);
        float rays = 0.5 + 0.5 * cos(v * 26.0 + 2.0 * t);
        k.tail = vec2(in_ * mix(0.95, 0.30, smoothstep(0.0, 1.0, t / max(end, 0.1))), 0.70 + 0.30 * rays);
    }
    return k;
}
// Patches with crisp edges, as if inked.
float patches(vec2 p, float seed, float from) {
    p += seed * vec2(91.0, 37.0);
    float n = noise(p * 1.9) * 0.68 + noise(p * 4.3 + 7.0) * 0.24 + noise(p * 11.0) * 0.08;
    return smoothstep(from - 0.018, from + 0.018, n);
}
// Its coat, and how much that shines like metal (w).
vec4 coat(Koi k, float seed) {
    vec2 p = vec2(k.x, k.y * 1.25);
    float kind = floor(seed * 5.0), v = abs(k.y) / max(k.w, 0.02);
    vec3 white = vec3(0.93, 0.90, 0.84), red = mix(vec3(0.80, 0.105, 0.025), vec3(0.90, 0.22, 0.04), fract(seed * 17.0)), ink = vec3(0.022, 0.024, 0.032);
    // (The nose, the belly and the root of the tail stay white.)
    float back = smoothstep(1.02, 0.80, v) * smoothstep(-0.60, -0.48, k.x) * smoothstep(0.90, 0.80, k.x);
    if (kind == 1.0) {
        // Gold all over.
        return vec4(mix(vec3(0.86, 0.50, 0.10), vec3(0.96, 0.70, 0.27), smoothstep(0.45, 0.95, k.x + 0.25 * noise(p * 6.0))), 1.0);
    }
    if (kind == 4.0) {
        // White, with a red sun on its head.
        float sun = length((vec2(k.x, k.y) - vec2(0.60, 0.0)) * vec2(1.0, 1.1)) + 0.02 * noise(p * 14.0 + seed * 50.0);
        float c = smoothstep(0.125, 0.105, sun);
        return vec4(mix(white, red, c), 0.25);
    }
    float r = patches(p, seed, 0.47) * back;
    vec3 c = mix(white, red, r);
    if (kind == 2.0) c = mix(c, ink, patches(p * 1.9 + 4.0, seed + 0.31, 0.63) * smoothstep(0.66, 0.55, k.x));
    if (kind == 3.0) c = mix(c, ink, patches(vec2(p.x * 1.25, p.y * 0.8) + 9.0, seed + 0.57, 0.49));
    return vec4(c, 0.0);
}

// Lilies: a leaf's place, its size, whether it blooms.
vec4 leaf(int i) {
    float a = u_aspect;
    if (i == 0) return vec4(0.150, 0.800, 0.056, 0.0);
    if (i == 1) return vec4(0.262, 0.872, 0.045, 1.0);
    if (i == 2) return vec4(0.130, 0.918, 0.040, 0.0);
    if (i == 3) return vec4(0.222, 0.968, 0.050, 0.0);
    if (i == 4) return vec4(0.338, 0.955, 0.031, 0.0);
    if (i == 5) return vec4(a * 0.80 - 0.235, 0.140, 0.044, 0.0);
    if (i == 6) return vec4(a * 0.80 - 0.305, 0.198, 0.031, 2.0);
    if (i == 7) return vec4(a * 0.94, 0.150, 0.050, 1.0);
    if (i == 8) return vec4(a * 0.94 + 0.082, 0.205, 0.035, 0.0);
    if (i == 9) return vec4(a * 0.94 + 0.030, 0.055, 0.037, 0.0);
    if (i == 10) return vec4(a * 0.62, 0.930, 0.040, 0.0);
    return vec4(a * 0.62 + 0.078, 0.965, 0.029, 0.0);
}

vec3 scene(vec2 p) {
    vec2 at = wide(p);
    float t = u_time, px = abs(dFdy(at.y));
    vec2 s = slope(at, t), size = vec2(u_aspect, 1.0);
    // What's under water is seen through the slope of its surface.
    vec2 q = at - s * 0.0085;
    vec4 bed = texture(u_a, q / size);
    float light = bed.a, threads = caustic(turn(q, 0.5) * 8.5 + s * 0.12, t * 0.42 + 9.0) * smoothstep(0.02, 0.60, light);
    vec3 c = bed.rgb * (0.98 + threads * vec3(2.3, 2.6, 2.3));
    c += vec3(0.040, 0.105, 0.100) * threads * 0.75;

    // Shadows on the bottom first, then food and koi.
    for (int pass = 0; pass < 2; pass++) for (int i = 0; i < 24; i++) {
        if (float(i) >= u_count) break;
        vec4 b = u_toy[i], m = u_toy2[i];
        vec2 o = q - b.xy;
        if (pass == 0) o -= b.z < 0.011 ? vec2(0.006, 0.014) : vec2(0.018, 0.040);
        float reach = length(o);
        if (reach > b.z * 1.55 + 0.02) continue;
        if (b.z < 0.011) {
            // A pellet.
            if (pass == 0) { c *= 1.0 - 0.45 * smoothstep(b.z * 1.6, 0.0, reach); continue; }
            o = at - b.xy;
            float d = length(o) / b.z;
            vec3 crumb = vec3(0.50, 0.27, 0.10) * (0.55 + 0.75 * sqrt(max(1.0 - d * d, 0.0)) - 0.25 * (o.x + o.y) / b.z);
            c = mix(c, crumb, smoothstep(1.0 + px / b.z, 1.0 - px / b.z, d));
            c += vec3(0.5, 0.6, 0.6) * 0.16 * exp(-pow((d - 1.8 - 0.4 * sin(t * 3.0 + m.z * 20.0)) * 3.5, 2.0));
            continue;
        }
        float fast = length(m.xy);
        vec2 dir = m.xy / max(fast, 1e-4), side = vec2(-dir.y, dir.x);
        vec2 f = vec2(dot(o, dir), dot(o, side)) / b.z;
        // (How much it bends comes in the length of its direction.)
        float bend = clamp(fast - 2.0, -1.0, 1.0), soft = pass == 0 ? 0.085 : max(0.75 * px / b.z, 0.012);
        Koi k = koi(f, b.w, bend, soft);
        if (pass == 0) { c *= 1.0 - 0.58 * max(k.body, max(k.fins.x * 0.45, k.tail.x * 0.55)); continue; }
        vec4 dress = coat(k, m.z);
        float kind = floor(m.z * 5.0);
        vec3 silk = kind == 1.0 ? vec3(0.95, 0.68, 0.30) : vec3(0.88, 0.87, 0.84);
        float glow = 0.42 + 0.62 * light + 0.50 * threads;
        vec3 tint = mix(vec3(0.72, 0.92, 0.92), vec3(1.04, 0.98, 0.88), light);
        // Fins, darker at the root of some.
        vec3 fin = silk;
        if (kind == 3.0) fin = mix(vec3(0.06), silk, smoothstep(0.12, 0.34, abs(k.y)));
        c = mix(c, fin * k.fins.y * glow * tint * 0.92, k.fins.x * 0.80);
        vec3 tail = mix(dress.rgb, silk, smoothstep(-0.62, -0.95, k.x));
        c = mix(c, tail * k.tail.y * glow * tint * 0.92, k.tail.x * 0.85);
        if (k.body > 0.0) {
            // Round, with light from above and a little to the left.
            float v = clamp(k.y / max(k.w, 0.02), -1.0, 1.0), up = sqrt(1.0 - v * v);
            vec3 n = vec3(side * v * 0.92, up);
            float lit = 0.30 + 0.80 * max(dot(n, normalize(vec3(-0.35, -0.50, 0.80))), 0.0);
            vec3 skin = dress.rgb;
            // Scales, like a net over its back; none on the head.
            float scaled = smoothstep(0.44, 0.30, k.x) * smoothstep(1.0, 0.7, abs(v)) * smoothstep(0.030, 0.012, px / b.z);
            vec2 sc = vec2(k.x * 9.5 + abs(k.y) * 11.0, k.x * 9.5 - abs(k.y) * 11.0);
            vec2 cell = abs(fract(sc) - 0.5);
            float net = smoothstep(0.30, 0.50, max(cell.x, cell.y));
            skin *= 1.0 - scaled * net * (0.17 + 0.20 * dress.w);
            // Gill covers, and the crease behind the head.
            float gill = abs(length(vec2(k.x - 0.74, k.y * 1.15)) - 0.325);
            skin *= 1.0 - 0.26 * smoothstep(0.022, 0.0, gill) * step(k.x, 0.62) * smoothstep(0.15, 0.55, abs(v));
            skin *= 1.0 - 0.10 * smoothstep(0.05, 0.0, abs(k.x - 0.96 + 0.35 * abs(k.y)));
            skin *= lit;
            // Wet: a streak along the back, broken up by the scales.
            float shine = pow(max(dot(n, normalize(vec3(-0.22, -0.34, 0.92))), 0.0), 26.0);
            skin += mix(vec3(0.85, 0.92, 0.95), vec3(1.0, 0.86, 0.55), dress.w) * shine * (0.20 + 0.20 * dress.w) * (1.0 - 0.5 * scaled * net);
            c = mix(c, skin * glow * tint, k.body);
            // The fin on its back, laid flat and swaying.
            float fx = (0.26 - k.x) / 0.62;
            if (fx > 0.0 && fx < 1.0) {
                float fy = k.y - 0.035 * fx * sin(b.w + 1.0), fw = 0.040 * sqrt(fx) * (1.0 - fx * fx) + 0.004;
                float on = smoothstep(soft, -soft, abs(fy) - fw);
                c *= 1.0 - 0.30 * smoothstep(0.05, 0.0, abs(fy + 0.03 * (side.y > 0.0 ? -1.0 : 1.0)) - fw) * k.body * (1.0 - on);
                c = mix(c, mix(dress.rgb, silk, 0.30) * (0.90 + 0.06 * cos(fx * 60.0)) * glow * tint, on * 0.80);
            }
            // Eyes, out at the sides, and nostrils.
            vec2 e = vec2(k.x - 0.735, abs(k.y) - 0.158);
            c = mix(c, vec3(0.55, 0.42, 0.22) * glow, smoothstep(0.040 + soft, 0.040 - soft, length(e)) * 0.7 * k.body);
            c = mix(c, vec3(0.010), smoothstep(0.029 + soft, 0.029 - soft, length(e)));
            c += 0.7 * smoothstep(0.012 + soft, 0.0, length(e - vec2(0.006, -0.010))) * glow;
            c *= 1.0 - 0.45 * smoothstep(0.014 + soft, 0.0, length(vec2(k.x - 0.885, abs(k.y) - 0.055)));
        }
        // A ring where it took something.
        float mouth = length(at - b.xy - dir * b.z) - (1.0 - m.w) * 0.055;
        c += vec3(0.5, 0.62, 0.62) * 0.55 * m.w * exp(-mouth * mouth * 120000.0);
    }

    // Candlelight on the water, broken up by the waves.
    float warm = candlelight(at + s * 0.020, t);
    c *= 1.0 + vec3(1.30, 0.75, 0.30) * warm;
    c += vec3(1.0, 0.55, 0.20) * warm * (0.030 + 0.16 * smoothstep(0.02, 0.22, dot(s, vec2(0.45, -0.75))));

    // The surface: the slats of the lobby's ceiling in it, drawn out by the waves.
    vec2 r = at + s * vec2(0.030, 0.045);
    float slats = smoothstep(0.35, 1.0, sin((r.x * 0.94 + r.y * 0.34) * 34.0));
    c += vec3(0.30, 0.22, 0.14) * 0.110 * slats * smoothstep(0.15, 0.75, noise(r * 2.3 + 8.0));
    float slant = dot(s, normalize(vec2(-0.5, -0.85)));
    c += vec3(0.34, 0.54, 0.58) * (0.075 * slant + 0.80 * pow(max(slant - 0.08, 0.0), 2.0));

    // Lilies, rocking a little.
    for (int i = 0; i < 12; i++) {
        vec4 f = leaf(i);
        float k = float(i) + 1.0, rad = f.z;
        vec2 l = at - f.xy - 0.0035 * vec2(sin(t * 0.5 + k), cos(t * 0.4 + k * 2.0));
        float d = length(l);
        if (d > rad * 1.7 + 0.02) continue;
        c *= 1.0 - 0.62 * smoothstep(rad * 1.12, rad * 0.72, length(l - vec2(0.007, 0.016)));
        float a = atan(l.y, l.x) + k * 1.9 + 0.05 * sin(t * 0.4 + k);
        a = mod(a + 3.14159, 6.28318) - 3.14159;
        float edge = rad * (1.0 + 0.020 * sin(a * 5.0 + k) + 0.012 * sin(a * 11.0 + k * 3.0));
        float in_ = smoothstep(px, -px, d - edge) * smoothstep(-px, px, (abs(a) - 0.20 + 0.10 * d / rad) * d);
        if (in_ > 0.0) {
            float x = d / rad, veins = abs(fract(a * 2.55 + 0.5) - 0.5) * d * 0.40;
            float fork = abs(abs(fract(a * 2.55) - 0.5) - 0.28 * smoothstep(0.55, 1.0, x)) * d * 0.40;
            vec3 g = mix(vec3(0.030, 0.092, 0.040), vec3(0.085, 0.190, 0.070), 0.45 * x + 0.55 * noise(l * 55.0 + k * 7.0));
            g *= 0.80 + 0.40 * hash(vec2(k, 2.0));
            g = mix(g, vec3(0.17, 0.27, 0.11), 0.50 * smoothstep(0.0016, 0.0004, min(veins, x > 0.55 ? fork : 1.0)) * smoothstep(1.0, 0.75, x));
            // Waxy, a little hollow, with the rim turned up.
            vec2 n = l / rad * (0.35 * x + 1.3 * smoothstep(0.88, 1.0, x)) + 0.25 * (vec2(noise(l * 70.0 + k), noise(l * 70.0 + k + 30.0)) - 0.5);
            g *= 0.95 - 0.75 * dot(n, vec2(-0.45, -0.70));
            g += vec3(0.80, 0.90, 0.85) * 0.14 * pow(max(1.0 - length(n + vec2(0.16, 0.24)) * 1.5, 0.0), 3.0);
            g = mix(g, vec3(0.20, 0.085, 0.045), 0.55 * smoothstep(0.945, 0.985, x));
            // Warm where the candles reach.
            g *= 1.0 + vec3(1.6, 1.0, 0.45) * warm;
            c = mix(c, g, in_);
        }
        if (f.w > 0.5) {
            // A lotus: rings of petals, one inside the other.
            float big = f.w > 1.5 ? 0.031 : 0.040;
            vec2 o = l + vec2(rad * 0.28, rad * 0.22);
            c *= 1.0 - 0.50 * smoothstep(big * 1.05, big * 0.45, length(o - vec2(0.004, 0.009)));
            for (int j = 0; j < 4; j++) {
                float e = float(j), many = 9.0 - e, len = big * (1.0 - 0.215 * e), step_ = 6.28318 / many;
                float pa = atan(o.y, o.x) + e * 0.37 + k, one = floor(pa / step_ + 0.5), pv = pa - one * step_;
                vec2 w = length(o) * vec2(cos(pv), sin(pv)) / len;
                float half_ = 0.335 * pow(max(sin(3.1416 * pow(clamp(w.x, 0.0, 1.0), 1.25)), 0.0), 0.75);
                float on = w.x < 1.0 ? smoothstep(px / len, -px / len, abs(w.y) - half_) : 0.0;
                vec3 pet = mix(vec3(0.96, 0.87, 0.86), vec3(0.83, 0.30, 0.46), smoothstep(0.35, 1.05, w.x) * (0.90 - 0.13 * e));
                pet *= 0.66 + 0.34 * smoothstep(0.15, 0.75, w.x) + 0.07 * e - 0.10 * hash(vec2(one, e));
                pet *= 1.0 - 0.28 * smoothstep(half_ * 0.45, half_, abs(w.y)) - 0.10 * smoothstep(0.03, 0.0, abs(w.y));
                c = mix(c, pet * 0.90, on);
            }
            float mid = length(o) / big;
            c = mix(c, vec3(0.86, 0.58, 0.16) * (0.65 + 0.5 * noise(o * 900.0)), smoothstep(0.22, 0.17, mid));
            c = mix(c, vec3(0.42, 0.46, 0.14), smoothstep(0.11, 0.08, mid));
        }
    }

    // Rocks and slabs, with their shadow on the water.
    float shadow = texture(u_b, (at - vec2(0.008, 0.020)) / size).a;
    vec4 land = texture(u_b, p);
    c *= 1.0 - (at.x < 0.7 ? 0.45 : 0.62) * shadow;
    c = mix(c, land.rgb * (vec3(0.97) + vec3(0.92, 0.50, 0.16) * candlelight(at, t)), land.a);
    // The flames, leaning in the draught.
    for (int i = 0; i < CANDLES; i++) {
        vec3 b = candle(i);
        float k = float(i), d = length(at - b.xy);
        if (d > 0.12) continue;
        float f = 0.88 + 0.24 * (noise(vec2(t * 5.0, k * 9.0)) - 0.5);
        vec2 o = (at - b.xy) / (0.0052 * b.z) - vec2(0.35 * sin(t * 1.3 + k * 2.0) + 0.3 * (noise(vec2(t * 3.0, k)) - 0.5), -0.5);
        float fl = length(vec2(o.x * (1.0 + 0.35 * clamp(-o.y, -1.0, 1.5)), o.y * 0.62));
        c += vec3(1.0, 0.56, 0.20) * f * (0.20 * exp(-d * 95.0) + 0.06 * exp(-d * 30.0));
        c = mix(c, vec3(1.0, 0.72, 0.28), smoothstep(1.05, 0.55, fl) * 0.95);
        c = mix(c, vec3(1.0, 0.96, 0.82), smoothstep(0.70, 0.25, fl));
    }

    // The falls: over the edge, onto a ledge, and into the pond.
    vec2 w = at - vec2(FOOT.x, 0.0);
    if (abs(w.x) < 0.11 && at.y < FOOT.y + 0.02) {
        float ledge = 0.090 + 0.55 * w.x * w.x / 0.06 + 0.010 * (noise(vec2(at.x * 24.0, 2.0)) - 0.5);
        float low = step(ledge, at.y), from = mix(0.012, ledge, low), to = mix(ledge, FOOT.y, low);
        float v = clamp((at.y - from) / (to - from), 0.0, 1.0);
        // It falls faster and faster, and pulls apart into threads.
        float fall = sqrt(v + 0.02) * (to - from) * 13.0, x = w.x * (1.0 - 0.10 * v) + low * 0.31;
        float sway = 0.0022 * sin(at.y * 60.0 - t * 3.0);
        float a = noise(vec2((x + sway) * 210.0, fall * 1.6 - t * 3.6)), b = noise(vec2((x - sway) * 88.0 + 7.0, fall * 1.1 - t * 3.0)), e = noise(vec2(x * 430.0, fall * 3.4 - t * 5.2));
        float thread = a * 0.42 + b * 0.38 + e * 0.20;
        float half_ = 0.046 + 0.022 * smoothstep(0.05, 0.21, at.y) + 0.012 * (noise(vec2(at.y * 30.0 - t * 2.0, 3.0 + step(0.0, w.x) * 9.0)) - 0.5);
        float in_ = smoothstep(half_, half_ - 0.014, abs(w.x) + 0.012 * (b - 0.5)) * smoothstep(FOOT.y + 0.012, FOOT.y - 0.004, at.y);
        float lip = exp(-pow((v - 0.05) * 9.0, 2.0));
        vec3 glass = land.rgb * vec3(0.55, 0.75, 0.80) + vec3(0.020, 0.050, 0.060);
        float white = smoothstep(0.48, 0.88, thread + 0.08 * v - 0.03 * lip);
        vec3 fell = mix(glass, vec3(0.74, 0.84, 0.86), white * 0.74);
        fell += vec3(0.95, 0.86, 0.70) * (0.20 * lip * smoothstep(0.30, 0.70, b) + 0.10 * pow(a, 3.0));
        // Spray where it lands on the ledge.
        fell = mix(fell, vec3(0.80, 0.88, 0.88), 0.38 * exp(-pow((at.y - ledge) * 62.0, 2.0)) * smoothstep(0.12, 0.66, noise(vec2(w.x * 120.0 + t, at.y * 90.0 - t * 5.0))));
        c = mix(c, fell, in_ * 0.94);
    }
    // Foam at its foot, torn apart as it drifts away.
    vec2 fo = (at - FOOT) * vec2(0.62, 1.25) - vec2(0.0, 0.004);
    float fd = length(fo);
    if (fd < 0.16) {
        // (It flows outwards in two turns, one fading in while the other fades out.)
        vec2 drift = (at - FOOT) * 3.2;
        float churn = 0.0;
        for (int i = 0; i < 2; i++) {
            float go = fract(t * 0.55 + 0.5 * float(i)), one = float(i) * 17.0 + floor(t * 0.55 + 0.5 * float(i)) * 3.7;
            vec2 w = at - drift * go * 0.22 + 0.006 * vec2(noise(at * 40.0 + one), noise(at * 40.0 + one + 30.0));
            churn += (noise(w * 62.0 + one) * 0.50 + noise(w * 140.0 + one) * 0.30 + noise(w * 290.0 - one) * 0.20) * (1.0 - abs(2.0 * go - 1.0));
        }
        float foam = smoothstep(0.40, 0.85, churn + 0.36 - fd * 15.0);
        c = mix(c, vec3(0.72, 0.82, 0.83) * (0.72 + 0.45 * churn), foam * 0.58 * (1.0 - smoothstep(0.004, -0.022, at.y - FOOT.y + 0.014 * (churn - 0.5)) * smoothstep(0.046, 0.066, abs(w.x))));
        c += vec3(0.62, 0.60, 0.52) * 0.07 * exp(-fd * 28.0) * (0.6 + 0.5 * noise(at * 11.0 + vec2(t * 0.3, t * 0.7)));
    }

    // Night in the lobby: dimmer towards the corners. (And a grain too fine to see, against stripes.)
    c *= 1.06 - 0.62 * dot(p - 0.5, p - 0.5);
    return c + (hash(gl_FragCoord.xy * 0.731) - 0.5) / 255.0;
}

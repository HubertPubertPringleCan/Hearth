//! What the styles look like, as programs for the graphics card. Each style is a scene that moves
//! behind everything, and a material that panels, buttons and text boxes are made of.

/// Shared by all. `scene(p)`: p is 0..1 from the top left, and the colour there comes back.
pub const COMMON: &str = r#"
uniform float u_time;
uniform vec2 u_mouse;
uniform vec3 u_click;
uniform float u_aspect;
// What can be played with (see `toys`): place, size, hover; speed, seed, act.
uniform vec4 u_toy[24];
uniform vec4 u_toy2[24];
uniform float u_count;
in vec2 v_pos;
out vec4 out_color;
float hash(vec2 p) { p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
float noise(vec2 p) {
    vec2 i = floor(p), f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i), hash(i + vec2(1, 0)), f.x), mix(hash(i + vec2(0, 1)), hash(i + vec2(1, 1)), f.x), f.y);
}
float fbm(vec2 p) {
    float a = 0.5, s = 0.0;
    for (int i = 0; i < 4; i++) { s += a * noise(p); p = p * 2.03 + 17.1; a *= 0.5; }
    return s;
}
vec2 wide(vec2 p) { return vec2(p.x * u_aspect, p.y); }
// A ring running outwards from the last click.
float ring(vec2 q, float speed, float thin) {
    float d = length(q - wide(u_click.xy)) - u_click.z * speed;
    return exp(-d * d * thin) * exp(-u_click.z * 2.6);
}
vec3 scene(vec2 p);
void main() { out_color = vec4(clamp(scene(v_pos), 0.0, 1.0), 1.0); }
"#;

/// Frutiger Aero: blue sky, glossy hills, ribbons of light and soap bubbles that make way for the
/// pointer.
pub const AERO: &str = r#"
vec3 scene(vec2 p) {
    vec2 q = wide(p);
    vec2 cq = wide(u_click.xy);
    q += normalize(q - cq + 1e-4) * ring(q, 0.5, 500.0) * 0.012;
    float t = u_time;
    vec3 c = mix(vec3(0.10, 0.50, 0.90), vec3(0.74, 0.95, 1.0), smoothstep(0.0, 0.72, p.y));
    float sun = length(q - vec2(u_aspect * 0.84, 0.10));
    c += vec3(1.0, 0.97, 0.86) * (0.34 * exp(-sun * 4.0) + 0.6 * exp(-sun * 22.0));
    float cl = fbm(vec2(q.x * 1.7 - t * 0.025, p.y * 4.2 + t * 0.006));
    c = mix(c, vec3(1.0), smoothstep(0.46, 0.80, cl) * smoothstep(0.72, 0.2, p.y) * 0.85);
    for (int i = 0; i < 3; i++) {
        float k = float(i);
        float y = 0.46 + 0.055 * k + 0.07 * sin(q.x * 1.9 + t * (0.22 + 0.06 * k) + k * 1.3) + 0.025 * sin(q.x * 4.3 - t * 0.31);
        float d = p.y - y;
        c = mix(c, mix(vec3(0.35, 0.95, 1.0), vec3(0.72, 1.0, 0.45), k * 0.5), smoothstep(0.0, 0.004, d) * exp(-max(d, 0.0) * 13.0) * 0.42);
    }
    for (int i = 0; i < 2; i++) {
        float k = float(i);
        float y = 0.76 + 0.12 * k + 0.05 * sin(q.x * (1.5 - 0.5 * k) + 0.7 + k * 2.4) + 0.015 * sin(q.x * 4.1 + k);
        float d = p.y - y;
        vec3 g = mix(vec3(0.66, 0.93, 0.28), vec3(0.13, 0.60, 0.20), smoothstep(0.0, 0.26, d));
        g += 0.22 * exp(-d * 46.0) + 0.05 * sin(d * 90.0 - q.x * 6.0 + t * 0.6) * exp(-d * 9.0);
        c = mix(c, g, smoothstep(-0.001, 0.002, d));
    }
    for (int i = 0; i < 24; i++) {
        if (float(i) >= u_count) break;
        vec4 b = u_toy[i], m = u_toy2[i];
        vec2 o = q - b.xy;
        if (length(o) > b.z * 2.6) continue;
        float pop = m.w;
        // Drawn out along the way it's going, and never quite round.
        float fast = length(m.xy), pull = clamp(fast * 0.35, 0.0, 0.28);
        vec2 dir = fast > 0.001 ? m.xy / fast : vec2(0.0, 1.0);
        float along = dot(o, dir);
        o += dir * along * (1.0 / (1.0 + pull) - 1.0) + (o - dir * along) * pull * 0.5;
        float a = atan(o.y, o.x);
        float r = b.z * (1.0 + 0.03 * sin(a * 2.0 + t * 2.1 + m.z * 9.0) + 0.05 * b.w * sin(a * 3.0 - t * 6.0) + 0.3 * pop);
        vec2 e = o / r;
        float d = length(e), there = (1.0 - pop) * (1.0 - pop);
        if (d < 1.0) {
            vec3 film = 0.5 + 0.5 * cos(6.283 * (vec3(0.0, 0.33, 0.67) + d * 0.9 + e.y * 0.25 + t * 0.06 + m.z));
            c = mix(c, film * 0.5 + 0.5, (pow(d, 5.0) * (0.72 + 0.25 * b.w) * smoothstep(1.0, 0.95, d) + 0.05 + 0.08 * b.w) * there);
            c += 0.95 * there * exp(-dot(e - vec2(-0.36, -0.44), e - vec2(-0.36, -0.44)) * 24.0);
            c += 0.28 * there * exp(-dot(e - vec2(0.34, 0.50), e - vec2(0.34, 0.50)) * 11.0);
        }
        if (pop > 0.0) {
            // Droplets fly off all around.
            float part = 6.2832 / 14.0, k = floor(a / part);
            float way = (k + 0.5) * part, far = b.z * (1.0 + pop * (0.7 + 0.6 * hash(vec2(k, m.z))));
            vec2 drop = (q - b.xy - vec2(cos(way), sin(way) + pop * pop * 0.5) * far) / (b.z * 0.11 * (1.0 - pop * 0.6) + 0.001);
            c = mix(c, vec3(1.0), smoothstep(1.0, 0.5, length(drop)) * (1.0 - pop));
        }
    }
    return c + ring(q, 0.5, 2200.0) * 0.35;
}
"#;

/// Liquid Glass: a quiet wallpaper of soft blue sheets. The glass in front is what matters.
pub const LIQUID: &str = r#"
vec3 scene(vec2 p) {
    vec2 q = wide(p);
    float t = u_time * 0.05;
    vec3 c = mix(vec3(0.16, 0.25, 0.40), vec3(0.09, 0.13, 0.24), p.y);
    for (int i = 0; i < 4; i++) {
        float k = float(i);
        float y = 0.10 + 0.24 * k + (0.13 - 0.02 * k) * sin(q.x * (1.3 + 0.25 * k) + t * (1.0 - 0.3 * k) + k * 2.1) + 0.04 * sin(q.x * 2.7 - t * 1.3 + k);
        float d = p.y - y;
        vec3 sheet = mix(vec3(0.33, 0.56, 0.76), vec3(0.27, 0.31, 0.56), k / 3.0);
        c = mix(c, sheet, smoothstep(0.0, 0.006, d) * exp(-max(d, 0.0) * 4.5) * 0.55);
    }
    // A little warmth in one corner.
    vec2 w = q - vec2(u_aspect * 0.9, 0.95);
    return mix(c, vec3(0.55, 0.42, 0.52), 0.35 * exp(-dot(w, w) * 2.2));
}
"#;

/// Y2K: liquid metal under an icy sky, with sparkles.
pub const CHROME: &str = r#"
float high(vec2 q) {
    float t = u_time * 0.09;
    vec2 off = q - wide(u_mouse);
    vec2 w = q * 1.3 + vec2(t, -t * 0.7) + 0.45 * vec2(sin(q.y * 2.0 + t * 3.0), cos(q.x * 1.7 - t * 2.0));
    float h = 0.34 * (sin(w.x * 2.2 + sin(w.y * 1.9)) + cos(w.y * 2.6 - w.x * 0.9 + sin(w.x * 1.4))) + 0.18 * noise(w * 1.9);
    return h + 0.16 * exp(-dot(off, off) * 16.0) + 0.10 * ring(q, 0.55, 300.0);
}
vec3 scene(vec2 p) {
    vec2 q = wide(p);
    float e = 0.008;
    float h = high(q);
    vec2 n = vec2(high(q + vec2(e, 0.0)) - h, high(q + vec2(0.0, e)) - h) / e;
    // What a ball of chrome sees: white sky, a dark horizon, pale ground.
    float y = 0.5 + 0.25 * n.y + 0.10 * n.x + 0.18 * (p.y - 0.5);
    vec3 sky = mix(vec3(0.60, 0.72, 0.95), vec3(0.97, 0.99, 1.0), smoothstep(0.05, 0.48, y));
    vec3 ground = mix(vec3(0.42, 0.48, 0.66), vec3(0.93, 0.90, 0.98), smoothstep(0.50, 0.95, y));
    vec3 c = mix(sky, ground, smoothstep(0.485, 0.515, y));
    c += 0.08 * cos(6.283 * (vec3(0.0, 0.33, 0.67) + y * 1.4 + h));
    for (int i = 0; i < 12; i++) {
        float k = float(i) + 1.0;
        float beat = u_time * (0.16 + 0.1 * hash(vec2(k, 2.0))) + hash(vec2(k, 9.0));
        vec2 at = vec2(hash(vec2(k, floor(beat))) * u_aspect, hash(vec2(floor(beat), k + 0.5)));
        float on = pow(sin(fract(beat) * 3.1416), 6.0);
        vec2 s = abs(q - at) * (34.0 - 16.0 * hash(vec2(k, 4.0)));
        c += vec3(1.0) * on * (exp(-s.x * 7.0 - s.y * 0.9) + exp(-s.y * 7.0 - s.x * 0.9)) * 1.1;
    }
    return c;
}
"#;

/// Retro 95: a sky of large pixels in few colours, with mail flying by, in jerks as computers
/// then managed.
pub const RETRO: &str = r#"
float bayer(vec2 g) {
    ivec2 i = ivec2(mod(g, 4.0));
    int m[16] = int[16](0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5);
    return (float(m[i.y * 4 + i.x]) + 0.5) / 16.0;
}
vec3 scene(vec2 p) {
    const float N = 150.0;
    vec2 g = floor(wide(p) * N), q = g / N;
    float t = floor(u_time * 8.0) / 8.0;
    float d = bayer(g);
    vec3 c = mix(vec3(0.16, 0.44, 0.78), vec3(0.45, 0.72, 0.93), step(d, p.y * 1.1));
    float f = fbm(vec2(q.x * 2.2 - t * 0.03, q.y * 4.6));
    c = mix(c, vec3(0.80, 0.90, 0.98), step(d, smoothstep(0.44, 0.60, f)));
    c = mix(c, vec3(1.0), step(d, smoothstep(0.54, 0.70, f)));
    for (int i = 0; i < 24; i++) {
        if (float(i) >= u_count) break;
        vec4 b = u_toy[i], m = u_toy2[i];
        // Every letter is 22 by 14 pixels, its wings and flap stick out.
        vec2 w = g - floor(b.xy * N) + vec2(11.0, 7.0);
        if (w.x < -11.0 || w.x > 33.0 || w.y < -13.0 || w.y > 22.0) continue;
        vec3 ink = b.w > 0.5 ? vec3(0.0, 0.0, 0.7) : vec3(0.15, 0.15, 0.25), paper = b.w > 0.5 ? vec3(1.0, 1.0, 0.72) : vec3(1.0, 1.0, 0.94);
        bool inside = w.x >= 0.0 && w.x < 22.0;
        float side = w.x < 11.0 ? w.x : 21.0 - w.x;
        // Wings, up and down; folded while it's open.
        float beat = mod(floor(t * 8.0) + floor(m.z * 8.0), 4.0);
        float up = m.w > 0.0 ? -0.4 : beat < 1.0 ? 1.0 : beat < 2.0 ? 0.3 : beat < 3.0 ? -0.5 : 0.3;
        float out_ = -1.0 - side;
        if (out_ >= 0.0 && out_ < 9.0) {
            float mid = floor(5.0 - up * out_ * 0.9), thick = 4.0 - floor(out_ * 0.45);
            float wy = w.y - mid;
            if (abs(wy) <= thick) c = abs(wy) >= thick || out_ > 7.0 ? ink : mod(out_, 3.0) < 1.0 && wy > 0.0 ? vec3(0.72, 0.82, 0.95) : vec3(1.0);
        }
        float fold = floor(side * 0.72);
        float lift = floor(m.w * 8.0);
        if (inside && lift > 0.0 && w.y < 0.0) {
            // The flap stands up, and the letter comes out in front of it.
            if (-w.y <= min(fold, lift)) c = -w.y >= min(fold, lift) ? ink : vec3(0.86, 0.84, 0.74);
        }
        if (inside && lift > 0.0 && side >= 3.0 && w.y >= -lift - 2.0 && w.y < 5.0) {
            c = vec3(1.0);
            if (side < 4.0 || w.y < -lift - 1.0) c = ink;
            else if (mod(w.y + lift, 2.0) < 1.0 && side >= 5.0) c = vec3(0.45, 0.55, 0.8);
        }
        if (inside && w.y >= 0.0 && w.y < 14.0) {
            bool edge = w.x < 1.0 || w.x > 20.0 || w.y > 12.0;
            if (lift > 0.0) {
                // Seen from the front: open at the top.
                if (w.y >= fold) c = edge || w.y < fold + 1.0 ? ink : paper;
            } else {
                c = paper;
                if (edge || w.y < 1.0 || w.y == fold) c = ink;
                else if (w.y < fold) c = mix(paper, vec3(0.80, 0.80, 0.86), 0.5);
                // Sealed.
                if (side >= 9.0 && w.y >= 6.0 && w.y < 10.0) c = vec3(0.85, 0.10, 0.12);
            }
        }
    }
    vec2 b = abs(g - floor(wide(u_click.xy) * N));
    float away = max(b.x, b.y), r = floor(u_click.z * 14.0) * 3.0;
    if (u_click.z < 0.7 && away == r && mod(b.x + b.y, 2.0) < 1.0) c = vec3(1.0, 1.0, 0.4);
    return c;
}
"#;

/// Lava Lamp: warm wax rising and sinking.
pub const LAVA: &str = r#"
vec3 scene(vec2 p) {
    vec2 q = wide(p);
    float t = u_time, f = 0.0, heat = 0.0;
    float touched = 0.0;
    for (int i = 0; i < 24; i++) {
        if (float(i) >= u_count) break;
        vec4 b = u_toy[i], m = u_toy2[i];
        vec2 e = q - b.xy;
        float fast = length(m.xy), pull = clamp(fast * 0.5, 0.0, 0.35);
        vec2 dir = fast > 0.001 ? m.xy / fast : vec2(0.0, 1.0);
        float along = dot(e, dir);
        e += dir * along * (1.0 / (1.0 + pull) - 1.0) + (e - dir * along) * pull * 0.6;
        float a = atan(e.y, e.x);
        float r = b.z * (1.0 + 0.05 * sin(a * 2.0 + t * 0.6 + m.z * 9.0) + b.w * 0.06 * sin(a * 3.0 + t * 5.0));
        float v = r * r / (dot(e, e) + 0.0004);
        // (Far away it counts for nothing, or many small ones would fill the lamp.)
        v *= smoothstep(9.0, 2.0, length(e) / b.z);
        f += v;
        heat += v * (b.y + 0.25 * m.z);
        touched += v * b.w;
    }
    touched = clamp(touched / max(f, 0.01), 0.0, 1.0);
    // Wax rises on the sides: the lamp's ends are always warm.
    f += 0.9 * exp(-(1.0 - p.y) * 15.0 - 0.6 * sin(q.x * 3.0 + t * 0.3)) + 0.5 * exp(-p.y * 20.0);
    f += ring(q, 0.45, 500.0) * 0.6;
    heat = clamp(heat / max(f, 0.01), 0.0, 1.0);
    vec3 bg = mix(vec3(0.20, 0.04, 0.26), vec3(0.44, 0.07, 0.20), p.y) * (1.0 + 0.15 * sin(q.x * 2.0 + t * 0.1));
    vec3 wax = mix(vec3(0.95, 0.20, 0.42), vec3(1.0, 0.66, 0.16), heat);
    wax = mix(wax * 0.82, wax * 1.12, smoothstep(1.0, 2.6, f));
    wax += vec3(0.25, 0.18, 0.08) * touched;
    wax += vec3(1.0, 0.8, 0.5) * 0.20 * smoothstep(1.28, 1.02, f);
    bg += vec3(0.85, 0.18, 0.10) * smoothstep(0.25, 1.0, f) * 0.32;
    return mix(bg, wax, smoothstep(0.985, 1.03, f));
}
"#;

/// Koi pond: a pool in the lobby of a hotel, seen from above, with a small waterfall at the top left
/// and a wooden walkway over the water on the right.
pub const KOI: &str = r#"
// The way the walkway goes (`toys::walkway` has the same).
float walkway(vec2 q) { return q.x - u_aspect * (0.80 + 0.125 * q.y); }
float caustic(vec2 p, float t) {
    float c = 0.0;
    for (int i = 0; i < 3; i++) {
        p += vec2(sin(p.y * 1.7 + t), cos(p.x * 1.5 - t * 0.8)) * 0.55 + 1.3;
        c += abs(sin(p.x + sin(p.y * 1.3 + t * 0.6)));
    }
    return pow(1.0 - c / 3.0, 3.0);
}
// Stones of all sizes: how near the edge of one (x), and which it is (y).
vec2 stones(vec2 p) {
    vec2 i = floor(p), f = fract(p);
    float a = 9.0, b = 9.0, id = 0.0;
    for (int y = -1; y <= 1; y++) for (int x = -1; x <= 1; x++) {
        vec2 g = vec2(x, y), o = vec2(hash(i + g), hash(i + g + 31.7)) * 0.8 + 0.1;
        float d = length(g + o - f);
        if (d < a) { b = a; a = d; id = hash(i + g + 7.3); } else if (d < b) b = d;
    }
    return vec2(b - a, id);
}
vec3 scene(vec2 p) {
    vec2 q = wide(p), at = q;
    float t = u_time;
    // Where the water falls in, and how it stirs the pond.
    vec2 foot = vec2(0.235, 0.215);
    vec2 away = q - foot;
    float far = length(away * vec2(0.75, 1.0));
    float stir = sin(far * 85.0 - t * 6.0) * exp(-far * 7.5);
    vec2 cq = wide(u_click.xy), out_ = q - cq;
    float cd = length(out_), front = u_click.z * 0.22;
    float drop = sin((cd - front) * 110.0) * exp(-(cd - front) * (cd - front) * 420.0) * exp(-u_click.z * 1.5);
    q += normalize(away + 1e-4) * stir * 0.0035 + normalize(out_ + 1e-4) * drop * 0.007;
    q += 0.0022 * vec2(sin(q.y * 31.0 + t * 1.3), cos(q.x * 27.0 - t * 1.1));
    // The bottom: pebbles, deeper towards the middle.
    vec2 st = stones(q * 21.0);
    vec3 c = mix(vec3(0.20, 0.27, 0.24), vec3(0.44, 0.45, 0.36), st.y) * (0.55 + 0.45 * smoothstep(0.0, 0.25, st.x));
    float deep = smoothstep(0.05, 0.75, noise(q * 1.6 + 4.0) * 0.5 + 0.35);
    c = mix(c, vec3(0.03, 0.24, 0.25), 0.50 + 0.28 * deep);
    float light = caustic(q * 11.0, t * 0.7);
    c += vec3(0.55, 0.80, 0.62) * light * 0.34;
    // Food is a pellet, everything else a koi.
    for (int pass = 0; pass < 2; pass++) for (int i = 0; i < 24; i++) {
        if (float(i) >= u_count) break;
        vec4 b = u_toy[i], m = u_toy2[i];
        vec2 o = q - b.xy;
        if (length(o) > b.z * 1.6 + 0.02) continue;
        if (b.z < 0.011) {
            if (pass == 0) { c *= 1.0 - 0.35 * smoothstep(b.z * 1.5, 0.0, length(o - vec2(0.004, 0.012))); continue; }
            float d = length(o) / b.z;
            c = mix(c, vec3(0.70, 0.43, 0.18) * (1.15 - 0.5 * (o.y / b.z * 0.5 + 0.5)), smoothstep(1.0, 0.7, d));
            c += 0.20 * exp(-pow((d - 1.7 - 0.5 * sin(t * 3.0 + m.z * 20.0)) * 4.0, 2.0));
            continue;
        }
        if (pass == 0) o -= vec2(0.010, 0.026);
        float fast = length(m.xy);
        vec2 dir = fast > 1e-4 ? m.xy / fast : vec2(1.0, 0.0);
        // x from the tail (-1.3) to the nose (1), y across; the back half swings.
        vec2 f = vec2(dot(o, dir), dot(o, vec2(-dir.y, dir.x))) / b.z;
        float swing = 0.5 - 0.5 * clamp(f.x, -1.4, 1.0);
        f.y -= 0.17 * swing * swing * sin(b.w + f.x * 2.4);
        float k = clamp((f.x + 0.75) / 1.75, 0.0, 1.0);
        float body = 0.50 * pow(k, 0.62) * pow(1.0 - k, 0.42);
        float in_body = f.x > -0.75 && f.x < 1.0 ? smoothstep(0.03, -0.03, abs(f.y) - body) : 0.0;
        // The tail is forked, the side fins paddle.
        float tx = clamp((-0.55 - f.x) / 0.78, 0.0, 1.0);
        float tail = f.x < -0.55 && f.x > -1.33 ? smoothstep(0.03, -0.03, abs(f.y) - (0.05 + 0.27 * tx)) * step(tx - 0.28, abs(f.y) * 2.6 + 0.38) : 0.0;
        vec2 fin = vec2(f.x - 0.30, abs(f.y) - 0.30);
        float ta = 0.9 + 0.25 * sin(b.w * 0.7 + m.z * 5.0);
        fin = vec2(fin.x * cos(ta) - fin.y * sin(ta), fin.x * sin(ta) + fin.y * cos(ta));
        float fins = smoothstep(1.1, 0.8, length(fin / vec2(0.09, 0.20)));
        if (pass == 0) { c *= 1.0 - 0.42 * max(in_body, max(tail, fins) * 0.6); continue; }
        // Every one has a coat of its own.
        float kind = floor(m.z * 5.0);
        float patch_ = noise(vec2(f.x * 2.3 + m.z * 91.0, f.y * 2.2 + m.z * 37.0));
        float specks = noise(vec2(f.x * 5.0 + m.z * 53.0, f.y * 5.0));
        vec3 white = vec3(0.98, 0.95, 0.90), red = vec3(0.95, 0.29, 0.09), ink = vec3(0.09, 0.09, 0.12), gold = vec3(1.0, 0.70, 0.18);
        vec3 coat = mix(white, red, smoothstep(0.46, 0.54, patch_));
        if (kind == 1.0) coat = mix(gold, vec3(1.0, 0.86, 0.48), smoothstep(0.4, 0.7, patch_));
        if (kind == 2.0) coat = mix(coat, ink, smoothstep(0.64, 0.70, specks));
        if (kind == 3.0) coat = mix(red * 1.02, ink, smoothstep(0.54, 0.62, patch_));
        if (kind == 4.0) coat = mix(white, vec3(1.0, 0.55, 0.16), smoothstep(0.50, 0.70, f.x + patch_ * 0.3));
        vec3 thin = mix(coat, white, 0.35);
        c = mix(c, thin * (0.80 + 0.15 * sin(f.y * 60.0 + f.x * 20.0)), max(tail, fins) * 0.62);
        float round_ = clamp(1.0 - abs(f.y) / max(body, 0.02), 0.0, 1.0);
        coat *= 0.62 + 0.46 * sqrt(round_);
        coat += 0.10 * smoothstep(0.06, 0.0, abs(f.y)) * step(-0.5, f.x) * step(f.x, 0.45);
        coat = mix(coat, ink, smoothstep(0.05, 0.03, length(vec2(f.x - 0.72, abs(f.y) - 0.15))));
        // (Under water still.)
        c = mix(c, mix(coat, vec3(0.05, 0.32, 0.32), 0.13) + light * 0.16, in_body);
        // A ring where it took something.
        float mouth = length(o - dir * b.z) - (1.0 - m.w) * 0.05;
        c += 0.55 * m.w * exp(-mouth * mouth * 90000.0);
    }
    // The surface: ripples and the lamps of the lobby in it.
    c += vec3(0.75, 0.92, 0.88) * (max(stir, 0.0) * 0.30 + max(drop, 0.0) * 0.42);
    for (int i = 0; i < 5; i++) {
        float k = float(i);
        vec2 l = q - vec2(u_aspect * (0.06 + 0.22 * k), 0.50 + 0.36 * sin(k * 2.3 + 0.6));
        l += 0.010 * vec2(sin(l.y * 60.0 + t * 1.6 + k), sin(l.x * 50.0 - t * 1.3));
        float d = length(l * vec2(1.0, 0.8));
        c += vec3(1.0, 0.72, 0.38) * (0.16 * exp(-d * 15.0) + 0.16 * smoothstep(0.022, 0.014, d));
    }
    // Lily pads, rocking a little.
    for (int i = 0; i < 9; i++) {
        float k = float(i) + 1.0;
        vec2 home = vec2(hash(vec2(k, 11.0)) * u_aspect * 0.72, 0.42 + 0.56 * hash(vec2(k, 23.0)));
        vec2 l = at - home - 0.005 * vec2(sin(t * 0.5 + k), cos(t * 0.4 + k * 2.0));
        float r = 0.024 + 0.026 * hash(vec2(k, 5.0)), d = length(l), a = atan(l.y, l.x) + k * 1.9 + 0.06 * sin(t * 0.4 + k);
        a = mod(a + 3.1416, 6.2832) - 3.1416;
        c *= 1.0 - 0.35 * smoothstep(r * 1.15, r * 0.7, length(l - vec2(0.006, 0.014)));
        if (d < r && abs(a) > 0.24) {
            vec3 g = mix(vec3(0.16, 0.42, 0.18), vec3(0.38, 0.62, 0.26), d / r * 0.6 + 0.4 * hash(vec2(k, 2.0)));
            g += 0.06 * smoothstep(0.75, 1.0, abs(sin(a * 6.0)));
            c = mix(c, g, smoothstep(r, r - 0.002, d));
        }
        if (i % 3 == 0) {
            // A flower on it.
            float pet = 0.55 + 0.45 * abs(cos(a * 4.0));
            float fl = length(l + vec2(0.006, 0.005)) / (r * 0.48);
            c = mix(c, mix(vec3(1.0, 0.93, 0.95), vec3(0.98, 0.56, 0.72), clamp(fl, 0.0, 1.0)), smoothstep(pet, pet - 0.15, fl));
            c = mix(c, vec3(1.0, 0.82, 0.30), smoothstep(0.24, 0.16, fl));
        }
    }
    // Rocks at the top left, with the water coming down between them.
    vec2 rq = at * vec2(13.0, 15.0);
    vec2 rk = stones(rq);
    float shore = at.y + 0.9 * max(at.x - 0.30, 0.0) + 0.55 * max(0.13 - at.x, 0.0) * -1.0 + 0.035 * (noise(at * 24.0) - 0.5);
    float lip = 0.185;
    c *= 1.0 - 0.45 * smoothstep(lip + 0.05, lip, shore);
    vec3 rock = mix(vec3(0.24, 0.23, 0.22), vec3(0.47, 0.43, 0.38), rk.y) * (0.45 + 0.65 * smoothstep(0.0, 0.22, rk.x));
    rock *= 0.82 + 0.36 * noise(at * 70.0);
    rock = mix(rock, vec3(0.24, 0.40, 0.16), smoothstep(0.55, 0.75, noise(at * 17.0 + 3.0)) * 0.7);
    c = mix(c, rock, smoothstep(lip + 0.004, lip - 0.004, shore));
    float half_ = 0.052 + 0.016 * smoothstep(0.0, 0.2, at.y) + 0.005 * sin(at.y * 40.0 + t * 2.0);
    float fx = at.x - foot.x;
    if (abs(fx) < half_ + 0.01 && at.y < foot.y) {
        // Two steps: it bends over each.
        float fall = at.y + 0.25 * sin(at.y * 30.0) * 0.1;
        float strands = noise(vec2(at.x * 130.0, fall * 9.0 - t * 2.6)) * 0.6 + noise(vec2(at.x * 60.0 + 9.0, fall * 16.0 - t * 3.4)) * 0.4;
        vec3 w = mix(vec3(0.34, 0.66, 0.70), vec3(0.95, 1.0, 1.0), smoothstep(0.30, 0.75, strands));
        w += 0.25 * exp(-pow((at.y - 0.085) * 70.0, 2.0)) + 0.18 * exp(-pow((at.y - 0.02) * 90.0, 2.0));
        c = mix(c, w, smoothstep(half_ + 0.004, half_ - 0.006, abs(fx)) * 0.90);
    }
    // Foam, and mist over it.
    vec2 fo = (at - foot) * vec2(0.85, 1.7);
    float foam = smoothstep(0.085, 0.02, length(fo) + 0.05 * (noise(at * 60.0 + vec2(0.0, -t * 2.2)) - 0.3) + 0.03 * noise(at * 130.0 - t));
    c = mix(c, vec3(0.94, 1.0, 1.0), foam * 0.85);
    c += vec3(0.7, 0.85, 0.85) * 0.14 * exp(-length(at - foot) * 13.0) * (0.7 + 0.3 * noise(at * 9.0 + t * 0.6));
    // The walkway: dark planks between brass rails, lit by small lamps.
    float wx = walkway(at), w = 0.062;
    c *= 1.0 - 0.50 * smoothstep(w + 0.045, w - 0.01, abs(wx - 0.018));
    if (abs(wx) < w) {
        float n = at.y * 26.0 + wx * 0.8, plank = floor(n), g = fract(n);
        float grain = noise(vec2(wx * 34.0 + plank * 7.0, at.y * 260.0)) * 0.6 + noise(vec2(wx * 9.0 + plank * 3.0, at.y * 90.0)) * 0.4;
        vec3 wood = mix(vec3(0.34, 0.19, 0.10), vec3(0.56, 0.35, 0.19), 0.55 * grain + 0.45 * hash(vec2(plank, 3.0)));
        wood *= 0.55 + 0.45 * smoothstep(0.0, 0.07, min(g, 1.0 - g));
        // Polished, so the lamps show in it.
        wood += vec3(1.0, 0.75, 0.42) * 0.10 * exp(-wx * wx * 1400.0);
        c = wood;
    }
    float rail = abs(abs(wx) - w);
    vec3 brass = mix(vec3(0.52, 0.34, 0.12), vec3(1.0, 0.84, 0.50), smoothstep(0.006, 0.0, abs(abs(wx) - w + 0.0015)));
    c = mix(c, brass, smoothstep(0.0062, 0.0045, rail));
    float py = mod(at.y + 0.06, 0.19) - 0.095;
    float post = length(vec2(rail, py));
    c += vec3(1.0, 0.70, 0.34) * 0.34 * exp(-post * 26.0) * (0.93 + 0.07 * sin(t * 1.7 + floor((at.y + 0.06) / 0.19)));
    c = mix(c, vec3(0.36, 0.23, 0.09), smoothstep(0.0125, 0.0105, post));
    c = mix(c, vec3(1.0, 0.92, 0.70), smoothstep(0.0085, 0.0060, post));
    return c * (1.0 - 0.16 * dot(p - 0.5, p - 0.5) * 2.0);
}
"#;

/// The materials. One box at a time: u_box is its middle and half its size in pixels, u_rad the
/// roundness of its top and bottom corners. u_kind: see `material::Kind`.
pub const SURFACE: &str = r#"
uniform sampler2D u_a;
uniform vec2 u_screen;
uniform vec4 u_box;
uniform vec2 u_rad;
uniform float u_ppp;
uniform float u_kind;
uniform float u_hover;
uniform float u_press;
uniform float u_alpha;
uniform float u_time;
uniform vec4 u_tint;
uniform vec4 u_glow;
uniform vec2 u_mouse;
uniform vec4 u_click;
in vec2 v_pos;
out vec4 out_color;

float box(vec2 p, vec2 half_size) {
    float r = min(p.y < 0.0 ? u_rad.x : u_rad.y, min(half_size.x, half_size.y));
    vec2 q = abs(p) - half_size + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}
// The scene behind, out of focus.
vec3 behind(vec2 px, float lod) {
    vec2 at = px / u_screen, o = exp2(lod) * 0.75 / vec2(textureSize(u_a, 0));
    vec3 c = textureLod(u_a, at, lod).rgb * 2.0;
    c += textureLod(u_a, at + o * vec2(1, 1), lod).rgb + textureLod(u_a, at + o * vec2(-1, 1), lod).rgb;
    c += textureLod(u_a, at + o * vec2(1, -1), lod).rgb + textureLod(u_a, at + o * vec2(-1, -1), lod).rgb;
    return c / 6.0;
}
bool is(float k) { return abs(u_kind - k) < 0.5; }

void main() {
    vec2 px = vec2(gl_FragCoord.x, u_screen.y - gl_FragCoord.y);
    vec2 p = px - u_box.xy, hs = u_box.zw;
    float u = u_ppp;
    bool page = is(0.0) || is(7.0), card = is(1.0), field = is(3.0), vivid = is(4.0), row = is(5.0), title = is(6.0);
    bool button = is(2.0) || vivid;
#if STYLE == 5
    // Jelly: it swells under the pointer, wobbles, and gives when pressed.
    if (button) {
        float a = atan(p.y * hs.x, p.x * hs.y);
        hs += u * (1.3 * u_hover * sin(a * 3.0 + u_time * 5.0) + 2.6 * sin(u_hover * 9.4) * (1.0 - u_hover) + 1.5 * u_hover - 2.5 * u_press);
    }
#elif STYLE != 4
    if (button) hs -= u * 1.0 * u_press;
#endif
    float d = box(p, hs);
    float cover = clamp(0.5 - d, 0.0, 1.0);
    vec2 n = normalize(vec2(box(p + vec2(1, 0), hs) - box(p - vec2(1, 0), hs), box(p + vec2(0, 1), hs) - box(p - vec2(0, 1), hs)) + 1e-5);
    float h = clamp((p.y + hs.y) / (2.0 * hs.y), 0.0, 1.0);
    float top = p.y + hs.y;
    vec3 tint = u_tint.rgb, c = tint;
    float a = 1.0, shade = 0.0;
    vec2 to_mouse = u_mouse - px;
    float near = exp(-dot(to_mouse, to_mouse) / (u * u * 9000.0));
    // A ripple inside what was clicked.
    vec2 cp = u_click.xy - u_box.xy;
    float hit = (button || row) && box(cp, u_box.zw) < 0.0 ? exp(-u_click.z * 3.0) : 0.0;
    float wave = length(px - u_click.xy) - u_click.z * u * 260.0;
    float ripple = hit * exp(-wave * wave / (u * u * 90.0));

#if STYLE == 1
    vec3 b = behind(px, 4.0);
    if (button) {
        vec3 body = vivid ? tint : mix(tint, vec3(1.0), 0.35);
        c = mix(body * (vivid ? 0.80 : 0.93), body * (vivid ? 1.10 : 1.0), h);
        c += (vivid ? 0.34 : 0.5) * (1.0 - h * 1.5) * smoothstep(0.52, 0.48, h);
        // Light welling up from below, and a gleam running across as the pointer arrives.
        c = mix(c, c + vec3(0.25, 0.75, 1.0) * (vivid ? 0.35 : 0.0) + (vivid ? 0.0 : 1.0) * (vec3(0.62, 0.92, 1.0) - c) * 0.8, u_hover * smoothstep(0.25, 1.1, h));
        float gleam = (p.x + p.y * 0.6) / hs.x - (u_hover * 3.2 - 1.6);
        c += 0.55 * exp(-gleam * gleam * 22.0) * u_hover * (1.0 - u_hover) * 4.0;
        c -= 0.16 * u_press;
    } else if (field) {
        c = mix(vec3(1.0), tint, 0.25);
        c -= 0.14 * exp(-top / (u * 3.0));
        c = mix(c, u_glow.rgb, u_hover * 0.45 * smoothstep(-u * 4.0, 0.0, d));
        a = 0.86;
    } else if (row) {
        c = mix(vec3(1.0), vec3(0.62, 0.88, 1.0), smoothstep(0.1, 1.0, h));
        c += 0.25 * smoothstep(0.52, 0.48, h);
        a = 0.80;
    } else {
        c = mix(b, tint, is(7.0) ? 0.66 : page ? 0.70 : 0.78);
        // Reflections that stay put while panels move under them.
        float s = px.x + px.y * 0.7;
        c += (page ? 0.025 : 0.05) * (smoothstep(0.35, 0.5, sin(s * 0.0042 / u)) + smoothstep(0.75, 0.8, sin(s * 0.0091 / u + 1.0)));
        if (!page) c += 0.26 * (1.0 - smoothstep(0.0, u * 46.0, top)) * (title ? 1.4 : 1.0);
        c += 0.05 * near;
    }
    if (!page) {
        c = mix(c, vec3(1.0), 0.75 * smoothstep(u * 1.1, 0.0, abs(d + u * 1.6)) * (vivid ? 0.55 : 1.0));
        vec3 line = vivid ? tint * 0.55 : vec3(0.28, 0.50, 0.66);
        c = mix(c, line, 0.7 * smoothstep(u, 0.0, abs(d + u * 0.5)));
    }
    c += ripple * 0.35;
    if (card) shade = 0.30 * exp(-max(d - u, 0.0) / (u * 5.0));
    if (button) { shade = 0.55 * u_hover * exp(-max(d, 0.0) / (u * 3.5)); }
#elif STYLE == 2
    // Only the rim of the glass is curved: that's where it bends what's behind, a little.
    float bezel = min(min(hs.x, hs.y), u * (button || row || field ? 8.0 : 14.0));
    float e = page ? 0.0 : clamp(1.0 + d / bezel, 0.0, 1.0);
    vec2 bend = -n * e * e * e * bezel * 1.3;
    c = behind(px + bend, page ? 4.0 : mix(card || title ? 3.4 : 2.6, 1.2, e));
    float dark = is(7.0) ? 0.58 : page ? 0.54 : card || title ? 0.42 : field ? 0.58 : 0.26;
    c = mix(c, tint, vivid ? 0.90 : dark);
    if (button || row) c += (vivid ? 0.0 : 0.055) + 0.05 * u_hover - 0.05 * u_press;
    if (!page) {
        // A hairline of light from the top left, and a fainter one opposite.
        float f = dot(n, normalize(vec2(-0.55, -1.0)));
        float rim = smoothstep(u * 0.9, 0.0, abs(d + u * 0.6));
        c += rim * (0.09 + 0.26 * max(f, 0.0) + 0.12 * max(-f, 0.0)) * (vivid ? 0.7 : 1.0);
    }
    if (field) c += u_glow.rgb * 0.45 * u_hover * smoothstep(-u * 2.0, 0.0, d);
    if (card) shade = 0.20 * exp(-max(d, 0.0) / (u * 8.0));
    else if (button) shade = 0.10 * exp(-max(d, 0.0) / (u * 3.0));
#elif STYLE == 3
    vec3 b = behind(px, 4.5);
    float ang = atan(p.y, p.x);
    if (button) {
        // A drop of gel: dark at the top edge, lit from below, a sharp window on top.
        vec3 body = vivid ? tint : vec3(0.80, 0.85, 0.96);
        c = body * mix(vivid ? 0.74 : 0.86, vivid ? 1.25 : 1.16, smoothstep(0.0, 1.0, h));
        vec2 w = vec2(p.x / (hs.x - u * 5.0), (top - u * 2.5) / (hs.y * 0.72));
        float win = smoothstep(1.0, 0.94, abs(w.x)) * step(0.0, w.y) * step(w.y, 1.0);
        c += win * (1.0 - w.y) * (vivid ? 0.42 : 0.60);
        c = mix(c, c * 1.06 + vec3(0.10, 0.05, 0.16), u_hover);
        c -= 0.14 * u_press;
        vec2 s = abs(px - u_mouse) / u;
        c += u_hover * (exp(-s.x * 0.9 - s.y * 0.10) + exp(-s.y * 0.9 - s.x * 0.10)) * 0.9 * (0.75 + 0.25 * sin(u_time * 9.0));
    } else if (field) {
        c = mix(vec3(0.97, 0.98, 1.0), tint, 0.3) - 0.16 * exp(-top / (u * 3.5));
        a = 0.92;
    } else if (row) {
        c = mix(vec3(0.95, 0.96, 1.0), vec3(0.74, 0.76, 0.96), h);
        a = 0.85;
    } else {
        c = mix(b, tint, is(7.0) ? 0.74 : 0.80);
        // Brushed, with a band of light that wanders down.
        c += 0.014 * sin(px.y * 2.1 / u) + 0.05 * exp(-pow((h - fract(u_time * 0.05) * 1.6 + 0.3) * 5.0, 2.0));
        if (title) c = mix(vec3(0.97), vec3(0.78, 0.82, 0.93), h);
    }
    if (!page) {
        // A bevel of chrome. It turns while the pointer is on it.
        float wide_rim = u * (button ? 2.0 : card ? 3.2 : 1.4);
        float y = dot(n, vec2(sin(u_hover * u_time * 2.5), cos(u_hover * u_time * 2.5))) * 0.5 + 0.5;
        vec3 metal = mix(mix(vec3(1.0), vec3(0.62, 0.68, 0.82), smoothstep(0.0, 0.48, y)), mix(vec3(0.34, 0.38, 0.52), vec3(0.92, 0.94, 1.0), smoothstep(0.5, 1.0, y)), smoothstep(0.47, 0.53, y));
        if (field) metal = mix(metal, u_glow.rgb, u_hover);
        c = mix(c, metal, smoothstep(-wide_rim - 0.5, -wide_rim + 0.5, d));
    }
    c += ripple * 0.4;
    if (card) shade = 0.28 * exp(-max(d, 0.0) / (u * 6.0));
    if (button) shade = 0.24 * exp(-max(d, 0.0) / (u * 2.5));
#elif STYLE == 4
    cover = d < 0.0 ? 1.0 : 0.0;
    vec2 in_px = hs - abs(p);
    float edge = floor(min(in_px.x, in_px.y) / u);
    // Lit from the top left.
    bool lit = min(p.x + hs.x, p.y + hs.y) < min(hs.x - p.x, hs.y - p.y);
    bool down = field || u_press > 0.3;
    vec3 body = vivid ? tint : field ? vec3(1.0) : row ? mix(vec3(1.0), tint, 0.5) : vec3(0.80, 0.79, 0.77);
    c = body;
    if (title) c = mix(vec3(0.53, 0.72, 0.95), vec3(0.87, 0.93, 1.0), floor(clamp((p.x + hs.x) / (2.0 * hs.x), 0.0, 1.0) * 24.0) / 24.0);
    if (is(7.0)) { c = vec3(0.965, 0.96, 0.95); }
    if (button || card || field) {
        vec3 mid = vec3(0.50, 0.49, 0.48);
        if (edge < 1.0) c = lit != down ? vec3(1.0) : down ? mid : vec3(0.10);
        else if (edge < 2.0) c = lit != down ? mix(body, vec3(1.0), 0.4) : down ? vec3(0.10) : mid;
    }
    if (page && !is(7.0) && p.x + hs.x > 2.0 * hs.x - u) c = vec3(0.5);
    // Marching ants under the pointer, in jerks.
    if (button && u_hover > 0.5 && edge >= 4.0 && edge < 5.0) {
        float along = floor((p.x + p.y) / u) + floor(u_time * 10.0);
        if (mod(along, 4.0) < 2.0) c = vivid ? vec3(1.0) : vec3(0.1);
    }
    if (field && u_hover > 0.5 && edge >= 2.0 && edge < 3.0) c = u_glow.rgb;
    if (row && edge < 1.0 && mod(floor((p.x + p.y) / u), 2.0) < 1.0) c = vec3(0.4);
    // A hard shadow of half the pixels.
    vec2 sp = abs(p - u * 5.0) - hs;
    if (card && max(sp.x, sp.y) < 0.0 && mod(floor(px.x / u) + floor(px.y / u), 2.0) < 1.0) shade = 0.55;
#elif STYLE == 5
    vec3 b = behind(px, 4.2);
    if (button) {
        vec3 body = vivid ? tint : mix(tint, vec3(0.86, 0.30, 0.46), 0.38);
        c = mix(body * 1.12, body * 0.84, h);
        c = mix(c, c * 1.15 + vec3(0.18, 0.06, 0.0), u_hover);
        vec2 s = vec2(p.x / hs.x + 0.35 + 0.08 * sin(u_time * 4.0) * u_hover, (p.y / hs.y + 0.52) * 1.6);
        c += 0.34 * exp(-dot(s, s) * 5.0);
        c += vec3(1.0, 0.6, 0.3) * 0.22 * smoothstep(-u * 5.0, 0.0, d) * max(n.y, 0.0);
    } else if (row) {
        c = mix(tint, vec3(0.90, 0.32, 0.42), 0.35);
        a = 0.75;
    } else if (field) {
        c = mix(b, tint * 0.75, 0.80) - 0.05 * exp(-top / (u * 4.0));
        c += u_glow.rgb * 0.45 * u_hover * smoothstep(-u * 5.0, 0.0, d);
    } else {
        c = mix(b, tint, is(7.0) ? 0.72 : 0.78);
        // Lit from below, like the lamp.
        if (!page) c += vec3(1.0, 0.42, 0.20) * (0.11 * h * h + 0.16 * smoothstep(-u * 7.0, 0.0, d) * max(n.y, 0.0));
        c += vec3(1.0, 0.5, 0.3) * 0.07 * near;
    }
    if (!page) c += vec3(1.0, 0.75, 0.6) * 0.14 * smoothstep(u * 1.2, 0.0, abs(d + u * 0.8)) * (0.5 - 0.5 * n.y);
    c += vec3(1.0, 0.7, 0.4) * ripple * 0.5;
    if (card) shade = 0.34 * exp(-max(d, 0.0) / (u * 8.0));
    if (button) shade = (0.15 + 0.25 * u_hover) * exp(-max(d, 0.0) / (u * 4.0));
#elif STYLE == 6
    vec3 b = behind(px, page ? 4.2 : 3.4);
    // Rings run out over anything that's touched, like on the pond.
    float rd = length(px - u_mouse) / u;
    float rings = u_hover * sin(rd * 0.55 - u_time * 7.0) * exp(-rd * 0.035);
    if (button) {
        // Lacquered wood, or brushed brass.
        float grain = 0.5 + 0.5 * sin(px.y * 1.1 / u + 2.0 * sin(px.x * 0.02 / u) + 1.5 * sin(px.x * 0.071 / u + px.y * 0.3 / u));
        vec3 wood = mix(vec3(0.27, 0.15, 0.08), vec3(0.37, 0.22, 0.12), grain);
        vec3 body = vivid ? tint * (0.93 + 0.07 * sin(px.x * 2.3 / u)) : mix(wood, tint, 0.22);
        c = body * mix(1.16, 0.86, h);
        c += (vivid ? 0.10 : 0.07) * smoothstep(0.55, 0.0, h);
        c += vec3(1.0, 0.72, 0.38) * (0.07 * u_hover + 0.09 * max(rings, 0.0)) - 0.10 * u_press;
    } else if (field) {
        c = mix(b, tint * 0.72, 0.84) - 0.05 * exp(-top / (u * 3.0));
    } else if (row) {
        c = mix(b, tint, 0.55) + vec3(0.10, 0.06, 0.02) * (1.0 - h);
        a = 0.90;
    } else {
        // Dark glass with the pond behind it, and lamplight from above.
        c = mix(b, tint, is(7.0) ? 0.76 : page ? 0.80 : 0.78);
        if (!page) c += vec3(1.0, 0.72, 0.40) * 0.09 * exp(-top / (u * 38.0));
        c += vec3(1.0, 0.75, 0.45) * 0.03 * near;
    }
    if (!page) {
        vec3 brass = mix(vec3(0.45, 0.30, 0.12), vec3(1.0, 0.83, 0.50), 0.5 - 0.5 * dot(n, normalize(vec2(0.5, 1.0))));
        if (vivid) brass = mix(brass, vec3(1.0, 0.95, 0.80), 0.4);
        float strong = button ? 0.75 + 0.25 * u_hover : field ? 0.35 + 0.65 * u_hover : row ? 0.45 : 0.80;
        c = mix(c, brass, strong * smoothstep(u * 1.1, u * 0.2, abs(d + u * 0.8)));
    }
    c += vec3(1.0, 0.85, 0.6) * ripple * 0.30;
    if (card) shade = 0.36 * exp(-max(d, 0.0) / (u * 7.0));
    if (button) shade = (0.20 + 0.15 * u_hover) * exp(-max(d, 0.0) / (u * 3.5));
#endif
    c = clamp(c, 0.0, 1.0);
    a *= cover;
    // Shadows and glows lie around the box only, never through it.
    vec3 around = vec3(0.0);
#if STYLE == 1
    if (button) around = vec3(0.25, 0.80, 1.0);
    else around = vec3(0.0, 0.16, 0.30);
#elif STYLE == 5
    if (button) around = vec3(1.0, 0.35, 0.15) * u_hover;
#elif STYLE == 6
    if (button) around = vec3(0.85, 0.55, 0.22) * u_hover;
#endif
    if (page || row || field || title) shade = 0.0;
#if STYLE != 4
    shade *= smoothstep(u * 13.0, u * 8.0, d);
#endif
    shade *= 1.0 - cover;
    out_color = vec4(c * a + around * shade, a + shade) * u_alpha;
}
"#;

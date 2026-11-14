// GPU versions of the HD effects. Must match `CpuRenderer` in hd.rs.
struct U {
    time: f32,
    phase: f32,
    bass: f32,
    energy: f32,
    w: f32,
    h: f32,
    key: f32,
    gap: f32,
    hue: f32,
    pal: f32,
    cr: f32,
    cg: f32,
    cb: f32,
    style: f32,  // style / shape choice of the current effect
    border: f32, // beat border flash 0..1
    gaps: f32,
};
@group(0) @binding(0) var<uniform> u: U;
// bands[64] | peaks[64] | wave[512] | ripples[8 * (x, y, age, hue)]
@group(0) @binding(1) var<storage, read> d: array<f32>;

const BANDS: u32 = 64u;
const WAVE: u32 = 512u;
const RIPPLES: u32 = 8u;
const RIP_BASE: u32 = 640u;
const RIPPLE_LIFE: f32 = 1.6;
const RIPPLE_SPEED: f32 = 280.0;
const TAU: f32 = 6.2831853;
const BG: vec3<f32> = vec3<f32>(0.024, 0.024, 0.04);
const GREEN: vec3<f32> = vec3<f32>(0.0, 0.86, 0.47);
const YELLOW: vec3<f32> = vec3<f32>(0.98, 0.75, 0.0);
const RED: vec3<f32> = vec3<f32>(1.0, 0.2, 0.18);

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

fn hsv(h: f32, s: f32, v: f32) -> vec3<f32> {
    let hh = fract(h) * 6.0;
    let k = (vec3<f32>(5.0, 3.0, 1.0) + hh) % 6.0;
    return v - v * s * clamp(min(k, 4.0 - k), vec3<f32>(0.0), vec3<f32>(1.0));
}
fn heat(t: f32) -> vec3<f32> {
    let pal = u32(u.pal);
    if (pal == 1u) {
        if (t < 0.5) { return mix(vec3<f32>(0.1, 0.25, 1.0), vec3<f32>(0.2, 0.85, 1.0), t * 2.0); }
        return mix(vec3<f32>(0.2, 0.85, 1.0), vec3<f32>(0.95, 0.97, 1.0), (t - 0.5) * 2.0);
    }
    if (pal == 2u) { return hsv(0.7 - t * 0.7, 0.85, 1.0); }
    if (pal == 3u) { return mix(vec3<f32>(0.0, 0.35, 0.12), vec3<f32>(0.3, 1.0, 0.5), t); }
    if (t < 0.5) { return mix(GREEN, YELLOW, t * 2.0); }
    return mix(YELLOW, RED, (t - 0.5) * 2.0);
}
fn samp(base: u32, len: u32, t: f32) -> f32 {
    let x = clamp(t, 0.0, 1.0) * f32(len - 1u);
    let i = u32(floor(x));
    let j = min(i + 1u, len - 1u);
    return mix(d[base + i], d[base + j], x - f32(i));
}
// canvas coordinate -> key space (gaps removed)
fn key_space(p: f32) -> f32 {
    let cell = u.key + u.gap;
    let c = floor(p / cell);
    return c * u.key + min(p - c * cell, u.key - 0.5);
}
fn key_w() -> f32 { return (u.w + u.gap) / (u.key + u.gap) * u.key; }
fn key_h() -> f32 { return (u.h + u.gap) / (u.key + u.gap) * u.key; }
fn style() -> u32 { return u32(u.style + 0.5); }
// Key-space coordinate, or (gaps = 1) the canvas scaled into key space so shapes keep their true form.
fn ks_x(p: f32) -> f32 {
    let s = min(key_w() / u.w, key_h() / u.h);
    return mix(key_space(p), (p - u.w * 0.5) * s + key_w() * 0.5, u.gaps);
}
fn ks_y(p: f32) -> f32 {
    let s = min(key_w() / u.w, key_h() / u.h);
    return mix(key_space(p), (p - u.h * 0.5) * s + key_h() * 0.5, u.gaps);
}

// Distance in a shape metric: 0 circle, 1 square, 2 hexagon, 3 diamond, 4 square (ripples).
fn shape_dist(shape: u32, v: vec2<f32>) -> f32 {
    let a = abs(v);
    if (shape == 1u || shape == 4u) { return max(a.x, a.y); }
    if (shape == 2u) { return max(a.y, a.x * 0.866 + a.y * 0.5); }
    if (shape == 3u) { return (a.x + a.y) * 0.7071; }
    return length(v);
}

// Final color + beat border (deck edge glow on the kick). Same as `border` in hd.rs.
fn fin(c: vec3<f32>, pos: vec4<f32>) -> vec4<f32> {
    var o = c;
    if (u.border > 0.0) {
        let kx = key_space(pos.x);
        let ky = key_space(pos.y);
        let dd = min(min(kx, key_w() - kx), min(ky, key_h() - ky));
        if (dd <= 100.0) {
            o = clamp(o, vec3<f32>(0.0), vec3<f32>(1.0)) + hsv(u.time * 0.05 + u.hue, 0.45, 1.0) * (u.border * 0.9 * exp(-dd / 30.0));
        }
    }
    return vec4<f32>(o, 1.0);
}

@fragment
fn fs_spectrum(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let nx = pos.x / u.w;
    var vb = 1.0 - pos.y / u.h;
    if (style() == 1u) { vb = abs(pos.y / u.h * 2.0 - 1.0); }
    if (style() == 2u) {
        // filled line: dim area under a bright glowing edge
        let lvl = samp(0u, BANDS, nx);
        let e = (vb - lvl) * u.h;
        if (e > 60.0) { return fin(BG, pos); }
        var c = BG;
        if (vb < lvl) { c = heat(vb) * (0.18 + 0.32 * vb / max(lvl, 0.001)); }
        let core = exp(-e * e / 5.0) * 0.9;
        let glow = 0.35 * exp(-abs(e) / 10.0);
        return fin(c + heat(lvl) * (glow + core * 0.6) + vec3<f32>(core * 0.4), pos);
    }
    let n = 48.0;
    let local = fract(nx * n);
    if (local < 0.14 || local > 0.86) { return fin(BG, pos); }
    let t = (floor(nx * n) + 0.5) / n;
    let lvl = samp(0u, BANDS, t);
    let pk = samp(BANDS, BANDS, t);
    if (abs(vb - pk) < 0.012 && pk > 0.02) { return fin(vec3<f32>(0.95, 0.97, 1.0), pos); }
    if (vb < lvl) { return fin(heat(vb) * (0.6 + 0.4 * vb / max(lvl, 0.001)), pos); }
    if (vb - lvl > 0.25) { return fin(BG, pos); }
    return fin(BG + heat(lvl) * 0.25 * exp(-(vb - lvl) * 25.0), pos);
}

@fragment
fn fs_scope(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let kw = key_w();
    let kh = key_h();
    let kx = ks_x(pos.x);
    let ky = ks_y(pos.y);
    let col = vec3<f32>(u.cr, u.cg, u.cb);
    if (style() == 1u) {
        // ring: the waveform wrapped around a circle that breathes with the bass
        let v = vec2<f32>(kx - kw * 0.5, ky - kh * 0.5);
        let a = atan2(v.y, v.x) / TAU + 0.5;
        let r0 = kh * 0.28 * (1.0 + 0.25 * u.bass);
        let taper = min(min(a, 1.0 - a) * 12.0, 1.0);
        let dist = abs(length(v) - (r0 + samp(BANDS * 2u, WAVE, a) * kh * 0.17 * taper));
        if (dist > 110.0) { return fin(BG, pos); }
        let core = exp(-dist * dist / 6.0) * 0.85;
        let glow = 0.45 * exp(-dist / 18.0);
        return fin(BG + col * glow + vec3<f32>(core), pos);
    }
    var d2 = 1e9;
    for (var k = -3; k <= 3; k++) {
        let dx = f32(k) * 1.5;
        let wy = (0.5 - samp(BANDS * 2u, WAVE, (kx + dx) / kw) * 0.42) * kh;
        d2 = min(d2, (ky - wy) * (ky - wy) + dx * dx);
    }
    let dist = sqrt(d2);
    let core = exp(-d2 / 6.0) * 0.85;
    let glow = 0.45 * exp(-dist / 18.0);
    return fin(BG + col * glow + vec3<f32>(core), pos);
}

@fragment
fn fs_radial(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dx = pos.x - u.w * 0.5;
    let dy = pos.y - u.h * 0.5;
    let r = sqrt(dx * dx + dy * dy) / (u.h * 0.5);
    let a = atan2(dy, dx) / TAU + 0.5;
    let tt = abs(a * 2.0 - 1.0);
    let r0 = 0.34 + u.bass * 0.14;
    let len = samp(0u, BANDS, tt) * 0.9;
    let seg = fract(a * 120.0);
    let hue = tt * 0.75 + u.time * 0.03 + u.hue;
    if (r > r0 && r < r0 + len && seg > 0.18) {
        return fin(hsv(hue, 0.85, 1.0) * (1.0 - 0.5 * (r - r0) / max(len, 0.001)), pos);
    }
    var core = 0.0;
    if (r < r0) { core = pow(1.0 - r / r0, 2.0) * (0.25 + u.bass); }
    return fin(BG + hsv(u.time * 0.03 + u.hue, 0.6, 1.0) * min(core, 1.0), pos);
}

@fragment
fn fs_plasma(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let t = u.phase;
    let x = pos.x;
    let y = pos.y;
    let cx = x - u.w * 0.5;
    let cy = y - u.h * 0.5;
    let p = sin(x * 0.012 + t) + sin(y * 0.017 + t * 1.3) + sin((x + y) * 0.008 + t * 0.7)
        + sin(sqrt(cx * cx + cy * cy) * 0.02 - t * 1.6);
    let hue = p * 0.12 + u.time * 0.02 + u.bass * 0.25 + u.hue;
    return fin(hsv(hue, 0.8, clamp(0.45 + 0.4 * u.bass + 0.1 * sin(p * 3.0), 0.0, 1.0)), pos);
}

@fragment
fn fs_tunnel(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let v = vec2<f32>(pos.x - u.w * 0.5, pos.y - u.h * 0.5);
    let dist = shape_dist(min(style(), 2u), v);
    let a = atan2(v.y, v.x) / TAU + 0.5;
    let tt = abs(a * 2.0 - 1.0);
    let z = 90.0 / (dist + 12.0);
    let ring = pow(1.0 - abs(fract(z * 4.0 + u.phase * 1.2) * 2.0 - 1.0), 6.0);
    let lvl = samp(0u, BANDS, tt);
    var stripe = 0.0;
    if (fract(a * 24.0 + z * 1.5) < 0.5) { stripe = lvl * 0.45; }
    let fog = min(dist / 140.0, 1.0);
    let k = fog * (ring * (0.35 + 1.4 * u.bass) + stripe);
    return fin(BG + hsv(z * 0.4 + u.time * 0.03 + u.hue, 0.75, 1.0) * k, pos);
}

@fragment
fn fs_ripples(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    var c = BG;
    let shape = style();
    for (var i = 0u; i < RIPPLES; i++) {
        let b = RIP_BASE + i * 4u;
        let age = d[b + 2u];
        if (age >= RIPPLE_LIFE) { continue; }
        let v = pos.xy - vec2<f32>(d[b], d[b + 1u]);
        var dist = length(v);
        if (shape > 0u) { dist = shape_dist(shape + 2u, v); }
        let q = 1.0 - age / RIPPLE_LIFE;
        let e = (dist - age * RIPPLE_SPEED) / 9.0;
        var k = exp(-e * e) * q * q;
        let fl = max(1.0 - age * 5.0, 0.0);
        if (fl > 0.0 && dist < 150.0) { k += exp(-dist / 25.0) * fl; }
        c += hsv(d[b + 3u], 0.7, 1.0) * k;
    }
    return fin(c, pos);
}

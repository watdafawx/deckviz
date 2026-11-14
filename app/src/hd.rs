//! HD effects: the whole deck is one canvas (keys + physical gaps), rendered every frame on the CPU or GPU,
//! then cut into key images, JPEG-encoded and sent. Unchanged keys are skipped.
//!
//! Every effect exists twice with the same look: `CpuRenderer` below (lookup tables) and `hd.wgsl` (GPU).
use bytemuck::{Pod, Zeroable};
use std::f32::consts::TAU;
use std::time::Instant;

pub const BANDS: usize = 64;
pub const WAVE: usize = 512;
pub const RIPPLES: usize = 8;
pub const DATA_LEN: usize = BANDS * 2 + WAVE + RIPPLES * 4;
pub const JPEG_QUALITY: u8 = 80;
const RIP_BASE: usize = BANDS * 2 + WAVE;
pub const RIPPLE_LIFE: f32 = 1.6;
pub const RIPPLE_SPEED: f32 = 280.0; // px/s

/// (id, label, shader entry point)
pub const EFFECTS: &[(&str, &str, &str)] = &[
    ("hd-spectrum", "HD Spectrum", "fs_spectrum"),
    ("hd-scope", "HD Oscilloscope", "fs_scope"),
    ("hd-radial", "HD Radial", "fs_radial"),
    ("hd-plasma", "HD Plasma", "fs_plasma"),
    ("hd-tunnel", "HD Tunnel", "fs_tunnel"),
    ("hd-ripples", "HD Ripples", "fs_ripples"),
];

#[derive(Clone, Copy)]
pub struct Geo {
    pub key: u32,
    pub gap: u32,
    pub rows: u32,
    pub cols: u32,
    pub w: u32,
    pub h: u32,
}

impl Geo {
    /// Gap ~ the physical bezel between keys, so shapes line up across keys.
    pub fn new(key: u32, rows: u32, cols: u32) -> Self {
        let gap = key / 3;
        Self { key, gap, rows, cols, w: cols * key + (cols - 1) * gap, h: rows * key + (rows - 1) * gap }
    }
    pub fn origin(&self, r: u32, c: u32) -> (u32, u32) {
        (c * (self.key + self.gap), r * (self.key + self.gap))
    }
    /// Canvas coordinate -> key space; with `frac` 1 the canvas is scaled in instead (true shape,
    /// what falls in a gap is hidden). `x` picks the axis.
    pub fn key_space_g(&self, p: u32, frac: f32, x: bool) -> f32 {
        let ks = self.key_space(p);
        if frac <= 0.0 {
            return ks;
        }
        let (kw, kh) = ((self.cols * self.key) as f32, (self.rows * self.key) as f32);
        let s = (kw / self.w as f32).min(kh / self.h as f32);
        let real = if x { (p as f32 + 0.5 - self.w as f32 * 0.5) * s + kw * 0.5 } else { (p as f32 + 0.5 - self.h as f32 * 0.5) * s + kh * 0.5 };
        ks + (real - ks) * frac
    }
    /// Canvas coordinate -> "key space" (gaps removed), pixel center.
    pub fn key_space(&self, p: u32) -> f32 {
        let cell = self.key + self.gap;
        ((p / cell) * self.key + (p % cell).min(self.key - 1)) as f32 + 0.5
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
pub struct Uniforms {
    pub time: f32,
    pub phase: f32, // speed-modulated clock (plasma, tunnel)
    pub bass: f32,
    pub energy: f32,
    pub w: f32,
    pub h: f32,
    pub key: f32,
    pub gap: f32,
    pub hue: f32, // user color shift
    pub pal: f32, // spectrum palette
    pub cr: f32,  // scope line color
    pub cg: f32,
    pub cb: f32,
    pub style: f32,  // style / shape choice of the current effect
    pub border: f32, // beat border flash 0..1
    /// Oscilloscope: 0 key space (gaps skipped), 1 true shape across the gaps.
    pub gaps: f32,
}

/// Everything an effect needs for one frame. `data` = bands | peaks | wave | ripples (same layout as the GPU buffer).
pub struct FrameData {
    pub u: Uniforms,
    pub data: Vec<f32>,
    geo: Geo,
    peak_hold: [f32; BANDS],
    start: Instant,
    wave_gain: f32,
    bass_slow: f32,
    cooldown: f32,
    since_ripple: f32,
    beat_cool: f32,
    rng: u32,
    pub opts: crate::catalog::Opts,
}

impl FrameData {
    pub fn new(geo: &Geo) -> Self {
        let mut data = vec![0.0; DATA_LEN];
        for i in 0..RIPPLES {
            data[RIP_BASE + i * 4 + 2] = RIPPLE_LIFE; // all dead
        }
        Self {
            u: Uniforms { w: geo.w as f32, h: geo.h as f32, key: geo.key as f32, gap: geo.gap as f32, ..Default::default() },
            data,
            geo: *geo,
            peak_hold: [0.0; BANDS],
            start: Instant::now(),
            wave_gain: 0.002,
            bass_slow: 0.0,
            cooldown: 0.0,
            since_ripple: 0.0,
            beat_cool: 0.0,
            rng: 0x9e3779b9,
            opts: Default::default(),
        }
    }
    pub fn bands(&self) -> &[f32] {
        &self.data[..BANDS]
    }
    pub fn peaks(&self) -> &[f32] {
        &self.data[BANDS..BANDS * 2]
    }
    pub fn wave(&self) -> &[f32] {
        &self.data[BANDS * 2..BANDS * 2 + WAVE]
    }
    /// (x, y, age, hue) per ripple
    pub fn ripple(&self, i: usize) -> [f32; 4] {
        let b = RIP_BASE + i * 4;
        [self.data[b], self.data[b + 1], self.data[b + 2], self.data[b + 3]]
    }
    fn rand(&mut self) -> u32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng
    }

    /// `levels`: BANDS smoothed 0..=1. `samples`: recent audio, oldest first (any length >= WAVE).
    pub fn update(&mut self, levels: &[f32], samples: &[f32], dt: f32) {
        self.data[..BANDS].copy_from_slice(&levels[..BANDS]);
        for i in 0..BANDS {
            // peak caps: jump up, hold briefly, then fall
            if levels[i] >= self.data[BANDS + i] {
                self.data[BANDS + i] = levels[i];
                self.peak_hold[i] = 0.4;
            } else if self.peak_hold[i] > 0.0 {
                self.peak_hold[i] -= dt;
            } else {
                self.data[BANDS + i] = (self.data[BANDS + i] - 0.6 * dt).max(levels[i]);
            }
        }
        // waveform: auto gain (instant up, slow down) so quiet music still fills the deck
        let tail = &samples[samples.len() - WAVE..];
        let peak = tail.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        self.wave_gain = if peak > self.wave_gain { peak } else { (self.wave_gain * (1.0 - 0.5 * dt)).max(0.002) };
        let k = if peak < 1e-5 { 0.0 } else { 1.0 / self.wave_gain };
        for (d, &s) in self.data[BANDS * 2..RIP_BASE].iter_mut().zip(tail) {
            *d = (s * k).clamp(-1.2, 1.2);
        }
        let bass = levels[..6].iter().sum::<f32>() / 6.0;
        let energy = levels.iter().sum::<f32>() / BANDS as f32;
        self.u.bass = self.u.bass * 0.6 + bass * 0.4;
        self.u.energy = self.u.energy * 0.8 + energy * 0.2;
        self.u.time = self.start.elapsed().as_secs_f32();
        self.u.phase += dt * (0.4 + self.u.energy * 3.0) * self.opts.speed();
        self.u.hue = self.opts.get("hue");
        self.u.pal = self.opts.get("palette");
        let line = match self.opts.idx("color") {
            0 => mix3([0.1, 0.9, 1.0], [1.0, 0.3, 0.9], (self.u.energy * 1.5).clamp(0.0, 1.0)),
            i => crate::catalog::color(i).unwrap_or([1.0; 3]),
        };
        [self.u.cr, self.u.cg, self.u.cb] = line;
        self.u.style = self.opts.get("style") + self.opts.get("shape");
        self.u.gaps = self.opts.get("gaps");

        // ripples: age, then spawn one on a bass hit (or now and then while music plays)
        for i in 0..RIPPLES {
            let a = &mut self.data[RIP_BASE + i * 4 + 2];
            *a = (*a + dt).min(RIPPLE_LIFE);
        }
        self.bass_slow += (bass - self.bass_slow) * (dt * 3.0).min(1.0);
        self.cooldown -= dt;
        self.since_ripple += dt;
        // ripple frequency option: (hit threshold, cooldown, max quiet gap)
        let (thr, cool, gap) = [(0.16, 0.35, 2.0), (0.1, 0.15, 1.0), (0.06, 0.07, 0.5)][self.opts.idx("freq").min(2)];
        let hit = bass - self.bass_slow > thr || (self.since_ripple > gap && energy > 0.15);
        if self.cooldown <= 0.0 && bass > 0.12 && hit {
            self.cooldown = cool;
            self.since_ripple = 0.0;
            let slot = (0..RIPPLES).max_by(|&a, &b| self.ripple(a)[2].total_cmp(&self.ripple(b)[2])).unwrap();
            let key = self.rand() % (self.geo.rows * self.geo.cols);
            let (x0, y0) = self.geo.origin(key / self.geo.cols, key % self.geo.cols);
            let loudest = (0..BANDS).max_by(|&a, &b| levels[a].total_cmp(&levels[b])).unwrap();
            let r = (self.rand() >> 8) as f32 / (1u32 << 24) as f32;
            let hue = match self.opts.idx("palette") {
                1 => 0.5 + r * 0.17,  // ocean
                2 => r * 0.12,        // fire
                3 => [0.83, 0.5, 0.15, 0.95][(r * 4.0) as usize % 4], // neon
                _ => (loudest as f32 / BANDS as f32 * 0.8 + self.u.time * 0.05).fract(),
            };
            let half = self.geo.key as f32 * 0.5;
            let b = RIP_BASE + slot * 4;
            self.data[b..b + 4].copy_from_slice(&[x0 as f32 + half, y0 as f32 + half, 0.0, hue]);
        }

        // beat border: flash on a kick, then decay
        self.beat_cool -= dt;
        self.u.border *= (-dt * 5.0).exp();
        if self.opts.idx("border") == 0 {
            self.u.border = 0.0;
        } else if self.beat_cool <= 0.0 && bass > 0.12 && bass - self.bass_slow > 0.07 {
            self.u.border = 1.0;
            self.beat_cool = 0.18;
        }
        if self.u.border < 0.01 {
            self.u.border = 0.0;
        }
    }
}

// ---------------------------------------------------------------- CPU rendering (mirrors hd.wgsl)

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}
fn hsv(h: f32, s: f32, v: f32) -> [f32; 3] {
    let k = |n: f32| {
        let k = (n + h.rem_euclid(1.0) * 6.0) % 6.0;
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [k(5.0), k(3.0), k(1.0)]
}
const BG: [f32; 3] = [0.024, 0.024, 0.04];
const GREEN: [f32; 3] = [0.0, 0.86, 0.47];
const YELLOW: [f32; 3] = [0.98, 0.75, 0.0];
const RED: [f32; 3] = [1.0, 0.2, 0.18];

fn heat(t: f32, pal: f32) -> [f32; 3] {
    match pal as u32 {
        1 => if t < 0.5 { mix3([0.1, 0.25, 1.0], [0.2, 0.85, 1.0], t * 2.0) } else { mix3([0.2, 0.85, 1.0], [0.95, 0.97, 1.0], (t - 0.5) * 2.0) },
        2 => hsv(0.7 - t * 0.7, 0.85, 1.0),
        3 => mix3([0.0, 0.35, 0.12], [0.3, 1.0, 0.5], t),
        _ => if t < 0.5 { mix3(GREEN, YELLOW, t * 2.0) } else { mix3(YELLOW, RED, (t - 0.5) * 2.0) },
    }
}
fn sample(arr: &[f32], t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0) * (arr.len() - 1) as f32;
    let i = x.floor() as usize;
    let j = (i + 1).min(arr.len() - 1);
    arr[i] + (arr[j] - arr[i]) * (x - i as f32)
}

#[inline(always)]
fn to8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0) as u8
}

/// Shade every key pixel. `f(x, y, i)` gets canvas pixel coords and the index into per-key-pixel static maps.
/// Writes straight into per-key RGB buffers, 180° flipped for the XL.
#[inline(always)]
fn paint(geo: &Geo, keys: &mut [Vec<u8>], mut f: impl FnMut(usize, usize, usize) -> [f32; 3]) {
    let k = geo.key as usize;
    for kr in 0..geo.rows {
        for kc in 0..geo.cols {
            let (x0, y0) = geo.origin(kr, kc);
            let kidx = (kr * geo.cols + kc) as usize;
            let buf = &mut keys[kidx];
            let base = kidx * k * k;
            for py in 0..k {
                let y = y0 as usize + py;
                let orow = (k - 1 - py) * k;
                for px in 0..k {
                    let c = f(x0 as usize + px, y, base + py * k + px);
                    let o = (orow + k - 1 - px) * 3;
                    buf[o] = to8(c[0]);
                    buf[o + 1] = to8(c[1]);
                    buf[o + 2] = to8(c[2]);
                }
            }
        }
    }
}

const RBINS: usize = 512; // angle bins
const HUE_N: usize = 1024; // hue table
const SIN3_N: usize = 1024; // plasma: sin(3p) table over p in [-4.5, 4.5]
const RING_N: usize = 1024; // tunnel: ring profile over fract(v)
const BIN_MASK: u16 = 0x3fff;
const SEG_BIT: u16 = 0x8000; // radial: inside a bar segment
const STRIPE_BIT: u16 = 0x4000; // tunnel: on a stripe

/// CPU renderer: same looks as hd.wgsl, but everything that does not change per pixel is
/// precomputed (per frame per column/row, or once per geometry), so the per-pixel work is a few lookups.
pub struct CpuRenderer {
    geo: Geo,
    rad_r: Vec<f32>,   // distance from center / (h/2), per key pixel
    rad_bin: Vec<u16>, // mirrored-angle bin | SEG_BIT | STRIPE_BIT
    dist: Vec<u16>,    // distance from center in half pixels
    ks_r: Vec<f32>,    // ring scope: key-space distance from center
    ks_bin: Vec<u16>,  // ring scope: key-space angle bin (0..WAVE)
    ks_gaps: f32,      // the "Key gaps" value ks_r / ks_bin were built for
    tun_shape: u32,    // tunnel tables below are built for this shape
    tun_z: Vec<f32>,   // tunnel depth
    tun_d: Vec<u16>,   // tunnel shape distance in half pixels
    tun_bin: Vec<u16>, // angle bin | STRIPE_BIT
    cols: Vec<[f32; 10]>,
    rows: Vec<[f32; 4]>,
    tab: Vec<[f32; 4]>,
    tab2: Vec<f32>,
    tab3: Vec<f32>,
}

fn tunnel_z(d: f32) -> f32 {
    90.0 / (d + 12.0)
}

/// Distance in a shape metric: 0 circle, 1 square, 2 hexagon, 3 diamond, 4 square (ripples).
fn shape_dist(shape: u32, dx: f32, dy: f32) -> f32 {
    let (ax, ay) = (dx.abs(), dy.abs());
    match shape {
        1 | 4 => ax.max(ay),
        2 => ay.max(ax * 0.866 + ay * 0.5),
        3 => (ax + ay) * 0.7071,
        _ => (dx * dx + dy * dy).sqrt(),
    }
}

/// Ring scope: (base radius, wave amplitude) in key-space pixels.
fn ring_scope_radius(kh: f32, bass: f32) -> (f32, f32) {
    (kh * 0.28 * (1.0 + 0.25 * bass), kh * 0.17)
}

/// Fades the ring wave to zero at the seam (angle 0 / 1) so the ends meet.
fn ring_taper(a: f32) -> f32 {
    (a.min(1.0 - a) * 12.0).min(1.0)
}

/// Beat border: light the deck edge (outer keys) on the kick. Same falloff as `fin` in hd.wgsl.
fn border(geo: &Geo, keys: &mut [Vec<u8>], amt: f32, col: [f32; 3]) {
    let k = geo.key as usize;
    let (kw, kh) = ((geo.cols * geo.key) as f32, (geo.rows * geo.key) as f32);
    for kr in 0..geo.rows {
        for kc in 0..geo.cols {
            if kr > 0 && kr + 1 < geo.rows && kc > 0 && kc + 1 < geo.cols {
                continue;
            }
            let buf = &mut keys[(kr * geo.cols + kc) as usize];
            for py in 0..k {
                let ky = (kr as usize * k + py) as f32 + 0.5;
                for px in 0..k {
                    let kx = (kc as usize * k + px) as f32 + 0.5;
                    let d = kx.min(kw - kx).min(ky).min(kh - ky);
                    if d > 100.0 {
                        continue;
                    }
                    let a = amt * 0.9 * (-d / 30.0).exp();
                    let o = ((k - 1 - py) * k + (k - 1 - px)) * 3;
                    for ch in 0..3 {
                        buf[o + ch] = to8(buf[o + ch] as f32 / 255.0 + col[ch] * a);
                    }
                }
            }
        }
    }
}

impl CpuRenderer {
    pub fn new(geo: Geo) -> Self {
        let k = geo.key as usize;
        let n = (geo.rows * geo.cols) as usize * k * k;
        let (mut rad_r, mut rad_bin, mut dist) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n));
        let (mut ks_r, mut ks_bin) = (Vec::with_capacity(n), Vec::with_capacity(n));
        let (cx, cy) = (geo.w as f32 * 0.5, geo.h as f32 * 0.5);
        let (kcx, kcy) = ((geo.cols * geo.key) as f32 * 0.5, (geo.rows * geo.key) as f32 * 0.5);
        for kr in 0..geo.rows {
            for kc in 0..geo.cols {
                let (x0, y0) = geo.origin(kr, kc);
                for py in 0..k {
                    for px in 0..k {
                        let (dx, dy) = ((x0 as usize + px) as f32 + 0.5 - cx, (y0 as usize + py) as f32 + 0.5 - cy);
                        let d = (dx * dx + dy * dy).sqrt();
                        let a = dy.atan2(dx) / TAU + 0.5;
                        let tt = (a * 2.0 - 1.0).abs();
                        let mut bin = (tt * (RBINS - 1) as f32).round() as u16;
                        if (a * 120.0).fract() > 0.18 {
                            bin |= SEG_BIT;
                        }
                        rad_r.push(d / cy);
                        rad_bin.push(bin);
                        dist.push((d * 2.0).round() as u16);
                        let (kx, ky) = ((kc * geo.key) as f32 + px as f32 + 0.5 - kcx, (kr * geo.key) as f32 + py as f32 + 0.5 - kcy);
                        ks_r.push((kx * kx + ky * ky).sqrt());
                        ks_bin.push(((ky.atan2(kx) / TAU + 0.5) * (WAVE - 1) as f32).round() as u16);
                    }
                }
            }
        }
        Self { geo, rad_r, rad_bin, dist, ks_r, ks_bin, ks_gaps: 0.0, tun_shape: u32::MAX, tun_z: Vec::new(), tun_d: Vec::new(), tun_bin: Vec::new(), cols: Vec::new(), rows: Vec::new(), tab: Vec::new(), tab2: Vec::new(), tab3: Vec::new() }
    }

    /// Tunnel depth / fog / stripe tables for one shape (0 circle, 1 square, 2 hexagon). Built on first use.
    fn build_tunnel(&mut self, shape: u32) {
        if self.tun_shape == shape {
            return;
        }
        let geo = self.geo;
        let k = geo.key as usize;
        let (cx, cy) = (geo.w as f32 * 0.5, geo.h as f32 * 0.5);
        self.tun_z.clear();
        self.tun_d.clear();
        self.tun_bin.clear();
        for kr in 0..geo.rows {
            for kc in 0..geo.cols {
                let (x0, y0) = geo.origin(kr, kc);
                for py in 0..k {
                    for px in 0..k {
                        let (dx, dy) = ((x0 as usize + px) as f32 + 0.5 - cx, (y0 as usize + py) as f32 + 0.5 - cy);
                        let d = shape_dist(shape, dx, dy);
                        let a = dy.atan2(dx) / TAU + 0.5;
                        let z = tunnel_z(d);
                        let mut bin = ((a * 2.0 - 1.0).abs() * (RBINS - 1) as f32).round() as u16;
                        if (a * 24.0 + z * 1.5).fract() < 0.5 {
                            bin |= STRIPE_BIT;
                        }
                        self.tun_z.push(z);
                        self.tun_d.push((d * 2.0).round() as u16);
                        self.tun_bin.push(bin);
                    }
                }
            }
        }
        self.tun_shape = shape;
    }

    pub fn render(&mut self, effect: usize, f: &FrameData, keys: &mut [Vec<u8>]) {
        match effect {
            0 => self.spectrum(f, keys),
            1 if f.u.style as u32 == 1 => self.ring_scope(f, keys),
            1 => self.scope(f, keys),
            2 => self.radial(f, keys),
            3 => self.plasma(f, keys),
            4 => self.tunnel(f, keys),
            _ => self.ripples(f, keys),
        }
        if f.u.border > 0.0 {
            border(&self.geo, keys, f.u.border, hsv(f.u.time * 0.05 + f.u.hue, 0.45, 1.0));
        }
    }

    fn spectrum(&mut self, f: &FrameData, keys: &mut [Vec<u8>]) {
        let g = self.geo;
        let (w, h) = (g.w as f32, g.h as f32);
        let n = 48.0;
        let style = f.u.style as u32; // 0 bars, 1 mirror, 2 line
        self.cols.clear();
        for x in 0..g.w {
            let nx = (x as f32 + 0.5) / w;
            let local = (nx * n).fract();
            let t = if style == 2 { nx } else { ((nx * n).floor() + 0.5) / n };
            let (lvl, pk) = (sample(f.bands(), t), sample(f.peaks(), t));
            let hl = heat(lvl, f.u.pal);
            let gap = if style == 2 || (0.14..=0.86).contains(&local) { 0.0 } else { 1.0 };
            self.cols.push([lvl, pk, hl[0], hl[1], hl[2], gap, 0.0, 0.0, 0.0, 0.0]);
        }
        self.rows.clear();
        for y in 0..g.h {
            let fy = (y as f32 + 0.5) / h;
            let vb = if style == 1 { (fy * 2.0 - 1.0).abs() } else { 1.0 - fy };
            let hv = heat(vb, f.u.pal);
            self.rows.push([vb, hv[0], hv[1], hv[2]]);
        }
        let (cols, rows) = (&self.cols, &self.rows);
        if style == 2 {
            // filled line: dim area under a bright glowing edge
            paint(&g, keys, |x, y, _| {
                let c = &cols[x];
                let r = &rows[y];
                let (lvl, vb) = (c[0], r[0]);
                let e = (vb - lvl) * h;
                if e > 60.0 {
                    return BG;
                }
                let mut out = BG;
                if vb < lvl {
                    let k = 0.18 + 0.32 * vb / lvl.max(0.001);
                    out = [r[1] * k, r[2] * k, r[3] * k];
                }
                let core = (-e * e / 5.0).exp() * 0.9;
                let glow = 0.35 * (-e.abs() / 10.0).exp();
                let k = glow + core * 0.6;
                [out[0] + c[2] * k + core * 0.4, out[1] + c[3] * k + core * 0.4, out[2] + c[4] * k + core * 0.4]
            });
            return;
        }
        paint(&g, keys, |x, y, _| {
            let c = &cols[x];
            if c[5] > 0.0 {
                return BG;
            }
            let (lvl, pk) = (c[0], c[1]);
            let r = &rows[y];
            let vb = r[0];
            if (vb - pk).abs() < 0.012 && pk > 0.02 {
                return [0.95, 0.97, 1.0];
            }
            if vb < lvl {
                let k = 0.6 + 0.4 * vb / lvl.max(0.001);
                return [r[1] * k, r[2] * k, r[3] * k];
            }
            let d = vb - lvl;
            if d > 0.25 {
                return BG;
            }
            let k = 0.25 * (-d * 25.0).exp();
            [BG[0] + c[2] * k, BG[1] + c[3] * k, BG[2] + c[4] * k]
        });
    }

    /// Drawn in key space (gaps removed) so the line never hides in a bezel.
    fn scope(&mut self, f: &FrameData, keys: &mut [Vec<u8>]) {
        let g = self.geo;
        let (kw, kh) = ((g.cols * g.key) as f32, (g.rows * g.key) as f32);
        let wave = f.wave();
        self.cols.clear();
        for x in 0..g.w {
            let kx = g.key_space_g(x, f.u.gaps, true);
            let mut c = [0.0f32; 10];
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for k in 0..7 {
                let xs = kx + (k as f32 - 3.0) * 1.5;
                let wy = (0.5 - sample(wave, xs / kw) * 0.42) * kh;
                c[k] = wy;
                lo = lo.min(wy);
                hi = hi.max(wy);
            }
            c[7] = lo;
            c[8] = hi;
            self.cols.push(c);
        }
        self.rows.clear();
        for y in 0..g.h {
            self.rows.push([g.key_space_g(y, f.u.gaps, false), 0.0, 0.0, 0.0]);
        }
        let col = [f.u.cr, f.u.cg, f.u.cb];
        let (cols, rows) = (&self.cols, &self.rows);
        paint(&g, keys, |x, y, _| {
            let c = &cols[x];
            let yy = rows[y][0];
            let dmin = if yy < c[7] { c[7] - yy } else if yy > c[8] { yy - c[8] } else { 0.0 };
            if dmin > 110.0 {
                return BG; // glow < 0.1%: nothing visible
            }
            let mut d2 = f32::MAX;
            for k in 0..7 {
                let dy = yy - c[k];
                let dx = (k as f32 - 3.0) * 1.5;
                d2 = d2.min(dy * dy + dx * dx);
            }
            let d = d2.sqrt();
            let core = (-d2 / 6.0).exp() * 0.85;
            let glow = 0.45 * (-d / 18.0).exp();
            [BG[0] + col[0] * glow + core, BG[1] + col[1] * glow + core, BG[2] + col[2] * glow + core]
        });
    }

    /// The waveform wrapped around a circle that breathes with the bass (key space).
    fn ring_scope(&mut self, f: &FrameData, keys: &mut [Vec<u8>]) {
        let g = self.geo;
        let kh = (g.rows * g.key) as f32;
        if f.u.gaps != self.ks_gaps {
            // rebuild the per-pixel radius / angle tables for the new "Key gaps" setting
            self.ks_gaps = f.u.gaps;
            let k = g.key as usize;
            let (kcx, kcy) = ((g.cols * g.key) as f32 * 0.5, kh * 0.5);
            self.ks_r.clear();
            self.ks_bin.clear();
            for kr in 0..g.rows {
                for kc in 0..g.cols {
                    let (x0, y0) = g.origin(kr, kc);
                    for py in 0..k {
                        for px in 0..k {
                            let kx = g.key_space_g(x0 + px as u32, f.u.gaps, true) - kcx;
                            let ky = g.key_space_g(y0 + py as u32, f.u.gaps, false) - kcy;
                            self.ks_r.push((kx * kx + ky * ky).sqrt());
                            self.ks_bin.push(((ky.atan2(kx) / TAU + 0.5) * (WAVE - 1) as f32).round() as u16);
                        }
                    }
                }
            }
        }
        let (r0, amp) = ring_scope_radius(kh, f.u.bass);
        let wave = f.wave();
        self.tab2.clear(); // line radius per angle bin
        for b in 0..WAVE {
            let a = b as f32 / (WAVE - 1) as f32;
            self.tab2.push(r0 + wave[b] * amp * ring_taper(a));
        }
        let col = [f.u.cr, f.u.cg, f.u.cb];
        let (tab2, ks_r, ks_bin) = (&self.tab2, &self.ks_r, &self.ks_bin);
        paint(&g, keys, |_, _, i| {
            let d = (ks_r[i] - tab2[ks_bin[i] as usize]).abs();
            if d > 110.0 {
                return BG;
            }
            let core = (-d * d / 6.0).exp() * 0.85;
            let glow = 0.45 * (-d / 18.0).exp();
            [BG[0] + col[0] * glow + core, BG[1] + col[1] * glow + core, BG[2] + col[2] * glow + core]
        });
    }

    fn radial(&mut self, f: &FrameData, keys: &mut [Vec<u8>]) {
        let g = self.geo;
        let u = f.u;
        self.tab.clear();
        for b in 0..RBINS {
            let tt = b as f32 / (RBINS - 1) as f32;
            let c = hsv(tt * 0.75 + u.time * 0.03 + u.hue, 0.85, 1.0);
            self.tab.push([sample(f.bands(), tt) * 0.9, c[0], c[1], c[2]]);
        }
        let r0 = 0.34 + u.bass * 0.14;
        let core_col = hsv(u.time * 0.03 + u.hue, 0.6, 1.0);
        let core_k = 0.25 + u.bass;
        let (tab, rad_r, rad_bin) = (&self.tab, &self.rad_r, &self.rad_bin);
        paint(&g, keys, |_, _, i| {
            let r = rad_r[i];
            let b = rad_bin[i];
            let t = &tab[(b & BIN_MASK) as usize];
            let len = t[0];
            if b & SEG_BIT != 0 && r > r0 && r < r0 + len {
                let k = 1.0 - 0.5 * (r - r0) / len.max(0.001);
                return [t[1] * k, t[2] * k, t[3] * k];
            }
            if r < r0 {
                let q = 1.0 - r / r0;
                let k = (q * q * core_k).min(1.0);
                return [BG[0] + core_col[0] * k, BG[1] + core_col[1] * k, BG[2] + core_col[2] * k];
            }
            BG
        });
    }

    fn plasma(&mut self, f: &FrameData, keys: &mut [Vec<u8>]) {
        let g = self.geo;
        let u = f.u;
        let t = u.phase;
        self.cols.clear();
        for x in 0..g.w {
            let mut c = [0.0f32; 10];
            c[0] = ((x as f32 + 0.5) * 0.012 + t).sin();
            self.cols.push(c);
        }
        self.rows.clear();
        for y in 0..g.h {
            self.rows.push([((y as f32 + 0.5) * 0.017 + t * 1.3).sin(), 0.0, 0.0, 0.0]);
        }
        self.tab2.clear(); // sin((x+y) * 0.008 + 0.7t), indexed by x+y
        for s in 0..(g.w + g.h) {
            self.tab2.push(((s as f32 + 1.0) * 0.008 + t * 0.7).sin());
        }
        let max_d = self.dist.iter().copied().max().unwrap_or(0) as usize;
        self.tab3.clear(); // sin(dist * 0.02 - 1.6t), indexed by half pixels
        for d in 0..=max_d {
            self.tab3.push((d as f32 * 0.5 * 0.02 - t * 1.6).sin());
        }
        self.tab.clear(); // hue table (v = 1) and sin(3p) table in [3]
        for i in 0..HUE_N.max(SIN3_N) {
            let c = hsv(i as f32 / HUE_N as f32, 0.8, 1.0);
            let p = -4.5 + 9.0 * i as f32 / (SIN3_N - 1) as f32;
            self.tab.push([c[0], c[1], c[2], (p * 3.0).sin()]);
        }
        let hue0 = u.time * 0.02 + u.bass * 0.25 + u.hue;
        let v0 = 0.45 + 0.4 * u.bass;
        let (cols, rows, tab, tab2, tab3, dist) = (&self.cols, &self.rows, &self.tab, &self.tab2, &self.tab3, &self.dist);
        paint(&g, keys, |x, y, i| {
            let p = cols[x][0] + rows[y][0] + tab2[x + y] + tab3[dist[i] as usize];
            let hue = (p * 0.12 + hue0).rem_euclid(1.0);
            let c = &tab[((hue * HUE_N as f32) as usize).min(HUE_N - 1)];
            let s3 = tab[(((p + 4.5) / 9.0 * (SIN3_N - 1) as f32) as usize).min(SIN3_N - 1)][3];
            let v = (v0 + 0.1 * s3).clamp(0.0, 1.0);
            [c[0] * v, c[1] * v, c[2] * v]
        });
    }

    /// Rings fly toward you (faster with energy, brighter on bass); twisted stripes light up per frequency.
    fn tunnel(&mut self, f: &FrameData, keys: &mut [Vec<u8>]) {
        let g = self.geo;
        let u = f.u;
        self.tab.clear(); // [0..RBINS): band level per angle bin; hue table at [RBINS..)
        for b in 0..RBINS {
            self.tab.push([sample(f.bands(), b as f32 / (RBINS - 1) as f32), 0.0, 0.0, 0.0]);
        }
        for i in 0..HUE_N {
            let c = hsv(i as f32 / HUE_N as f32, 0.75, 1.0);
            self.tab.push([c[0], c[1], c[2], 0.0]);
        }
        self.tab2.clear(); // ring profile over fract(v)
        for i in 0..RING_N {
            let fv = i as f32 / RING_N as f32;
            self.tab2.push((1.0 - (fv * 2.0 - 1.0).abs()).powi(6));
        }
        let ring_k = 0.35 + 1.4 * u.bass;
        let ph = u.phase * 1.2;
        let hue0 = u.time * 0.03 + u.hue;
        self.build_tunnel((u.style as u32).min(2));
        let (tab, tab2, rad_bin, dist, tun_z) = (&self.tab, &self.tab2, &self.tun_bin, &self.tun_d, &self.tun_z);
        paint(&g, keys, |_, _, i| {
            let z = tun_z[i];
            let b = rad_bin[i];
            let ring = tab2[(((z * 4.0 + ph).fract()) * RING_N as f32) as usize % RING_N];
            let lvl = tab[(b & BIN_MASK) as usize][0];
            let stripe = if b & STRIPE_BIT != 0 { lvl * 0.45 } else { 0.0 };
            let fog = (dist[i] as f32 * (1.0 / 280.0)).min(1.0);
            let hue = (z * 0.4 + hue0).fract();
            let c = &tab[RBINS + ((hue * HUE_N as f32) as usize).min(HUE_N - 1)];
            let k = fog * (ring * ring_k + stripe);
            [BG[0] + c[0] * k, BG[1] + c[1] * k, BG[2] + c[2] * k]
        });
    }

    /// Bass hits splash expanding rings out of random keys.
    fn ripples(&mut self, f: &FrameData, keys: &mut [Vec<u8>]) {
        let g = self.geo;
        let shape = f.u.style as u32; // 0 rings, 1 diamonds, 2 squares
        // live ripples: [x, y, radius, fade, flash, r, g, b, inner, outer] (squared for rings)
        self.cols.clear();
        for i in 0..RIPPLES {
            let [x, y, age, hue] = f.ripple(i);
            if age >= RIPPLE_LIFE {
                continue;
            }
            let r = age * RIPPLE_SPEED;
            let q = 1.0 - age / RIPPLE_LIFE;
            let c = hsv(hue, 0.7, 1.0);
            let (inner, outer) = ((r - 30.0).max(0.0), r + 30.0);
            let (inner, outer) = if shape == 0 { (inner * inner, outer * outer) } else { (inner, outer) };
            self.cols.push([x, y, r, q * q, (1.0 - age * 5.0).max(0.0), c[0], c[1], c[2], inner, outer]);
        }
        let live = &self.cols;
        paint(&g, keys, |x, y, _| {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut out = BG;
            for c in live {
                let (dx, dy) = (px - c[0], py - c[1]);
                let d = if shape == 0 {
                    let d2 = dx * dx + dy * dy;
                    if (d2 < c[8] || d2 > c[9]) && !(c[4] > 0.0 && d2 < 150.0 * 150.0) {
                        continue;
                    }
                    d2.sqrt()
                } else {
                    let d = shape_dist(shape + 2, dx, dy);
                    if (d < c[8] || d > c[9]) && !(c[4] > 0.0 && d < 150.0) {
                        continue;
                    }
                    d
                };
                let e = (d - c[2]) / 9.0;
                let mut k = (-e * e).exp() * c[3];
                if c[4] > 0.0 && d < 150.0 {
                    k += (-d / 25.0).exp() * c[4];
                }
                out = [out[0] + c[5] * k, out[1] + c[6] * k, out[2] + c[7] * k];
            }
            out
        });
    }
}

/// Cut an RGBA canvas (rows padded to `stride` bytes) into per-key RGB buffers (180° flipped).
pub fn slice_canvas(rgba: &[u8], stride: usize, geo: &Geo, keys: &mut [Vec<u8>]) {
    let k = geo.key;
    for r in 0..geo.rows {
        for c in 0..geo.cols {
            let (x0, y0) = geo.origin(r, c);
            let buf = &mut keys[(r * geo.cols + c) as usize];
            for py in 0..k {
                let row = &rgba[(y0 + py) as usize * stride..];
                for px in 0..k {
                    let s = ((x0 + px) * 4) as usize;
                    let o = (((k - 1 - py) * k + (k - 1 - px)) * 3) as usize;
                    buf[o..o + 3].copy_from_slice(&row[s..s + 3]);
                }
            }
        }
    }
}

/// Encodes keys whose pixels changed since last frame. Returns (key, jpeg) pairs.
pub struct KeyEncoder {
    prev: Vec<Vec<u8>>,
    pub out: Vec<(u8, Vec<u8>)>,
}

impl KeyEncoder {
    pub fn new(n: usize) -> Self {
        Self { prev: vec![Vec::new(); n], out: Vec::new() }
    }
    pub fn encode(&mut self, keys: &[Vec<u8>], size: u32) {
        self.out.clear();
        for (i, k) in keys.iter().enumerate() {
            if self.prev[i] == *k {
                continue;
            }
            let mut jpg = Vec::with_capacity(4096);
            jpeg_encoder::Encoder::new(&mut jpg, JPEG_QUALITY)
                .encode(k, size as u16, size as u16, jpeg_encoder::ColorType::Rgb)
                .expect("jpeg");
            self.prev[i].clone_from(k);
            self.out.push((i as u8, jpg));
        }
    }
    pub fn reset(&mut self) {
        self.prev.iter_mut().for_each(|p| p.clear());
    }
}


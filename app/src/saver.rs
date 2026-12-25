//! HD screensavers: animated scenes with no audio, drawn on the CPU into a float canvas
//! (keys + gaps, like hd.rs), then cut into keys. Particles are stamped, so cost stays low.
use std::f32::consts::TAU;

use crate::catalog::Opts;
use crate::hd::Geo;

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
}

fn hsv(h: f32, s: f32, v: f32) -> [f32; 3] {
    let k = |n: f32| {
        let k = (n + h.rem_euclid(1.0) * 6.0) % 6.0;
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [k(5.0), k(3.0), k(1.0)]
}

pub struct Canvas {
    pub geo: Geo,
    px: Vec<[f32; 3]>,
}

impl Canvas {
    fn new(geo: Geo) -> Self {
        Self { geo, px: vec![[0.0; 3]; (geo.w * geo.h) as usize] }
    }
    fn fill(&mut self, c: [f32; 3]) {
        self.px.iter_mut().for_each(|p| *p = c);
    }
    fn fade(&mut self, k: f32) {
        for p in &mut self.px {
            p[0] *= k;
            p[1] *= k;
            p[2] *= k;
        }
    }
    /// Additive soft dot (gaussian falloff) at (x, y).
    fn glow(&mut self, x: f32, y: f32, radius: f32, c: [f32; 3]) {
        let r = (radius * 2.5).ceil() as i32;
        let (cx, cy) = (x as i32, y as i32);
        let inv = 1.0 / (radius * radius);
        for yy in (cy - r).max(0)..=(cy + r).min(self.geo.h as i32 - 1) {
            for xx in (cx - r).max(0)..=(cx + r).min(self.geo.w as i32 - 1) {
                let (dx, dy) = (xx as f32 + 0.5 - x, yy as f32 + 0.5 - y);
                let k = (-(dx * dx + dy * dy) * inv).exp();
                if k < 0.004 {
                    continue;
                }
                let p = &mut self.px[(yy as u32 * self.geo.w + xx as u32) as usize];
                p[0] += c[0] * k;
                p[1] += c[1] * k;
                p[2] += c[2] * k;
            }
        }
    }
    /// Soft line made of dots every pixel.
    fn line(&mut self, a: (f32, f32), b: (f32, f32), radius: f32, c: [f32; 3]) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = dx.abs().max(dy.abs());
        let step = (radius * 0.8).max(0.8);
        let n = (len / step).ceil().max(1.0) as usize;
        // overlapping dots add up to ~1.77 * radius / step; normalize so lines are as bright as one dot
        let k = if len < step { 1.0 } else { (step / (radius * 1.77)).min(1.0) };
        for i in 0..=n {
            let t = i as f32 / n as f32;
            self.glow(a.0 + dx * t, a.1 + dy * t, radius, [c[0] * k, c[1] * k, c[2] * k]);
        }
    }
    fn set_px(&mut self, x: u32, y: u32, c: [f32; 3]) {
        if x < self.geo.w && y < self.geo.h {
            self.px[(y * self.geo.w + x) as usize] = c;
        }
    }
    fn add_px(&mut self, x: u32, y: u32, v: f32) {
        if x < self.geo.w && y < self.geo.h {
            let p = &mut self.px[(y * self.geo.w + x) as usize];
            p[0] += v;
            p[1] += v;
            p[2] += v;
        }
    }
    /// Per-key-pixel shader for effects that compute every pixel.
    fn shade(&mut self, mut f: impl FnMut(f32, f32) -> [f32; 3]) {
        let g = self.geo;
        for kr in 0..g.rows {
            for kc in 0..g.cols {
                let (x0, y0) = g.origin(kr, kc);
                for y in y0..y0 + g.key {
                    for x in x0..x0 + g.key {
                        self.px[(y * g.w + x) as usize] = f(x as f32 + 0.5, y as f32 + 0.5);
                    }
                }
            }
        }
    }
    /// Cut into per-key RGB buffers, 180° flipped for the XL.
    pub fn slice(&self, keys: &mut [Vec<u8>]) {
        let g = self.geo;
        let k = g.key as usize;
        for kr in 0..g.rows {
            for kc in 0..g.cols {
                let (x0, y0) = g.origin(kr, kc);
                let buf = &mut keys[(kr * g.cols + kc) as usize];
                for py in 0..k {
                    let row = (y0 as usize + py) * g.w as usize + x0 as usize;
                    for px in 0..k {
                        let c = self.px[row + px];
                        let o = ((k - 1 - py) * k + (k - 1 - px)) * 3;
                        buf[o] = (c[0].clamp(0.0, 1.0) * 255.0) as u8;
                        buf[o + 1] = (c[1].clamp(0.0, 1.0) * 255.0) as u8;
                        buf[o + 2] = (c[2].clamp(0.0, 1.0) * 255.0) as u8;
                    }
                }
            }
        }
    }
}

const BG: [f32; 3] = [0.012, 0.012, 0.02];

/// Matrix glyph cell in canvas pixels: 16 = (96 + 32) / 8, so the grid lines up with the keys.
const MATRIX_CELL: u32 = 16;

/// density: 0 sparse, 1 normal, 2 dense
fn new_drop(rng: &mut Rng, initial: bool, nrows: usize, density: usize) -> [f32; 3] {
    let (delay, trail_min, trail_span) = [(30.0, 5.0, 10.0), (12.0, 7.0, 16.0), (4.0, 10.0, 20.0)][density.min(2)];
    let start = if initial { rng.next() * nrows as f32 * 1.5 - nrows as f32 * 0.5 } else { -rng.next() * delay };
    [start, 5.0 + rng.next() * 11.0, trail_min + rng.next() * trail_span]
}

fn new_star(rng: &mut Rng, z: Option<f32>) -> [f32; 3] {
    [rng.next() * 2.0 - 1.0, rng.next() * 2.0 - 1.0, z.unwrap_or_else(|| rng.next().max(0.05))]
}

fn new_fly(rng: &mut Rng, w: f32, h: f32) -> [f32; 5] {
    [rng.next() * w, rng.next() * h, rng.next() * TAU, rng.next() * TAU, 0.6 + rng.next() * 1.2]
}

fn new_poly(rng: &mut Rng, w: f32, h: f32) -> Vec<[f32; 4]> {
    (0..4)
        .map(|_| {
            let a = rng.next() * TAU;
            let s = 70.0 + rng.next() * 90.0;
            [rng.next() * w, rng.next() * h, a.cos() * s, a.sin() * s]
        })
        .collect()
}

/// Grow or shrink a particle list to `n`.
fn resize<T>(v: &mut Vec<T>, n: usize, mut make: impl FnMut() -> T) {
    v.truncate(n);
    while v.len() < n {
        v.push(make());
    }
}

/// Game of Life cell size from the options (default 8 px -> 12 cells per key, 4 under each bezel).
fn life_cell(o: &Opts) -> u32 {
    o.get("cell").round().clamp(4.0, 16.0) as u32
}

/// Animated backgrounds the clock can sit on (index = the clock's "bg" option).
const CLOCK_BGS: [&str; 10] = ["", "ss-plasma", "ss-aurora", "ss-starfield", "ss-matrix", "ss-fireflies", "ss-life", "ss-mystify", "ss-fire", "ss-snow"];

fn clock_bg(idx: usize, geo: Geo) -> Option<Box<Saver>> {
    let id = *CLOCK_BGS.get(idx)?;
    if id.is_empty() {
        return None;
    }
    Saver::new(id, geo, &Opts::new(id, None, false)).map(Box::new)
}

const HUE_N: usize = 1024;

/// Fire block size in canvas pixels.
const FIRE_CELL: u32 = 4;

/// Fire color for heat 0..36.
fn fire_col(v: u8, pal: usize) -> [f32; 3] {
    let f = v as f32 / 36.0;
    // dark red -> orange -> pale yellow; only the hottest cells get near white
    let (r, g, b) = ((f * 2.2).min(1.0), (f * 2.2 - 0.8).clamp(0.0, 1.0) * 0.9, (f * 3.0 - 2.4).clamp(0.0, 0.6));
    match pal {
        1 => [b, g * 0.8 + b * 0.2, r],
        2 => [g * 0.6, r, b * 0.8 + g * 0.2],
        3 => [r * 0.8, b, r * 0.7 + g * 0.3],
        _ => [r, g * 0.85, b],
    }
}

/// Current time as 4 digits, and whether a leading zero is hidden.
fn time_digits(h24: bool) -> ([u16; 4], bool) {
    let (hh, mm, _) = local_time();
    let h = if h24 { hh } else { (hh + 11) % 12 + 1 };
    ([h / 10, h % 10, mm / 10, mm % 10], !h24)
}

/// Minute stamp, to know when a time mask needs redoing.
fn minute_key() -> u32 {
    let (hh, mm, _) = local_time();
    hh as u32 * 60 + mm as u32
}

enum Scene {
    Clock { field: ClockField, music: bool, bg: Option<Box<Saver>>, bg_idx: usize },
    /// CPU plasma (clock background): per-frame row/column/diagonal/distance sine tables.
    Plasma { dist: Vec<u16>, tab: Vec<f32>, lut: Vec<[f32; 3]> },
    Stars { stars: Vec<[f32; 3]> },
    Aurora { cols: Vec<[f32; 9]>, stars: Vec<[f32; 3]> },
    /// Fireflies; `targets`: points of the current time they gather into (time_key = h * 60 + m).
    Flies { flies: Vec<[f32; 5]>, targets: Vec<(f32, f32)>, time_key: u32 }, // x, y, heading, pulse phase, pulse speed
    /// drop: head row, speed, trail. `time`: per glyph cell, inside the clock digits.
    Matrix { drops: Vec<[f32; 3]>, glyphs: Vec<[u8; 7]>, cells: Vec<u8>, time: Vec<bool>, time_key: u32 },
    /// Pixel fire: heat 0..36 per FIRE_CELL block.
    Fire { heat: Vec<u8>, step: f32 },
    /// flake: x, y, fall speed, size, sway phase. `pile`: snow height per 8 px column.
    Snow { flakes: Vec<[f32; 5]>, pile: Vec<f32>, melt: bool },
    Life { cell: u32, alive: Vec<bool>, next: Vec<bool>, age: Vec<u16>, glow: Vec<f32>, step: f32, low_pop: f32 },
    Mystify { polys: Vec<Vec<[f32; 4]>>, hue: f32 }, // per vertex: x, y, vx, vy
}

pub struct Saver {
    pub canvas: Canvas,
    id: String,
    opts: Opts,
    scene: Scene,
    rng: Rng,
    t: f32,
    force: bool,
    /// Focus timer done: flash the whole deck.
    flash: bool,
}

impl Saver {
    pub fn new(id: &str, geo: Geo, opts: &Opts) -> Option<Self> {
        let mut rng = Rng(0x2545f491);
        let (w, h) = (geo.w as f32, geo.h as f32);
        let scene = match id {
            "ss-clock" | "cv-clock" | "ss-timer" => {
                let bg_idx = opts.idx("bg");
                let mut field = ClockField::new(geo);
                if id == "ss-timer" {
                    field.timer = Some((0, 0));
                    field.drain = Some(1.0);
                }
                Scene::Clock { field, music: id == "cv-clock", bg: clock_bg(bg_idx, geo), bg_idx }
            }
            "ss-plasma" => {
                let (cx, cy) = (w * 0.5, h * 0.5);
                let dist = (0..geo.w * geo.h)
                    .map(|i| {
                        let (x, y) = ((i % geo.w) as f32 + 0.5 - cx, (i / geo.w) as f32 + 0.5 - cy);
                        ((x * x + y * y).sqrt() * 2.0).round() as u16
                    })
                    .collect();
                let lut = (0..HUE_N).map(|i| hsv(i as f32 / HUE_N as f32, 0.8, 1.0)).collect();
                Scene::Plasma { dist, tab: Vec::new(), lut }
            }
            "ss-starfield" => Scene::Stars { stars: Vec::new() },
            "ss-aurora" => {
                // stars only on key pixels in the upper half
                let stars = (0..70)
                    .map(|_| {
                        let (kr, kc) = ((rng.next() * 2.0) as u32, (rng.next() * geo.cols as f32) as u32);
                        let (x0, y0) = geo.origin(kr, kc);
                        [x0 as f32 + rng.next() * geo.key as f32, y0 as f32 + rng.next() * geo.key as f32, rng.next()]
                    })
                    .collect();
                Scene::Aurora { cols: Vec::new(), stars }
            }
            "ss-fireflies" => Scene::Flies { flies: Vec::new(), targets: Vec::new(), time_key: u32::MAX },
            "ss-fire" => Scene::Fire { heat: vec![0; ((geo.w / FIRE_CELL) * (geo.h / FIRE_CELL)) as usize], step: 0.0 },
            "ss-snow" => Scene::Snow { flakes: Vec::new(), pile: vec![0.0; (geo.w / 8 + 1) as usize], melt: false },
            "ss-matrix" => {
                // random 5x7 pseudo-glyphs: a vertical stroke plus random bits, some mirrored
                let glyphs = (0..48)
                    .map(|_| {
                        let mirror = rng.next() < 0.4;
                        let stroke = (rng.next() * 5.0) as u8;
                        std::array::from_fn(|_| {
                            let mut row = 0u8;
                            for b in 0..5 {
                                if rng.next() < 0.42 {
                                    row |= 1 << b;
                                }
                            }
                            if mirror {
                                row = (row & 0b00111) | ((row & 1) << 4) | ((row & 2) << 2);
                            }
                            row | (1 << stroke)
                        })
                    })
                    .collect();
                let (ncols, nrows) = ((geo.w / MATRIX_CELL) as usize, (geo.h / MATRIX_CELL + 1) as usize);
                let density = opts.idx("density");
                let drops = (0..ncols).map(|_| new_drop(&mut rng, true, nrows, density)).collect();
                let cells = (0..ncols * nrows).map(|_| (rng.next() * 48.0) as u8).collect();
                Scene::Matrix { drops, glyphs, cells, time: Vec::new(), time_key: u32::MAX }
            }
            "ss-life" => {
                let cell = life_cell(opts);
                let n = ((geo.w / cell) * (geo.h / cell)) as usize;
                let alive: Vec<bool> = (0..n).map(|_| rng.next() < 0.28).collect();
                Scene::Life { cell, next: alive.clone(), alive, age: vec![0; n], glow: vec![0.0; n], step: 0.0, low_pop: 0.0 }
            }
            "ss-mystify" => Scene::Mystify { polys: Vec::new(), hue: 0.0 },
            _ => return None,
        };
        let _ = (w, h);
        Some(Self { canvas: Canvas::new(geo), id: id.to_string(), opts: opts.clone(), scene, rng, t: 0.0, force: true, flash: false })
    }

    /// Focus timer: seconds left of `total`. At 0 the deck flashes.
    pub fn set_timer(&mut self, left: f32, total: f32) {
        if let Scene::Clock { field, .. } = &mut self.scene {
            let l = left.max(0.0).ceil() as u32;
            field.timer = Some(((l / 60).min(99) as u16, (l % 60) as u16));
            field.drain = Some((left / total.max(1.0)).clamp(0.0, 1.0));
            self.flash = left <= 0.0;
        }
    }

    /// Only a clock with a plain background and nothing moving on it can be drawn slowly.
    pub fn calm(&self) -> bool {
        match &self.scene {
            Scene::Clock { field, bg, .. } => bg.is_none() && field.trans >= 1.0 && field.drain.is_none() && self.opts.idx("seconds") != 1,
            _ => false,
        }
    }

    /// New option values. Applied live; only a different Life grid restarts the scene.
    pub fn set_opts(&mut self, opts: &Opts) {
        if let Scene::Life { cell, .. } = &self.scene {
            if *cell != life_cell(opts) {
                if let Some(s) = Saver::new(&self.id, self.canvas.geo, opts) {
                    *self = s;
                }
                return;
            }
        }
        if let Scene::Matrix { drops, .. } = &mut self.scene {
            if opts.idx("density") != self.opts.idx("density") {
                let nrows = (self.canvas.geo.h / MATRIX_CELL + 1) as usize;
                drops.iter_mut().for_each(|d| *d = new_drop(&mut self.rng, true, nrows, opts.idx("density")));
            }
        }
        self.opts = opts.clone();
        self.force = true;
    }

    /// Advance and draw. `levels` = audio bands (silence for screensavers).
    /// Returns false when nothing changed (the clock between seconds).
    pub fn render(&mut self, dt: f32, levels: &[f32]) -> bool {
        let dt = dt * self.opts.speed();
        self.t += dt;
        let t = self.t;
        let force = std::mem::take(&mut self.force);
        let o = &self.opts;
        let c = &mut self.canvas;
        let g = c.geo;
        let (w, h) = (g.w as f32, g.h as f32);
        match &mut self.scene {
            Scene::Clock { field, music, bg, bg_idx } => {
                if o.idx("bg") != *bg_idx {
                    *bg_idx = o.idx("bg");
                    *bg = clock_bg(*bg_idx, g);
                }
                if force {
                    field.last = None;
                }
                let changed = field.update(g, o.idx("style"), o.h24, o.idx("font"), o.get("thick"), o.idx("date"), o.idx("anim") == 1);
                // neon tubes: stuttering power-on, then rare flickers
                let neon = o.idx("font") == 4;
                let flick: [f32; 5] = std::array::from_fn(|r| if neon { neon_level(r, t) } else { 1.0 });
                let flick_changed = flick != field.flick;
                field.flick = flick;
                let moving = field.trans < 1.0;
                if moving {
                    field.trans = (field.trans + dt / 0.6).min(1.0);
                }
                let orbit = (o.idx("seconds") == 1).then(|| local_secs() / 60.0);
                // bass wave: a hit sends a bright band left to right
                let mut wave_x = -1e4;
                if *music {
                    let bass = levels[..6.min(levels.len())].iter().sum::<f32>() / 6.0;
                    let (age, avg) = &mut field.wave;
                    *age += dt;
                    if bass > *avg * 1.3 + 0.08 && *age > 0.25 {
                        *age = 0.0;
                    }
                    *avg = *avg * 0.95 + bass * 0.05;
                    wave_x = *age * 1800.0 - 100.0;
                }
                // the music clock in silence, once the bass wave has left the deck and the frame showing that
                // is drawn: only a shifting color still moves it
                let silent = !*music || (levels.iter().all(|&l| l == 0.0) && field.wave.0 > 1.0 && crate::catalog::color(o.idx("color")).is_some());
                let was_silent = std::mem::replace(&mut field.silent, silent && !force);
                let still = !*music || (silent && was_silent);
                if !changed && still && bg.is_none() && !moving && !flick_changed && orbit.is_none() && field.drain.is_none() {
                    return false;
                }
                if let Some(b) = bg.as_mut() {
                    b.render(dt, levels);
                }
                let bg_px = bg.as_ref().map(|b| (&b.canvas.px[..], o.idx("blend"), o.get("bg_level")));
                field.paint(c, o.idx("color"), t, music.then(|| (o.idx("react"), levels, wave_x)), bg_px, orbit);
                if self.flash {
                    // time is up: the whole deck pulses
                    let k = 0.55 * (0.5 + 0.5 * (t * TAU * 1.5).cos());
                    for p in &mut c.px {
                        p[0] += k;
                        p[1] += k * 0.8;
                        p[2] += k * 0.5;
                    }
                }
            }
            Scene::Plasma { dist, tab, lut } => {
                let tp = t * 0.6;
                let (nw, nh) = (g.w as usize, g.h as usize);
                let max_d = (w * w + h * h).sqrt() as usize + 2;
                tab.clear();
                tab.extend((0..nw).map(|x| ((x as f32 + 0.5) * 0.012 + tp).sin()));
                tab.extend((0..nh).map(|y| ((y as f32 + 0.5) * 0.017 + tp * 1.3).sin()));
                tab.extend((0..nw + nh).map(|s| ((s as f32 + 1.0) * 0.008 + tp * 0.7).sin()));
                tab.extend((0..=max_d).map(|d| (d as f32 * 0.5 * 0.02 - tp * 1.6).sin()));
                let (rows, diag, dsin) = (nw, nw + nh, nw + nh + nw + nh);
                let hue0 = t * 0.02;
                let (tab, dist, lut) = (&*tab, &*dist, &*lut);
                c.shade(|x, y| {
                    let (xi, yi) = (x as usize, y as usize);
                    let p = tab[xi] + tab[rows + yi] + tab[diag + xi + yi] + tab[dsin + dist[yi * nw + xi] as usize];
                    let hue = (p * 0.12 + hue0).rem_euclid(1.0);
                    let col = lut[((hue * HUE_N as f32) as usize).min(HUE_N - 1)];
                    let v = 0.55 + 0.08 * p;
                    [col[0] * v, col[1] * v, col[2] * v]
                });
            }
            Scene::Stars { stars } => {
                let rng = &mut self.rng;
                resize(stars, [120, 240, 420][o.idx("count").min(2)], || new_star(rng, None));
                let color = o.idx("color");
                c.fill(BG);
                let (cx, cy) = (w * 0.5, h * 0.5);
                let scale = w * 0.5;
                // warp jump: a 1.6 s burst of speed every `period` seconds
                let period = [0.0f32, 40.0, 12.0][o.idx("warp").min(2)];
                let warp = if period > 0.0 {
                    let u = (t % period - (period - 1.6)) / 1.6;
                    if u > 0.0 { (u * std::f32::consts::PI).sin() } else { 0.0 }
                } else {
                    0.0
                };
                let speed = 0.28 * (1.0 + 14.0 * warp);
                for (i, s) in stars.iter_mut().enumerate() {
                    let z0 = s[2];
                    s[2] -= dt * speed;
                    if s[2] <= 0.02 {
                        *s = new_star(&mut self.rng, Some(1.0));
                        continue;
                    }
                    let p0 = (cx + s[0] / z0 * scale * 0.5, cy + s[1] / z0 * scale * 0.5);
                    let p1 = (cx + s[0] / s[2] * scale * 0.5, cy + s[1] / s[2] * scale * 0.5);
                    if p1.0 < -20.0 || p1.0 > w + 20.0 || p1.1 < -20.0 || p1.1 > h + 20.0 {
                        *s = new_star(&mut self.rng, Some(1.0));
                        continue;
                    }
                    let b = (1.0 - s[2]).powi(2) * 1.4 * (1.0 + warp);
                    let tint = match color {
                        1 => [1.0, 0.78, 0.5 + 0.2 * s[0].abs()],
                        2 => hsv(i as f32 * 0.0618, 0.55, 1.0),
                        _ => [0.75 + 0.25 * s[0].abs(), 0.85, 1.0],
                    };
                    c.line(p0, p1, 0.8 + (1.0 - s[2]) * 2.2, [tint[0] * b, tint[1] * b, tint[2] * b]);
                }
            }
            Scene::Aurora { cols, stars } => {
                // per column: curtain base, 1/ray height, intensity, low color, high color
                let (hue_base, swing, up, sat) = [(0.36, 0.22, 0.18, 0.75), (0.62, 0.08, 0.22, 0.7), (0.02, 0.05, 0.1, 0.85), (0.5, 0.05, 0.08, 0.35)][o.idx("palette").min(3)];
                cols.clear();
                for xi in 0..g.w {
                    let x = xi as f32 + 0.5;
                    let base = h * (0.62 + 0.12 * (x * 0.006 + t * 0.25).sin() + 0.06 * (x * 0.017 - t * 0.4).sin());
                    let inten = (0.55 + 0.45 * (x * 0.011 + t * 0.6).sin() * (x * 0.004 - t * 0.17).sin()).max(0.0) * 0.95;
                    let rays = 0.6 + 0.4 * (x * 0.09 + (x * 0.013 + t * 0.5).sin() * 3.0).sin();
                    let hue = hue_base + swing * (x * 0.003 + t * 0.07).sin();
                    let (lo, hi) = (hsv(hue, sat, 1.0), hsv(hue + up, sat, 1.0));
                    cols.push([base, 1.0 / (130.0 * rays), inten, lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]]);
                }
                let cols = &*cols;
                c.shade(|x, y| {
                    let a = &cols[x as usize];
                    let dy = y - a[0];
                    let k = if dy < 0.0 { (dy * a[1]).exp() } else { (-dy * 0.1).exp() };
                    let v = k * a[2];
                    let up = (-dy * 0.005).clamp(0.0, 1.0); // higher up drifts toward violet
                    let sky = 0.02 * (1.0 - y / h);
                    [
                        BG[0] + (a[3] + (a[6] - a[3]) * up) * v,
                        BG[1] + (a[4] + (a[7] - a[4]) * up) * v,
                        BG[2] + (a[5] + (a[8] - a[5]) * up) * v + sky,
                    ]
                });
                for st in stars.iter() {
                    let tw = (0.5 + 0.5 * (t * 2.0 + st[2] * 50.0).sin()) * 0.6;
                    c.add_px(st[0] as u32, st[1] as u32, tw);
                }
            }
            Scene::Flies { flies, targets, time_key } => {
                let n = [16, 34, 70][o.idx("count").min(2)];
                // once a minute: gather into the time (0-1.5 s), hold, scatter (5.5-7 s)
                let s = if o.idx("time") == 1 { local_secs() } else { 30.0 };
                let e = if s < 1.5 {
                    s / 1.5
                } else if s < 5.5 {
                    1.0
                } else if s < 7.0 {
                    1.0 - (s - 5.5) / 1.5
                } else {
                    0.0
                };
                let e = e * e * (3.0 - 2.0 * e);
                if e > 0.0 && *time_key != minute_key() {
                    *time_key = minute_key();
                    let ks = keyspace_layout(g, 1.3);
                    let (digits, hide) = time_digits(o.h24);
                    targets.clear();
                    for kr in 0..g.rows {
                        for kc in 0..g.cols {
                            let (x0, y0) = g.origin(kr, kc);
                            for y in (y0 + 6..y0 + g.key).step_by(12) {
                                for x in (x0 + 6..x0 + g.key).step_by(12) {
                                    if ks.dist(g.key_space(x), g.key_space(y), digits, hide, 1, false).0 < 0.0 {
                                        targets.push((x as f32, y as f32));
                                    }
                                }
                            }
                        }
                    }
                }
                let forming = e > 0.0 && !targets.is_empty();
                let rng = &mut self.rng;
                // extra "guest" flies exist only while the time is shown
                resize(flies, if forming { n.max(targets.len()) } else { n }, || new_fly(rng, w, h));
                let color = o.idx("color");
                c.fill([0.006, 0.014, 0.012]);
                for (i, f) in flies.iter_mut().enumerate() {
                    f[2] += (self.rng.next() - 0.5) * 3.0 * dt;
                    let sp = 28.0;
                    f[0] += f[2].cos() * sp * dt;
                    f[1] += f[2].sin() * sp * dt;
                    // steer back inside
                    if f[0] < 10.0 || f[0] > w - 10.0 || f[1] < 10.0 || f[1] > h - 10.0 {
                        let want = (h * 0.5 - f[1]).atan2(w * 0.5 - f[0]);
                        f[2] += (want - f[2]).sin() * 2.0 * dt;
                    }
                    f[3] += dt * f[4];
                    let (mut px, mut py, mut vis) = (f[0], f[1], 1.0);
                    if forming {
                        let (tx, ty) = targets[i % targets.len()];
                        px += (tx - px) * e;
                        py += (ty - py) * e;
                        if i >= n {
                            vis = e;
                        }
                    }
                    let pulse = (0.5 + 0.5 * f[3].sin()).powi(3).max(if forming { e * 0.8 } else { 0.0 }) * vis;
                    let base = match color {
                        1 => [0.3, 0.6, 1.0],
                        2 => [1.0, 0.35, 0.75],
                        3 => hsv(i as f32 * 0.13 + t * 0.03, 0.7, 1.0),
                        _ => [0.75, 0.95, 0.25],
                    };
                    let col = [base[0] * pulse, base[1] * pulse, base[2] * pulse];
                    c.glow(px, py, 9.0 + 6.0 * pulse, [col[0] * 0.35, col[1] * 0.35, col[2] * 0.35]);
                    c.glow(px, py, 2.2, [col[0], col[1], col[2]]);
                }
            }
            Scene::Matrix { drops, glyphs, cells, time, time_key } => {
                c.fill([0.0, 0.008, 0.002]);
                let nrows = (g.h / MATRIX_CELL + 1) as usize;
                // "show time": glyph cells inside the digits stay lit, so the time stands out of the rain
                let show_time = o.idx("time") == 1;
                if show_time && *time_key != minute_key() {
                    *time_key = minute_key();
                    let ks = keyspace_layout(g, 1.5);
                    let (digits, hide) = time_digits(o.h24);
                    time.clear();
                    for ci in 0..drops.len() as u32 {
                        for r in 0..nrows as u32 {
                            let (x, y) = ((ci * MATRIX_CELL + 8).min(g.w - 1), (r * MATRIX_CELL + 8).min(g.h - 1));
                            time.push(ks.dist(g.key_space(x), g.key_space(y), digits, hide, 1, false).0 < 0.0);
                        }
                    }
                }
                // a few glyphs flicker to new symbols every frame
                for _ in 0..(cells.len() as f32 * 0.6 * dt) as usize + 1 {
                    let i = (self.rng.next() * cells.len() as f32) as usize % cells.len();
                    cells[i] = (self.rng.next() * glyphs.len() as f32) as u8 % glyphs.len() as u8;
                }
                let (color, density) = (o.idx("color"), o.idx("density"));
                for (ci, d) in drops.iter_mut().enumerate() {
                    d[0] += d[1] * dt;
                    if d[0] - d[2] > nrows as f32 {
                        *d = new_drop(&mut self.rng, false, nrows, density);
                    }
                    let base = match color {
                        1 => [0.08, 0.95, 0.3],
                        0 => hsv(ci as f32 * 0.031 + t * 0.02, 0.8, 1.0),
                        i => crate::catalog::color(i).unwrap_or([0.08, 0.95, 0.3]),
                    };
                    let head_col = [0.7 + 0.3 * base[0], 0.7 + 0.3 * base[1], 0.7 + 0.3 * base[2]];
                    let head = d[0];
                    for r in 0..nrows {
                        let behind = head - r as f32;
                        let in_trail = (0.0..=d[2]).contains(&behind);
                        let in_time = show_time && time.get(ci * nrows + r).copied().unwrap_or(false);
                        if !in_trail && !in_time {
                            continue;
                        }
                        let b = if in_trail { (1.0 - behind / d[2]).powf(1.5) } else { 0.0 };
                        // with the time shown, the rain dims so the digits read clearly
                        let b = if show_time && !in_time { b * 0.55 } else { b };
                        let mut col = if in_trail && behind < 1.0 { head_col } else { [base[0] * b, base[1] * b, base[2] * b] };
                        if in_time {
                            let k = (0.9 + b * 0.3).min(1.15);
                            col = [head_col[0] * k, head_col[1] * k, head_col[2] * k];
                        }
                        let glyph = &glyphs[cells[ci * nrows + r] as usize];
                        let (x0, y0) = (ci as u32 * MATRIX_CELL + 3, r as u32 * MATRIX_CELL + 1);
                        for (gy, bits) in glyph.iter().enumerate() {
                            for gx in 0..5u32 {
                                if bits >> gx & 1 == 1 {
                                    for (ox, oy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                                        c.set_px(x0 + gx * 2 + ox, y0 + gy as u32 * 2 + oy, col);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Scene::Fire { heat, step } => {
                let (fw, fh) = ((g.w / FIRE_CELL) as usize, (g.h / FIRE_CELL) as usize);
                let p = [0.62f32, 0.44, 0.3][o.idx("height").min(2)];
                *step = (*step + dt).min(0.2);
                while *step >= 1.0 / 40.0 {
                    *step -= 1.0 / 40.0;
                    for x in 0..fw {
                        heat[(fh - 1) * fw + x] = 28 + (self.rng.next() * 9.0) as u8;
                    }
                    // classic spread: each cell cools a little and rises, drifting sideways
                    for x in 0..fw {
                        for y in 1..fh {
                            let r = (self.rng.next() * 3.0) as usize;
                            let cool = (self.rng.next() < p) as u8;
                            heat[(y - 1) * fw + (x + fw + 1 - r.min(2)) % fw] = heat[y * fw + x].saturating_sub(cool);
                        }
                    }
                }
                let pal = o.idx("color");
                c.fill(BG);
                for y in 0..fh {
                    for x in 0..fw {
                        let v = heat[y * fw + x];
                        if v == 0 {
                            continue;
                        }
                        let col = fire_col(v, pal);
                        for py in 0..FIRE_CELL {
                            for px in 0..FIRE_CELL {
                                c.set_px(x as u32 * FIRE_CELL + px, y as u32 * FIRE_CELL + py, col);
                            }
                        }
                    }
                }
            }
            Scene::Snow { flakes, pile, melt } => {
                let rng = &mut self.rng;
                resize(flakes, [70, 150, 280][o.idx("count").min(2)], || {
                    [rng.next() * w, rng.next() * h, 22.0 + rng.next() * 40.0, 1.2 + rng.next() * 2.4, rng.next() * TAU]
                });
                let piling = o.idx("pile") == 1;
                let nb = pile.len();
                let mean = pile.iter().sum::<f32>() / nb as f32;
                // the pile melts away once it gets deep, then starts over
                if mean > h * 0.2 {
                    *melt = true;
                }
                if *melt || !piling {
                    pile.iter_mut().for_each(|p| *p = (*p - dt * 30.0).max(0.0));
                    if mean < 1.0 {
                        *melt = false;
                    }
                }
                // let steep spots slump into their neighbors
                for i in 1..nb - 1 {
                    let avg = (pile[i - 1] + pile[i + 1]) * 0.5;
                    if pile[i] > avg + 4.0 {
                        let d = (pile[i] - avg) * 0.25;
                        pile[i] -= d;
                        pile[i - 1] += d * 0.5;
                        pile[i + 1] += d * 0.5;
                    }
                }
                c.fill([0.008, 0.01, 0.024]);
                for f in flakes.iter_mut() {
                    f[1] += f[2] * dt;
                    f[0] = (f[0] + ((t * 0.6 + f[4]).sin() * 16.0 + 5.0) * dt).rem_euclid(w);
                    let b = ((f[0] / 8.0) as usize).min(nb - 1);
                    if f[1] > h - pile[b] {
                        if piling && !*melt {
                            pile[b] = (pile[b] + f[3] * 0.7).min(h * 0.45);
                        }
                        f[0] = self.rng.next() * w;
                        f[1] = -4.0;
                        continue;
                    }
                    let k = 0.55 + 0.2 * f[3];
                    c.glow(f[0], f[1], f[3], [0.8 * k, 0.86 * k, k]);
                }
                for (b, &ph) in pile.iter().enumerate() {
                    if ph < 0.5 {
                        continue;
                    }
                    let top = (h - ph).max(0.0) as u32;
                    for y in top..g.h {
                        let d = (y - top) as f32;
                        let v = if d < 2.0 { 1.0 } else { 0.72 + 0.12 * (-d * 0.05).exp() };
                        for x in b as u32 * 8..(b as u32 * 8 + 8).min(g.w) {
                            c.set_px(x, y, [0.78 * v, 0.84 * v, 0.95 * v]);
                        }
                    }
                }
            }
            Scene::Life { cell, alive, next, age, glow, step, low_pop } => {
                let cell = *cell;
                let rate = o.get("rate").clamp(1.0, 60.0);
                let palette = o.idx("palette");
                let (gw, gh) = ((g.w / cell) as usize, (g.h / cell) as usize);
                *step = (*step + dt).min(0.5);
                while *step >= 1.0 / rate {
                    *step -= 1.0 / rate;
                    // one generation on a wrapping grid (cells under the bezels live too, so patterns cross keys)
                    let mut pop = 0;
                    for y in 0..gh {
                        for x in 0..gw {
                            let mut nb = 0;
                            for (dx, dy) in [(gw - 1, gh - 1), (0, gh - 1), (1, gh - 1), (gw - 1, 0), (1, 0), (gw - 1, 1), (0, 1), (1, 1)] {
                                nb += alive[((y + dy) % gh) * gw + (x + dx) % gw] as u8;
                            }
                            let i = y * gw + x;
                            let live = nb == 3 || (alive[i] && nb == 2);
                            next[i] = live;
                            age[i] = if live { age[i].saturating_add(1) } else { 0 };
                            pop += live as usize;
                        }
                    }
                    std::mem::swap(alive, next);
                    // keep it going: drop in a glider or an R-pentomino when things get sparse
                    *low_pop = if pop < gw * gh / 18 { *low_pop + 1.0 / rate } else { 0.0 };
                    if *low_pop > 1.5 || self.rng.next() < 0.02 {
                        *low_pop = 0.0;
                        let (sx, sy) = ((self.rng.next() * gw as f32) as usize, (self.rng.next() * gh as f32) as usize);
                        let shape: &[(usize, usize)] = if self.rng.next() < 0.5 {
                            &[(1, 0), (2, 1), (0, 2), (1, 2), (2, 2)] // glider
                        } else {
                            &[(1, 0), (2, 0), (0, 1), (1, 1), (1, 2)] // R-pentomino: chaos for ~1100 generations
                        };
                        for &(dx, dy) in shape {
                            alive[((sy + dy) % gh) * gw + (sx + dx) % gw] = true;
                        }
                    }
                }
                c.fill([0.008, 0.008, 0.016]);
                let fade = (-dt * 5.0).exp();
                for y in 0..gh {
                    for x in 0..gw {
                        let i = y * gw + x;
                        glow[i] = if alive[i] { 1.0 } else { glow[i] * fade };
                        if glow[i] < 0.03 {
                            continue;
                        }
                        // newborn cells are bright cyan, older ones drift toward violet; dead ones leave a fading ember
                        let af = age[i].min(40) as f32 / 40.0;
                        let col = match (palette, alive[i]) {
                            (1, true) => hsv(0.36 - af * 0.08, 0.75, 1.0),
                            (1, false) => hsv(0.3, 0.8, glow[i] * 0.4),
                            (2, true) => hsv(0.14 - af * 0.13, 0.85, 1.0),
                            (2, false) => hsv(0.0, 0.9, glow[i] * 0.45),
                            (3, true) => [1.0 - af * 0.5; 3],
                            (3, false) => [glow[i] * 0.3; 3],
                            (_, a) => {
                                let hue = 0.5 + af * 0.32 + t * 0.01;
                                if a { hsv(hue, 0.65, 1.0) } else { hsv(hue + 0.4, 0.8, glow[i] * 0.45) }
                            }
                        };
                        let (x0, y0) = (x as u32 * cell, y as u32 * cell);
                        let inset = if cell >= 6 { 1 } else { 0 };
                        for py in inset..cell - inset {
                            for px in inset..cell - inset {
                                c.set_px(x0 + px, y0 + py, col);
                            }
                        }
                    }
                }
            }
            Scene::Mystify { polys, hue } => {
                let rng = &mut self.rng;
                resize(polys, o.get("shapes").round().clamp(1.0, 4.0) as usize, || new_poly(rng, w, h));
                c.fade([0.72, 0.86, 0.93][o.idx("trail").min(2)]);
                *hue = (*hue + dt * 0.05).fract();
                for (pi, poly) in polys.iter_mut().enumerate() {
                    for v in poly.iter_mut() {
                        v[0] += v[2] * dt;
                        v[1] += v[3] * dt;
                        if v[0] < 0.0 || v[0] > w {
                            v[2] = -v[2];
                            v[0] = v[0].clamp(0.0, w);
                        }
                        if v[1] < 0.0 || v[1] > h {
                            v[3] = -v[3];
                            v[1] = v[1].clamp(0.0, h);
                        }
                    }
                    let col = hsv(*hue + pi as f32 * 0.5, 0.85, 0.9);
                    for i in 0..poly.len() {
                        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                        c.line((a[0], a[1]), (b[0], b[1]), 1.6, col);
                    }
                }
            }
        }
        true
    }
}

// ---------------------------------------------------------------- clock

// 7-segment layout: a top, b top-right, c bottom-right, d bottom, e bottom-left, f top-left, g middle
const DIGITS: [u8; 10] = [0b0111111, 0b0000110, 0b1011011, 0b1001111, 0b1100110, 0b1101101, 0b1111101, 0b0000111, 0b1111111, 0b1101111];

/// 3x5 LED font, one row per byte (bit 2 = left column).
const FONT3X5: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
];

/// Edge distance to a thick line from a to b (negative inside). `square` = box ends instead of round caps.
fn seg_edge(px: f32, py: f32, a: (f32, f32), b: (f32, f32), half: f32, square: bool) -> f32 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let len = (vx * vx + vy * vy).sqrt().max(1e-4);
    let (ux, uy) = (vx / len, vy / len);
    let (qx, qy) = (px - a.0, py - a.1);
    let along = qx * ux + qy * uy;
    let perp = (qx * uy - qy * ux).abs();
    let over = (-along).max(along - len).max(0.0);
    if square { over.max(perp) - half } else { (over * over + perp * perp).sqrt() - half }
}

/// Canvas pixels a digit travels during the minute roll.
const ROLL: f32 = 110.0;

/// Brightness of the seconds comet at key-space point (sx, sy). `head`: position along the
/// deck edge, 0..1 clockwise from the top middle.
fn orbit_light(sx: f32, sy: f32, kw: f32, kh: f32, head: f32) -> f32 {
    const M: f32 = 8.0;
    const TRAIL: f32 = 280.0;
    let (dt, dr, db, dl) = ((sy - M).abs(), (kw - M - sx).abs(), (kh - M - sy).abs(), (sx - M).abs());
    let d = dt.min(dr).min(db).min(dl);
    if d > 26.0 {
        return 0.0;
    }
    let (w, h) = (kw - 2.0 * M, kh - 2.0 * M);
    let p = 2.0 * (w + h);
    let u = if d == dt {
        sx - kw * 0.5
    } else if d == dr {
        w * 0.5 + (sy - M)
    } else if d == db {
        w * 0.5 + h + (kw - M - sx)
    } else {
        w * 0.5 + h + w + (kh - M - sy)
    };
    let behind = (head * p - u).rem_euclid(p);
    if behind > TRAIL {
        return 0.0;
    }
    let a = 1.0 - behind / TRAIL;
    let width = 3.0 + 6.0 * a;
    a * a * 1.8 * (-(d / width).powi(2)).exp()
}

/// Focus timer edge light at key-space point (sx, sy): the part of the deck edge clockwise from
/// the top middle up to `left` (0..1) is lit, the rest is a faint track.
fn drain_light(sx: f32, sy: f32, kw: f32, kh: f32, left: f32) -> f32 {
    const M: f32 = 8.0;
    let (dt, dr, db, dl) = ((sy - M).abs(), (kw - M - sx).abs(), (kh - M - sy).abs(), (sx - M).abs());
    let d = dt.min(dr).min(db).min(dl);
    if d > 20.0 {
        return 0.0;
    }
    let (w, h) = (kw - 2.0 * M, kh - 2.0 * M);
    let p = 2.0 * (w + h);
    let u = if d == dt {
        (sx - kw * 0.5).rem_euclid(p)
    } else if d == dr {
        w * 0.5 + (sy - M)
    } else if d == db {
        w * 0.5 + h + (kw - M - sx)
    } else {
        w * 0.5 + h + w + (kh - M - sy)
    };
    let k = if u <= left * p { 1.1 } else { 0.08 };
    k * (-(d / 6.0).powi(2)).exp()
}

/// Neon tube brightness for clock region `r` at time `t`: stuttering power-on, then rare short flickers.
fn neon_level(r: usize, t: f32) -> f32 {
    let hash = |a: f32, b: f32| {
        let v = (a * 12.9898 + b * 78.233).sin() * 43758.547;
        v - v.floor()
    };
    let on = 0.25 + hash(r as f32, 0.5) * 1.4;
    if t < on {
        return if hash(r as f32 * 7.0, (t * 20.0).floor()) > 0.6 { 0.8 } else { 0.0 };
    }
    if hash(r as f32 * 3.0 + 1.0, (t * 12.0).floor()) > 0.997 { 0.15 } else { 1.0 }
}

/// Edge distance (negative inside) -> (bright core + glow, core only).
fn shape_light(e: f32, glow_len: f32) -> (f32, f32) {
    let core = (1.0 - e / 1.6).clamp(0.0, 1.0);
    (core + 0.35 * (-e.max(0.0) / glow_len).exp(), core)
}

/// Seven-segment digits in key space (gaps removed): 2 key columns per digit, vertical bars down the key centers.
fn keyspace_layout(geo: Geo, thick: f32) -> SegLayout {
    let k = geo.key as f32;
    let (kw, kh) = (k * geo.cols as f32, k * geo.rows as f32);
    SegLayout {
        // inner digits nudged outward so the colon (on the middle bezel) has room
        centers: [k, k * 2.85, k * 5.15, k * 7.0],
        half: k * 0.5,
        top: k * 0.5,
        mid: kh * 0.5,
        bot: kh - k * 0.5,
        th: (k * 0.24 * thick).min(k * 0.6),
        colon_x: kw * 0.5,
        colon_y: [k * 1.5, kh - k * 1.5],
        colon_r: k * 0.17 * thick.sqrt(),
    }
}

/// Where the seven-segment digits sit, in whatever space the caller uses.
struct SegLayout {
    centers: [f32; 4],
    half: f32,
    top: f32,
    mid: f32,
    bot: f32,
    th: f32,
    colon_x: f32,
    colon_y: [f32; 2],
    colon_r: f32,
}

impl SegLayout {
    /// (edge distance of lit shapes, edge distance of all segments)
    fn dist(&self, x: f32, y: f32, digits: [u16; 4], hide_lead: bool, colon: u8, square: bool) -> (f32, f32) {
        let (mut lit, mut all) = (f32::MAX, f32::MAX);
        for (i, &cx) in self.centers.iter().enumerate() {
            if (x - cx).abs() > self.half + self.th * 3.0 {
                continue;
            }
            let (l, r) = (cx - self.half, cx + self.half);
            let (top, mid, bot) = (self.top, self.mid, self.bot);
            let segs = [((l, top), (r, top)), ((r, top), (r, mid)), ((r, mid), (r, bot)), ((l, bot), (r, bot)), ((l, mid), (l, bot)), ((l, top), (l, mid)), ((l, mid), (r, mid))];
            let mask = if i == 0 && hide_lead && digits[0] == 0 { 0 } else { DIGITS[digits[i] as usize] };
            for (s, seg) in segs.iter().enumerate() {
                let d = seg_edge(x, y, seg.0, seg.1, self.th * 0.5, square);
                all = all.min(d);
                if mask >> s & 1 == 1 {
                    lit = lit.min(d);
                }
            }
        }
        for (j, cy) in self.colon_y.into_iter().enumerate() {
            let (dx, dy) = ((x - self.colon_x).abs(), (y - cy).abs());
            let d = if square { dx.max(dy) - self.colon_r * 0.9 } else { (dx * dx + dy * dy).sqrt() - self.colon_r };
            all = all.min(d);
            if colon == 1 || (colon == 2 && j == 1) {
                lit = lit.min(d);
            }
        }
        (lit, all)
    }
}

/// The clock as two light fields over the canvas: `lit` (shown time, with glow) and `ghost`
/// (unlit segments / LED dots / dial). Recomputed only when the shown time changes; colored per frame.
pub struct ClockField {
    lit: Vec<f32>,
    core: Vec<f32>,
    ghost: Vec<f32>,
    last: Option<[u16; 8]>,
    /// Field before the last digit change, for the roll / date fade.
    prev_lit: Vec<f32>,
    prev_core: Vec<f32>,
    /// Per pixel: digit 0..3, or 4 for colon / seconds / dial.
    region: Vec<u8>,
    shown: Option<([u16; 4], bool)>,
    /// Transition progress 0..1 (1 = done), roll or fade, which regions take part.
    trans: f32,
    trans_roll: bool,
    trans_mask: [bool; 5],
    /// Neon brightness per region.
    flick: [f32; 5],
    /// Bass wave: seconds since the last hit, running bass average.
    wave: (f32, f32),
    /// Focus timer: show this (minutes, seconds) instead of the time.
    timer: Option<(u16, u16)>,
    /// Focus timer: share of the deck edge still lit (0..1).
    drain: Option<f32>,
    /// The last frame was drawn with no audio and a fixed color.
    silent: bool,
    /// Pixels that differ between colon on and off, holding the state not shown: (index, lit, core).
    /// Swapped on each blink, so the field is only rebuilt when something else changes.
    blink: Option<Vec<(u32, f32, f32)>>,
}

impl ClockField {
    fn new(geo: Geo) -> Self {
        let n = (geo.w * geo.h) as usize;
        Self {
            lit: vec![0.0; n],
            core: vec![0.0; n],
            ghost: vec![0.0; n],
            last: None,
            prev_lit: vec![0.0; n],
            prev_core: vec![0.0; n],
            region: vec![4; n],
            shown: None,
            trans: 1.0,
            trans_roll: false,
            trans_mask: [false; 5],
            flick: [1.0; 5],
            wave: (9.0, 0.0),
            timer: None,
            drain: None,
            silent: false,
            blink: None,
        }
    }

    /// Returns true when the field changed.
    /// `font`: 0 rounded, 1 square, 2 italic, 3 outline, 4 neon. `thick`: stroke width multiplier.
    /// `date`: 0 off, 1 day.month, 2 month.day (shown 3 s every 30 s). `roll`: animate digit changes.
    #[allow(clippy::too_many_arguments)]
    fn update(&mut self, geo: Geo, style: usize, h24: bool, font: usize, thick: f32, date: usize, roll: bool) -> bool {
        let time = match self.timer {
            Some((m, s)) => (m, s, 0), // focus timer: mm:ss, colon always on
            None => local_time(),
        };
        self.update_at(time, geo, style, h24, font, thick, date, roll)
    }

    #[allow(clippy::too_many_arguments)]
    fn update_at(&mut self, (hh, mm, ss): (u16, u16, u16), geo: Geo, style: usize, h24: bool, font: usize, thick: f32, date: usize, roll: bool) -> bool {
        let h24 = h24 || self.timer.is_some();
        let h = if h24 { hh } else { (hh + 11) % 12 + 1 };
        let show_date = date > 0 && style != 3 && ss % 30 >= 27;
        // colon: 0 off, 1 both dots, 2 lower dot only (date separator)
        let colon: u8 = if show_date { 2 } else { (ss % 2 == 0 || self.timer.is_some()) as u8 };
        let sec_key = match style {
            1 => ss * 16 / 60,
            3 => ss,
            _ => 0,
        };
        let key = [h, mm, colon as u16, sec_key, style as u16, font as u16, (thick * 100.0) as u16, show_date as u16];
        let (square, slant, outline) = (font == 1, if font == 2 { 0.2 } else { 0.0 }, font == 3);
        // outline font: keep only a thin ring along each shape's edge
        let shape = |e: f32| if outline { e.abs() - 2.0 } else { e };
        // neon: thin tubes with a long glow
        let neon = font == 4;
        let thick = if neon { thick * 0.55 } else { thick };
        let glow_k = if neon { 1.7 } else { 1.0 };
        let light = |e: f32, gl: f32| shape_light(e, gl * glow_k);
        if self.last == Some(key) {
            return false;
        }
        // only the colon blinked (the analog dial has none)
        let blinked = style != 3 && self.last.is_some_and(|mut l| {
            l[2] = key[2];
            l == key
        });
        self.last = Some(key);
        if !blinked {
            self.blink = None;
        } else if let Some(px) = &mut self.blink {
            for (i, lit, core) in px {
                std::mem::swap(&mut self.lit[*i as usize], lit);
                std::mem::swap(&mut self.core[*i as usize], core);
            }
            return true;
        }
        // first blink since a rebuild: keep the old field to find which pixels the colon owns
        let other = blinked.then(|| (self.lit.clone(), self.core.clone()));
        let (day, month) = local_date();
        let (da, db) = if date == 2 { (month, day) } else { (day, month) };
        let digits = if show_date { [da / 10, da % 10, db / 10, db % 10] } else { [h / 10, h % 10, mm / 10, mm % 10] };
        let hide = show_date || !h24;
        // digits changed: keep the old field for the roll (or the fade to / from the date)
        if let Some((old, was_date)) = self.shown {
            if style != 3 && (old != digits || was_date != show_date) {
                let fade = was_date != show_date;
                if fade || roll {
                    self.prev_lit.copy_from_slice(&self.lit);
                    self.prev_core.copy_from_slice(&self.core);
                    self.trans = 0.0;
                    self.trans_roll = !fade;
                    self.trans_mask = std::array::from_fn(|r| fade || (r < 4 && old[r] != digits[r]));
                }
            }
        }
        self.shown = Some((digits, show_date));
        let k = geo.key as f32;
        let kh = k * geo.rows as f32;
        let (w, hgt) = (geo.w as f32, geo.h as f32);

        // segments drawn in key space: 2 key columns per digit, vertical bars down the key centers
        let keyspace = keyspace_layout(geo, thick);
        // the original free-floating layout in canvas space
        let big = {
            let (dw, dh, th, sp, cw) = (170.0f32, 380.0f32, (26.0 * thick).min(60.0), 30.0f32, 90.0f32);
            let x0 = (w - (dw * 4.0 + sp * 2.0 + cw)) * 0.5;
            let y0 = (hgt - dh) * 0.5;
            let bx = [x0, x0 + dw + sp, x0 + 2.0 * dw + sp + cw, x0 + 3.0 * dw + 2.0 * sp + cw];
            SegLayout {
                centers: bx.map(|b| b + dw * 0.5),
                half: dw * 0.5 - th,
                top: y0 + th,
                mid: y0 + dh * 0.5,
                bot: y0 + dh - th,
                th,
                colon_x: x0 + 2.0 * dw + sp + cw * 0.5,
                colon_y: [y0 + dh * 0.32, y0 + dh * 0.68],
                colon_r: 19.0 * thick.sqrt(),
            }
        };
        // LED: 16 x 8 dots in key space, 2 x 2 per key; bottom row is a seconds bar
        let pitch = k * 0.5;
        let dot_r = (pitch * 0.32 * thick).min(pitch * 0.48);
        let starts = [0i32, 4, 9, 13];
        let led_on = |ix: i32, iy: i32| -> bool {
            if iy == 7 {
                return ix <= ss as i32 * 16 / 60;
            }
            if (ix == 7 || ix == 8) && (iy == 2 || iy == 4) {
                return colon == 1 || (colon == 2 && iy == 4);
            }
            if !(1..=5).contains(&iy) {
                return false;
            }
            for (i, &s) in starts.iter().enumerate() {
                if (s..s + 3).contains(&ix) {
                    if i == 0 && hide && digits[0] == 0 {
                        return false;
                    }
                    return FONT3X5[digits[i] as usize][(iy - 1) as usize] >> (2 - (ix - s)) & 1 == 1;
                }
            }
            false
        };
        // analog: ticks and hands as line segments (from, to, thickness), angles clockwise from 12
        let (cx, cy, rr) = (w * 0.5, hgt * 0.5, hgt * 0.5 - 12.0);
        let at = |a: f32, r: f32| (cx + a.sin() * r, cy - a.cos() * r);
        let mut parts: Vec<((f32, f32), (f32, f32), f32)> = Vec::new();
        if style == 3 {
            for i in 0..12 {
                let a = i as f32 / 12.0 * TAU;
                let th = if i % 3 == 0 { 9.0 } else { 5.0 } * thick;
                parts.push((at(a, rr * 0.82), at(a, rr * 0.97), th));
            }
            let pi = std::f32::consts::PI;
            let (hf, mf, sf) = ((hh % 12) as f32 + mm as f32 / 60.0, mm as f32 + ss as f32 / 60.0, ss as f32);
            parts.push((at(hf / 12.0 * TAU + pi, rr * 0.12), at(hf / 12.0 * TAU, rr * 0.52), 14.0 * thick));
            parts.push((at(mf / 60.0 * TAU + pi, rr * 0.12), at(mf / 60.0 * TAU, rr * 0.8), 9.0 * thick));
            parts.push((at(sf / 60.0 * TAU + pi, rr * 0.18), at(sf / 60.0 * TAU, rr * 0.9), 3.0 * thick.sqrt()));
        }

        for kr in 0..geo.rows {
            for kc in 0..geo.cols {
                let (x0, y0) = geo.origin(kr, kc);
                for y in y0..y0 + geo.key {
                    for x in x0..x0 + geo.key {
                        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                        let (lit, core, ghost, reg) = match style {
                            1 => {
                                let sy = geo.key_space(y);
                                let sx = geo.key_space(x) + (sy - kh * 0.5) * slant;
                                let (ix, iy) = ((sx / pitch).floor() as i32, (sy / pitch) as i32);
                                let (dx, dy) = ((sx - (ix as f32 + 0.5) * pitch).abs(), (sy - (iy as f32 + 0.5) * pitch).abs());
                                let e = shape(if square { dx.max(dy) - dot_r * 0.9 } else { (dx * dx + dy * dy).sqrt() - dot_r });
                                let (l, core) = light(e, 7.0);
                                let reg = if iy == 7 || ix == 7 || ix == 8 { 4 } else if ix < 4 { 0 } else if ix < 7 { 1 } else if ix < 13 { 2 } else { 3 };
                                if led_on(ix, iy) { (l, core, core, reg) } else { (0.0, 0.0, core, reg) }
                            }
                            2 => {
                                let sxp = px + (py - hgt * 0.5) * slant;
                                let (dl, da) = big.dist(sxp, py, digits, hide, colon, square);
                                let (l, c) = light(shape(dl), 15.0);
                                let reg = if (sxp - big.colon_x).abs() < 45.0 {
                                    4
                                } else {
                                    (0..4).min_by(|&a, &b| (sxp - big.centers[a]).abs().total_cmp(&(sxp - big.centers[b]).abs())).unwrap_or(0) as u8
                                };
                                (l, c, light(shape(da), 15.0).1, reg)
                            }
                            3 => {
                                let mut e = f32::MAX;
                                for &(a, b, th) in &parts {
                                    e = e.min(seg_edge(px, py, a, b, th * 0.5, square));
                                }
                                let r = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                                e = shape(e.min(r - 11.0 * thick.sqrt()));
                                let (l, c) = light(e, 12.0);
                                (l, c, light((r - rr).abs() - 1.5, 12.0).1, 4)
                            }
                            _ => {
                                let sy = geo.key_space(y);
                                let sx = geo.key_space(x) + (sy - kh * 0.5) * slant;
                                let (dl, da) = keyspace.dist(sx, sy, digits, hide, colon, square);
                                let (l, c) = light(shape(dl), 14.0);
                                let reg = if (sx - keyspace.colon_x).abs() < k * 0.35 { 4 } else { ((sx / (2.0 * k)).max(0.0) as u8).min(3) };
                                (l, c, light(shape(da), 14.0).1, reg)
                            }
                        };
                        let i = (y * geo.w + x) as usize;
                        self.lit[i] = lit;
                        self.core[i] = core;
                        self.ghost[i] = ghost;
                        self.region[i] = reg;
                    }
                }
            }
        }
        self.blink = other.map(|(lit, core)| {
            (0..lit.len()).filter(|&i| lit[i] != self.lit[i] || core[i] != self.core[i]).map(|i| (i as u32, lit[i], core[i])).collect()
        });
        true
    }

    /// Color the field into the canvas. `react`: (reaction style, band levels) for the music version.
    /// `bg`: (background pixels, blend mode, background brightness).
    /// `react` also carries the bass wave position (key-space x). `orbit`: seconds comet head 0..1.
    fn paint(&self, c: &mut Canvas, color: usize, t: f32, react: Option<(usize, &[f32], f32)>, bg: Option<(&[[f32; 3]], usize, f32)>, orbit: Option<f32>) {
        let g = c.geo;
        let fixed = crate::catalog::color(color);
        let colors: Vec<[f32; 3]> = (0..g.w).map(|x| fixed.unwrap_or_else(|| hsv((t * 0.01).fract() + x as f32 / g.w as f32 * 0.25, 0.65, 1.0))).collect();
        // per key column level (low bands on the left) and the bass
        let mut col_lvl = [0.0f32; 16];
        let mut bass = 0.0;
        if let Some((_, lv, _)) = react {
            let n = (g.cols as usize).min(16);
            for (ci, l) in col_lvl.iter_mut().take(n).enumerate() {
                let (a, b) = (ci * lv.len() / n, ((ci + 1) * lv.len() / n).max(ci * lv.len() / n + 1));
                *l = lv[a..b].iter().fold(0.0f32, |m, &v| m.max(v));
            }
            bass = lv[..6.min(lv.len())].iter().sum::<f32>() / 6.0;
        }
        let kh = (g.key * g.rows) as f32;
        let kw = (g.key * g.cols) as f32;
        let ghost_k = 0.06;
        let gw = g.w as i32;
        for kr in 0..g.rows {
            for kc in 0..g.cols {
                let (x0, y0) = g.origin(kr, kc);
                let lvl = col_lvl[(kc as usize).min(15)];
                for y in y0..y0 + g.key {
                    let below = 1.0 - g.key_space(y) / kh <= lvl;
                    for x in x0..x0 + g.key {
                        let i = (y * g.w + x) as usize;
                        let col = colors[x as usize];
                        let f = match react {
                            None => 1.0,
                            Some((1, _, _)) => if below { 1.15 } else { 0.14 },
                            Some((3, _, wx)) => 0.3 + 1.2 * (-((g.key_space(x) - wx) / 110.0).powi(2)).exp(),
                            Some(_) => 0.35 + 1.1 * bass,
                        };
                        let bars = if matches!(react, Some((2, _, _))) && below { 0.12 } else { 0.0 };
                        let r = self.region[i] as usize;
                        let (mut l0, mut c0) = (self.lit[i], self.core[i]);
                        if self.trans < 1.0 && self.trans_mask[r] {
                            let e = 1.0 - (1.0 - self.trans).powi(3);
                            if self.trans_roll {
                                // old digit slides up and out, new one rises in from below
                                let at = |buf: &[f32], dy: f32| {
                                    let yy = y + dy as u32;
                                    if yy < g.h { buf[(yy * g.w + x) as usize] } else { 0.0 }
                                };
                                l0 = at(&self.prev_lit, e * ROLL) * (1.0 - e) + at(&self.lit, (1.0 - e) * ROLL) * e;
                                c0 = at(&self.prev_core, e * ROLL) * (1.0 - e) + at(&self.core, (1.0 - e) * ROLL) * e;
                            } else {
                                l0 = self.prev_lit[i] * (1.0 - e) + l0 * e;
                                c0 = self.prev_core[i] * (1.0 - e) + c0 * e;
                            }
                        }
                        let f = f * self.flick[r];
                        let (lit, core, ghost) = (l0 * f, (c0 * f).min(1.0), self.ghost[i] * ghost_k);
                        let ob = match self.drain {
                            Some(f) => drain_light(g.key_space(x), g.key_space(y), kw, kh, f),
                            None => orbit.map_or(0.0, |h| orbit_light(g.key_space(x), g.key_space(y), kw, kh, h)),
                        };
                        let Some((b, blend, lvl)) = bg else {
                            let k = lit + ghost + bars + ob;
                            let wt = ob * 0.5;
                            c.px[i] = [BG[0] + col[0] * k + wt, BG[1] + col[1] * k + wt, BG[2] + col[2] * k + wt];
                            continue;
                        };
                        let p = b[i];
                        let d = [p[0] * lvl, p[1] * lvl, p[2] * lvl];
                        let rim = (lit - core).max(0.0); // the glow around the digits
                        c.px[i] = match blend {
                            // cutout: digits punched out of the background, colored halo around them
                            1 => {
                                let m = (1.0 - core) * (lvl + 0.4).min(1.0) / lvl.max(0.01);
                                let k = rim * 0.8 + bars;
                                [d[0] * m + col[0] * k, d[1] * m + col[1] * k, d[2] * m + col[2] * k]
                            }
                            // reveal: the background only shows through the digits
                            2 => {
                                let m = lit.min(1.3) * 1.2;
                                let k = lit * 0.16 + bars; // faint tint so sparse backgrounds still show the digits
                                [p[0] * m + d[0] * 0.06 + col[0] * k, p[1] * m + d[1] * 0.06 + col[1] * k, p[2] * m + d[2] * 0.06 + col[2] * k]
                            }
                            // glass: frosted, slightly shifted (refracted) background inside the digits, bright edges
                            3 => {
                                // refraction offset, kept inside the key (gaps hold no background)
                                let j = ((y as i32 - 8).max(y0 as i32) * gw + (x as i32 - 8).max(x0 as i32)) as usize;
                                let r = b[j];
                                let lum = (r[0] + r[1] + r[2]) / 3.0;
                                let edge = core * (1.0 - core) * 3.2;
                                let k = rim * 0.3 + bars + ghost * 0.6;
                                let inside = |ch: usize| (r[ch] * 0.5 + lum * 0.5) * 1.1 + 0.14 + col[ch] * 0.12 + edge;
                                [
                                    d[0] * (1.0 - core) + inside(0) * core + col[0] * k,
                                    d[1] * (1.0 - core) + inside(1) * core + col[1] * k,
                                    d[2] * (1.0 - core) + inside(2) * core + col[2] * k,
                                ]
                            }
                            // glow on top: background dimmed under the digits
                            _ => {
                                let m = 1.0 - 0.7 * core;
                                let k = lit + ghost + bars;
                                [d[0] * m + col[0] * k, d[1] * m + col[1] * k, d[2] * m + col[2] * k]
                            }
                        };
                        if ob > 0.0 {
                            let p = &mut c.px[i];
                            for ch in 0..3 {
                                p[ch] += col[ch] * ob + ob * 0.5;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// (day, month)
fn local_date() -> (u16, u16) {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        (st.wDay, st.wMonth)
    }
}

/// Seconds into the current minute, with milliseconds.
fn local_secs() -> f32 {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        st.wSecond as f32 + st.wMilliseconds as f32 / 1000.0
    }
}

fn local_time() -> (u16, u16, u16) {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        (st.wHour, st.wMinute, st.wSecond)
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colon_blink_matches_a_full_rebuild() {
        let geo = Geo::new(96, 4, 8);
        for style in 0..3 {
            let at = |f: &mut ClockField, ss| assert!(f.update_at((10, 8, ss), geo, style, true, 4, 1.0, 0, true));
            let mut blinking = ClockField::new(geo);
            // seconds 0..=3 stay within one LED seconds-bar step
            for ss in 0..4 {
                at(&mut blinking, ss);
                let mut fresh = ClockField::new(geo);
                at(&mut fresh, ss);
                assert!(blinking.lit == fresh.lit && blinking.core == fresh.core && blinking.ghost == fresh.ghost, "style {style} second {ss}");
            }
            assert!(blinking.blink.as_ref().is_some_and(|b| !b.is_empty()));
        }
    }

    #[test]
    fn silent_fixed_color_clock_stops_redrawing() {
        let geo = Geo::new(96, 4, 8);
        let opts: std::collections::BTreeMap<String, f32> = [("color".to_string(), 2.0)].into_iter().collect();
        let mut s = Saver::new("cv-clock", geo, &Opts::new("cv-clock", Some(&opts), true)).unwrap();
        assert!(s.calm());
        let quiet = [0.0; 64];
        let drawn = (0..100).filter(|_| s.render(0.05, &quiet)).count();
        // the first second while the wave runs off, plus at most a clock change
        assert!(drawn < 30, "{drawn}");
        assert!(s.render(0.05, &[0.5; 64]));
    }
    #[test]
    fn timing() {
        let geo = Geo::new(96, 4, 8);
        for id in ["ss-fire", "ss-starfield", "ss-snow", "ss-matrix"] {
            let mut s = Saver::new(id, geo, &Opts::new(id, None, true)).unwrap();
            let t0 = std::time::Instant::now();
            for _ in 0..200 {
                s.render(0.033, &[0.0; 32]);
            }
            eprintln!("{id}: {:.2} ms/frame", t0.elapsed().as_secs_f64() * 1000.0 / 200.0);
        }
    }
}

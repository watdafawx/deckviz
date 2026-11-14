//! Visual effects. Each effect pre-renders a small bank of key images once (encoded to JPEG at startup),
//! then per frame only picks which image each key shows. No per-frame image encoding = very low CPU.
//!
//! Music visualizers react to `levels`; screensavers ignore them and animate on `dt`.
//! To add one: implement `Effect`, add it to `create` and to `catalog.rs`.
use image::{Rgb, RgbImage};


pub trait Effect {
    /// Number of frequency bands the effect wants (usually the column count).
    fn bands(&self, _rows: usize, cols: usize) -> usize {
        cols
    }
    /// All key images this effect can show.
    fn tiles(&self, w: u32, h: u32, rows: usize) -> Vec<RgbImage>;
    /// Pick a tile index per key. `out` is row-major, top row first. `levels` are smoothed 0..=1.
    fn render(&mut self, levels: &[f32], dt: f32, rows: usize, cols: usize, out: &mut [usize]);
}

/// `None` for "off".
pub fn create(id: &str, rows: usize, cols: usize) -> Option<Box<dyn Effect>> {
    Some(match id {
        "off" => return None,
        "mirror" => Box::new(Mirror),
        "pulse" => Box::new(Pulse),
        "rain" => Box::new(Rain::new(cols)),
        "waves" => Box::new(Waves { t: 0.0 }),
        "twinkle" => Box::new(Twinkle::new(rows * cols)),
        _ => Box::new(Bars),
    })
}

const STEPS: usize = 12; // fill levels per key
const BG: [u8; 3] = [6, 6, 10];
const PALETTE: [[u8; 3]; 4] = [[0, 220, 120], [140, 230, 40], [250, 190, 0], [255, 55, 45]]; // calm -> hot

/// Key image partly filled with `color`; `from_top` fills downward instead of upward.
fn fill_tile(w: u32, h: u32, color: [u8; 3], fill: usize, from_top: bool) -> RgbImage {
    let px = (h * fill as u32) / STEPS as u32;
    RgbImage::from_fn(w, h, |x, y| {
        let inset = x >= 6 && x < w - 6;
        let filled = if from_top { y < px } else { y >= h - px };
        Rgb(if inset && filled { color } else { BG })
    })
}

fn palette(i: usize, n: usize) -> [u8; 3] {
    PALETTE[(i * PALETTE.len()) / n.max(1)]
}

fn lerp(a: [u8; 3], b: [u8; 3], k: f32) -> [u8; 3] {
    let k = k.clamp(0.0, 1.0);
    [0, 1, 2].map(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * k) as u8)
}

/// Tiny deterministic PRNG (xorshift) so screensavers need no extra crate.
struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
}

// ================================================================ music visualizers

/// Classic spectrum, bottom up.
struct Bars;

impl Effect for Bars {
    fn tiles(&self, w: u32, h: u32, rows: usize) -> Vec<RgbImage> {
        (0..rows).flat_map(|r| (0..=STEPS).map(move |f| fill_tile(w, h, palette(r, rows), f, false))).collect()
    }
    fn render(&mut self, levels: &[f32], _dt: f32, rows: usize, cols: usize, out: &mut [usize]) {
        for c in 0..cols {
            let h = (levels[c] * (rows * STEPS) as f32).round() as usize;
            for r in 0..rows {
                // r = 0 is the bottom row
                let fill = h.saturating_sub(r * STEPS).min(STEPS);
                out[(rows - 1 - r) * cols + c] = r * (STEPS + 1) + fill;
            }
        }
    }
}

/// Bars grow out from the middle, up and down.
struct Mirror;

impl Effect for Mirror {
    fn tiles(&self, w: u32, h: u32, rows: usize) -> Vec<RgbImage> {
        let half = (rows / 2).max(1);
        // [distance from center][direction: 0 = up, 1 = down][fill]
        (0..half)
            .flat_map(|d| {
                [false, true].into_iter().flat_map(move |down| (0..=STEPS).map(move |f| fill_tile(w, h, palette(d, half), f, down)))
            })
            .collect()
    }
    fn render(&mut self, levels: &[f32], _dt: f32, rows: usize, cols: usize, out: &mut [usize]) {
        let half = (rows / 2).max(1);
        for c in 0..cols {
            let h = (levels[c] * (half * STEPS) as f32).round() as usize;
            for d in 0..half {
                let fill = h.saturating_sub(d * STEPS).min(STEPS);
                let base = d * 2 * (STEPS + 1);
                out[(half - 1 - d) * cols + c] = base + fill; // upper half grows up
                if half + d < rows {
                    out[(half + d) * cols + c] = base + (STEPS + 1) + fill; // lower half grows down
                }
            }
        }
    }
}

/// Whole deck glows: inner keys follow bass, outer keys follow treble.
struct Pulse;

const LEVELS: usize = 16; // brightness steps for glow-style tiles

impl Effect for Pulse {
    fn bands(&self, _rows: usize, _cols: usize) -> usize {
        4 // bass, low-mid, high-mid, treble
    }
    fn tiles(&self, w: u32, h: u32, _rows: usize) -> Vec<RgbImage> {
        (0..4)
            .flat_map(|b| {
                (0..LEVELS).map(move |l| RgbImage::from_pixel(w, h, Rgb(lerp(BG, PALETTE[3 - b], l as f32 / (LEVELS - 1) as f32))))
            })
            .collect()
    }
    fn render(&mut self, levels: &[f32], _dt: f32, rows: usize, cols: usize, out: &mut [usize]) {
        let (cy, cx) = ((rows as f32 - 1.0) / 2.0, (cols as f32 - 1.0) / 2.0);
        let max_d = (cy * cy + cx * cx).sqrt().max(1.0);
        for r in 0..rows {
            for c in 0..cols {
                let d = (((r as f32 - cy).powi(2) + (c as f32 - cx).powi(2)).sqrt() / max_d).min(0.999);
                let band = (d * 4.0) as usize;
                let l = (levels[band] * (LEVELS - 1) as f32).round() as usize;
                out[r * cols + c] = band * LEVELS + l.min(LEVELS - 1);
            }
        }
    }
}

// ================================================================ screensavers (no audio)

/// Falling green streaks, one drop per column at its own speed.
struct Rain {
    y: Vec<f32>,     // head position in key units (0 = top of deck)
    speed: Vec<f32>, // keys per second
    rng: Rng,
}

const RAIN_TRAIL: f32 = 2.5; // trail length in keys
const RAIN_HEAD: [u8; 3] = [190, 255, 210];
const RAIN_TAIL: [u8; 3] = [0, 200, 90];

impl Rain {
    fn new(cols: usize) -> Self {
        let mut rng = Rng(0x9E37_79B9);
        let y = (0..cols).map(|_| -rng.next() * 6.0).collect();
        let speed = (0..cols).map(|_| 1.5 + rng.next() * 2.5).collect();
        Self { y, speed, rng }
    }
}

impl Effect for Rain {
    fn tiles(&self, w: u32, h: u32, _rows: usize) -> Vec<RgbImage> {
        let streak = |x: u32| x >= w * 2 / 5 && x < w * 3 / 5;
        // 0..LEVELS: trail-only tile at brightness level; then STEPS+1 tiles: head at offset o with fading tail above.
        let mut v: Vec<RgbImage> = (0..LEVELS)
            .map(|l| {
                let c = lerp(BG, RAIN_TAIL, l as f32 / (LEVELS - 1) as f32);
                RgbImage::from_fn(w, h, |x, _| Rgb(if streak(x) { c } else { BG }))
            })
            .collect();
        for o in 0..=STEPS {
            let head_y = (h * o as u32) / STEPS as u32;
            v.push(RgbImage::from_fn(w, h, |x, y| {
                if !streak(x) || y > head_y {
                    return Rgb(BG);
                }
                let dist = (head_y - y) as f32 / h as f32; // keys above the head
                if dist < 0.08 { Rgb(RAIN_HEAD) } else { Rgb(lerp(BG, RAIN_TAIL, 1.0 - dist / RAIN_TRAIL)) }
            }));
        }
        v
    }
    fn render(&mut self, _levels: &[f32], dt: f32, rows: usize, cols: usize, out: &mut [usize]) {
        out.iter_mut().for_each(|k| *k = 0);
        for c in 0..cols {
            self.y[c] += self.speed[c] * dt;
            if self.y[c] - RAIN_TRAIL > rows as f32 {
                self.y[c] = -self.rng.next() * 3.0;
                self.speed[c] = 1.5 + self.rng.next() * 2.5;
            }
            let head = self.y[c];
            for r in 0..rows {
                let top = r as f32;
                let idx = if head >= top && head < top + 1.0 {
                    LEVELS + ((head - top) * STEPS as f32) as usize // head inside this key
                } else if head >= top + 1.0 {
                    let dist = head - (top + 1.0); // key is above the head: trail
                    ((1.0 - dist / RAIN_TRAIL).max(0.0) * (LEVELS - 1) as f32) as usize
                } else {
                    0
                };
                out[r * cols + c] = idx;
            }
        }
    }
}

/// Slow rainbow drifting diagonally across the deck.
struct Waves {
    t: f32,
}

const HUES: usize = 48;

fn hsv(h: f32, s: f32, v: f32) -> [u8; 3] {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - f * s), v * (1.0 - (1.0 - f) * s));
    let (r, g, b) = match i as i32 % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8]
}

impl Effect for Waves {
    fn tiles(&self, w: u32, h: u32, _rows: usize) -> Vec<RgbImage> {
        (0..HUES)
            .map(|i| {
                let c = hsv(i as f32 / HUES as f32, 0.85, 0.75);
                // soft vertical gradient so keys look lit, not flat
                RgbImage::from_fn(w, h, |_, y| Rgb(lerp(c, BG, 0.15 + 0.45 * y as f32 / h as f32)))
            })
            .collect()
    }
    fn render(&mut self, _levels: &[f32], dt: f32, rows: usize, cols: usize, out: &mut [usize]) {
        self.t += dt * 0.08; // full rainbow cycle ~12 s
        for r in 0..rows {
            for c in 0..cols {
                let phase = self.t + c as f32 * 0.045 + r as f32 * 0.03;
                out[r * cols + c] = ((phase.fract() * HUES as f32) as usize).min(HUES - 1);
            }
        }
    }
}

/// Stars fading in and out at random keys.
struct Twinkle {
    phase: Vec<f32>,
    speed: Vec<f32>,
    variant: Vec<usize>,
}

const STAR: [u8; 3] = [200, 220, 255];
const STAR_SPOTS: [(f32, f32); 3] = [(0.5, 0.5), (0.3, 0.35), (0.68, 0.62)];

impl Twinkle {
    fn new(keys: usize) -> Self {
        let mut rng = Rng(0x1234_5678);
        Self {
            phase: (0..keys).map(|_| rng.next()).collect(),
            speed: (0..keys).map(|_| 0.12 + rng.next() * 0.25).collect(),
            variant: (0..keys).map(|_| (rng.next() * STAR_SPOTS.len() as f32) as usize % STAR_SPOTS.len()).collect(),
        }
    }
}

impl Effect for Twinkle {
    fn tiles(&self, w: u32, h: u32, _rows: usize) -> Vec<RgbImage> {
        // [spot variant][brightness]
        STAR_SPOTS
            .iter()
            .flat_map(|&(sx, sy)| {
                (0..LEVELS).map(move |l| {
                    let k = l as f32 / (LEVELS - 1) as f32;
                    RgbImage::from_fn(w, h, |x, y| {
                        let (dx, dy) = (x as f32 / w as f32 - sx, y as f32 / h as f32 - sy);
                        let d = (dx * dx + dy * dy).sqrt();
                        let glow = (1.0 - d / 0.22).max(0.0).powi(3) + if d < 0.035 { 1.0 } else { 0.0 };
                        Rgb(lerp(BG, STAR, glow.min(1.0) * k))
                    })
                })
            })
            .collect()
    }
    fn render(&mut self, _levels: &[f32], dt: f32, _rows: usize, _cols: usize, out: &mut [usize]) {
        for (i, o) in out.iter_mut().enumerate() {
            self.phase[i] = (self.phase[i] + self.speed[i] * dt).fract();
            // mostly dark, brief sparkle: sin^6
            let b = (self.phase[i] * std::f32::consts::TAU).sin().max(0.0).powi(6);
            *o = self.variant[i] * LEVELS + ((b * (LEVELS - 1) as f32) as usize).min(LEVELS - 1);
        }
    }
}

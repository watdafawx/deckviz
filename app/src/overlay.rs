//! Short pop-ups drawn on top of whatever runs on the deck: the volume bar and Now Playing
//! (album art, then the title as scrolling LED dots). Drawn in key space (gaps removed), straight
//! into the per-key buffers.
use std::sync::Arc;

use image::RgbImage;

use crate::hd::Geo;
use crate::settings::PopupOpts;

/// Now Playing text: LED dot pitch (4 dots per key) and scroll speed in key-space px/s.
const DOT: f32 = 24.0;
const SCROLL: f32 = 420.0;

pub struct Overlay {
    geo: Geo,
    /// (level, muted, age)
    vol: Option<(f32, bool, f32)>,
    np: Option<NowPlaying>,
    was_active: bool,
    /// Look of the pop-ups (from the settings).
    pub cfg: PopupOpts,
    /// Scratch keys + encoder for tile effects (they have no pixel buffers of their own).
    pub keys: Vec<Vec<u8>>,
}

struct NowPlaying {
    /// Key-space picture (kw x kh): blurred cover filling the deck with the sharp cover in the middle.
    art: Option<Vec<[f32; 3]>>,
    lines: [Vec<u8>; 2],
    age: f32,
    len: f32,
    /// Seconds of cover before the title scrolls (0 = title only).
    art_secs: f32,
    /// Title only after the cover (cover-only mode skips the text).
    text: bool,
    speed: f32,
}

impl Overlay {
    pub fn new(geo: Geo) -> Self {
        let n = (geo.rows * geo.cols) as usize;
        Self { geo, vol: None, np: None, was_active: false, cfg: PopupOpts::default(), keys: vec![vec![0; (geo.key * geo.key * 3) as usize]; n] }
    }

    pub fn volume(&mut self, level: f32, muted: bool) {
        // stays fully visible while the volume keeps changing
        let age = self.vol.map_or(0.0, |v| v.2.min(0.15));
        self.vol = Some((level, muted, age));
    }

    pub fn now_playing(&mut self, title: &str, artist: &str, art: Option<&Arc<RgbImage>>) {
        let g = self.geo;
        let (kw, kh) = ((g.cols * g.key) as usize, (g.rows * g.key) as usize);
        let c = &self.cfg;
        let art = if c.np_show == 2 { None } else { art };
        let lines = [ascii(title), if c.np_artist { ascii(artist) } else { Vec::new() }];
        let gap = (g.gap as f32 * c.np_gaps.min(2) as f32 * 0.5).round() as usize;
        let mut np = NowPlaying { art: art.map(|a| cover(a, kw, kh, g.key as usize, gap)), lines, age: 0.0, len: 0.0, art_secs: 0.0, text: true, speed: SCROLL * c.np_speed.clamp(0.25, 4.0) };
        np.timing(c, kw as f32);
        self.np = Some(np);
    }

    /// The cover arrived after the title: swap it in.
    pub fn set_art(&mut self, art: &Arc<RgbImage>) {
        let g = self.geo;
        let (kw, kh) = ((g.cols * g.key) as usize, (g.rows * g.key) as usize);
        let c = self.cfg.clone();
        if let Some(np) = self.np.as_mut() {
            if np.art.is_none() && np.age < 1.0 && c.np_show != 2 {
                let gap = (g.gap as f32 * c.np_gaps.min(2) as f32 * 0.5).round() as usize;
                np.art = Some(cover(art, kw, kh, g.key as usize, gap));
                np.timing(&c, kw as f32);
            }
        }
    }

    pub fn clear(&mut self) {
        self.vol = None;
        self.np = None;
    }

    pub fn active(&self) -> bool {
        self.vol.is_some() || self.np.is_some()
    }

    /// True once, the frame after the last pop-up ended (the deck needs a full repaint).
    pub fn ended(&mut self) -> bool {
        let a = self.active();
        let ended = self.was_active && !a;
        self.was_active = a;
        ended
    }

    pub fn step(&mut self, dt: f32) {
        if let Some(v) = self.vol.as_mut() {
            v.2 += dt;
            if v.2 >= self.cfg.vol_secs.max(0.3) {
                self.vol = None;
            }
        }
        if let Some(n) = self.np.as_mut() {
            n.age += dt;
            if n.age >= n.len {
                self.np = None;
            }
        }
    }

    /// Composite onto 180°-flipped key buffers.
    pub fn apply(&self, keys: &mut [Vec<u8>]) {
        let g = self.geo;
        let k = g.key as usize;
        let (kw, kh) = ((g.cols * g.key) as f32, (g.rows * g.key) as f32);
        for kr in 0..g.rows as usize {
            for kc in 0..g.cols as usize {
                let buf = &mut keys[kr * g.cols as usize + kc];
                for py in 0..k {
                    let ky = (kr * k + py) as f32 + 0.5;
                    for px in 0..k {
                        let kx = (kc * k + px) as f32 + 0.5;
                        let o = ((k - 1 - py) * k + (k - 1 - px)) * 3;
                        let mut c = [buf[o] as f32 / 255.0, buf[o + 1] as f32 / 255.0, buf[o + 2] as f32 / 255.0];
                        if let Some(n) = &self.np {
                            n.shade(&mut c, kx, ky, kw, kh, &self.cfg);
                        }
                        if let Some(v) = self.vol {
                            shade_volume(&mut c, v, kx, ky, kw, kh, &self.cfg);
                        }
                        buf[o] = (c[0].clamp(0.0, 1.0) * 255.0) as u8;
                        buf[o + 1] = (c[1].clamp(0.0, 1.0) * 255.0) as u8;
                        buf[o + 2] = (c[2].clamp(0.0, 1.0) * 255.0) as u8;
                    }
                }
            }
        }
    }
}

fn mix(c: &mut [f32; 3], d: [f32; 3], a: f32) {
    for i in 0..3 {
        c[i] += (d[i] - c[i]) * a;
    }
}

fn envelope(age: f32, len: f32, fade: f32) -> f32 {
    (age / fade).min(1.0).min((len - age) / fade).clamp(0.0, 1.0)
}

/// Volume bar colour at `t` (0..1 along the bar).
fn vol_color(style: u8, t: f32) -> [f32; 3] {
    match style {
        1 => [0.2, 0.85, 1.0],
        2 => [0.95, 0.95, 0.95],
        3 => [1.0, 0.68, 0.15],
        4 => [1.0 - t * 0.35, 0.3 + t * 0.1, 0.75 + t * 0.25],
        _ if t < 0.6 => [0.1 + t * 0.9, 0.9, 0.35 - t * 0.4],
        _ => [1.0, 0.9 - (t - 0.6) * 1.6, 0.1],
    }
}

/// Volume: dimmed deck, a bar (or key blocks, or a thin strip), the number in the top row.
fn shade_volume(c: &mut [f32; 3], (level, muted, age): (f32, bool, f32), kx: f32, ky: f32, kw: f32, kh: f32, cfg: &PopupOpts) {
    let a = envelope(age, cfg.vol_secs.max(0.3), 0.12);
    let keep = 1.0 - cfg.vol_dim.clamp(0.0, 1.0);
    let mut out = [c[0] * keep, c[1] * keep, c[2] * keep];
    let key = kh / 4.0;
    // key blocks take one colour per key (from the key centre); the bars shade along their length
    let t = if cfg.vol_style == 1 { ((kx / key).floor() + 0.5) * key / kw } else { kx / kw };
    let col = if muted { [0.35, 0.35, 0.38] } else { vol_color(cfg.vol_color, t) };
    let lit = |out: &mut [f32; 3], f: f32| {
        let f = f.clamp(0.0, 1.0);
        *out = [col[0] * f + out[0] * (1.0 - f), col[1] * f + out[1] * (1.0 - f), col[2] * f + out[2] * (1.0 - f)];
    };
    let fill = level * kw;
    match cfg.vol_style {
        1 => {
            // one rounded block per key column over the middle rows, the last one partly lit
            if (key..key * 3.0).contains(&ky) {
                let col_i = (kx / key).floor();
                let f = (level * kw / key - col_i).clamp(0.0, 1.0);
                let (lx, ly) = (kx - col_i * key - key * 0.5, (ky - key) % key - key * 0.5);
                let r = key * 0.5 - 10.0;
                let d = (lx.abs() - r + 12.0).max(0.0).hypot((ly.abs() - r + 12.0).max(0.0)) - 12.0;
                let inside = (0.5 - d).clamp(0.0, 1.0);
                if inside > 0.0 {
                    out = [out[0] + 0.06 * inside, out[1] + 0.06 * inside, out[2] + 0.07 * inside];
                    lit(&mut out, inside * f);
                }
            }
        }
        2 => {
            // thin strip through the bottom row
            let (y0, y1) = (key * 3.0 + key * 0.38, key * 3.0 + key * 0.62);
            if (y0..y1).contains(&ky) {
                if kx < fill {
                    lit(&mut out, (fill - kx) / 6.0);
                } else {
                    out = [out[0] + 0.07, out[1] + 0.07, out[2] + 0.08];
                }
            }
        }
        _ => {
            if (key..key * 3.0).contains(&ky) {
                if kx < fill {
                    lit(&mut out, (fill - kx) / 6.0);
                } else {
                    out = [out[0] + 0.05, out[1] + 0.05, out[2] + 0.06];
                }
            }
        }
    }
    if cfg.vol_number {
        // number (or MUTE) in LED dots, 12 px pitch, centered in the top row
        let text: Vec<u8> = if muted { b"MUTE".to_vec() } else { format!("{}", (level * 100.0).round() as u32).into_bytes() };
        let p = 12.0;
        let w = text.len() as f32 * 6.0 * p - p;
        let l = led(&text, (kw - w) * 0.5, 6.0, p, kx, ky);
        if l > 0.0 {
            mix(&mut out, [1.0, 1.0, 1.0], l);
        }
    }
    mix(c, out, a);
}

/// Title / artist colours for the Now Playing text.
fn np_colors(style: u8) -> ([f32; 3], [f32; 3]) {
    match style {
        1 => ([1.0, 0.78, 0.3], [1.0, 0.55, 0.15]),
        2 => ([0.55, 1.0, 0.6], [0.25, 0.8, 0.45]),
        3 => ([1.0, 0.55, 0.85], [0.65, 0.5, 1.0]),
        _ => ([1.0, 0.97, 0.9], [0.45, 0.85, 1.0]),
    }
}

impl NowPlaying {
    /// Work out how long the cover shows and the total length, from the settings.
    fn timing(&mut self, c: &PopupOpts, kw: f32) {
        let has_art = self.art.is_some();
        // cover-only without a cover would show nothing: fall back to the title
        self.text = !(c.np_show == 1 && has_art);
        self.art_secs = if has_art { c.np_art_secs.clamp(0.5, 15.0) } else { 0.6 };
        let text_w = self.lines.iter().map(|l| l.len()).max().unwrap_or(0) as f32 * 6.0 * DOT;
        self.len = if self.text { self.art_secs + (text_w + kw) / self.speed + 0.4 } else { self.art_secs + 0.3 };
    }

    fn shade(&self, c: &mut [f32; 3], kx: f32, ky: f32, kw: f32, kh: f32, cfg: &PopupOpts) {
        let a = envelope(self.age, self.len, 0.3);
        let keep = 1.0 - cfg.np_dim.clamp(0.0, 1.0);
        let mut out = [c[0] * keep, c[1] * keep, c[2] * keep];
        if let Some(art) = &self.art {
            let p = art[(ky as usize).min(kh as usize - 1) * kw as usize + (kx as usize).min(kw as usize - 1)];
            // full cover first, then dimmed behind the text
            let dim = if self.text { 1.0 - (1.0 - keep) * ((self.age - self.art_secs + 0.4) / 0.4).clamp(0.0, 1.0) } else { 1.0 };
            out = [p[0] * dim, p[1] * dim, p[2] * dim];
        }
        let scroll = self.age - self.art_secs;
        if self.text && scroll > 0.0 {
            let x0 = kw - scroll * self.speed;
            let (ct, cb) = np_colors(cfg.np_color);
            if self.lines[1].is_empty() {
                // title alone, centred
                let t = led(&self.lines[0], x0, (kh - 7.0 * DOT) * 0.5, DOT, kx, ky);
                if t > 0.0 {
                    mix(&mut out, ct, t);
                }
            } else {
                // title on the top two rows, artist on the bottom two
                let t = led(&self.lines[0], x0, (kh * 0.5 - 7.0 * DOT) * 0.5, DOT, kx, ky);
                let b = led(&self.lines[1], x0, kh * 0.5 + (kh * 0.5 - 7.0 * DOT) * 0.5, DOT, kx, ky);
                if t > 0.0 {
                    mix(&mut out, ct, t);
                }
                if b > 0.0 {
                    mix(&mut out, cb, b);
                }
            }
        }
        mix(c, out, a);
    }
}

/// Key-space cover picture: the art blurred and stretched over the deck, the sharp art centered.
/// Laid out with `gap` px between keys (as the deck really looks), then the gaps are cut out.
pub fn cover(art: &RgbImage, kw: usize, kh: usize, key: usize, gap: usize) -> Vec<[f32; 3]> {
    let (cols, rows) = (kw / key, kh / key);
    let (cw, ch) = (kw + (cols - 1) * gap, kh + (rows - 1) * gap);
    let full = cover_plain(art, cw, ch);
    let cell = key + gap;
    let mut out = vec![[0.0f32; 3]; kw * kh];
    for y in 0..kh {
        let sy = (y / key) * cell + y % key;
        for x in 0..kw {
            let sx = (x / key) * cell + x % key;
            out[y * kw + x] = full[sy * cw + sx];
        }
    }
    out
}

fn cover_plain(art: &RgbImage, kw: usize, kh: usize) -> Vec<[f32; 3]> {
    use image::imageops::{resize, FilterType};
    let small = resize(art, 16, 8, FilterType::Triangle);
    let blur = resize(&small, kw as u32, kh as u32, FilterType::Triangle);
    let sharp = resize(art, kh as u32, kh as u32, FilterType::Triangle);
    let x0 = (kw - kh) / 2;
    let mut out = vec![[0.0f32; 3]; kw * kh];
    for y in 0..kh {
        for x in 0..kw {
            let p = if (x0..x0 + kh).contains(&x) { sharp.get_pixel((x - x0) as u32, y as u32).0 } else { blur.get_pixel(x as u32, y as u32).0 };
            let k = if (x0..x0 + kh).contains(&x) { 1.0 / 255.0 } else { 0.45 / 255.0 };
            out[y * kw + x] = [p[0] as f32 * k, p[1] as f32 * k, p[2] as f32 * k];
        }
    }
    out
}

/// Text as plain ASCII for the LED font: common accents folded, anything else becomes '?'.
pub fn ascii(s: &str) -> Vec<u8> {
    s.chars()
        .map(|ch| match ch {
            ' '..='~' => ch as u8,
            'à'..='å' => b'a',
            'À'..='Å' => b'A',
            'ç' => b'c',
            'Ç' => b'C',
            'è'..='ë' => b'e',
            'È'..='Ë' => b'E',
            'ì'..='ï' => b'i',
            'Ì'..='Ï' => b'I',
            'ñ' => b'n',
            'Ñ' => b'N',
            'ò'..='ö' | 'ø' => b'o',
            'Ò'..='Ö' | 'Ø' => b'O',
            'ù'..='ü' => b'u',
            'Ù'..='Ü' => b'U',
            'ý' | 'ÿ' => b'y',
            'ß' => b's',
            '’' | '‘' => b'\'',
            '“' | '”' => b'"',
            '–' | '—' => b'-',
            _ => b'?',
        })
        .collect()
}

/// LED dot text: brightness at key-space point (kx, ky) of `text` starting at (x0, y0), `p` px per dot.
pub fn led(text: &[u8], x0: f32, y0: f32, p: f32, kx: f32, ky: f32) -> f32 {
    let (fx, fy) = ((kx - x0) / p, (ky - y0) / p);
    if fx < 0.0 || !(0.0..7.0).contains(&fy) {
        return 0.0;
    }
    let (ci, ri) = (fx as usize, fy as usize);
    let (ch, col) = (ci / 6, ci % 6);
    if col == 5 || ch >= text.len() {
        return 0.0;
    }
    let c = text[ch];
    let glyph = if (32..127).contains(&c) { FONT5X7[(c - 32) as usize] } else { FONT5X7[(b'?' - 32) as usize] };
    if glyph[col] >> ri & 1 == 0 {
        return 0.0;
    }
    let (dx, dy) = (fx.fract() - 0.5, fy.fract() - 0.5);
    let d = (dx * dx + dy * dy).sqrt();
    (1.0 - (d - 0.32) / 0.12).clamp(0.0, 1.0)
}

/// Classic 5x7 font, ASCII 32..=126, 5 columns per glyph, bit 0 = top row.
const FONT5X7: [[u8; 5]; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00], [0x00, 0x00, 0x5F, 0x00, 0x00], [0x00, 0x07, 0x00, 0x07, 0x00], [0x14, 0x7F, 0x14, 0x7F, 0x14],
    [0x24, 0x2A, 0x7F, 0x2A, 0x12], [0x23, 0x13, 0x08, 0x64, 0x62], [0x36, 0x49, 0x56, 0x20, 0x50], [0x00, 0x05, 0x03, 0x00, 0x00],
    [0x00, 0x1C, 0x22, 0x41, 0x00], [0x00, 0x41, 0x22, 0x1C, 0x00], [0x08, 0x2A, 0x1C, 0x2A, 0x08], [0x08, 0x08, 0x3E, 0x08, 0x08],
    [0x00, 0x50, 0x30, 0x00, 0x00], [0x08, 0x08, 0x08, 0x08, 0x08], [0x00, 0x60, 0x60, 0x00, 0x00], [0x20, 0x10, 0x08, 0x04, 0x02],
    [0x3E, 0x51, 0x49, 0x45, 0x3E], [0x00, 0x42, 0x7F, 0x40, 0x00], [0x42, 0x61, 0x51, 0x49, 0x46], [0x21, 0x41, 0x45, 0x4B, 0x31],
    [0x18, 0x14, 0x12, 0x7F, 0x10], [0x27, 0x45, 0x45, 0x45, 0x39], [0x3C, 0x4A, 0x49, 0x49, 0x30], [0x01, 0x71, 0x09, 0x05, 0x03],
    [0x36, 0x49, 0x49, 0x49, 0x36], [0x06, 0x49, 0x49, 0x29, 0x1E], [0x00, 0x36, 0x36, 0x00, 0x00], [0x00, 0x56, 0x36, 0x00, 0x00],
    [0x08, 0x14, 0x22, 0x41, 0x00], [0x14, 0x14, 0x14, 0x14, 0x14], [0x00, 0x41, 0x22, 0x14, 0x08], [0x02, 0x01, 0x51, 0x09, 0x06],
    [0x32, 0x49, 0x79, 0x41, 0x3E], [0x7E, 0x11, 0x11, 0x11, 0x7E], [0x7F, 0x49, 0x49, 0x49, 0x36], [0x3E, 0x41, 0x41, 0x41, 0x22],
    [0x7F, 0x41, 0x41, 0x22, 0x1C], [0x7F, 0x49, 0x49, 0x49, 0x41], [0x7F, 0x09, 0x09, 0x09, 0x01], [0x3E, 0x41, 0x49, 0x49, 0x7A],
    [0x7F, 0x08, 0x08, 0x08, 0x7F], [0x00, 0x41, 0x7F, 0x41, 0x00], [0x20, 0x40, 0x41, 0x3F, 0x01], [0x7F, 0x08, 0x14, 0x22, 0x41],
    [0x7F, 0x40, 0x40, 0x40, 0x40], [0x7F, 0x02, 0x0C, 0x02, 0x7F], [0x7F, 0x04, 0x08, 0x10, 0x7F], [0x3E, 0x41, 0x41, 0x41, 0x3E],
    [0x7F, 0x09, 0x09, 0x09, 0x06], [0x3E, 0x41, 0x51, 0x21, 0x5E], [0x7F, 0x09, 0x19, 0x29, 0x46], [0x46, 0x49, 0x49, 0x49, 0x31],
    [0x01, 0x01, 0x7F, 0x01, 0x01], [0x3F, 0x40, 0x40, 0x40, 0x3F], [0x1F, 0x20, 0x40, 0x20, 0x1F], [0x3F, 0x40, 0x38, 0x40, 0x3F],
    [0x63, 0x14, 0x08, 0x14, 0x63], [0x07, 0x08, 0x70, 0x08, 0x07], [0x61, 0x51, 0x49, 0x45, 0x43], [0x00, 0x7F, 0x41, 0x41, 0x00],
    [0x02, 0x04, 0x08, 0x10, 0x20], [0x00, 0x41, 0x41, 0x7F, 0x00], [0x04, 0x02, 0x01, 0x02, 0x04], [0x40, 0x40, 0x40, 0x40, 0x40],
    [0x00, 0x01, 0x02, 0x04, 0x00], [0x20, 0x54, 0x54, 0x54, 0x78], [0x7F, 0x48, 0x44, 0x44, 0x38], [0x38, 0x44, 0x44, 0x44, 0x20],
    [0x38, 0x44, 0x44, 0x48, 0x7F], [0x38, 0x54, 0x54, 0x54, 0x18], [0x08, 0x7E, 0x09, 0x01, 0x02], [0x0C, 0x52, 0x52, 0x52, 0x3E],
    [0x7F, 0x08, 0x04, 0x04, 0x78], [0x00, 0x44, 0x7D, 0x40, 0x00], [0x20, 0x40, 0x44, 0x3D, 0x00], [0x7F, 0x10, 0x28, 0x44, 0x00],
    [0x00, 0x41, 0x7F, 0x40, 0x00], [0x7C, 0x04, 0x18, 0x04, 0x78], [0x7C, 0x08, 0x04, 0x04, 0x78], [0x38, 0x44, 0x44, 0x44, 0x38],
    [0x7C, 0x14, 0x14, 0x14, 0x08], [0x08, 0x14, 0x14, 0x18, 0x7C], [0x7C, 0x08, 0x04, 0x04, 0x08], [0x48, 0x54, 0x54, 0x54, 0x20],
    [0x04, 0x3F, 0x44, 0x40, 0x20], [0x3C, 0x40, 0x40, 0x20, 0x7C], [0x1C, 0x20, 0x40, 0x20, 0x1C], [0x3C, 0x40, 0x30, 0x40, 0x3C],
    [0x44, 0x28, 0x10, 0x28, 0x44], [0x0C, 0x50, 0x50, 0x50, 0x3C], [0x44, 0x64, 0x54, 0x4C, 0x44], [0x00, 0x08, 0x36, 0x41, 0x00],
    [0x00, 0x00, 0x7F, 0x00, 0x00], [0x00, 0x41, 0x36, 0x08, 0x00], [0x02, 0x01, 0x02, 0x04, 0x02],
];

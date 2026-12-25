//! Scenes: a stack of layers, each an effect or an element placed on a block of keys, blended
//! together per key. HD effects render natively at the size of their block; screensavers render
//! for the whole deck and are scaled into it (key-aligned when the block is half or full size).
//! Layers that are not showing (wrong "show when", hidden) cost nothing.
use std::sync::Arc;

use image::RgbImage;

use crate::catalog::{self, Opts};
use crate::effects::{self, Effect};
use crate::hd::{self, CpuRenderer, FrameData, Geo};
use crate::overlay;
use crate::saver::Saver;
use crate::settings::{Layer, SceneDef};

/// Seconds for a layer to fade in or out when its "show when" flips.
const FADE: f32 = 0.5;

pub const BLENDS: &[&str] = &["Normal", "Add (glow)", "Screen", "Multiply (darken)", "Lighten"];
pub const WHEN: &[&str] = &["Always", "Music playing", "Quiet"];

/// What the media thread knows, copied once per frame.
#[derive(Clone, Default)]
pub struct MediaView {
    pub volume: f32,
    pub muted: bool,
    pub title: String,
    pub artist: String,
    pub art: Option<Arc<RgbImage>>,
}

impl MediaView {
    pub fn from(m: &crate::media::State) -> Self {
        let (title, artist, art) = m.song.as_ref().map_or((String::new(), String::new(), None), |s| (s.title.clone(), s.artist.clone(), s.art.clone()));
        Self { volume: m.volume.0, muted: m.volume.1, title, artist, art }
    }
}

pub struct Ctx<'a> {
    /// `hd::BANDS` smoothed levels.
    pub levels: &'a [f32],
    pub samples: &'a [f32],
    pub dt: f32,
    pub music: bool,
    pub media: &'a MediaView,
    pub h24: bool,
}

/// Renders full-deck HD effects (the engine passes its GPU-or-CPU renderer).
pub type FullHd<'a> = dyn FnMut(usize, &FrameData, &mut [Vec<u8>]) + 'a;

enum Body {
    Off,
    /// A hidden layer: nothing is built (canvases, pictures) until it shows.
    Unbuilt,
    Hd { fx: usize, fd: Box<FrameData>, cpu: Option<CpuRenderer>, full: bool },
    /// Screensaver drawn for the whole deck (`buf`), scaled into the block unless it is the whole deck.
    Saver { sv: Box<Saver>, buf: Vec<Vec<u8>>, native: bool },
    Tiles { fx: Box<dyn Effect>, tiles: Vec<Vec<u8>>, idx: Vec<usize>, lv: Vec<f32> },
    Text { scroll: f32 },
    NowPlaying { shown: Option<(usize, u8)>, pic: Option<Vec<Vec<u8>>> },
    Meter { v: f32, peak: f32, hold: f32 },
    Image { frames: Vec<(Vec<Vec<u8>>, f32)>, t: f32, cur: usize },
    Button { flash: f32 },
    Solid { t: f32 },
}

struct LayerRt {
    def: Layer,
    opts: Opts,
    geo: Geo,
    keys: Vec<Vec<u8>>,
    body: Body,
    /// Fade 0..1 (< 0 = not started: snap to the target on the first frame).
    vis: f32,
    /// The picture in `keys` is current (nothing to redraw for still elements).
    drawn: bool,
}

pub struct Composer {
    geo: Geo,
    layers: Vec<LayerRt>,
    pub out: Vec<Vec<u8>>,
    silence: Vec<f32>,
    t: f32,
    h24: bool,
}

fn key_buf(geo: &Geo) -> Vec<Vec<u8>> {
    vec![vec![0u8; (geo.key * geo.key * 3) as usize]; (geo.rows * geo.cols) as usize]
}

/// Keep a layer's block on the deck.
fn clamp_rect(l: &mut Layer, deck: &Geo) {
    let (cols, rows) = (deck.cols as u8, deck.rows as u8);
    l.w = l.w.clamp(1, cols);
    l.h = l.h.clamp(1, rows);
    l.x = l.x.min(cols - l.w);
    l.y = l.y.min(rows - l.h);
}

impl LayerRt {
    fn new(mut def: Layer, deck: Geo, h24: bool) -> Self {
        clamp_rect(&mut def, &deck);
        let geo = Geo::new(deck.key, def.h as u32, def.w as u32);
        let opts = Opts::new(&def.kind, Some(&def.opts), h24);
        let body = if def.hidden { Body::Unbuilt } else { Self::build(&def, &opts, geo, deck) };
        Self { keys: key_buf(&geo), def, opts, geo, body, vis: -1.0, drawn: false }
    }

    fn build(def: &Layer, opts: &Opts, geo: Geo, deck: Geo) -> Body {
        let full = def.w as u32 == deck.cols && def.h as u32 == deck.rows;
        let id = def.kind.as_str();
        if catalog::is_canvas(id) {
            match Saver::new(id, deck, opts) {
                Some(sv) => Body::Saver { sv: Box::new(sv), buf: key_buf(&deck), native: full },
                None => Body::Off,
            }
        } else if let Some(fx) = hd::EFFECTS.iter().position(|(i, _, _)| *i == id) {
            let mut fd = FrameData::new(&geo);
            fd.opts = opts.clone();
            Body::Hd { fx, fd: Box::new(fd), cpu: None, full }
        } else {
            match id {
                "el-text" => Body::Text { scroll: 0.0 },
                "el-np" => Body::NowPlaying { shown: None, pic: None },
                "el-meter" => Body::Meter { v: 0.0, peak: 0.0, hold: 0.0 },
                "el-image" => Body::Image { frames: load_image(&def.text, &geo, opts.idx("fit"), gap_frac(&opts)), t: 0.0, cur: usize::MAX },
                "el-button" => Body::Button { flash: 0.0 },
                "el-solid" => Body::Solid { t: 0.0 },
                _ => match effects::create(id, geo.rows as usize, geo.cols as usize) {
                    Some(fx) => {
                        let k = geo.key;
                        let tiles = fx.tiles(k, k, geo.rows as usize).iter().map(|t| tile_buf(t, k as usize)).collect();
                        let lv = vec![0.0; fx.bands(geo.rows as usize, geo.cols as usize)];
                        Body::Tiles { fx, tiles, idx: vec![0; (geo.rows * geo.cols) as usize], lv }
                    }
                    None => Body::Off,
                },
            }
        }
    }

    /// Same block and source: can be updated in place instead of rebuilt.
    fn same_shape(&self, l: &Layer) -> bool {
        let d = &self.def;
        d.kind == l.kind && d.x == l.x && d.y == l.y && d.w == l.w && d.h == l.h && (d.kind != "el-image" || (d.text == l.text && d.opts == l.opts))
    }

    fn update(&mut self, def: Layer, h24: bool) {
        let opts = Opts::new(&def.kind, Some(&def.opts), h24);
        if let Body::Image { frames, cur, .. } = &mut self.body {
            if opts != self.opts || def.text != self.def.text {
                *frames = load_image(&def.text, &self.geo, opts.idx("fit"), gap_frac(&opts));
                *cur = usize::MAX;
            }
        }
        if opts != self.opts {
            match &mut self.body {
                Body::Hd { fd, .. } => fd.opts = opts.clone(),
                Body::Saver { sv, .. } => sv.set_opts(&opts),
                Body::NowPlaying { shown, .. } => *shown = None,
                _ => {}
            }
            self.opts = opts;
        }
        self.def = def;
        self.drawn = false;
    }

    fn target(&self, music: bool) -> f32 {
        if self.def.hidden {
            return 0.0;
        }
        match self.def.when {
            1 => music as u8 as f32,
            2 => !music as u8 as f32,
            _ => 1.0,
        }
    }

    /// Draw this frame into `keys`.
    fn step(&mut self, c: &Ctx, t: f32, silence: &[f32], full_hd: &mut FullHd) {
        let g = self.geo;
        let o = &self.opts;
        match &mut self.body {
            Body::Off | Body::Unbuilt => {}
            Body::Hd { fx, fd, cpu, full } => {
                fd.update(c.levels, c.samples, c.dt);
                if *full {
                    full_hd(*fx, fd, &mut self.keys);
                } else {
                    cpu.get_or_insert_with(|| CpuRenderer::new(g)).render(*fx, fd, &mut self.keys);
                }
            }
            Body::Saver { sv, buf, native } => {
                let lv = if self.def.kind.starts_with("cv-") { c.levels } else { silence };
                let changed = sv.render(c.dt, lv);
                if changed || !self.drawn {
                    if *native {
                        sv.canvas.slice(&mut self.keys);
                    } else {
                        sv.canvas.slice(buf);
                        scale_into(buf, &sv.canvas.geo, &mut self.keys, &g);
                    }
                    self.drawn = true;
                }
            }
            Body::Tiles { fx, tiles, idx, lv } => {
                let n = lv.len();
                for (i, l) in lv.iter_mut().enumerate() {
                    let (a, b) = (i * hd::BANDS / n, ((i + 1) * hd::BANDS / n).max(i * hd::BANDS / n + 1));
                    *l = c.levels[a..b.min(c.levels.len())].iter().fold(0.0f32, |m, &v| m.max(v));
                }
                fx.render(lv, c.dt, g.rows as usize, g.cols as usize, idx);
                for (k, &i) in self.keys.iter_mut().zip(idx.iter()) {
                    k.copy_from_slice(&tiles[i]);
                }
            }
            Body::Text { scroll } => {
                let text = overlay::ascii(&fill_text(&self.def.text, c));
                let col = catalog::color(o.idx("color"));
                let (kw, kh) = ((g.cols * g.key) as f32, (g.rows * g.key) as f32);
                // dot pitch: as asked, but the 7 dot rows must fit the block height
                let want = [10.0f32, 16.0, 24.0][o.idx("size").min(2)];
                let mut p = want.min((kh - 4.0) / 7.5).max(4.0);
                if o.idx("motion") == 1 {
                    // still: shrink to fit the width
                    p = p.min((kw - 6.0) / (text.len().max(1) as f32 * 6.0 - 1.0)).max(3.0);
                }
                let tw = text.len() as f32 * 6.0 * p - p;
                let y0 = (kh - 7.0 * p) * 0.5;
                let still = o.idx("motion") == 1 || tw <= kw - p;
                let x0 = if still {
                    ((kw - tw) * 0.5).max(p * 0.5)
                } else {
                    *scroll += c.dt * 160.0 * o.speed();
                    let period = tw + kw * 0.5;
                    *scroll %= period;
                    kw * 0.25 - *scroll
                };
                let period = tw + kw * 0.5;
                paint(&mut self.keys, &g, |kx, ky| {
                    let mut v = overlay::led(&text, x0, y0, p, kx, ky);
                    if !still {
                        v = v.max(overlay::led(&text, x0 + period, y0, p, kx, ky));
                    }
                    if v <= 0.0 {
                        return [0.0; 3];
                    }
                    let cc = col.unwrap_or_else(|| hsv(kx / kw * 0.8 + t * 0.05, 0.75, 1.0));
                    [cc[0] * v, cc[1] * v, cc[2] * v]
                });
            }
            Body::NowPlaying { shown, pic } => {
                let key = (c.media.art.as_ref().map_or(0, |a| Arc::as_ptr(a) as usize), c.media.title.len() as u8);
                if *shown != Some(key) {
                    *shown = Some(key);
                    *pic = c.media.art.as_ref().map(|a| fit_picture(a, &g, o.idx("fit"), gap_frac(o)));
                    self.drawn = false;
                }
                match pic {
                    Some(p) => {
                        if !self.drawn {
                            for (k, src) in self.keys.iter_mut().zip(p.iter()) {
                                k.copy_from_slice(src);
                            }
                            self.drawn = true;
                        }
                    }
                    None if o.idx("idle") == 1 && !c.media.title.is_empty() => {
                        // no cover: the title in still LED dots, wrapped to the block
                        let text = overlay::ascii(&c.media.title);
                        let (kw, kh) = ((g.cols * g.key) as f32, (g.rows * g.key) as f32);
                        let per_line = ((kw / 6.0 / 8.0) as usize).max(1);
                        let lines: Vec<&[u8]> = text.chunks(per_line).take(((kh / 64.0) as usize).max(1)).collect();
                        let p = 8.0;
                        let lh = kh / lines.len() as f32;
                        paint(&mut self.keys, &g, |kx, ky| {
                            let li = ((ky / lh) as usize).min(lines.len() - 1);
                            let line = lines[li];
                            let x0 = (kw - line.len() as f32 * 6.0 * p) * 0.5;
                            let v = overlay::led(line, x0, li as f32 * lh + (lh - 7.0 * p) * 0.5, p, kx, ky);
                            [0.9 * v, 0.5 * v, 0.95 * v]
                        });
                        self.drawn = false;
                    }
                    None => {
                        if !self.drawn {
                            self.keys.iter_mut().for_each(|k| k.fill(0));
                            self.drawn = true;
                        }
                    }
                }
            }
            Body::Meter { v, peak, hold } => {
                let target = match o.idx("source") {
                    0 => {
                        if c.media.muted {
                            0.0
                        } else {
                            c.media.volume
                        }
                    }
                    1 => (c.levels.iter().sum::<f32>() / c.levels.len().max(1) as f32 * 1.6).min(1.0),
                    _ => (c.levels.iter().take(6).sum::<f32>() / 6.0).min(1.0),
                };
                let k: f32 = if o.idx("source") == 0 { 0.5 } else { 0.7 };
                *v += (target - *v) * k.min(c.dt * 20.0);
                if *v >= *peak {
                    *peak = *v;
                    *hold = 0.6;
                } else if *hold > 0.0 {
                    *hold -= c.dt;
                } else {
                    *peak = (*peak - c.dt * 0.6).max(*v);
                }
                let (vv, pk, muted) = (*v, *peak, c.media.muted && o.idx("source") == 0);
                let col = catalog::color(o.idx("color"));
                let (kw, kh) = ((g.cols * g.key) as f32, (g.rows * g.key) as f32);
                let horiz = g.cols >= g.rows;
                let (len, thick) = if horiz { (kw, kh) } else { (kh, kw) };
                let segs = if o.idx("style") == 0 { (if horiz { g.cols } else { g.rows }) as f32 * 3.0 } else { 0.0 };
                paint(&mut self.keys, &g, |kx, ky| {
                    let (a, b) = if horiz { (kx, ky) } else { (kh - ky, kx) };
                    // bar: middle 56 % of the thickness, rounded ends of each segment
                    let edge = (b - thick * 0.5).abs() - thick * 0.28;
                    if edge > 1.0 {
                        return [0.0; 3];
                    }
                    let cov = (0.5 - edge).clamp(0.0, 1.0);
                    let f = a / len;
                    let gap_k = if segs > 0.0 {
                        let s = (f * segs).fract();
                        let d = (s.min(1.0 - s)) * len / segs;
                        (d - 3.0).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let base = col.unwrap_or_else(|| hsv(0.33 - f * 0.33, 0.85, 1.0));
                    let base = if muted { [0.9, 0.15, 0.12] } else { base };
                    let on = if f <= vv { 1.0 } else if (f - pk).abs() * len < 4.0 { 0.8 } else { 0.07 };
                    let k = on * cov * gap_k;
                    [base[0] * k, base[1] * k, base[2] * k]
                });
            }
            Body::Image { frames, t: ft, cur } => {
                if frames.is_empty() {
                    if !self.drawn {
                        self.keys.iter_mut().for_each(|k| k.fill(0));
                        self.drawn = true;
                    }
                } else {
                    *ft += c.dt * o.speed();
                    let total: f32 = frames.iter().map(|f| f.1).sum();
                    let mut tt = if total > 0.0 { *ft % total } else { 0.0 };
                    let mut i = 0;
                    while i + 1 < frames.len() && tt >= frames[i].1 {
                        tt -= frames[i].1;
                        i += 1;
                    }
                    if i != *cur || !self.drawn {
                        *cur = i;
                        for (k, src) in self.keys.iter_mut().zip(frames[i].0.iter()) {
                            k.copy_from_slice(src);
                        }
                        self.drawn = true;
                    }
                }
            }
            Body::Button { flash } => {
                *flash = (*flash - c.dt * 3.0).max(0.0);
                let action = o.idx("action");
                let col = catalog::color(o.idx("color")).unwrap_or_else(|| hsv(t * 0.05, 0.6, 1.0));
                let fl = *flash;
                let (kw, kh) = ((g.cols * g.key) as f32, (g.rows * g.key) as f32);
                let s = kw.min(kh) * 0.5;
                let (cx, cy) = (kw * 0.5, kh * 0.5);
                paint(&mut self.keys, &g, |kx, ky| {
                    let (u, v) = ((kx - cx) / s, (ky - cy) / s);
                    let px = 1.0 / s; // one pixel in icon units
                    // rounded key plate with a thin ring
                    let plate = rbox(u, v, 0.9, 0.9, 0.22);
                    let ring = (1.0 - (plate.abs() - 0.012) / px).clamp(0.0, 1.0) * 0.35;
                    let inside = (0.5 - plate / px).clamp(0.0, 1.0);
                    let ic = (0.5 - icon(action, u * 1.5, v * 1.5) / (px * 1.5)).clamp(0.0, 1.0);
                    let bg = 0.07 + 0.35 * fl;
                    let k = ic.max(ring);
                    [
                        (bg * inside) * (1.0 - k) + col[0] * k,
                        (bg * inside) * (1.0 - k) + col[1] * k,
                        (bg * inside) * (1.0 - k) + col[2] * k,
                    ]
                });
            }
            Body::Solid { t: st } => {
                *st += c.dt;
                let lvl = o.get("level");
                let ci = o.idx("color");
                let still = ci != 1;
                if still && self.drawn {
                    return;
                }
                let cc = match ci {
                    0 => [0.0; 3],
                    1 => hsv(*st * 0.03, 0.8, 1.0),
                    i => catalog::color(i - 1).unwrap_or([1.0; 3]),
                };
                let px = [to8(cc[0] * lvl), to8(cc[1] * lvl), to8(cc[2] * lvl)];
                for k in &mut self.keys {
                    for p in k.chunks_exact_mut(3) {
                        p.copy_from_slice(&px);
                    }
                }
                self.drawn = true;
            }
        }
    }
}

impl Composer {
    pub fn new(def: &SceneDef, geo: Geo, h24: bool) -> Self {
        let layers = def.layers.iter().map(|l| LayerRt::new(l.clone(), geo, h24)).collect();
        Self { geo, layers, out: key_buf(&geo), silence: vec![0.0; hd::BANDS.max(crate::audio::FFT_SIZE)], t: 0.0, h24 }
    }

    /// The scene was edited: keep running layers that did not move or change source.
    pub fn sync(&mut self, def: &SceneDef, h24: bool) {
        let mut old: Vec<Option<LayerRt>> = std::mem::take(&mut self.layers).into_iter().map(Some).collect();
        let h24_changed = h24 != self.h24;
        self.h24 = h24;
        for l in &def.layers {
            let mut l = l.clone();
            clamp_rect(&mut l, &self.geo);
            let reuse = if h24_changed { None } else { old.iter_mut().find(|o| o.as_ref().is_some_and(|o| o.same_shape(&l))).and_then(Option::take) };
            match reuse {
                Some(mut rt) => {
                    rt.update(l, h24);
                    self.layers.push(rt);
                }
                None => self.layers.push(LayerRt::new(l, self.geo, h24)),
            }
        }
    }

    pub fn uses_full_hd(&self) -> bool {
        self.layers.iter().any(|l| !l.def.hidden && matches!(l.body, Body::Hd { full: true, .. }))
    }

    /// Nothing showing is fading or needs smooth motion (asked only while no music plays).
    pub fn calm(&self) -> bool {
        self.layers.iter().all(|l| {
            // `vis` settles on 0 or 1; anything between is a fade
            (l.vis == 0.0 || l.vis == 1.0)
                && (l.vis == 0.0
                    || match &l.body {
                        Body::Off | Body::Unbuilt | Body::NowPlaying { .. } | Body::Meter { .. } | Body::Solid { .. } => true,
                        Body::Saver { sv, .. } => sv.calm(),
                        Body::Image { frames, .. } => frames.len() <= 1,
                        Body::Button { flash } => *flash == 0.0,
                        Body::Text { .. } => l.opts.idx("motion") == 1,
                        Body::Hd { .. } | Body::Tiles { .. } => false,
                    })
        })
    }

    /// Draw one frame into `out`.
    pub fn render(&mut self, c: &Ctx, full_hd: &mut FullHd) {
        self.t += c.dt;
        for o in &mut self.out {
            o.fill(0);
        }
        let cols = self.geo.cols as usize;
        for l in &mut self.layers {
            let target = l.target(c.music);
            l.vis = if l.vis < 0.0 {
                target
            } else if l.vis < target {
                (l.vis + c.dt / FADE).min(target)
            } else {
                (l.vis - c.dt / FADE).max(target)
            };
            if l.vis <= 0.0 {
                l.drawn = false;
                // hidden and faded out: let its buffers go
                if l.def.hidden {
                    l.body = Body::Unbuilt;
                }
                continue;
            }
            if matches!(l.body, Body::Unbuilt) {
                l.body = LayerRt::build(&l.def, &l.opts, l.geo, self.geo);
            }
            l.step(c, self.t, &self.silence, full_hd);
            let a = (l.def.opacity.clamp(0.0, 1.0) * l.vis * 256.0) as u32;
            if a == 0 {
                continue;
            }
            for r in 0..l.geo.rows as usize {
                for cc in 0..l.geo.cols as usize {
                    let src = &l.keys[r * l.geo.cols as usize + cc];
                    let dst = &mut self.out[(l.def.y as usize + r) * cols + l.def.x as usize + cc];
                    blend(dst, src, l.def.blend, a);
                }
            }
        }
    }

    /// Deck keys owned by a showing button layer, with the layer index (topmost wins).
    pub fn buttons(&self) -> Vec<(usize, usize)> {
        let cols = self.geo.cols as usize;
        let mut out = Vec::new();
        for (i, l) in self.layers.iter().enumerate() {
            if !matches!(l.body, Body::Button { .. }) || l.vis < 0.5 {
                continue;
            }
            for r in l.def.y..l.def.y + l.def.h {
                for c in l.def.x..l.def.x + l.def.w {
                    let k = r as usize * cols + c as usize;
                    out.retain(|&(kk, _)| kk != k);
                    out.push((k, i));
                }
            }
        }
        out.sort();
        out
    }

    /// The button at deck key `key` was pressed: flash it and return its action index.
    pub fn press(&mut self, key: usize) -> Option<usize> {
        let (_, li) = self.buttons().into_iter().find(|&(k, _)| k == key)?;
        let l = &mut self.layers[li];
        if let Body::Button { flash } = &mut l.body {
            *flash = 1.0;
        }
        Some(l.opts.idx("action"))
    }
}

// ---------- pixels ----------

fn to8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn hsv(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h = h.rem_euclid(1.0) * 6.0;
    let i = h as i32;
    let f = h - i as f32;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match i {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// Blend `src` onto `dst` (same size), `a` = opacity 0..=256.
fn blend(dst: &mut [u8], src: &[u8], mode: u8, a: u32) {
    let na = 256 - a.min(256);
    match mode {
        1 => {
            for (d, &s) in dst.iter_mut().zip(src) {
                *d = (*d as u32 + (s as u32 * a >> 8)).min(255) as u8;
            }
        }
        2 => {
            for (d, &s) in dst.iter_mut().zip(src) {
                let s = s as u32 * a >> 8;
                *d = (*d as u32 + s * (255 - *d as u32) / 255) as u8;
            }
        }
        3 => {
            for (d, &s) in dst.iter_mut().zip(src) {
                *d = (*d as u32 * (na + (s as u32 * a >> 8)) >> 8) as u8;
            }
        }
        4 => {
            for (d, &s) in dst.iter_mut().zip(src) {
                let s = s as u32;
                let m = (*d as u32).max(s);
                *d = ((*d as u32 * na + m * a) >> 8) as u8;
            }
        }
        _ => {
            if a >= 256 {
                dst.copy_from_slice(src);
            } else {
                for (d, &s) in dst.iter_mut().zip(src) {
                    *d = ((*d as u32 * na + s as u32 * a) >> 8) as u8;
                }
            }
        }
    }
}

/// Fill key buffers (180° flipped) from a key-space function (gaps removed), RGB 0..1.
fn paint(keys: &mut [Vec<u8>], g: &Geo, mut f: impl FnMut(f32, f32) -> [f32; 3]) {
    let k = g.key as usize;
    for r in 0..g.rows as usize {
        for c in 0..g.cols as usize {
            let buf = &mut keys[r * g.cols as usize + c];
            for py in 0..k {
                for px in 0..k {
                    let v = f((c * k + px) as f32 + 0.5, (r * k + py) as f32 + 0.5);
                    let o = ((k - 1 - py) * k + (k - 1 - px)) * 3;
                    buf[o] = to8(v[0]);
                    buf[o + 1] = to8(v[1]);
                    buf[o + 2] = to8(v[2]);
                }
            }
        }
    }
}

/// "Key gaps" option: 0 skip them (key space), 0.5 half, 1 the real bezel width.
fn gap_frac(o: &Opts) -> f32 {
    o.idx("gaps") as f32 * 0.5
}

/// Gap in pixels for a fraction of the real bezel.
fn gap_px(g: &Geo, frac: f32) -> u32 {
    (g.gap as f32 * frac).round() as u32
}

/// Picture laid out with `gap` px between keys -> flipped key buffers (what falls in a gap is lost).
fn picture_keys(px: &RgbImage, g: &Geo, gap: u32) -> Vec<Vec<u8>> {
    let k = g.key as usize;
    let cell = k + gap as usize;
    let mut keys = key_buf(g);
    for r in 0..g.rows as usize {
        for c in 0..g.cols as usize {
            let buf = &mut keys[r * g.cols as usize + c];
            for py in 0..k {
                for pxx in 0..k {
                    let p = px.get_pixel((c * cell + pxx) as u32, (r * cell + py) as u32).0;
                    let o = ((k - 1 - py) * k + (k - 1 - pxx)) * 3;
                    buf[o..o + 3].copy_from_slice(&p);
                }
            }
        }
    }
    keys
}

/// A tile image (upright) -> flipped key buffer.
fn tile_buf(t: &RgbImage, k: usize) -> Vec<u8> {
    let mut buf = vec![0u8; k * k * 3];
    for py in 0..k {
        for px in 0..k {
            let p = t.get_pixel(px as u32, py as u32).0;
            let o = ((k - 1 - py) * k + (k - 1 - px)) * 3;
            buf[o..o + 3].copy_from_slice(&p);
        }
    }
    buf
}

/// Resize `img` to the block (keys plus `gap` px between them), filling it (crop) or fitting it (black bars).
fn fit_image(img: &RgbImage, g: &Geo, fit: usize, gap: u32) -> RgbImage {
    use image::imageops::{resize, FilterType};
    let (kw, kh) = (g.cols * g.key + (g.cols - 1) * gap, g.rows * g.key + (g.rows - 1) * gap);
    let (iw, ih) = (img.width().max(1) as f32, img.height().max(1) as f32);
    let s = if fit == 1 { (kw as f32 / iw).min(kh as f32 / ih) } else { (kw as f32 / iw).max(kh as f32 / ih) };
    let (w, h) = (((iw * s).round() as u32).max(1), ((ih * s).round() as u32).max(1));
    let r = resize(img, w, h, FilterType::Triangle);
    let mut out = RgbImage::new(kw, kh);
    let (ox, oy) = ((kw as i64 - w as i64) / 2, (kh as i64 - h as i64) / 2);
    for y in 0..kh {
        for x in 0..kw {
            let (sx, sy) = (x as i64 - ox, y as i64 - oy);
            if sx >= 0 && sy >= 0 && (sx as u32) < w && (sy as u32) < h {
                out.put_pixel(x, y, *r.get_pixel(sx as u32, sy as u32));
            }
        }
    }
    out
}

fn fit_picture(img: &RgbImage, g: &Geo, fit: usize, gap_frac: f32) -> Vec<Vec<u8>> {
    let gap = gap_px(g, gap_frac);
    picture_keys(&fit_image(img, g, fit, gap), g, gap)
}

/// Picture or animated GIF from `path`, fitted to the block: (keys, seconds) per frame.
fn load_image(path: &str, g: &Geo, fit: usize, gap: f32) -> Vec<(Vec<Vec<u8>>, f32)> {
    use image::AnimationDecoder;
    let path = path.trim().trim_matches('"');
    if path.is_empty() {
        return Vec::new();
    }
    let is_gif = path.to_ascii_lowercase().ends_with(".gif");
    if is_gif {
        if let Ok(f) = std::fs::File::open(path) {
            if let Ok(dec) = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(f)) {
                let mut out = Vec::new();
                for fr in dec.into_frames().take(400).flatten() {
                    let (n, d) = fr.delay().numer_denom_ms();
                    let secs = (n as f32 / d.max(1) as f32 / 1000.0).max(0.02);
                    let rgb = image::DynamicImage::ImageRgba8(fr.into_buffer()).to_rgb8();
                    out.push((fit_picture(&rgb, g, fit, gap), secs));
                }
                if !out.is_empty() {
                    return out;
                }
            }
        }
    }
    match image::open(path) {
        Ok(img) => vec![(fit_picture(&img.to_rgb8(), g, fit, gap), 1.0)],
        Err(e) => {
            crate::log(&format!("scene image {path}: {e}"));
            Vec::new()
        }
    }
}

/// Scale a whole-deck picture into a block, keeping its shape, centered, in key space.
fn scale_into(src: &[Vec<u8>], sg: &Geo, dst: &mut [Vec<u8>], dg: &Geo) {
    let k = sg.key as usize;
    let (sw, sh) = ((sg.cols * sg.key) as f32, (sg.rows * sg.key) as f32);
    let (dw, dh) = ((dg.cols * dg.key) as f32, (dg.rows * dg.key) as f32);
    let s = (dw / sw).min(dh / sh);
    let (ox, oy) = ((dw - sw * s) * 0.5, (dh - sh * s) * 0.5);
    let n = (1.0 / s).ceil().clamp(1.0, 4.0) as usize;
    let step = 1.0 / s / n as f32;
    let get = |x: f32, y: f32| -> [u32; 3] {
        let (xi, yi) = ((x as usize).min(k * sg.cols as usize - 1), (y as usize).min(k * sg.rows as usize - 1));
        let buf = &src[(yi / k) * sg.cols as usize + xi / k];
        let (px, py) = (xi % k, yi % k);
        let o = ((k - 1 - py) * k + (k - 1 - px)) * 3;
        [buf[o] as u32, buf[o + 1] as u32, buf[o + 2] as u32]
    };
    let nn = (n * n) as u32;
    paint(dst, dg, |kx, ky| {
        let (x0, y0) = ((kx - 0.5 - ox) / s, (ky - 0.5 - oy) / s);
        if x0 < 0.0 || y0 < 0.0 || x0 >= sw || y0 >= sh {
            return [0.0; 3];
        }
        let mut acc = [0u32; 3];
        for j in 0..n {
            for i in 0..n {
                let p = get(x0 + (i as f32 + 0.5) * step, y0 + (j as f32 + 0.5) * step);
                acc[0] += p[0];
                acc[1] += p[1];
                acc[2] += p[2];
            }
        }
        let d = 1.0 / (255.0 * nn as f32);
        [acc[0] as f32 * d, acc[1] as f32 * d, acc[2] as f32 * d]
    });
}

// ---------- text ----------

fn local() -> (u16, u16, u16, u16, u16, u16) {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut st = std::mem::zeroed::<windows_sys::Win32::Foundation::SYSTEMTIME>();
        GetLocalTime(&mut st);
        (st.wHour, st.wMinute, st.wDay, st.wMonth, st.wDayOfWeek, st.wYear)
    }
}

/// Replace {title} {artist} {time} {date} {day} {vol} with live values.
pub fn fill_text(t: &str, c: &Ctx) -> String {
    if !t.contains('{') {
        return t.to_string();
    }
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (h, m, d, mo, wd, _) = local();
    let hh = if c.h24 { h } else { (h + 11) % 12 + 1 };
    let mut s = t.to_string();
    if s.contains("{title}") {
        s = s.replace("{title}", if c.media.title.is_empty() { "-" } else { &c.media.title });
    }
    if s.contains("{artist}") {
        s = s.replace("{artist}", if c.media.artist.is_empty() { "-" } else { &c.media.artist });
    }
    s.replace("{time}", &format!("{hh:02}:{m:02}"))
        .replace("{date}", &format!("{d} {}", MONTHS[(mo as usize + 11) % 12]))
        .replace("{day}", &format!("{} {d}", DAYS[wd as usize % 7]))
        .replace("{vol}", &if c.media.muted { "MUTE".to_string() } else { format!("{}%", (c.media.volume * 100.0).round()) })
}

// ---------- button icons (signed distance in icon units, -1..1; < 0 inside) ----------

fn rbox(u: f32, v: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let (qx, qy) = (u.abs() - hw + r, v.abs() - hh + r);
    (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - r
}

/// Triangle pointing right with its tip at x1, base at x0, half height h.
fn tri_right(u: f32, v: f32, x0: f32, x1: f32, h: f32) -> f32 {
    let len = x1 - x0;
    let e = (v.abs() * len + (u - x1) * h) / (len * len + h * h).sqrt();
    e.max(x0 - u)
}

fn speaker(u: f32, v: f32) -> f32 {
    let body = rbox(u + 0.38, v, 0.14, 0.17, 0.03);
    // cone: widens to the right
    let cone = {
        let t = ((u + 0.24) / 0.3).clamp(0.0, 1.0);
        let hh = 0.17 + t * 0.25;
        (v.abs() - hh).max(-0.24 - u).max(u - 0.06)
    };
    body.min(cone)
}

fn icon(action: usize, u: f32, v: f32) -> f32 {
    let bar = |x: f32, hw: f32, hh: f32| rbox(u - x, v, hw, hh, 0.03);
    match action {
        0 => tri_right(u, v, -0.55, 0.05, 0.4).min(bar(0.28, 0.07, 0.38)).min(bar(0.5, 0.07, 0.38)),
        1 => tri_right(u, v, -0.5, 0.25, 0.4).min(bar(0.38, 0.07, 0.4)),
        2 => tri_right(-u, v, -0.5, 0.25, 0.4).min(rbox(u + 0.38, v, 0.07, 0.4, 0.03)),
        3 => {
            let s = speaker(u + 0.12, v);
            let (a, b) = (u - 0.42, v);
            let x = ((a + b).abs().min((a - b).abs()) / std::f32::consts::SQRT_2 - 0.045).max(a.abs().max(b.abs()) - 0.2);
            s.min(x)
        }
        4 | 5 => {
            let s = speaker(u + 0.12, v);
            let h = rbox(u - 0.42, v, 0.2, 0.05, 0.02);
            let plus = if action == 4 { h.min(rbox(u - 0.42, v, 0.05, 0.2, 0.02)) } else { h };
            s.min(plus)
        }
        6 => {
            // two stacked cards
            let back = rbox(u - 0.12, v + 0.12, 0.38, 0.28, 0.06);
            let front = rbox(u + 0.1, v - 0.12, 0.38, 0.28, 0.06);
            let back_ring = back.abs() - 0.05;
            back_ring.max(-front + 0.06).min(front)
        }
        _ => {
            // power: open ring and a bar
            let r = (u * u + v * v).sqrt();
            let ring = ((r - 0.45).abs() - 0.07).max(if v < 0.0 && u.abs() < 0.2 { 1.0 } else { -1.0 });
            ring.min(rbox(u, v + 0.3, 0.07, 0.3, 0.03))
        }
    }
}

#[test]
fn hidden_layers_are_built_only_while_showing() {
    let mut def = crate::settings::SceneDef { name: "t".into(), layers: vec![Layer::new("ss-fire", 0, 0, 8, 4)] };
    def.layers[0].hidden = true;
    let geo = Geo::new(96, 4, 8);
    let mut comp = Composer::new(&def, geo, true);
    let media = MediaView::default();
    let (levels, samples) = (vec![0.0; hd::BANDS], vec![0.0; crate::audio::FFT_SIZE]);
    let c = Ctx { levels: &levels, samples: &samples, dt: 0.6, music: false, media: &media, h24: true };
    let frame = |comp: &mut Composer| comp.render(&c, &mut |_, _, _| {});
    frame(&mut comp);
    assert!(matches!(comp.layers[0].body, Body::Unbuilt));
    for hidden in [false, true] {
        def.layers[0].hidden = hidden;
        comp.sync(&def, true);
        frame(&mut comp);
        assert_eq!(matches!(comp.layers[0].body, Body::Unbuilt), hidden);
    }
}

#[test]
fn clock_scene_releases_full_hd_renderer() {
    let mut def = crate::settings::starter_scenes().remove(0);
    let mut comp = Composer::new(&def, Geo::new(96, 4, 8), true);
    assert!(comp.uses_full_hd());
    def.layers[0].hidden = true;
    comp.sync(&def, true);
    assert!(!comp.uses_full_hd());
    def.layers = vec![Layer::new("cv-clock", 0, 0, 8, 4)];
    comp.sync(&def, true);
    assert!(!comp.uses_full_hd());
}

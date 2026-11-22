//! Live animated mock-ups of the deck for the settings window: one big preview plus small card
//! thumbnails. Uses the same renderers as the real deck, fed by real audio (or synthetic music when
//! nothing plays). Only runs while the settings window shows it.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use image::RgbImage;

use crate::audio::Capture;
use crate::bench::Input;
use crate::catalog::{self, Opts};
use crate::effects::{self, Effect};
use crate::hd::{self, CpuRenderer, FrameData, Geo};
use crate::saver::Saver;
use crate::scene::{Composer, Ctx, MediaView};
use crate::overlay::Overlay;
use crate::settings::{PopupOpts, SceneDef};
use std::sync::Arc;

const GAP: [u8; 3] = [14, 14, 17];
/// Thumbnails are the deck scaled down by this factor.
const THUMB_DIV: u32 = 4;
/// At most this many thumbnails are redrawn per frame, each at most every THUMB_EVERY.
const THUMBS_PER_FRAME: usize = 2;
const THUMB_EVERY: Duration = Duration::from_millis(90);

enum Kind {
    Off,
    Tiles { fx: Box<dyn Effect>, tiles: Vec<RgbImage>, idx: Vec<usize>, levels: Vec<f32> },
    Hd(usize, Box<FrameData>),
    Saver(Box<Saver>),
}

/// One running effect: renders into per-key buffers (or tiles).
struct Live {
    id: String,
    opts: Opts,
    kind: Kind,
    keys: Vec<Vec<u8>>,
    last: Instant,
}

impl Live {
    fn new(geo: Geo) -> Self {
        let n = (geo.rows * geo.cols) as usize;
        Live { id: String::new(), opts: Opts::default(), kind: Kind::Off, keys: vec![vec![0u8; (geo.key * geo.key * 3) as usize]; n], last: Instant::now() }
    }

    /// Switch to `id` (rebuilds) or apply new options (live). Returns true when rebuilt.
    fn set(&mut self, geo: Geo, id: &str, opts: &Opts) -> bool {
        if self.id == id {
            if self.opts != *opts {
                self.opts = opts.clone();
                match &mut self.kind {
                    Kind::Saver(s) => s.set_opts(opts),
                    Kind::Hd(_, fd) => fd.opts = opts.clone(),
                    _ => {}
                }
            }
            return false;
        }
        self.id = id.to_string();
        self.opts = opts.clone();
        let (rows, cols) = (geo.rows as usize, geo.cols as usize);
        self.kind = if catalog::is_canvas(id) {
            Saver::new(id, geo, opts).map_or(Kind::Off, |s| Kind::Saver(Box::new(s)))
        } else if let Some(i) = hd::EFFECTS.iter().position(|(e, _, _)| *e == id) {
            let mut fd = FrameData::new(&geo);
            fd.opts = opts.clone();
            Kind::Hd(i, Box::new(fd))
        } else if let Some(fx) = effects::create(id, rows, cols) {
            let k = geo.key;
            let tiles = fx.tiles(k, k, rows);
            let levels = vec![0.0; fx.bands(rows, cols)];
            Kind::Tiles { fx, tiles, idx: vec![0; rows * cols], levels }
        } else {
            Kind::Off
        };
        self.last = Instant::now();
        true
    }

    /// Advance one frame. Returns true when `keys` (180° flipped key buffers) changed;
    /// tile effects are drawn with `tile_px(key, x, y)` instead, via `draw_tiles`.
    fn step(&mut self, input: &Input, cpu: &mut Option<CpuRenderer>, geo: Geo) -> bool {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.2);
        self.last = now;
        let (rows, cols) = (geo.rows as usize, geo.cols as usize);
        match &mut self.kind {
            Kind::Off => false,
            Kind::Tiles { fx, idx, levels, .. } => {
                let n = levels.len();
                for (i, l) in levels.iter_mut().enumerate() {
                    let (a, b) = (i * hd::BANDS / n, ((i + 1) * hd::BANDS / n).max(i * hd::BANDS / n + 1));
                    *l = input.levels[a..b].iter().fold(0.0f32, |m, &v| m.max(v));
                }
                fx.render(levels, dt, rows, cols, idx);
                false
            }
            Kind::Hd(fx, fd) => {
                fd.update(&input.levels, &input.samples, dt);
                cpu.get_or_insert_with(|| CpuRenderer::new(geo)).render(*fx, fd, &mut self.keys);
                true
            }
            Kind::Saver(s) => {
                if s.render(dt, &input.levels) {
                    s.canvas.slice(&mut self.keys);
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Copy the current frame into an RGB image of the deck scaled down by `div` (1 = full size).
    fn draw(&self, geo: Geo, div: u32, out: &mut [u8], keys_changed: bool) {
        let (w, k) = ((geo.w / div) as usize, geo.key as usize);
        let kd = k / div as usize;
        let d = div as usize;
        match &self.kind {
            Kind::Tiles { tiles, idx, .. } => {
                for r in 0..geo.rows {
                    for c in 0..geo.cols {
                        let tile = &tiles[idx[(r * geo.cols + c) as usize]];
                        let (x0, y0) = geo.origin(r, c);
                        let (x0, y0) = (x0 as usize / d, y0 as usize / d);
                        for py in 0..kd {
                            for px in 0..kd {
                                let p = tile.get_pixel((px * d) as u32, (py * d) as u32).0;
                                let o = ((y0 + py) * w + x0 + px) * 3;
                                out[o..o + 3].copy_from_slice(&p);
                            }
                        }
                    }
                }
            }
            Kind::Hd(..) | Kind::Saver(_) if keys_changed => {
                // key buffers are rotated 180° for the device; undo that for the screen
                for r in 0..geo.rows {
                    for c in 0..geo.cols {
                        let buf = &self.keys[(r * geo.cols + c) as usize];
                        let (x0, y0) = geo.origin(r, c);
                        let (x0, y0) = (x0 as usize / d, y0 as usize / d);
                        for py in 0..kd {
                            for px in 0..kd {
                                let o = ((k - 1 - py * d) * k + (k - 1 - px * d)) * 3;
                                let dst = ((y0 + py) * w + x0 + px) * 3;
                                out[dst..dst + 3].copy_from_slice(&buf[o..o + 3]);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Blank deck image: black keys, dark gaps.
fn blank(geo: Geo, div: u32, out: &mut [u8]) {
    let w = geo.w / div;
    let cell = (geo.key + geo.gap) / div;
    let key = geo.key / div;
    for (i, p) in out.chunks_exact_mut(3).enumerate() {
        let (x, y) = (i as u32 % w, i as u32 / w);
        let in_key = x % cell < key && y % cell < key;
        p.copy_from_slice(if in_key { &[0, 0, 0] } else { &GAP });
    }
}

struct Thumb {
    live: Live,
    rgb: Vec<u8>,
    tex: Option<TextureHandle>,
    drawn: Instant,
    seen: Instant,
}

pub struct Preview {
    geo: Geo,
    main: Live,
    rgb: Vec<u8>,
    input: Input,
    _capture: Option<Capture>,
    device: Option<String>,
    cpu: Option<CpuRenderer>,
    tex: Option<TextureHandle>,
    thumbs: HashMap<String, Thumb>,
    thumb_budget: usize,
    /// Scene editor: the running scene and the definition it was last synced to.
    scene: Option<(Composer, SceneDef, bool)>,
    scene_rgb: Vec<u8>,
    scene_tex: Option<TextureHandle>,
    scene_last: Instant,
    media: Option<crate::media::Media>,
    /// Pop-ups tab: overlay on top of the current visualizer, which one runs, time since it started.
    pop: Option<Overlay>,
    pop_rgb: Vec<u8>,
    pop_tex: Option<TextureHandle>,
    pop_last: Option<u8>,
    pop_t: f32,
    pop_idle: f32,
    pop_art: Option<Arc<RgbImage>>,
    meter_last: Instant,
}

/// Made-up cover for the Now Playing preview when nothing plays.
fn demo_cover() -> RgbImage {
    RgbImage::from_fn(240, 240, |x, y| {
        let (u, v) = (x as f32 / 240.0, y as f32 / 240.0);
        let d = ((u - 0.5).powi(2) + (v - 0.55).powi(2)).sqrt();
        let sun = (1.0 - ((d - 0.22) / 0.015).clamp(0.0, 1.0)) * if ((v * 30.0) as u32 % 3 == 0) && v > 0.55 { 0.0 } else { 1.0 };
        let r = 40.0 + 180.0 * v + 35.0 * sun;
        let g = 20.0 + 60.0 * (1.0 - v) + 150.0 * sun;
        let b = 110.0 + 80.0 * (1.0 - v) - 60.0 * sun;
        image::Rgb([r.min(255.0) as u8, g.min(255.0) as u8, b.clamp(0.0, 255.0) as u8])
    })
}

impl Preview {
    pub fn new(device: Option<String>, range_db: f32) -> Self {
        let geo = Geo::new(96, 4, 8);
        let (input, capture) = Input::new(device.as_deref(), range_db);
        Preview {
            geo,
            main: Live::new(geo),
            rgb: vec![0u8; (geo.w * geo.h * 3) as usize],
            input,
            _capture: capture,
            device,
            cpu: None,
            tex: None,
            thumbs: HashMap::new(),
            thumb_budget: 0,
            scene: None,
            scene_rgb: vec![0u8; (geo.w * geo.h * 3) as usize],
            scene_tex: None,
            scene_last: Instant::now(),
            media: None,
            pop: None,
            pop_rgb: vec![0u8; (geo.w * geo.h * 3) as usize],
            pop_tex: None,
            pop_last: None,
            pop_t: 0.0,
            pop_idle: 0.0,
            pop_art: None,
            meter_last: Instant::now(),
        }
    }

    /// Audio tab: (band levels from real sound only, sound heard, (device, format) when capturing).
    pub fn meter(&mut self) -> (Vec<f32>, bool, Option<(String, String)>, f32) {
        let dt = self.meter_last.elapsed().as_secs_f32().min(0.1);
        self.meter_last = Instant::now();
        let src = self.input.source;
        self.input.source = 0;
        self.input.frame(dt);
        self.input.source = src;
        let heard = self.input.heard;
        let levels = if heard { self.input.levels.clone() } else { vec![0.0; self.input.levels.len()] };
        (levels, heard, self._capture.as_ref().map(|c| (c.name.clone(), c.format.clone())), self.input.peak_db())
    }

    /// Audio device or sensitivity changed in the settings.
    pub fn audio(&mut self, device: &Option<String>, range_db: f32) {
        self.input.range_db = range_db;
        if *device != self.device {
            self._capture = None;
            let source = self.input.source;
            let (mut input, capture) = Input::new(device.as_deref(), range_db);
            input.range_db = range_db;
            input.source = source;
            self.input = input;
            self._capture = capture;
            self.device = device.clone();
        }
    }

    /// What drives the previews: 0 live music (demo beat while silent), 1 demo beat, 2 quiet.
    pub fn set_source(&mut self, source: u8) {
        self.input.source = source;
    }

    /// Renders one frame of `id` and draws it `width` wide. Call once per frame, before any `thumb`.
    pub fn show(&mut self, ui: &mut egui::Ui, id: &str, opts: &Opts, width: f32) {
        let g = self.geo;
        if self.main.set(g, id, opts) {
            blank(g, 1, &mut self.rgb); // start from a blank canvas so the gaps and "off" look right
        }
        self.input.frame((self.main.last.elapsed().as_secs_f32()).min(0.1));
        let changed = self.main.step(&self.input, &mut self.cpu, g);
        self.main.draw(g, 1, &mut self.rgb, changed);
        let img = ColorImage::from_rgb([g.w as usize, g.h as usize], &self.rgb);
        match &mut self.tex {
            Some(t) => t.set(img, TextureOptions::LINEAR),
            None => self.tex = Some(ui.ctx().load_texture("deck-preview", img, TextureOptions::LINEAR)),
        }
        let tex = self.tex.as_ref().unwrap();
        let h = width * g.h as f32 / g.w as f32;
        egui::Frame::new().fill(Color32::from_rgb(14, 14, 17)).corner_radius(14).inner_margin(12).show(ui, |ui| {
            ui.add(egui::Image::from_texture(egui::load::SizedTexture::from_handle(tex)).fit_to_exact_size(egui::vec2(width - 24.0, h - 24.0 * h / width)));
        });
        self.thumb_budget = THUMBS_PER_FRAME;
        // forget thumbnails that were not shown for a while (other tab)
        self.thumbs.retain(|_, t| t.seen.elapsed() < Duration::from_secs(2));
    }

    /// Render one frame of a scene and paint it into `rect` (the caller handles clicks and drags).
    pub fn scene(&mut self, ui: &egui::Ui, def: &SceneDef, h24: bool, rect: egui::Rect) {
        let g = self.geo;
        match &mut self.scene {
            Some((c, d, h)) if d.name == def.name => {
                if d != def || *h != h24 {
                    c.sync(def, h24);
                    *d = def.clone();
                    *h = h24;
                }
            }
            _ => self.scene = Some((Composer::new(def, g, h24), def.clone(), h24)),
        }
        let media = self.media.get_or_insert_with(crate::media::start);
        let mv = MediaView::from(&media.lock().unwrap());
        let dt = self.scene_last.elapsed().as_secs_f32().min(0.1);
        self.scene_last = Instant::now();
        self.input.frame(dt);
        let music = self.input.levels.iter().any(|&l| l > 0.02);
        let (comp, _, _) = self.scene.as_mut().unwrap();
        let c = Ctx { levels: &self.input.levels, samples: &self.input.samples, dt, music, media: &mv, h24 };
        let cpu = self.cpu.get_or_insert_with(|| CpuRenderer::new(g));
        comp.render(&c, &mut |fx, fd, keys| cpu.render(fx, fd, keys));
        // unflip the keys into the deck picture (gaps stay dark)
        blank(g, 1, &mut self.scene_rgb);
        let (w, k) = (g.w as usize, g.key as usize);
        for r in 0..g.rows {
            for cc in 0..g.cols {
                let buf = &comp.out[(r * g.cols + cc) as usize];
                let (x0, y0) = g.origin(r, cc);
                for py in 0..k {
                    let row = (y0 as usize + py) * w + x0 as usize;
                    for px in 0..k {
                        let o = ((k - 1 - py) * k + (k - 1 - px)) * 3;
                        let d = (row + px) * 3;
                        self.scene_rgb[d..d + 3].copy_from_slice(&buf[o..o + 3]);
                    }
                }
            }
        }
        let img = ColorImage::from_rgb([g.w as usize, g.h as usize], &self.scene_rgb);
        match &mut self.scene_tex {
            Some(t) => t.set(img, TextureOptions::LINEAR),
            None => self.scene_tex = Some(ui.ctx().load_texture("scene-preview", img, TextureOptions::LINEAR)),
        }
        let tex = self.scene_tex.as_ref().unwrap();
        ui.painter().rect_filled(rect.expand(12.0), 14.0, Color32::from_rgb(14, 14, 17));
        ui.painter().image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
    }

    /// The visualizer `id` with the pop-ups drawn on top, `width` wide. `trigger` starts one
    /// (0 volume, 1 now playing); with `repeat` the last one restarts a second after it ends.
    pub fn popups(&mut self, ui: &mut egui::Ui, id: &str, opts: &Opts, cfg: &PopupOpts, width: f32, trigger: Option<u8>, repeat: bool) {
        let g = self.geo;
        if self.main.set(g, id, opts) {
            blank(g, 1, &mut self.rgb);
        }
        let dt = self.main.last.elapsed().as_secs_f32().min(0.1);
        self.input.frame(dt);
        let changed = self.main.step(&self.input, &mut self.cpu, g);
        self.main.draw(g, 1, &mut self.rgb, changed);

        let mut start = trigger;
        let ov = self.pop.get_or_insert_with(|| Overlay::new(g));
        ov.cfg = cfg.clone();
        if ov.active() {
            self.pop_idle = 0.0;
        } else {
            self.pop_idle += dt;
            if repeat && start.is_none() && self.pop_idle > 1.0 {
                start = self.pop_last;
            }
        }
        if let Some(k) = start {
            ov.clear();
            self.pop_last = Some(k);
            self.pop_t = 0.0;
            self.pop_idle = 0.0;
            if k == 1 {
                let media = self.media.get_or_insert_with(crate::media::start);
                let mv = MediaView::from(&media.lock().unwrap());
                if mv.title.is_empty() {
                    let art = self.pop_art.get_or_insert_with(|| Arc::new(demo_cover())).clone();
                    ov.now_playing("Song title goes here", "Artist name", Some(&art));
                } else {
                    ov.now_playing(&mv.title, &mv.artist, mv.art.as_ref());
                }
            }
        }
        self.pop_t += dt;
        if self.pop_last == Some(0) && self.pop_t < 0.9 {
            // pretend the volume is being turned up
            let e = self.pop_t / 0.9;
            ov.volume(0.3 + 0.4 * e * e * (3.0 - 2.0 * e), false);
        }
        ov.step(dt);

        self.pop_rgb.copy_from_slice(&self.rgb);
        if ov.active() {
            // through the device's flipped key buffers so it matches the deck exactly
            let (w, k) = (g.w as usize, g.key as usize);
            let mut keys = std::mem::take(&mut ov.keys);
            for r in 0..g.rows {
                for c in 0..g.cols {
                    let buf = &mut keys[(r * g.cols + c) as usize];
                    let (x0, y0) = g.origin(r, c);
                    for py in 0..k {
                        for px in 0..k {
                            let o = ((k - 1 - py) * k + (k - 1 - px)) * 3;
                            let s = ((y0 as usize + py) * w + x0 as usize + px) * 3;
                            buf[o..o + 3].copy_from_slice(&self.pop_rgb[s..s + 3]);
                        }
                    }
                }
            }
            ov.apply(&mut keys);
            for r in 0..g.rows {
                for c in 0..g.cols {
                    let buf = &keys[(r * g.cols + c) as usize];
                    let (x0, y0) = g.origin(r, c);
                    for py in 0..k {
                        for px in 0..k {
                            let o = ((k - 1 - py) * k + (k - 1 - px)) * 3;
                            let s = ((y0 as usize + py) * w + x0 as usize + px) * 3;
                            self.pop_rgb[s..s + 3].copy_from_slice(&buf[o..o + 3]);
                        }
                    }
                }
            }
            ov.keys = keys;
        }
        let img = ColorImage::from_rgb([g.w as usize, g.h as usize], &self.pop_rgb);
        match &mut self.pop_tex {
            Some(t) => t.set(img, TextureOptions::LINEAR),
            None => self.pop_tex = Some(ui.ctx().load_texture("pop-preview", img, TextureOptions::LINEAR)),
        }
        let tex = self.pop_tex.as_ref().unwrap();
        let h = width * g.h as f32 / g.w as f32;
        egui::Frame::new().fill(Color32::from_rgb(14, 14, 17)).corner_radius(14).inner_margin(12).show(ui, |ui| {
            ui.add(egui::Image::from_texture(egui::load::SizedTexture::from_handle(tex)).fit_to_exact_size(egui::vec2(width - 24.0, h - 24.0 * h / width)));
        });
    }

    /// Deck geometry (for mapping editor clicks to keys).
    pub fn geo(&self) -> Geo {
        self.geo
    }

    /// Small live picture of `id` for its card, `width` wide. Redrawn a few times per second, round robin.
    pub fn thumb(&mut self, ui: &mut egui::Ui, id: &str, opts: &Opts, width: f32) {
        let g = self.geo;
        let (tw, th) = ((g.w / THUMB_DIV) as usize, (g.h / THUMB_DIV) as usize);
        let t = self.thumbs.entry(id.to_string()).or_insert_with(|| {
            let mut rgb = vec![0u8; tw * th * 3];
            blank(g, THUMB_DIV, &mut rgb);
            Thumb { live: Live::new(g), rgb, tex: None, drawn: Instant::now() - THUMB_EVERY * 10, seen: Instant::now() }
        });
        t.seen = Instant::now();
        if t.live.set(g, id, opts) {
            blank(g, THUMB_DIV, &mut t.rgb);
        }
        if (self.thumb_budget > 0 && t.drawn.elapsed() >= THUMB_EVERY) || t.tex.is_none() {
            self.thumb_budget = self.thumb_budget.saturating_sub(1);
            t.drawn = Instant::now();
            let changed = t.live.step(&self.input, &mut self.cpu, g);
            t.live.draw(g, THUMB_DIV, &mut t.rgb, changed);
            let img = ColorImage::from_rgb([tw, th], &t.rgb);
            match &mut t.tex {
                Some(x) => x.set(img, TextureOptions::LINEAR),
                None => t.tex = Some(ui.ctx().load_texture(format!("thumb-{id}"), img, TextureOptions::LINEAR)),
            }
        }
        let tex = t.tex.as_ref().unwrap();
        ui.add(egui::Image::from_texture(egui::load::SizedTexture::from_handle(tex)).fit_to_exact_size(egui::vec2(width, width * th as f32 / tw as f32)).corner_radius(4));
    }
}

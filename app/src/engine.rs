//! Deck loop: watches presses, takes over after idle, draws visualizer/screensaver, hands the deck back on press.
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use elgato_streamdeck::images::convert_image_with_format;
use elgato_streamdeck::info::Kind;
use elgato_streamdeck::{list_devices, new_hidapi, StreamDeck, StreamDeckInput};
use image::DynamicImage;

use crate::away;
use crate::audio::{self, Analyzer, Capture, Ring, FFT_SIZE};
use crate::catalog::{self, Opts};
use crate::effects::{self, Effect};
use crate::gpu::Gpu;
use crate::saver::Saver;
use crate::hd::{self, CpuRenderer, FrameData, Geo, KeyEncoder};
use crate::log;
use crate::media::{self, Media};
use crate::overlay::Overlay;
use crate::scene::{self, Composer, MediaView};
use crate::settings::{Settings, Shared};

const PLUGIN_ADDR: &str = "127.0.0.1:39517";

/// Frame rate while quiet and nothing on the deck needs smooth motion.
const CALM_FPS: u32 = 5;

/// Fire-and-forget GET to the companion plugin.
pub fn plugin(path: &str) {
    let addr: SocketAddr = PLUGIN_ADDR.parse().unwrap();
    match TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        Ok(mut s) => {
            let _ = s.write_all(format!("GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n").as_bytes());
        }
        Err(e) => log(&format!("plugin {path} failed: {e}")),
    }
}

fn plugin_alive() -> bool {
    TcpStream::connect_timeout(&PLUGIN_ADDR.parse().unwrap(), Duration::from_millis(300)).is_ok()
}

pub fn connect() -> Option<StreamDeck> {
    let hid = new_hidapi().ok()?;
    let (kind, serial) = list_devices(&hid).into_iter().find(|(k, _)| matches!(k, Kind::Xl | Kind::XlV2))?;
    StreamDeck::connect(&hid, kind, &serial).ok()
}

/// What gets drawn: a tile effect (pre-encoded images, picks indices) or an HD canvas effect.
enum Vis {
    Tiles { effect: Box<dyn Effect>, tiles: Vec<Vec<u8>>, idx: Vec<usize> },
    Hd { fx: usize, fd: FrameData, keys: Vec<Vec<u8>>, enc: KeyEncoder },
    Canvas { saver: Saver, keys: Vec<Vec<u8>>, enc: KeyEncoder },
    /// Layered scene (see `scene.rs`).
    Scene { comp: Box<Composer>, enc: KeyEncoder },
}

/// Per-frame inputs that only scenes use.
struct SceneIn {
    music: bool,
    media: MediaView,
    h24: bool,
}

impl Vis {
    fn bands(&self, rows: usize, cols: usize) -> usize {
        match self {
            Vis::Tiles { effect, .. } => effect.bands(rows, cols),
            Vis::Hd { .. } | Vis::Canvas { .. } | Vis::Scene { .. } => hd::BANDS,
        }
    }
    fn is_hd(&self) -> bool {
        matches!(self, Vis::Hd { .. } | Vis::Scene { .. })
    }
    fn comp(&mut self) -> Option<&mut Composer> {
        match self {
            Vis::Scene { comp, .. } => Some(comp),
            _ => None,
        }
    }
    /// Looks the same at `CALM_FPS` in silence.
    fn calm(&self) -> bool {
        match self {
            Vis::Canvas { saver, .. } => saver.calm(),
            Vis::Scene { comp, .. } => comp.calm(),
            Vis::Tiles { .. } | Vis::Hd { .. } => false,
        }
    }
    fn is_tiles(&self) -> bool {
        matches!(self, Vis::Tiles { .. })
    }
    fn saver(&mut self) -> Option<&mut Saver> {
        match self {
            Vis::Canvas { saver, .. } => Some(saver),
            _ => None,
        }
    }
    /// Apply new option values without rebuilding.
    fn set_opts(&mut self, opts: &Opts) {
        match self {
            Vis::Tiles { .. } => {}
            Vis::Hd { fd, .. } => fd.opts = opts.clone(),
            Vis::Canvas { saver, .. } => saver.set_opts(opts),
            Vis::Scene { .. } => {}
        }
    }
}

/// The scene picked in the settings, or else the plain visualizer.
fn build_main(kind: Kind, cfg: &Settings) -> Vis {
    if let Some(def) = cfg.active_scene() {
        let n = kind.row_count() as usize * kind.column_count() as usize;
        return Vis::Scene { comp: Box::new(Composer::new(def, geo(kind), cfg.clock_24h)), enc: KeyEncoder::new(n) };
    }
    build_vis(kind, &cfg.effect, cfg).expect("visualizer")
}

/// Press a media key (play/pause, next, volume...) for a scene button.
fn media_key(vk: u16) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP};
    let key = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
    let inputs = [key(0), key(KEYEVENTF_KEYUP)];
    unsafe {
        SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

/// Next scene after `current` (wraps).
pub fn next_scene(s: &Settings) -> String {
    if s.scenes.is_empty() {
        return String::new();
    }
    let i = s.scenes.iter().position(|x| x.name == s.scene).map_or(0, |i| (i + 1) % s.scenes.len());
    s.scenes[i].name.clone()
}

fn geo(kind: Kind) -> Geo {
    Geo::new(kind.key_image_format().size.0 as u32, kind.row_count() as u32, kind.column_count() as u32)
}

/// `None` when the id is "off".
fn build_vis(kind: Kind, id: &str, cfg: &Settings) -> Option<Vis> {
    let fmt = kind.key_image_format();
    let (rows, cols) = (kind.row_count() as usize, kind.column_count() as usize);
    if catalog::is_canvas(id) {
        let g = geo(kind);
        let n = rows * cols;
        let saver = Saver::new(id, g, &cfg.opts_for(id))?;
        return Some(Vis::Canvas { saver, keys: vec![vec![0; (g.key * g.key * 3) as usize]; n], enc: KeyEncoder::new(n) });
    }
    if let Some(fx) = hd::EFFECTS.iter().position(|(i, _, _)| *i == id) {
        let g = geo(kind);
        let n = rows * cols;
        let mut fd = FrameData::new(&g);
        fd.opts = cfg.opts_for(id);
        return Some(Vis::Hd { fx, fd, keys: vec![vec![0; (g.key * g.key * 3) as usize]; n], enc: KeyEncoder::new(n) });
    }
    let effect = effects::create(id, rows, cols)?;
    let tiles = effect
        .tiles(fmt.size.0 as u32, fmt.size.1 as u32, rows)
        .into_iter()
        .map(|img| convert_image_with_format(fmt, DynamicImage::ImageRgb8(img)).expect("encode tile"))
        .collect();
    Some(Vis::Tiles { effect, tiles, idx: vec![0; rows * cols] })
}

/// Per-stage frame timing (ms), logged while pop-ups run. Temporary, for the pop-up FPS hunt.
#[derive(Default)]
struct Perf {
    n: u32,
    render: f64,
    render_max: f64,
    pop: f64,
    pop_max: f64,
    enc: f64,
    enc_max: f64,
    write: f64,
    write_max: f64,
    sent: u32,
    pop_frames: u32,
}

thread_local! {
    static PERF: std::cell::RefCell<Perf> = std::cell::RefCell::new(Perf::default());
}

fn perf_add(f: impl FnOnce(&mut Perf)) {
    PERF.with(|p| f(&mut p.borrow_mut()));
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// HD renderers, created on first use. GPU only when enabled; dropped (RAM freed) when turned off.
struct Renderers {
    geo: Geo,
    cpu: Option<CpuRenderer>,
    gpu: Option<Gpu>,
    gpu_failed: bool,
    /// Encoder for overlays drawn over tile effects (which have no pixel buffers).
    tile_enc: KeyEncoder,
}

impl Renderers {
    fn render(&mut self, use_gpu: bool, fx: usize, fd: &FrameData, keys: &mut [Vec<u8>]) {
        if !use_gpu {
            self.gpu = None;
            self.gpu_failed = false;
        } else if self.gpu.is_none() && !self.gpu_failed {
            match Gpu::new(self.geo) {
                Ok(g) => {
                    log(&format!("gpu: {}", g.adapter_name));
                    self.gpu = Some(g);
                }
                Err(e) => {
                    log(&format!("gpu init failed ({e}), using CPU"));
                    self.gpu_failed = true;
                }
            }
        }
        if let Some(g) = self.gpu.as_mut() {
            match g.render(fx, fd, keys) {
                Ok(()) => return,
                Err(e) => {
                    log(&format!("gpu render failed ({e}), using CPU"));
                    self.gpu = None;
                    self.gpu_failed = true;
                }
            }
        }
        self.cpu.get_or_insert_with(|| CpuRenderer::new(self.geo)).render(fx, fd, keys);
    }
}

/// Draw one frame. `full` = resend every key (HD skips unchanged keys otherwise).
/// Pop-ups in `ov` are drawn on top (over black for tile effects).
#[allow(clippy::too_many_arguments)]
fn draw(deck: &StreamDeck, vis: &mut Vis, levels: &[f32], samples: &[f32], dt: f32, full: bool, r: &mut Renderers, use_gpu: bool, ov: &mut Overlay, si: &SceneIn) -> Result<(), String> {
    let e = |e: elgato_streamdeck::StreamDeckError| format!("{e:?}");
    let (rows, cols) = (r.geo.rows as usize, r.geo.cols as usize);
    let pop = ov.active();
    match vis {
        Vis::Tiles { effect, tiles, idx } => {
            effect.render(levels, dt, rows, cols, idx);
            if pop {
                ov.keys.iter_mut().for_each(|k| k.fill(0));
                let mut keys = std::mem::take(&mut ov.keys);
                ov.apply(&mut keys);
                r.tile_enc.reset();
                r.tile_enc.encode(&keys, r.geo.key);
                ov.keys = keys;
                for (key, jpg) in &r.tile_enc.out {
                    deck.write_image(*key, jpg).map_err(e)?;
                }
            } else {
                for (key, &tile) in idx.iter().enumerate() {
                    deck.write_image(key as u8, &tiles[tile]).map_err(e)?;
                }
            }
        }
        Vis::Hd { fx, fd, keys, enc } => {
            let t = Instant::now();
            fd.update(levels, samples, dt);
            r.render(use_gpu, *fx, fd, keys);
            let (tr, t) = (ms(t), Instant::now());
            if pop {
                ov.apply(keys);
            }
            let (tp, t) = (ms(t), Instant::now());
            if full {
                enc.reset();
            }
            enc.encode(keys, r.geo.key);
            let (te, t) = (ms(t), Instant::now());
            for (key, jpg) in &enc.out {
                deck.write_image(*key, jpg).map_err(e)?;
            }
            deck.flush().map_err(e)?;
            perf_frame(tr, tp, te, ms(t), enc.out.len(), pop);
            return Ok(());
        }
        Vis::Scene { comp, enc, .. } => {
            let c = scene::Ctx { levels, samples, dt, music: si.music, media: &si.media, h24: si.h24 };
            let key = r.geo.key;
            let t = Instant::now();
            comp.render(&c, &mut |fx, fd, keys| r.render(use_gpu, fx, fd, keys));
            let (tr, t) = (ms(t), Instant::now());
            if pop {
                ov.apply(&mut comp.out);
            }
            let (tp, t) = (ms(t), Instant::now());
            if full {
                enc.reset();
            }
            enc.encode(&comp.out, key);
            let (te, t) = (ms(t), Instant::now());
            for (k, jpg) in &enc.out {
                deck.write_image(*k, jpg).map_err(e)?;
            }
            deck.flush().map_err(e)?;
            perf_frame(tr, tp, te, ms(t), enc.out.len(), pop);
            return Ok(());
        }
        Vis::Canvas { saver, keys, enc } => {
            let changed = saver.render(dt, levels);
            if !changed && !full && !pop {
                return Ok(());
            }
            saver.canvas.slice(keys);
            let t = Instant::now();
            if pop {
                ov.apply(keys);
            }
            let (tp, t) = (ms(t), Instant::now());
            if full {
                enc.reset();
            }
            enc.encode(keys, r.geo.key);
            let (te, t) = (ms(t), Instant::now());
            for (key, jpg) in &enc.out {
                deck.write_image(*key, jpg).map_err(e)?;
            }
            deck.flush().map_err(e)?;
            perf_frame(0.0, tp, te, ms(t), enc.out.len(), pop);
            return Ok(());
        }
    }
    deck.flush().map_err(e)
}

fn perf_frame(r: f64, p: f64, e: f64, w: f64, sent: usize, pop: bool) {
    perf_add(|s| {
        s.n += 1;
        s.render += r;
        s.render_max = s.render_max.max(r);
        s.pop += p;
        s.pop_max = s.pop_max.max(p);
        s.enc += e;
        s.enc_max = s.enc_max.max(e);
        s.write += w;
        s.write_max = s.write_max.max(w);
        s.sent += sent as u32;
        s.pop_frames += pop as u32;
    });
}

/// Log the last second of frame timing (only while pop-ups run, or a few s after), then reset.
fn perf_flush(show: bool) {
    perf_add(|s| {
        if show && s.n > 0 {
            let n = s.n as f64;
            log(&format!(
                "perf: {} frames ({} pop) | render {:.1}/{:.1} | pop-up {:.1}/{:.1} | jpeg {:.1}/{:.1} | usb {:.1}/{:.1} ms avg/max | {:.1} keys/frame",
                s.n, s.pop_frames, s.render / n, s.render_max, s.pop / n, s.pop_max, s.enc / n, s.enc_max, s.write / n, s.write_max, s.sent as f64 / n
            ));
        }
        *s = Perf::default();
    });
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Scene {
    Music,
    Saver,
    Dark,
    /// Night mode: dim red clock.
    Night,
    /// Focus timer countdown.
    Timer,
}

/// Minutes after local midnight.
fn now_minutes() -> u32 {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        st.wHour as u32 * 60 + st.wMinute as u32
    }
}

/// The effect after `current` for shuffle / "next effect": through the ticked ids
/// (`only`, empty = all), in catalog order, skipping "off".
pub fn next_id(list: &[catalog::Entry], only: &[String], current: &str) -> String {
    let ids: Vec<&str> = list.iter().map(|e| e.id).filter(|&id| id != "off" && (only.is_empty() || only.iter().any(|o| o == id))).collect();
    let ids = if ids.is_empty() { list.iter().map(|e| e.id).filter(|&id| id != "off").collect() } else { ids };
    match ids.iter().position(|&id| id == current) {
        Some(i) => ids[(i + 1) % ids.len()].to_string(),
        None => ids[0].to_string(),
    }
}

/// Night clock: red segments, nothing else.
pub fn night_opts(cfg: &Settings) -> Opts {
    let m: std::collections::BTreeMap<String, f32> = [("color".to_string(), 4.0)].into_iter().collect();
    Opts::new("ss-clock", Some(&m), cfg.clock_24h)
}

pub fn run(shared: Arc<Shared>) {
    let ring = Ring::new();
    let media = media::start();
    loop {
        let Some(deck) = connect() else {
            std::thread::sleep(Duration::from_secs(5));
            continue;
        };
        log(&format!("connected {:?}", deck.kind()));
        if let Err(e) = session(&deck, &shared, &ring, &media) {
            log(&format!("device error ({e}), reconnecting"));
        }
        if shared.active.swap(false, Ordering::AcqRel) {
            plugin("/hide");
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn session(deck: &StreamDeck, shared: &Shared, ring: &Arc<Mutex<Ring>>, media: &Media) -> Result<(), String> {
    let e = |e: elgato_streamdeck::StreamDeckError| format!("{e:?}");
    let kind = deck.kind();
    let (rows, cols) = (kind.row_count() as usize, kind.column_count() as usize);

    let mut cfg: Settings = shared.get();
    let mut cfg_version = shared.version();
    let mut music = build_main(kind, &cfg);
    let mut prev_keys: Vec<bool> = Vec::new();
    // keys the plugin must not treat as "hand back" (scene buttons), as last sent
    let mut live_sent = String::new();
    let mut si = SceneIn { music: false, media: MediaView::default(), h24: cfg.clock_24h };
    let mut saver = build_vis(kind, &cfg.screensaver, &cfg);
    let mut nbands = music.bands(rows, cols);
    let mut levels = vec![0.0f32; nbands];
    let mut target = vec![0.0f32; nbands];
    let mut samples = vec![0.0f32; FFT_SIZE];
    let silence = vec![0.0f32; FFT_SIZE.max(hd::BANDS)];
    let mut renderers = Renderers { geo: geo(kind), cpu: None, gpu: None, gpu_failed: false, tile_enc: KeyEncoder::new(rows * cols) };
    let mut overlay = Overlay::new(geo(kind));
    overlay.cfg = cfg.popups.clone();
    let (mut vol_seq, mut song_seq) = {
        let m = media.lock().unwrap();
        (m.vol_seq, m.song_seq)
    };
    let mut song_art = false;
    // night clock and focus timer, built when needed
    let mut night: Option<Vis> = None;
    let mut timer: Option<Vis> = None;
    // shuffle: what is showing now (may differ from the settings), when to switch, and a brightness
    // dip while switching: (start, music?, next id, swapped yet)
    let mut music_id = cfg.effect.clone();
    let mut saver_id = cfg.screensaver.clone();
    let mut shuffle_at = Instant::now();
    let mut fade: Option<(Instant, bool, String, bool)> = None;
    let mut next_frame = Instant::now();
    let mut last_full = Instant::now();
    let (mut perf_at, mut pop_seen) = (Instant::now(), Instant::now() - Duration::from_secs(60));
    // drawing at CALM_FPS
    let mut calm = false;
    let (mut is_away, mut away_at) = (false, Instant::now() - Duration::from_secs(1));
    let mut capture: Option<Capture> = None;
    let mut analyzer: Option<Analyzer> = None;

    let mut active = false;
    let mut scene = Scene::Dark;
    let now = Instant::now();
    let (mut last_press, mut last_sound, mut last_bright, mut last_frame, mut last_ping) = (now, now, now, now, now);
    let mut ping_fails = 0u32;
    let mut hide_pending = false;
    let mut hide_at: Option<Instant> = None;

    let start_audio = |cfg: &Settings, nbands: usize| -> (Option<Capture>, Option<Analyzer>) {
        if cfg.mode == "screensaver" {
            return (None, None); // no capture at all: lowest CPU
        }
        let c = audio::start_capture(ring.clone(), cfg.device.as_deref()).map_err(|e| log(&e)).ok();
        let a = c.as_ref().map(|c| Analyzer::new(nbands, c.sample_rate));
        (c, a)
    };

    loop {
        let fps = cfg.fps.clamp(1, 60);
        let frame = Duration::from_secs_f32(1.0 / if calm { fps.min(CALM_FPS) } else { fps } as f32);
        let drawing = active && scene != Scene::Dark;
        let timeout = if drawing { next_frame.saturating_duration_since(Instant::now()) } else { Duration::from_millis(200) };
        match deck.read_input(Some(timeout.max(Duration::from_millis(1)))) {
            Ok(StreamDeckInput::ButtonStateChange(keys)) => {
                let pressed: Vec<usize> = keys.iter().enumerate().filter(|&(i, &k)| k && !prev_keys.get(i).copied().unwrap_or(false)).map(|(i, _)| i).collect();
                prev_keys = keys.clone();
                if keys.iter().any(|&k| k) {
                    last_press = Instant::now();
                    // answer a press (button flash) without waiting for a slow frame
                    calm = false;
                    next_frame = last_press;
                    // scene buttons work without handing the deck back
                    if active && scene == Scene::Music && !hide_pending {
                        if let Some(comp) = music.comp() {
                            let owned: Vec<usize> = comp.buttons().iter().map(|b| b.0).collect();
                            if pressed.is_empty() || pressed.iter().all(|k| owned.contains(k)) {
                                let mut hand_back = false;
                                for &k in &pressed {
                                    match comp.press(k) {
                                        Some(0) => media_key(0xB3), // VK_MEDIA_PLAY_PAUSE
                                        Some(1) => media_key(0xB0), // VK_MEDIA_NEXT_TRACK
                                        Some(2) => media_key(0xB1), // VK_MEDIA_PREV_TRACK
                                        Some(3) => media_key(0xAD), // VK_VOLUME_MUTE
                                        Some(4) => media_key(0xAF), // VK_VOLUME_UP
                                        Some(5) => media_key(0xAE), // VK_VOLUME_DOWN
                                        Some(6) => {
                                            let n = next_scene(&shared.get());
                                            shared.update(|s| s.scene = n);
                                        }
                                        _ => hand_back = true,
                                    }
                                }
                                if !hand_back {
                                    log(&format!("scene button {pressed:?}"));
                                    continue;
                                }
                            }
                        }
                    }
                    if active {
                        // Stop drawing now; the plugin switches profiles on key-up so the press is
                        // swallowed by the blank key instead of hitting the real profile.
                        active = false;
                        shared.active.store(false, Ordering::Release);
                        capture = None;
                        analyzer = None;
                        renderers.gpu = None; // free GPU memory while idle
                        overlay.clear();
                        hide_pending = true;
                        log("key press -> stop");
                    }
                } else if hide_pending {
                    hide_at = Some(Instant::now() + Duration::from_millis(500)); // fallback after release
                }
                continue;
            }
            Ok(_) => {}
            Err(err) => return Err(format!("read: {err:?}")),
        }

        // Settings changed in the tray?
        let v = shared.version();
        if v != cfg_version {
            let new = shared.get();
            cfg_version = v;
            calm = false;
            let (scene_new, scene_old) = (new.active_scene().cloned(), cfg.active_scene().cloned());
            let scene_switched = scene_new.as_ref().map(|s| &s.name) != scene_old.as_ref().map(|s| &s.name);
            if !scene_switched && scene_new.is_some() {
                if scene_new != scene_old || new.clock_24h != cfg.clock_24h {
                    if let (Some(comp), Some(d)) = (music.comp(), scene_new.as_ref()) {
                        comp.sync(d, new.clock_24h);
                    }
                }
            } else if scene_switched || new.effect != cfg.effect {
                music_id = new.effect.clone();
                music = build_main(kind, &new);
                log(&format!("main -> {}", if new.scene.is_empty() { &new.effect } else { &new.scene }));
                nbands = music.bands(rows, cols);
                levels = vec![0.0; nbands];
                target = vec![0.0; nbands];
                if let Some(c) = &capture {
                    analyzer = Some(Analyzer::new(nbands, c.sample_rate));
                }
            } else if new.opts_for(&music_id) != cfg.opts_for(&music_id) {
                music.set_opts(&new.opts_for(&music_id));
            }
            if new.screensaver != cfg.screensaver {
                saver_id = new.screensaver.clone();
                saver = build_vis(kind, &new.screensaver, &new);
            } else if new.opts_for(&saver_id) != cfg.opts_for(&saver_id) {
                if let Some(s) = saver.as_mut() {
                    s.set_opts(&new.opts_for(&saver_id));
                }
            }
            if new.clock_24h != cfg.clock_24h {
                night = None;
            }
            si.h24 = new.clock_24h;
            overlay.cfg = new.popups.clone();
            if new.opts_for("ss-timer") != cfg.opts_for("ss-timer") {
                if let Some(t) = timer.as_mut() {
                    t.set_opts(&new.opts_for("ss-timer"));
                }
            }
            if new.shuffle_mins != cfg.shuffle_mins || new.shuffle_vis != cfg.shuffle_vis || new.shuffle_savers != cfg.shuffle_savers {
                shuffle_at = Instant::now();
            }
            if active && (new.device != cfg.device || new.mode != cfg.mode) {
                (capture, analyzer) = start_audio(&new, nbands);
            }
            if active && !new.enabled {
                active = false;
                shared.active.store(false, Ordering::Release);
                capture = None;
                analyzer = None;
                renderers.gpu = None;
                plugin("/hide");
            }
            if !new.gpu || music.comp().is_some_and(|c| !c.uses_full_hd()) {
                renderers.gpu = None;
            }
            if scene_switched {
                fade = None;
            }
            if new.pause_away != cfg.pause_away {
                away_at = Instant::now() - Duration::from_secs(1);
            }
            cfg = new;
            last_bright = Instant::now() - Duration::from_secs(1); // re-apply brightness promptly
            last_full = Instant::now() - Duration::from_secs(10); // repaint every key
        }

        // Watchdog: exit when the companion plugin is gone (Elgato app closed), so we never orphan.
        if !active && last_ping.elapsed() >= Duration::from_secs(10) {
            last_ping = Instant::now();
            if plugin_alive() {
                ping_fails = 0;
            } else {
                ping_fails += 1;
                if ping_fails >= 3 {
                    log("plugin unreachable for 30s -> exit");
                    std::process::exit(0);
                }
            }
        }

        if hide_at.is_some_and(|t| Instant::now() >= t) {
            plugin("/hide"); // no-op if the plugin already switched back on key-up
            hide_at = None;
            hide_pending = false;
        }

        // focus timer: (seconds left, length); done 6 s after reaching zero
        let timer_state = shared.timer.lock().unwrap().map(|(end, total)| (end.saturating_duration_since(Instant::now()).as_secs_f32() - (Instant::now().saturating_duration_since(end)).as_secs_f32(), total));
        if timer_state.is_some_and(|(left, _)| left < -6.0) {
            shared.stop_timer();
        }
        let timer_state = timer_state.filter(|(left, _)| *left >= -6.0);
        let timer_due = timer_state.is_some_and(|(left, _)| left <= 0.0);
        let show_now = shared.show_now.swap(false, Ordering::AcqRel) || (timer_due && !active && cfg.enabled);
        if !active && cfg.enabled && !crate::bench::running() && (show_now || last_press.elapsed() >= Duration::from_secs(cfg.idle_secs as u64)) {
            plugin("/show");
            (capture, analyzer) = start_audio(&cfg, nbands);
            std::thread::sleep(Duration::from_millis(250)); // let the blank profile land first
            active = true;
            shared.active.store(true, Ordering::Release);
            scene = Scene::Dark; // forces a scene switch (and brightness) below
            hide_pending = false;
            hide_at = None;
            last_sound = Instant::now();
            last_frame = Instant::now();
            next_frame = Instant::now();
            levels.iter_mut().for_each(|l| *l = 0.0);
            log(if show_now { "tray -> start" } else { "idle -> start" });
        }
        if !active {
            continue;
        }
        // Deadline pacing: Windows timer waits overshoot ~15 ms, so schedule from the deadline, not from "now".
        let now = Instant::now();
        if scene != Scene::Dark && now < next_frame {
            continue;
        }
        next_frame += frame;
        if next_frame + frame < now {
            next_frame = now + frame; // fell far behind: don't burst
        }

        let dt = last_frame.elapsed().as_secs_f32().min(0.25);
        last_frame = now;
        {
            let r = ring.lock().unwrap();
            match analyzer.as_mut() {
                Some(a) if r.last_data.elapsed() < Duration::from_millis(500) => {
                    a.bands(&r, &mut target, dt, cfg.range_db());
                    if music.is_hd() {
                        let n = r.buf.len();
                        for (i, s) in samples.iter_mut().enumerate() {
                            *s = r.buf[(r.pos + i) % n];
                        }
                    }
                }
                _ => {
                    target.iter_mut().for_each(|t| *t = 0.0); // loopback delivers nothing when silent
                    samples.iter_mut().for_each(|s| *s = 0.0);
                }
            }
        }
        if target.iter().any(|&t| t > 0.02) {
            last_sound = Instant::now();
        }
        let music_on = analyzer.is_some() && last_sound.elapsed() < Duration::from_secs(cfg.silence_secs as u64);

        let want = match cfg.mode.as_str() {
            "visualizer" => if music_on { Scene::Music } else { Scene::Dark },
            "screensaver" => Scene::Saver,
            _ => if music_on { Scene::Music } else { Scene::Saver },
        };
        let want = if want == Scene::Saver && saver.is_none() { Scene::Dark } else { want };
        // a scene shows all the time; its layers pick music / quiet themselves
        let want = if music.comp().is_some() { Scene::Music } else { want };
        si.music = music_on;
        let want = if cfg.is_night(now_minutes()) { Scene::Night } else { want };
        let want = if timer_state.is_some() { Scene::Timer } else { want };
        // nobody is looking: blank the deck (a finished focus timer still flashes)
        if away_at.elapsed() >= Duration::from_secs(1) {
            away_at = Instant::now();
            is_away = cfg.pause_away && away::away();
        }
        let want = if is_away && !timer_due { Scene::Dark } else { want };
        if want != scene {
            log(&format!("scene {scene:?} -> {want:?}"));
            scene = want;
            levels.iter_mut().for_each(|l| *l = 0.0);
            fade = None;
            shuffle_at = Instant::now();
            let b = match scene {
                Scene::Dark => 0,
                Scene::Night => cfg.brightness.min(15),
                _ => cfg.brightness,
            };
            deck.set_brightness(b).map_err(e)?;
            last_bright = Instant::now();
            last_full = Instant::now() - Duration::from_secs(10);
        }
        if timer_state.is_none() {
            timer = None;
        }
        shared.on_saver.store(scene == Scene::Saver, Ordering::Release);
        if scene == Scene::Dark {
            calm = false;
            continue;
        }
        let bright = if scene == Scene::Night { cfg.brightness.min(15) } else { cfg.brightness };

        // next effect (hotkey / tray): the settings change arrives through the version check above;
        // here only the shuffle clock restarts
        if shared.next.swap(false, Ordering::AcqRel) {
            shuffle_at = Instant::now();
        }
        // shuffle: dip the brightness, swap the effect at the darkest point, come back up
        let shuffling = match scene {
            Scene::Music => cfg.shuffle_vis && music.comp().is_none(),
            Scene::Saver => cfg.shuffle_savers,
            _ => false,
        };
        if shuffling && fade.is_none() && shuffle_at.elapsed() >= Duration::from_secs(cfg.shuffle_mins.max(1) as u64 * 60) {
            let is_music = scene == Scene::Music;
            let next = if is_music { next_id(catalog::VISUALIZERS, &cfg.shuffle_list, &music_id) } else { next_id(catalog::SCREENSAVERS, &cfg.shuffle_list, &saver_id) };
            fade = Some((Instant::now(), is_music, next, false));
        }
        if let Some((start, is_music, next, swapped)) = fade.as_mut() {
            let u = start.elapsed().as_secs_f32() / 0.8;
            if u >= 0.5 && !*swapped {
                *swapped = true;
                log(&format!("shuffle -> {next}"));
                if *is_music {
                    if let Some(v) = build_vis(kind, next, &cfg) {
                        music = v;
                        music_id = next.clone();
                        nbands = music.bands(rows, cols);
                        levels = vec![0.0; nbands];
                        target = vec![0.0; nbands];
                        if let Some(c) = &capture {
                            analyzer = Some(Analyzer::new(nbands, c.sample_rate));
                        }
                    }
                } else {
                    saver = build_vis(kind, next, &cfg);
                    saver_id = next.clone();
                }
                last_full = Instant::now() - Duration::from_secs(10);
            }
            let k = (u * 2.0 - 1.0).abs().min(1.0);
            deck.set_brightness((bright as f32 * k).round() as u8).map_err(e)?;
            last_bright = Instant::now();
            if u >= 1.0 {
                fade = None;
                shuffle_at = Instant::now();
            }
        } else if last_bright.elapsed() >= Duration::from_millis(500) {
            deck.set_brightness(bright).map_err(e)?; // Elgato's sleep may zero it
            last_bright = Instant::now();
        }

        // pop-ups: volume changes and new songs (only while we own the deck)
        {
            let m = media.lock().unwrap();
            if m.vol_seq != vol_seq {
                vol_seq = m.vol_seq;
                if cfg.volume_popup && scene != Scene::Night {
                    overlay.volume(m.volume.0, m.volume.1);
                }
            }
            if m.song_seq != song_seq {
                song_seq = m.song_seq;
                song_art = false;
                if let (true, Some(song)) = (cfg.now_playing && matches!(scene, Scene::Music | Scene::Saver), &m.song) {
                    let t = Instant::now();
                    overlay.now_playing(&song.title, &song.artist, song.art.as_ref());
                    song_art = song.art.is_some();
                    let size = song.art.as_ref().map_or("none".to_string(), |a| format!("{}x{}", a.width(), a.height()));
                    log(&format!("perf: now playing built in {:.1} ms (cover {size})", ms(t)));
                }
            } else if !song_art {
                if let Some(art) = m.song.as_ref().and_then(|s| s.art.as_ref()) {
                    overlay.set_art(art);
                    song_art = true;
                }
            }
        }
        overlay.step(dt);
        if overlay.active() {
            pop_seen = Instant::now();
        }
        if perf_at.elapsed() >= Duration::from_secs(1) {
            perf_flush(pop_seen.elapsed() < Duration::from_secs(4));
            perf_at = Instant::now();
        }
        let pop_ended = overlay.ended();
        if music.comp().is_some() {
            si.media = MediaView::from(&media.lock().unwrap());
        }
        // tell the plugin which keys are scene buttons (their key-up must not hand the deck back)
        let live = match (scene, music.comp()) {
            (Scene::Music, Some(c)) => c.buttons().iter().map(|b| b.0.to_string()).collect::<Vec<_>>().join(","),
            _ => String::new(),
        };
        if live != live_sent {
            plugin(&format!("/live?k={live}"));
            live_sent = live;
        }

        // HD effects skip unchanged keys; resend all now and then in case anything else drew on the deck.
        let full = last_full.elapsed() >= Duration::from_secs(2) || pop_ended;
        if full {
            last_full = Instant::now();
        }
        match scene {
            Scene::Music => {
                for (l, &t) in levels.iter_mut().zip(target.iter()) {
                    *l = if t > *l { *l + (t - *l) * 0.7 } else { (*l - 1.6 * dt).max(t) }; // fast rise, gravity fall
                }
                draw(deck, &mut music, &levels, &samples, dt, full, &mut renderers, cfg.gpu, &mut overlay, &si)?;
            }
            Scene::Night => {
                let vis = night.get_or_insert_with(|| {
                    let g = geo(kind);
                    let s = Saver::new("ss-clock", g, &night_opts(&cfg)).expect("night clock");
                    Vis::Canvas { saver: s, keys: vec![vec![0; (g.key * g.key * 3) as usize]; rows * cols], enc: KeyEncoder::new(rows * cols) }
                });
                draw(deck, vis, &silence, &silence, dt, full, &mut renderers, cfg.gpu, &mut overlay, &si)?;
            }
            Scene::Timer => {
                let vis = timer.get_or_insert_with(|| build_vis(kind, "ss-timer", &cfg).expect("timer"));
                if let (Some(s), Some((left, total))) = (vis.saver(), timer_state) {
                    s.set_timer(left, total);
                }
                draw(deck, vis, &silence, &silence, dt, full, &mut renderers, cfg.gpu, &mut overlay, &si)?;
            }
            _ => {
                let vis = saver.as_mut().unwrap();
                let lv: &[f32] = if vis.is_tiles() { &levels } else { &silence };
                draw(deck, vis, lv, &silence, dt, full, &mut renderers, cfg.gpu, &mut overlay, &si)?;
            }
        }
        let was_calm = calm;
        calm = !music_on
            && !overlay.active()
            && fade.is_none()
            && match scene {
                Scene::Music => music.calm(),
                Scene::Saver => saver.as_ref().is_some_and(Vis::calm),
                Scene::Night => night.as_ref().is_some_and(Vis::calm),
                Scene::Timer | Scene::Dark => false,
            };
        if was_calm && !calm {
            next_frame = Instant::now();
        }
    }
}

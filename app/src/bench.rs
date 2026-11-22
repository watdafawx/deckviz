//! `deckviz --bench [secs]`: runs every renderer live on the deck and reports what each one costs.
//! While it runs, a lock file keeps the normal (tray) instance from taking over the deck.
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use elgato_streamdeck::images::convert_image_with_format;
use elgato_streamdeck::{StreamDeck, StreamDeckInput};
use image::DynamicImage;

use crate::audio::{self, Analyzer, Ring};
use crate::effects;
use crate::engine;
use crate::gpu::Gpu;
use crate::hd::{self, CpuRenderer, FrameData, Geo, KeyEncoder};
use crate::log;
use crate::settings::{self, Shared};

pub fn lock_path() -> PathBuf {
    settings::data_dir().join("bench.lock")
}

/// True while a benchmark is running (lock touched in the last 30 s).
pub fn running() -> bool {
    std::fs::metadata(lock_path())
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|e| e < Duration::from_secs(30)))
}

fn touch_lock() {
    let _ = std::fs::create_dir_all(settings::data_dir());
    let _ = std::fs::write(lock_path(), b"bench");
}

fn cpu_secs() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    unsafe {
        let mut t: [FILETIME; 4] = std::mem::zeroed();
        let [a, b, c, d] = &mut t;
        GetProcessTimes(GetCurrentProcess(), a, b, c, d);
        let f = |t: &FILETIME| (((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64) as f64 / 1e7;
        f(&t[2]) + f(&t[3])
    }
}

/// (working set MB, private MB)
fn ram_mb() -> (f64, f64) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb);
        (m.WorkingSetSize as f64 / 1048576.0, m.PagefileUsage as f64 / 1048576.0)
    }
}

enum Case {
    Tiles(&'static str),
    Cpu(usize),
    Saver(&'static str),
    Gpu(usize),
}

#[derive(Default)]
struct Stats {
    frames: u32,
    render: f64,
    encode: f64,
    send: f64,
    keys: usize,
    bytes: usize,
    real_audio: u32,
}

/// Audio input shared by all cases: real loopback when it delivers, synthetic music otherwise.
pub struct Input {
    ring: Arc<Mutex<Ring>>,
    analyzer: Option<Analyzer>,
    pub range_db: f32,
    target: Vec<f32>,
    pub levels: Vec<f32>,
    pub samples: Vec<f32>,
    start: Instant,
    /// 0 live (synthetic while silent), 1 always synthetic, 2 silence.
    pub source: u8,
    /// The last frame had real sound (not the synthetic stand-in).
    pub heard: bool,
}

impl Input {
    /// Loopback capture from `device` (None = Windows default); falls back to synthetic music when silent.
    pub fn new(device: Option<&str>, range_db: f32) -> (Self, Option<audio::Capture>) {
        let ring = Ring::new();
        let capture = audio::start_capture(ring.clone(), device).map_err(|e| log(&e)).ok();
        let analyzer = capture.as_ref().map(|c| Analyzer::new(hd::BANDS, c.sample_rate));
        let input = Input {
            ring,
            analyzer,
            range_db,
            target: vec![0.0; hd::BANDS],
            levels: vec![0.0; hd::BANDS],
            samples: vec![0.0; audio::FFT_SIZE],
            start: Instant::now(),
            source: 0,
            heard: false,
        };
        (input, capture)
    }

    /// Synthetic music only (no capture).
    pub fn synthetic() -> Self {
        Input {
            ring: Ring::new(),
            analyzer: None,
            range_db: 42.0,
            target: vec![0.0; hd::BANDS],
            levels: vec![0.0; hd::BANDS],
            samples: vec![0.0; audio::FFT_SIZE],
            start: Instant::now(),
            source: 0,
            heard: false,
        }
    }

    /// Loudest band of the last real frame in dB (diagnostics).
    pub fn peak_db(&self) -> f32 {
        self.analyzer.as_ref().map_or(-120.0, |a| a.peak_db)
    }

    /// Returns true when the frame used real audio.
    pub fn frame(&mut self, dt: f32) -> bool {
        let r = self.ring.lock().unwrap();
        let real = self.source == 0 && r.last_data.elapsed() < Duration::from_millis(500) && self.analyzer.is_some();
        if real {
            self.analyzer.as_mut().unwrap().bands(&r, &mut self.target, dt, self.range_db);
            let n = r.buf.len();
            for i in 0..n {
                self.samples[i] = r.buf[(r.pos + i) % n];
            }
        }
        drop(r);
        self.heard = real && self.target.iter().any(|&t| t >= 0.02);
        if self.source == 2 {
            self.target.iter_mut().for_each(|t| *t = 0.0);
            self.samples.iter_mut().for_each(|s| *s = 0.0);
        } else if !real || self.target.iter().all(|&t| t < 0.02) {
            // synthetic: beat-ish bass plus moving mids so every effect has something to draw
            let t = self.start.elapsed().as_secs_f32();
            let beat = (1.0 - (t * 2.0).fract()).powi(3);
            for (i, v) in self.target.iter_mut().enumerate() {
                let x = i as f32 / hd::BANDS as f32;
                *v = ((1.0 - x) * 0.6 * beat + 0.35 * (0.5 + 0.5 * (t * 3.0 + x * 9.0).sin()) * (1.0 - x * 0.5)).clamp(0.0, 1.0);
            }
            for (i, s) in self.samples.iter_mut().enumerate() {
                let p = i as f32 / 48000.0;
                *s = (p * 220.0 * std::f32::consts::TAU + t).sin() * 0.5 + (p * 660.0 * std::f32::consts::TAU).sin() * 0.2 * beat;
            }
        }
        for (l, &t) in self.levels.iter_mut().zip(&self.target) {
            *l = if t > *l { *l + (t - *l) * 0.7 } else { (*l - 1.6 * dt).max(t) };
        }
        real
    }
}

/// Returns None when a key press aborted the run.
fn run_case(deck: &StreamDeck, case: &Case, secs: f32, fps: u32, input: &mut Input, geo: &Geo, cpu: &mut CpuRenderer, gpu: Option<&mut Gpu>) -> Option<Stats> {
    let e = |e: elgato_streamdeck::StreamDeckError| log(&format!("deck: {e:?}"));
    let kind = deck.kind();
    let fmt = kind.key_image_format();
    let (rows, cols) = (geo.rows as usize, geo.cols as usize);
    let nkeys = rows * cols;
    let frame = Duration::from_secs_f32(1.0 / fps as f32);

    // per-case setup (not timed)
    let mut tiles_fx = None;
    let mut tiles: Vec<Vec<u8>> = Vec::new();
    let mut tile_idx = vec![0usize; nkeys];
    let mut tile_levels = Vec::new();
    if let Case::Tiles(id) = case {
        let fx = effects::create(id, rows, cols).expect("effect");
        tiles = fx
            .tiles(fmt.size.0 as u32, fmt.size.1 as u32, rows)
            .into_iter()
            .map(|img| convert_image_with_format(fmt, DynamicImage::ImageRgb8(img)).expect("tile"))
            .collect();
        tile_levels = vec![0.0f32; fx.bands(rows, cols)];
        tiles_fx = Some(fx);
    }
    let mut fd = FrameData::new(geo);
    let mut keys = vec![vec![0u8; (geo.key * geo.key * 3) as usize]; nkeys];
    let mut enc = KeyEncoder::new(nkeys);
    let mut gpu = gpu;
    let mut saver = if let Case::Saver(id) = case { crate::saver::Saver::new(id, *geo, &crate::catalog::Opts::new(id, None, false)) } else { None };

    let mut st = Stats::default();
    let begin = Instant::now();
    let mut last = Instant::now();
    let mut next = Instant::now();
    let mut last_bright = Instant::now();
    while begin.elapsed().as_secs_f32() < secs {
        match deck.read_input(Some(next.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)))) {
            Ok(StreamDeckInput::ButtonStateChange(k)) if k.iter().any(|&p| p) => return None,
            Ok(_) => {}
            Err(err) => {
                log(&format!("read: {err:?}"));
                return None;
            }
        }
        let now = Instant::now();
        if now < next {
            continue;
        }
        next += frame;
        if next + frame < now {
            next = now + frame;
        }
        let dt = (now - last).as_secs_f32().min(0.2);
        last = now;
        if input.frame(dt) {
            st.real_audio += 1;
        }
        if last_bright.elapsed() >= Duration::from_secs(1) {
            let _ = deck.set_brightness(70);
            last_bright = Instant::now();
        }

        let t0 = Instant::now();
        let t1;
        match case {
            Case::Tiles(_) => {
                let n = tile_levels.len();
                for (i, l) in tile_levels.iter_mut().enumerate() {
                    let (a, b) = (i * hd::BANDS / n, ((i + 1) * hd::BANDS / n).max(i * hd::BANDS / n + 1));
                    *l = input.levels[a..b].iter().fold(0.0f32, |m, &v| m.max(v));
                }
                tiles_fx.as_mut().unwrap().render(&tile_levels, dt, rows, cols, &mut tile_idx);
                t1 = Instant::now();
                for (k, &ti) in tile_idx.iter().enumerate() {
                    deck.write_image(k as u8, &tiles[ti]).map_err(e).ok()?;
                    st.bytes += tiles[ti].len();
                }
                st.keys += nkeys;
            }
            Case::Cpu(fx) | Case::Gpu(fx) => {
                fd.update(&input.levels, &input.samples, dt);
                if let Case::Gpu(_) = case {
                    if let Err(err) = gpu.as_mut().unwrap().render(*fx, &fd, &mut keys) {
                        log(&err);
                        return None;
                    }
                } else {
                    cpu.render(*fx, &fd, &mut keys);
                }
                let tr = Instant::now();
                enc.encode(&keys, geo.key);
                t1 = Instant::now();
                st.render += (tr - t0).as_secs_f64();
                st.encode += (t1 - tr).as_secs_f64();
                for (k, jpg) in &enc.out {
                    deck.write_image(*k, jpg).map_err(e).ok()?;
                    st.bytes += jpg.len();
                }
                st.keys += enc.out.len();
            }
            Case::Saver(_) => {
                let s = saver.as_mut().unwrap();
                let changed = s.render(dt, &input.levels);
                if changed {
                    s.canvas.slice(&mut keys);
                }
                let tr = Instant::now();
                if changed {
                    enc.encode(&keys, geo.key);
                } else {
                    enc.out.clear();
                }
                t1 = Instant::now();
                st.render += (tr - t0).as_secs_f64();
                st.encode += (t1 - tr).as_secs_f64();
                for (k, jpg) in &enc.out {
                    deck.write_image(*k, jpg).map_err(e).ok()?;
                    st.bytes += jpg.len();
                }
                st.keys += enc.out.len();
            }
        }
        if let Case::Tiles(_) = case {
            st.render += (t1 - t0).as_secs_f64();
        }
        deck.flush().map_err(e).ok()?;
        st.send += t1.elapsed().as_secs_f64();
        st.frames += 1;
    }
    Some(st)
}

/// `--demo <id> [secs]`: show one screensaver on the deck, then hand it back. Any key ends it early.
pub fn demo(ids: &[String], secs: f32) {
    let Some(deck) = engine::connect() else {
        log("demo: no Stream Deck XL found");
        return;
    };
    touch_lock();
    engine::plugin("/show");
    std::thread::sleep(Duration::from_millis(400));
    let kind = deck.kind();
    let fmt = kind.key_image_format();
    let geo = Geo::new(fmt.size.0 as u32, kind.row_count() as u32, kind.column_count() as u32);
    let mut input = Input::synthetic();
    let mut cpu = CpuRenderer::new(geo);
    for id in ids {
        let id: &'static str = Box::leak(id.clone().into_boxed_str());
        touch_lock();
        log(&format!("demo {id}"));
        if run_case(&deck, &Case::Saver(id), secs, 30, &mut input, &geo, &mut cpu, None).is_none() {
            break;
        }
    }
    engine::plugin("/hide");
    let _ = std::fs::remove_file(lock_path());
}

pub fn run(secs: f32) {
    let shared = Shared::load();
    let cfg = shared.get();
    let Some(deck) = engine::connect() else {
        log("bench: no Stream Deck XL found");
        return;
    };
    touch_lock();
    engine::plugin("/show");
    std::thread::sleep(Duration::from_millis(400));
    let kind = deck.kind();
    let fmt = kind.key_image_format();
    let geo = Geo::new(fmt.size.0 as u32, kind.row_count() as u32, kind.column_count() as u32);

    let (mut input, capture) = Input::new(cfg.device.as_deref(), cfg.range_db());

    let fps = cfg.fps.clamp(1, 60);
    let mut report = String::new();
    let _ = writeln!(report, "deckviz bench: {secs} s per case, target {fps} fps, canvas {}x{}, key {} px", geo.w, geo.h, geo.key);
    let _ = writeln!(report, "{:<26} {:>5} {:>8} {:>8} {:>8} {:>6} {:>7} {:>6} {:>7} {:>6}", "case", "fps", "render", "encode", "send", "keys", "KB/fr", "CPU%", "WS MB", "audio");

    let mut line = |name: &str, st: &Stats, wall: f64, cpu: f64| {
        let f = st.frames.max(1) as f64;
        let ms = |s: f64| s / f * 1000.0;
        let (ws, _) = ram_mb();
        let l = format!(
            "{:<26} {:>5.1} {:>6.2}ms {:>6.2}ms {:>6.2}ms {:>6.1} {:>7.1} {:>6.1} {:>7.1} {:>5.0}%",
            name,
            f / wall,
            ms(st.render),
            ms(st.encode),
            ms(st.send),
            st.keys as f64 / f,
            st.bytes as f64 / f / 1024.0,
            cpu / wall * 100.0,
            ws,
            st.real_audio as f64 / f * 100.0
        );
        log(&l);
        report.push_str(&l);
        report.push('\n');
    };

    let mut cases: Vec<(String, Case)> = vec![("tiles: bars (current)".into(), Case::Tiles("bars"))];
    for (i, (_, label, _)) in hd::EFFECTS.iter().enumerate() {
        cases.push((format!("cpu: {label}"), Case::Cpu(i)));
    }
    for e in crate::catalog::SCREENSAVERS.iter().filter(|e| e.id.starts_with("ss-")) {
        cases.push((format!("saver: {}", e.label), Case::Saver(e.id)));
    }
    let mut aborted = false;
    let ram0 = ram_mb();
    let mut cpu = CpuRenderer::new(geo);
    for (name, case) in &cases {
        touch_lock();
        let (w0, c0) = (Instant::now(), cpu_secs());
        match run_case(&deck, case, secs, fps, &mut input, &geo, &mut cpu, None) {
            Some(st) => line(name, &st, w0.elapsed().as_secs_f64(), cpu_secs() - c0),
            None => {
                aborted = true;
                break;
            }
        }
    }

    let mut extra = String::new();
    if !aborted {
        let before = ram_mb();
        let t = Instant::now();
        match Gpu::new(geo) {
            Ok(mut gpu) => {
                let after = ram_mb();
                let _ = writeln!(
                    extra,
                    "gpu: {} init {:.0} ms, +{:.1} MB working set, +{:.1} MB private",
                    gpu.adapter_name,
                    t.elapsed().as_secs_f64() * 1000.0,
                    after.0 - before.0,
                    after.1 - before.1
                );
                log(extra.trim_end());
                for (i, (_, label, _)) in hd::EFFECTS.iter().enumerate() {
                    touch_lock();
                    let (w0, c0) = (Instant::now(), cpu_secs());
                    match run_case(&deck, &Case::Gpu(i), secs, fps, &mut input, &geo, &mut cpu, Some(&mut gpu)) {
                        Some(st) => line(&format!("gpu: {label}"), &st, w0.elapsed().as_secs_f64(), cpu_secs() - c0),
                        None => {
                            aborted = true;
                            break;
                        }
                    }
                }
            }
            Err(err) => {
                let _ = writeln!(extra, "gpu: init failed: {err}");
            }
        }
    }
    let _ = writeln!(report, "{extra}baseline RAM before cases: {:.1} MB working set, {:.1} MB private", ram0.0, ram0.1);
    if aborted {
        report.push_str("ABORTED by key press\n");
    }
    drop(capture);
    engine::plugin("/hide");
    let _ = std::fs::remove_file(lock_path());
    let out = settings::data_dir().join("bench.txt");
    let _ = std::fs::write(&out, &report);
    log(&format!("wrote {}", out.display()));
}

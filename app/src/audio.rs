//! System audio capture (WASAPI loopback via cpal) and spectrum analysis.
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait};
use realfft::num_complex::Complex;
use realfft::RealFftPlanner;

use crate::log;

pub const FFT_SIZE: usize = 2048;

pub struct Ring {
    pub buf: Vec<f32>,
    pub pos: usize,
    pub last_data: Instant,
}

impl Ring {
    pub fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self { buf: vec![0.0; FFT_SIZE], pos: 0, last_data: Instant::now() }))
    }
}

pub fn device_name(d: &cpal::Device) -> String {
    d.description().map(|d| d.name().to_string()).unwrap_or_default()
}

/// Settings prefix for recording devices (captured directly); plain names are playback devices
/// (captured as loopback: what they play).
pub const REC: &str = "rec:";

/// Display name of a saved device: the name without the recording prefix.
pub fn plain(name: &str) -> &str {
    name.strip_prefix(REC).unwrap_or(name)
}

/// All active devices: playback names first, then recording names with the `rec:` prefix.
/// Runs on a helper thread so COM init stays off the UI thread.
pub fn device_names() -> Vec<String> {
    std::thread::spawn(|| {
        let host = cpal::default_host();
        let mut out: Vec<String> = host.output_devices().map(|it| it.map(|d| device_name(&d)).filter(|n| !n.is_empty()).collect()).unwrap_or_default();
        out.extend(host.input_devices().map(|it| it.map(|d| device_name(&d)).filter(|n| !n.is_empty()).map(|n| format!("{REC}{n}")).collect::<Vec<_>>()).unwrap_or_default());
        out
    })
    .join()
    .unwrap_or_default()
}

/// Exact name match, then substring match, then the Windows default output.
/// Returns the device and whether it is a recording device.
fn pick_device(want: Option<&str>) -> Option<(cpal::Device, bool)> {
    let host = cpal::default_host();
    if let Some(want) = want {
        let (rec, name) = match want.strip_prefix(REC) {
            Some(n) => (true, n),
            None => (false, want),
        };
        let devs: Vec<_> = if rec { host.input_devices().map(|it| it.collect()).unwrap_or_default() } else { host.output_devices().map(|it| it.collect()).unwrap_or_default() };
        let lw = name.to_lowercase();
        if let Some(d) = devs.iter().find(|d| device_name(d) == name).or_else(|| devs.iter().find(|d| device_name(d).to_lowercase().contains(&lw))) {
            return Some((d.clone(), rec));
        }
        log(&format!("no {} device matching '{name}', using default output", if rec { "recording" } else { "playback" }));
    }
    host.default_output_device().map(|d| (d, false))
}

pub struct Capture {
    pub _stream: cpal::Stream,
    pub sample_rate: f32,
    /// Device actually captured (the Windows default when the wanted one is gone) and its format.
    pub name: String,
    pub format: String,
}

pub fn start_capture(ring: Arc<Mutex<Ring>>, want: Option<&str>) -> Result<Capture, String> {
    use cpal::traits::StreamTrait;
    let (dev, rec) = pick_device(want).ok_or("no output device")?;
    let sup = if rec { dev.default_input_config() } else { dev.default_output_config() }.map_err(|e| e.to_string())?;
    let ch = sup.channels() as usize;
    let fmt = sup.sample_format();
    let sample_rate = sup.sample_rate() as f32;
    let cfg: cpal::StreamConfig = sup.config();
    let how = if rec { "recording device" } else { "loopback of" };
    log(&format!("capturing {how} '{}' ({ch}ch {fmt:?} {sample_rate}Hz)", device_name(&dev)));
    // Loopback reports harmless glitch/overrun flags constantly; only log other errors.
    let err = |e: cpal::Error| {
        let s = e.to_string();
        if !s.contains("underrun") {
            log(&format!("audio stream error: {s}"));
        }
    };

    fn push<T: Copy>(ring: &Mutex<Ring>, data: &[T], ch: usize, to_f32: impl Fn(T) -> f32) {
        let mut r = ring.lock().unwrap();
        let n = r.buf.len();
        for frame in data.chunks_exact(ch) {
            let s = frame.iter().map(|&x| to_f32(x)).sum::<f32>() / ch as f32;
            let p = r.pos;
            r.buf[p] = s;
            r.pos = (p + 1) % n;
        }
        r.last_data = Instant::now();
    }

    let stream = match fmt {
        cpal::SampleFormat::F32 => {
            let r = ring.clone();
            dev.build_input_stream(cfg, move |d: &[f32], _: &_| push(&r, d, ch, |x| x), err, None)
        }
        cpal::SampleFormat::I16 => {
            let r = ring.clone();
            dev.build_input_stream(cfg, move |d: &[i16], _: &_| push(&r, d, ch, |x| x as f32 / 32768.0), err, None)
        }
        other => return Err(format!("unsupported sample format {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    let _ = stream.play();
    let format = format!("{} Hz, {ch} ch", sample_rate as u32);
    let name = if rec { format!("{REC}{}", device_name(&dev)) } else { device_name(&dev) };
    Ok(Capture { _stream: stream, sample_rate, name, format })
}

pub struct Analyzer {
    fft: Arc<dyn realfft::RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    spectrum: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    band_bins: Vec<(usize, usize)>,
    dbs: Vec<f32>,
    pub ceiling_db: f32,
    /// Loudest band of the last frame in dB, before the treble tilt (diagnostics).
    pub peak_db: f32,
}

impl Analyzer {
    pub fn new(bands: usize, sample_rate: f32) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);
        let window = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FFT_SIZE as f32).cos())
            .collect();
        let bin_hz = sample_rate / FFT_SIZE as f32;
        let (lo, hi) = (40.0f32, 16000.0f32);
        let band_bins = (0..bands)
            .map(|i| {
                let f0 = lo * (hi / lo).powf(i as f32 / bands as f32);
                let f1 = lo * (hi / lo).powf((i + 1) as f32 / bands as f32);
                let b0 = (f0 / bin_hz).floor().max(1.0) as usize;
                let b1 = ((f1 / bin_hz).ceil() as usize).max(b0 + 1).min(FFT_SIZE / 2);
                (b0, b1)
            })
            .collect();
        Self {
            input: fft.make_input_vec(),
            spectrum: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            window,
            band_bins,
            dbs: vec![0.0; bands],
            ceiling_db: -30.0,
            peak_db: -120.0,
        }
    }

    /// Fills `out` with band levels in 0..=1. `range_db` sets sensitivity.
    pub fn bands(&mut self, ring: &Ring, out: &mut [f32], dt: f32, range_db: f32) {
        let n = ring.buf.len();
        for i in 0..FFT_SIZE {
            self.input[i] = ring.buf[(ring.pos + i) % n] * self.window[i];
        }
        let _ = self.fft.process_with_scratch(&mut self.input, &mut self.spectrum, &mut self.scratch);
        let mut frame_max = -120.0f32;
        let mut raw_max = -120.0f32;
        let bands = self.band_bins.len() as f32;
        for (i, &(b0, b1)) in self.band_bins.iter().enumerate() {
            let p = self.spectrum[b0..b1].iter().map(|c| c.norm_sqr()).sum::<f32>() / (b1 - b0) as f32;
            // +3 dB/octave tilt so treble columns move as much as bass ones (music energy falls with frequency).
            let tilt = 3.0 * (i as f32 / bands) * (16000.0f32 / 40.0).log2();
            let raw = 10.0 * (p + 1e-12).log10();
            raw_max = raw_max.max(raw);
            let db = raw + tilt;
            self.dbs[i] = db;
            frame_max = frame_max.max(db);
        }
        self.peak_db = raw_max;
        // Noise gate: digital silence (Voicemeeter and others stream zeros nonstop) must read as
        // silence, not as the treble tilt lifting the floor. -50 here is about -104 dBFS.
        if raw_max < -50.0 {
            out.iter_mut().for_each(|o| *o = 0.0);
            self.ceiling_db = (self.ceiling_db - 3.0 * dt).max(-70.0);
            return;
        }
        // Adaptive ceiling: jump up instantly, sink slowly (auto-gain).
        self.ceiling_db = if frame_max > self.ceiling_db { frame_max } else { (self.ceiling_db - 3.0 * dt).max(-70.0) };
        for (o, db) in out.iter_mut().zip(self.dbs.iter()) {
            *o = ((db - (self.ceiling_db - range_db)) / range_db).clamp(0.0, 1.0);
        }
    }
}

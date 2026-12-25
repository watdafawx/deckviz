//! User settings, persisted to %APPDATA%\deckviz\settings.json and shared live between tray and engine.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::SystemTime;

/// How the volume and Now Playing pop-ups look (see `overlay.rs`).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct PopupOpts {
    /// Seconds the volume pop-up stays after the last change.
    pub vol_secs: f32,
    /// 0 bar (two middle rows), 1 key blocks, 2 thin strip (bottom row).
    pub vol_style: u8,
    /// 0 green to red, 1 cyan, 2 white, 3 amber, 4 pink.
    pub vol_color: u8,
    /// How much the deck behind darkens, 0..1.
    pub vol_dim: f32,
    /// The number (or MUTE) in the top row.
    pub vol_number: bool,
    /// 0 cover then title, 1 cover only, 2 title only.
    pub np_show: u8,
    /// Seconds the cover shows before the title scrolls.
    pub np_art_secs: f32,
    /// Title scroll speed multiplier.
    pub np_speed: f32,
    pub np_artist: bool,
    /// 0 white + cyan, 1 amber, 2 green, 3 pink + violet.
    pub np_color: u8,
    /// How much the background darkens behind the scrolling title, 0..1.
    pub np_dim: f32,
    /// Cover across the key gaps: 0 skip them (all detail), 1 half, 2 real width (true shape).
    pub np_gaps: u8,
}

impl Default for PopupOpts {
    fn default() -> Self {
        Self { vol_secs: 1.5, vol_style: 0, vol_color: 0, vol_dim: 0.75, vol_number: true, np_show: 0, np_art_secs: 4.0, np_speed: 1.0, np_artist: true, np_color: 0, np_dim: 0.8, np_gaps: 2 }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    /// Output device name to capture (loopback). `None` = Windows default output.
    pub device: Option<String>,
    /// 1 (low) ..= 5 (high).
    pub sensitivity: u8,
    /// Effect id, see `effects::ALL`.
    pub effect: String,
    /// Seconds without a key press before the visualizer takes over.
    pub idle_secs: u32,
    pub brightness: u8,
    pub fps: u32,
    /// Seconds of silence before switching away from the music visualizer.
    pub silence_secs: u32,
    pub enabled: bool,
    /// Blank the deck and stop drawing while the PC is locked or the display is off.
    pub pause_away: bool,
    /// "auto" (music -> visualizer, quiet -> screensaver), "visualizer", or "screensaver".
    pub mode: String,
    /// Screensaver id, see `effects::SCREENSAVERS` ("off" = dark).
    pub screensaver: String,
    /// Render HD effects on the GPU (lower CPU, ~200-400 MB more RAM). Off = CPU.
    pub gpu: bool,
    /// Clock screensaver: 24-hour format.
    pub clock_24h: bool,
    /// Per-effect options: effect id -> option key -> value (see `catalog::options`).
    pub opts: BTreeMap<String, BTreeMap<String, f32>>,
    /// Saved looks: options for one effect under a name.
    pub presets: Vec<Preset>,
    /// Shuffle: rotate screensavers / visualizers every `shuffle_mins`, through the ticked ids
    /// (`shuffle_list`; none ticked = all of them).
    pub shuffle_savers: bool,
    pub shuffle_vis: bool,
    pub shuffle_mins: u32,
    pub shuffle_list: Vec<String>,
    /// Night mode between two times (minutes after midnight): dim red clock only.
    pub night: bool,
    pub night_from: u32,
    pub night_to: u32,
    /// Pop-ups on top of the running effect.
    pub volume_popup: bool,
    pub now_playing: bool,
    /// Look of the two pop-ups.
    pub popups: PopupOpts,
    /// Focus timer length in minutes.
    pub timer_mins: u32,
    /// Ctrl+Alt+N: next visualizer (or screensaver while quiet).
    pub hotkey: bool,
    /// Install new GitHub releases by itself (checked at start and every 12 hours).
    pub auto_update: bool,
    /// Recently picked visualizers, newest first (tray quick switcher).
    pub recent: Vec<String>,
    /// Layered scenes (see `scene.rs`).
    pub scenes: Vec<SceneDef>,
    /// Name of the scene on the deck; empty = the plain visualizer / screensaver.
    pub scene: String,
}

/// One element of a scene, placed on a block of keys.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Layer {
    /// Effect id (`hd-*`, `ss-*`, tile effects) or element id (`el-*`).
    pub kind: String,
    /// Key rectangle on the deck: column, row, width, height (in keys).
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
    /// 0 normal, 1 add, 2 screen, 3 multiply, 4 lighten.
    pub blend: u8,
    pub opacity: f32,
    /// 0 always, 1 while music plays, 2 while quiet.
    pub when: u8,
    pub hidden: bool,
    pub opts: BTreeMap<String, f32>,
    /// Text for `el-text`, file path for `el-image`.
    pub text: String,
}

impl Default for Layer {
    fn default() -> Self {
        Self { kind: "hd-spectrum".into(), x: 0, y: 0, w: 8, h: 4, blend: 0, opacity: 1.0, when: 0, hidden: false, opts: BTreeMap::new(), text: String::new() }
    }
}

impl Layer {
    pub fn new(kind: &str, x: u8, y: u8, w: u8, h: u8) -> Self {
        Self { kind: kind.into(), x, y, w, h, ..Default::default() }
    }
    fn blend(mut self, b: u8) -> Self {
        self.blend = b;
        self
    }
    fn when(mut self, w: u8) -> Self {
        self.when = w;
        self
    }
    fn opacity(mut self, o: f32) -> Self {
        self.opacity = o;
        self
    }
    fn text(mut self, t: &str) -> Self {
        self.text = t.into();
        self
    }
    fn opt(mut self, k: &str, v: f32) -> Self {
        self.opts.insert(k.into(), v);
        self
    }
}

/// A named stack of layers, bottom first.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct SceneDef {
    pub name: String,
    pub layers: Vec<Layer>,
}

/// Starter scenes for new installs (and as examples).
pub fn starter_scenes() -> Vec<SceneDef> {
    vec![
        SceneDef {
            name: "Clock over bars".into(),
            layers: vec![
                Layer::new("hd-spectrum", 0, 0, 8, 4).when(1),
                Layer::new("ss-aurora", 0, 0, 8, 4).when(2).opacity(0.7),
                Layer::new("ss-clock", 0, 0, 8, 4).blend(2).opt("color", 6.0).opt("font", 4.0),
            ],
        },
        SceneDef {
            name: "Now playing".into(),
            layers: vec![
                Layer::new("hd-ripples", 0, 0, 8, 4),
                Layer::new("el-np", 0, 0, 2, 2).when(1),
                Layer::new("el-text", 2, 0, 6, 1).when(1).blend(4).text("{artist} - {title}"),
                Layer::new("el-text", 2, 1, 6, 1).when(2).blend(4).text("{time}").opt("motion", 1.0).opt("color", 2.0),
                Layer::new("el-meter", 0, 3, 8, 1).blend(4).opacity(0.8).opt("source", 1.0),
            ],
        },
        SceneDef {
            name: "Dashboard".into(),
            layers: vec![
                Layer::new("ss-clock", 0, 0, 4, 2).opt("color", 2.0),
                Layer::new("el-text", 4, 0, 4, 1).text("{day}").opt("motion", 1.0).opt("color", 3.0),
                Layer::new("el-button", 4, 1, 1, 1).opt("action", 2.0),
                Layer::new("el-button", 5, 1, 1, 1).opt("action", 0.0),
                Layer::new("el-button", 6, 1, 1, 1).opt("action", 1.0),
                Layer::new("el-button", 7, 1, 1, 1).opt("action", 3.0),
                Layer::new("hd-spectrum", 0, 2, 6, 2).opt("palette", 1.0),
                Layer::new("el-np", 6, 2, 2, 2),
            ],
        },
    ]
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    pub id: String,
    pub opts: BTreeMap<String, f32>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: None,
            sensitivity: 3,
            effect: "bars".into(),
            idle_secs: 290,
            brightness: 70,
            fps: 30,
            silence_secs: 10,
            enabled: true,
            pause_away: true,
            mode: "auto".into(),
            screensaver: "rain".into(),
            gpu: false,
            clock_24h: false,
            opts: BTreeMap::new(),
            presets: Vec::new(),
            shuffle_savers: false,
            shuffle_vis: false,
            shuffle_mins: 10,
            shuffle_list: Vec::new(),
            night: false,
            night_from: 23 * 60,
            night_to: 7 * 60,
            volume_popup: true,
            now_playing: true,
            popups: PopupOpts::default(),
            timer_mins: 25,
            hotkey: true,
            auto_update: true,
            recent: Vec::new(),
            scenes: starter_scenes(),
            scene: String::new(),
        }
    }
}

impl Settings {
    /// Night mode is on and the local time is inside its window.
    pub fn is_night(&self, now_min: u32) -> bool {
        if !self.night || self.night_from == self.night_to {
            return false;
        }
        if self.night_from < self.night_to {
            (self.night_from..self.night_to).contains(&now_min)
        } else {
            now_min >= self.night_from || now_min < self.night_to
        }
    }

    /// Remember `id` as a recently used visualizer (newest first, 4 kept).
    pub fn push_recent(&mut self, id: &str) {
        self.recent.retain(|r| r != id);
        self.recent.insert(0, id.to_string());
        self.recent.truncate(4);
    }

    /// The scene on the deck, if one is picked and exists.
    pub fn active_scene(&self) -> Option<&SceneDef> {
        if self.scene.is_empty() {
            return None;
        }
        self.scenes.iter().find(|s| s.name == self.scene)
    }

    /// Options for one effect, defaults filled in.
    pub fn opts_for(&self, id: &str) -> crate::catalog::Opts {
        crate::catalog::Opts::new(id, self.opts.get(id), self.clock_24h)
    }

    /// dB window mapped onto the full bar height; smaller = more sensitive.
    pub fn range_db(&self) -> f32 {
        match self.sensitivity {
            1 => 56.0,
            2 => 48.0,
            4 => 34.0,
            5 => 26.0,
            _ => 42.0,
        }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("deckviz")
}

fn path() -> PathBuf {
    data_dir().join("settings.json")
}

/// The settings window drops this file to ask the running app to show the visualizer now.
pub fn show_now_path() -> PathBuf {
    data_dir().join("show_now")
}

/// The settings window drops this file to start ("start") or stop ("stop") the focus timer.
pub fn timer_cmd_path() -> PathBuf {
    data_dir().join("timer_cmd")
}

fn mtime() -> Option<SystemTime> {
    std::fs::metadata(path()).and_then(|m| m.modified()).ok()
}

impl Settings {
    pub fn read_file() -> std::io::Result<Self> {
        read_settings(&path())
    }

    pub fn load_file() -> Self {
        Self::read_file().unwrap_or_else(|e| {
            crate::log(&format!("settings read failed: {e}"));
            fs::read(path().with_extension("json.bak")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
        })
    }

    pub fn save_file(&self, before: &Self) -> std::io::Result<()> {
        std::fs::create_dir_all(data_dir())?;
        save_settings(&path(), before, self)
    }
}

use std::{fs, io, path::Path};

fn read_settings(file: &Path) -> io::Result<Settings> {
    match fs::read(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && !file.with_extension("json.bak").try_exists()? => Ok(Settings::default()),
        data => Ok(serde_json::from_slice(&data?)?),
    }
}

fn replace(file: &Path, data: &[u8]) -> io::Result<()> {
    use io::Write;
    let tmp = file.with_added_extension("tmp");
    let mut out = fs::File::create(&tmp)?;
    out.write_all(data)?;
    out.sync_all()?;
    drop(out);
    fs::rename(tmp, file)
}

fn save_settings(file: &Path, before: &Settings, after: &Settings) -> io::Result<()> {
    let lock = fs::File::create(file.with_extension("lock"))?;
    lock.lock()?;
    if read_settings(file)? != *before {
        return Err(io::Error::other("Settings changed elsewhere. Reload and retry."));
    }
    if file.try_exists()? && (before.scenes != after.scenes || !file.with_extension("json.bak").try_exists()?) {
        replace(&file.with_extension("json.bak"), &fs::read(file)?)?;
    }
    replace(file, &serde_json::to_vec_pretty(after)?)
}

/// Settings plus a change counter (engine reacts when it moves) and one-shot commands.
pub struct Shared {
    settings: RwLock<Settings>,
    version: AtomicU64,
    file_time: Mutex<Option<SystemTime>>,
    pub show_now: AtomicBool,
    pub active: AtomicBool,
    /// Focus timer: (end, length in seconds).
    pub timer: Mutex<Option<(std::time::Instant, f32)>>,
    /// Hotkey / tray asked for the next effect.
    pub next: AtomicBool,
    /// The deck shows the screensaver right now (so "next" picks the next screensaver).
    pub on_saver: AtomicBool,
}

impl Shared {
    pub fn load() -> Arc<Self> {
        Arc::new(Self {
            settings: RwLock::new(Settings::load_file()),
            version: AtomicU64::new(1),
            file_time: Mutex::new(None),
            show_now: AtomicBool::new(false),
            active: AtomicBool::new(false),
            timer: Mutex::new(None),
            next: AtomicBool::new(false),
            on_saver: AtomicBool::new(false),
        })
    }

    /// Start (or restart) the focus timer and take over the deck to show it.
    pub fn start_timer(&self) {
        let mins = self.get().timer_mins.clamp(1, 180) as f32;
        *self.timer.lock().unwrap() = Some((std::time::Instant::now() + std::time::Duration::from_secs_f32(mins * 60.0), mins * 60.0));
        self.show_now.store(true, Ordering::Release);
    }

    pub fn stop_timer(&self) {
        *self.timer.lock().unwrap() = None;
    }

    pub fn timer_running(&self) -> bool {
        self.timer.lock().unwrap().is_some()
    }

    pub fn get(&self) -> Settings {
        self.settings.read().unwrap().clone()
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub fn update(&self, f: impl FnOnce(&mut Settings)) {
        let mut ft = self.file_time.lock().unwrap();
        let mut s = self.settings.write().unwrap();
        let mut next = s.clone();
        f(&mut next);
        if let Err(e) = next.save_file(&s) {
            crate::log(&format!("settings save failed: {e}"));
            *ft = None;
            return;
        }
        *s = next;
        self.version.fetch_add(1, Ordering::AcqRel);
        *ft = None; // Recheck in case another writer committed immediately after us.
    }

    /// Picks up edits made by the settings window. Returns true when settings changed.
    pub fn reload_if_changed(&self) -> bool {
        let now = mtime();
        let mut ft = self.file_time.lock().unwrap();
        if now == *ft {
            return false;
        }
        let Ok(new) = Settings::read_file() else { return false };
        *ft = now;
        let mut s = self.settings.write().unwrap();
        if *s == new {
            return false;
        }
        *s = new;
        self.version.fetch_add(1, Ordering::AcqRel);
        true
    }
}

#[test]
fn settings_preserve_scenes_on_conflict_and_corruption() -> io::Result<()> {
    let dir = std::env::temp_dir().join(format!("deckviz-test-{}-{:?}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir(&dir)?;
    let file = dir.join("settings.json");
    let initial = Settings::default();
    let mut custom = initial.clone();
    custom.scenes[0].name = "Custom".into();
    save_settings(&file, &initial, &custom)?;
    assert!(save_settings(&file, &initial, &initial).is_err());
    assert_eq!(read_settings(&file)?, custom);
    save_settings(&file, &custom, &initial)?;
    let mut tray = initial.clone();
    tray.brightness = 12;
    save_settings(&file, &initial, &tray)?;
    let backup = file.with_extension("json.bak");
    assert_eq!(read_settings(&backup)?, custom);
    fs::write(&file, b"{")?;
    assert!(save_settings(&file, &initial, &initial).is_err());
    assert_eq!(fs::read(&file)?, b"{");
    assert_eq!(read_settings(&backup)?, custom);
    fs::remove_dir_all(dir)
}

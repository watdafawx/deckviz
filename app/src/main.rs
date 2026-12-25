//! DeckViz: low-resource full-deck audio visualizer for Stream Deck XL that coexists with the Elgato app.
//! Main thread: tray icon + menu. Worker thread: deck/audio engine (engine.rs).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod away;
mod bench;
mod catalog;
mod effects;
mod engine;
mod gpu;
mod hd;
mod media;
mod overlay;
mod preview;
mod saver;
mod scene;
mod settings;
mod settings_ui;
mod update;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use settings::{Settings, Shared};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

pub fn log(msg: &str) {
    rotate_log();
    eprintln!("[deckviz] {msg}");
}

/// Today as yyyymmdd (local time).
fn today() -> u32 {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        st.wYear as u32 * 10000 + st.wMonth as u32 * 100 + st.wDay as u32
    }
}

/// The plugin sends our output to `<plugin>/deckviz.log`. Once a day (or past 5 MB) it moves to
/// `deckviz.prev.log`, so at most today's and the previous day's log exist.
fn rotate_log() {
    use std::sync::atomic::AtomicU32;
    static DAY: AtomicU32 = AtomicU32::new(0);
    static CALLS: AtomicU32 = AtomicU32::new(0);
    let day = today();
    let new_day = DAY.swap(day, Ordering::Relaxed) != day;
    if !new_day && CALLS.fetch_add(1, Ordering::Relaxed) % 200 != 0 {
        return;
    }
    let Some(dir) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.parent()?.to_path_buf())) else { return };
    let path = dir.join("deckviz.log");
    let Ok(meta) = std::fs::metadata(&path) else { return };
    let written = meta.modified().ok().map(|t| {
        // the file's last write, as a local yyyymmdd
        use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
        let ns = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() as u64 / 100 + 116_444_736_000_000_000;
        let ft = FILETIME { dwLowDateTime: ns as u32, dwHighDateTime: (ns >> 32) as u32 };
        unsafe {
            let (mut utc, mut local): (SYSTEMTIME, SYSTEMTIME) = (std::mem::zeroed(), std::mem::zeroed());
            FileTimeToSystemTime(&ft, &mut utc);
            SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local);
            local.wYear as u32 * 10000 + local.wMonth as u32 * 100 + local.wDay as u32
        }
    });
    let old_day = new_day && written.is_some_and(|w| w < day);
    if old_day || meta.len() > 5 << 20 {
        // the plugin holds the file open for appending (shared), so copy it out and empty it in place
        let _ = std::fs::copy(&path, dir.join("deckviz.prev.log"));
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&path) {
            let _ = f.set_len(0);
        }
    }
}

#[derive(Clone)]
enum Action {
    Enabled,
    ShowNow,
    OpenSettings,
    Device(Option<String>),
    RefreshDevices,
    Effect(String),
    Sensitivity(u8),
    Idle(u32),
    Brightness(u8),
    Mode(String),
    Screensaver(String),
    Quiet(u32),
    Gpu,
    PauseAway,
    NextEffect,
    Scene(String),
    Timer,
    Night,
    CheckUpdates,
    Quit,
}

const SENSITIVITY: &[(u8, &str)] = &[(1, "Low"), (2, "Medium-low"), (3, "Medium"), (4, "High"), (5, "Very high")];
const IDLE: &[(u32, &str)] = &[
    (15, "15 seconds"),
    (30, "30 seconds"),
    (60, "1 minute"),
    (120, "2 minutes"),
    (290, "4 min 50 s (before Elgato sleep)"),
    (600, "10 minutes"),
    (1800, "30 minutes"),
];
const BRIGHTNESS: &[u8] = &[30, 50, 70, 85, 100];
const MODES: &[(&str, &str)] = &[
    ("auto", "Auto: visualizer with music, screensaver when quiet"),
    ("visualizer", "Visualizer only (dark when quiet)"),
    ("screensaver", "Screensaver only (no audio capture)"),
];
const QUIET: &[(u32, &str)] = &[(3, "3 seconds"), (10, "10 seconds"), (30, "30 seconds"), (60, "1 minute")];

/// A group of radio-style check items: exactly one checked.
struct Radio {
    items: Vec<(CheckMenuItem, Action)>,
}

impl Radio {
    fn select(&self, id: &MenuId) {
        for (item, _) in &self.items {
            item.set_checked(item.id() == id);
        }
    }
}

/// Does this menu action correspond to the current settings? (keeps checkmarks in sync with the settings window)
fn matches(a: &Action, s: &Settings) -> bool {
    match a {
        Action::Device(d) => *d == s.device,
        Action::Effect(e) => *e == s.effect,
        Action::Sensitivity(v) => *v == s.sensitivity,
        Action::Idle(v) => *v == s.idle_secs,
        Action::Brightness(v) => *v == s.brightness,
        Action::Mode(m) => *m == s.mode,
        Action::Screensaver(id) => *id == s.screensaver,
        Action::Quiet(v) => *v == s.silence_secs,
        Action::Scene(n) => *n == s.scene,
        _ => false,
    }
}

impl Tray {
    fn sync(&mut self, s: &Settings) {
        for r in &self.radios {
            for (item, a) in &r.items {
                item.set_checked(matches(a, s));
            }
        }
        self.enabled.set_checked(s.enabled);
        self.gpu.set_checked(s.gpu);
        self.night.set_checked(s.night);
        self.pause_away.set_checked(s.pause_away);
        self.timer.set_text(timer_label(s, false));
        if s.recent != self.recent_ids || s.effect != self.recent_current {
            self.rebuild_recent(s);
        }
        let names: Vec<String> = s.scenes.iter().map(|x| x.name.clone()).collect();
        if names != self.scene_names {
            fill_scenes(self, s);
        }
    }

    /// Recent visualizers at the top of the menu (newest first), the current one checked.
    fn rebuild_recent(&mut self, s: &Settings) {
        for (item, _) in self.recent.drain(..) {
            let _ = self.menu.remove(&item);
            self.actions.remove(item.id());
        }
        let _ = self.menu.remove(&self.recent_sep);
        let mut pos = 2;
        for id in &s.recent {
            let Some(e) = catalog::VISUALIZERS.iter().find(|e| e.id == id) else { continue };
            let item = CheckMenuItem::new(e.label, true, s.effect == e.id, None);
            let _ = self.menu.insert(&item, pos);
            pos += 1;
            self.actions.insert(item.id().clone(), Action::Effect(e.id.to_string()));
            self.recent.push((item, e.id.to_string()));
        }
        if pos > 2 {
            let _ = self.menu.insert(&self.recent_sep, pos);
        }
        self.recent_ids = s.recent.clone();
        self.recent_current = s.effect.clone();
    }
}

fn timer_label(s: &Settings, running: bool) -> String {
    if running { "Stop focus timer".into() } else { format!("Start {} min focus timer", s.timer_mins) }
}

/// Next visualizer, or the next screensaver while one is showing.
fn next_effect(shared: &Shared) {
    let s = shared.get();
    if !s.scene.is_empty() && s.active_scene().is_some() {
        let n = engine::next_scene(&s);
        shared.update(|s| s.scene = n);
    } else if shared.active.load(Ordering::Acquire) && shared.on_saver.load(Ordering::Acquire) {
        let n = engine::next_id(catalog::SCREENSAVERS, &[], &s.screensaver);
        shared.update(|s| s.screensaver = n);
    } else {
        let n = engine::next_id(catalog::VISUALIZERS, &[], &s.effect);
        shared.update(|s| {
            s.effect = n.clone();
            s.push_recent(&n);
        });
    }
    shared.next.store(true, Ordering::Release);
}

/// Bring the settings window to the front, or start it.
fn open_settings() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow};
    let title: Vec<u16> = settings_ui::TITLE.encode_utf16().chain([0]).collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
            return;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--settings").spawn();
    }
}

struct Tray {
    menu: Menu,
    actions: HashMap<MenuId, Action>,
    radios: Vec<Radio>,
    enabled: CheckMenuItem,
    gpu: CheckMenuItem,
    night: CheckMenuItem,
    pause_away: CheckMenuItem,
    timer: MenuItem,
    /// "Check for updates" / "Install update vX" (when auto-update is off).
    update_item: MenuItem,
    pending: Option<update::Update>,
    device_menu: Submenu,
    device_radio: usize,
    scene_menu: Submenu,
    scene_radio: usize,
    scene_names: Vec<String>,
    recent: Vec<(CheckMenuItem, String)>,
    recent_sep: PredefinedMenuItem,
    recent_ids: Vec<String>,
    recent_current: String,
}

fn radio<T: PartialEq>(menu: &Submenu, entries: Vec<(String, T, Action)>, current: &T, actions: &mut HashMap<MenuId, Action>) -> Radio {
    let items = entries
        .into_iter()
        .map(|(label, value, action)| {
            let item = CheckMenuItem::new(label, true, &value == current, None);
            menu.append(&item).unwrap();
            actions.insert(item.id().clone(), action.clone());
            (item, action)
        })
        .collect();
    Radio { items }
}

fn fill_devices(tray: &mut Tray, current: &Option<String>) {
    // Clear old items (keeps it simple: remove everything and rebuild).
    if tray.device_radio < tray.radios.len() {
        for (item, _) in &tray.radios[tray.device_radio].items {
            let _ = tray.device_menu.remove(item);
            tray.actions.remove(item.id());
        }
    }
    let mut entries = vec![("Windows default output".to_string(), None, Action::Device(None))];
    for name in audio::device_names() {
        let label = match name.strip_prefix(audio::REC) {
            Some(n) => format!("{n} (recording)"),
            None => name.clone(),
        };
        entries.push((label, Some(name.clone()), Action::Device(Some(name))));
    }
    let r = radio(&tray.device_menu, entries, current, &mut tray.actions);
    if tray.device_radio < tray.radios.len() {
        tray.radios[tray.device_radio] = r;
    } else {
        tray.device_radio = tray.radios.len();
        tray.radios.push(r);
    }
}

/// Scenes submenu: "Off" plus every saved scene (rebuilt when scenes are added or renamed).
fn fill_scenes(tray: &mut Tray, s: &Settings) {
    if tray.scene_radio < tray.radios.len() {
        for (item, _) in &tray.radios[tray.scene_radio].items {
            let _ = tray.scene_menu.remove(item);
            tray.actions.remove(item.id());
        }
    }
    let mut entries = vec![("Off (plain visualizer / screensaver)".to_string(), String::new(), Action::Scene(String::new()))];
    for sc in &s.scenes {
        entries.push((sc.name.clone(), sc.name.clone(), Action::Scene(sc.name.clone())));
    }
    let r = radio(&tray.scene_menu, entries, &s.scene, &mut tray.actions);
    if tray.scene_radio < tray.radios.len() {
        tray.radios[tray.scene_radio] = r;
    } else {
        tray.scene_radio = tray.radios.len();
        tray.radios.push(r);
    }
    tray.scene_names = s.scenes.iter().map(|x| x.name.clone()).collect();
}

fn build_menu(s: &Settings) -> (Menu, Tray) {
    let menu = Menu::new();
    let mut actions = HashMap::new();
    let mut radios = Vec::new();

    let title = MenuItem::new("DeckViz", false, None);
    let open = MenuItem::new("Settings...", true, None);
    actions.insert(open.id().clone(), Action::OpenSettings);
    let enabled = CheckMenuItem::new("Visualizer enabled", true, s.enabled, None);
    actions.insert(enabled.id().clone(), Action::Enabled);
    let pause_away = CheckMenuItem::new("Blank when locked or display off", true, s.pause_away, None);
    actions.insert(pause_away.id().clone(), Action::PauseAway);
    let show = MenuItem::new("Show visualizer now", true, None);
    actions.insert(show.id().clone(), Action::ShowNow);
    let next = MenuItem::new(if s.hotkey { "Next effect\tCtrl+Alt+N" } else { "Next effect" }, true, None);
    actions.insert(next.id().clone(), Action::NextEffect);
    let timer = MenuItem::new(timer_label(s, false), true, None);
    actions.insert(timer.id().clone(), Action::Timer);
    let night = CheckMenuItem::new("Night mode (dim red clock at night)", true, s.night, None);
    actions.insert(night.id().clone(), Action::Night);
    menu.append_items(&[
        &title,
        &PredefinedMenuItem::separator(),
        &next,
        &timer,
        &night,
        &PredefinedMenuItem::separator(),
        &open,
        &enabled,
        &pause_away,
        &show,
        &PredefinedMenuItem::separator(),
    ])
    .unwrap();

    let device_menu = Submenu::new("Audio device", true);
    let refresh = MenuItem::new("Refresh device list", true, None);
    actions.insert(refresh.id().clone(), Action::RefreshDevices);

    let mode_menu = Submenu::new("Mode", true);
    radios.push(radio(
        &mode_menu,
        MODES.iter().map(|&(id, l)| (l.to_string(), id.to_string(), Action::Mode(id.to_string()))).collect(),
        &s.mode,
        &mut actions,
    ));

    let saver_menu = Submenu::new("Screensaver", true);
    radios.push(radio(
        &saver_menu,
        catalog::SCREENSAVERS.iter().map(|e| (e.label.to_string(), e.id.to_string(), Action::Screensaver(e.id.to_string()))).collect(),
        &s.screensaver,
        &mut actions,
    ));

    let quiet_menu = Submenu::new("Switch when quiet for", true);
    let mut quiet_entries: Vec<_> = QUIET.iter().map(|&(v, l)| (l.to_string(), v, Action::Quiet(v))).collect();
    if !QUIET.iter().any(|&(v, _)| v == s.silence_secs) {
        quiet_entries.push((format!("{} seconds (custom)", s.silence_secs), s.silence_secs, Action::Quiet(s.silence_secs)));
    }
    radios.push(radio(&quiet_menu, quiet_entries, &s.silence_secs, &mut actions));

    let effect_menu = Submenu::new("Visualizer effect", true);
    radios.push(radio(
        &effect_menu,
        catalog::VISUALIZERS.iter().map(|e| (e.label.to_string(), e.id.to_string(), Action::Effect(e.id.to_string()))).collect(),
        &s.effect,
        &mut actions,
    ));

    let sens_menu = Submenu::new("Sensitivity", true);
    radios.push(radio(&sens_menu, SENSITIVITY.iter().map(|&(v, l)| (l.to_string(), v, Action::Sensitivity(v))).collect(), &s.sensitivity, &mut actions));

    let idle_menu = Submenu::new("Start after", true);
    let mut idle_entries: Vec<_> = IDLE.iter().map(|&(v, l)| (l.to_string(), v, Action::Idle(v))).collect();
    if !IDLE.iter().any(|&(v, _)| v == s.idle_secs) {
        idle_entries.push((format!("{} seconds (custom)", s.idle_secs), s.idle_secs, Action::Idle(s.idle_secs)));
    }
    radios.push(radio(&idle_menu, idle_entries, &s.idle_secs, &mut actions));

    let bright_menu = Submenu::new("Brightness", true);
    radios.push(radio(&bright_menu, BRIGHTNESS.iter().map(|&v| (format!("{v}%"), v, Action::Brightness(v))).collect(), &s.brightness, &mut actions));

    let gpu = CheckMenuItem::new("Use GPU for HD effects (less CPU, more RAM)", true, s.gpu, None);
    actions.insert(gpu.id().clone(), Action::Gpu);
    let update_item = MenuItem::new(format!("Check for updates (v{})", update::VERSION), true, None);
    actions.insert(update_item.id().clone(), Action::CheckUpdates);
    let quit = MenuItem::new("Quit", true, None);
    actions.insert(quit.id().clone(), Action::Quit);

    let scene_menu = Submenu::new("Scene (layers)", true);
    menu.append_items(&[
        &mode_menu,
        &scene_menu,
        &effect_menu,
        &saver_menu,
        &gpu,
        &PredefinedMenuItem::separator(),
        &device_menu,
        &sens_menu,
        &quiet_menu,
        &idle_menu,
        &bright_menu,
        &PredefinedMenuItem::separator(),
        &update_item,
        &quit,
    ])
    .unwrap();

    // Refresh sits on top so rebuilt device items always land below it.
    device_menu.append_items(&[&refresh, &PredefinedMenuItem::separator()]).unwrap();
    let mut tray = Tray {
        menu: menu.clone(),
        actions,
        radios,
        enabled,
        gpu,
        night,
        pause_away,
        timer,
        update_item,
        pending: None,
        device_menu: device_menu.clone(),
        device_radio: usize::MAX,
        scene_menu: scene_menu.clone(),
        scene_radio: usize::MAX,
        scene_names: Vec::new(),
        recent: Vec::new(),
        recent_sep: PredefinedMenuItem::separator(),
        recent_ids: Vec::new(),
        recent_current: String::new(),
    };
    fill_devices(&mut tray, &s.device);
    fill_scenes(&mut tray, s);
    tray.rebuild_recent(s);
    (menu, tray)
}

/// 32x32 icon: five green bars. (rgba, w, h)
pub fn icon_rgba() -> (Vec<u8>, u32, u32) {
    let (w, h) = (32u32, 32u32);
    let heights = [14, 26, 18, 30, 20];
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for (i, &bh) in heights.iter().enumerate() {
        let x0 = 2 + i as u32 * 6;
        for x in x0..x0 + 4 {
            for y in (h - bh)..h {
                let p = ((y * w + x) * 4) as usize;
                rgba[p..p + 4].copy_from_slice(&[0, 220, 120, 255]);
            }
        }
    }
    (rgba, w, h)
}

fn icon() -> Icon {
    let (rgba, w, h) = icon_rgba();
    Icon::from_rgba(rgba, w, h).expect("icon")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--bench") {
        let secs = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(8.0);
        bench::run(secs);
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--demo") {
        let ids: Vec<String> = args[i + 1..].iter().filter(|a| a.parse::<f32>().is_err()).cloned().collect();
        let secs = args[i + 1..].iter().find_map(|a| a.parse().ok()).unwrap_or(20.0);
        bench::demo(&ids, secs);
        return;
    }
    if args.iter().any(|a| a == "--gpu-check") {
        // compiles every HD shader and renders one frame of each
        let geo = hd::Geo::new(96, 4, 8);
        match gpu::Gpu::new(geo) {
            Ok(mut g) => {
                let mut fd = hd::FrameData::new(&geo);
                // fake audio so every code path draws something
                for i in 0..hd::BANDS {
                    fd.data[i] = 0.3 + 0.5 * ((i as f32) * 0.37).sin().abs();
                    fd.data[hd::BANDS + i] = fd.data[i] + 0.08;
                }
                for i in 0..hd::WAVE {
                    fd.data[hd::BANDS * 2 + i] = ((i as f32) * 0.09).sin() * 0.8;
                }
                let rb = hd::BANDS * 2 + hd::WAVE;
                fd.data[rb..rb + 8].copy_from_slice(&[300.0, 200.0, 0.1, 0.3, 700.0, 300.0, 0.6, 0.7]);
                fd.u.time = 3.0;
                fd.u.phase = 2.0;
                fd.u.bass = 0.5;
                fd.u.energy = 0.4;
                let mut keys = vec![vec![0u8; 96 * 96 * 3]; 32];
                let mut cpu_keys = keys.clone();
                let mut cpu = hd::CpuRenderer::new(geo);
                for i in 0..hd::EFFECTS.len() {
                    for (style, border) in [(0.0, 0.0), (1.0, 0.0), (2.0, 0.8)] {
                        fd.u.style = style;
                        fd.u.border = border;
                        let r = g.render(i, &fd, &mut keys);
                        cpu.render(i, &fd, &mut cpu_keys);
                        let (mut sum, mut max, mut n) = (0u64, 0u8, 0u64);
                        for (a, b) in keys.iter().zip(&cpu_keys) {
                            for (x, y) in a.iter().zip(b) {
                                let dd = x.abs_diff(*y);
                                sum += dd as u64;
                                max = max.max(dd);
                                n += 1;
                            }
                        }
                        if let Some(dir) = std::env::var_os("DECKVIZ_DUMP") {
                            // keys -> one deck image (undo the 180 degree flip), gaps black
                            let mut img = image::RgbImage::new(geo.w, geo.h);
                            for (ki, k) in cpu_keys.iter().enumerate() {
                                let (x0, y0) = geo.origin(ki as u32 / geo.cols, ki as u32 % geo.cols);
                                for py in 0..96u32 {
                                    for px in 0..96u32 {
                                        let o = (((95 - py) * 96 + (95 - px)) * 3) as usize;
                                        img.put_pixel(x0 + px, y0 + py, image::Rgb([k[o], k[o + 1], k[o + 2]]));
                                    }
                                }
                            }
                            let _ = img.save(std::path::Path::new(&dir).join(format!("{}_{style}.png", hd::EFFECTS[i].0)));
                        }
                        log(&format!("gpu-check {} style {style} border {border}: {r:?} mean diff {:.2} max {max}", hd::EFFECTS[i].0, sum as f64 / n as f64));
                    }
                }
            }
            Err(e) => log(&format!("gpu-check: init failed: {e}")),
        }
        return;
    }
    if let Some(dir) = args.iter().position(|a| a == "--render-test").and_then(|i| args.get(i + 1)) {
        render_test(std::path::Path::new(dir));
        return;
    }
    if args.iter().any(|a| a == "--list-devices") {
        for d in audio::device_names() {
            println!("{d}");
        }
        return;
    }
    if args.iter().any(|a| a == "--update-check" || a == "--update-now") {
        // dev / test: check GitHub (and with --update-now install what it finds)
        let r = update::check();
        log(&format!("update check (v{}): {r:?}", update::VERSION));
        if let (true, Ok(Some(u))) = (args.iter().any(|a| a == "--update-now"), r) {
            if let Err(e) = update::apply(&u) {
                log(&format!("update failed: {e}"));
            }
        }
        return;
    }
    if args.iter().any(|a| a == "--settings") {
        settings_ui::run();
        return;
    }
    let shared = Shared::load();
    let s = shared.get();
    log(&format!("settings: {s:?}"));
    update::cleanup();
    update::spawn();

    {
        let shared = shared.clone();
        std::thread::spawn(move || engine::run(shared));
    }

    let (menu, mut tray) = build_menu(&s);
    let _tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip("DeckViz (click: settings, right-click: menu)")
        .with_icon(icon())
        .build()
        .expect("tray icon");

    let menu_rx = MenuEvent::receiver();
    let tray_rx = TrayIconEvent::receiver();

    // Plain Win32 message loop; the tray and menu post their events through it.
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, TranslateMessage};
        use windows_sys::Win32::UI::WindowsAndMessaging::SetTimer;
        // Thread timer: wakes the loop twice a second to pick up edits from the settings window.
        SetTimer(std::ptr::null_mut(), 1, 500, None);
        let show_file = settings::show_now_path();
        let timer_file = settings::timer_cmd_path();
        let mut hotkey = false;
        let mut timer_shown = false;
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if msg.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_HOTKEY {
                next_effect(&shared);
                tray.sync(&shared.get());
            }
            // global hotkey on/off follows the setting
            let want_hotkey = shared.get().hotkey;
            if want_hotkey != hotkey {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey};
                if want_hotkey {
                    if RegisterHotKey(std::ptr::null_mut(), 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, b'N' as u32) == 0 {
                        log("hotkey Ctrl+Alt+N is taken by another app");
                    }
                } else {
                    UnregisterHotKey(std::ptr::null_mut(), 1);
                }
                hotkey = want_hotkey;
            }
            let running = shared.timer_running();
            if running != timer_shown {
                timer_shown = running;
                tray.timer.set_text(timer_label(&shared.get(), running));
            }
            if let Some(t) = update::MENU.lock().unwrap().take() {
                tray.update_item.set_text(t);
            }
            // update found by the checker: install it, or offer it in the menu
            if let Some(u) = update::FOUND.lock().unwrap().take() {
                if shared.get().auto_update && !update::is_dev_build() {
                    tray.update_item.set_text(format!("Installing {}...", u.version));
                    update::install(u);
                } else {
                    tray.update_item.set_text(format!("Install update {}", u.version));
                    tray.pending = Some(u);
                }
            }
            if let Ok(cmd) = std::fs::read_to_string(update::check_cmd_path()) {
                let _ = std::fs::remove_file(update::check_cmd_path());
                match (cmd.trim(), tray.pending.take()) {
                    ("install", Some(u)) => update::install(u),
                    (_, p) => {
                        tray.pending = p;
                        std::thread::spawn(update::check_now);
                    }
                }
            }
            if let Ok(cmd) = std::fs::read_to_string(&timer_file) {
                let _ = std::fs::remove_file(&timer_file);
                if cmd.trim() == "stop" { shared.stop_timer() } else { shared.start_timer() }
            }
            while let Ok(ev) = tray_rx.try_recv() {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                    open_settings();
                }
            }
            while let Ok(ev) = menu_rx.try_recv() {
                handle(&ev.id, &mut tray, &shared);
            }
            if shared.reload_if_changed() {
                let s = shared.get();
                if s.recent.first() != Some(&s.effect) {
                    shared.update(|s| {
                        let e = s.effect.clone();
                        s.push_recent(&e);
                    });
                }
                tray.sync(&shared.get());
                timer_shown = !running; // relabel (timer length may have changed)
            }
            if std::fs::remove_file(&show_file).is_ok() {
                shared.show_now.store(true, Ordering::Release);
            }
        }
    }
}

fn handle(id: &MenuId, tray: &mut Tray, shared: &Arc<Shared>) {
    let Some(action) = tray.actions.get(id).cloned() else { return };
    for r in &tray.radios {
        if r.items.iter().any(|(i, _)| i.id() == id) {
            r.select(id);
        }
    }
    match action {
        Action::Enabled => {
            let on = tray.enabled.is_checked();
            shared.update(|s| s.enabled = on);
        }
        Action::ShowNow => shared.show_now.store(true, Ordering::Release),
        Action::OpenSettings => open_settings(),
        Action::Device(d) => shared.update(|s| s.device = d),
        Action::RefreshDevices => {
            let cur = shared.get().device;
            fill_devices(tray, &cur);
        }
        Action::Scene(n) => shared.update(|s| s.scene = n),
        Action::Effect(e) => {
            shared.update(|s| {
                s.effect = e.clone();
                s.push_recent(&e);
            });
            tray.sync(&shared.get());
        }
        Action::NextEffect => {
            next_effect(shared);
            tray.sync(&shared.get());
        }
        Action::Timer => {
            if shared.timer_running() { shared.stop_timer() } else { shared.start_timer() }
        }
        Action::Night => {
            let on = tray.night.is_checked();
            shared.update(|s| s.night = on);
        }
        Action::PauseAway => {
            let on = tray.pause_away.is_checked();
            shared.update(|s| s.pause_away = on);
        }
        Action::Sensitivity(v) => shared.update(|s| s.sensitivity = v),
        Action::Idle(v) => shared.update(|s| s.idle_secs = v),
        Action::Brightness(v) => shared.update(|s| s.brightness = v),
        Action::Mode(m) => shared.update(|s| s.mode = m),
        Action::Screensaver(id) => shared.update(|s| s.screensaver = id),
        Action::Quiet(v) => shared.update(|s| s.silence_secs = v),
        Action::Gpu => {
            let on = tray.gpu.is_checked();
            shared.update(|s| s.gpu = on);
        }
        Action::CheckUpdates => match tray.pending.take() {
            Some(u) => {
                tray.update_item.set_text(format!("Installing {}...", u.version));
                update::install(u);
            }
            None => {
                tray.update_item.set_text("Checking for updates...");
                std::thread::spawn(update::check_now);
            }
        },
        Action::Quit => {
            if shared.active.load(Ordering::Acquire) {
                engine::plugin("/hide");
            }
            std::process::exit(0);
        }
    }
}

/// Dev check: render the focus timer, night clock and pop-ups to PNGs in `dir` (no deck needed).
fn render_test(dir: &std::path::Path) {
    let geo = hd::Geo::new(96, 4, 8);
    let save = |keys: &[Vec<u8>], name: &str| {
        let mut img = image::RgbImage::new(geo.w, geo.h);
        for (ki, k) in keys.iter().enumerate() {
            let (x0, y0) = geo.origin(ki as u32 / geo.cols, ki as u32 % geo.cols);
            for py in 0..96u32 {
                for px in 0..96u32 {
                    let o = (((95 - py) * 96 + (95 - px)) * 3) as usize;
                    img.put_pixel(x0 + px, y0 + py, image::Rgb([k[o], k[o + 1], k[o + 2]]));
                }
            }
        }
        let _ = img.save(dir.join(format!("{name}.png")));
    };
    let s = Settings::default();
    let levels = vec![0.0f32; 64];
    let mut keys = vec![vec![0u8; 96 * 96 * 3]; 32];
    for (name, left) in [("timer_full", 1500.0), ("timer_third", 500.0), ("timer_done", 0.0)] {
        let mut sv = saver::Saver::new("ss-timer", geo, &s.opts_for("ss-timer")).unwrap();
        sv.set_timer(left, 1500.0);
        sv.render(0.05, &levels);
        sv.canvas.slice(&mut keys);
        save(&keys, name);
    }
    let mut sv = saver::Saver::new("ss-clock", geo, &engine::night_opts(&s)).unwrap();
    sv.render(0.05, &levels);
    sv.canvas.slice(&mut keys);
    save(&keys, "night");
    let black = vec![vec![0u8; 96 * 96 * 3]; 32];
    let mut ov = overlay::Overlay::new(geo);
    ov.volume(0.62, false);
    ov.step(0.3);
    let mut k = black.clone();
    ov.apply(&mut k);
    save(&k, "volume");
    let art = std::sync::Arc::new(image::RgbImage::from_fn(300, 300, |x, y| image::Rgb([(x * 255 / 300) as u8, 80, (y * 255 / 300) as u8])));
    for (name, t) in [("np_art", 1.0), ("np_text", 5.5)] {
        let mut ov = overlay::Overlay::new(geo);
        ov.now_playing("Daft Punk Song Title", "Some Artist", Some(&art));
        let mut tt = 0.0;
        while tt < t {
            ov.step(0.05);
            tt += 0.05;
        }
        let mut k = black.clone();
        ov.apply(&mut k);
        save(&k, name);
    }
    // scenes: a second of fake music, then a second of quiet
    let mv = scene::MediaView { volume: 0.62, muted: false, title: "Song Title".into(), artist: "Some Artist".into(), art: Some(art.clone()) };
    let mut cpu = hd::CpuRenderer::new(geo);
    let samples: Vec<f32> = (0..audio::FFT_SIZE).map(|i| (i as f32 * 0.05).sin() * 0.6).collect();
    for def in settings::starter_scenes() {
        let mut comp = scene::Composer::new(&def, geo, true);
        for (phase, music) in [("music", true), ("quiet", false)] {
            for f in 0..40 {
                let t = f as f32 * 0.033;
                let lv: Vec<f32> = (0..hd::BANDS).map(|i| if music { (0.3 + 0.5 * ((t * 3.0 + i as f32 * 0.4).sin() * 0.5 + 0.5)) * (1.0 - i as f32 / 96.0) } else { 0.0 }).collect();
                let c = scene::Ctx { levels: &lv, samples: &samples, dt: 0.033, music, media: &mv, h24: true };
                comp.render(&c, &mut |fx, fd, keys| cpu.render(fx, fd, keys));
            }
            save(&comp.out, &format!("scene_{}_{phase}", def.name.replace(' ', "_")));
        }
    }
    log("render-test done");
}

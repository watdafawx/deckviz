//! Settings window (`deckviz.exe --settings`). Runs as its own short-lived process so it costs
//! nothing while closed. Edits settings.json directly; the running app picks changes up within a second.
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, RichText, Stroke, TextStyle};

use crate::audio;
use crate::catalog::{self, Entry, Opt};
use crate::preview::Preview;
use crate::scene;
use crate::settings::{self, Layer, Preset, SceneDef, Settings};

pub const TITLE: &str = "DeckViz Settings";

const ACCENT: Color32 = Color32::from_rgb(46, 196, 140);
const CARD: Color32 = Color32::from_rgb(38, 40, 46);
const CARD_HOVER: Color32 = Color32::from_rgb(48, 51, 58);
const CARD_ON: Color32 = Color32::from_rgb(24, 66, 54);
const TEXT_DIM: Color32 = Color32::from_rgb(170, 176, 186);

/// Settings window position and size (egui points), kept in its own file so moving the window
/// never touches settings.json (which the engine watches).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Default)]
struct WinState {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    max: bool,
}

fn win_path() -> std::path::PathBuf {
    settings::data_dir().join("window.json")
}

fn load_win() -> Option<WinState> {
    let w: WinState = serde_json::from_str(&std::fs::read_to_string(win_path()).ok()?).ok()?;
    // ignore nonsense (or a window parked off screen by a monitor that is gone)
    (w.w >= 600.0 && w.h >= 560.0 && w.x > -200.0 && w.y > -100.0 && w.x < 12000.0 && w.y < 8000.0).then_some(w)
}

pub fn run() {
    let (rgba, w, h) = crate::icon_rgba();
    let saved = load_win();
    let mut vp = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_inner_size([1300.0, 860.0])
        .with_min_inner_size([600.0, 560.0])
        .with_icon(egui::IconData { rgba, width: w, height: h });
    if let Some(s) = saved {
        vp = vp.with_inner_size([s.w, s.h]).with_position([s.x, s.y]).with_maximized(s.max);
    }
    let opts = eframe::NativeOptions {
        viewport: vp,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let res = eframe::run_native(
        TITLE,
        opts,
        Box::new(|cc| {
            style(&cc.egui_ctx);
            let mut app = App::new();
            app.win = saved;
            app.fit_screen = saved.is_none();
            Ok(Box::new(app))
        }),
    );
    if let Err(e) = res {
        crate::log(&format!("settings window: {e}"));
    }
}

fn style(ctx: &egui::Context) {
    ctx.all_styles_mut(|s| {
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(24.0));
        s.text_styles.insert(TextStyle::Body, FontId::proportional(16.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(16.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(13.5));
        s.spacing.item_spacing = egui::vec2(10.0, 10.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.slider_width = 300.0;
        s.spacing.interact_size.y = 28.0;
        s.visuals.selection.bg_fill = ACCENT;
        s.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    });
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    General,
    Visualizer,
    Screensaver,
    Scenes,
    Popups,
    Audio,
    Display,
}

struct App {
    s: Settings,
    tab: Tab,
    devices: Vec<String>,
    file_time: Option<SystemTime>,
    last_poll: Instant,
    notice: Option<Instant>,
    save_error: Option<String>,
    preview: Option<Preview>,
    /// Card under the mouse last frame: the preview shows it instead of the selected effect.
    hover: Option<&'static str>,
    /// What drives the preview: 0 live music, 1 demo beat, 2 quiet.
    preview_src: u8,
    /// Name typed for a new preset.
    preset_name: String,
    scene_ed: SceneEd,
    /// Pop-ups tab: start one in the preview next frame; keep repeating the last one.
    pop_trigger: Option<u8>,
    pop_repeat: bool,
    /// Window geometry as last saved; first run: size the window to the screen once.
    win: Option<WinState>,
    fit_screen: bool,
    win_check: Instant,
}

fn file_time() -> Option<SystemTime> {
    std::fs::metadata(settings::data_dir().join("settings.json")).and_then(|m| m.modified()).ok()
}

impl App {
    fn new() -> Self {
        let args: Vec<String> = std::env::args().collect();
        let tab = match args.iter().position(|a| a == "--tab").and_then(|i| args.get(i + 1)).map(String::as_str) {
            Some("screensaver") => Tab::Screensaver,
            Some("general") => Tab::General,
            Some("display") => Tab::Display,
            Some("scenes") => Tab::Scenes,
            Some("popups") => Tab::Popups,
            Some("audio") => Tab::Audio,
            _ => Tab::Visualizer,
        };
        Self { s: Settings::load_file(), tab, devices: audio::device_names(), file_time: None, save_error: None, last_poll: Instant::now(), notice: None, preview: None, hover: None, preview_src: 0, preset_name: String::new(), scene_ed: SceneEd::default(), pop_trigger: Some(1), pop_repeat: true, win: None, fit_screen: false, win_check: Instant::now() }
    }
}

fn fmt_secs(v: u32) -> String {
    match v {
        0..60 => format!("{v} s"),
        _ if v % 60 == 0 => format!("{} min", v / 60),
        _ => format!("{} min {} s", v / 60, v % 60),
    }
}

/// A clickable card: bold title, readable description, highlighted when selected.
fn card(ui: &mut egui::Ui, width: f32, selected: bool, title: &str, desc: &str) -> bool {
    card_h(ui, width, selected, title, desc, None).0
}

/// Like `card`, also returns whether the mouse is over it. `thumb` draws a picture left of the text.
fn card_h(ui: &mut egui::Ui, width: f32, selected: bool, title: &str, desc: &str, thumb: Option<&mut dyn FnMut(&mut egui::Ui)>) -> (bool, bool) {
    let id = ui.next_auto_id();
    let hovered = ui.ctx().read_response(id).is_some_and(|r| r.hovered());
    let fill = if selected { CARD_ON } else if hovered { CARD_HOVER } else { CARD };
    let stroke = if selected { Stroke::new(2.0, ACCENT) } else { Stroke::new(1.0, Color32::from_gray(60)) };
    let resp = egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(width - 28.0);
            ui.set_min_height(54.0);
            ui.horizontal_top(|ui| {
                if let Some(t) = thumb {
                    t(ui);
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let t = RichText::new(title).size(17.0).strong();
                    ui.label(if selected { t.color(Color32::WHITE) } else { t });
                    ui.label(RichText::new(desc).size(14.0).color(TEXT_DIM));
                });
            });
        })
        .response;
    let resp = ui.interact(resp.rect, id, egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    (resp.clicked(), resp.hovered())
}

/// Two-column grid of effect cards with live thumbnails. Returns the hovered card's id.
fn effect_cards(ui: &mut egui::Ui, list: &'static [Entry], value: &mut String, opts: &[catalog::Opts], p: &mut Preview) -> Option<&'static str> {
    let mut hover = None;
    let gap = 10.0;
    let ncol = if ui.available_width() >= 500.0 { 2 } else { 1 };
    let w = ((ui.available_width() - gap * (ncol - 1) as f32) / ncol as f32).floor();
    for (pi, pair) in list.chunks(ncol).enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (j, e) in pair.iter().enumerate() {
                let o = &opts[pi * ncol + j];
                let mut draw = |ui: &mut egui::Ui| p.thumb(ui, e.id, o, 92.0);
                let thumb: Option<&mut dyn FnMut(&mut egui::Ui)> = Some(&mut draw);
                let (clicked, hovered) = card_h(ui, w, *value == e.id, e.label, e.desc, thumb);
                if clicked {
                    *value = e.id.to_string();
                }
                if hovered {
                    hover = Some(e.id);
                }
            }
        });
    }
    hover
}

/// Random but good-looking options for `id` (feature switches like date or seconds are kept).
fn surprise(s: &mut Settings, id: &str) {
    let mut seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f32 / (1u64 << 53) as f32
    };
    let current = s.opts_for(id);
    let m = s.opts.entry(id.to_string()).or_default();
    for o in catalog::options(id) {
        let v = if catalog::is_functional(o.key) {
            current.get(o.key)
        } else {
            match o.kind {
                catalog::Kind::Choice(items) => ((rnd() * items.len() as f32) as usize).min(items.len() - 1) as f32,
                catalog::Kind::Slider { min, max, .. } => {
                    let v = min + (max - min) * (0.2 + 0.6 * rnd());
                    if max - min >= 3.0 { v.round() } else { (v * 20.0).round() / 20.0 }
                }
            }
        };
        m.insert(o.key.to_string(), v);
    }
    // keep clock looks readable: a blend needs a background, and the background stays dim
    if id.ends_with("-clock") {
        if m.get("blend").copied().unwrap_or(0.0) > 0.0 && m.get("bg").copied().unwrap_or(0.0) == 0.0 {
            m.insert("bg".into(), 1.0 + (rnd() * 8.0).floor());
        }
        m.insert("bg_level".into(), (0.2 + rnd() * 0.4).clamp(0.2, 0.6));
        if m.get("style").copied() == Some(3.0) {
            m.insert("blend".into(), 0.0); // analog hands look best on top
        }
    }
}

/// Buttons (choice) or a slider for one option. Returns true when `v` changed.
fn opt_widget(ui: &mut egui::Ui, o: &Opt, v: &mut f32) -> bool {
    let before = *v;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
        match o.kind {
            catalog::Kind::Choice(items) => {
                for (i, name) in items.iter().enumerate() {
                    let sel = v.round() as usize == i;
                    let t = RichText::new(*name).size(15.0);
                    if ui.add(egui::Button::new(if sel { t.color(Color32::WHITE) } else { t }).selected(sel).corner_radius(6)).clicked() {
                        *v = i as f32;
                    }
                }
            }
            catalog::Kind::Slider { min, max, suffix } => {
                let step = if max - min >= 3.0 { 1.0 } else { 0.05 };
                ui.add(egui::Slider::new(v, min..=max).step_by(step).suffix(suffix));
            }
        }
    });
    *v != before
}

/// One option row: label column + buttons or slider. Changes apply live.
fn opt_row(ui: &mut egui::Ui, s: &mut Settings, id: &str, o: &Opt, current: &catalog::Opts) {
    let mut v = current.get(o.key);
    let mut changed = false;
    ui.horizontal_top(|ui| {
        ui.add_sized([150.0, 28.0], egui::Label::new(RichText::new(o.label).size(16.0)));
        changed = opt_widget(ui, o, &mut v);
    });
    if changed {
        s.opts.entry(id.to_string()).or_default().insert(o.key.to_string(), v);
    }
}

/// Saved looks for this effect: click to apply, x to delete, or save the current one under a name.
fn presets_row(ui: &mut egui::Ui, s: &mut Settings, id: &str, name: &mut String) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
        ui.add_sized([150.0, 28.0], egui::Label::new(RichText::new("Presets").size(16.0)));
        let current = s.opts_for(id);
        let mut apply = None;
        let mut delete = None;
        for (i, p) in s.presets.iter().enumerate().filter(|(_, p)| p.id == id) {
            let on = catalog::Opts::new(id, Some(&p.opts), s.clock_24h) == current;
            let t = RichText::new(&p.name).size(15.0);
            if ui.add(egui::Button::new(if on { t.color(Color32::WHITE) } else { t }).selected(on).corner_radius(6)).on_hover_text("Apply").clicked() {
                apply = Some(i);
            }
            if ui.add(egui::Button::new(RichText::new("x").size(13.0).color(TEXT_DIM)).frame(false)).on_hover_text("Delete this preset").clicked() {
                delete = Some(i);
            }
        }
        if let Some(i) = apply {
            s.opts.insert(id.to_string(), s.presets[i].opts.clone());
        }
        if let Some(i) = delete {
            s.presets.remove(i);
        }
        ui.add(egui::TextEdit::singleline(name).hint_text("Name").desired_width(110.0));
        let ok = !name.trim().is_empty();
        if ui.add_enabled(ok, egui::Button::new("Save").corner_radius(6)).on_hover_text("Save the current options as a preset").clicked() {
            let n = name.trim().to_string();
            let opts = current.values().clone();
            s.presets.retain(|p| !(p.id == id && p.name == n));
            s.presets.push(Preset { name: n, id: id.to_string(), opts });
            name.clear();
        }
    });
}

/// Options of the selected effect (style, color, speed...). Changes apply live.
/// Many options (the clocks) are folded into Look / Time / Background sections.
fn options_panel(ui: &mut egui::Ui, s: &mut Settings, list: &[Entry], id: &str, preset_name: &mut String) {
    let opts = catalog::options(id);
    let is_clock = id.ends_with("-clock");
    if opts.is_empty() && !is_clock {
        return;
    }
    let label = list.iter().find(|e| e.id == id).map_or(id, |e| e.label);
    ui.add_space(4.0);
    egui::Frame::new().fill(CARD).corner_radius(10).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{label} options")).size(18.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if s.opts.contains_key(id) && ui.button("Reset").on_hover_text("Back to the defaults").clicked() {
                    s.opts.remove(id);
                }
                if !opts.is_empty() && ui.button("Surprise me").on_hover_text("Random look (keeps date, seconds and other switches)").clicked() {
                    surprise(s, id);
                }
            });
        });
        ui.add_space(4.0);
        let current = s.opts_for(id);
        let grouped = opts.len() > 6;
        let groups: Vec<&str> = if grouped { ["Look", "Time", "Background"].into_iter().filter(|g| opts.iter().any(|o| catalog::group(o.key) == *g) || (*g == "Time" && is_clock)).collect() } else { vec![""] };
        for g in groups {
            let body = |ui: &mut egui::Ui, s: &mut Settings| {
                for o in opts.iter().filter(|o| !grouped || catalog::group(o.key) == g) {
                    opt_row(ui, s, id, o, &current);
                }
                if is_clock && (!grouped || g == "Time") {
                    ui.horizontal_top(|ui| {
                        ui.add_sized([150.0, 28.0], egui::Label::new(RichText::new("Format").size(16.0)));
                        ui.checkbox(&mut s.clock_24h, RichText::new("24-hour").size(15.0));
                    });
                }
            };
            if grouped {
                egui::CollapsingHeader::new(RichText::new(g).size(16.5).strong()).id_salt(("opts", g)).default_open(true).show(ui, |ui| body(ui, s));
            } else {
                body(ui, s);
            }
        }
        if !opts.is_empty() {
            ui.separator();
            presets_row(ui, s, id, preset_name);
        }
    });
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).size(19.0).strong());
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(14.0).color(TEXT_DIM));
}

/// Label column + control, as one row of a settings grid.
fn row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.label(RichText::new(label).size(16.0));
    add(ui);
    ui.end_row();
}

/// Live deck mock-up plus a caption saying what it shows.
fn preview_block(ui: &mut egui::Ui, p: &mut Preview, s: &Settings, list: &[Entry], id: &str, hovering: bool, width: f32, src: Option<&mut u8>) {
    ui.add_space(6.0);
    ui.vertical_centered(|ui| {
        p.show(ui, id, &s.opts_for(id), width);
        let label = list.iter().find(|e| e.id == id).map_or("", |e| e.label);
        let what = if hovering { "Preview" } else { "Selected" };
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{what}: {label}")).size(14.0).color(TEXT_DIM));
            if let Some(src) = src {
                ui.add_space(12.0);
                ui.spacing_mut().item_spacing.x = 4.0;
                for (i, (name, tip)) in [("Live music", "What is playing now (a demo beat while silent)"), ("Demo beat", "A steady fake beat, so you can judge effects with nothing playing"), ("Quiet", "No sound: how it looks when the music stops")].into_iter().enumerate() {
                    let sel = *src == i as u8;
                    let t = RichText::new(name).size(13.5);
                    if ui.add(egui::Button::new(if sel { t.color(Color32::WHITE) } else { t }).selected(sel).corner_radius(6)).on_hover_text(tip).clicked() {
                        *src = i as u8;
                    }
                }
                p.set_source(*src);
            }
        });
    });
}

/// Options of the selected effect, plus the sound settings on the visualizer tab.
fn settings_block(ui: &mut egui::Ui, s: &mut Settings, devices: &mut Vec<String>, list: &[Entry], selected: &str, saver_tab: bool, preset_name: &mut String) {
    options_panel(ui, s, list, selected, preset_name);
    if saver_tab {
        return;
    }
    let _ = devices;
    hint(ui, "Audio device, sensitivity and a live level meter: Audio tab.");
}

const SENS_NAMES: [&str; 6] = ["", "Low", "Medium-low", "Medium", "High", "Very high"];

/// Audio tab: which device to listen to, a live meter, sensitivity and silence.
fn audio_tab(ui: &mut egui::Ui, s: &mut Settings, p: &mut Preview, devices: &mut Vec<String>) {
    heading(ui, "Audio device");
    egui::Grid::new("adev").num_columns(2).spacing([16.0, 12.0]).show(ui, |ui| {
        row(ui, "Listen to", |ui| {
            ui.horizontal(|ui| {
                let current = match s.device.as_deref() {
                    None => "Windows default output".to_string(),
                    Some(d) if d.starts_with(audio::REC) => format!("{} (recording)", audio::plain(d)),
                    Some(d) => d.to_string(),
                };
                egui::ComboBox::from_id_salt("dev").width(420.0).height(600.0).selected_text(current).show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.device, None, "Windows default output");
                    let section = |ui: &mut egui::Ui, t: &str| {
                        ui.add_space(6.0);
                        ui.label(RichText::new(t).size(13.5).color(TEXT_DIM));
                    };
                    section(ui, "Playback devices (what they play)");
                    for d in devices.iter().filter(|d| !d.starts_with(audio::REC)) {
                        ui.selectable_value(&mut s.device, Some(d.clone()), d);
                    }
                    section(ui, "Recording devices (captured directly)");
                    for d in devices.iter().filter(|d| d.starts_with(audio::REC)) {
                        ui.selectable_value(&mut s.device, Some(d.clone()), audio::plain(d));
                    }
                });
                if ui.button("Refresh").on_hover_text("Look for devices again (after plugging something in)").clicked() {
                    *devices = audio::device_names();
                }
            });
        });
    });
    if s.mode == "screensaver" {
        ui.add_space(6.0);
        ui.label(RichText::new("Mode is \"Screensaver only\", so the deck doesn't listen at all. Change it under When to show.").size(14.5).color(Color32::from_rgb(240, 190, 90)));
    }

    // live meter, fed by real sound only
    let (levels, heard, info, peak) = p.meter();
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        match &info {
            Some((name, fmt)) => {
                let (dot, txt) = if heard { (ACCENT, "Hearing sound") } else { (Color32::from_rgb(110, 110, 118), "Silent: play something to test") };
                let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 6.0, dot);
                ui.label(RichText::new(txt).size(15.0).strong());
                let kind = if name.starts_with(audio::REC) { "recording" } else { "playback" };
                ui.label(RichText::new(format!("  {}  ({kind}, {fmt})  peak {peak:.0} dB", audio::plain(name))).size(14.0).color(TEXT_DIM));
                if s.device.as_ref().is_some_and(|d| d != name) {
                    ui.label(RichText::new("(picked device not found, using the default)").size(14.0).color(Color32::from_rgb(240, 190, 90)));
                }
            }
            None => {
                ui.label(RichText::new("Couldn't open this device. Pick another one or press Refresh.").size(15.0).color(Color32::from_rgb(240, 110, 100)));
            }
        }
    });
    ui.add_space(6.0);
    let w = ui.available_width().min(720.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 140.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 10.0, Color32::from_rgb(14, 14, 17));
    let inner = rect.shrink(12.0);
    let n = levels.len().max(1);
    let bw = inner.width() / n as f32;
    for (i, &l) in levels.iter().enumerate() {
        let x = inner.left() + i as f32 * bw;
        let bh = (l.clamp(0.0, 1.0) * inner.height()).max(2.0);
        let t = i as f32 / n as f32;
        let col = if heard { Color32::from_rgb((40.0 + 200.0 * t) as u8, (220.0 - 90.0 * t) as u8, (160.0 + 60.0 * t) as u8) } else { Color32::from_rgb(55, 55, 62) };
        painter.rect_filled(egui::Rect::from_min_max(egui::pos2(x + 1.0, inner.bottom() - bh), egui::pos2(x + bw - 1.0, inner.bottom())), 1.0, col);
    }
    hint(ui, "Playback device: DeckViz hears what it plays. Recording device (a mic, or a mixer bus like Voicemeeter Out B1): captured directly.");

    heading(ui, "Sensitivity");
    egui::Grid::new("asens").num_columns(2).spacing([16.0, 12.0]).show(ui, |ui| {
        row(ui, "Sensitivity", |ui| {
            let name = SENS_NAMES[s.sensitivity.clamp(1, 5) as usize];
            ui.add(egui::Slider::new(&mut s.sensitivity, 1..=5).show_value(false).text(name));
        });
    });
    hint(ui, "Watch the meter: loud parts should reach near the top. Turn it up if the bars stay low, down if they're always maxed. The oscilloscope levels itself.");

    heading(ui, "Silence");
    egui::Grid::new("asil").num_columns(2).spacing([16.0, 12.0]).show(ui, |ui| {
        row(ui, "Quiet means", |ui| {
            ui.add(egui::Slider::new(&mut s.silence_secs, 2..=120).logarithmic(true).custom_formatter(|v, _| fmt_secs(v as u32)));
        });
    });
    hint(ui, "How long without sound before the screensaver takes over (Auto mode).");
}

/// The list of effects to pick from. Returns the hovered one.
fn cards_block(ui: &mut egui::Ui, s: &mut Settings, list: &'static [Entry], saver_tab: bool, p: &mut Preview) -> Option<&'static str> {
    let opts: Vec<catalog::Opts> = list.iter().map(|e| s.opts_for(e.id)).collect();
    if saver_tab {
        heading(ui, "Animation when it's quiet");
        effect_cards(ui, list, &mut s.screensaver, &opts, p)
    } else {
        heading(ui, "Effect while music plays");
        effect_cards(ui, list, &mut s.effect, &opts, p)
    }
}

fn hhmm(min: u32) -> String {
    format!("{:02}:{:02}", min / 60 % 24, min % 60)
}

/// Shuffle, night mode, pop-ups, focus timer, hotkey.
fn extras(ui: &mut egui::Ui, s: &mut Settings) {
    heading(ui, "Shuffle");
    ui.horizontal(|ui| {
        ui.checkbox(&mut s.shuffle_vis, "Rotate visualizers");
        ui.checkbox(&mut s.shuffle_savers, "Rotate screensavers");
    });
    egui::Grid::new("shuffle").num_columns(2).spacing([16.0, 12.0]).show(ui, |ui| {
        row(ui, "Switch every", |ui| {
            ui.add(egui::Slider::new(&mut s.shuffle_mins, 1..=60).suffix(" min"));
        });
    });
    egui::CollapsingHeader::new("Which ones (none ticked = all)").id_salt("shuffle_list").show(ui, |ui| {
        for (title, list) in [("Visualizers", catalog::VISUALIZERS), ("Screensavers", catalog::SCREENSAVERS)] {
            ui.label(RichText::new(title).strong());
            ui.horizontal_wrapped(|ui| {
                for e in list.iter().filter(|e| e.id != "off") {
                    let mut on = s.shuffle_list.iter().any(|x| x == e.id);
                    if ui.checkbox(&mut on, e.label).changed() {
                        s.shuffle_list.retain(|x| x != e.id);
                        if on {
                            s.shuffle_list.push(e.id.to_string());
                        }
                    }
                }
            });
        }
    });
    hint(ui, "The deck dims for a moment while it switches.");

    heading(ui, "Night mode");
    ui.checkbox(&mut s.night, "Dim red clock only, at night");
    egui::Grid::new("night").num_columns(2).spacing([16.0, 12.0]).show(ui, |ui| {
        row(ui, "From", |ui| {
            ui.add(egui::Slider::new(&mut s.night_from, 0..=1410).step_by(30.0).custom_formatter(|v, _| hhmm(v as u32)));
        });
        row(ui, "Until", |ui| {
            ui.add(egui::Slider::new(&mut s.night_to, 0..=1410).step_by(30.0).custom_formatter(|v, _| hhmm(v as u32)));
        });
    });
    hint(ui, "Brightness drops to 15 % and the visualizer stays off. Also in the tray menu.");

    heading(ui, "Pop-ups");
    hint(ui, "Volume and Now playing pop-ups have their own tab now: Pop-ups (with a live preview).");

    heading(ui, "Focus timer");
    ui.horizontal(|ui| {
        ui.add(egui::Slider::new(&mut s.timer_mins, 1..=90).suffix(" min"));
        let cmd = |c: &str| {
            let _ = std::fs::create_dir_all(settings::data_dir());
            let _ = std::fs::write(settings::timer_cmd_path(), c);
        };
        if ui.button("Start").on_hover_text("Shows the countdown on the deck right away").clicked() {
            cmd("start");
        }
        if ui.button("Stop").clicked() {
            cmd("stop");
        }
    });
    hint(ui, "Big mm:ss countdown, a light drains around the deck edge, and the deck flashes when time is up. Press a key to use the deck meanwhile; the timer keeps going.");

    heading(ui, "Hotkey");
    ui.checkbox(&mut s.hotkey, "Ctrl+Alt+N: next effect");

    heading(ui, "Updates");
    ui.checkbox(&mut s.auto_update, "Install updates automatically");
    ui.horizontal(|ui| {
        let status = std::fs::read_to_string(crate::update::status_path()).unwrap_or_else(|_| format!("DeckViz v{}", crate::update::VERSION));
        let offer = status.contains("is available");
        if ui.button(if offer { "Install now" } else { "Check now" }).clicked() {
            let _ = std::fs::create_dir_all(settings::data_dir());
            let _ = std::fs::write(crate::update::check_cmd_path(), if offer { "install" } else { "check" });
        }
        ui.label(RichText::new(status).size(14.5).color(TEXT_DIM));
    });
    hint(ui, "Checks GitHub releases at start and every 12 hours. Also in the tray menu.");
}

fn other_tab(ui: &mut egui::Ui, s: &mut Settings, tab: Tab) {
    match tab {
        Tab::General => {
            heading(ui, "Mode");
            let w = ui.available_width();
            for (id, title, desc) in [
                ("auto", "Auto", "Visualizer while music plays, screensaver when it's quiet."),
                ("visualizer", "Visualizer only", "The deck goes dark when it's quiet."),
                ("screensaver", "Screensaver only", "No audio capture at all. Lowest CPU."),
            ] {
                if card(ui, w, s.mode == id, title, desc) {
                    s.mode = id.to_string();
                }
            }
            heading(ui, "Timing");
            egui::Grid::new("timing").num_columns(2).spacing([16.0, 12.0]).show(ui, |ui| {
                row(ui, "Take over after", |ui| {
                    ui.add(egui::Slider::new(&mut s.idle_secs, 10..=1800).logarithmic(true).custom_formatter(|v, _| fmt_secs(v as u32)));
                });
            });
            hint(ui, "Take over after: time with no key presses. Elgato's own sleep starts at 5 min, so 4 min 50 s takes over just before it.");
            hint(ui, "How long silence lasts before the screensaver: Audio tab.");
            heading(ui, "When you're away");
            ui.checkbox(&mut s.pause_away, "Blank the deck when the PC is locked or the display is off");
            hint(ui, "Saves CPU. Untick to keep it running. A finished focus timer flashes either way.");
            extras(ui, s);
        }
        Tab::Display => {
            heading(ui, "Deck");
            egui::Grid::new("disp").num_columns(2).spacing([16.0, 12.0]).show(ui, |ui| {
                row(ui, "Brightness", |ui| {
                    ui.add(egui::Slider::new(&mut s.brightness, 5..=100).suffix(" %"));
                });
                row(ui, "Frame rate", |ui| {
                    ui.add(egui::Slider::new(&mut s.fps, 10..=60).suffix(" fps"));
                });
            });
            heading(ui, "Rendering");
            let w = ui.available_width();
            if card(ui, w, !s.gpu, "CPU", "Lowest RAM (~20 MB). Uses a little more CPU for the busy effects.") {
                s.gpu = false;
            }
            if card(ui, w, s.gpu, "GPU", "Least CPU, but ~150-400 MB more RAM while drawing. Freed when the deck is handed back.") {
                s.gpu = true;
            }
            hint(ui, "GPU only affects the music visualizers; screensavers always use the CPU.");
        }
        _ => {}
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.window_geometry(ui.ctx());
        // Pick up changes made from the tray menu.
        if self.last_poll.elapsed() >= Duration::from_millis(700) {
            self.last_poll = Instant::now();
            let t = file_time();
            if t != self.file_time {
                if let Ok(s) = Settings::read_file() {
                    self.file_time = t;
                    self.s = s;
                }
            }
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let before = self.s.clone();

        egui::Panel::top("top").frame(egui::Frame::new().fill(Color32::from_rgb(24, 25, 29)).inner_margin(Margin::symmetric(16, 12))).show(ui, |ui| {
            if let Some(error) = &self.save_error {
                ui.colored_label(Color32::LIGHT_RED, error);
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new("DeckViz").size(26.0).strong().color(ACCENT));
                ui.add_space(8.0);
                let on = &mut self.s.enabled;
                let txt = if *on { "On" } else { "Off" };
                if ui.add(egui::Button::new(RichText::new(txt).size(15.0)).selected(*on)).on_hover_text("Turn the visualizer on or off").clicked() {
                    *on = !*on;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let b = egui::Button::new(RichText::new("Show on deck now").size(16.0).strong().color(Color32::BLACK)).fill(ACCENT).corner_radius(8);
                    if ui.add(b).on_hover_text("Takes over the deck right away. Press any deck key to give it back.").clicked() {
                        let _ = std::fs::create_dir_all(settings::data_dir());
                        let _ = std::fs::write(settings::show_now_path(), b"1");
                        self.notice = Some(Instant::now());
                    }
                    if self.notice.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
                        ui.label(RichText::new("On the deck. Press any key to return.").color(ACCENT));
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                for (tab, name) in [(Tab::Visualizer, "Visualizer"), (Tab::Screensaver, "Screensaver"), (Tab::Scenes, "Scenes"), (Tab::Popups, "Pop-ups"), (Tab::Audio, "Audio"), (Tab::General, "When to show"), (Tab::Display, "Display")] {
                    let sel = self.tab == tab;
                    let t = RichText::new(name).size(17.0);
                    if ui.add(egui::Button::new(if sel { t.strong().color(Color32::WHITE) } else { t }).selected(sel).corner_radius(8)).clicked() {
                        self.tab = tab;
                    }
                }
            });
        });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::from_rgb(30, 31, 36)).inner_margin(Margin::symmetric(16, 8))).show(ui, |ui| {
            if self.tab == Tab::Scenes {
                ui.ctx().request_repaint_after(Duration::from_millis(33));
                let s = &mut self.s;
                let p = self.preview.get_or_insert_with(|| Preview::new(s.device.clone(), s.range_db()));
                p.audio(&s.device, s.range_db());
                scenes_tab(ui, s, &mut self.scene_ed, p, &mut self.preview_src);
                return;
            }
            if self.tab == Tab::Popups {
                ui.ctx().request_repaint_after(Duration::from_millis(33));
                let s = &mut self.s;
                let p = self.preview.get_or_insert_with(|| Preview::new(s.device.clone(), s.range_db()));
                p.audio(&s.device, s.range_db());
                popups_tab(ui, s, p, &mut self.pop_trigger, &mut self.pop_repeat);
                return;
            }
            if self.tab == Tab::Audio {
                ui.ctx().request_repaint_after(Duration::from_millis(33));
                let s = &mut self.s;
                let p = self.preview.get_or_insert_with(|| Preview::new(s.device.clone(), s.range_db()));
                p.audio(&s.device, s.range_db());
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    ui.set_max_width(760.0);
                    audio_tab(ui, s, p, &mut self.devices);
                    ui.add_space(12.0);
                });
                return;
            }
            if matches!(self.tab, Tab::Visualizer | Tab::Screensaver) && self.s.active_scene().is_some() {
                egui::Frame::new().fill(Color32::from_rgb(60, 52, 24)).corner_radius(8).inner_margin(Margin::symmetric(12, 6)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("The deck shows the scene \"{}\"; these picks are used when the scene is off.", self.s.scene)).size(14.5));
                        if ui.button("Turn scene off").clicked() {
                            self.s.scene.clear();
                        }
                        if ui.button("Edit scene").clicked() {
                            self.scene_ed.edit = self.s.scenes.iter().position(|x| x.name == self.s.scene).unwrap_or(0);
                            self.tab = Tab::Scenes;
                        }
                    });
                });
                ui.add_space(4.0);
            }
            let (list, saver_tab) = match self.tab {
                Tab::Visualizer => (catalog::VISUALIZERS, false),
                Tab::Screensaver => (catalog::SCREENSAVERS, true),
                _ => {
                    // no preview on these tabs: stop rendering and release audio capture
                    self.preview = None;
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        ui.set_max_width(760.0);
                        other_tab(ui, &mut self.s, self.tab);
                        ui.add_space(12.0);
                    });
                    return;
                }
            };
            ui.ctx().request_repaint_after(Duration::from_millis(33));
            let s = &mut self.s;
            let selected = if saver_tab { s.screensaver.clone() } else { s.effect.clone() };
            let shown = self.hover.map(str::to_string).unwrap_or_else(|| selected.clone());
            let hovering = self.hover.is_some();
            let p = self.preview.get_or_insert_with(|| Preview::new(s.device.clone(), s.range_db()));
            p.audio(&s.device, s.range_db());
            let devices = &mut self.devices;
            let preset_name = &mut self.preset_name;
            let src = if saver_tab { None } else { Some(&mut self.preview_src) };
            if saver_tab {
                p.set_source(2); // screensavers run when it is quiet
            }
            let mut hover = None;
            let avail = ui.available_width();
            if avail >= 980.0 {
                // wide: preview + options on the left, the effect list on the right
                let left_w = (avail * 0.52).min(700.0);
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(left_w);
                        preview_block(ui, p, s, list, &shown, hovering, left_w, src);
                        egui::ScrollArea::vertical().id_salt("left").auto_shrink(false).show(ui, |ui| {
                            settings_block(ui, s, devices, list, &selected, saver_tab, preset_name);
                            ui.add_space(12.0);
                        });
                    });
                    ui.add_space(14.0);
                    ui.vertical(|ui| {
                        egui::ScrollArea::vertical().id_salt("right").auto_shrink(false).show(ui, |ui| {
                            hover = cards_block(ui, s, list, saver_tab, p);
                            ui.add_space(12.0);
                        });
                    });
                });
            } else {
                preview_block(ui, p, s, list, &shown, hovering, avail.min(640.0), src);
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    settings_block(ui, s, devices, list, &selected, saver_tab, preset_name);
                    hover = cards_block(ui, s, list, saver_tab, p);
                    ui.add_space(12.0);
                });
            }
            self.hover = hover;
        });

        if self.s != before {
            self.file_time = None;
            self.save_error = self.s.save_file(&before).err().map(|e| {
                self.s = before;
                format!("Changes not saved: {e}")
            });
        }
    }
}

// ---------------- Scenes tab: layer list, deck editor (drag to move / resize), layer properties ----------------

/// Scene editor state kept between frames.
#[derive(Default)]
struct SceneEd {
    /// Index of the scene being edited.
    edit: usize,
    layer: Option<usize>,
    /// (layer, resizing?, grab offset column, grab offset row)
    drag: Option<(usize, bool, i32, i32)>,
}

const LAYER_COLORS: [Color32; 8] = [
    Color32::from_rgb(46, 196, 140),
    Color32::from_rgb(90, 160, 255),
    Color32::from_rgb(255, 196, 60),
    Color32::from_rgb(255, 92, 138),
    Color32::from_rgb(176, 91, 224),
    Color32::from_rgb(255, 150, 70),
    Color32::from_rgb(120, 224, 120),
    Color32::from_rgb(220, 220, 220),
];

fn layer_color(i: usize) -> Color32 {
    LAYER_COLORS[i % LAYER_COLORS.len()]
}

/// Default block for a new layer of `kind`.
fn new_layer(kind: &str) -> Layer {
    let (w, h) = match kind {
        "el-button" => (1, 1),
        "el-text" | "el-meter" => (4, 1),
        "el-np" | "el-image" => (2, 2),
        _ => (8, 4),
    };
    let mut l = Layer::new(kind, 0, 0, w, h);
    match kind {
        "el-text" => {
            l.text = "{artist} - {title}".into();
            l.blend = 4;
        }
        "el-solid" => {
            l.blend = 3;
        }
        _ if catalog::is_canvas(kind) || kind.starts_with("el-") => {}
        _ => {}
    }
    l
}

fn unique_name(s: &Settings, base: &str) -> String {
    if !s.scenes.iter().any(|x| x.name == base) {
        return base.to_string();
    }
    (2..).map(|i| format!("{base} {i}")).find(|n| !s.scenes.iter().any(|x| x.name == *n)).unwrap()
}

/// Choice buttons in a row; returns true when changed.
fn choice_row(ui: &mut egui::Ui, items: &[&str], v: &mut u8) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
        for (i, name) in items.iter().enumerate() {
            let sel = *v as usize == i;
            let t = RichText::new(*name).size(14.5);
            if ui.add(egui::Button::new(if sel { t.color(Color32::WHITE) } else { t }).selected(sel).corner_radius(6)).clicked() {
                *v = i as u8;
                changed = true;
            }
        }
    });
    changed
}

fn scenes_tab(ui: &mut egui::Ui, s: &mut Settings, ed: &mut SceneEd, p: &mut Preview, src: &mut u8) {
    // ---- header: pick / name / new / delete / use on deck
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Scene").size(18.0).strong());
        if s.scenes.is_empty() {
            ui.label(RichText::new("No scenes yet.").color(TEXT_DIM));
        } else {
            ed.edit = ed.edit.min(s.scenes.len() - 1);
            let cur = s.scenes[ed.edit].name.clone();
            egui::ComboBox::from_id_salt("scene_pick").width(200.0).selected_text(&cur).show_ui(ui, |ui| {
                for (i, sc) in s.scenes.iter().enumerate() {
                    if ui.selectable_label(i == ed.edit, &sc.name).clicked() {
                        ed.edit = i;
                        ed.layer = None;
                    }
                }
            });
            let mut name = cur.clone();
            if ui.add(egui::TextEdit::singleline(&mut name).desired_width(160.0).hint_text("Name")).changed() {
                let name = name.trim().to_string();
                if !name.is_empty() && !s.scenes.iter().any(|x| x.name == name) {
                    if s.scene == cur {
                        s.scene = name.clone();
                    }
                    s.scenes[ed.edit].name = name;
                }
            }
        }
        if ui.button("New").on_hover_text("An empty scene with one spectrum layer").clicked() {
            let name = unique_name(s, "My scene");
            s.scenes.push(SceneDef { name, layers: vec![Layer::new("hd-spectrum", 0, 0, 8, 4)] });
            ed.edit = s.scenes.len() - 1;
            ed.layer = Some(0);
        }
        if !s.scenes.is_empty() {
            if ui.button("Duplicate").clicked() {
                let mut c = s.scenes[ed.edit].clone();
                c.name = unique_name(s, &c.name);
                s.scenes.push(c);
                ed.edit = s.scenes.len() - 1;
            }
            if ui.button("Delete").on_hover_text("Delete this scene").clicked() {
                let gone = s.scenes.remove(ed.edit);
                if s.scene == gone.name {
                    s.scene.clear();
                }
                ed.edit = ed.edit.saturating_sub(1);
                ed.layer = None;
            }
        }
        if !s.scenes.iter().any(|x| settings::starter_scenes().iter().any(|st| st.name == x.name)) && ui.button("Add examples").clicked() {
            s.scenes.extend(settings::starter_scenes());
        }
        if s.scenes.is_empty() {
            return;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let name = s.scenes[ed.edit].name.clone();
            let on = s.scene == name;
            let b = if on {
                egui::Button::new(RichText::new("On the deck").size(16.0).strong().color(Color32::BLACK)).fill(ACCENT).corner_radius(8)
            } else {
                egui::Button::new(RichText::new("Use on deck").size(16.0)).corner_radius(8)
            };
            let tip = if on { "Click to go back to the plain visualizer and screensaver" } else { "Show this scene instead of the plain visualizer and screensaver" };
            if ui.add(b).on_hover_text(tip).clicked() {
                s.scene = if on { String::new() } else { name };
            }
            if !s.scene.is_empty() && !on {
                ui.label(RichText::new(format!("Deck shows: {}", s.scene)).color(TEXT_DIM));
            }
        });
    });
    if s.scenes.is_empty() {
        hint(ui, "A scene stacks effects and elements (clock, text, album art, buttons) on blocks of keys.");
        return;
    }
    ui.add_space(4.0);

    let avail = ui.available_width();
    let (list_w, props_w) = (250.0, 340.0);
    let wide = avail >= 1150.0;
    let deck_w = if wide { avail - list_w - props_w - 48.0 } else { avail - list_w - 24.0 };
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(list_w);
            egui::ScrollArea::vertical().id_salt("layers").max_height(ui.available_height()).show(ui, |ui| layer_list(ui, s, ed));
        });
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.set_width(deck_w);
            deck_editor(ui, s, ed, p, deck_w);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new("Sound:").size(14.0).color(TEXT_DIM));
                for (i, name) in ["Live music", "Demo beat", "Quiet"].into_iter().enumerate() {
                    let sel = *src == i as u8;
                    let t = RichText::new(name).size(13.5);
                    if ui.add(egui::Button::new(if sel { t.color(Color32::WHITE) } else { t }).selected(sel).corner_radius(6)).clicked() {
                        *src = i as u8;
                    }
                }
                p.set_source(*src);
            });
            hint(ui, "Drag a layer to move it, drag its corner dot to resize. Everything snaps to keys and shows on the deck right away.");
            if !wide {
                egui::ScrollArea::vertical().id_salt("props").show(ui, |ui| layer_props(ui, s, ed));
            }
        });
        if wide {
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.set_width(props_w);
                egui::ScrollArea::vertical().id_salt("props").auto_shrink(false).show(ui, |ui| layer_props(ui, s, ed));
            });
        }
    });
}

fn layer_list(ui: &mut egui::Ui, s: &mut Settings, ed: &mut SceneEd) {
    let layers = &mut s.scenes[ed.edit].layers;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Layers").size(17.0).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button(RichText::new("+ Add").strong(), |ui| {
                ui.set_min_width(220.0);
                for (group, entries) in catalog::layer_groups() {
                    ui.label(RichText::new(group).size(13.5).color(TEXT_DIM));
                    for e in entries {
                        if ui.button(e.label).on_hover_text(e.desc).clicked() {
                            layers.push(new_layer(e.id));
                            ed.layer = Some(layers.len() - 1);
                            ui.close();
                        }
                    }
                    ui.separator();
                }
            });
        });
    });
    hint(ui, "Top of the list draws on top.");
    let n = layers.len();
    let mut action: Option<(usize, u8)> = None; // 0 select, 1 up, 2 down, 3 hide, 4 delete
    for i in (0..n).rev() {
        let l = &layers[i];
        let sel = ed.layer == Some(i);
        let fill = if sel { CARD_ON } else { CARD };
        let stroke = if sel { Stroke::new(1.5, ACCENT) } else { Stroke::new(1.0, Color32::from_gray(55)) };
        let resp = ui.scope_builder(egui::UiBuilder::new().id_salt(("scene_layer", i)).sense(egui::Sense::click()), |ui| egui::Frame::new().fill(fill).stroke(stroke).corner_radius(8).inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 30.0), egui::Sense::hover());
                let c = layer_color(i);
                ui.painter().rect_filled(r, 3.0, if l.hidden { c.gamma_multiply(0.25) } else { c });
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let mut t = RichText::new(catalog::label(&l.kind)).size(15.0).strong();
                    if l.hidden {
                        t = t.color(TEXT_DIM).strikethrough();
                    }
                    ui.label(t);
                    let when = scene::WHEN[l.when.min(2) as usize];
                    ui.label(RichText::new(format!("{}x{} keys . {when}", l.w, l.h)).size(12.5).color(TEXT_DIM));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if icon_button(ui, Icon::Delete).on_hover_text("Delete").clicked() {
                        action = Some((i, 4));
                    }
                    if icon_button(ui, if l.hidden { Icon::Hidden } else { Icon::Eye }).on_hover_text(if l.hidden { "Show" } else { "Hide" }).clicked() {
                        action = Some((i, 3));
                    }
                    if i > 0 && icon_button(ui, Icon::Down).on_hover_text("Move down").clicked() {
                        action = Some((i, 2));
                    }
                    if i + 1 < n && icon_button(ui, Icon::Up).on_hover_text("Move up").clicked() {
                        action = Some((i, 1));
                    }
                });
            });
        }));
        if action.is_none() && resp.response.clicked() {
            action = Some((i, 0));
        }
    }
    if let Some((i, a)) = action {
        match a {
            1 => {
                layers.swap(i, i + 1);
                ed.layer = Some(i + 1);
            }
            2 => {
                layers.swap(i, i - 1);
                ed.layer = Some(i - 1);
            }
            3 => layers[i].hidden = !layers[i].hidden,
            4 => {
                layers.remove(i);
                ed.layer = match ed.layer {
                    Some(j) if j == i => None,
                    Some(j) if j > i => Some(j - 1),
                    o => o,
                };
            }
            _ => ed.layer = Some(i),
        }
    }
    if n == 0 {
        hint(ui, "Empty. Use + Add.");
    }
}

fn deck_editor(ui: &mut egui::Ui, s: &mut Settings, ed: &mut SceneEd, p: &mut Preview, width: f32) {
    let g = p.geo();
    let w = width - 24.0;
    let h = w * g.h as f32 / g.w as f32;
    let (outer, resp) = ui.allocate_exact_size(egui::vec2(width, h + 24.0), egui::Sense::click_and_drag());
    let img = outer.shrink(12.0);
    let def = s.scenes[ed.edit].clone();
    p.scene(ui, &def, s.clock_24h, img);

    let scale = img.width() / g.w as f32;
    let cell = (g.key + g.gap) as f32 * scale;
    let gap = g.gap as f32 * scale;
    let (cols, rows) = (g.cols as i32, g.rows as i32);
    let block = |l: &Layer| egui::Rect::from_min_size(img.min + egui::vec2(l.x as f32 * cell, l.y as f32 * cell), egui::vec2(l.w as f32 * cell - gap, l.h as f32 * cell - gap));
    let to_cell = |pos: egui::Pos2| (((pos.x - img.min.x) / cell).floor() as i32, ((pos.y - img.min.y) / cell).floor() as i32);
    let layers = &mut s.scenes[ed.edit].layers;
    let inside = |l: &Layer, c: i32, r: i32| !l.hidden && c >= l.x as i32 && c < (l.x + l.w) as i32 && r >= l.y as i32 && r < (l.y + l.h) as i32;
    let sel = ed.layer.filter(|&i| i < layers.len());
    let on_handle = |pos: egui::Pos2, layers: &[Layer]| sel.is_some_and(|i| pos.distance(block(&layers[i]).right_bottom()) < 16.0);

    if let Some(pos) = resp.hover_pos() {
        let (c, r) = to_cell(pos);
        if on_handle(pos, layers) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
        } else if layers.iter().any(|l| inside(l, c, r)) {
            ui.ctx().set_cursor_icon(if ed.drag.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        }
    }
    if resp.drag_started() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let (c, r) = to_cell(pos);
            if on_handle(pos, layers) {
                ed.drag = Some((sel.unwrap(), true, 0, 0));
            } else {
                let pick = sel.filter(|&i| inside(&layers[i], c, r)).or_else(|| layers.iter().rposition(|l| inside(l, c, r)));
                if let Some(i) = pick {
                    ed.layer = Some(i);
                    ed.drag = Some((i, false, c - layers[i].x as i32, r - layers[i].y as i32));
                }
            }
        }
    }
    if let (Some((i, resize, dc, dr)), Some(pos)) = (ed.drag, resp.interact_pointer_pos()) {
        if resp.dragged() && i < layers.len() {
            let l = &mut layers[i];
            if resize {
                let fw = ((pos.x - img.min.x + gap) / cell - l.x as f32).round() as i32;
                let fh = ((pos.y - img.min.y + gap) / cell - l.y as f32).round() as i32;
                l.w = fw.clamp(1, cols - l.x as i32) as u8;
                l.h = fh.clamp(1, rows - l.y as i32) as u8;
            } else {
                let (c, r) = to_cell(pos);
                l.x = (c - dc).clamp(0, cols - l.w as i32) as u8;
                l.y = (r - dr).clamp(0, rows - l.h as i32) as u8;
            }
        }
    }
    if resp.drag_stopped() {
        ed.drag = None;
    }
    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let (c, r) = to_cell(pos);
            ed.layer = layers.iter().rposition(|l| inside(l, c, r));
        }
    }

    // outlines: every layer faintly, the selected one bold with a resize dot
    let painter = ui.painter_at(outer);
    for (i, l) in layers.iter().enumerate() {
        if l.hidden || Some(i) == ed.layer {
            continue;
        }
        painter.rect_stroke(block(l).expand(3.0), 6.0, Stroke::new(1.0, layer_color(i).gamma_multiply(0.45)), egui::StrokeKind::Outside);
    }
    if let Some(i) = ed.layer.filter(|&i| i < layers.len()) {
        let r = block(&layers[i]).expand(5.0);
        let c = layer_color(i);
        painter.rect_stroke(r, 7.0, Stroke::new(2.5, c), egui::StrokeKind::Outside);
        painter.circle_filled(block(&layers[i]).right_bottom(), 7.0, c);
        painter.circle_stroke(block(&layers[i]).right_bottom(), 7.0, Stroke::new(1.5, Color32::BLACK));
        let label = catalog::label(&layers[i].kind);
        let tp = r.left_top() + egui::vec2(6.0, -2.0);
        let galley = painter.layout_no_wrap(label.to_string(), FontId::proportional(13.0), Color32::BLACK);
        let bg = egui::Rect::from_min_size(tp - egui::vec2(4.0, 16.0), galley.size() + egui::vec2(8.0, 2.0));
        painter.rect_filled(bg, 4.0, c);
        painter.galley(tp - egui::vec2(0.0, 15.0), galley, Color32::BLACK);
    }
}

/// Text tokens that fill in live.
const TOKENS: &[(&str, &str)] = &[("{title}", "Song title"), ("{artist}", "Artist"), ("{time}", "Clock"), ("{date}", "14 Nov"), ("{day}", "Sat 14"), ("{vol}", "Windows volume")];

fn layer_props(ui: &mut egui::Ui, s: &mut Settings, ed: &mut SceneEd) {
    let h24 = &mut s.clock_24h;
    let layers = &mut s.scenes[ed.edit].layers;
    let Some(i) = ed.layer.filter(|&i| i < layers.len()) else {
        egui::Frame::new().fill(CARD).corner_radius(10).inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("No layer selected").size(17.0).strong());
            hint(ui, "Click a layer on the deck or in the list to change it.");
            hint(ui, "Ideas: a clock on top of a visualizer with Screen blend, album art in a corner, play/next buttons on the top row, a Solid black layer with Multiply to dim a busy effect.");
        });
        return;
    };
    let l = &mut layers[i];
    egui::Frame::new().fill(CARD).corner_radius(10).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width() - 12.0);
        ui.spacing_mut().slider_width = (ui.available_width() - 80.0).max(80.0);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 22.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 3.0, layer_color(i));
            ui.label(RichText::new(catalog::label(&l.kind)).size(18.0).strong());
        });
        let desc = catalog::ELEMENTS.iter().chain(catalog::VISUALIZERS).chain(catalog::SCREENSAVERS).find(|e| e.id == l.kind).map_or("", |e| e.desc);
        hint(ui, desc);
        ui.add_space(4.0);
        let lab = |ui: &mut egui::Ui, t: &str| {
            ui.label(RichText::new(t).size(13.5).color(TEXT_DIM));
        };
        lab(ui, "Source");
        egui::ComboBox::from_id_salt(("kind", i)).width(ui.available_width() - 8.0).selected_text(catalog::label(&l.kind)).show_ui(ui, |ui| {
            for (group, entries) in catalog::layer_groups() {
                ui.label(RichText::new(group).size(13.0).color(TEXT_DIM));
                for e in entries {
                    if ui.selectable_label(l.kind == e.id, e.label).clicked() && l.kind != e.id {
                        l.kind = e.id.to_string();
                        l.opts.clear();
                    }
                }
            }
        });
        lab(ui, "Block (column, row, width, height in keys)");
        ui.horizontal(|ui| {
            let mut x = l.x + 1;
            let mut y = l.y + 1;
            ui.add(egui::DragValue::new(&mut x).range(1..=8).prefix("col "));
            ui.add(egui::DragValue::new(&mut y).range(1..=4).prefix("row "));
            ui.add(egui::DragValue::new(&mut l.w).range(1..=8).suffix(" w"));
            ui.add(egui::DragValue::new(&mut l.h).range(1..=4).suffix(" h"));
            l.x = x - 1;
            l.y = y - 1;
            l.w = l.w.clamp(1, 8);
            l.h = l.h.clamp(1, 4);
            l.x = l.x.min(8 - l.w);
            l.y = l.y.min(4 - l.h);
            if ui.small_button("Full").on_hover_text("Whole deck").clicked() {
                (l.x, l.y, l.w, l.h) = (0, 0, 8, 4);
            }
        });
        lab(ui, "Show when");
        choice_row(ui, scene::WHEN, &mut l.when);
        lab(ui, "Blend with the layers below");
        choice_row(ui, scene::BLENDS, &mut l.blend);
        lab(ui, "Opacity");
        ui.add(egui::Slider::new(&mut l.opacity, 0.05..=1.0).show_value(true));
        ui.checkbox(&mut l.hidden, "Hidden");

        if l.kind == "el-text" {
            ui.separator();
            lab(ui, "Text");
            ui.add(egui::TextEdit::singleline(&mut l.text).desired_width(ui.available_width() - 8.0).hint_text("Type, or insert a live value below"));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                for (tok, tip) in TOKENS {
                    if ui.small_button(*tok).on_hover_text(*tip).clicked() {
                        if !l.text.is_empty() && !l.text.ends_with(' ') {
                            l.text.push(' ');
                        }
                        l.text.push_str(tok);
                    }
                }
            });
        }
        if l.kind == "el-image" {
            ui.separator();
            lab(ui, "Picture or GIF file");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut l.text).desired_width(ui.available_width() - 90.0).hint_text("C:\\path\\to\\image.gif"));
                if ui.button("Browse...").clicked() {
                    if let Some(f) = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg", "gif", "bmp", "webp"]).pick_file() {
                        l.text = f.display().to_string();
                    }
                }
            });
        }
        let opts = catalog::options(&l.kind);
        if !opts.is_empty() || l.kind.ends_with("-clock") {
            ui.separator();
            let current = catalog::Opts::new(&l.kind, Some(&l.opts), *h24);
            for o in opts {
                lab(ui, o.label);
                let mut v = current.get(o.key);
                if opt_widget(ui, o, &mut v) {
                    l.opts.insert(o.key.to_string(), v);
                }
            }
            if l.kind.ends_with("-clock") {
                ui.checkbox(h24, "24-hour clock");
            }
            if !l.opts.is_empty() && ui.button("Reset options").clicked() {
                l.opts.clear();
            }
        }
    });
}

#[derive(Clone, Copy)]
enum Icon {
    Up,
    Down,
    Eye,
    Hidden,
    Delete,
}

/// Small painted icon button (the UI font has no symbols).
fn icon_button(ui: &mut egui::Ui, icon: Icon) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
    let col = if resp.hovered() { Color32::WHITE } else { TEXT_DIM };
    if resp.hovered() {
        ui.painter().rect_filled(r, 4.0, Color32::from_gray(64));
    }
    let p = ui.painter();
    let c = r.center();
    let st = Stroke::new(1.6, col);
    let v = |x: f32, y: f32| c + egui::vec2(x, y);
    match icon {
        Icon::Up => {
            p.add(egui::Shape::convex_polygon(vec![v(0.0, -5.0), v(5.5, 3.5), v(-5.5, 3.5)], col, Stroke::NONE));
        }
        Icon::Down => {
            p.add(egui::Shape::convex_polygon(vec![v(-5.5, -3.5), v(5.5, -3.5), v(0.0, 5.0)], col, Stroke::NONE));
        }
        Icon::Eye | Icon::Hidden => {
            let pts: Vec<egui::Pos2> = (0..=16).map(|i| {
                let a = i as f32 / 16.0 * std::f32::consts::TAU;
                v(7.0 * a.cos(), 4.0 * a.sin())
            }).collect();
            p.add(egui::Shape::closed_line(pts, st));
            p.circle_filled(c, 2.2, col);
            if matches!(icon, Icon::Hidden) {
                p.line_segment([v(-7.0, 6.0), v(7.0, -6.0)], st);
            }
        }
        Icon::Delete => {
            p.line_segment([v(-4.5, -4.5), v(4.5, 4.5)], st);
            p.line_segment([v(-4.5, 4.5), v(4.5, -4.5)], st);
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Pop-ups tab: live preview of the volume / Now Playing pop-ups over the current visualizer,
/// plus their settings. Changing a setting replays that pop-up.
fn popups_tab(ui: &mut egui::Ui, s: &mut Settings, p: &mut Preview, trigger: &mut Option<u8>, repeat: &mut bool) {
    let before = s.popups.clone();
    let id = s.effect.clone();
    let avail = ui.available_width();
    let width = avail.min(720.0);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.vertical_centered(|ui| {
            p.popups(ui, &id, &s.opts_for(&id), &s.popups, width, trigger.take(), *repeat);
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - 470.0) * 0.5).max(0.0));
                if ui.button(RichText::new("Show volume").size(15.0)).clicked() {
                    *trigger = Some(0);
                }
                if ui.button(RichText::new("Show now playing").size(15.0)).clicked() {
                    *trigger = Some(1);
                }
                ui.checkbox(repeat, "Repeat");
            });
            hint(ui, "Preview over your current visualizer. Now playing uses the song that's playing, or a made-up one.");
        });
        ui.add_space(8.0);
        let col_w = ((ui.available_width() - 40.0) * 0.5).max(300.0);
        let card = |ui: &mut egui::Ui, add: &mut dyn FnMut(&mut egui::Ui)| {
            egui::Frame::new().fill(CARD).corner_radius(10).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_width(col_w - 28.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().slider_width = (col_w - 200.0).max(120.0);
                    add(ui);
                });
            });
        };
        let label = |ui: &mut egui::Ui, t: &str| {
            ui.add_space(4.0);
            ui.label(RichText::new(t).size(15.0).color(TEXT_DIM));
        };
        ui.horizontal_top(|ui| {
            card(ui, &mut |ui| {
                ui.checkbox(&mut s.volume_popup, RichText::new("Volume").size(17.0).strong());
                hint(ui, "When the Windows volume changes.");
                ui.add_enabled_ui(s.volume_popup, |ui| {
                    let o = &mut s.popups;
                    label(ui, "Style");
                    choice_row(ui, &["Bar", "Key blocks", "Thin strip"], &mut o.vol_style);
                    label(ui, "Colour");
                    choice_row(ui, &["Green to red", "Cyan", "White", "Amber", "Pink"], &mut o.vol_color);
                    label(ui, "Stays for");
                    ui.add(egui::Slider::new(&mut o.vol_secs, 0.5..=5.0).step_by(0.1).suffix(" s"));
                    label(ui, "Darken the deck behind");
                    ui.add(egui::Slider::new(&mut o.vol_dim, 0.0..=1.0).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)));
                    ui.add_space(4.0);
                    ui.checkbox(&mut o.vol_number, "Show the number");
                });
            });
            ui.add_space(8.0);
            card(ui, &mut |ui| {
                ui.checkbox(&mut s.now_playing, RichText::new("Now playing").size(17.0).strong());
                hint(ui, "When the song changes.");
                ui.add_enabled_ui(s.now_playing, |ui| {
                    let o = &mut s.popups;
                    label(ui, "Show");
                    choice_row(ui, &["Cover, then title", "Cover only", "Title only"], &mut o.np_show);
                    if o.np_show != 2 {
                        label(ui, "Key gaps");
                        choice_row(ui, &["Skip (all detail)", "Half", "Real (true shape)"], &mut o.np_gaps);
                        label(ui, "Cover for");
                        ui.add(egui::Slider::new(&mut o.np_art_secs, 1.0..=10.0).step_by(0.5).suffix(" s"));
                    }
                    if o.np_show != 1 {
                        label(ui, "Text colour");
                        choice_row(ui, &["White + cyan", "Amber", "Green", "Pink + violet"], &mut o.np_color);
                        label(ui, "Scroll speed");
                        ui.add(egui::Slider::new(&mut o.np_speed, 0.4..=2.5).step_by(0.05).custom_formatter(|v, _| format!("{v:.2}x")));
                        label(ui, "Darken behind the text");
                        ui.add(egui::Slider::new(&mut o.np_dim, 0.0..=1.0).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)));
                        ui.add_space(4.0);
                        ui.checkbox(&mut o.np_artist, "Show the artist (second line)");
                    }
                });
            });
        });
        ui.add_space(6.0);
        hint(ui, "Only while DeckViz is showing on the deck. Works with Spotify, browsers and other players that show up in the Windows volume flyout.");
        if ui.button("Reset to defaults").clicked() {
            s.popups = settings::PopupOpts::default();
        }
    });
    let (a, b) = (&before, &s.popups);
    if (a.vol_style, a.vol_color, a.vol_secs, a.vol_dim, a.vol_number) != (b.vol_style, b.vol_color, b.vol_secs, b.vol_dim, b.vol_number) {
        *trigger = Some(0);
    } else if a != b {
        *trigger = Some(1);
    }
}

impl App {
    /// First run: grow the window to suit the screen. Afterwards: remember where it is and how big.
    fn window_geometry(&mut self, ctx: &egui::Context) {
        let (mon, outer, inner, max, min) = ctx.input(|i| {
            let v = i.viewport();
            (v.monitor_size, v.outer_rect, v.inner_rect, v.maximized.unwrap_or(false), v.minimized.unwrap_or(false))
        });
        if self.fit_screen {
            let Some(mon) = mon else { return };
            self.fit_screen = false;
            // ~82 % of the screen, at least the old 1300 x 860, at most 1900 x 1200, never past 94 %
            let w = (mon.x * 0.82).clamp(1300.0, 1900.0).min(mon.x * 0.94);
            let h = (mon.y * 0.82).clamp(860.0, 1200.0).min(mon.y * 0.90);
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(((mon.x - w) * 0.5).max(0.0), ((mon.y - h) * 0.42).max(0.0))));
            self.win_check = Instant::now();
            return;
        }
        if self.win_check.elapsed() < Duration::from_millis(800) || min {
            return;
        }
        self.win_check = Instant::now();
        let (Some(o), Some(r)) = (outer, inner) else { return };
        let mut st = self.win.unwrap_or_default();
        st.max = max;
        if !max {
            // keep the normal size while maximized, so un-maximizing next time goes back to it
            st = WinState { x: o.min.x, y: o.min.y, w: r.width(), h: r.height(), max };
        }
        if self.win != Some(st) {
            self.win = Some(st);
            let _ = std::fs::create_dir_all(settings::data_dir());
            if let Ok(j) = serde_json::to_string(&st) {
                let _ = std::fs::write(win_path(), j);
            }
        }
    }
}

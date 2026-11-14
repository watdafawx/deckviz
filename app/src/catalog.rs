//! Every effect the user can pick, with a one-line description and its options
//! (tray menu + settings window). Option values are stored as f32 (choice index or slider value).
use std::collections::BTreeMap;

pub struct Entry {
    pub id: &'static str,
    pub label: &'static str,
    pub desc: &'static str,
}

const fn e(id: &'static str, label: &'static str, desc: &'static str) -> Entry {
    Entry { id, label, desc }
}

pub const VISUALIZERS: &[Entry] = &[
    e("hd-ripples", "Ripples", "Bass hits splash colored rings out of random keys."),
    e("cv-clock", "Clock", "The time, pulsing or filling up like EQ bars with the music."),
    e("hd-spectrum", "Spectrum", "48 smooth bars across the deck with falling peak caps."),
    e("hd-scope", "Oscilloscope", "The live waveform as a glowing line, auto-levelled."),
    e("hd-radial", "Radial", "A ring of bars around a core that pulses with the bass."),
    e("hd-tunnel", "Tunnel", "Rings fly toward you on the beat; stripes light up per frequency."),
    e("hd-plasma", "Plasma", "Flowing color field; speeds up with energy, shifts hue on bass."),
    e("bars", "Bars (classic)", "One bar per key column. Lightest option (pre-drawn tiles)."),
    e("mirror", "Mirror (classic)", "Bars growing out from the middle rows."),
    e("pulse", "Pulse (classic)", "Whole-deck color pulse per frequency band."),
];

pub const SCREENSAVERS: &[Entry] = &[
    e("ss-clock", "Clock", "The time across the whole deck: segments, LED dots, glow or analog."),
    e("ss-matrix", "Matrix", "Green code rain in fine glyphs, streaming across every key."),
    e("ss-starfield", "Starfield", "Fly through space: stars stream out from the center."),
    e("ss-aurora", "Aurora", "Northern lights: green and violet curtains drifting across."),
    e("ss-fireflies", "Fireflies", "Soft glowing dots wander and pulse from key to key."),
    e("ss-life", "Game of Life", "Conway's cells live and die by their neighbors; gliders crawl across keys."),
    e("ss-mystify", "Mystify", "The classic Windows screensaver: bouncing lines with trails."),
    e("ss-fire", "Fire", "Pixel flames rising from the bottom keys."),
    e("ss-snow", "Snow", "Flakes drift down and pile up along the bottom row."),
    e("hd-plasma", "Plasma", "Slow flowing color field."),
    e("rain", "Rain (classic)", "Green code rain down the key columns."),
    e("waves", "Waves (classic)", "Rainbow color waves drifting across the keys."),
    e("twinkle", "Twinkle (classic)", "Stars fading in and out on random keys."),
    e("off", "Off", "Screen dark when quiet."),
];

/// Scene-only elements (see `scene.rs`).
pub const ELEMENTS: &[Entry] = &[
    e("el-text", "Text", "Your text in LED dots, scrolling or still. {title} {artist} {time} {date} {day} {vol} fill in live."),
    e("el-np", "Now playing", "Album art of the song that is playing."),
    e("el-meter", "Meter", "Windows volume, loudness or bass as a bar."),
    e("el-button", "Button", "A key that works while the scene shows: play/pause, next track, volume, next scene."),
    e("el-image", "Image / GIF", "A picture or animated GIF from a file."),
    e("el-solid", "Solid color", "A flat color. With Multiply it dims what is under it."),
];

/// Button actions (`el-button` option "action").
pub const ACTIONS: &[&str] = &["Play / pause", "Next track", "Previous track", "Mute", "Volume up", "Volume down", "Next scene", "Hand back deck"];

/// Every id a scene layer can use, grouped for the "Add" menu.
pub fn layer_groups() -> [(&'static str, Vec<&'static Entry>); 3] {
    let vis: Vec<&Entry> = VISUALIZERS.iter().collect();
    let sav: Vec<&Entry> = SCREENSAVERS.iter().filter(|e| e.id != "off" && !VISUALIZERS.iter().any(|v| v.id == e.id)).collect();
    [("Elements", ELEMENTS.iter().collect()), ("Visualizers", vis), ("Screensavers", sav)]
}

/// Display name for any effect or element id.
pub fn label(id: &str) -> &'static str {
    ELEMENTS.iter().chain(VISUALIZERS).chain(SCREENSAVERS).find(|e| e.id == id).map_or("?", |e| e.label)
}

/// Ids drawn by `saver::Saver` (CPU canvas). `cv-` ones also react to audio.
pub fn is_canvas(id: &str) -> bool {
    id.starts_with("ss-") || id.starts_with("cv-")
}

pub enum Kind {
    Choice(&'static [&'static str]),
    Slider { min: f32, max: f32, suffix: &'static str },
}

pub struct Opt {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    pub default: f32,
}

const fn choice(key: &'static str, label: &'static str, items: &'static [&'static str], default: f32) -> Opt {
    Opt { key, label, kind: Kind::Choice(items), default }
}
const fn slider(key: &'static str, label: &'static str, min: f32, max: f32, suffix: &'static str, default: f32) -> Opt {
    Opt { key, label, kind: Kind::Slider { min, max, suffix }, default }
}

pub const COLORS: &[&str] = &["Rainbow", "Green", "Cyan", "Amber", "Red", "Purple", "White"];
const SPEED: Opt = slider("speed", "Speed", 0.25, 3.0, "x", 1.0);

pub fn options(id: &str) -> &'static [Opt] {
    const BGS: &[&str] = &["None", "Plasma", "Aurora", "Starfield", "Matrix", "Fireflies", "Game of Life", "Mystify", "Fire", "Snow"];
    const BLEND: Opt = choice("blend", "Clock look", &["Glow on top", "Cutout", "Reveal", "Glass"], 0.0);
    const BG_LEVEL: Opt = slider("bg_level", "Background brightness", 0.1, 1.0, "", 0.6);
    const FONT: Opt = choice("font", "Font", &["Rounded", "Square", "Italic", "Outline", "Neon"], 0.0);
    const SECONDS: Opt = choice("seconds", "Seconds", &["Off", "Orbit"], 0.0);
    const ANIM: Opt = choice("anim", "Digit change", &["Instant", "Roll"], 1.0);
    const DATE: Opt = choice("date", "Show date", &["Off", "Day.Month", "Month.Day"], 0.0);
    const THICK: Opt = slider("thick", "Thickness", 0.4, 2.0, "x", 1.0);
    const CLOCK: &[Opt] = &[
        choice("style", "Style", &["Segments", "LED dots", "Big glow", "Analog"], 0.0),
        FONT,
        THICK,
        choice("color", "Color", COLORS, 0.0),
        SECONDS,
        ANIM,
        DATE,
        choice("bg", "Background", BGS, 0.0),
        BLEND,
        BG_LEVEL,
    ];
    const CLOCK_VIZ: &[Opt] = &[
        choice("style", "Digits", &["Segments", "LED dots", "Big glow", "Analog"], 0.0),
        FONT,
        THICK,
        choice("react", "Reaction", &["Pulse", "EQ fill", "Pulse + bars", "Bass wave"], 1.0),
        choice("color", "Color", COLORS, 0.0),
        SECONDS,
        ANIM,
        DATE,
        choice("bg", "Background", BGS, 0.0),
        BLEND,
        BG_LEVEL,
    ];
    const MATRIX: &[Opt] = &[
        choice("color", "Color", COLORS, 1.0),
        SPEED,
        choice("density", "Density", &["Sparse", "Normal", "Dense"], 1.0),
        choice("time", "Show time", &["Off", "On"], 0.0),
    ];
    const STARS: &[Opt] = &[
        SPEED,
        choice("count", "Stars", &["Few", "Normal", "Many"], 1.0),
        choice("color", "Color", &["White", "Warm", "Rainbow"], 0.0),
        choice("warp", "Warp jumps", &["Off", "Rare", "Often"], 1.0),
    ];
    const FIRE: &[Opt] = &[choice("height", "Flame height", &["Low", "Medium", "High"], 1.0), choice("color", "Color", &["Fire", "Blue", "Green", "Purple"], 0.0), SPEED];
    const SNOW: &[Opt] = &[choice("count", "Snow", &["Light", "Normal", "Heavy"], 1.0), choice("pile", "Pile up", &["Off", "On"], 1.0), SPEED];
    const AURORA: &[Opt] = &[choice("palette", "Colors", &["Classic", "Pink & blue", "Fire", "Ice"], 0.0), SPEED];
    const FLIES: &[Opt] = &[
        choice("count", "Fireflies", &["Few", "Normal", "Swarm"], 1.0),
        choice("color", "Color", &["Firefly", "Blue", "Pink", "Rainbow"], 0.0),
        SPEED,
        choice("time", "Form the time", &["Off", "Every minute"], 0.0),
    ];
    const LIFE: &[Opt] = &[slider("rate", "Generations / s", 2.0, 30.0, "", 10.0), choice("palette", "Colors", &["Cyan & violet", "Green", "Fire", "Mono"], 0.0), slider("cell", "Cell size", 4.0, 16.0, " px", 8.0)];
    const MYSTIFY: &[Opt] = &[slider("shapes", "Shapes", 1.0, 4.0, "", 2.0), choice("trail", "Trails", &["Short", "Medium", "Long"], 1.0), SPEED];
    const BORDER: Opt = choice("border", "Beat border", &["Off", "On"], 0.0);
    const RIPPLES: &[Opt] = &[
        choice("shape", "Shape", &["Rings", "Diamonds", "Squares"], 0.0),
        choice("freq", "Ripples", &["Fewer", "Normal", "More"], 1.0),
        choice("palette", "Colors", &["By pitch", "Ocean", "Fire", "Neon"], 0.0),
        BORDER,
    ];
    const SPECTRUM: &[Opt] = &[
        choice("style", "Style", &["Bars", "Mirror", "Line"], 0.0),
        choice("palette", "Colors", &["Heat", "Ice", "Rainbow", "Mono green"], 0.0),
        BORDER,
    ];
    const SCOPE: &[Opt] = &[
        choice("style", "Style", &["Line", "Ring"], 0.0),
        choice("color", "Color", &["Auto", "Green", "Cyan", "Amber", "Red", "Purple", "White"], 0.0),
        choice("gaps", "Key gaps", &["Skip (line never hides)", "Real (true shape)"], 0.0),
        BORDER,
    ];
    const HUE: Opt = slider("hue", "Color shift", 0.0, 1.0, "", 0.0);
    const RADIAL: &[Opt] = &[HUE, BORDER];
    const TUNNEL: &[Opt] = &[choice("shape", "Shape", &["Circle", "Square", "Hexagon"], 0.0), HUE, SPEED, BORDER];
    const PLASMA: &[Opt] = &[HUE, SPEED, BORDER];
    const TIMER: &[Opt] = &[FONT, THICK, choice("color", "Color", COLORS, 3.0)];
    const TEXT: &[Opt] = &[
        choice("color", "Color", COLORS, 6.0),
        choice("size", "Size", &["Small", "Medium", "Large"], 1.0),
        choice("motion", "Motion", &["Scroll", "Still"], 0.0),
        slider("speed", "Scroll speed", 0.25, 3.0, "x", 1.0),
    ];
    const NP: &[Opt] = &[choice("fit", "Picture", &["Fill", "Fit"], 0.0), choice("gaps", "Key gaps", &["Skip (all detail)", "Half", "Real (true shape)"], 2.0), choice("idle", "When nothing plays", &["Dark", "Title text"], 1.0)];
    const METER: &[Opt] = &[
        choice("source", "Shows", &["Windows volume", "Loudness", "Bass"], 0.0),
        choice("style", "Style", &["Segments", "Smooth"], 0.0),
        choice("color", "Color", COLORS, 0.0),
    ];
    const BUTTON: &[Opt] = &[choice("action", "Does", ACTIONS, 0.0), choice("color", "Color", COLORS, 6.0)];
    const IMAGE: &[Opt] = &[choice("fit", "Picture", &["Fill", "Fit"], 0.0), choice("gaps", "Key gaps", &["Skip (all detail)", "Half", "Real (true shape)"], 2.0), SPEED];
    const SOLID: &[Opt] = &[choice("color", "Color", &["Black", "Rainbow", "Green", "Cyan", "Amber", "Red", "Purple", "White"], 0.0), slider("level", "Brightness", 0.0, 1.0, "", 0.5)];
    match id {
        "ss-clock" => CLOCK,
        "cv-clock" => CLOCK_VIZ,
        "ss-matrix" => MATRIX,
        "ss-starfield" => STARS,
        "ss-aurora" => AURORA,
        "ss-fireflies" => FLIES,
        "ss-life" => LIFE,
        "ss-mystify" => MYSTIFY,
        "ss-fire" => FIRE,
        "ss-snow" => SNOW,
        "hd-ripples" => RIPPLES,
        "hd-spectrum" => SPECTRUM,
        "hd-scope" => SCOPE,
        "hd-radial" => RADIAL,
        "hd-tunnel" => TUNNEL,
        "hd-plasma" => PLASMA,
        "ss-timer" => TIMER,
        "el-text" => TEXT,
        "el-np" => NP,
        "el-meter" => METER,
        "el-button" => BUTTON,
        "el-image" => IMAGE,
        "el-solid" => SOLID,
        _ => &[],
    }
}

/// Section of the options panel an option belongs to (only used when an effect has many options).
pub fn group(key: &str) -> &'static str {
    match key {
        "seconds" | "anim" | "date" | "time" => "Time",
        "bg" | "blend" | "bg_level" => "Background",
        _ => "Look",
    }
}

/// Options that switch features on or off; "Surprise me" leaves them alone.
pub fn is_functional(key: &str) -> bool {
    matches!(key, "seconds" | "anim" | "date" | "time" | "border" | "pile" | "warp")
}

/// The option values for one effect, with defaults filled in.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Opts {
    vals: BTreeMap<String, f32>,
    pub h24: bool,
}

impl Opts {
    pub fn new(id: &str, saved: Option<&BTreeMap<String, f32>>, h24: bool) -> Self {
        let vals = options(id).iter().map(|o| (o.key.to_string(), saved.and_then(|s| s.get(o.key)).copied().unwrap_or(o.default))).collect();
        Self { vals, h24 }
    }
    pub fn get(&self, key: &str) -> f32 {
        self.vals.get(key).copied().unwrap_or(0.0)
    }
    pub fn values(&self) -> &BTreeMap<String, f32> {
        &self.vals
    }
    /// Choice index.
    pub fn idx(&self, key: &str) -> usize {
        self.get(key).max(0.0).round() as usize
    }
    /// 1.0 when the effect has no speed option.
    pub fn speed(&self) -> f32 {
        self.vals.get("speed").copied().unwrap_or(1.0)
    }
}

/// Fixed color for `COLORS[idx]`; `None` = rainbow.
pub fn color(idx: usize) -> Option<[f32; 3]> {
    match idx {
        1 => Some([0.15, 1.0, 0.45]),
        2 => Some([0.1, 0.85, 1.0]),
        3 => Some([1.0, 0.68, 0.1]),
        4 => Some([1.0, 0.22, 0.18]),
        5 => Some([0.7, 0.35, 1.0]),
        6 => Some([0.92, 0.94, 1.0]),
        _ => None,
    }
}

//! Windows media info for the overlays: master volume (polled, 10 Hz) and the current song
//! (System Media Transport Controls: Spotify, browsers, anything that shows in the volume flyout).
//! One background thread; costs nothing measurable.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use image::RgbImage;

#[derive(Clone, Default)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub art: Option<Arc<RgbImage>>,
}

#[derive(Default)]
pub struct State {
    /// (volume 0..1, muted); bumps `vol_seq` on every change after the first reading.
    pub volume: (f32, bool),
    pub vol_seq: u64,
    /// Current song while something plays; bumps `song_seq` when the title changes.
    pub song: Option<Song>,
    pub song_seq: u64,
}

pub type Media = Arc<Mutex<State>>;

pub fn start() -> Media {
    let m: Media = Arc::new(Mutex::new(State::default()));
    let m2 = m.clone();
    std::thread::Builder::new()
        .name("media".into())
        .spawn(move || run(m2))
        .expect("media thread");
    m
}

fn run(m: Media) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    let mut vol: Option<windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume> = None;
    let mut last_vol: Option<(f32, bool)> = None;
    let mut tick = 0u32;
    let mut last_title = String::new();
    let mut art_retry = 0u32;
    loop {
        // volume: re-open the default device every 3 s (it can change)
        if tick % 30 == 0 {
            vol = open_volume().ok();
        }
        if let Some(v) = &vol {
            match unsafe { (v.GetMasterVolumeLevelScalar(), v.GetMute()) } {
                (Ok(level), Ok(mute)) => {
                    let now = ((level * 100.0).round() / 100.0, mute.as_bool());
                    if last_vol.is_some_and(|l| l != now) {
                        let mut s = m.lock().unwrap();
                        s.volume = now;
                        s.vol_seq += 1;
                    } else if last_vol.is_none() {
                        m.lock().unwrap().volume = now;
                    }
                    last_vol = Some(now);
                }
                _ => vol = None,
            }
        }
        // song: every 1.5 s; the cover can arrive a little after the title, so retry it a few times
        if tick % 15 == 0 {
            match current_song() {
                Some((title, artist, thumb)) => {
                    let key = format!("{title}\u{1}{artist}");
                    if key != last_title {
                        last_title = key;
                        let art = thumb.and_then(|t| read_image(&t)).map(Arc::new);
                        art_retry = if art.is_none() { 3 } else { 0 };
                        let mut s = m.lock().unwrap();
                        s.song_seq += 1;
                        s.song = Some(Song { title, artist, art });
                    } else if art_retry > 0 {
                        art_retry -= 1;
                        if let Some(art) = thumb.and_then(|t| read_image(&t)) {
                            if let Some(cur) = m.lock().unwrap().song.as_mut() {
                                cur.art = Some(Arc::new(art));
                            }
                            art_retry = 0;
                        }
                    }
                }
                None => m.lock().unwrap().song = None,
            }
        }
        tick = tick.wrapping_add(1);
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn open_volume() -> windows::core::Result<windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume> {
    use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = en.GetDefaultAudioEndpoint(eRender, eConsole)?;
        dev.Activate(CLSCTX_ALL, None)
    }
}

/// (title, artist, cover) of the playing song, or None when nothing plays.
fn current_song() -> Option<(String, String, Option<windows::Storage::Streams::IRandomAccessStreamReference>)> {
    use windows::Media::Control::{GlobalSystemMediaTransportControlsSessionManager as Manager, GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status};
    let mgr = Manager::RequestAsync().ok()?.join().ok()?;
    let session = mgr.GetCurrentSession().ok()?;
    let playing = session.GetPlaybackInfo().ok()?.PlaybackStatus().ok()? == Status::Playing;
    if !playing {
        return None;
    }
    let props = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = props.Title().ok()?.to_string();
    if title.is_empty() {
        return None;
    }
    let artist = props.Artist().map(|a| a.to_string()).unwrap_or_default();
    Some((title, artist, props.Thumbnail().ok()))
}

fn read_image(r: &windows::Storage::Streams::IRandomAccessStreamReference) -> Option<RgbImage> {
    use windows::Storage::Streams::DataReader;
    let stream = r.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()? as u32;
    if size == 0 || size > 16 << 20 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    reader.LoadAsync(size).ok()?.join().ok()?;
    let mut buf = vec![0u8; size as usize];
    reader.ReadBytes(&mut buf).ok()?;
    image::load_from_memory(&buf).ok().map(|i| i.to_rgb8())
}

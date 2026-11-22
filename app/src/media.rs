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
    let enumerator = create_enumerator().ok();
    let mut vol: Option<windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume> = None;
    let mut mgr: Option<windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager> = None;
    let mut last_vol: Option<(f32, bool)> = None;
    let mut tick = 0u32;
    let mut last_title = String::new();
    let mut art_retry = 0u32;
    loop {
        // volume: reuse IMMDeviceEnumerator; refresh default endpoint on error or every 30 s
        if vol.is_none() || tick % 300 == 0 {
            if let Some(en) = &enumerator {
                vol = open_volume(en).ok();
            }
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
        // song: every 1.5 s; reuse SMTC session manager (RequestAsync leaks WinRT proxies/threads if polled)
        if tick % 15 == 0 {
            if mgr.is_none() {
                mgr = windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                    .ok()
                    .and_then(|op| op.join().ok());
            }
            match mgr.as_ref().and_then(current_song) {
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

fn create_enumerator() -> windows::core::Result<windows::Win32::Media::Audio::IMMDeviceEnumerator> {
    use windows::Win32::Media::Audio::MMDeviceEnumerator;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn open_volume(en: &windows::Win32::Media::Audio::IMMDeviceEnumerator) -> windows::core::Result<windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume> {
    use windows::Win32::Media::Audio::{eConsole, eRender};
    use windows::Win32::System::Com::CLSCTX_ALL;
    unsafe {
        let dev = en.GetDefaultAudioEndpoint(eRender, eConsole)?;
        dev.Activate(CLSCTX_ALL, None)
    }
}

/// (title, artist, cover) of the playing song, or None when nothing plays.
fn current_song(mgr: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager) -> Option<(String, String, Option<windows::Storage::Streams::IRandomAccessStreamReference>)> {
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status;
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
    let img = image::load_from_memory(&buf).ok()?;
    // Deck XL is 768x384; cap decoded cover so 3000x3000 art doesn't sit at 27 MB in RAM.
    let img = if img.width() > 768 || img.height() > 768 {
        img.thumbnail(768, 768)
    } else {
        img
    };
    Some(img.to_rgb8())
}

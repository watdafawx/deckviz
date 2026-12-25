//! Is anyone there to see the deck? The workstation is locked, or the display is off.
use std::ffi::c_void;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::System::Power::{DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, POWERBROADCAST_SETTING, PowerSettingRegisterNotification};
use windows_sys::Win32::System::RemoteDesktop::{WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx};
use windows_sys::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows_sys::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_CALLBACK;

static DISPLAY_OFF: AtomicBool = AtomicBool::new(false);

/// Windows calls this with the current state on registering, then on every change.
unsafe extern "system" fn display_changed(_: *const c_void, _: u32, setting: *const c_void) -> u32 {
    let s = unsafe { &*(setting as *const POWERBROADCAST_SETTING) };
    // 0 off, 1 on, 2 dimmed
    DISPLAY_OFF.store(s.Data[0] == 0, Ordering::Relaxed);
    0
}

fn watch_display() {
    // both live as long as the process: the registration is never removed
    let params = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS { Callback: Some(display_changed), Context: std::ptr::null_mut() }));
    let mut handle = std::ptr::null_mut();
    let err = unsafe { PowerSettingRegisterNotification(&GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_CALLBACK, (params as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast(), &mut handle) };
    if err != 0 {
        crate::log(&format!("can't watch the display state (error {err})"));
    }
}

/// `None` when Windows won't say.
fn locked() -> Option<bool> {
    let mut buf: *mut u16 = std::ptr::null_mut();
    let mut len = 0;
    unsafe {
        if WTSQuerySessionInformationW(std::ptr::null_mut(), WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut buf, &mut len) == 0 {
            return None;
        }
        let locked = (len as usize >= size_of::<WTSINFOEXW>()).then(|| {
            let info = &*(buf as *const WTSINFOEXW);
            info.Data.WTSInfoExLevel1.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK
        });
        WTSFreeMemory(buf.cast());
        locked
    }
}

/// Cheap enough to ask once a second.
pub fn away() -> bool {
    static WATCH: Once = Once::new();
    WATCH.call_once(watch_display);
    DISPLAY_OFF.load(Ordering::Relaxed) || locked() == Some(true)
}

#[test]
fn reads_the_session_and_display_state() {
    // whoever runs the tests has an unlocked session or a headless one: both calls must succeed
    watch_display();
    let l = locked();
    println!("locked {l:?}, display off {}", DISPLAY_OFF.load(Ordering::Relaxed));
    assert!(l.is_some());
}

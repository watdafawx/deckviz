//! Self-update from GitHub releases (same scheme as razerlite / qalam): check the latest release,
//! download the Stream Deck plugin package, verify its SHA-256 against SHA256SUMS.txt, copy the new
//! plugin files over the installed plugin (the running exe is renamed, not overwritten), then
//! restart the plugin so Elgato relaunches it with the new plugin.js and deckviz.exe.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

const API: &str = "https://api.github.com/repos/watdafawx/deckviz/releases/latest";
/// Release asset: the double-click installer, a zip holding `com.deckviz.visualizer.sdPlugin/`.
pub const PACKAGE: &str = "com.deckviz.visualizer.streamDeckPlugin";
const PLUGIN_DIR: &str = "com.deckviz.visualizer.sdPlugin";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug)]
pub struct Update {
    pub version: String,
    pkg_url: String,
    sums_url: String,
}

/// Latest update found by the checker, for the tray to install (or offer).
pub static FOUND: Mutex<Option<Update>> = Mutex::new(None);
/// New text for the tray's update item after a check or install that found nothing to do (or failed).
pub static MENU: Mutex<Option<String>> = Mutex::new(None);

fn menu(s: String) {
    *MENU.lock().unwrap() = Some(s);
}

fn parse_ver(s: &str) -> Vec<u32> {
    s.trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

pub fn newer(remote: &str, local: &str) -> bool {
    parse_ver(remote) > parse_ver(local)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// HTTPS GET with WinHTTP (system proxy, follows redirects).
fn get(url: &str) -> Result<Vec<u8>, String> {
    let rest = url.strip_prefix("https://").ok_or("not https")?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    unsafe {
        let session = WinHttpOpen(wide("deckviz-updater").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0);
        if session.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        let close = |h: *mut core::ffi::c_void| {
            if !h.is_null() {
                WinHttpCloseHandle(h);
            }
        };
        let conn = WinHttpConnect(session, wide(host).as_ptr(), INTERNET_DEFAULT_HTTPS_PORT as u16, 0);
        let req = if conn.is_null() {
            std::ptr::null_mut()
        } else {
            WinHttpOpenRequest(conn, wide("GET").as_ptr(), wide(&path).as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE)
        };
        let result = (|| {
            if req.is_null() {
                return Err("connect failed".to_string());
            }
            let headers: Vec<u16> = "Accept: application/vnd.github+json\r\n".encode_utf16().collect();
            if WinHttpSendRequest(req, headers.as_ptr(), headers.len() as u32, std::ptr::null(), 0, 0, 0) == 0 {
                return Err("send failed".into());
            }
            if WinHttpReceiveResponse(req, std::ptr::null_mut()) == 0 {
                return Err("no response".into());
            }
            let mut status = 0u32;
            let mut size = 4u32;
            WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut status as *mut u32 as *mut _,
                &mut size,
                std::ptr::null_mut(),
            );
            if status != 200 {
                return Err(format!("HTTP {status}"));
            }
            let mut body = Vec::new();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let mut n = 0u32;
                if WinHttpReadData(req, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut n) == 0 {
                    return Err("read failed".into());
                }
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&buf[..n as usize]);
                if body.len() > 128 * 1024 * 1024 {
                    return Err("response too big".into());
                }
            }
            Ok(body)
        })();
        close(req);
        close(conn);
        close(session);
        result
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, data.as_ptr(), data.len() as u32, out.as_mut_ptr(), 32) };
    out.iter().map(|b| format!("{b:02x}")).collect()
}

/// Ask GitHub for the latest release; Some if it's newer than this build.
pub fn check() -> Result<Option<Update>, String> {
    let body = get(API)?;
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().ok_or("no release yet")?.to_string();
    if !newer(&tag, VERSION) {
        return Ok(None);
    }
    let asset = |name: &str| {
        v["assets"].as_array().and_then(|a| a.iter().find(|x| x["name"] == name).and_then(|x| x["browser_download_url"].as_str()).map(str::to_string))
    };
    let pkg_url = asset(PACKAGE).ok_or("release has no plugin package")?;
    let sums_url = asset("SHA256SUMS.txt").ok_or("release has no SHA256SUMS.txt")?;
    Ok(Some(Update { version: tag, pkg_url, sums_url }))
}

/// The installed plugin folder (bin/deckviz.exe lives inside it).
fn plugin_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let root = exe.parent()?.parent()?.to_path_buf();
    root.join("manifest.json").exists().then_some(root)
}

fn old_path() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name("deckviz.old.exe"))
}

/// Remove the previous exe left behind by an update.
pub fn cleanup() {
    if let Some(p) = old_path() {
        let _ = std::fs::remove_file(p);
    }
}

/// Dev builds never replace themselves: running from cargo's target folder, or from a plugin
/// folder that is (or is linked to) a git checkout.
pub fn is_dev_build() -> bool {
    let Ok(exe) = std::env::current_exe() else { return true };
    let real = std::fs::canonicalize(&exe).unwrap_or(exe);
    if real.to_string_lossy().to_lowercase().contains("\\target\\") {
        return true;
    }
    real.ancestors().any(|a| a.join(".git").exists())
}

/// Copy every file under `from` into `to`, keeping the layout. The running exe can't be
/// overwritten, so it is renamed out of the way first.
fn copy_tree(from: &Path, to: &Path, cur_exe: &Path) -> Result<(), String> {
    for e in std::fs::read_dir(from).map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type().map_err(|e| e.to_string())?.is_dir() {
            std::fs::create_dir_all(&dst).map_err(|e| format!("{}: {e}", dst.display()))?;
            copy_tree(&src, &dst, cur_exe)?;
        } else {
            if same_file(&dst, cur_exe) {
                let old = old_path().ok_or("no exe path")?;
                let _ = std::fs::remove_file(&old);
                std::fs::rename(&dst, &old).map_err(|e| format!("rename: {e}"))?;
            }
            std::fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        }
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Download, verify and install the new plugin, then restart it.
pub fn apply(u: &Update) -> Result<(), String> {
    if is_dev_build() {
        return Err("dev build: not replacing it".into());
    }
    let root = plugin_root().ok_or("not running from the Stream Deck plugin folder")?;
    let pkg = get(&u.pkg_url)?;
    let sums = String::from_utf8_lossy(&get(&u.sums_url)?).to_string();
    let want = sums
        .lines()
        .find_map(|l| l.split_once("  ").filter(|(_, n)| n.trim() == PACKAGE).map(|(h, _)| h.trim().to_lowercase()))
        .ok_or("plugin package missing from SHA256SUMS.txt")?;
    let got = sha256_hex(&pkg);
    if got != want {
        return Err(format!("checksum mismatch (got {got})"));
    }
    if pkg.len() < 100_000 || &pkg[..2] != b"PK" {
        return Err("download isn't a plugin package".into());
    }
    // unpack with the tar that ships with Windows 10+ (it reads zip files)
    let tmp = std::env::temp_dir().join(format!("deckviz-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let zip = tmp.join("pkg.zip");
    std::fs::write(&zip, &pkg).map_err(|e| e.to_string())?;
    let st = std::process::Command::new("tar")
        .args(["-xf", &zip.to_string_lossy(), "-C", &tmp.to_string_lossy()])
        .creation_flags_hidden()
        .status()
        .map_err(|e| format!("tar: {e}"))?;
    let src = tmp.join(PLUGIN_DIR);
    if !st.success() || !src.join("manifest.json").exists() || !src.join("bin").join("deckviz.exe").exists() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err("plugin package didn't unpack".into());
    }
    let cur = std::env::current_exe().map_err(|e| e.to_string())?;
    let r = copy_tree(&src, &root, &cur);
    let _ = std::fs::remove_dir_all(&tmp);
    r?;
    crate::log(&format!("updated to {}", u.version));
    restart();
    Ok(())
}

trait Hidden {
    fn creation_flags_hidden(&mut self) -> &mut Self;
}
impl Hidden for std::process::Command {
    fn creation_flags_hidden(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        self.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
    }
}

/// Restart with the new files: end the plugin's Node process (Elgato relaunches the plugin, which
/// starts the new deckviz.exe), or start the new exe ourselves when not run by the plugin.
fn restart() {
    crate::engine::plugin("/hide"); // hand the deck back before the plugin goes away
    if let Some(pid) = parent_node() {
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 1);
                windows_sys::Win32::Foundation::CloseHandle(h);
            }
        }
    } else if let Ok(cur) = std::env::current_exe() {
        let _ = std::process::Command::new(cur).spawn();
    }
    std::process::exit(0);
}

/// PID of our parent process if it is node.exe (the Stream Deck plugin).
fn parent_node() -> Option<u32> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return None;
        }
        let me = std::process::id();
        let mut procs = Vec::new();
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            procs.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase()));
            ok = Process32NextW(snap, &mut e) != 0;
        }
        windows_sys::Win32::Foundation::CloseHandle(snap);
        let parent = procs.iter().find(|p| p.0 == me)?.1;
        procs.iter().find(|p| p.0 == parent && p.2 == "node.exe").map(|p| p.0)
    }
}

/// Status line for the settings window, e.g. "Up to date (v0.1.0)".
pub fn status_path() -> PathBuf {
    crate::settings::data_dir().join("update_status.txt")
}
/// The settings window drops this file to ask the tray for a check right away.
pub fn check_cmd_path() -> PathBuf {
    crate::settings::data_dir().join("update_cmd")
}

fn set_status(s: &str) {
    let _ = std::fs::create_dir_all(crate::settings::data_dir());
    let _ = std::fs::write(status_path(), s);
}

/// Background checker: shortly after start, then every 12 hours.
pub fn spawn() {
    std::thread::Builder::new()
        .name("update".into())
        .spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(20));
            loop {
                check_now();
                std::thread::sleep(std::time::Duration::from_secs(12 * 3600));
            }
        })
        .ok();
}

/// Check once; remembers what it found in FOUND and the status file.
pub fn check_now() {
    let r = check();
    crate::log(&format!("update check: {r:?}"));
    match r {
        Ok(Some(u)) => {
            set_status(&format!("{} is available (you have v{VERSION}).", u.version));
            *FOUND.lock().unwrap() = Some(u);
        }
        Ok(None) => {
            set_status(&format!("Up to date (v{VERSION})."));
            menu(format!("Up to date (v{VERSION}), check again"));
        }
        Err(e) => {
            set_status(&format!("Couldn't check for updates: {e}"));
            menu("Couldn't check for updates, try again".into());
        }
    }
}

/// Install in the background; the process restarts itself when done.
pub fn install(u: Update) {
    set_status(&format!("Installing {}...", u.version));
    std::thread::spawn(move || {
        if let Err(e) = apply(&u) {
            crate::log(&format!("update failed: {e}"));
            set_status(&format!("Update to {} failed: {e}", u.version));
            menu(format!("Update to {} failed, try again", u.version));
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions() {
        assert!(super::newer("v0.1.10", "0.1.9"));
        assert!(!super::newer("v0.1.4", "0.1.4"));
        assert!(super::newer("v1.0.0", "0.9.9"));
    }

    #[test]
    fn sha() {
        assert_eq!(super::sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}

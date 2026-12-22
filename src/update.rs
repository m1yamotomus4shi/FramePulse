//! Updates from this project's GitHub releases. Nothing happens until the user clicks: one request asks GitHub
//! for the newest release, and a second click downloads its installer, checks it against the SHA-256 GitHub
//! publishes for that file, and runs it. No data about the PC is sent.
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use sha2::{Digest, Sha256};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const LATEST: &str = "https://api.github.com/repos/m1yamotomus4shi/FramePulse/releases/latest";
/// Installers are only ever taken from here.
const DOWNLOADS: &str = "https://github.com/m1yamotomus4shi/framepulse/releases/download/";
const NO_WINDOW: u32 = 0x0800_0000;
const SHARE_READ_ONLY: u32 = 1; // others may read the file, not change, rename or delete it

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    url: String,
    sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Busy(&'static str),
    Available(Release),
    Note(String),
    /// The installer is running: the app has to close.
    Installing,
}

pub type Handle = Arc<Mutex<State>>;

fn numbers(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.trim_start_matches('v').split('.').map(|p| p.parse().ok());
    let out = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(out)
}

/// The newer release described by GitHub's answer, or None when this version is current.
fn parse_release(json: &str, current: &str) -> Result<Option<Release>, &'static str> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| "GitHub's answer could not be read")?;
    let tag = v["tag_name"].as_str().ok_or("GitHub's answer could not be read")?;
    let (Some(new), Some(old)) = (numbers(tag), numbers(current)) else { return Err("The release has an unexpected version number") };
    if new <= old {
        return Ok(None);
    }
    let version = tag.trim_start_matches('v').to_string();
    let wanted = format!("FramePulse-Setup-{version}.exe");
    let asset = v["assets"].as_array().and_then(|a| a.iter().find(|a| a["name"].as_str() == Some(&wanted)))
        .ok_or("The newest release has no installer attached")?;
    let url = asset["browser_download_url"].as_str().filter(|u| u.to_lowercase().starts_with(DOWNLOADS))
        .ok_or("The installer is not hosted where expected")?;
    // Without a checksum to compare against, nothing is downloaded or run.
    let sha256 = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).filter(|d| d.len() == 64)
        .ok_or("GitHub published no checksum for the installer")?;
    Ok(Some(Release { version, url: url.to_string(), sha256: sha256.to_lowercase() }))
}

/// The installer leaves its uninstaller next to the app; a portable copy has none.
pub fn is_installed() -> bool {
    std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("unins000.exe").is_file())).unwrap_or(false)
}

/// Opens the releases page in the browser. Going through Explorer keeps the browser from getting admin rights.
pub fn open_download_page() {
    open_url("https://github.com/m1yamotomus4shi/FramePulse/releases/latest");
}

/// Opens a web address in the browser. Explorer needs it quoted, or "?" and "=" confuse it, so it must hold no quote.
pub fn open_url(url: &str) {
    if !url.starts_with("https://") || url.contains('"') {
        return;
    }
    let mut buf = [0u16; 260];
    let len = unsafe { windows::Win32::System::SystemInformation::GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    let _ = Command::new(PathBuf::from(String::from_utf16_lossy(&buf[..len])).join("explorer.exe"))
        .raw_arg(format!("\"{url}\"")).spawn();
}

/// Windows' own curl, by full path: an elevated app must not pick up a program from somewhere else.
fn curl() -> Command {
    let mut buf = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let mut c = Command::new(PathBuf::from(String::from_utf16_lossy(&buf[..len])).join("curl.exe"));
    // -q must come first: it stops a user's curl settings file from changing what happens here.
    c.args(["-q", "--silent", "--location", "--proto", "=https", "--proto-redir", "=https", "--user-agent", "FramePulse"])
        .creation_flags(NO_WINDOW);
    c
}

/// A small text file over HTTPS, or None for anything but a clean answer.
pub fn fetch(url: &str) -> Option<String> {
    let out = curl().args(["--fail", "--max-time", "20", "--max-filesize", "10000000", url]).output().ok()?;
    out.status.success().then(|| String::from_utf8(out.stdout).ok()).flatten()
}

fn check_now() -> State {
    let Ok(out) = curl().args(["--max-time", "20", "--write-out", "\n%{http_code}", LATEST]).output() else {
        return State::Note("UPDATE CHECK FAILED: curl could not be started".into());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, status) = text.rsplit_once('\n').unwrap_or(("", ""));
    match status {
        "200" => match parse_release(body, CURRENT) {
            Ok(Some(release)) => State::Available(release),
            Ok(None) => State::Note(format!("YOU HAVE THE NEWEST VERSION ({CURRENT})")),
            Err(e) => State::Note(format!("UPDATE CHECK FAILED: {e}")),
        },
        "404" => State::Note("NO PUBLISHED RELEASE FOUND".into()),
        "" | "000" => State::Note("UPDATE CHECK FAILED: GitHub could not be reached".into()),
        other => State::Note(format!("UPDATE CHECK FAILED: GitHub answered {other}")),
    }
}

fn sha256_of(file: &mut File) -> std::io::Result<String> {
    let (mut hash, mut buf) = (Sha256::new(), vec![0u8; 65536]);
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect());
        }
        hash.update(&buf[..n]);
    }
}

/// Opens the download so nobody can change it, then compares it. The caller keeps the file open while running it,
/// so what runs is what was checked.
pub fn verified(path: &Path, sha256: &str) -> Result<File, &'static str> {
    let mut file = OpenOptions::new().read(true).share_mode(SHARE_READ_ONLY).open(path).map_err(|_| "the download could not be opened")?;
    match sha256_of(&mut file) {
        Ok(found) if found == sha256 => Ok(file),
        _ => Err("the download does not match its checksum, so it was not run"),
    }
}

fn install_now(release: &Release) -> Result<(), &'static str> {
    let temp = std::env::temp_dir();
    // Earlier downloads are only clutter.
    for old in std::fs::read_dir(&temp).into_iter().flatten().flatten() {
        if old.file_name().to_string_lossy().starts_with("framepulse-update-") {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = temp.join(format!("framepulse-update-{}-{stamp}", std::process::id()));
    std::fs::create_dir(&dir).map_err(|_| "no temporary folder could be made")?;
    let path = dir.join(format!("FramePulse-Setup-{}.exe", release.version));
    let done = curl().args(["--fail", "--max-time", "600", "--max-filesize", "200000000", "--output"]).arg(&path).arg(&release.url).status();
    if !done.is_ok_and(|s| s.success()) {
        return Err("the download failed");
    }
    let open = verified(&path, &release.sha256)?;
    // "runas" shows the usual Windows prompt; an app already in Admin mode is not asked again.
    let result = unsafe {
        ShellExecuteW(None, w!("runas"), &HSTRING::from(path.as_os_str()), w!("/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS"),
                      None, SW_SHOWNORMAL)
    };
    drop(open);
    if result.0 as isize > 32 { Ok(()) } else { Err("the installer was cancelled or could not start") }
}

fn run(handle: &Handle, busy: &'static str, wake: impl Fn() + Send + 'static, work: impl FnOnce() -> State + Send + 'static) {
    *handle.lock().unwrap() = State::Busy(busy);
    let out = handle.clone();
    thread::spawn(move || {
        let state = work();
        *out.lock().unwrap() = state;
        wake();
    });
}

pub fn check(handle: &Handle, wake: impl Fn() + Send + 'static) {
    run(handle, "ASKING GITHUB FOR THE NEWEST VERSION...", wake, check_now);
}

pub fn install(handle: &Handle, release: Release, wake: impl Fn() + Send + 'static) {
    run(handle, "DOWNLOADING AND CHECKING THE UPDATE...", wake, move || match install_now(&release) {
        Ok(()) => State::Installing,
        Err(e) => State::Note(format!("NOT UPDATED: {e}")),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(tag: &str, url: &str, digest: &str) -> String {
        let name = format!("FramePulse-Setup-{}.exe", tag.trim_start_matches('v'));
        serde_json::json!({ "tag_name": tag, "assets": [{ "name": name, "browser_download_url": url, "digest": digest }] }).to_string()
    }

    const URL: &str = "https://github.com/m1yamotomus4shi/FramePulse/releases/download/v0.2.0/FramePulse-Setup-0.2.0.exe";

    #[test]
    fn only_a_newer_release_is_offered() {
        let digest = format!("sha256:{}", "A".repeat(64));
        let found = parse_release(&answer("v0.2.0", URL, &digest), "0.1.0").unwrap().unwrap();
        assert_eq!((found.version.as_str(), found.sha256), ("0.2.0", "a".repeat(64)));
        assert_eq!(parse_release(&answer("v0.2.0", URL, &digest), "0.2.0"), Ok(None));
        assert_eq!(parse_release(&answer("v0.9.0", URL, &digest), "0.10.0"), Ok(None));
    }

    #[test]
    fn an_installer_from_elsewhere_or_without_a_checksum_is_refused() {
        let digest = format!("sha256:{}", "a".repeat(64));
        assert!(parse_release(&answer("v0.2.0", "https://example.com/FramePulse-Setup-0.2.0.exe", &digest), "0.1.0").is_err());
        assert!(parse_release(&answer("v0.2.0", URL, ""), "0.1.0").is_err());
    }

    #[test]
    fn a_changed_download_is_not_accepted() {
        let path = std::env::temp_dir().join(format!("framepulse-hash-test-{}", std::process::id()));
        std::fs::write(&path, "abc").unwrap();
        let good = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        {
            let _held = verified(&path, good).unwrap();
            assert!(std::fs::write(&path, "xyz").is_err(), "must not be changeable while held");
        }
        std::fs::write(&path, "xyz").unwrap();
        assert!(verified(&path, good).is_err());
        let _ = std::fs::remove_file(path);
    }
}

//! Game detection that works for any game and never touches the game.
//! Signals (all read from Windows itself, no handle to any program, no hooks, no injection):
//!   * per-process GPU engine load and GPU memory from the Windows performance counters (the same data Task Manager shows),
//!   * which window is in front and whether it covers its whole monitor (fullscreen or borderless),
//!   * the process name, from the system process table.
//! Nothing here depends on a game list, so unknown and new games are found the same way.
use std::collections::HashMap;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW,
    MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::Performance::{PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW,
    PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic};
use windows::core::{PCWSTR, w};

use crate::procs;

const PDH_MORE_DATA: u32 = 0x800007D2;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Game {
    pub name: String,
    pub pid: u32,
    pub gpu_3d: f64,   // % of the 3D engine used by this program
    pub vram_gb: f64,  // dedicated GPU memory used by this program
    pub foreground: bool,
    pub covers_screen: bool, // fullscreen or borderless
    pub seconds: u64,  // how long it has been detected in a row
    pub refresh_hz: u32, // of the monitor the game is on; 0 when unknown (game not in front)
}

/// What the counters and the window say about one program in one second.
#[derive(Clone, Debug, Default)]
pub struct Candidate {
    pub pid: u32,
    pub name: String,
    pub gpu_3d: f64,
    pub vram_gb: f64,
    pub foreground: bool,
    pub covers_screen: bool,
}

/// Programs that use the GPU all the time but are never "the game".
const NEVER_GAME: [&str; 13] = ["dwm.exe", "explorer.exe", "searchhost.exe", "startmenuexperiencehost.exe", "shellexperiencehost.exe",
    "textinputhost.exe", "widgets.exe", "framepulse-rs.exe", "framepulse.exe", "nvcontainer.exe", "nvidia overlay.exe", "nvidia share.exe", "systemsettings.exe"];

/// Picks the game among running programs, or None. A game is a program that is really drawing: either it is the
/// front window and loading the GPU, or it dominates the GPU's 3D engine on its own.
pub fn pick(list: &[Candidate]) -> Option<&Candidate> {
    let usable = |c: &&Candidate| !c.name.is_empty() && !NEVER_GAME.contains(&c.name.to_lowercase().as_str()) && !procs::SYSTEM_NAMES.contains(&c.name.to_lowercase().as_str());
    list.iter().filter(usable)
        .filter(|c| {
            let busy = c.gpu_3d >= 8.0;
            let big = c.vram_gb >= 1.5;
            // In front and covering the screen: a low GPU reading is still a game (frame caps, menus, loading).
            (c.foreground && c.covers_screen && (busy || big)) || (c.foreground && busy && big) || (c.gpu_3d >= 30.0 && big)
        })
        .max_by(|a, b| score(a).partial_cmp(&score(b)).unwrap())
}

fn score(c: &Candidate) -> f64 {
    c.gpu_3d + c.vram_gb * 4.0 + if c.foreground { 25.0 } else { 0.0 } + if c.covers_screen { 10.0 } else { 0.0 }
}

pub struct Detector {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
    ready: bool,
    last: Option<(u32, u64)>, // pid, seconds in a row
}

impl Detector {
    pub fn new() -> Option<Detector> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let (mut engine, mut memory) = (PDH_HCOUNTER::default(), PDH_HCOUNTER::default());
            let a = PdhAddEnglishCounterW(query, w!("\\GPU Engine(*)\\Utilization Percentage"), 0, &mut engine);
            let b = PdhAddEnglishCounterW(query, w!("\\GPU Process Memory(*)\\Dedicated Usage"), 0, &mut memory);
            if a != 0 || b != 0 {
                let _ = PdhCloseQuery(query);
                return None; // no GPU counters on this PC: detection stays off, nothing else breaks
            }
            let _ = PdhCollectQueryData(query);
            Some(Detector { query, engine, memory, ready: false, last: None })
        }
    }

    /// Call once per second. Returns the detected game, if any.
    pub fn step(&mut self) -> Option<Game> {
        let (loads, vram) = unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            (read_array(self.engine, true), read_array(self.memory, false))
        };
        if !self.ready { // rate counters need two samples
            self.ready = true;
            return None;
        }
        let (fg_pid, covers, hz) = foreground();
        let names: HashMap<u32, String> = procs::snapshot().into_iter().map(|p| (p.pid, p.name)).collect();
        let mut by_pid: HashMap<u32, Candidate> = HashMap::new();
        for (pid, v) in loads {
            by_pid.entry(pid).or_default().gpu_3d = v.min(100.0);
        }
        for (pid, bytes) in vram {
            by_pid.entry(pid).or_default().vram_gb = bytes / (1024.0 * 1024.0 * 1024.0);
        }
        let list: Vec<Candidate> = by_pid.into_iter().map(|(pid, mut c)| {
            c.pid = pid;
            c.name = names.get(&pid).cloned().unwrap_or_default();
            c.foreground = pid == fg_pid;
            c.covers_screen = c.foreground && covers;
            c
        }).collect();
        let found = pick(&list)?;
        let seconds = match self.last {
            Some((pid, s)) if pid == found.pid => s + 1,
            _ => 1,
        };
        self.last = Some((found.pid, seconds));
        Some(Game { name: found.name.clone(), pid: found.pid, gpu_3d: found.gpu_3d, vram_gb: found.vram_gb,
                    foreground: found.foreground, covers_screen: found.covers_screen, seconds,
                    refresh_hz: if found.foreground { hz } else { 0 } })
    }
}

impl Drop for Detector {
    fn drop(&mut self) {
        unsafe { let _ = PdhCloseQuery(self.query); }
    }
}

/// pid from an instance name like "pid_1234_luid_0x00000000_0x0000F0A1_phys_0_eng_0_engtype_3D".
pub fn parse_instance(name: &str) -> Option<(u32, &str)> {
    let rest = name.strip_prefix("pid_")?;
    let (pid, tail) = rest.split_once('_')?;
    Some((pid.parse().ok()?, tail))
}

/// Sums counter instances per pid. For the engine counter only 3D engines count (video decode and copy engines
/// would make a video player look like a game).
unsafe fn read_array(counter: PDH_HCOUNTER, only_3d: bool) -> HashMap<u32, f64> {
    let (mut size, mut count) = (0u32, 0u32);
    let status = unsafe { PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None) };
    if status != PDH_MORE_DATA || size == 0 {
        return HashMap::new();
    }
    let mut buf = vec![0u64; size as usize / 8 + 1]; // u64 keeps the items aligned
    let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
    if unsafe { PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) } != 0 {
        return HashMap::new();
    }
    let mut out = HashMap::new();
    for i in 0..count as usize {
        let item = unsafe { &*items.add(i) };
        let name = unsafe { item.szName.to_string() }.unwrap_or_default();
        let Some((pid, tail)) = parse_instance(&name) else { continue };
        if only_3d && !tail.ends_with("engtype_3D") {
            continue;
        }
        *out.entry(pid).or_insert(0.0) += unsafe { item.FmtValue.Anonymous.doubleValue };
    }
    out
}

/// (pid of the window in front, whether that window covers its whole monitor, that monitor's refresh rate)
fn foreground() -> (u32, bool, u32) {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.0.is_null() || IsIconic(hwnd).as_bool() {
            return (0, false, 0);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let mut rect = RECT::default();
        let mut ex = MONITORINFOEXW::default();
        ex.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let known = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut ex as *mut _ as *mut MONITORINFO).as_bool();
        let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        let hz = if known && EnumDisplaySettingsW(PCWSTR(ex.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool() {
            mode.dmDisplayFrequency
        } else {
            0
        };
        let info = ex.monitorInfo;
        let covers = known && GetWindowRect(hwnd, &mut rect).is_ok()
            && rect.left <= info.rcMonitor.left && rect.top <= info.rcMonitor.top
            && rect.right >= info.rcMonitor.right && rect.bottom >= info.rcMonitor.bottom;
        (pid, covers, hz)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, gpu: f64, vram: f64, fg: bool, covers: bool) -> Candidate {
        Candidate { pid: 1, name: name.into(), gpu_3d: gpu, vram_gb: vram, foreground: fg, covers_screen: covers }
    }

    #[test]
    fn parses_counter_instances() {
        assert_eq!(parse_instance("pid_1234_luid_0x0_0x1_phys_0_eng_0_engtype_3D"), Some((1234, "luid_0x0_0x1_phys_0_eng_0_engtype_3D")));
        assert_eq!(parse_instance("garbage"), None);
    }

    #[test]
    fn borderless_game_with_modest_gpu_load_is_found() {
        // the original complaint: a borderless game on the main monitor at ~50% GPU was reported as "no game"
        let list = [c("SomeGame.exe", 52.0, 9.0, true, true), c("dwm.exe", 12.0, 0.4, false, false)];
        assert_eq!(pick(&list).unwrap().name, "SomeGame.exe");
    }

    #[test]
    fn an_unknown_game_in_the_background_is_found_by_its_gpu_use() {
        let list = [c("firefox.exe", 2.0, 0.3, true, false), c("NewGame-Win64-Shipping.exe", 70.0, 7.0, false, false)];
        assert_eq!(pick(&list).unwrap().name, "NewGame-Win64-Shipping.exe");
    }

    #[test]
    fn desktop_and_idle_programs_are_not_games() {
        let list = [c("dwm.exe", 20.0, 2.0, true, true), c("explorer.exe", 10.0, 2.0, true, true), c("FramePulse-rs.exe", 10.0, 0.2, true, false),
                    c("chrome.exe", 1.0, 0.5, true, false)];
        assert!(pick(&list).is_none());
    }

    #[test]
    fn foreground_game_wins_over_a_busier_background_program() {
        let list = [c("Render.exe", 95.0, 3.0, false, false), c("Game.exe", 60.0, 6.0, true, true)];
        assert_eq!(pick(&list).unwrap().name, "Game.exe");
    }

    #[test]
    fn detector_starts_and_reports_nothing_odd_on_this_pc() {
        // Only checks that the counters can be read without error; whether a game runs depends on the PC.
        if let Some(mut d) = Detector::new() {
            let _ = d.step();
            std::thread::sleep(std::time::Duration::from_millis(1100));
            let _ = d.step();
        }
    }
}

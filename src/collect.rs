//! Windows configuration readers for the scan: registry values, power settings, pagefile, services, startup
//! entries, displays and a short process sample. Everything is read-only.
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::Duration;

use regex::Regex;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::Win32::Graphics::Gdi::{DEVMODEW, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE,
    EnumDisplayDevicesW, EnumDisplaySettingsW};
use windows::core::PCWSTR;
use wmi::{Variant, WMIConnection};

use crate::scan::{Display, PageFile, ProcGroup, Service, Startup, Win};

type Row = HashMap<String, Variant>;

const NO_WINDOW: u32 = 0x0800_0000;

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).creation_flags(NO_WINDOW).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn hex_values(text: &str) -> Vec<u64> {
    Regex::new(r"0x[0-9a-fA-F]{8}").unwrap().find_iter(text)
        .filter_map(|m| u64::from_str_radix(&m.as_str()[2..], 16).ok()).collect()
}

/// AC value of a power setting: the second-to-last hex number powercfg prints (independent of display language).
fn power_ac(sub: &str, setting: &str) -> Option<u32> {
    let v = hex_values(&run("powercfg", &["/qh", "SCHEME_CURRENT", sub, setting])?);
    (v.len() >= 2).then(|| v[v.len() - 2] as u32)
}

fn reg_u32(root: winreg::HKEY, path: &str, name: &str) -> Option<u32> {
    RegKey::predef(root).open_subkey(path).ok()?.get_value::<u32, _>(name).ok()
}

fn num(r: &Row, key: &str) -> Option<u64> {
    match r.get(key)? {
        Variant::UI1(v) => Some(*v as u64),
        Variant::UI2(v) => Some(*v as u64),
        Variant::UI4(v) => Some(*v as u64),
        Variant::UI8(v) => Some(*v),
        Variant::I4(v) => u64::try_from(*v).ok(),
        Variant::I8(v) => u64::try_from(*v).ok(),
        Variant::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn text(r: &Row, key: &str) -> Option<String> {
    match r.get(key)? {
        Variant::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

pub fn windows_settings(wmi: &WMIConnection) -> Win {
    let mut w = Win::default();
    // power plan
    if let Some(scheme) = run("powercfg", &["/getactivescheme"]) {
        w.plan_guid = Regex::new(r"[0-9a-fA-F]{8}-(?:[0-9a-fA-F]{4}-){3}[0-9a-fA-F]{12}").unwrap().find(&scheme).map(|m| m.as_str().to_lowercase());
        w.plan_name = Regex::new(r"\((.*)\)").unwrap().captures(&scheme).map(|c| c[1].to_string());
    }
    w.min_cores_ac = power_ac("SUB_PROCESSOR", "CPMINCORES");
    w.usb_suspend_ac = power_ac("2a737441-1930-4402-8d77-b2bebba308a3", "48e6b7a6-50f5-4782-a5d4-53bb8f07e226");
    w.aspm_ac = power_ac("501a4d13-42af-4429-9fd1-a8218c268e20", "ee12f906-d277-404b-b6da-e5fa1a576df5");
    w.max_state_ac = power_ac("54533251-82be-4824-96c1-47b60b740d00", "bc5038f7-23e0-4960-96da-33abaf5935ec");
    w.boost_mode_ac = power_ac("54533251-82be-4824-96c1-47b60b740d00", "be337238-0d82-4146-a960-4f3749d470c7");
    // registry
    w.hags = reg_u32(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode");
    w.game_mode = reg_u32(HKEY_CURRENT_USER, r"Software\Microsoft\GameBar", "AutoGameModeEnabled");
    w.dvr_history = reg_u32(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\GameDVR", "HistoricalCaptureEnabled");
    w.mpo_test_mode = reg_u32(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\Dwm", "OverlayTestMode");
    w.directx = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Microsoft\DirectX\UserGpuPreferences").ok()
        .and_then(|k| k.get_value::<String, _>("DirectXUserGlobalSettings").ok()).unwrap_or_default();
    // pagefile
    if let Some(cs) = wmi.raw_query::<Row>("SELECT AutomaticManagedPagefile FROM Win32_ComputerSystem").ok().and_then(|v| v.into_iter().next()) {
        w.pagefile_known = true;
        w.pagefile_auto = matches!(cs.get("AutomaticManagedPagefile"), Some(Variant::Bool(true)));
    }
    for f in wmi.raw_query::<Row>("SELECT Name, AllocatedBaseSize, PeakUsage FROM Win32_PageFileUsage").unwrap_or_default() {
        w.pagefiles.push(PageFile { name: text(&f, "Name").unwrap_or_default(), allocated_mb: num(&f, "AllocatedBaseSize").unwrap_or(0), peak_mb: num(&f, "PeakUsage").unwrap_or(0) });
    }
    // virtualization-based security (only ever reported, never advised against)
    if let Ok(dg) = WMIConnection::with_namespace_path("ROOT\\Microsoft\\Windows\\DeviceGuard") {
        if let Some(r) = dg.raw_query::<Row>("SELECT VirtualizationBasedSecurityStatus, SecurityServicesRunning FROM Win32_DeviceGuard").ok().and_then(|v| v.into_iter().next()) {
            w.vbs_status = num(&r, "VirtualizationBasedSecurityStatus").map(|v| v as u32);
            if let Some(Variant::Array(items)) = r.get("SecurityServicesRunning") {
                w.vbs_services = items.iter().filter_map(|v| match v { Variant::UI4(n) => Some(*n), Variant::UI2(n) => Some(*n as u32), Variant::I4(n) => Some(*n as u32), _ => None }).collect();
            }
        }
    }
    w
}

pub fn services(wmi: &WMIConnection) -> Vec<Service> {
    wmi.raw_query::<Row>("SELECT Name, State, StartMode FROM Win32_Service WHERE Name='DiagTrack' OR Name='SysMain' OR Name='WSearch'")
        .unwrap_or_default().iter().map(|r| Service {
            name: text(r, "Name").unwrap_or_default(),
            running: text(r, "State").is_some_and(|s| s == "Running"),
            start: text(r, "StartMode").unwrap_or_default(),
        }).collect()
}

/// Startup entries with the enabled/disabled state Task Manager stores.
pub fn startup(wmi: &WMIConnection) -> Vec<Startup> {
    let mut approved: HashMap<String, bool> = HashMap::new();
    for (root, base) in [(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved"),
                         (HKEY_LOCAL_MACHINE, r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved")] {
        for sub in ["Run", "Run32", "StartupFolder"] {
            if let Ok(key) = RegKey::predef(root).open_subkey(format!(r"{base}\{sub}")) {
                for (name, value) in key.enum_values().flatten() {
                    if let Some(first) = value.bytes.first() {
                        approved.insert(name, first & 1 == 0);
                    }
                }
            }
        }
    }
    wmi.raw_query::<Row>("SELECT Name FROM Win32_StartupCommand").unwrap_or_default().iter().filter_map(|r| {
        let name = text(r, "Name")?;
        let enabled = approved.get(&name).or_else(|| approved.get(&format!("{name}.lnk"))).copied().unwrap_or(true);
        Some(Startup { name, enabled })
    }).collect()
}

fn wide(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())])
}

/// Current and best refresh rate (at the current resolution) of each monitor attached to the desktop.
pub fn displays() -> Vec<Display> {
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        let mut dev = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), i, &mut dev, 0) }.as_bool() {
            break;
        }
        i += 1;
        if dev.StateFlags.0 & 1 == 0 {
            continue; // not attached to the desktop
        }
        let name = PCWSTR(dev.DeviceName.as_ptr());
        let mut cur = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        if !unsafe { EnumDisplaySettingsW(name, ENUM_CURRENT_SETTINGS, &mut cur) }.as_bool() {
            continue;
        }
        let mut best = cur.dmDisplayFrequency;
        let mut mode = 0u32;
        let mut m = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        while unsafe { EnumDisplaySettingsW(name, ENUM_DISPLAY_SETTINGS_MODE(mode), &mut m) }.as_bool() {
            if (m.dmPelsWidth, m.dmPelsHeight) == (cur.dmPelsWidth, cur.dmPelsHeight) {
                best = best.max(m.dmDisplayFrequency);
            }
            mode += 1;
        }
        out.push(Display {
            name: wide(&dev.DeviceName).replace("\\\\.\\", ""), adapter: wide(&dev.DeviceString),
            width: cur.dmPelsWidth, height: cur.dmPelsHeight, hz: cur.dmDisplayFrequency, max_hz: best,
        });
    }
    out
}

/// Programs grouped by name: memory and CPU over about a second. Reads the system process table only.
pub fn processes(threads: u32) -> Vec<ProcGroup> {
    let mut tracker = crate::procs::Tracker::new(threads as usize);
    std::thread::sleep(Duration::from_millis(1000));
    tracker.step().into_iter().map(|g| ProcGroup { name: g.name, count: g.count, cpu_pct: g.cpu_pct, ram_mb: g.private_gb * 1024.0 }).collect()
}

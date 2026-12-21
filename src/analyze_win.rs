//! Rules for Windows settings, displays, background apps, services and startup entries.
//! Ported from the Python windows_config and background analyzers. Security features are only ever reported:
//! this app never suggests turning one off.
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::findings::{Finding, Severity::*};
use crate::kb;
use crate::scan::Inventory;

fn offenders() -> &'static Value {
    static D: OnceLock<Value> = OnceLock::new();
    D.get_or_init(|| serde_json::from_str(include_str!("../assets/data/offenders.json")).unwrap_or(Value::Null))
}

const SYSTEM: [&str; 18] = crate::procs::SYSTEM_NAMES;
// An overlay app being open does not mean its overlay is on (and many people keep NVIDIA/Steam overlays on on purpose),
// so overlay apps are only a tip. RGB suites and local AI servers are warned about as soon as they run.
const ALWAYS_WARN: [&str; 2] = ["rgb", "ai"];

pub fn rules(inv: &Inventory, out: &mut Vec<Finding>) {
    windows_rules(inv, out);
    display_rules(inv, out);
    background_rules(inv, out);
}

fn windows_rules(inv: &Inventory, out: &mut Vec<Finding>) {
    let w = &inv.win;
    let laptop = kb::is_laptop(inv);
    let dual_x3d = Regex::new(r"(79|99)\d0X3D").unwrap().is_match(&inv.cpu_name);

    if let Some(guid) = &w.plan_guid {
        let plan = match guid.as_str() {
            g if g.starts_with("381b4222") => "Balanced".to_string(),
            g if g.starts_with("a1841308") => "Power saver".to_string(),
            g if g.starts_with("8c5e7fda") => "High performance".to_string(),
            g if g.starts_with("e9a42b02") => "Ultimate Performance".to_string(),
            _ => w.plan_name.clone().unwrap_or_else(|| "Custom".into()),
        };
        let saver = guid.starts_with("a1841308");
        if saver || (guid.starts_with("381b4222") && !laptop && !dual_x3d) {
            out.push(Finding::new("power_plan", if saver { Critical } else { Warning }, "Power", format!("Power plan is '{plan}'"))
                .what("Windows may downclock or park cores between frames.")
                .why("Game threads are bursty; slow clock ramp-up shows as stutter.")
                .impact("1-10% on 1% lows (more with Power saver).")
                .steps(&["Control Panel > Power Options > High performance.", "Or run: powercfg /setactive SCHEME_MIN"])
                .undo(format!("powercfg /setactive {guid}")));
        } else {
            out.push(Finding::good("power_plan", "Power", format!("Power plan: {plan}"), ""));
        }
    }
    if let (Some(cores), false) = (w.min_cores_ac, dual_x3d) {
        if cores < 100 && !laptop {
            out.push(Finding::new("core_parking", Warning, "Power", format!("Core parking allowed (minimum unparked cores {cores}%)"))
                .what("Windows may put idle cores to sleep.").why("Waking a parked core adds latency to a new game thread.")
                .impact("Occasional microstutter.")
                .steps(&["Run in PowerShell: powercfg /setacvalueindex SCHEME_CURRENT SUB_PROCESSOR CPMINCORES 100",
                    "Then: powercfg /setactive SCHEME_CURRENT"])
                .undo(format!("powercfg /setacvalueindex SCHEME_CURRENT SUB_PROCESSOR CPMINCORES {cores}; powercfg /setactive SCHEME_CURRENT")));
        } else if cores >= 100 {
            out.push(Finding::good("core_parking", "Power", "Core parking disabled", ""));
        }
    }

    // Security features are reported, never advised against.
    let hvci = w.vbs_services.contains(&2);
    if hvci || w.vbs_status == Some(2) {
        out.push(Finding::good("vbs", "Security", if hvci { "Memory Integrity is on" } else { "Virtualization-Based Security is on" },
            "Important protection for Windows; keep it on."));
    } else if w.vbs_status.is_some() {
        out.push(Finding::new("vbs", Tip, "Security", "Virtualization-Based Security is not running")
            .why("It protects the Windows kernel against malicious drivers.")
            .steps(&["Optional: Windows Security > Device security > Core isolation > Memory integrity."]));
    }

    match w.hags {
        Some(1) => out.push(Finding::new("hags", Warning, "Graphics", "Hardware-accelerated GPU scheduling is off")
            .what("The CPU manages the GPU work queue.").why("Required for DLSS Frame Generation; can lower latency.").impact("0-5%.")
            .steps(&["Settings > System > Display > Graphics > Change default graphics settings > turn on, reboot."])
            .undo("Turn the same switch off.")),
        Some(2) => out.push(Finding::good("hags", "Graphics", "Hardware-accelerated GPU scheduling on", "")),
        _ => {}
    }
    if w.game_mode == Some(0) {
        out.push(Finding::new("game_mode", Warning, "Windows", "Game Mode is off")
            .what("Windows will not prioritise the game.").why("Updates and background work can interrupt gameplay.")
            .impact("Stutter during background activity.").steps(&["Settings > Gaming > Game Mode: On."]).undo("Turn Game Mode off."));
    } else {
        out.push(Finding::good("game_mode", "Windows", "Game Mode on", ""));
    }
    if w.dvr_history == Some(1) {
        out.push(Finding::new("game_dvr", Warning, "Windows", "Background game recording is on")
            .what("Xbox Game Bar records continuously.").why("Uses encoder, RAM and disk.").impact("2-8%.")
            .steps(&["Settings > Gaming > Captures > 'Record what happened': Off."]).undo("Turn it back on."));
    }

    if w.pagefile_known {
        let total_gb = w.pagefiles.iter().map(|f| f.allocated_mb).sum::<u64>() as f64 / 1024.0;
        if w.pagefiles.is_empty() && !w.pagefile_auto {
            out.push(Finding::new("pagefile_off", Critical, "Memory", "Pagefile is disabled")
                .what("No virtual memory backing.")
                .why("Many games reserve far more memory than they use; without a pagefile they crash or stall.")
                .impact("Crashes to desktop and hard freezes.")
                .steps(&["Run SystemPropertiesPerformance.exe > Advanced > Virtual memory > Change.",
                    "Tick 'Automatically manage paging file size' and reboot."]));
        } else if !w.pagefiles.is_empty() && !w.pagefile_auto && total_gb < 16.0 {
            out.push(Finding::new("pagefile_small", Warning, "Memory", format!("Fixed pagefile is small ({total_gb:.0} GB)"))
                .what("Manually sized pagefile.").why("Commit limit can be reached in long sessions.").impact("Crashes or stalls.")
                .steps(&["SystemPropertiesPerformance.exe > Advanced > Virtual memory: system managed, on your fastest SSD."]));
        } else if !w.pagefiles.is_empty() {
            let peak = w.pagefiles.iter().map(|f| f.peak_mb).max().unwrap_or(0) as f64 / 1024.0;
            let names = w.pagefiles.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ");
            out.push(Finding::good("pagefile", "Memory",
                format!("Pagefile {} ({total_gb:.0} GB)", if w.pagefile_auto { "system-managed" } else { "configured" }),
                format!("Peak use since boot: {peak:.1} GB. Location: {names}")));
        }
    }

    if w.boost_mode_ac == Some(0) || w.max_state_ac.is_some_and(|m| m < 100) {
        out.push(Finding::new("cpu_capped", Critical, "Power", "The power plan is limiting CPU speed")
            .what(format!("Maximum processor state {}%, boost mode {}.", w.max_state_ac.map_or("?".into(), |v| v.to_string()),
                w.boost_mode_ac.map_or("?".into(), |v| v.to_string())))
            .why("The CPU cannot boost.").impact("Large loss of FPS and 1% lows.")
            .steps(&["Control Panel > Power Options > Change plan settings > Advanced > Processor power management: maximum state 100%.",
                "Or restore the plan's default settings."]));
    }
    let links: Vec<&str> = [("USB selective suspend", w.usb_suspend_ac), ("PCIe link power saving", w.aspm_ac)].iter()
        .filter(|(_, v)| v.is_some_and(|v| v != 0)).map(|(n, _)| *n).collect();
    if !links.is_empty() && !laptop {
        out.push(Finding::new("link_power", Tip, "Power", format!("{} enabled", links.join(" and ")))
            .what("Normal default. Only worth changing if devices drop out or the first seconds of load hitch.")
            .why("Waking a sleeping link adds delay.").impact("Usually none; test it.")
            .steps(&["Power Options > Advanced settings: USB settings / PCI Express."])
            .undo("Set them back to Enabled / Moderate power savings."));
    }

    let boot = inv.boot_options.to_uppercase();
    let forced: Vec<&str> = ["USEPLATFORMCLOCK", "USEPLATFORMTICK", "DISABLEDYNAMICTICK", "NUMPROC="].into_iter().filter(|w| boot.contains(w)).collect();
    if !forced.is_empty() {
        out.push(Finding::new("boot_tweaks", Warning, "Windows", format!("Boot options from a 'tweak' are set: {}", forced.join(", ")))
            .what("Timer or processor-count overrides.")
            .why("Microsoft documents timer overrides as debugging only; they often make stutter worse.")
            .impact("Stutter or fewer threads.")
            .steps(&["In an admin prompt: bcdedit /deletevalue <name> (useplatformclock, useplatformtick, disabledynamictick or numproc), then reboot."])
            .undo("bcdedit /set <name> <old value>"));
    }
    if w.directx.contains("SwapEffectUpgradeEnable=0") {
        out.push(Finding::new("windowed_opt", Tip, "Graphics", "Optimizations for windowed games are off")
            .why("Borderless games then use the older, higher-latency present path.").impact("Latency; sometimes pacing.")
            .steps(&["Settings > System > Display > Graphics > turn on 'Optimizations for windowed games'."]).undo("Turn it off again."));
    }
    if w.mpo_test_mode == Some(5) {
        out.push(Finding::new("mpo_off", Tip, "Graphics", "Multiplane Overlay (MPO) has been disabled by a registry tweak")
            .why("Only useful against specific flicker/stutter.").impact("If you did not need it, restore the default.")
            .steps(&["Delete HKLM\\SOFTWARE\\Microsoft\\Windows\\Dwm\\OverlayTestMode and reboot."]));
    }
}

fn display_rules(inv: &Inventory, out: &mut Vec<Finding>) {
    // Remote-play and virtual display drivers (Parsec, "Virtual Display" ...) are not hardware.
    let virtual_names = ["virtual", "parsec"];
    let mut virtuals: Vec<String> = inv.virtual_adapters.iter().filter(|a| {
        let a = a.to_lowercase();
        virtual_names.iter().any(|v| a.contains(v))
    }).cloned().collect();
    virtuals.sort();
    virtuals.dedup();
    if !virtuals.is_empty() {
        out.push(Finding::new("virtual_display", Tip, "Display", format!("Virtual display adapter installed: {}", virtuals.join(", ")))
            .what("No proof it hurts, but NVIDIA lists a driver issue involving virtual display adapters.")
            .why("It takes part in desktop composition.").impact("Usually none.")
            .steps(&["If stutter persists, disable it in Device Manager > Display adapters and compare."]).undo("Enable it again."));
    }
    let screens: Vec<_> = inv.displays.iter().filter(|d| !virtual_names.iter().any(|v| d.adapter.to_lowercase().contains(v))).collect();
    if screens.len() > 1 {
        let mut hz: Vec<u32> = screens.iter().map(|d| d.hz).collect();
        hz.sort();
        hz.dedup();
        out.push(Finding::new("multi_monitor", Tip, "Display", "Second monitor: test its effect")
            .what(format!("Refresh rates in use: {} Hz.", hz.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")))
            .why("Video or animated apps on another screen can disturb frame pacing, especially with G-Sync.").impact("Varies.")
            .steps(&["Compare a recording with the second monitor's video/browser closed.", "NVIDIA Control Panel: G-Sync for full-screen mode only."]));
    }
    if inv.nv.is_some() {
        if let Some(top) = screens.iter().map(|d| d.max_hz).filter(|h| *h >= 100).max() {
            let cap = (top as f64 - top as f64 * top as f64 / 3600.0) as i64;
            out.push(Finding::new("vrr_cap", Tip, "Display", "G-Sync / V-Sync / FPS cap recipe (check by hand)")
                .what("These settings cannot be read from Windows.")
                .why("Frames above the refresh rate leave the G-Sync range and pace unevenly.").impact("Smoother motion.")
                .steps(&["NVIDIA Control Panel: G-Sync on, Vertical sync On.".to_string(), "In game: V-Sync off.".to_string(),
                    format!("Cap FPS a few below refresh (about {cap} at {top} Hz); Reflex does this automatically.")]));
        }
    }
    for d in &screens {
        if d.max_hz > d.hz + 2 {
            out.push(Finding::new(&format!("refresh_{}", d.name), if d.hz <= 60 { Critical } else { Warning }, "Display",
                format!("{} at {} Hz, supports {} Hz", d.name, d.hz, d.max_hz))
                .what(format!("{}x{} on {}.", d.width, d.height, d.adapter))
                .why("Frames above the refresh rate are never shown.").impact("Visibly choppier motion.")
                .steps(&["Settings > System > Display > Advanced display > Choose a refresh rate.",
                    "Use a DisplayPort or HDMI 2.1 cable if the high rate is missing."]).undo("Select the previous rate."));
        } else {
            out.push(Finding::good(&format!("refresh_{}", d.name), "Display",
                format!("{}: {} Hz ({}x{})", d.name, d.hz, d.width, d.height), ""));
        }
    }
}

fn background_rules(inv: &Inventory, out: &mut Vec<Finding>) {
    let by_name: std::collections::HashMap<String, &crate::scan::ProcGroup> = inv.procs.iter().map(|p| (p.name.to_lowercase(), p)).collect();
    let groups = offenders().as_object();
    for (key, group) in groups.into_iter().flatten() {
        let names: Vec<&str> = group["processes"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).collect();
        let hits: Vec<_> = names.iter().filter_map(|n| by_name.get(*n)).collect();
        if hits.is_empty() {
            continue;
        }
        let ram: f64 = hits.iter().map(|p| p.ram_mb).sum();
        let cpu: f64 = hits.iter().map(|p| p.cpu_pct).sum();
        if (key == "browser" && ram < 1500.0 && cpu < 3.0) || (key == "sync" && ram < 300.0 && cpu < 2.0) {
            continue;
        }
        let mut shown: Vec<&str> = hits.iter().map(|p| p.name.as_str()).collect();
        shown.sort();
        let heavy = ram > 4000.0 || cpu > 5.0;
        let mut steps = vec!["Exit from the tray icon before playing (or disable the in-app overlay).".to_string(),
            "Task Manager > Startup apps: disable what you do not need at boot.".to_string(),
            "To test the effect, close them all, record a session, and compare.".to_string()];
        if key == "overlay" {
            steps = ["An app running does not mean its overlay is on, and overlays you like can stay. Only if a game stutters or crashes, test with them off one at a time:",
                "Discord: User Settings > Game Overlay: Off.", "NVIDIA App: Settings > turn off NVIDIA Overlay.",
                "Settings > Gaming > Game Bar: Off."].map(String::from).to_vec();
        }
        out.push(Finding::new(&format!("proc_{key}"), if heavy || ALWAYS_WARN.contains(&key.as_str()) { Warning } else { Tip },
            "Background", format!("{} running: {}", group["label"].as_str().unwrap_or(key), shown.join(", ")))
            .what(format!("Using {ram:.0} MB RAM and {cpu:.1}% total CPU right now."))
            .why(group["why"].as_str().unwrap_or("")).impact("Microstutter and lower 1% lows; varies by setup.").steps(&steps));
    }
    let known: std::collections::HashSet<&str> = groups.into_iter().flatten()
        .flat_map(|(_, g)| g["processes"].as_array().into_iter().flatten().filter_map(|v| v.as_str())).collect();
    let mut hogs: Vec<_> = inv.procs.iter().filter(|p| !SYSTEM.contains(&p.name.to_lowercase().as_str())
        && p.cpu_pct > 5.0 && !known.contains(p.name.to_lowercase().as_str())).collect();
    hogs.sort_by(|a, b| b.cpu_pct.total_cmp(&a.cpu_pct));
    hogs.truncate(5);
    if !hogs.is_empty() {
        out.push(Finding::new("cpu_hogs", Tip, "Background", format!("Programs using noticeable CPU right now: {}",
            hogs.iter().map(|p| format!("{} ({:.0}%)", p.name, p.cpu_pct)).collect::<Vec<_>>().join(", ")))
            .what("Measured over a second during the scan. If one of these is the game you are playing, that is normal.")
            .why("Anything else takes CPU time away from the game's main thread.")
            .impact("Depends on load.").steps(&["Check what each one is and close it before playing."]));
    }

    for s in &inv.services {
        let (label, why) = match s.name.as_str() {
            "DiagTrack" => ("Connected User Experiences and Telemetry", "Periodic disk and CPU bursts from telemetry uploads."),
            "SysMain" => ("SysMain (Superfetch)", "Can cause disk/RAM activity during play; most relevant with HDDs or low RAM."),
            "WSearch" => ("Windows Search indexer", "Indexing while you play competes for disk and CPU."),
            _ => continue,
        };
        if s.running {
            out.push(Finding::new(&format!("svc_{}", s.name), Tip, "Services", format!("{label} is running"))
                .what(format!("Service {}.", s.name)).why(why).impact("Usually small; test before leaving disabled.")
                .steps(&[format!("Optional: stop it only for a gaming session (admin PowerShell: Stop-Service {}). It returns after reboot.", s.name)])
                .undo(format!("Start-Service {}", s.name)));
        }
    }

    let enabled: Vec<&str> = inv.startup.iter().filter(|s| s.enabled).map(|s| s.name.as_str()).collect();
    let mut unique: Vec<&str> = enabled.clone();
    unique.sort();
    unique.dedup();
    if enabled.len() > 6 {
        out.push(Finding::new("startup", if enabled.len() > 12 { Warning } else { Tip }, "Startup", format!("{} apps start with Windows", enabled.len()))
            .what(unique.join(", ")).why("Each one stays resident in RAM.").impact("Less free memory for the game.")
            .steps(&["Task Manager > Startup apps > Disable what you do not need."]).undo("Enable it again in the same list."));
    } else if !enabled.is_empty() {
        out.push(Finding::good("startup", "Startup", format!("Only {} startup apps", enabled.len()), unique.join(", ")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{Display, PageFile, ProcGroup, Service, Startup, Win};

    fn base() -> Inventory {
        Inventory {
            cpu_name: "AMD Ryzen 5 9600X 6-Core Processor".into(),
            win: Win {
                plan_guid: Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".into()), min_cores_ac: Some(100), hags: Some(2), game_mode: Some(1),
                pagefile_known: true, pagefile_auto: true,
                pagefiles: vec![PageFile { name: "C:\\pagefile.sys".into(), allocated_mb: 8192, peak_mb: 2048 }],
                vbs_status: Some(2), vbs_services: vec![2], ..Default::default()
            },
            displays: vec![Display { name: "DISPLAY1".into(), adapter: "NVIDIA GeForce".into(), width: 2560, height: 1440, hz: 165, max_hz: 165 }],
            ..Default::default()
        }
    }

    fn run(inv: &Inventory) -> Vec<Finding> {
        let mut out = Vec::new();
        rules(inv, &mut out);
        out
    }

    #[test]
    fn healthy_settings_raise_nothing() {
        let f = run(&base());
        assert!(!f.iter().any(|f| matches!(f.severity, Critical | Warning)), "{:?}", f.iter().map(|f| &f.id).collect::<Vec<_>>());
    }

    #[test]
    fn balanced_plan_on_a_desktop_is_a_warning_but_not_for_dual_ccd_x3d() {
        let mut inv = base();
        inv.win.plan_guid = Some("381b4222-f694-41f0-9685-ff5bb260df2e".into());
        assert!(run(&inv).iter().any(|f| f.id == "power_plan" && f.severity == Warning));
        inv.cpu_name = "AMD Ryzen 9 7950X3D 16-Core Processor".into();
        assert!(run(&inv).iter().any(|f| f.id == "power_plan" && f.severity == Good));
    }

    #[test]
    fn power_saver_is_critical_and_cpu_cap_is_found() {
        let mut inv = base();
        inv.win.plan_guid = Some("a1841308-3541-4fab-bc81-f71556f20b4a".into());
        inv.win.max_state_ac = Some(80);
        let f = run(&inv);
        assert!(f.iter().any(|f| f.id == "power_plan" && f.severity == Critical));
        assert!(f.iter().any(|f| f.id == "cpu_capped" && f.severity == Critical));
    }

    #[test]
    fn unreadable_settings_are_never_reported_as_off() {
        let mut inv = base();
        inv.win = Win::default(); // nothing could be read
        let f = run(&inv);
        assert!(!f.iter().any(|f| matches!(f.severity, Critical | Warning)));
        assert!(!f.iter().any(|f| f.id == "pagefile_off"));
    }

    #[test]
    fn security_features_are_never_advised_against() {
        let mut inv = base();
        inv.win.vbs_status = Some(0);
        inv.win.vbs_services = vec![];
        for f in run(&inv).iter().filter(|f| f.id == "vbs") {
            let text = format!("{} {} {}", f.title, f.what, f.steps.join(" ")).to_lowercase();
            assert!(!text.contains("disable") && !text.contains("turn off"), "{text}");
        }
    }

    #[test]
    fn pagefile_off_and_low_refresh_rate() {
        let mut inv = base();
        inv.win.pagefiles.clear();
        inv.win.pagefile_auto = false;
        inv.displays[0].hz = 60;
        let f = run(&inv);
        assert!(f.iter().any(|f| f.id == "pagefile_off" && f.severity == Critical));
        assert!(f.iter().any(|f| f.id == "refresh_DISPLAY1" && f.severity == Critical));
    }

    #[test]
    fn virtual_display_adapter_is_noted() {
        let mut inv = base();
        inv.virtual_adapters = vec!["Parsec Virtual Display Adapter".into()];
        assert!(run(&inv).iter().any(|f| f.id == "virtual_display" && f.severity == Tip));
    }

    #[test]
    fn rgb_suites_warn_and_a_busy_program_is_only_a_tip() {
        let mut inv = base();
        inv.procs = vec![ProcGroup { name: "iCUE.exe".into(), count: 3, cpu_pct: 0.5, ram_mb: 300.0 },
                         ProcGroup { name: "SomeGame.exe".into(), count: 1, cpu_pct: 32.0, ram_mb: 9000.0 }];
        let f = run(&inv);
        assert!(f.iter().any(|f| f.id == "proc_rgb" && f.severity == Warning));
        assert!(f.iter().any(|f| f.id == "cpu_hogs" && f.severity == Tip));
    }

    #[test]
    fn overlay_apps_and_startup_clutter() {
        let mut inv = base();
        inv.procs = vec![ProcGroup { name: "Discord.exe".into(), count: 6, cpu_pct: 0.5, ram_mb: 500.0 }];
        inv.startup = (0..13).map(|i| Startup { name: format!("App{i}"), enabled: true }).collect();
        inv.services = vec![Service { name: "SysMain".into(), running: true, start: "Auto".into() }];
        let f = run(&inv);
        assert!(f.iter().any(|f| f.id == "proc_overlay" && f.severity == Tip), "overlay apps are only a tip");
        assert!(f.iter().any(|f| f.id == "startup" && f.severity == Warning));
        assert!(f.iter().any(|f| f.id == "svc_SysMain" && f.severity == Tip));
    }
}

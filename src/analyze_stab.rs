//! Crash history, hardware errors and driver history, judged from this PC's own event log.
//! Ported from the Python stability and drivers analyzers, plus two additions: power-loss signs (a PSU can only be
//! judged indirectly) and evidence checks that raise a known-issue tip to a warning when freezes are actually logged.
use std::collections::BTreeMap;

use chrono::{Duration, NaiveDateTime};

use crate::events::{Event, Events};
use crate::findings::{FAMILY, Finding, Severity::*};
use crate::kb;
use crate::scan::Inventory;

const CAT: &str = "Stability history";
const KP: &str = "Microsoft-Windows-Kernel-Power";
const RAM_TEST: [&str; 3] = [
    "Test the RAM at your current speed: TestMem5 (anta777 Extreme profile), at least 3 cycles with zero errors.",
    "Also run y-cruncher or OCCT (memory + CPU) for an hour. Windows Memory Diagnostic alone is too light.",
    "If errors appear, load BIOS defaults and retest to see whether the memory profile is the cause.",
];

fn memory_stop(code: u32) -> Option<&'static str> {
    Some(match code {
        0x0A => "IRQL_NOT_LESS_OR_EQUAL", 0x1A => "MEMORY_MANAGEMENT", 0x1E => "KMODE_EXCEPTION_NOT_HANDLED",
        0x3B => "SYSTEM_SERVICE_EXCEPTION", 0x4E => "PFN_LIST_CORRUPT", 0x50 => "PAGE_FAULT_IN_NONPAGED_AREA",
        0x7E => "SYSTEM_THREAD_EXCEPTION_NOT_HANDLED", 0x109 => "CRITICAL_STRUCTURE_CORRUPTION",
        0x139 => "KERNEL_SECURITY_CHECK_FAILURE", 0x124 => "WHEA_UNCORRECTABLE_ERROR", _ => return None,
    })
}

fn last(items: &[&Event]) -> String {
    items.iter().map(|e| e.time).max().map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

fn pick<'a>(ev: &'a Events, provider: &str, ids: &[u32]) -> Vec<&'a Event> {
    ev.list.iter().filter(|e| e.provider == provider && ids.contains(&e.id)).collect()
}

fn counts<K: Ord + Clone>(keys: impl Iterator<Item = K>) -> BTreeMap<K, usize> {
    let mut m = BTreeMap::new();
    for k in keys {
        *m.entry(k).or_insert(0) += 1;
    }
    m
}

fn bugcheck(e: &Event) -> Option<u32> {
    e.bugcheck.filter(|b| *b != 0)
}

fn gpu_resets(ev: &Events) -> Vec<&Event> {
    let mut v = pick(ev, "nvlddmkm", &[13, 14, 153]);
    v.extend(pick(ev, "Display", &[4101]));
    v
}

pub fn rules(inv: &Inventory, out: &mut Vec<Finding>) {
    let Some(ev) = &inv.events else { return };
    stability_rules(ev, out);
    power_signs(inv, ev, out);
    driver_rules(inv, ev, out);
    escalate_pcie(ev, out);
}

fn stability_rules(ev: &Events, out: &mut Vec<Finding>) {
    let days = ev.days;
    let crashes = pick(ev, KP, &[41]);
    if !crashes.is_empty() {
        let hard = crashes.iter().filter(|e| bugcheck(e).is_none() && !e.button).count();
        let blue: Vec<&&Event> = crashes.iter().filter(|e| bugcheck(e).is_some()).collect();
        let forced = crashes.len() - hard - blue.len();
        let codes = counts(blue.iter().filter_map(|e| bugcheck(e)));
        let listed = codes.iter().map(|(c, n)| format!("0x{c:X} {} x{n}", memory_stop(*c).unwrap_or("")).replace("  ", " ")).collect::<Vec<_>>().join(", ");
        let memory_like = codes.keys().any(|c| memory_stop(*c).is_some());
        let mut steps = vec!["Compare the dates with when you changed BIOS memory or CPU settings.".to_string()];
        steps.extend(RAM_TEST.map(String::from));
        steps.push("Minidumps are in C:\\Windows\\Minidump; open them with WinDbg (!analyze -v) to see the faulting driver.".into());
        out.push(Finding::new("crashes", if crashes.len() >= 2 { Critical } else { Warning }, CAT,
            format!("{} unclean shutdowns in {days} days (last {})", crashes.len(), last(&crashes)))
            .what(format!("{} blue screen(s){}; {hard} sudden reset/power loss with no error code; {forced} forced off with the power button.",
                blue.len(), if listed.is_empty() { String::new() } else { format!(": {listed}") }))
            .why(format!("A healthy PC has none apart from real power cuts. {}", if memory_like {
                "These stop codes are typical of unstable memory, though drivers can cause them too."
            } else { "Resets with no code point to hardware: memory/CPU overclock, PSU or heat." }))
            .impact("Crashes, and possible file corruption.").steps(&steps));
    } else {
        out.push(Finding::good("crashes", CAT, format!("No unclean shutdowns in {days} days"), ""));
    }

    let whea: Vec<&Event> = ev.list.iter().filter(|e| e.provider.ends_with("WHEA-Logger")).collect();
    let serious = whea.iter().any(|e| e.id != 17);
    if serious || whea.len() >= 10 {
        let ids = counts(whea.iter().map(|e| e.id)).iter().map(|(i, n)| format!("ID {i} x{n}")).collect::<Vec<_>>().join(", ");
        let mut steps = vec!["Remove overclocks/undervolts (Curve Optimizer, memory profile) and see if they stop.".to_string()];
        steps.extend(RAM_TEST.map(String::from));
        out.push(Finding::new("whea", if serious { Critical } else { Warning }, CAT,
            format!("{} hardware errors logged (WHEA), last {}", whea.len(), last(&whea))).what(ids)
            .why("The CPU or chipset reported a hardware fault (RAM, CPU, or PCIe for ID 17).").impact("Stutter and crashes.").steps(&steps));
    } else {
        out.push(Finding::good("whea", CAT, "No significant WHEA hardware errors", ""));
    }

    let gpu = gpu_resets(ev);
    if !gpu.is_empty() {
        let what = counts(gpu.iter().map(|e| e.id)).iter().map(|(i, n)| format!("ID {i} x{n}")).collect::<Vec<_>>().join(", ");
        out.push(Finding::new("gpu_errors", if gpu.len() >= 3 { Warning } else { Tip }, CAT,
            format!("{} GPU driver errors/resets, last {}", gpu.len(), last(&gpu))).what(what)
            .why("The graphics driver hit a fault or had to reset the GPU. Each one is a hitch, freeze or crash.")
            .impact("Freezes, black screens, game crashes.")
            .steps(&["Check the driver history finding before changing drivers: a newer one is not automatically better.",
                "Remove any GPU overclock; check the 12V-2x6 plug is fully seated.", "Disable overlays, then watch whether new events appear."]));
    }

    let disk: Vec<&Event> = ev.list.iter().filter(|e| ["disk", "stornvme", "storahci", "Ntfs", "Microsoft-Windows-Ntfs"].contains(&e.provider.as_str())).collect();
    if !disk.is_empty() {
        let what = counts(disk.iter().map(|e| (e.provider.clone(), e.id))).iter().map(|((p, i), n)| format!("{p} {i} x{n}")).collect::<Vec<_>>().join(", ");
        out.push(Finding::new("disk_errors", Warning, CAT, format!("{} storage errors, last {}", disk.len(), last(&disk))).what(what)
            .why("Resets and retried I/O freeze the game while it streams.").impact("Multi-second freezes.")
            .steps(&["Check drive health (CrystalDiskInfo), cables, and SSD firmware.", "Errors from a USB drive you unplugged can be ignored."]));
    }

    let exhausted = pick(ev, "Microsoft-Windows-Resource-Exhaustion-Detector", &[2004]);
    if !exhausted.is_empty() {
        out.push(Finding::new("commit_exhausted", Warning, CAT,
            format!("Windows ran low on virtual memory {} time(s), last {}", exhausted.len(), last(&exhausted)))
            .why("RAM plus pagefile was nearly full.").impact("Freezes and crashes.")
            .steps(&["Keep the pagefile system-managed, free space on C:, close memory-heavy apps."]));
    }
    let failed = pick(ev, "Microsoft-Windows-MemoryDiagnostics-Results", &[1102, 1202]);
    if !failed.is_empty() {
        out.push(Finding::new("memtest_failed", Critical, CAT, "Windows Memory Diagnostic found errors")
            .what(format!("Last {}.", last(&failed))).why("The RAM, or its current settings, is faulty.").impact("Crashes and corruption.")
            .steps(&["Load BIOS defaults and test again; replace the kit if it still fails."]));
    }
    let apps: Vec<&Event> = ev.list.iter().filter(|e| e.provider == "Application Error" || e.provider == "Application Hang").collect();
    if !apps.is_empty() {
        let mut by_app: Vec<(String, usize)> = counts(apps.iter().map(|e| e.app.clone().unwrap_or_else(|| "?".into()))).into_iter().collect();
        by_app.sort_by(|a, b| b.1.cmp(&a.1));
        out.push(Finding::new("app_crashes", Tip, CAT, format!("{} application crashes/hangs", apps.len()))
            .what(by_app.iter().take(8).map(|(a, n)| format!("{a} x{n}")).collect::<Vec<_>>().join(", "))
            .why("One program crashing is usually that program. Several unrelated games crashing points to hardware or drivers.")
            .steps(&["Note which games appear and when."]));
    }
    if !ev.failed.is_empty() {
        out.push(Finding::new("events_denied", Tip, CAT, "Some event logs could not be read (not checked)")
            .what(ev.failed.join(", ")).steps(&["Open FramePulse in Admin mode."]));
    }
}

/// A power supply cannot be read from Windows, so judge it by its signature: sudden resets with no error code.
fn power_signs(inv: &Inventory, ev: &Events, out: &mut Vec<Finding>) {
    let sudden: Vec<&Event> = pick(ev, KP, &[41]).into_iter().filter(|e| bugcheck(e).is_none() && !e.button).collect();
    if sudden.is_empty() {
        return;
    }
    let gpu_name = inv.nv.as_ref().map(|n| n.name.clone()).or_else(|| inv.gpus.first().cloned()).unwrap_or_default();
    let psu = kb::gpu_spec(&gpu_name, kb::is_laptop(inv)).psu_w;
    let rating = psu.map(|w| format!(" Your graphics card suggests a power supply of at least {w} W; the real rating cannot be read from Windows.")).unwrap_or_default();
    out.push(Finding::new("power_signs", if sudden.len() >= 2 { Warning } else { Tip }, "Power",
        format!("{} sudden power loss/reset event(s) with no error code", sudden.len()))
        .what(format!("Windows logged Kernel-Power 41 with no stop code and no power-button press, last {}.{rating}", last(&sudden)))
        .why("A power supply cannot be read directly, so this is its usual signature. Unstable memory or CPU settings, heat and a loose power cable look the same.")
        .impact("Sudden restarts while gaming, and possible file corruption.")
        .steps(&["Press the graphics card power plug (12V-2x6 / PCIe) in fully, with no adapter chains or bent cables.",
            "Plug the PC straight into the wall, not into a cheap power strip.",
            "Check the power supply's rating against the card's suggestion, and its age (many are rated 5-10 years).",
            "If resets only happen at full gaming load, limit the GPU power to about 80% for a day: if they stop, suspect power delivery.",
            "Rule out memory/CPU overclocks first (see the memory findings)."])
        .source(FAMILY));
}

/// Real evidence beats a generic tip: freezes while a known-issue setting is active raise the tip to a warning.
fn escalate_pcie(ev: &Events, out: &mut [Finding]) {
    let resets = gpu_resets(ev).len();
    let hangs = pick(ev, "Application Hang", &[1002]).len();
    if resets == 0 && hangs < 3 {
        return;
    }
    if let Some(f) = out.iter_mut().find(|f| f.id == "pcie_gen5_known") {
        f.severity = Warning;
        f.title = "PCIe Gen 5 on this GPU with signs of freezes: try Gen 4".into();
        f.what.push_str(&format!(" Your event log shows {resets} GPU driver reset(s) and {hangs} application hang(s) in {} days.", ev.days));
        f.impact = "Fewer freezes if the link generation is the cause (the speed cost of Gen 4 is typically 0-2%).".into();
    }
}

struct Period {
    version: String,
    current: bool,
    days: f64,
    gpu_errors: usize,
    crashes: usize,
}

fn periods(inv: &Inventory, ev: &Events) -> Vec<Period> {
    let window = inv.now - Duration::days(ev.days);
    let mut rows = Vec::new();
    for (i, (installed, version)) in inv.driver_history.iter().enumerate() {
        let end = inv.driver_history.get(i + 1).map(|n| n.0).unwrap_or(inv.now);
        let start: NaiveDateTime = (*installed).max(window);
        if end <= start {
            continue;
        }
        let inside = ev.list.iter().filter(|e| start <= e.time && e.time < end);
        let (mut gpu_errors, mut crashes) = (0, 0);
        for e in inside {
            gpu_errors += (e.provider == "nvlddmkm" || e.provider == "Display") as usize;
            crashes += (e.id == 41 && e.provider.ends_with("Kernel-Power")) as usize;
        }
        rows.push(Period { version: version.clone(), current: i + 1 == inv.driver_history.len(), days: (end - start).num_seconds() as f64 / 86400.0, gpu_errors, crashes });
    }
    rows
}

fn driver_rules(inv: &Inventory, ev: &Events, out: &mut Vec<Finding>) {
    let Some(current_version) = inv.nv.as_ref().map(|n| n.driver.clone()).filter(|v| !v.is_empty()) else { return };
    let rows = periods(inv, ev);
    let rate = |r: &Period| 30.0 * r.gpu_errors as f64 / r.days;
    let db = kb::db();
    let note = db["gpu_driver_issues"]["nvidia"][current_version.as_str()].as_str();
    let known = note.map(|n| format!(" Publicly reported for this version (as of {}, unverified press/community reports): {n}", db["as_of"].as_str().unwrap_or("?"))).unwrap_or_default();
    let steps = ["Do not update just because a newer driver exists. Change drivers only to fix a problem you actually have.",
        "When you do change: keep the installer of the version you have, do a clean install, and record the same game scene before and after."];
    let current = rows.iter().find(|r| r.current && r.version == current_version);
    if let Some(cur) = current {
        let describe = |r: &Period| format!("{}: {} GPU errors, {} unclean shutdowns in {:.0} days", r.version, r.gpu_errors, r.crashes, r.days);
        let history = rows.iter().map(describe).collect::<Vec<_>>().join(" | ");
        let better: Vec<&Period> = rows.iter().filter(|r| !r.current && r.days >= 14.0 && rate(r) < rate(cur) / 2.0
            // fewer GPU errors is no gain if the PC shut down more often in that period
            && r.crashes as f64 / r.days <= cur.crashes as f64 / cur.days).collect();
        if cur.gpu_errors >= 3 && !better.is_empty() {
            let best = better.iter().min_by(|a, b| (rate(a), a.crashes as f64 / a.days).partial_cmp(&(rate(b), b.crashes as f64 / b.days)).unwrap()).unwrap();
            out.push(Finding::new("driver_history", Warning, "Drivers", format!("Driver {} logged fewer GPU errors on this PC than {current_version}", best.version))
                .what(format!("{history}.{known}"))
                .why("This is your own event log. It is a hint, not proof: games played and BIOS settings also changed between periods.")
                .impact("Fewer driver resets, freezes and hitches, if the driver is the cause.")
                .steps(&[format!("If you have freezes or crashes now, try rolling back to {} from NVIDIA's driver archive (clean install). If all is well, change nothing.", best.version),
                    steps[1].to_string()])
                .undo(format!("Reinstall {current_version}.")));
        } else if cur.gpu_errors > 0 {
            out.push(Finding::new("driver_history", Tip, "Drivers", format!("Driver {current_version}: no earlier driver on this PC was clearly better"))
                .what(format!("{history}.{known}"))
                .why("Errors are logged on this driver, but changing is not clearly supported by your history. A GPU overclock, power cable, PSU or unstable RAM can cause the same events.")
                .impact("Avoids swapping to a worse driver.").steps(&steps));
        } else {
            out.push(Finding::good("driver_history", "Drivers", format!("Driver {current_version}: no GPU errors logged, keep it"), format!("{history}.{known}")));
        }
    } else {
        out.push(Finding::new("driver_history", Tip, "Drivers", format!("Driver {current_version}: no install history to judge it by"))
            .what(known.trim()).steps(&steps));
    }
    out.push(Finding::new("other_drivers", Tip, "Drivers", "Other drivers: leave alone unless something is wrong")
        .what("Chipset, network, audio and storage drivers rarely change frame pacing when they already work.")
        .why("Every change adds a new variable.").impact("Stability.")
        .steps(&["Update one only for a matching symptom (audio crackle, network drops) or a release note that names your problem; get it from the board or chip maker.",
            "Never use third-party driver updater programs.", "NVMe drives work well on Windows' built-in driver; no vendor driver is needed."]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Nv;
    use chrono::NaiveDate;

    fn t(y: i32, m: u32, d: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(10, 0, 0).unwrap()
    }
    fn event(provider: &str, id: u32, time: NaiveDateTime) -> Event {
        Event { provider: provider.into(), id, time, ..Default::default() }
    }
    fn gpu_error(time: NaiveDateTime) -> Event {
        event("nvlddmkm", 153, time)
    }

    fn pc(events: Vec<Event>) -> Inventory {
        Inventory {
            nv: Some(Nv { name: "NVIDIA GeForce RTX 5070 Ti".into(), driver: "900.10".into(), ..Default::default() }),
            driver_history: vec![(t(2025, 10, 1), "800.00".into()), (t(2025, 11, 1), "900.10".into())],
            now: t(2025, 12, 19),
            events: Some(Events { days: 120, failed: vec![], list: events }),
            ..Default::default()
        }
    }
    fn run(inv: &Inventory) -> Vec<Finding> {
        let mut out = Vec::new();
        rules(inv, &mut out);
        out
    }
    fn find<'a>(f: &'a [Finding], id: &str) -> &'a Finding {
        f.iter().find(|f| f.id == id).unwrap_or_else(|| panic!("no finding {id}"))
    }

    #[test]
    fn clean_log_is_good() {
        let f = run(&pc(vec![]));
        assert_eq!(find(&f, "crashes").severity, Good);
        assert_eq!(find(&f, "whea").severity, Good);
        assert_eq!(find(&f, "driver_history").severity, Good);
    }

    #[test]
    fn two_unclean_shutdowns_are_critical_and_sudden_ones_hint_at_power() {
        let f = run(&pc(vec![event(KP, 41, t(2025, 12, 1)), event(KP, 41, t(2025, 12, 5))]));
        assert_eq!(find(&f, "crashes").severity, Critical);
        assert_eq!(find(&f, "power_signs").severity, Warning);
        assert!(find(&f, "power_signs").what.contains("cannot be read from Windows"));
    }

    #[test]
    fn blue_screens_are_explained_not_blamed_on_the_psu() {
        let mut e = event(KP, 41, t(2025, 12, 1));
        e.bugcheck = Some(0x124);
        let f = run(&pc(vec![e]));
        assert!(find(&f, "crashes").what.contains("WHEA_UNCORRECTABLE_ERROR"));
        assert!(!f.iter().any(|f| f.id == "power_signs"));
    }

    #[test]
    fn power_button_shutdowns_are_not_power_loss() {
        let mut e = event(KP, 41, t(2025, 12, 1));
        e.button = true;
        assert!(!run(&pc(vec![e])).iter().any(|f| f.id == "power_signs"));
    }

    #[test]
    fn suggests_rollback_only_when_history_supports_it() {
        let worse = run(&pc((0..6).map(|_| gpu_error(t(2025, 12, 10))).collect()));
        assert_eq!(find(&worse, "driver_history").severity, Warning);
        assert!(find(&worse, "driver_history").title.starts_with("Driver 800.00"));
        let mut both: Vec<Event> = (0..6).map(|_| gpu_error(t(2025, 12, 10))).collect();
        both.extend((0..8).map(|_| gpu_error(t(2025, 10, 20))));
        assert_eq!(find(&run(&pc(both)), "driver_history").severity, Tip);
    }

    #[test]
    fn no_rollback_to_a_period_with_more_crashes() {
        let mut ev: Vec<Event> = (0..6).map(|_| gpu_error(t(2025, 12, 10))).collect();
        let mut crash = event(KP, 41, t(2025, 10, 6));
        crash.bugcheck = Some(80);
        ev.push(crash);
        assert_eq!(find(&run(&pc(ev)), "driver_history").severity, Tip);
    }

    #[test]
    fn never_pushes_the_newest_driver() {
        for f in run(&pc((0..6).map(|_| gpu_error(t(2025, 12, 10))).collect())).iter().filter(|f| f.category == "Drivers") {
            let text = f.steps.join(" ").to_lowercase();
            assert!(!text.contains("latest") && !text.contains("install the newest"), "{text}");
        }
    }

    #[test]
    fn freezes_raise_the_gen5_tip_to_a_warning() {
        let mut out = vec![Finding::new("pcie_gen5_known", Tip, "GPU", "RTX 50 series: freezes").what("Known.")];
        escalate_pcie(&Events { days: 120, failed: vec![], list: vec![gpu_error(t(2025, 12, 1))] }, &mut out);
        assert_eq!(out[0].severity, Warning);
        assert!(out[0].what.contains("1 GPU driver reset"));
        let mut quiet = vec![Finding::new("pcie_gen5_known", Tip, "GPU", "RTX 50 series: freezes")];
        escalate_pcie(&Events { days: 120, failed: vec![], list: vec![] }, &mut quiet);
        assert_eq!(quiet[0].severity, Tip);
    }

    #[test]
    fn unreadable_logs_produce_no_stability_claims() {
        let mut inv = pc(vec![]);
        inv.events = None;
        assert!(run(&inv).is_empty());
    }
}

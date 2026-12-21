//! The rules: turn the hardware inventory into findings. Ported from the Python analyzers (hardware, memory, specs).
//! Pure functions of the inventory, so they can be tested with made-up PCs.
use std::collections::BTreeSet;

use regex::Regex;

use crate::findings::{self, COMMUNITY, FAMILY, Finding, Severity::*};
use crate::kb;
use crate::scan::{Inventory, Module};

fn rx(p: &str) -> Regex {
    Regex::new(p).expect("valid built-in pattern")
}

struct CpuInfo {
    name: String,
    cores: u32,
    threads: u32,
    tjmax: u32,
    source: String,
    boost: Option<f64>,
    mobile: bool,
    hybrid: bool,
    dual_ccd_x3d: bool,
    am5: bool,
    power_note: Option<String>,
}

fn cpu_info(inv: &Inventory) -> Option<CpuInfo> {
    if inv.cpu_name.is_empty() {
        return None;
    }
    let spec = kb::cpu_spec(&inv.cpu_name, kb::is_laptop(inv));
    let (cores, threads, name) = (inv.cores, inv.threads, &inv.cpu_name);
    let ultra = name.contains("Ultra");
    let hybrid = rx(r"(1[2-4]\d{3}|Core\(TM\) Ultra|Core Ultra)").is_match(name) && cores > 0
        && ((ultra && threads > 0 && threads <= cores) || (threads > 0 && cores < threads && threads < 2 * cores));
    Some(CpuInfo {
        name: name.clone(), cores, threads, tjmax: spec.tjmax, source: spec.source, boost: spec.boost_ghz,
        mobile: spec.mobile, hybrid,
        dual_ccd_x3d: name.contains("X3D") && cores >= 12,
        am5: kb::platform(name, "", spec.mobile) == Some("am5"),
        power_note: spec.power_note,
    })
}

/// Best-effort XMP/EXPO speed (MT/s) decoded from common module part numbers.
pub fn rated_speed(part: &str) -> Option<u32> {
    let p = part.trim().to_uppercase();
    let patterns: [(&str, bool); 5] = [
        (r"^F[45]-(\d{4})", false), (r"^CM\w+?M\d[A-Z](\d{4})C", false), (r"^KF(\d)(\d{2})", true),
        (r"^AX[45]U(\d{4})", false), (r"(\d{4})C\d{2}", false),
    ];
    for (pattern, kingston) in patterns {
        if let Some(c) = rx(pattern).captures(&p) {
            let speed: u32 = if kingston {
                c[2].parse::<u32>().ok()? * 100
            } else {
                c[1].parse().ok()?
            };
            if (2133..=10000).contains(&speed) {
                return Some(speed);
            }
        }
    }
    None
}

struct MemInfo {
    total_gb: f64,
    sticks: usize,
    mode: &'static str,
    speed: Option<u32>,
    rated: Option<u32>,
    kind: &'static str,
}

fn channel_of(m: &Module) -> Option<String> {
    let label = format!("{} {}", m.bank, m.locator).to_uppercase();
    if let Some(c) = rx(r"CONTROLLER\s*(\d).*?CHANNEL\s*([A-H])").captures(&label) {
        return Some(format!("{}{}", &c[1], &c[2]));
    }
    rx(r"CHANNEL\s*([A-H])").captures(&label).or_else(|| rx(r"DIMM_?([AB])\d").captures(&label)).map(|c| c[1].to_string())
}

fn memory_info(inv: &Inventory) -> Option<MemInfo> {
    let mods = &inv.modules;
    let first = mods.first()?;
    let channels: BTreeSet<String> = mods.iter().filter_map(channel_of).collect();
    let mode = if mods.len() == 1 { "single" } else if channels.len() >= 2 { "dual" } else if channels.len() == 1 { "single" } else { "unknown" };
    Some(MemInfo {
        total_gb: mods.iter().map(|m| m.capacity).sum::<u64>() as f64 / 1073741824.0,
        sticks: mods.len(),
        mode,
        speed: mods.iter().filter_map(|m| m.speed).min(),
        rated: mods.iter().filter_map(|m| rated_speed(&m.part)).min(),
        kind: match first.mem_type { 26 => "DDR4", 34 => "DDR5", _ => "RAM" },
    })
}

const XMP_STEPS: [&str; 4] = [
    "Reboot and enter BIOS (Del or F2).",
    "Enable the memory profile: AMD boards 'EXPO' or 'XMP' (Gigabyte: Tweaker > Extreme Memory Profile; ASUS: AI Tweaker > Ai Overclock Tuner; MSI: OC > A-XMP/EXPO). Intel: 'XMP Profile 1'.",
    "Save and exit (F10). The first boot can take minutes on DDR5 while the memory trains.",
    "If it fails to boot, clear CMOS; the board returns to safe defaults.",
];

fn cpu_rules(inv: &Inventory, cpu: &CpuInfo, out: &mut Vec<Finding>) {
    let desktop_ryzen = rx(r"Ryzen [579] \d{4}(X|X3D|G)?\b").is_match(&cpu.name) && !rx(r"\b3500X?\b").is_match(&cpu.name);
    if desktop_ryzen && cpu.cores == cpu.threads && !cpu.mobile {
        let windows_cap = inv.boot_options.to_uppercase().contains("NUMPROC=");
        let gigabyte = inv.board_maker.to_lowercase().contains("gigabyte");
        if gigabyte && !windows_cap {
            let capable = if inv.capable_threads > cpu.threads { format!(" capable of {}", inv.capable_threads) } else { String::new() };
            out.push(Finding::new("smt_off", Warning, "CPU / BIOS",
                format!("SMT is off: Windows sees {} threads on a {}-core CPU{capable}", cpu.threads, cpu.cores))
                .what("No Windows boot option limits the processor count, so the firmware is doing it, even if the SMT item reads 'Auto'. The usual suspect on Gigabyte AM5 boards is 'X3D Turbo Mode', which turns SMT off independently of that item (not confirmed: it cannot be read from Windows).")
                .why("Without SMT, background tasks compete directly with game threads.")
                .impact("Varies by game; CPU-heavy games can lose 1% lows.")
                .steps(&["If BitLocker / device encryption is on, have the recovery key ready before changing BIOS settings.",
                    "BIOS: set 'X3D Turbo Mode' (Easy Mode screen or Tweaker tab) and any 'Gaming Mode' preset to Disabled.",
                    "Leave SMT Mode on Auto, save, shut down fully and boot.",
                    "Task Manager > Performance > CPU should show twice as many logical processors as cores.",
                    "If still off: check SMT under Settings > AMD CBS / AMD Overclocking, or load Optimized Defaults (this also resets the memory profile).",
                    "Also check that Gigabyte Control Center / AORUS AI SNATCH is not enabling Turbo Mode from Windows."])
                .undo("Re-enable X3D Turbo Mode in BIOS."));
        } else {
            out.push(Finding::new("smt_off", Warning, "CPU / BIOS",
                format!("SMT appears disabled ({} cores / {} threads)", cpu.cores, cpu.threads))
                .what(format!("{} supports 2 threads per core, but Windows only sees one. It was likely turned off in BIOS (or by a core-limit boot option).", cpu.name))
                .why("Modern games use many threads. Without SMT, background tasks compete directly with game threads, which hurts 1% lows.")
                .impact("Lower 1% lows in busy scenes, especially on 6-core CPUs.")
                .steps(&["Reboot into BIOS.",
                    "Gigabyte: Tweaker > Advanced CPU Settings > SMT Mode > Auto. ASUS/MSI: Advanced > AMD CBS or CPU Configuration > SMT Mode > Auto/Enabled.",
                    "Check msconfig > Boot > Advanced options: 'Number of processors' must be unchecked.",
                    "Save, boot, and confirm Task Manager shows twice as many logical processors as cores."])
                .undo("Set SMT Mode back to Disabled in BIOS."));
        }
    }
    if cpu.dual_ccd_x3d {
        out.push(Finding::new("x3d_ccd", Warning, "CPU / Scheduling", "Dual-CCD X3D: game must land on the V-Cache CCD")
            .what("Only one of the two CCDs has 3D V-Cache.")
            .why("A cache-sensitive game scheduled on the other CCD loses most of the X3D advantage.")
            .impact("Can cost 15-30% in cache-bound scenes.")
            .steps(&["Install the latest AMD chipset driver (includes the 3D V-Cache optimizer).",
                "Keep Xbox Game Bar installed and updated; press Win+G in-game and tick 'Remember this is a game'.",
                "BIOS: CPPC Dynamic Preferred Cores = Driver.", "Use the Balanced power plan on this CPU."]));
    }
    if cpu.hybrid {
        out.push(Finding::new("hybrid_cpu", Tip, "CPU / Scheduling", "Hybrid P-core/E-core CPU detected")
            .what("Intel Thread Director decides which cores run game threads.")
            .why("If the game's main thread lands on an E-core (old OS or background window), frametimes spike.")
            .impact("Usually fine on Windows 11; occasional hitches on Windows 10.")
            .steps(&["Prefer Windows 11.", "Keep the game window focused and Game Mode on.",
                "Update BIOS and Intel chipset driver. Test disabling E-cores only if traces show CPU stutter."]));
    }
}

fn memory_rules(inv: &Inventory, cpu: Option<&CpuInfo>, mem: &MemInfo, out: &mut Vec<Finding>) {
    let speed_text = mem.speed.map(|s| s.to_string()).unwrap_or_else(|| "?".into());
    let label = format!("{:.0} GB {}, {} stick(s), {} channel, {speed_text} MT/s", mem.total_gb, mem.kind, mem.sticks, mem.mode);
    if mem.mode == "single" {
        out.push(Finding::new("single_channel", Critical, "Memory", "RAM is running in single channel")
            .what(&label).why("Halves memory bandwidth, which many games are limited by.").impact("20-40% lower 1% lows.")
            .steps(&["Power off and unplug.", "Use two matched sticks in slots A2 and B2 (2nd and 4th from the CPU).",
                "Verify with this tool or Task Manager > Performance > Memory."]));
    }
    let mobile = cpu.is_some_and(|c| c.mobile);
    let plat = kb::platform(cpu.map(|c| c.name.as_str()).unwrap_or(""), mem.kind, mobile);
    let table = plat.map(|p| &kb::db()["memory"][p]).filter(|t| !t.is_null());
    let jedec: Vec<u64> = table.and_then(|t| t["jedec"].as_array()).map(|a| a.iter().filter_map(|v| v.as_u64()).collect()).unwrap_or_default();
    let sweet = table.and_then(|t| t["sweet"].as_str()).unwrap_or("");
    if let (Some(speed), rated) = (mem.speed, mem.rated) {
        if jedec.contains(&(speed as u64)) && rated.is_none_or(|r| r > speed) {
            let extra = rated.map(|r| format!("; the modules are rated for {r} MT/s.")).unwrap_or_else(|| "; XMP/EXPO is probably disabled.".into());
            out.push(Finding::new("ram_jedec", Critical, "Memory", format!("RAM is at default JEDEC speed ({speed} MT/s)"))
                .what(format!("{label}{extra}"))
                .why(format!("Many games are sensitive to memory speed and latency. Sweet spot: {sweet}."))
                .impact("10-25% lower framerate in CPU-limited games (estimate).").steps(&XMP_STEPS).source(FAMILY)
                .undo("Disable the profile in BIOS."));
        } else if rated.is_some_and(|r| speed + 100 < r) && !mobile {
            let r = rated.unwrap();
            let sweet_spot = mem.kind == "DDR5" && cpu.is_some_and(|c| c.am5) && speed >= 6000;
            let f = Finding::new("ram_below_rated", if sweet_spot { Tip } else { Warning }, "Memory",
                format!("RAM at {speed} MT/s, modules look rated for {r} MT/s"))
                .what(format!("{label} (rating decoded from the part number)."));
            out.push(if sweet_spot {
                f.why("On AM5, 6000-6400 MT/s with the memory controller 1:1 is the sweet spot, so this is normally intentional.")
                    .impact("Negligible.").steps(&["No action needed; do not chase the rated number if UCLK drops to half."])
            } else {
                f.why("Unused memory speed is lost performance.").impact("Typically 3-10% on 1% lows.").steps(&XMP_STEPS)
            });
        } else {
            out.push(Finding::good("ram_speed", "Memory",
                format!("RAM speed {speed} MT/s{}", if rated.is_some() { " (matches rating)" } else { "" }), &label));
        }
    }
    if mem.mode == "dual" {
        out.push(Finding::good("dual_channel", "Memory", "Dual-channel memory", &label));
    }
    if mem.kind == "DDR5" && mem.sticks >= 4 {
        out.push(Finding::new("four_dimms", Tip, "Memory", "Four DDR5 modules installed")
            .what("Four DIMMs often force lower stable speeds.").why("Lower bandwidth.").impact("A few percent.")
            .steps(&["A 2x24 GB or 2x32 GB kit usually runs faster."]));
    }
    // DDR5 on AM5: a kit rated above 6400 and run at 6000 on purpose must stay quiet.
    if mem.kind == "DDR5" && cpu.is_some_and(|c| c.am5) {
        let (speed, rated) = (mem.speed.unwrap_or(0), mem.rated.unwrap_or(0));
        if rated > 6400 && speed > 6400 {
            out.push(Finding::new("ram_over_am5", Warning, "Memory", format!("DDR5-{rated} kit on AM5: about 6000 is usually the better setting"))
                .what(format!("Running at {speed} MT/s. Above roughly 6000-6400 the board usually drops the memory controller to half speed (UCLK 1:2), and memory training can fail."))
                .why("6000 with UCLK=MEMCLK generally matches or beats faster kits at 1:2, so little or nothing is lost.")
                .impact("Fewer crashes and boot failures.")
                .steps(&["Set 6000 MT/s in BIOS, with UCLK DIV1 mode = UCLK=MEMCLK and FCLK = 2000.",
                    "Keep SoC voltage (VSOC) at or below 1.30 V.", "Check for a newer BIOS: AGESA updates often improve memory training."])
                .undo("Load the previous BIOS profile, or clear CMOS.").source(FAMILY));
        }
        if speed >= 5600 {
            out.push(Finding::new("ram_test_plan", Tip, "Memory", "Verify the current RAM settings are stable")
                .what("Any profile above the CPU's official rating is an overclock.")
                .why("Marginal memory causes random stutter, crashes and corruption, usually with nothing in the event log.")
                .impact("Rules RAM in or out as the cause.")
                .steps(&["1) TestMem5 with the anta777 Extreme profile, about 2 hours, zero errors.",
                    "2) Then y-cruncher (VT3) or Karhu for several hours; OCCT with the GPU loaded too, to add heat.",
                    "3) Test cold boots on a few different days. Passing once does not prove stability."]).source(FAMILY));
        }
    }
    let _ = inv;
}

fn gpu_rules(inv: &Inventory, out: &mut Vec<Finding>) {
    let Some(nv) = &inv.nv else {
        if !inv.gpus.is_empty() {
            out.push(Finding::new("no_nvsmi", Tip, "GPU", "PCIe link, ReBAR and live GPU sensors not available")
                .what("These need an NVIDIA driver (NVML) or LibreHardwareMonitor.")
                .steps(&["AMD: check Adrenalin > Performance > Tuning for Smart Access Memory.", "Use GPU-Z to check the PCIe bus interface."]));
        }
        return;
    };
    let link_steps = ["Seat the GPU in the top (CPU-connected) x16 slot and reseat it.",
        "Check the motherboard manual: some M.2 slots steal lanes from the GPU slot.",
        "BIOS: PCIe slot speed = Auto or the highest generation; remove/upgrade riser cables.",
        "Re-check under load (GPU-Z 'Bus Interface' render test)."];
    // A known issue for this exact hardware may explain (and recommend) a lower link generation.
    let workaround = kb::matching_issues(inv, &nv.name).into_iter().find(|i| i["explains"].as_str() == Some("pcie_gen"));
    let known = |i: &serde_json::Value| i["text"].as_str().unwrap_or("").to_string();
    match (nv.width, nv.width_max, nv.gen_max, nv.gen_gpumax) {
        (Some(w), Some(wm), _, _) if w < wm => out.push(Finding::new("pcie_width", Critical, "GPU", format!("GPU link is x{w}, supports x{wm}"))
            .what("The GPU is not using all its PCIe lanes.").why("Slower asset uploads while streaming.")
            .impact("5-15%, worse when VRAM is full.").steps(&link_steps)),
        (_, _, Some(g), Some(gg)) if g < gg => match &workaround {
            // Running below the card's maximum on purpose: this is the recommended setting here, not a defect.
            Some(issue) => out.push(Finding::good("pcie_gen", "GPU", format!("PCIe at Gen {g}: the recommended setting for this GPU"),
                format!("{} Your PC already uses the workaround.", known(issue))).source(COMMUNITY)),
            None => out.push(Finding::new("pcie_gen", Warning, "GPU", format!("PCIe limited to Gen {g} (GPU supports Gen {gg})"))
                .what("The slot/board/CPU or BIOS setting caps the link generation.").why("Halved bandwidth per generation step.")
                .impact("0-8%.").steps(&link_steps)),
        },
        (Some(w), _, Some(g), _) => {
            out.push(Finding::good("pcie", "GPU", format!("PCIe link x{w}, Gen {g} capable"),
                "Current generation drops at idle for power saving; that is normal."));
            if let Some(issue) = &workaround {
                // Running at the top generation while a known freeze issue exists. A tip until real evidence (hangs, driver
                // resets in the event log) shows up; those will raise it to a warning.
                let steps: Vec<&str> = issue["steps"].as_array().map(|a| a.iter().filter_map(|s| s.as_str()).collect()).unwrap_or_default();
                out.push(Finding::new("pcie_gen5_known", Tip, "GPU", issue["title"].as_str().unwrap_or("Known PCIe issue"))
                    .what(format!("{} This PC currently runs Gen {g}.", known(issue)))
                    .why("If apps freeze or the screen goes black, the link generation is a cheap first thing to test.")
                    .impact("Only matters if you see those symptoms.").steps(&steps).source(COMMUNITY));
            }
        }
        _ => {}
    }
    if let Some(bar) = nv.bar1_mib {
        if bar > 256 {
            out.push(Finding::good("rebar", "GPU", "Resizable BAR enabled", format!("BAR1 aperture {bar} MiB.")));
        } else {
            out.push(Finding::new("rebar", Warning, "GPU", "Resizable BAR is disabled")
                .what(format!("BAR1 aperture is only {bar} MiB.")).why("The CPU uploads to VRAM through a small window.").impact("0-10%.")
                .steps(&["BIOS: enable 'Above 4G Decoding' and 'Re-Size BAR Support'; CSM must be disabled.",
                    "Confirm the Windows disk is GPT before disabling CSM (msinfo32 > BIOS Mode: UEFI).",
                    "Update the GPU vBIOS/driver if the option has no effect."])
                .undo("Disable Re-Size BAR in BIOS."));
        }
    }
}

fn storage_rules(inv: &Inventory, out: &mut Vec<Finding>) {
    for v in &inv.volumes {
        if v.total < 8_000_000_000 {
            continue;
        }
        let used = 100.0 * (1.0 - v.free as f64 / v.total as f64);
        if used > 85.0 {
            out.push(Finding::new(&format!("drive_full_{}", v.mount), if used > 95.0 { Critical } else { Warning }, "Storage",
                format!("Drive {} is {used:.0}% full", v.mount))
                .what(format!("{:.0} GB free of {:.0} GB.", v.free as f64 / 1e9, v.total as f64 / 1e9))
                .why("SSDs slow down and the pagefile/shader cache cannot grow when nearly full.")
                .impact("Longer loads and streaming hitches.")
                .steps(&["Settings > System > Storage > Cleanup recommendations.", "Uninstall or move unused games."]));
        }
    }
}

fn spec_rules(inv: &Inventory, cpu: Option<&CpuInfo>, out: &mut Vec<Finding>) {
    let laptop = kb::is_laptop(inv);
    if let Some(c) = cpu {
        let boost = c.boost.map(|b| format!(", advertised boost {b} GHz")).unwrap_or_default();
        out.push(Finding::new("cpu_limits", Tip, "Specs", format!("CPU thermal limit about {} C{boost}", c.tjmax))
            .what(&c.name).why(c.power_note.clone().unwrap_or_default()).source(&c.source));
    }
    let gpu_name = inv.nv.as_ref().map(|n| n.name.clone()).or_else(|| inv.gpus.first().cloned()).unwrap_or_default();
    if !gpu_name.is_empty() {
        let spec = kb::gpu_spec(&gpu_name, laptop);
        let mut parts = vec![gpu_name.clone()];
        parts.extend(spec.vram_gb.map(|v| format!("{v} GB VRAM")));
        parts.extend(spec.pcie.map(|p| format!("PCIe {p}")));
        parts.extend(spec.psu_w.map(|w| format!("power supply of at least {w} W suggested (cannot be read from Windows)")));
        out.push(Finding::new("gpu_limits", Tip, "Specs", format!("GPU temperature limit about {} C", spec.temp_limit))
            .what(format!("{}.", parts.join(". "))).source(spec.source));
    }
    for issue in kb::matching_issues(inv, &gpu_name) {
        if issue["explains"].is_string() {
            continue; // shown next to the setting it explains (see gpu_rules)
        }
        let sev = match issue["severity"].as_str() { Some("critical") => Critical, Some("warning") => Warning, Some("optimal") => Good, _ => Tip };
        let steps: Vec<&str> = issue["steps"].as_array().map(|a| a.iter().filter_map(|s| s.as_str()).collect()).unwrap_or_default();
        out.push(Finding::new(&format!("known_{}", issue["id"].as_str().unwrap_or("issue")), sev,
            issue["category"].as_str().unwrap_or("Known issue"), issue["title"].as_str().unwrap_or(""))
            .what(issue["text"].as_str().unwrap_or("")).steps(&steps)
            .source(issue["source"].as_str().unwrap_or(COMMUNITY)));
    }
}

pub fn run(inv: &Inventory) -> Vec<Finding> {
    let mut out = Vec::new();
    let cpu = cpu_info(inv);
    if let Some(c) = &cpu {
        cpu_rules(inv, c, &mut out);
    }
    if let Some(mem) = memory_info(inv) {
        memory_rules(inv, cpu.as_ref(), &mem, &mut out);
    }
    gpu_rules(inv, &mut out);
    storage_rules(inv, &mut out);
    spec_rules(inv, cpu.as_ref(), &mut out);
    crate::analyze_win::rules(inv, &mut out);
    crate::analyze_stab::rules(inv, &mut out);
    findings::sort(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{Nv, Volume};

    fn module(bank: &str, speed: u32, part: &str) -> Module {
        Module { bank: bank.into(), locator: "DIMM 1".into(), capacity: 16 << 30, speed: Some(speed), mem_type: 34, part: part.into() }
    }

    /// A PC shaped like a typical AM5 gaming build, healthy.
    fn healthy() -> Inventory {
        Inventory {
            cpu_name: "AMD Ryzen 5 9600X 6-Core Processor".into(), cores: 6, threads: 12, capable_threads: 12,
            modules: vec![module("P0 CHANNEL A", 6000, "AX5U6600C3216G-SAMPLE"), module("P0 CHANNEL B", 6000, "AX5U6600C3216G-SAMPLE")],
            gpus: vec!["NVIDIA GeForce RTX 5070 Ti".into()],
            nv: Some(Nv { name: "NVIDIA GeForce RTX 5070 Ti".into(), driver: String::new(), width: Some(16), width_max: Some(16), gen_max: Some(5), gen_gpumax: Some(5), bar1_mib: Some(16384) }),
            volumes: vec![Volume { mount: "C:".into(), total: 2_000_000_000_000, free: 800_000_000_000 }],
            board_maker: "Gigabyte Technology Co., Ltd.".into(), board_product: "B650 AORUS ELITE AX V2".into(),
            os_build: Some(26200), ..Default::default()
        }
    }

    fn ids(f: &[Finding]) -> Vec<&str> {
        f.iter().map(|f| f.id.as_str()).collect()
    }

    #[test]
    fn healthy_pc_has_nothing_critical_or_warning() {
        let f = run(&healthy());
        let bad: Vec<_> = f.iter().filter(|f| matches!(f.severity, Critical | Warning)).map(|f| &f.id).collect();
        assert!(bad.is_empty(), "unexpected: {bad:?}");
        assert!(ids(&f).contains(&"dual_channel"));
    }

    #[test]
    fn ram_run_below_rating_on_purpose_is_only_a_tip() {
        let f = run(&healthy());
        let below = f.iter().find(|f| f.id == "ram_below_rated").expect("below-rated note");
        assert_eq!(below.severity, Tip);
        assert!(!ids(&f).contains(&"ram_over_am5"), "must not tell a 6000 user to change speed");
    }

    #[test]
    fn single_stick_is_critical() {
        let mut inv = healthy();
        inv.modules.truncate(1);
        assert!(run(&inv).iter().any(|f| f.id == "single_channel" && f.severity == Critical));
    }

    #[test]
    fn default_jedec_speed_is_critical() {
        let mut inv = healthy();
        for m in &mut inv.modules {
            m.speed = Some(4800);
        }
        assert!(run(&inv).iter().any(|f| f.id == "ram_jedec" && f.severity == Critical));
    }

    #[test]
    fn smt_off_is_found_with_gigabyte_advice() {
        let mut inv = healthy();
        inv.threads = 6;
        let f = run(&inv);
        let smt = f.iter().find(|f| f.id == "smt_off").expect("smt finding");
        assert!(smt.what.contains("X3D Turbo Mode"));
        inv.board_maker = "ASUSTeK".into();
        assert!(!run(&inv).iter().find(|f| f.id == "smt_off").unwrap().what.contains("X3D Turbo Mode"));
    }

    #[test]
    fn pcie_and_rebar_problems() {
        let mut inv = healthy();
        let nv = inv.nv.as_mut().unwrap();
        nv.width = Some(8);
        nv.bar1_mib = Some(256);
        let f = run(&inv);
        assert!(f.iter().any(|f| f.id == "pcie_width" && f.severity == Critical));
        assert!(f.iter().any(|f| f.id == "rebar" && f.severity == Warning));
    }

    #[test]
    fn gen4_on_purpose_for_a_known_issue_is_good() {
        let mut inv = healthy();
        inv.nv.as_mut().unwrap().gen_max = Some(4); // slot runs Gen 4 while the RTX 50 card supports Gen 5
        let f = run(&inv);
        let pcie = f.iter().find(|f| f.id == "pcie_gen").expect("pcie finding");
        assert_eq!(pcie.severity, Good, "{pcie:?}");
        assert!(pcie.what.contains("already uses the workaround"));
        assert!(!ids(&f).contains(&"pcie_gen5_known"));
        assert!(!f.iter().any(|f| matches!(f.severity, Critical | Warning)));
    }

    #[test]
    fn gen5_with_a_known_issue_is_only_a_tip() {
        let f = run(&healthy());
        let known = f.iter().find(|f| f.id == "pcie_gen5_known").expect("known-issue tip");
        assert_eq!(known.severity, Tip);
        assert!(known.what.contains("currently runs Gen 5"));
        assert_eq!(ids(&f).iter().filter(|i| i.starts_with("known_")).count(), 0, "must not be listed twice");
    }

    #[test]
    fn gen4_on_a_card_without_a_known_issue_is_still_a_warning() {
        let mut inv = healthy();
        inv.gpus = vec!["NVIDIA GeForce RTX 4070".into()];
        let nv = inv.nv.as_mut().unwrap();
        nv.name = "NVIDIA GeForce RTX 4070".into();
        nv.gen_max = Some(3);
        nv.gen_gpumax = Some(4);
        assert!(run(&inv).iter().any(|f| f.id == "pcie_gen" && f.severity == Warning));
    }

    #[test]
    fn nearly_full_drive() {
        let mut inv = healthy();
        inv.volumes[0].free = 50_000_000_000;
        assert!(run(&inv).iter().any(|f| f.id == "drive_full_C:" && f.severity == Critical));
    }

    #[test]
    fn rated_speed_from_part_numbers() {
        assert_eq!(rated_speed("AX5U6600C3216G-SAMPLE"), Some(6600));
        assert_eq!(rated_speed("F5-6000J3038F16GX2-FX5"), Some(6000));
        assert_eq!(rated_speed("CMK32GX5M2B6000C36"), Some(6000));
        assert_eq!(rated_speed("KF560C36BBEAK2-32"), Some(6000));
        assert_eq!(rated_speed("unknown"), None);
    }
}

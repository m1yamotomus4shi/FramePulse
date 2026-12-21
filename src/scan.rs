//! Hardware inventory, read once when the app opens. Read-only Windows queries (no admin needed).
//! Results live in memory only and nothing is written to disk. No serial numbers are requested.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;

use nvml_wrapper::Nvml;
use sysinfo::Disks;
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;
use wmi::{Variant, WMIConnection};

use crate::analyze;
use crate::bios;
use crate::collect;
use crate::drivers;
use crate::events::{self, Events};
use crate::findings::Finding;

type Row = HashMap<String, Variant>;

#[derive(Clone, Default)]
pub struct Section {
    pub title: String,
    pub tag: String,
    pub rows: Vec<(String, String)>,
}

#[derive(Clone, Default, Debug)]
pub struct Module {
    pub bank: String,
    pub locator: String,
    pub capacity: u64,
    pub speed: Option<u32>, // configured speed, MT/s
    pub mem_type: u32,      // SMBIOS code: 34 = DDR5, 26 = DDR4
    pub part: String,
}

/// What NVIDIA's driver reports about the card's PCIe link and BAR window.
#[derive(Clone, Default, Debug)]
pub struct Nv {
    pub name: String,
    pub driver: String,
    pub width: Option<u32>,
    pub width_max: Option<u32>,
    pub gen_max: Option<u32>,    // best the whole system allows
    pub gen_gpumax: Option<u32>, // best the card itself supports
    pub bar1_mib: Option<u64>,
}

#[derive(Clone, Default, Debug)]
pub struct Volume {
    pub mount: String,
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Default, Debug)]
pub struct Display {
    pub name: String,
    pub adapter: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub max_hz: u32,
}

#[derive(Clone, Default, Debug)]
pub struct PageFile {
    pub name: String,
    pub allocated_mb: u64,
    pub peak_mb: u64,
}

#[derive(Clone, Default, Debug)]
pub struct Service {
    pub name: String,
    pub running: bool,
    pub start: String,
}

#[derive(Clone, Default, Debug)]
pub struct Startup {
    pub name: String,
    pub enabled: bool,
}

/// Running programs grouped by name.
#[derive(Clone, Default, Debug)]
pub struct ProcGroup {
    pub name: String,
    pub count: u32,
    pub cpu_pct: f64,
    pub ram_mb: f64,
}

/// Windows settings that matter for games. `None` means "could not be read", never "off".
#[derive(Clone, Default, Debug)]
pub struct Win {
    pub plan_guid: Option<String>,
    pub plan_name: Option<String>,
    pub min_cores_ac: Option<u32>,
    pub usb_suspend_ac: Option<u32>,
    pub aspm_ac: Option<u32>,
    pub max_state_ac: Option<u32>,
    pub boost_mode_ac: Option<u32>,
    pub hags: Option<u32>,
    pub game_mode: Option<u32>,
    pub dvr_history: Option<u32>,
    pub mpo_test_mode: Option<u32>,
    pub directx: String,
    pub pagefile_known: bool,
    pub pagefile_auto: bool,
    pub pagefiles: Vec<PageFile>,
    pub vbs_status: Option<u32>,
    pub vbs_services: Vec<u32>,
}

/// Everything the rules look at. Plain data, so the rules can be tested with made-up PCs.
#[derive(Clone, Default, Debug)]
pub struct Inventory {
    pub cpu_name: String,
    pub cores: u32,
    pub threads: u32,
    pub capable_threads: u32,
    pub modules: Vec<Module>,
    pub gpus: Vec<String>, // real adapters only
    pub virtual_adapters: Vec<String>, // remote-play / virtual display drivers
    pub nv: Option<Nv>,
    pub volumes: Vec<Volume>,
    pub board_maker: String,
    pub board_product: String,
    pub os_build: Option<u32>,
    pub chassis: Vec<u32>,
    pub has_battery: bool,
    pub boot_options: String,
    pub win: Win,
    pub displays: Vec<Display>,
    pub services: Vec<Service>,
    pub startup: Vec<Startup>,
    pub procs: Vec<ProcGroup>,
    pub events: Option<Events>, // None: the event logs could not be read
    pub driver_history: Vec<(chrono::NaiveDateTime, String)>,
    pub now: chrono::NaiveDateTime,
}

#[derive(Default)]
pub struct ScanState {
    pub sections: Vec<Section>,
    pub inventory: Inventory,
    pub findings: Vec<Finding>,
    pub bios: Vec<Finding>, // the BIOS UPDATE tab
    pub stage: String,
    pub steps_done: usize,
    pub steps_total: usize,
    pub done: bool,
}

pub type Handle = Arc<Mutex<ScanState>>;

fn text(r: &Row, key: &str) -> Option<String> {
    match r.get(key)? {
        Variant::String(s) => Some(s.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// WMI hands 64-bit numbers over as text, so accept both.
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

fn gb(bytes: u64) -> String {
    let g = bytes as f64 / 1073741824.0;
    if g >= 1000.0 { format!("{:.1} TB", g / 1024.0) } else { format!("{g:.0} GB") }
}

fn push(rows: &mut Vec<(String, String)>, label: &str, value: Option<String>) {
    if let Some(v) = value {
        rows.push((label.to_string(), v));
    }
}

fn query(wmi: &WMIConnection, q: &str) -> Vec<Row> {
    wmi.raw_query::<Row>(q).unwrap_or_default()
}

fn processor(wmi: &WMIConnection, inv: &mut Inventory) -> Section {
    let mut rows = Vec::new();
    if let Some(r) = query(wmi, "SELECT Name, NumberOfCores, NumberOfLogicalProcessors, ThreadCount, MaxClockSpeed, L2CacheSize, L3CacheSize FROM Win32_Processor").first() {
        inv.cpu_name = text(r, "Name").unwrap_or_default();
        inv.cores = num(r, "NumberOfCores").unwrap_or(0) as u32;
        inv.threads = num(r, "NumberOfLogicalProcessors").unwrap_or(0) as u32;
        inv.capable_threads = num(r, "ThreadCount").unwrap_or(0) as u32;
        push(&mut rows, "MODEL", text(r, "Name"));
        if inv.cores > 0 {
            rows.push(("CORES / THREADS".into(), format!("{} / {}", inv.cores, inv.threads)));
        }
        push(&mut rows, "BASE CLOCK", num(r, "MaxClockSpeed").map(|m| format!("{:.2} GHz", m as f64 / 1000.0)));
        push(&mut rows, "L2 CACHE", num(r, "L2CacheSize").filter(|v| *v > 0).map(|k| format!("{:.0} MB", k as f64 / 1024.0)));
        push(&mut rows, "L3 CACHE", num(r, "L3CacheSize").filter(|v| *v > 0).map(|k| format!("{:.0} MB", k as f64 / 1024.0)));
    }
    Section { title: "PROCESSOR".into(), tag: "CPU".into(), rows }
}

fn nvidia() -> Option<Nv> {
    let nvml = Nvml::init().ok()?;
    let dev = nvml.device_by_index(0).ok()?;
    Some(Nv {
        name: dev.name().ok()?,
        driver: nvml.sys_driver_version().unwrap_or_default(),
        width: dev.current_pcie_link_width().ok(),
        width_max: dev.max_pcie_link_width().ok(),
        gen_max: dev.max_pcie_link_gen().ok(),
        gen_gpumax: dev.max_pcie_link_speed().ok().and_then(|s| s.as_integer()).map(|mt| match mt {
            ..=2500 => 1, ..=5000 => 2, ..=8000 => 3, ..=16000 => 4, _ => 5 }),
        bar1_mib: dev.bar1_memory_info().ok().map(|b| b.total / 1048576),
    })
}

fn graphics(wmi: &WMIConnection, inv: &mut Inventory) -> Section {
    let mut rows = Vec::new();
    // Remote-desktop and virtual display drivers are not hardware, so they are left out.
    let virtual_names = ["virtual", "parsec", "remote", "basic render", "basic display", "indirect", "meta "];
    let (virtuals, adapters): (Vec<Row>, Vec<Row>) = query(wmi, "SELECT Name, DriverVersion FROM Win32_VideoController").into_iter()
        .partition(|r| text(r, "Name").map(|n| n.to_lowercase()).is_some_and(|n| virtual_names.iter().any(|v| n.contains(v))));
    inv.virtual_adapters = virtuals.iter().filter_map(|r| text(r, "Name")).collect();
    for (i, r) in adapters.iter().enumerate() {
        let label = if i == 0 { "ADAPTER".to_string() } else { format!("ADAPTER {}", i + 1) };
        push(&mut rows, &label, text(r, "Name"));
        push(&mut rows, "  DRIVER", text(r, "DriverVersion"));
        inv.gpus.extend(text(r, "Name"));
    }
    inv.nv = nvidia();
    Section { title: "GRAPHICS".into(), tag: "GPU".into(), rows }
}

fn memory(wmi: &WMIConnection, inv: &mut Inventory) -> Section {
    let mut rows = Vec::new();
    let modules = query(wmi, "SELECT Capacity, ConfiguredClockSpeed, Speed, SMBIOSMemoryType, DeviceLocator, BankLabel, PartNumber FROM Win32_PhysicalMemory");
    for m in &modules {
        inv.modules.push(Module {
            bank: text(m, "BankLabel").unwrap_or_default(),
            locator: text(m, "DeviceLocator").unwrap_or_default(),
            capacity: num(m, "Capacity").unwrap_or(0),
            speed: num(m, "ConfiguredClockSpeed").or(num(m, "Speed")).map(|s| s as u32),
            mem_type: num(m, "SMBIOSMemoryType").unwrap_or(0) as u32,
            part: text(m, "PartNumber").unwrap_or_default(),
        });
    }
    let total: u64 = inv.modules.iter().map(|m| m.capacity).sum();
    let kind = |t: u32| match t { 34 => "DDR5", 26 => "DDR4", 24 => "DDR3", _ => "RAM" };
    if let Some(first) = inv.modules.first() {
        rows.push(("TOTAL".into(), format!("{} {}  ({} modules)", gb(total), kind(first.mem_type), inv.modules.len())));
    }
    for m in &inv.modules {
        let slot = [m.bank.as_str(), m.locator.as_str()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" ");
        let speed = m.speed.map(|s| format!("{s} MT/s")).unwrap_or_default();
        rows.push((if slot.is_empty() { "SLOT".into() } else { slot.to_uppercase() },
                   format!("{}  {}  {}", gb(m.capacity), speed, m.part).trim().to_string()));
    }
    Section { title: "MEMORY".into(), tag: "INSTALLED RAM".into(), rows }
}

fn storage(_wmi: &WMIConnection, inv: &mut Inventory) -> Section {
    let mut rows = Vec::new();
    if let Ok(storage) = WMIConnection::with_namespace_path("ROOT\\Microsoft\\Windows\\Storage") {
        for d in query(&storage, "SELECT FriendlyName, MediaType, BusType, Size FROM MSFT_PhysicalDisk") {
            let bus = match num(&d, "BusType") { Some(17) => "NVMe", Some(11) => "SATA", Some(7) => "USB", _ => "" };
            let media = match num(&d, "MediaType") { Some(3) => "HDD", Some(4) => "SSD", _ => "" };
            let kind = format!("{bus} {media}").trim().to_string();
            rows.push((kind.to_uppercase(), format!("{}  {}", text(&d, "FriendlyName").unwrap_or_default(), num(&d, "Size").map(gb).unwrap_or_default())));
        }
    }
    if let Ok(disks) = Disks::new_with_refreshed_list() {
        for disk in disks.iter() {
            let mount = disk.mount_point().to_string_lossy().trim_end_matches('\\').to_string();
            rows.push((mount.clone(), format!("{} free of {}", gb(disk.available_space()), gb(disk.total_space()))));
            inv.volumes.push(Volume { mount, total: disk.total_space(), free: disk.available_space() });
        }
    }
    Section { title: "STORAGE".into(), tag: "DRIVES".into(), rows }
}

fn board(wmi: &WMIConnection, inv: &mut Inventory) -> Section {
    let mut rows = Vec::new();
    if let Some(b) = query(wmi, "SELECT Manufacturer, Product FROM Win32_BaseBoard").first() {
        inv.board_maker = text(b, "Manufacturer").unwrap_or_default();
        inv.board_product = text(b, "Product").unwrap_or_default();
        push(&mut rows, "BOARD", Some(format!("{} {}", inv.board_maker, inv.board_product).trim().to_string()));
    }
    if let Some(b) = query(wmi, "SELECT SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS").first() {
        push(&mut rows, "BIOS VERSION", text(b, "SMBIOSBIOSVersion"));
        push(&mut rows, "BIOS DATE", text(b, "ReleaseDate").filter(|d| d.len() >= 8)
            .map(|d| format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..8])));
    }
    if let Some(e) = query(wmi, "SELECT ChassisTypes FROM Win32_SystemEnclosure").first() {
        if let Some(Variant::Array(types)) = e.get("ChassisTypes") {
            inv.chassis = types.iter().filter_map(|v| match v { Variant::UI2(n) => Some(*n as u32), Variant::UI4(n) => Some(*n), _ => None }).collect();
        }
    }
    inv.has_battery = !query(wmi, "SELECT Name FROM Win32_Battery").is_empty();
    Section { title: "MOTHERBOARD & BIOS".into(), tag: "FIRMWARE".into(), rows }
}

fn system(wmi: &WMIConnection, inv: &mut Inventory) -> Section {
    let mut rows = Vec::new();
    if let Some(o) = query(wmi, "SELECT Caption, BuildNumber, OSArchitecture FROM Win32_OperatingSystem").first() {
        inv.os_build = text(o, "BuildNumber").and_then(|b| b.parse().ok());
        push(&mut rows, "WINDOWS", text(o, "Caption"));
        push(&mut rows, "BUILD", text(o, "BuildNumber"));
        push(&mut rows, "ARCHITECTURE", text(o, "OSArchitecture"));
    }
    // Boot options can cap the processor count (a common hidden cause of "SMT off")
    inv.boot_options = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey("SYSTEM\\CurrentControlSet\\Control").ok()
        .and_then(|k| k.get_value::<String, _>("SystemStartOptions").ok()).unwrap_or_default();
    Section { title: "OPERATING SYSTEM".into(), tag: "WINDOWS".into(), rows }
}

fn plan_label(w: &Win) -> String {
    match w.plan_guid.as_deref() {
        Some(g) if g.starts_with("381b4222") => "Balanced".into(),
        Some(g) if g.starts_with("a1841308") => "Power saver".into(),
        Some(g) if g.starts_with("8c5e7fda") => "High performance".into(),
        Some(g) if g.starts_with("e9a42b02") => "Ultimate Performance".into(),
        _ => w.plan_name.clone().unwrap_or_else(|| "Custom".into()),
    }
}

fn settings(wmi: &WMIConnection, inv: &mut Inventory) -> Section {
    inv.win = collect::windows_settings(wmi);
    inv.services = collect::services(wmi);
    inv.startup = collect::startup(wmi);
    let w = &inv.win;
    let mut rows = Vec::new();
    push(&mut rows, "POWER PLAN", w.plan_guid.as_ref().map(|_| plan_label(w)));
    push(&mut rows, "GAME MODE", Some(if w.game_mode == Some(0) { "Off" } else { "On" }.to_string()));
    push(&mut rows, "GPU SCHEDULING", w.hags.map(|h| if h == 2 { "On" } else { "Off" }.to_string()));
    if !w.pagefiles.is_empty() {
        let total: u64 = w.pagefiles.iter().map(|f| f.allocated_mb).sum();
        rows.push(("PAGEFILE".into(), format!("{} ({:.0} GB)", if w.pagefile_auto { "System managed" } else { "Fixed size" }, total as f64 / 1024.0)));
    }
    rows.push(("STARTUP APPS".into(), format!("{} enabled", inv.startup.iter().filter(|s| s.enabled).count())));
    Section { title: "WINDOWS SETTINGS".into(), tag: "GAMING".into(), rows }
}

fn displays(_wmi: &WMIConnection, inv: &mut Inventory) -> Section {
    inv.displays = collect::displays();
    let rows = inv.displays.iter().map(|d| (d.name.to_uppercase(),
        format!("{}x{} @ {} Hz  (supports {} Hz)", d.width, d.height, d.hz, d.max_hz))).collect();
    Section { title: "DISPLAYS".into(), tag: "MONITORS".into(), rows }
}

fn background(_wmi: &WMIConnection, inv: &mut Inventory) -> Section {
    inv.procs = collect::processes(inv.threads);
    Section { title: "BACKGROUND APPS".into(), tag: "SAMPLE".into(), rows: Vec::new() } // used by the rules only
}

fn stability(_wmi: &WMIConnection, inv: &mut Inventory) -> Section {
    let ev = events::read(120);
    let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    inv.driver_history = drivers::history(&std::path::Path::new(&sysroot).join("INF"));
    inv.now = chrono::Local::now().naive_local();
    let count = |provider: &str, ids: &[u32]| ev.list.iter().filter(|e| e.provider.ends_with(provider) && ids.contains(&e.id)).count();
    let mut rows = Vec::new();
    let unreadable = ev.failed.len() >= 14;
    if !unreadable {
        let crashes = count("Kernel-Power", &[41]);
        let blue = ev.list.iter().filter(|e| e.id == 41 && e.provider.ends_with("Kernel-Power") && e.bugcheck.is_some_and(|b| b != 0)).count();
        rows.push(("UNCLEAN SHUTDOWNS".into(), format!("{crashes}  ({blue} blue screens)")));
        rows.push(("HARDWARE ERRORS (WHEA)".into(), count("WHEA-Logger", &[1, 17, 18, 19, 20, 46, 47]).to_string()));
        rows.push(("GPU DRIVER RESETS".into(), (count("nvlddmkm", &[13, 14, 153]) + count("Display", &[4101])).to_string()));
        let storage = ev.list.iter().filter(|e| ["disk", "stornvme", "storahci", "Ntfs", "Microsoft-Windows-Ntfs"].contains(&e.provider.as_str())).count();
        rows.push(("STORAGE ERRORS".into(), storage.to_string()));
        rows.push(("APP CRASHES / HANGS".into(), (count("Application Error", &[1000]) + count("Application Hang", &[1002])).to_string()));
    }
    inv.events = (!unreadable).then_some(ev);
    Section { title: "STABILITY HISTORY".into(), tag: "LAST 120 DAYS".into(), rows }
}

/// Starts the scan on its own thread; sections appear in the shared state as each one finishes,
/// then the rules run over the finished inventory.
pub fn start(wake: impl Fn() + Send + 'static) -> Handle {
    let shared: Handle = Arc::default();
    let out = shared.clone();
    thread::spawn(move || {
        type Step = (&'static str, fn(&WMIConnection, &mut Inventory) -> Section);
        let steps: [Step; 10] = [("PROCESSOR", processor), ("GRAPHICS", graphics), ("MEMORY", memory),
            ("STORAGE", storage), ("MOTHERBOARD & BIOS", board), ("OPERATING SYSTEM", system),
            ("WINDOWS SETTINGS", settings), ("DISPLAYS", displays), ("BACKGROUND APPS", background), ("EVENT LOG", stability)];
        shared.lock().unwrap().steps_total = steps.len() + 1;
        let wmi = WMIConnection::new().ok();
        let mut inv = Inventory::default();
        for (name, step) in steps {
            shared.lock().unwrap().stage = name.to_string();
            wake();
            let section = match &wmi {
                Some(w) => step(w, &mut inv),
                None => Section { title: name.into(), tag: "UNAVAILABLE".into(),
                                  rows: vec![("STATUS".into(), "Windows could not be queried".into())] },
            };
            let mut s = shared.lock().unwrap();
            if !section.rows.is_empty() {
                s.sections.push(section); // sections with nothing to show only feed the rules
            }
            s.steps_done += 1;
        }
        shared.lock().unwrap().stage = "ANALYSIS".into();
        wake();
        let findings = analyze::run(&inv);
        let bios = bios::analyze(&inv);
        let mut s = shared.lock().unwrap();
        s.inventory = inv;
        s.findings = findings;
        s.bios = bios;
        s.steps_done += 1;
        s.done = true;
        s.stage.clear();
        drop(s);
        wake();
    });
    out
}

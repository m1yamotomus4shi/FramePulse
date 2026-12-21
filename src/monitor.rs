//! Live sampler: one reading per second on a background thread. Read-only; nothing is written to disk.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use nvml_wrapper::bitmasks::device::ThrottleReasons;
use nvml_wrapper::{Nvml, enum_wrappers::device::{Clock, TemperatureSensor}};
use sysinfo::System;

use crate::admin;
use crate::frames::{self, Capture};
use crate::game::{self, Game};
use crate::procs;
use crate::session::{self, Stats, Throttle};

pub const HISTORY: usize = 120; // seconds kept for the graphs

#[derive(Clone, Default)]
pub struct GpuSample {
    pub util: f64,
    pub temp: f64,
    pub clock_mhz: f64,
    pub power_w: f64,
    pub power_limit_w: f64,
    pub vram_used_mb: f64,
    pub vram_total_mb: f64,
    pub throttle: Throttle,
}

#[derive(Clone, Default)]
pub struct Sample {
    pub cpu_total: f64,
    pub cpu_busiest: f64,
    pub ram_pct: f64,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub disk_read_mb_s: f64,
    pub disk_write_mb_s: f64,
    pub gpu: Option<GpuSample>,
}

#[derive(Default)]
pub struct Shared {
    pub history: VecDeque<Sample>,
    pub cpu_name: String,
    pub cpu_threads: usize,
    pub gpu_name: Option<String>,
    /// Biggest memory users right now, grouped by program name: (name, GB, process count).
    pub top_mem: Vec<(String, f64, usize)>,
    /// The game being played right now, found without touching it (see game.rs).
    pub game: Option<Game>,
    /// The session being played now, and the last finished one (kept in memory only).
    pub session: Option<Stats>,
    pub last_session: Option<Stats>,
    /// Whether frame timing is running, and if not, why.
    pub frame_status: &'static str,
}

pub type Handle = Arc<Mutex<Shared>>;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn read_gpu(nvml: &Nvml) -> Option<GpuSample> {
    let dev = nvml.device_by_index(0).ok()?;
    let mem = dev.memory_info().ok()?;
    Some(GpuSample {
        util: dev.utilization_rates().ok()?.gpu as f64,
        temp: dev.temperature(TemperatureSensor::Gpu).map(f64::from).unwrap_or(0.0),
        clock_mhz: dev.clock_info(Clock::Graphics).map(f64::from).unwrap_or(0.0),
        power_w: dev.power_usage().map(|mw| mw as f64 / 1000.0).unwrap_or(0.0),
        power_limit_w: dev.enforced_power_limit().map(|mw| mw as f64 / 1000.0).unwrap_or(0.0),
        vram_used_mb: mem.used as f64 / 1048576.0,
        vram_total_mb: mem.total as f64 / 1048576.0,
        throttle: dev.current_throttle_reasons().map(|r| Throttle {
            power_cap: r.contains(ThrottleReasons::SW_POWER_CAP),
            thermal: r.intersects(ThrottleReasons::SW_THERMAL_SLOWDOWN | ThrottleReasons::HW_THERMAL_SLOWDOWN),
            brake: r.intersects(ThrottleReasons::HW_SLOWDOWN | ThrottleReasons::HW_POWER_BRAKE_SLOWDOWN),
        }).unwrap_or_default(),
    })
}

/// Starts the sampler thread and returns the shared history. `wake` is called after every sample so the UI redraws.
pub fn start(wake: impl Fn() + Send + 'static) -> Handle {
    let shared: Handle = Arc::default();
    let out = shared.clone();
    thread::spawn(move || {
        let Ok(mut sys) = System::new() else { return };
        sys.refresh_cpu_usage();
        let nvml = Nvml::init().ok();
        {
            let mut s = shared.lock().unwrap();
            s.cpu_name = sys.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_default();
            s.cpu_threads = sys.cpus().len();
            s.gpu_name = nvml.as_ref().and_then(|n| n.device_by_index(0).ok()).and_then(|d| d.name().ok());
        }
        let mut tracker = procs::Tracker::new(sys.cpus().len());
        let mut detector = game::Detector::new();
        let mut session: Option<Stats> = None;
        let mut away = 0u32; // seconds without a game
        let elevated = admin::is_elevated();
        let presentmon = frames::find();
        let mut capture: Option<Capture> = None;
        let mut failed_pid = 0; // do not restart a capture that already failed for this game
        let mut frame_status = "";
        let mut tick = Instant::now() + Duration::from_secs(1);
        loop {
            thread::sleep(tick.saturating_duration_since(Instant::now()));
            tick = (tick + Duration::from_secs(1)).max(Instant::now());
            sys.refresh_cpu_usage();
            sys.refresh_memory();
            // Per-program memory and I/O come from the system process table: no handle is opened to any process.
            let groups = tracker.step();
            let (mut read, mut write) = (0.0f64, 0.0f64);
            for g in &groups {
                read += g.read_mb_s;
                write += g.write_mb_s;
            }
            let top: Vec<(String, f64, usize)> = groups.iter().filter(|g| !procs::SYSTEM_NAMES.contains(&g.name.to_lowercase().as_str())).take(8).map(|g| (g.name.clone(), g.private_gb, g.count as usize)).collect();
            let game = detector.as_mut().and_then(|d| d.step());
            let busiest = sys.cpus().iter().map(|c| c.usage() as f64).fold(0.0, f64::max);
            let (total, used) = (sys.total_memory() as f64, sys.used_memory() as f64);
            let sample = Sample {
                cpu_total: sys.global_cpu_usage() as f64,
                cpu_busiest: busiest,
                ram_pct: if total > 0.0 { 100.0 * used / total } else { 0.0 },
                ram_used_gb: used / GIB,
                ram_total_gb: total / GIB,
                disk_read_mb_s: read,
                disk_write_mb_s: write,
                gpu: nvml.as_ref().and_then(read_gpu),
            };
            // A session ends after 20 seconds without the game (alt-tab and loading screens do not end it).
            let mut finished = None;
            match &game {
                Some(g) => {
                    away = 0;
                    if session.as_ref().is_some_and(|s| s.name != g.name) {
                        finished = session.take();
                    }
                    let gb = groups.iter().find(|x| x.name == g.name).map(|x| x.private_gb).unwrap_or(0.0);
                    let st = session.get_or_insert_with(|| Stats::new(&g.name));
                    if g.refresh_hz > 0 {
                        st.refresh_hz = g.refresh_hz; // kept while alt-tabbed
                    }
                    st.add(&sample, sample.gpu.as_ref().map(|x| x.throttle).unwrap_or_default(), gb);
                    if let Some(c) = &capture {
                        if c.pid == g.pid {
                            st.add_frames(&c.drain(), g.foreground);
                        }
                    }
                    frame_status = match &presentmon {
                        _ if !elevated => "FRAME TIMING OFF  |  NEEDS ADMIN MODE",
                        None => "FRAME TIMING OFF  |  PRESENTMON IS NOT IN THE TOOLS FOLDER",
                        Some(exe) => {
                            if capture.as_mut().is_some_and(|c| c.pid == g.pid && c.exited()) {
                                failed_pid = g.pid;
                                capture = None;
                            }
                            if failed_pid != g.pid && capture.as_ref().is_none_or(|c| c.pid != g.pid) {
                                capture = None; // close the old trace before opening the next one
                                capture = Capture::start(exe.clone(), g.pid).ok();
                                if capture.is_none() {
                                    failed_pid = g.pid;
                                }
                            }
                            if capture.is_none() { "FRAME TIMING OFF  |  PRESENTMON DID NOT START" }
                            else if st.frames.frames == 0 { "FRAME TIMING STARTING  |  NO FRAMES COUNTED YET" }
                            else { "FRAME TIMING ON" }
                        }
                    };
                }
                None => {
                    away += 1;
                    if away >= 20 {
                        finished = session.take();
                        capture = None;
                    }
                }
            }
            {
                let mut s = shared.lock().unwrap();
                s.session = session.clone();
                if let Some(mut f) = finished.filter(|f| f.seconds >= session::MIN_SECONDS) {
                    f.settle();
                    s.last_session = Some(f);
                }
                if s.history.len() == HISTORY {
                    s.history.pop_front();
                }
                s.history.push_back(sample);
                s.top_mem = top;
                s.game = game;
                s.frame_status = frame_status;
            }
            wake();
        }
    });
    out
}

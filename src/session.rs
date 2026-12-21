//! One gaming session: what the PC did while a detected game was running, and what it means.
//! Everything is kept in memory only. Judged per PC: being GPU-bound is good, not a problem to "fix".
use crate::findings::{Finding, Severity::*};
use crate::frames::{Cause, Frame, FrameStats};
use crate::monitor::Sample;

/// Seconds at the start of a session ignored for the verdicts (loading screens look like idle or maxed hardware).
const WARMUP: u64 = 30;
/// A session shorter than this says too little to judge.
pub const MIN_SECONDS: u64 = 120;

/// What the timeline watches, and how many seconds in a row it must last to be worth a line.
pub const WATCHED: [(&str, u64); 5] = [
    ("GPU SLOWED DOWN FOR HEAT", 3),
    ("GPU HARDWARE POWER BRAKE", 2),
    ("VIDEO MEMORY NEARLY FULL", 10),
    ("SYSTEM MEMORY UNDER 2 GB FREE", 10),
    ("PROCESSOR HOLDING THE GAME BACK", 15),
];
const MAX_EVENTS: usize = 2000; // hours of play; only a guard against endless growth, oldest dropped first
/// The game's memory use is still climbing while menus and the first level load, so growth is counted from the
/// highest reading of this long.
const SETTLE: u64 = 600;

/// One stretch of trouble during a session.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub what: usize, // index into WATCHED
    pub at: u64,     // session second it started
    pub secs: u64,   // how long it has lasted
}

/// Stutters close together, shown as one timeline line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hitch {
    pub at: u64,
    pub last: u64,
    pub count: u64,
    pub worst_ms: f64,
    pub cause: Cause, // of the worst one
}

const CLUSTER_GAP: u64 = 5;      // stutters closer than this belong together
const LOADING_MAX_SECS: u64 = 90; // anything that goes on longer is how the game runs, not loading

impl Hitch {
    /// A guess from the shape: a huge single frame, or a dense burst with long frames. A bad freeze can look the
    /// same, so these stay on the timeline and are only left out of the smoothness numbers.
    pub fn likely_loading(&self) -> bool {
        self.last - self.at <= LOADING_MAX_SECS && (self.worst_ms >= 500.0 || (self.count >= 40 && self.worst_ms >= 250.0))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pending: Vec<(Frame, Option<Cause>)>, // frames of a stutter cluster that is still going
    pub frames: FrameStats,
    pub hitches: Vec<Hitch>,
    pub events: Vec<Event>,
    streak: [u64; 5],
    pub name: String,
    pub refresh_hz: u32,   // of the monitor the game was on; 0 = unknown
    pub seconds: u64,
    pub judged: u64,       // seconds after the warm-up
    pub gpu_bound: u64,    // GPU load at 95% or more
    pub cpu_bound: u64,    // GPU under 85% while one CPU thread is at 90% or more
    pub gpu_sum: f64,
    pub temp_max: f64,
    pub temp_hot: u64,     // seconds at 83 C or more
    pub thermal_secs: u64, // NVML reports a thermal slowdown
    pub power_cap_secs: u64,
    pub brake_secs: u64,   // hardware slowdown / power brake
    pub vram_max_pct: f64,
    pub vram_full: u64,    // seconds above 93%
    pub ram_free_min_gb: f64,
    pub ram_low: u64,      // seconds with under 2 GB free
    pub game_gb_start: f64,
    pub game_gb_now: f64,
    pub game_gb_max: f64,
}

/// What the GPU said about slowing itself down this second.
#[derive(Clone, Copy, Debug, Default)]
pub struct Throttle {
    pub power_cap: bool,
    pub thermal: bool,
    pub brake: bool,
}

impl Stats {
    pub fn new(name: &str) -> Stats {
        Stats { name: name.to_string(), ram_free_min_gb: f64::MAX, ..Default::default() }
    }

    pub fn add(&mut self, s: &Sample, throttle: Throttle, game_gb: f64) {
        self.seconds += 1;
        if self.seconds <= WARMUP {
            return;
        }
        self.judged += 1;
        let ram_free = s.ram_total_gb - s.ram_used_gb;
        self.ram_free_min_gb = self.ram_free_min_gb.min(ram_free);
        self.ram_low += (ram_free < 2.0) as u64;
        self.game_gb_now = game_gb;
        if self.seconds <= SETTLE {
            self.game_gb_start = self.game_gb_start.max(game_gb);
        }
        self.game_gb_max = self.game_gb_max.max(game_gb);
        if let Some(g) = &s.gpu {
            self.gpu_sum += g.util;
            self.gpu_bound += (g.util >= 95.0) as u64;
            self.cpu_bound += (g.util < 85.0 && s.cpu_busiest >= 90.0) as u64;
            self.temp_max = self.temp_max.max(g.temp);
            self.temp_hot += (g.temp >= 83.0) as u64;
            let pct = if g.vram_total_mb > 0.0 { 100.0 * g.vram_used_mb / g.vram_total_mb } else { 0.0 };
            self.vram_max_pct = self.vram_max_pct.max(pct);
            self.vram_full += (pct > 93.0) as u64;
        }
        self.thermal_secs += throttle.thermal as u64;
        self.power_cap_secs += throttle.power_cap as u64;
        self.brake_secs += throttle.brake as u64;

        // The timeline looks at this moment only, so a short problem is not hidden by a long good session.
        let gpu = s.gpu.as_ref();
        self.watch([
            throttle.thermal,
            throttle.brake,
            gpu.is_some_and(|g| g.vram_total_mb > 0.0 && g.vram_used_mb / g.vram_total_mb > 0.93),
            ram_free < 2.0,
            gpu.is_some_and(|g| g.util < 85.0) && s.cpu_busiest >= 90.0,
        ]);
    }

    /// Frames of the last second. Loading (warm-up) and time in the background are not judged.
    pub fn add_frames(&mut self, frames: &[Frame], in_front: bool) {
        let at = self.seconds;
        if self.hitches.last().is_some_and(|h| at - h.last > CLUSTER_GAP) {
            self.settle();
        }
        if !in_front || self.seconds <= WARMUP {
            self.settle();
            self.frames.pause();
            return;
        }
        for f in frames {
            let Some(cause) = self.frames.detect(*f) else {
                if self.pending.is_empty() {
                    self.frames.record(*f, None);
                } else {
                    self.pending.push((*f, None));
                }
                continue;
            };
            match self.hitches.last_mut() {
                Some(h) if at - h.last <= CLUSTER_GAP => {
                    h.last = at;
                    h.count += 1;
                    if f.ms > h.worst_ms {
                        (h.worst_ms, h.cause) = (f.ms, cause);
                    }
                }
                _ => {
                    if self.hitches.len() == MAX_EVENTS {
                        self.hitches.remove(0);
                    }
                    self.hitches.push(Hitch { at, last: at, count: 1, worst_ms: f.ms, cause });
                }
            }
            self.pending.push((*f, Some(cause)));
        }
        if self.hitches.last().is_some_and(|h| at - h.at > LOADING_MAX_SECS) {
            self.settle();
        }
    }

    /// Ends the open cluster: its frames count unless it looks like loading.
    pub fn settle(&mut self) {
        let loading = self.hitches.last().is_some_and(Hitch::likely_loading);
        for (f, cause) in std::mem::take(&mut self.pending) {
            if !loading {
                self.frames.record(f, cause);
            }
        }
    }

    fn watch(&mut self, active: [bool; 5]) {
        for (what, on) in active.into_iter().enumerate() {
            self.streak[what] = if on { self.streak[what] + 1 } else { 0 };
            let (secs, needed) = (self.streak[what], WATCHED[what].1);
            if secs == needed {
                if self.events.len() == MAX_EVENTS {
                    self.events.remove(0);
                }
                self.events.push(Event { what, at: self.seconds + 1 - secs, secs });
            } else if secs > needed {
                if let Some(e) = self.events.iter_mut().rev().find(|e| e.what == what) {
                    e.secs = secs;
                }
            }
        }
    }

    pub fn happening(&self, e: &Event) -> bool {
        self.streak[e.what] >= WATCHED[e.what].1 && self.events.iter().rev().find(|x| x.what == e.what) == Some(e)
    }

    fn share(&self, n: u64) -> f64 {
        if self.judged == 0 { 0.0 } else { 100.0 * n as f64 / self.judged as f64 }
    }

    /// The running numbers in one line, so the session is visibly being measured before and after the verdicts.
    pub fn summary(&self) -> String {
        if self.judged == 0 {
            return format!("SKIPPING THE FIRST {WARMUP} s (LOADING)");
        }
        let mut t = format!("AVG GPU {:.0}%  |  GPU-LIMITED {:.0}%  |  CPU-LIMITED {:.0}%  |  PEAK {:.0} C  |  PEAK VRAM {:.0}%",
            self.gpu_sum / self.judged as f64, self.share(self.gpu_bound), self.share(self.cpu_bound), self.temp_max, self.vram_max_pct);
        t.push_str(&format!("  |  LOWEST FREE RAM {:.1} GB", self.ram_free_min_gb));
        t
    }

    /// Problems and stutters in one list, newest first: (session second, text, happening right now).
    pub fn timeline(&self, playing: bool) -> Vec<(u64, String, bool)> {
        let mut lines: Vec<(u64, String, bool)> = self.events.iter().map(|e| {
            let on = playing && self.happening(e);
            (e.at, format!("{}  |  {} s{}", WATCHED[e.what].0, e.secs, if on { "  |  HAPPENING NOW" } else { "" }), on)
        }).collect();
        lines.extend(self.hitches.iter().map(|h| {
            let side = match h.cause { Cause::Cpu => "PROCESSOR SIDE", Cause::Gpu => "GRAPHICS SIDE", Cause::Other => "CAUSE UNCLEAR" };
            let kind = if h.likely_loading() { "LIKELY LOADING  |  SLOW FRAMES" } else { "STUTTER" };
            (h.at, format!("{kind} x{}  |  WORST {:.0} ms  |  {side}", h.count, h.worst_ms), false)
        }));
        lines.sort_by(|a, b| b.0.cmp(&a.0));
        lines
    }

    /// The frame numbers in one line, if frames were measured.
    pub fn frame_line(&self) -> Option<String> {
        let fr = &self.frames;
        (fr.frames > 0).then(|| format!("FPS {:.0}  |  1% LOW {:.0}  |  WORST FRAME {:.0} ms  |  STUTTERS {}",
            fr.avg_fps(), fr.low(0.01), fr.worst_ms, fr.stutters.iter().sum::<u64>()))
    }

    pub fn ready(&self) -> bool {
        self.seconds >= MIN_SECONDS && self.judged > 0
    }
}

fn mins(secs: u64) -> String {
    format!("{} min", (secs as f64 / 60.0).round().max(1.0))
}

pub fn analyze(st: &Stats) -> Vec<Finding> {
    if !st.ready() {
        return Vec::new();
    }
    let cat = "Session";
    let play = format!("{} for {}", st.name, mins(st.seconds));
    let mut out = Vec::new();

    // Who is the limit? Judged on this session only.
    let (gpu, cpu) = (st.share(st.gpu_bound), st.share(st.cpu_bound));
    let avg_gpu = st.gpu_sum / st.judged as f64;
    if gpu >= 50.0 {
        out.push(Finding::good("session_limit", cat, format!("{}: the graphics card was the limit ({gpu:.0}% of the time at 95%+)", st.name),
            "That is a well-balanced game session: the GPU is doing all it can. More frames come from lower graphics settings or upscaling, not from other PC changes."));
    } else if cpu >= 25.0 {
        out.push(Finding::new("session_limit", Warning, cat, format!("{}: the processor limited the game ({cpu:.0}% of the time)", st.name))
            .what(format!("In {play}, the graphics card averaged {avg_gpu:.0}% while one processor thread was at 90%+ for {cpu:.0}% of the session."))
            .why("The game's main thread could not keep up, so the GPU waited for it. A faster GPU or higher graphics settings would not help; lowering CPU-heavy settings (view distance, crowd or object density, shadows count) will.")
            .impact("Lower and less steady frame rates in busy scenes.")
            .steps(&["Lower the CPU-heavy settings first (crowd/object density, view distance), not resolution.",
                "Close background programs that use CPU while you play (see the BACKGROUND findings).",
                "Do not use CPU-unlock or overclock changes as a first step; check the memory and power findings first."])
            .source("Measured on this PC"));
    } else {
        let title = format!("{}: neither part was maxed (GPU averaged {avg_gpu:.0}%)", st.name);
        let hz = st.refresh_hz as f64;
        let fps = if st.frames.frames >= 100 { st.frames.avg_fps() } else { 0.0 };
        // Only an FPS sitting at (or a few under) the refresh rate points to a cap or sync limit.
        if hz > 0.0 && fps >= hz * 0.93 && fps <= hz * 1.02 {
            out.push(Finding::good("session_limit", cat, title,
                format!("{fps:.0} FPS on a {hz:.0} Hz screen: a frame cap, V-Sync or G-Sync limit is the likely reason. Nothing to fix unless the game felt choppy.")));
        } else {
            let seen = match (fps > 0.0, hz > 0.0) {
                (true, true) => format!("The game ran at {fps:.0} FPS on a {hz:.0} Hz screen, which does not match a cap or sync limit at the refresh rate."),
                (true, false) => format!("The game ran at {fps:.0} FPS, and the screen's refresh rate could not be read."),
                _ => "Frame rate was not measured, so a cap or sync limit cannot be checked.".to_string(),
            };
            out.push(Finding::new("session_limit", Tip, cat, format!("{title}, cause unclear"))
                .what(seen)
                .why("The limit could be the game engine, one busy processor thread, a lower frame cap or a light scene. These numbers cannot tell them apart.")
                .steps(&["If the game felt fine, there is nothing to do.",
                    "To narrow it down, check the game's and the driver's FPS cap settings, then change one thing and play the same area again."])
                .source("Measured on this PC"));
        }
    }

    // Smoothness, from real frame times.
    let fr = &st.frames;
    if fr.frames >= 100 {
        let (avg, low1) = (fr.avg_fps(), fr.low(0.01));
        let total: u64 = fr.stutters.iter().sum();
        let per_min = total as f64 * 60_000.0 / fr.total_ms;
        let ratio = low1 / avg;
        let title = format!("{}: {avg:.0} FPS average, 1% low {low1:.0}", st.name);
        let mut what = format!("{} frames measured; worst frame {:.0} ms. {total} stutters ({per_min:.1} per minute): {} processor side, {} graphics side, {} neither.",
            fr.frames, fr.worst_ms, fr.stutters[0], fr.stutters[1], fr.stutters[2]);
        let loading = st.hitches.iter().filter(|h| h.likely_loading()).count();
        if loading > 0 {
            what.push_str(&format!(" Left out as likely loading: {loading} stretch(es), see the timeline. A severe freeze can look the same."));
        }
        if ratio >= 0.6 && per_min < 2.0 {
            out.push(Finding::good("session_frames", cat, title, what));
        } else {
            let worst = (0..3).max_by_key(|i| fr.stutters[*i]).unwrap_or(2);
            let step = ["The processor side spiked most: check background programs, overlays and the memory findings.",
                "The graphics side spiked most: lower settings one step, and check video memory and the driver findings.",
                "Neither side did more work: look at drivers, the drive the game is on, overlays and V-Sync."][if total == 0 { 2 } else { worst }];
            let severity = if ratio < 0.35 || per_min >= 10.0 { Critical } else { Warning };
            out.push(Finding::new("session_frames", severity, cat, title)
                .what(what)
                .why("Slow frames are what you feel as stutter, even when the average looks fine.")
                .impact(format!("1% low is {:.0}% of the average.", 100.0 * ratio))
                .steps(&[step, "Change one thing, play the same area again and compare."])
                .source("Measured on this PC"));
        }
    }

    // Heat and slowdowns.
    let thermal = st.share(st.thermal_secs);
    if thermal >= 3.0 || st.temp_max >= 90.0 {
        out.push(Finding::new("session_thermal", Warning, cat, format!("Graphics card slowed down for heat ({thermal:.0}% of the session, peak {:.0} C)", st.temp_max))
            .what(format!("In {play}, the GPU reported a heat slowdown for {}.", mins(st.thermal_secs.max(1))))
            .why("A card that is too hot lowers its own speed to protect itself.")
            .impact("Lower, less steady frame rates the longer you play.")
            .steps(&["Check the case airflow and that dust is not blocking the card's fans or the front filter.",
                "Make sure the card's fans can spin freely and that a case fan pushes air toward it.",
                "A mild undervolt or a slightly lower power limit often cuts heat for almost no speed loss."])
            .source("Measured on this PC"));
    } else if st.temp_hot > 0 {
        out.push(Finding::new("session_thermal", Tip, cat, format!("Graphics card was hot at times (peak {:.0} C)", st.temp_max))
            .what(format!("83 C or more for {} of {play}, with no slowdown reported.", mins(st.temp_hot)))
            .why("Within the card's limits, but with little headroom in a warm room or a long session.")
            .steps(&["Keep an eye on it; if it grows, clean the filters and check the airflow."]).source("Measured on this PC"));
    } else {
        out.push(Finding::good("session_thermal", cat, format!("Graphics card stayed cool (peak {:.0} C)", st.temp_max), ""));
    }

    // A hardware brake is not the normal power limit: it is the card protecting itself from its power supply or cable.
    if st.brake_secs >= 3 {
        out.push(Finding::new("session_brake", Warning, cat, "Graphics card hit a hardware power brake")
            .what(format!("The card reported a hardware slowdown / power brake for {} in {play}.", mins(st.brake_secs)))
            .why("This is not the normal power limit. It is a protection that kicks in when the card's power input or the thermal sensors report a problem.")
            .impact("Sudden drops in speed, possible resets.")
            .steps(&["Press the graphics card power plug in fully (no adapter chains, no sharp bend next to the plug).",
                "Plug the PC straight into the wall, then compare with the sudden power-loss finding in the stability history."])
            .source("Measured on this PC"));
    }
    if st.share(st.power_cap_secs) >= 50.0 && gpu >= 50.0 {
        out.push(Finding::new("session_power_cap", Tip, cat, "Graphics card ran at its power limit")
            .what(format!("The card was held by its power limit for {:.0}% of {play}.", st.share(st.power_cap_secs)))
            .why("Normal for a card pushed to 95%+ load: it boosts until it reaches its power budget. Not a fault.")
            .steps(&["Nothing to do. Raising the power limit is optional and adds heat for a few percent."]).source("Measured on this PC"));
    }

    // Memory.
    if st.vram_full >= 10 {
        out.push(Finding::new("session_vram", Warning, cat, format!("Video memory was nearly full ({:.0}% peak)", st.vram_max_pct))
            .what(format!("Above 93% for {} of {play}.", mins(st.vram_full)))
            .why("When video memory runs out, the game moves textures through system memory, which causes hitches.")
            .impact("Stutter when turning or entering new areas.")
            .steps(&["Lower texture quality one step, or turn off ultra texture packs.", "Close other programs using video memory (browsers with video, overlays)."])
            .source("Measured on this PC"));
    }
    if st.ram_low >= 10 {
        out.push(Finding::new("session_ram", Warning, cat, format!("System memory ran low (down to {:.1} GB free)", st.ram_free_min_gb))
            .what(format!("Under 2 GB free for {} of {play}.", mins(st.ram_low)))
            .why("When memory runs out, Windows moves data to the pagefile on the drive, which freezes the game for moments.")
            .impact("Freezes and long hitches.")
            .steps(&["Close memory-heavy programs before playing (see TOP MEMORY USERS in the LIVE tab).", "Keep the pagefile system-managed and free space on C:."])
            .source("Measured on this PC"));
    }
    let grown = st.game_gb_now - st.game_gb_start;
    if st.seconds >= 20 * 60 && st.game_gb_start > 0.5 && grown >= 3.0 && grown >= st.game_gb_start * 0.3 {
        out.push(Finding::new("session_growth", Tip, cat, format!("{} kept growing in memory (+{grown:.1} GB)", st.name))
            .what(format!("From at most {:.1} GB in the first 10 minutes to {:.1} GB now, {} into the session.", st.game_gb_start, st.game_gb_now, mins(st.seconds)))
            .why("Some games gradually use more memory the longer you play (a leak or caching). If it keeps climbing it will run out eventually.")
            .steps(&["If the game gets slow after hours, restart it, or restart after long sessions.", "Report it to the game's developer with the growth numbers if it keeps happening."])
            .source("Measured on this PC"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::GpuSample;

    fn sample(gpu: f64, busiest: f64, temp: f64, vram_pct: f64, free_gb: f64) -> Sample {
        Sample { cpu_busiest: busiest, ram_used_gb: 32.0 - free_gb, ram_total_gb: 32.0,
            gpu: Some(GpuSample { util: gpu, temp, vram_used_mb: vram_pct * 160.0, vram_total_mb: 16000.0, ..Default::default() }), ..Default::default() }
    }

    fn run(secs: u64, s: Sample, t: Throttle) -> Stats {
        let mut st = Stats::new("Game.exe");
        for _ in 0..secs {
            st.add(&s, t, 8.0);
        }
        st
    }

    fn ids(f: &[Finding]) -> Vec<(&str, crate::findings::Severity)> {
        f.iter().map(|f| (f.id.as_str(), f.severity)).collect()
    }

    #[test]
    fn a_short_problem_late_in_a_long_session_is_still_recorded() {
        let good = sample(99.0, 50.0, 70.0, 50.0, 10.0);
        let mut st = run(3600, good.clone(), Throttle::default());
        for _ in 0..20 {
            st.add(&good, Throttle { thermal: true, ..Default::default() }, 8.0);
        }
        assert_eq!(st.events, vec![Event { what: 0, at: 3601, secs: 20 }]);
        assert!(st.happening(&st.events[0]));
        st.add(&good, Throttle::default(), 8.0);
        assert!(!st.happening(&st.events[0]));
    }

    #[test]
    fn stutters_close_together_share_a_line_and_loading_is_ignored() {
        let good = sample(99.0, 50.0, 70.0, 50.0, 10.0);
        let smooth = Frame { ms: 10.0, cpu_ms: Some(4.0), gpu_ms: Some(8.0) };
        let spike = Frame { ms: 80.0, cpu_ms: Some(70.0), gpu_ms: Some(8.0) };
        let mut st = run(10, good.clone(), Throttle::default());
        st.add_frames(&[smooth; 50], true);
        assert_eq!(st.frames.frames, 0); // still warming up
        let mut st = run(100, good, Throttle::default());
        st.add_frames(&[smooth; 50], true);
        st.add_frames(&[spike, smooth, spike], true);
        assert_eq!(st.hitches, vec![Hitch { at: 100, last: 100, count: 2, worst_ms: 80.0, cause: Cause::Cpu }]);
        st.add_frames(&[spike], false);
        assert_eq!(st.hitches[0].count, 2);
        assert_eq!(st.frames.frames, 53); // an ordinary cluster counts once it is over
    }

    #[test]
    fn a_loading_burst_stays_on_the_timeline_but_out_of_the_numbers() {
        let smooth = Frame { ms: 10.0, cpu_ms: Some(4.0), gpu_ms: Some(8.0) };
        let load = Frame { ms: 2600.0, cpu_ms: Some(2500.0), gpu_ms: Some(8.0) };
        let mut st = run(100, sample(99.0, 50.0, 70.0, 50.0, 10.0), Throttle::default());
        st.add_frames(&[smooth; 50], true);
        st.add_frames(&[load, smooth, smooth], true);
        st.settle();
        assert!(st.hitches[0].likely_loading());
        assert_eq!((st.frames.frames, st.frames.worst_ms), (50, 10.0));
        assert_eq!(st.frames.stutters, [0, 0, 0]);
    }

    #[test]
    fn one_second_blips_are_not_events() {
        let st = run(300, sample(60.0, 50.0, 60.0, 40.0, 10.0), Throttle::default());
        assert!(st.events.is_empty());
    }

    #[test]
    fn short_sessions_are_not_judged() {
        assert!(analyze(&run(60, sample(99.0, 50.0, 70.0, 50.0, 10.0), Throttle::default())).is_empty());
    }

    #[test]
    fn gpu_bound_and_cool_is_all_good() {
        let f = analyze(&run(300, sample(99.0, 60.0, 68.0, 60.0, 10.0), Throttle { power_cap: true, ..Default::default() }));
        assert!(f.iter().all(|f| f.severity != Warning && f.severity != Critical), "{:?}", ids(&f));
        assert!(f.iter().any(|f| f.id == "session_limit" && f.title.contains("graphics card was the limit")));
    }

    #[test]
    fn cpu_limited_game_is_reported_and_blames_the_cpu() {
        let f = analyze(&run(300, sample(60.0, 96.0, 60.0, 40.0, 10.0), Throttle::default()));
        let limit = f.iter().find(|f| f.id == "session_limit").unwrap();
        assert_eq!(limit.severity, Warning);
        assert!(limit.title.contains("processor"));
    }

    #[test]
    fn a_cap_is_only_suggested_when_fps_matches_the_screen() {
        let limit = |ms: f64, hz: u32| {
            let mut st = run(300, sample(50.0, 50.0, 60.0, 40.0, 10.0), Throttle::default());
            st.refresh_hz = hz;
            for _ in 0..200 {
                if ms > 0.0 {
                    st.frames.add(Frame { ms, cpu_ms: None, gpu_ms: None });
                }
            }
            analyze(&st).into_iter().find(|f| f.id == "session_limit").unwrap()
        };
        let capped = limit(1000.0 / 141.0, 144);
        assert!(capped.severity == Good && capped.what.contains("cap"));
        for f in [limit(1000.0 / 161.0, 144), limit(1000.0 / 90.0, 144), limit(1000.0 / 141.0, 0), limit(0.0, 144)] {
            assert!(f.severity == Tip && f.title.ends_with("cause unclear"), "{}", f.title);
        }
    }

    #[test]
    fn heat_brake_vram_and_ram_problems_are_found() {
        let hot = analyze(&run(300, sample(99.0, 50.0, 91.0, 97.0, 1.0), Throttle { thermal: true, brake: true, power_cap: false }));
        for id in ["session_thermal", "session_brake", "session_vram", "session_ram"] {
            assert_eq!(hot.iter().find(|f| f.id == id).unwrap_or_else(|| panic!("{id}")).severity, Warning);
        }
    }

    #[test]
    fn loading_screen_warmup_is_ignored() {
        let mut st = Stats::new("G.exe");
        for _ in 0..30 {
            st.add(&sample(99.0, 99.0, 95.0, 99.0, 0.5), Throttle { thermal: true, ..Default::default() }, 8.0);
        }
        for _ in 0..200 {
            st.add(&sample(99.0, 50.0, 60.0, 50.0, 10.0), Throttle::default(), 8.0);
        }
        assert!(analyze(&st).iter().all(|f| f.severity == Good), "warm-up must not count");
    }

    #[test]
    fn memory_growth_needs_time_and_size() {
        let mut st = Stats::new("G.exe");
        for i in 0..(25 * 60) {
            st.add(&sample(99.0, 50.0, 60.0, 50.0, 10.0), Throttle::default(), 6.0 + i as f64 * 0.005);
        }
        assert!(analyze(&st).iter().any(|f| f.id == "session_growth"));
        // Loading a level two minutes in is not a leak.
        let mut st = Stats::new("G.exe");
        for i in 0..(25 * 60) {
            st.add(&sample(99.0, 50.0, 60.0, 50.0, 10.0), Throttle::default(), if i < 120 { 3.0 } else { 15.0 });
        }
        assert!(!analyze(&st).iter().any(|f| f.id == "session_growth"));
        assert!(!analyze(&run(25 * 60, sample(99.0, 50.0, 60.0, 50.0, 10.0), Throttle::default())).iter().any(|f| f.id == "session_growth"));
    }
}

//! Frame timing through PresentMon (GameTechDev, MIT). It reads Windows' own event tracing (ETW): nothing is
//! injected into the game. Its CSV comes through a pipe, so no file is ever written. Needs administrator rights.
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject};

/// The one release this was written for. Put it in a `tools` folder next to the app.
pub const EXE_NAME: &str = "PresentMon-2.6.1-x64.exe";
/// The official file. It runs with admin rights, and a portable copy's folder can be written to by anything.
const EXE_SHA256: &str = "809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a";
const SESSION: &str = "FramePulse";
const NO_WINDOW: u32 = 0x0800_0000;
static STARTED: AtomicBool = AtomicBool::new(false);

/// Only next to the app (and the project folder in debug builds): an elevated app must not search wider for programs.
pub fn find() -> Option<PathBuf> {
    let mut places = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        places.extend(exe.parent().map(|d| d.join("tools").join(EXE_NAME)));
    }
    if cfg!(debug_assertions) {
        places.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tools").join(EXE_NAME));
    }
    places.into_iter().find(|p| p.is_file())
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub ms: f64,
    pub cpu_ms: Option<f64>,
    pub gpu_ms: Option<f64>,
}

/// Column positions taken from the CSV header line.
pub struct Columns {
    ms: usize,
    cpu: Option<usize>,
    gpu: Option<usize>,
    chain: Option<usize>,
}

impl Columns {
    pub fn parse(header: &str) -> Option<Columns> {
        let names: Vec<&str> = header.trim_start_matches('\u{feff}').trim().split(',').collect();
        let at = |wanted: &[&str]| wanted.iter().find_map(|w| names.iter().position(|n| n == w));
        Some(Columns { ms: at(&["FrameTime", "MsBetweenPresents"])?, cpu: at(&["CPUBusy", "MsCPUBusy"]),
                       gpu: at(&["GPUBusy", "MsGPUBusy"]), chain: at(&["SwapChainAddress"]) })
    }

    /// (swap chain, frame). None for lines that are not a usable frame.
    pub fn row<'a>(&self, line: &'a str) -> Option<(&'a str, Frame)> {
        let cells: Vec<&str> = line.trim().split(',').collect();
        let num = |i: Option<usize>| i.and_then(|i| cells.get(i)).and_then(|c| c.parse::<f64>().ok());
        let ms = num(Some(self.ms)).filter(|v| *v > 0.0)?;
        let chain = self.chain.and_then(|i| cells.get(i)).copied().unwrap_or("");
        Some((chain, Frame { ms, cpu_ms: num(self.cpu), gpu_ms: num(self.gpu) }))
    }
}

/// A running capture of one program. Dropping it stops PresentMon and closes its trace session.
pub struct Capture {
    pub pid: u32,
    exe: PathBuf,
    child: Child,
    job: HANDLE, // PresentMon dies with FramePulse even if FramePulse is killed
    rx: Receiver<Frame>,
    _held: File, // keeps the checked program unchangeable for as long as it is in use
}

impl Capture {
    pub fn start(exe: PathBuf, pid: u32) -> std::io::Result<Capture> {
        let held = crate::update::verified(&exe, EXE_SHA256).map_err(std::io::Error::other)?;
        let mut child = Command::new(&exe)
            .args(["--output_stdout", "--no_console_stats", "--v2_metrics", "--stop_existing_session", "--session_name", SESSION,
                   "--process_id", &pid.to_string()])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
            .creation_flags(NO_WINDOW)
            .spawn()?;
        STARTED.store(true, Ordering::SeqCst);
        let job = kill_with_us(&child);
        let (tx, rx) = channel();
        if let Some(out) = child.stdout.take() {
            thread::spawn(move || {
                let mut lines = BufReader::new(out).lines().map_while(Result::ok);
                let Some(cols) = lines.by_ref().find_map(|l| Columns::parse(&l)) else { return };
                // A game can draw through more than one swap chain (in-game overlays): keep the busiest one.
                let mut chains: HashMap<String, u64> = HashMap::new();
                let mut main = 0u64;
                for line in lines {
                    let Some((chain, frame)) = cols.row(&line) else { continue };
                    let n = chains.entry(chain.to_string()).or_insert(0);
                    *n += 1;
                    if *n >= main {
                        main = *n;
                        if tx.send(frame).is_err() {
                            return;
                        }
                    }
                }
            });
        }
        Ok(Capture { pid, exe, child, job, rx, _held: held })
    }

    /// Frames since the last call.
    pub fn drain(&self) -> Vec<Frame> {
        self.rx.try_iter().collect()
    }

    pub fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        stop_session(&self.exe);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if !self.job.is_invalid() {
            unsafe { let _ = CloseHandle(self.job); }
        }
    }
}

fn stop_session(exe: &PathBuf) {
    let _ = Command::new(exe).args(["--session_name", SESSION, "--terminate_existing_session"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(NO_WINDOW).status();
}

/// Called when the window closes: the sampler thread is not unwound, so the trace session is closed here.
pub fn shutdown() {
    if STARTED.load(Ordering::SeqCst) {
        if let Some(exe) = find() {
            if let Ok(_held) = crate::update::verified(&exe, EXE_SHA256) {
                stop_session(&exe);
            }
        }
    }
}

fn kill_with_us(child: &Child) -> HANDLE {
    unsafe {
        let Ok(job) = CreateJobObjectW(None, None) else { return HANDLE::default() };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const _,
                                        size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
        let _ = AssignProcessToJobObject(job, HANDLE(child.as_raw_handle()));
        job
    }
}

const BINS: usize = 10_000; // 0.1 ms steps up to one second
const WINDOW: usize = 120;  // frames that make up "normal right now"

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cause { Cpu, Gpu, Other }

/// Running frame statistics of one session.
#[derive(Clone, Debug, Default)]
pub struct FrameStats {
    pub frames: u64,
    pub total_ms: f64,
    pub worst_ms: f64,
    pub stutters: [u64; 3], // by Cause
    bins: Vec<u32>,
    recent: VecDeque<Frame>,
}

fn median(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut v: Vec<f64> = values.collect();
    if v.is_empty() {
        return None;
    }
    let mid = v.len() / 2;
    Some(*v.select_nth_unstable_by(mid, f64::total_cmp).1)
}

impl FrameStats {
    /// Judge a frame and count it in one go.
    #[cfg(test)]
    pub fn add(&mut self, f: Frame) -> Option<Cause> {
        let cause = self.detect(f);
        self.record(f, cause);
        cause
    }

    /// Counts a frame in the statistics. Kept apart from `detect` so loading stretches can be left out.
    pub fn record(&mut self, f: Frame, stutter: Option<Cause>) {
        if self.bins.is_empty() {
            self.bins = vec![0; BINS];
        }
        self.frames += 1;
        self.total_ms += f.ms;
        self.worst_ms = self.worst_ms.max(f.ms);
        self.bins[((f.ms * 10.0) as usize).min(BINS - 1)] += 1;
        if let Some(cause) = stutter {
            self.stutters[cause as usize] += 1;
        }
    }

    /// Returns the cause if this frame is a stutter: over 2.5x the recent median and at least 8 ms above it.
    pub fn detect(&mut self, f: Frame) -> Option<Cause> {
        let mut found = None;
        if self.recent.len() >= 30 {
            let med = median(self.recent.iter().map(|x| x.ms)).unwrap_or(f.ms);
            let excess = f.ms - med;
            if f.ms > 2.5 * med && excess > 8.0 {
                let gpu = f.gpu_ms.map(|g| g - median(self.recent.iter().filter_map(|x| x.gpu_ms)).unwrap_or(0.0));
                let cpu = f.cpu_ms.map(|c| c - median(self.recent.iter().filter_map(|x| x.cpu_ms)).unwrap_or(0.0));
                let cause = match (gpu, cpu) {
                    (Some(g), c) if g >= excess / 2.0 && g >= c.unwrap_or(0.0) => Cause::Gpu,
                    (_, Some(c)) if c >= excess / 2.0 => Cause::Cpu,
                    _ => Cause::Other,
                };
                found = Some(cause);
            }
        }
        self.recent.push_back(f);
        if self.recent.len() > WINDOW {
            self.recent.pop_front();
        }
        found
    }

    /// Forget what "normal" looked like (after alt-tab, so the return is not counted as a stutter).
    pub fn pause(&mut self) {
        self.recent.clear();
    }

    pub fn avg_fps(&self) -> f64 {
        if self.total_ms > 0.0 { 1000.0 * self.frames as f64 / self.total_ms } else { 0.0 }
    }

    /// FPS of the average of the slowest `fraction` of frames.
    pub fn low(&self, fraction: f64) -> f64 {
        let wanted = ((self.frames as f64 * fraction) as u64).max(1);
        let (mut left, mut sum) = (wanted, 0.0);
        for (i, n) in self.bins.iter().enumerate().rev() {
            let take = (*n as u64).min(left);
            sum += take as f64 * (i as f64 + 0.5) / 10.0;
            left -= take;
            if left == 0 {
                break;
            }
        }
        if sum > 0.0 { 1000.0 * (wanted - left) as f64 / sum } else { 0.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(ms: f64, cpu: f64, gpu: f64) -> Frame {
        Frame { ms, cpu_ms: Some(cpu), gpu_ms: Some(gpu) }
    }

    #[test]
    fn reads_columns_by_name_and_skips_bad_rows() {
        let c = Columns::parse("Application,ProcessID,SwapChainAddress,FrameTime,CPUBusy,GPUBusy").unwrap();
        assert_eq!(c.row("g.exe,1,0xA,16.6,5.0,12.0"), Some(("0xA", f(16.6, 5.0, 12.0))));
        assert_eq!(c.row("g.exe,1,0xA,NA,5.0,12.0"), None);
        assert!(Columns::parse("warning: something").is_none());
    }

    #[test]
    fn a_spike_is_a_stutter_and_blames_the_side_that_grew() {
        let mut s = FrameStats::default();
        for _ in 0..200 {
            assert_eq!(s.add(f(10.0, 4.0, 8.0)), None);
        }
        assert_eq!(s.add(f(60.0, 55.0, 8.0)), Some(Cause::Cpu));
        assert_eq!(s.add(f(60.0, 4.0, 55.0)), Some(Cause::Gpu));
        assert_eq!(s.add(f(60.0, 4.0, 8.0)), Some(Cause::Other));
    }

    #[test]
    fn lows_come_from_the_slowest_frames() {
        let mut s = FrameStats::default();
        for i in 0..1000 {
            s.add(f(if i % 100 == 0 { 40.0 } else { 10.0 }, 4.0, 8.0));
        }
        assert!((s.avg_fps() - 97.0).abs() < 1.0, "{}", s.avg_fps());
        assert!((s.low(0.01) - 25.0).abs() < 0.5, "{}", s.low(0.01));
    }
}

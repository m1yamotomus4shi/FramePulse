//! Process list WITHOUT touching any process. Reads Windows' system-wide process table (the same source Task
//! Manager uses), so no handle is ever opened to any program, including games protected by an anti-cheat.
//! (Libraries that ask for a handle per process request read rights such as PROCESS_VM_READ, which is exactly
//! what anti-cheat drivers watch for.)
use std::collections::HashMap;
use std::time::Instant;

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};

/// One row of the table. Offsets follow the documented x64 SYSTEM_PROCESS_INFORMATION layout.
#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
    pub private_bytes: u64, // private working set: the "Memory" column of Task Manager
    pub cpu_100ns: u64,     // user + kernel time
    pub read_bytes: u64,
    pub write_bytes: u64,
}

/// Windows internals and helpers that are not programs a user can close; hidden from "who is using memory" lists.
pub const SYSTEM_NAMES: [&str; 18] = ["system", "registry", "memory compression", "memcompression", "secure system", "svchost.exe",
    "dwm.exe", "explorer.exe", "csrss.exe", "services.exe", "lsass.exe", "wininit.exe", "winlogon.exe", "python.exe",
    "pythonw.exe", "py.exe", "vmmem", "vmmemwsl"];

const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;

fn read<T: Copy>(buf: &[u8], at: usize) -> Option<T> {
    (at + size_of::<T>() <= buf.len()).then(|| unsafe { std::ptr::read_unaligned(buf.as_ptr().add(at) as *const T) })
}

pub fn snapshot() -> Vec<Proc> {
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let mut needed = 0u32;
        let status = unsafe { NtQuerySystemInformation(SystemProcessInformation, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut needed) };
        if status.0 == STATUS_INFO_LENGTH_MISMATCH {
            buf.resize(needed as usize + (64 << 10), 0);
            continue;
        }
        if status.0 < 0 {
            return Vec::new();
        }
        break;
    }
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(next) = read::<u32>(&buf, at) {
        let (Some(private), Some(user), Some(kernel), Some(len), Some(name_ptr), Some(pid), Some(rd), Some(wr)) = (
            read::<i64>(&buf, at + 8), read::<i64>(&buf, at + 40), read::<i64>(&buf, at + 48), read::<u16>(&buf, at + 56),
            read::<usize>(&buf, at + 64), read::<usize>(&buf, at + 80), read::<i64>(&buf, at + 232), read::<i64>(&buf, at + 240),
        ) else { break };
        let name = if name_ptr != 0 && len > 0 {
            let units = unsafe { std::slice::from_raw_parts(name_ptr as *const u16, len as usize / 2) };
            String::from_utf16_lossy(units)
        } else if pid == 0 { "System Idle Process".into() } else { String::new() };
        out.push(Proc { pid: pid as u32, name, private_bytes: private.max(0) as u64, cpu_100ns: (user + kernel).max(0) as u64,
                        read_bytes: rd.max(0) as u64, write_bytes: wr.max(0) as u64 });
        if next == 0 {
            break;
        }
        at += next as usize;
    }
    out
}

/// A program (all processes with the same name) with rates measured between two snapshots.
#[derive(Clone, Debug, Default)]
pub struct Group {
    pub name: String,
    pub count: u32,
    pub private_gb: f64,
    pub cpu_pct: f64, // share of the whole CPU
    pub read_mb_s: f64,
    pub write_mb_s: f64,
}

pub struct Tracker {
    prev: HashMap<u32, Proc>,
    at: Instant,
    threads: f64,
}

impl Tracker {
    pub fn new(threads: usize) -> Self {
        let prev = snapshot().into_iter().map(|p| (p.pid, p)).collect();
        Self { prev, at: Instant::now(), threads: threads.max(1) as f64 }
    }

    /// Rates since the previous call, grouped by program name, biggest memory first.
    pub fn step(&mut self) -> Vec<Group> {
        let now = snapshot();
        let secs = self.at.elapsed().as_secs_f64().max(0.05);
        let mut groups: HashMap<String, Group> = HashMap::new();
        for p in &now {
            if p.pid == 0 {
                continue; // "System Idle Process"
            }
            let g = groups.entry(p.name.to_lowercase()).or_insert_with(|| Group { name: p.name.clone(), ..Default::default() });
            g.count += 1;
            g.private_gb += p.private_bytes as f64 / 1073741824.0;
            if let Some(old) = self.prev.get(&p.pid) {
                g.cpu_pct += 100.0 * p.cpu_100ns.saturating_sub(old.cpu_100ns) as f64 / (secs * 1e7) / self.threads;
                g.read_mb_s += p.read_bytes.saturating_sub(old.read_bytes) as f64 / secs / 1048576.0;
                g.write_mb_s += p.write_bytes.saturating_sub(old.write_bytes) as f64 / secs / 1048576.0;
            }
        }
        self.prev = now.into_iter().map(|p| (p.pid, p)).collect();
        self.at = Instant::now();
        let mut v: Vec<Group> = groups.into_values().collect();
        v.sort_by(|a, b| b.private_gb.total_cmp(&a.private_gb));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_this_program_with_sane_numbers() {
        let me = std::process::id();
        let procs = snapshot();
        let this = procs.iter().find(|p| p.pid == me).expect("own process in the table");
        assert!(this.name.to_lowercase().contains("framepulse"), "name was {:?}", this.name);
        assert!(this.private_bytes > 1 << 20 && this.private_bytes < 8 << 30, "private bytes {}", this.private_bytes);
        assert!(procs.len() > 20);
    }

    #[test]
    fn busy_loop_shows_up_as_cpu_use() {
        let mut t = Tracker::new(std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1));
        let end = Instant::now() + std::time::Duration::from_millis(600);
        let mut x = 0u64;
        while Instant::now() < end {
            x = x.wrapping_add(1);
        }
        std::hint::black_box(x);
        let groups = t.step();
        // match this test program exactly: an open FramePulse window has a similar name
        let exe = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase();
        let me = groups.iter().find(|g| g.name.to_lowercase() == exe).expect("own group");
        assert!(me.cpu_pct > 1.0, "cpu {}", me.cpu_pct);
    }
}

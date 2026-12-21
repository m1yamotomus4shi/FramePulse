//! NVIDIA driver install history, read from Windows' setupapi logs (no admin needed).
use std::io::{BufRead, BufReader};
use std::path::Path;

use chrono::{NaiveDate, NaiveDateTime};
use regex::Regex;

/// 32.0.16.2101 -> 621.01
pub fn marketing(windows_version: &str) -> String {
    let parts: Vec<&str> = windows_version.split('.').collect();
    if parts.len() == 4 {
        let digits = format!("{}{:0>4}", parts[2].chars().last().unwrap_or('0'), parts[3]);
        if digits.len() == 5 {
            return format!("{}.{}", &digits[..3], &digits[3..]);
        }
    }
    windows_version.to_string()
}

/// (install time, version) for every display-device install of an NVIDIA GPU found in the log lines.
pub fn parse<I: IntoIterator<Item = String>>(lines: I) -> Vec<(NaiveDateTime, String)> {
    let start = Regex::new(r">>>\s+Section start (\d{4})/(\d\d)/(\d\d) (\d\d):(\d\d):(\d\d)").unwrap();
    let version = Regex::new(r"Driver Version\s*[:=-]\s*\d\d/\d\d/\d{4},(\d+\.\d+\.\d+\.\d+)").unwrap();
    let (mut found, mut title, mut time): (Vec<_>, String, Option<NaiveDateTime>) = (Vec::new(), String::new(), None);
    for line in lines {
        if line.starts_with(">>>  [") {
            title = line.to_lowercase();
            time = None;
            continue;
        }
        if let Some(m) = start.captures(&line) {
            let n: Vec<u32> = (1..=6).map(|i| m[i].parse().unwrap_or(0)).collect();
            time = NaiveDate::from_ymd_opt(n[0] as i32, n[1], n[2]).and_then(|d| d.and_hms_opt(n[3], n[4], n[5]));
            continue;
        }
        if let (Some(t), true) = (time, title.contains("device install") && title.contains("pci\\ven_10de")) {
            if let Some(v) = version.captures(&line) {
                if matches!(v[1].split('.').next(), Some("31") | Some("32")) { // not the Windows basic display driver
                    found.push((t, marketing(&v[1])));
                    time = None; // the first version in the section is the one being installed
                }
            }
        }
    }
    found
}

/// Install history, oldest first, without repeats of the same version.
pub fn history(inf_dir: &Path) -> Vec<(NaiveDateTime, String)> {
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(inf_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.starts_with("setupapi.dev") && name.ends_with(".log") {
                if let Ok(file) = std::fs::File::open(entry.path()) {
                    // lines are decoded leniently: the log is not always valid UTF-8
                    found.extend(parse(BufReader::new(file).split(b'\n').map_while(Result::ok).map(|l| String::from_utf8_lossy(&l).trim_end_matches('\r').to_string())));
                }
            }
        }
    }
    found.sort();
    let mut out: Vec<(NaiveDateTime, String)> = Vec::new();
    for (t, v) in found {
        if out.last().is_none_or(|l| l.1 != v) {
            out.push((t, v));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marketing_version() {
        assert_eq!(marketing("32.0.16.2101"), "621.01");
        assert_eq!(marketing("32.0.19.0010"), "900.10");
        assert_eq!(marketing("nonsense"), "nonsense");
    }

    #[test]
    fn reads_display_installs_only() {
        let lines = [r">>>  [Device Install (DiInstallDevice) - PCI\VEN_10DE&DEV_2C05]", ">>>  Section start 2025/10/30 21:13:45.420",
            "     inf:      Driver Version: 10/19/2026,32.0.19.0010",
            r">>>  [Device Install (DiInstallDevice) - HDAUDIO\FUNC_01&VEN_10DE]", ">>>  Section start 2025/10/30 21:14:00.000",
            "     inf:      Driver Version: 04/08/2026,1.4.5.7"].map(String::from);
        let got = parse(lines);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, "900.10");
        assert_eq!(got[0].0.to_string(), "2025-10-30 21:13:45");
    }
}

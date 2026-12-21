//! A plain-text report, written only when the user clicks SAVE REPORT. It stays on this PC, in Documents.
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::findings::Finding;
use crate::scan::Section;
use crate::session::Stats;

pub struct Input<'a> {
    pub when: String,
    pub note: &'a str,
    pub scan_done: bool,
    pub sections: &'a [Section],
    pub session: Option<Stats>,
    pub playing: bool,
    pub findings: &'a [Finding],
    pub intentional: &'a BTreeSet<String>,
}

pub fn build(r: &Input) -> String {
    let mut out = vec!["FRAMEPULSE REPORT".to_string(), format!("Saved: {}", r.when)];
    if !r.note.is_empty() {
        out.push(format!("Note: {}", r.note));
    }

    // The session comes first: it is what gets compared between two reports.
    out.push("\n== SESSION ==".into());
    match &r.session {
        None => out.push("No game session recorded.".into()),
        Some(st) => {
            let mut st = st.clone();
            st.settle();
            let state = if r.playing { "still running" } else { "finished" };
            out.push(format!("{}  |  {}:{:02}  |  {state}", st.name, st.seconds / 60, st.seconds % 60));
            if st.refresh_hz > 0 {
                out.push(format!("Screen: {} Hz", st.refresh_hz));
            }
            out.push(st.summary());
            out.push(st.frame_line().unwrap_or_else(|| "Frame timing: not measured".into()));
            let lines = st.timeline(r.playing);
            out.push(format!("\nTIMELINE ({} caught)", lines.len()));
            out.extend(lines.iter().map(|(at, text, _)| format!("{}:{:02}  {text}", at / 60, at % 60)));
        }
    }

    out.push("\n== FINDINGS ==".into());
    if !r.scan_done {
        out.push("The hardware scan had not finished, so this list is incomplete.".into());
    }
    for f in r.findings {
        let marked = if r.intentional.contains(&f.key()) { "  (marked as intentional)" } else { "" };
        out.push(format!("[{}] {}{marked}", f.severity.label(), f.title));
        if !f.what.is_empty() {
            out.push(format!("    {}", f.what.replace('\n', "\n    ")));
        }
        out.extend(f.steps.iter().enumerate().map(|(i, s)| format!("    {}. {s}", i + 1)));
    }

    out.push("\n== THIS PC ==".into());
    for s in r.sections {
        out.push(format!("\n{}", s.title));
        out.extend(s.rows.iter().map(|(label, value)| format!("  {label}: {value}")));
    }
    out.push(String::new());
    out.join("\n").replace('\n', "\r\n")
}

/// Never overwrites an earlier report.
fn save_in(dir: &Path, text: &str, stamp: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("framepulse-{stamp}.txt"));
    std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?.write_all(text.as_bytes())?;
    Ok(path)
}

pub fn save(text: &str, stamp: &str) -> std::io::Result<PathBuf> {
    let home = std::env::var_os("USERPROFILE").ok_or_else(|| std::io::Error::other("no user folder found"))?;
    save_in(&PathBuf::from(home).join("Documents").join("FramePulse Reports"), text, stamp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::Severity::Warning;
    use crate::session::Event;

    #[test]
    fn report_holds_the_note_session_findings_and_hardware() {
        let mut st = Stats::new("Game.exe");
        st.events.push(Event { what: 0, at: 65, secs: 4 });
        let sections = [Section { title: "GPU".into(), tag: String::new(), rows: vec![("LINK".into(), "Gen 5 x16".into())] }];
        let findings = [Finding::new("x", Warning, "Session", "Something").steps(&["Do this."])];
        let marked: BTreeSet<String> = [findings[0].key()].into();
        let text = build(&Input { when: "now".into(), note: "cap 141", scan_done: true, sections: &sections,
            session: Some(st), playing: false, findings: &findings, intentional: &marked });
        for part in ["Note: cap 141", "Game.exe", "1:05  GPU SLOWED DOWN FOR HEAT  |  4 s", "[WARNING] Something  (marked as intentional)",
                     "1. Do this.", "LINK: Gen 5 x16"] {
            assert!(text.contains(part), "{part}\n{text}");
        }
    }

    #[test]
    fn an_earlier_report_is_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("framepulse-report-test-{}", std::process::id()));
        let path = save_in(&dir, "first", "stamp").unwrap();
        assert!(save_in(&dir, "second", "stamp").is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "first");
        let _ = std::fs::remove_dir_all(dir);
    }
}

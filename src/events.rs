//! Crash and hardware-error history from the Windows event logs (read-only, last N days).
//! Uses the Windows Event Log API directly; the System and Application logs do not need administrator rights.
use chrono::{DateTime, Local, NaiveDateTime};
use regex::Regex;
use windows::Win32::System::EventLog::{EVT_HANDLE, EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection,
    EvtRender, EvtRenderEventXml};
use windows::core::HSTRING;

#[derive(Clone, Debug, Default)]
pub struct Event {
    pub provider: String,
    pub id: u32,
    pub time: NaiveDateTime, // local time
    pub bugcheck: Option<u32>,
    pub button: bool, // Kernel-Power 41: the power button was held
    pub app: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Events {
    pub days: i64,
    pub failed: Vec<String>, // logs that could not be read (access denied)
    pub list: Vec<Event>,
}

/// (channel, provider, event ids)
const QUERIES: [(&str, &str, &[u32]); 14] = [
    ("System", "Microsoft-Windows-WHEA-Logger", &[1, 17, 18, 19, 20, 46, 47]),
    ("System", "Microsoft-Windows-Kernel-Power", &[41]),
    ("System", "Microsoft-Windows-WER-SystemErrorReporting", &[1001]),
    ("System", "nvlddmkm", &[13, 14, 153]),
    ("System", "Display", &[4101]),
    ("System", "disk", &[7, 11, 51, 153, 157]),
    ("System", "stornvme", &[11, 129]),
    ("System", "storahci", &[129]),
    ("System", "Ntfs", &[55]),
    ("System", "Microsoft-Windows-Ntfs", &[55, 140]),
    ("System", "Microsoft-Windows-Resource-Exhaustion-Detector", &[2004]),
    ("System", "Microsoft-Windows-MemoryDiagnostics-Results", &[1101, 1102, 1201, 1202]),
    ("Application", "Application Error", &[1000]),
    ("Application", "Application Hang", &[1002]),
];

const ACCESS_DENIED: i32 = 0x8007_0005u32 as i32;

fn render(event: EVT_HANDLE) -> Option<String> {
    let (mut used, mut props) = (0u32, 0u32);
    unsafe {
        let _ = EvtRender(None, event, EvtRenderEventXml.0 as u32, 0, None, &mut used, &mut props); // reports the size needed
        let mut buf = vec![0u16; used as usize / 2 + 1];
        EvtRender(None, event, EvtRenderEventXml.0 as u32, (buf.len() * 2) as u32, Some(buf.as_mut_ptr() as *mut _), &mut used, &mut props).ok()?;
        Some(String::from_utf16_lossy(&buf[..(used as usize / 2).saturating_sub(1)]))
    }
}

/// Events as XML, newest first. Err(true) means access denied.
pub fn run_query(channel: &str, xpath: &str, max: usize) -> Result<Vec<String>, bool> {
    let flags = (EvtQueryChannelPath.0 | EvtQueryReverseDirection.0) as u32;
    let query = unsafe { EvtQuery(None, &HSTRING::from(channel), &HSTRING::from(xpath), flags) }
        .map_err(|e| e.code().0 == ACCESS_DENIED)?;
    let mut out = Vec::new();
    'outer: loop {
        let mut handles = [0isize; 32];
        let mut got = 0u32;
        if unsafe { EvtNext(query, &mut handles, 1000, 0, &mut got) }.is_err() || got == 0 {
            break;
        }
        for &h in &handles[..got as usize] {
            let event = EVT_HANDLE(h);
            if let Some(xml) = render(event) {
                out.push(xml);
            }
            let _ = unsafe { EvtClose(event) };
            if out.len() >= max {
                break 'outer;
            }
        }
    }
    let _ = unsafe { EvtClose(query) };
    Ok(out)
}

fn data_value(xml: &str, name: &str) -> Option<String> {
    Regex::new(&format!(r"<Data Name='{name}'>([^<]*)</Data>")).ok()?.captures(xml).map(|c| c[1].to_string())
}

pub fn parse_event(xml: &str) -> Option<Event> {
    let provider = Regex::new(r"<Provider Name='([^']+)'").unwrap().captures(xml)?[1].to_string();
    let id = Regex::new(r"<EventID[^>]*>(\d+)</EventID>").unwrap().captures(xml)?[1].parse().ok()?;
    let stamp = Regex::new(r"SystemTime='([^']+)'").unwrap().captures(xml)?[1].to_string();
    let time = DateTime::parse_from_rfc3339(&stamp).ok()?.with_timezone(&Local).naive_local();
    let bugcheck = (id == 41 && provider.ends_with("Kernel-Power")).then(|| data_value(xml, "BugcheckCode").and_then(|v| v.parse().ok())).flatten();
    let button = id == 41 && data_value(xml, "PowerButtonTimestamp").is_some_and(|v| v != "0" && !v.is_empty());
    let app = (provider == "Application Error" || provider == "Application Hang")
        .then(|| Regex::new(r"<Data[^>]*>([^<]*)</Data>").unwrap().captures(xml).map(|c| c[1].to_string())).flatten();
    Some(Event { provider, id, time, bugcheck, button, app })
}

pub fn read(days: i64) -> Events {
    let mut result = Events { days, ..Default::default() };
    let window_ms = days * 86_400_000;
    for (channel, provider, ids) in QUERIES {
        let id_filter = ids.iter().map(|i| format!("EventID={i}")).collect::<Vec<_>>().join(" or ");
        let xpath = format!("*[System[Provider[@Name='{provider}'] and ({id_filter}) and TimeCreated[timediff(@SystemTime) <= {window_ms}]]]");
        match run_query(channel, &xpath, 300) {
            Ok(xmls) => result.list.extend(xmls.iter().filter_map(|x| parse_event(x))),
            Err(true) => result.failed.push(provider.to_string()),
            Err(false) => {} // "no events" and "provider not registered" are clean results
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-Kernel-Power' Guid='{x}'/><EventID>41</EventID><TimeCreated SystemTime='2026-12-18T04:12:33.1234567Z'/></System><EventData><Data Name='BugcheckCode'>292</Data><Data Name='PowerButtonTimestamp'>0</Data></EventData></Event>";

    #[test]
    fn parses_a_kernel_power_event() {
        let e = parse_event(SAMPLE).expect("event");
        assert_eq!((e.provider.as_str(), e.id, e.bugcheck, e.button), ("Microsoft-Windows-Kernel-Power", 41, Some(292), false));
    }

    #[test]
    fn parses_an_application_hang() {
        let xml = "<Event><System><Provider Name='Application Hang'/><EventID Qualifiers='0'>1002</EventID><TimeCreated SystemTime='2026-12-18T04:12:33.0Z'/></System><EventData><Data>Game.exe</Data><Data>1.0</Data></EventData></Event>";
        assert_eq!(parse_event(xml).unwrap().app.as_deref(), Some("Game.exe"));
    }

    #[test]
    fn reading_the_real_log_does_not_fail() {
        let events = read(30);
        assert!(events.failed.len() < QUERIES.len(), "every log refused access");
    }
}

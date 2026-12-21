//! Bundled hardware knowledge: chip limits, memory speeds and known issues. Matching happens on this PC only.
use std::sync::OnceLock;

use regex::{Regex, RegexBuilder};
use serde_json::Value;

use crate::findings::{EXACT, FAMILY, GENERIC};
use crate::scan::Inventory;

const LAPTOP_CHASSIS: [u32; 8] = [8, 9, 10, 11, 14, 30, 31, 32];

pub fn db() -> &'static Value {
    static DB: OnceLock<Value> = OnceLock::new();
    DB.get_or_init(|| serde_json::from_str(include_str!("../assets/data/hardware_baselines.json")).unwrap_or(Value::Null))
}

fn re(pattern: &str) -> Option<Regex> {
    RegexBuilder::new(pattern).case_insensitive(true).build().ok()
}

pub fn is_laptop(inv: &Inventory) -> bool {
    inv.has_battery && inv.chassis.iter().any(|c| LAPTOP_CHASSIS.contains(c))
}

fn first<'a>(entries: &'a Value, name: &str) -> Option<&'a Value> {
    entries.as_array()?.iter().find(|e| e["match"].as_str().and_then(re).is_some_and(|r| r.is_match(name)))
}

fn model_key<'a>(name: &str, models: &'a Value) -> Option<&'a Value> {
    let map = models.as_object()?;
    for token in name.split(|c: char| c.is_whitespace() || c == '-') {
        let alt = token.strip_suffix("KF").map(|t| format!("{t}K"));
        for key in std::iter::once(token).chain(alt.as_deref()) {
            if let Some(v) = map.get(key) {
                return Some(v);
            }
        }
    }
    None
}

pub struct CpuSpec {
    pub tjmax: u32,
    pub source: String,
    pub boost_ghz: Option<f64>,
    pub mobile: bool,
    pub power_note: Option<String>,
}

pub fn cpu_spec(name: &str, laptop: bool) -> CpuSpec {
    let db = db();
    let family = first(&db["cpus"], name);
    let model = model_key(name, &db["cpu_models"]);
    let mobile = laptop || re(r"\d{3,5}(U|H|HS|HX|HK|V)\b").is_some_and(|r| r.is_match(name));
    let model_tj = model.and_then(|m| m["tjmax"].as_u64()).map(|v| v as u32);
    let (tjmax, source) = match (model_tj, family) {
        (Some(t), _) if !mobile => (t, EXACT.to_string()),
        (_, Some(f)) => {
            let key = if mobile { "tjmax_laptop" } else { "tjmax_desktop" };
            (f[key].as_u64().unwrap_or(95) as u32, FAMILY.to_string())
        }
        _ => (if name.to_lowercase().contains("intel") { 100 } else { 95 }, GENERIC.to_string()),
    };
    let source = model.and_then(|m| m["source"].as_str()).or(family.and_then(|f| f["source"].as_str()))
        .map(String::from).unwrap_or(source);
    CpuSpec {
        tjmax, source, mobile,
        boost_ghz: model.and_then(|m| m["boost_ghz"].as_f64()),
        power_note: if mobile { None } else { family.and_then(|f| f["power_note"].as_str()).map(String::from) },
    }
}

pub struct GpuSpec {
    pub temp_limit: u32,
    pub vram_gb: Option<String>,
    pub psu_w: Option<u32>,
    pub pcie: Option<String>,
    pub source: String,
}

pub fn gpu_spec(name: &str, laptop: bool) -> GpuSpec {
    let mobile = laptop || re(r"laptop|mobile|\bRX\s*\d{4}[MS]\b").is_some_and(|r| r.is_match(name));
    match first(&db()["gpus"], name) {
        None => GpuSpec { temp_limit: 90, vram_gb: None, psu_w: None, pcie: None, source: GENERIC.into() },
        Some(e) => GpuSpec {
            temp_limit: e[if mobile { "temp_limit_laptop" } else { "temp_limit" }].as_u64().unwrap_or(90) as u32,
            vram_gb: e["vram_gb"].as_str().map(String::from).or(e["vram_gb"].as_u64().map(|v| v.to_string())),
            psu_w: if mobile { None } else { e["psu_w"].as_u64().map(|v| v as u32) },
            pcie: e["pcie"].as_str().map(String::from),
            source: e["source"].as_str().map(String::from).unwrap_or_else(|| (if mobile { FAMILY } else { EXACT }).into()),
        },
    }
}

/// Key into the memory table ("am5", "am4", ...), or None for laptops.
pub fn platform(cpu_name: &str, mem_type: &str, mobile: bool) -> Option<&'static str> {
    if mobile {
        return None;
    }
    if re(r"Ryzen [3579] (PRO )?[789]\d{3}").is_some_and(|r| r.is_match(cpu_name)) {
        return Some("am5");
    }
    if cpu_name.contains("Ryzen") {
        return Some("am4");
    }
    if cpu_name.contains("Intel") {
        return match mem_type { "DDR4" => Some("intel_ddr4"), "DDR5" => Some("intel_ddr5"), _ => None };
    }
    None
}

/// Known issues whose conditions all match this PC.
pub fn matching_issues(inv: &Inventory, gpu_name: &str) -> Vec<&'static Value> {
    let board = format!("{} {}", inv.board_maker, inv.board_product);
    let laptop = is_laptop(inv);
    let mut out = Vec::new();
    for issue in db()["known_issues"].as_array().into_iter().flatten() {
        let Some(when) = issue["when"].as_object().filter(|w| !w.is_empty()) else { continue };
        if issue["desktop_only"].as_bool() == Some(true) && laptop {
            continue;
        }
        let mut checks = Vec::new();
        for (key, text) in [("cpu", inv.cpu_name.as_str()), ("gpu", gpu_name), ("board", board.as_str())] {
            if let Some(p) = when.get(key).and_then(Value::as_str) {
                checks.push(re(p).is_some_and(|r| r.is_match(text)));
            }
        }
        if let Some(min) = when.get("os_build_min").and_then(Value::as_u64) {
            checks.push(inv.os_build.is_some_and(|b| b as u64 >= min));
        }
        if let Some(max) = when.get("os_build_max").and_then(Value::as_u64) {
            checks.push(inv.os_build.is_some_and(|b| b as u64 <= max));
        }
        if when.contains_key("service") {
            checks.push(false); // anti-cheat services are not scanned yet
        }
        if !checks.is_empty() && checks.iter().all(|c| *c) {
            out.push(issue);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pattern shipped in the database must compile with Rust's regex engine (no look-around etc.).
    #[test]
    fn all_database_patterns_compile() {
        let db = db();
        assert!(!db.is_null(), "database did not parse");
        let mut patterns: Vec<String> = Vec::new();
        for list in ["cpus", "gpus"] {
            patterns.extend(db[list].as_array().unwrap().iter().filter_map(|e| e["match"].as_str().map(String::from)));
        }
        for issue in db["known_issues"].as_array().unwrap() {
            for key in ["cpu", "gpu", "board"] {
                if let Some(p) = issue["when"][key].as_str() {
                    patterns.push(p.into());
                }
            }
        }
        for p in db["gpu_driver_issues"].as_array().unwrap_or(&vec![]) {
            for key in ["gpu", "match"] {
                if let Some(s) = p[key].as_str() {
                    patterns.push(s.into());
                }
            }
        }
        for p in &patterns {
            assert!(re(p).is_some(), "pattern does not compile: {p}");
        }
    }

    #[test]
    fn platform_detection() {
        assert_eq!(platform("AMD Ryzen 5 9600X 6-Core Processor", "DDR5", false), Some("am5"));
        assert_eq!(platform("AMD Ryzen 7 5800X3D", "DDR4", false), Some("am4"));
        assert_eq!(platform("Intel(R) Core(TM) i7-12700K", "DDR5", false), Some("intel_ddr5"));
        assert_eq!(platform("AMD Ryzen 5 9600X", "DDR5", true), None);
    }
}

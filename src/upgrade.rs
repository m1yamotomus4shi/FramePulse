//! Upgrade suggestions: a dated parts list (assets/data/parts.json, refreshable from the project's GitHub) matched
//! against this PC. Matching and ranking happen here; nothing about the PC is sent anywhere. Scores are relative
//! gaming performance from published benchmarks, so an expected frame rate is a best case, not a promise.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

use serde::Deserialize;

use crate::session::Stats;

const BUNDLED: &str = include_str!("../assets/data/parts.json");
const REMOTE: &str = "https://raw.githubusercontent.com/m1yamotomus4shi/FramePulse/main/assets/data/parts.json";
/// A part must be at least this much faster to be worth paying for.
const MIN_GAIN: f64 = 1.10;
/// Daily US graphics card listings published by TechFuel HQ under CC BY 4.0, so the screen must credit it.
const PRICES: &str = "https://techfuelhq.com/data/gpu-price-observations.csv";
const RAM_PRICES: &str = "https://techfuelhq.com/data/ram-price-observations.csv";
pub const PRICES_CREDIT: &str = "https://techfuelhq.com/data/gpu-price-index/";
/// A listing not seen for this many days before the feed's newest day is treated as gone.
const FRESH_DAYS: i64 = 7;
const BOARDS_PER_CHIP: usize = 4;

#[derive(Clone, Debug, Deserialize)]
pub struct Model {
    pub name: String,
    pub usd: f64,
    pub store: String,
    pub seen: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Gpu {
    pub chip: String,
    pub score: [f64; 3], // 1080p, 1440p, 4K
    pub vram: u32,
    #[serde(default)]
    pub watts: u32,
    #[serde(default)]
    pub psu: u32,
    pub usd: Option<f64>, // only for chips with no named board
    pub seen: Option<String>,
    #[serde(default)]
    pub models: Vec<Model>,
}

impl Gpu {
    /// Cheapest listed board, or the chip's tracked price. None: not on sale, only known as "what you may own".
    pub fn price(&self) -> Option<f64> {
        self.models.iter().map(|m| m.usd).reduce(f64::min).or(self.usd)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Cpu {
    pub model: String,
    pub score: f64,
    pub socket: String,
    pub usd: Option<f64>,
    pub seen: Option<String>,
    #[serde(default)]
    pub estimated: bool,
}

impl Cpu {
    /// The retail name, e.g. "Ryzen 7 9800X3D" or "Core Ultra 7 265K".
    pub fn full_name(&self) -> String {
        let m = self.model.as_str();
        if self.socket.starts_with("AM") {
            let tier = match m.get(1..2) { Some("9") => 9, Some("6") => 5, _ => 7 };
            format!("Ryzen {tier} {m}")
        } else if self.socket == "LGA1851" {
            format!("Core Ultra {} {m}", match m.get(..2) { Some("28") => 9, Some("27" | "26") => 7, _ => 5 })
        } else {
            format!("Core i{}-{m}", match m.get(2..3) { Some("9") => 9, Some("7") => 7, _ => 5 })
        }
    }
}

/// Published average frame rates of one game at one preset and resolution, from one outlet's test PC.
#[derive(Clone, Debug, Deserialize)]
pub struct Table {
    pub game: String,
    pub preset: String,
    pub res: usize, // 0 1080p, 1 1440p, 2 4K
    pub outlet: String,
    pub url: String,
    pub cpu: String,
    pub date: String,
    pub fps: Vec<(String, f64)>, // chip as in the list, with memory size where two exist
}

#[derive(Clone, Debug, Deserialize)]
pub struct Psu {
    pub brand: String,
    pub model: String,
    pub watts: u32,
    pub rating: String,
    pub url: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Board {
    pub name: String,
    pub socket: String,
    pub chipset: String,
    pub usd: Option<f64>,
    pub seen: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Ram {
    pub name: String,
    pub gb: u32,
    pub usd: f64,
    pub store: String,
    pub seen: String,
}

impl Ram {
    /// The speed in the product name, e.g. "DDR5-6000".
    pub fn speed(&self) -> Option<u32> {
        self.name.split("DDR5-").nth(1)?.split_whitespace().next()?.parse().ok()
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Catalog {
    pub schema: u32,
    pub as_of: String,
    pub gpus: Vec<Gpu>,
    pub cpus: Vec<Cpu>,
    #[serde(default)]
    pub tables: Vec<Table>,
    /// Games people can pick that have no published figures here.
    #[serde(default)]
    pub games: Vec<String>,
    #[serde(default)]
    pub psus: Vec<Psu>,
    #[serde(default)]
    pub boards: Vec<Board>,
    #[serde(default)]
    pub ram: Vec<Ram>,
}

impl Catalog {
    /// Game names, those with figures first: (name, has figures).
    pub fn game_list(&self) -> Vec<(&str, bool)> {
        let mut out: Vec<(&str, bool)> = Vec::new();
        for t in &self.tables {
            if !out.iter().any(|(n, _)| *n == t.game) {
                out.push((&t.game, true));
            }
        }
        out.sort();
        let mut rest: Vec<(&str, bool)> = self.games.iter().filter(|g| !out.iter().any(|(n, _)| n == g)).map(|g| (g.as_str(), false)).collect();
        rest.sort();
        out.extend(rest);
        out
    }

    /// The published frame rate of one card in a table.
    pub fn table_fps(&self, table: &Table, gpu: &Gpu) -> Option<f64> {
        table.fps.iter().find(|(chip, _)| {
            let vram = chip.strip_suffix("GB").and_then(|c| c.rsplit(' ').next()).and_then(|v| v.parse().ok());
            find_gpu(&self.gpus, chip, vram).is_some_and(|g| g.chip == gpu.chip && g.vram == gpu.vram)
        }).map(|(_, fps)| *fps)
    }
}

/// A list that does not make sense is refused whole.
pub fn parse(text: &str) -> Option<Catalog> {
    let c: Catalog = serde_json::from_str(text).ok()?;
    let good = |v: f64| v.is_finite() && v > 0.0;
    let ok = c.schema == 1 && !c.gpus.is_empty() && !c.cpus.is_empty()
        && c.gpus.iter().all(|g| g.score.iter().all(|s| good(*s)) && g.price().is_none_or(good))
        && c.cpus.iter().all(|p| good(p.score) && p.usd.is_none_or(good));
    ok.then_some(c)
}

fn cache_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("FramePulse").join("parts.json"))
}

/// The newer of the list shipped with the app and one downloaded earlier.
pub fn load() -> Catalog {
    let bundled = parse(BUNDLED).expect("the bundled parts list is tested");
    match cache_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| parse(&t)) {
        Some(c) if c.as_of > bundled.as_of => c,
        _ => bundled,
    }
}

#[derive(Default)]
pub struct Refresh {
    pub busy: bool,
    pub note: String,
    pub list: Option<Catalog>,
}

/// Rows of a comma-separated file; quoted fields may hold commas, quotes and line breaks.
fn csv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => field.push(chars.next().unwrap()),
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            '\r' if !quoted => {}
            _ => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Replaces the listed boards and prices of every chip the feed currently has; other chips keep what the list says.
/// Returns how many chips were priced and the feed's newest day, or None if the file is not what was expected.
pub fn apply_prices(list: &mut Catalog, text: &str) -> Option<(usize, String)> {
    let rows = csv(text);
    let head = rows.first()?;
    let column = |name: &str| head.iter().position(|h| h == name);
    let (day, label, vram, title, seller, price) = (column("capture_date_utc")?, column("product_label")?,
        column("vram_gb")?, column("title")?, column("seller")?, column("price_usd")?);
    let date = |t: &str| chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d").ok();
    let newest = rows.iter().skip(1).filter_map(|r| date(r.get(day)?)).max()?;
    // The latest sighting of each board at each store.
    let mut seen: std::collections::BTreeMap<(usize, String, String), (chrono::NaiveDate, f64)> = Default::default();
    for r in rows.iter().skip(1).filter(|r| r.len() == head.len()) {
        let (Some(when), Ok(usd)) = (date(&r[day]), r[price].parse::<f64>()) else { continue };
        if (newest - when).num_days() > FRESH_DAYS || !(50.0..50_000.0).contains(&usd) {
            continue;
        }
        let Some(chip) = find_gpu(&list.gpus, &r[label], r[vram].parse().ok()).map(|g| (g.chip.clone(), g.vram)) else { continue };
        let index = list.gpus.iter().position(|g| (g.chip.clone(), g.vram) == chip)?;
        let key = (index, r[title].chars().take(90).collect(), r[seller].clone());
        let entry = seen.entry(key).or_insert((when, usd));
        if when >= entry.0 {
            *entry = (when, usd);
        }
    }
    let mut boards: std::collections::BTreeMap<usize, Vec<Model>> = Default::default();
    for ((index, name, store), (when, usd)) in seen {
        boards.entry(index).or_default().push(Model { name, usd, store, seen: when.to_string() });
    }
    let priced = boards.len();
    for (index, mut models) in boards {
        models.sort_by(|a, b| a.usd.total_cmp(&b.usd));
        models.truncate(BOARDS_PER_CHIP);
        (list.gpus[index].models, list.gpus[index].usd) = (models, None);
    }
    (priced > 0).then(|| (priced, newest.to_string()))
}

/// Replaces the memory kits with the cheapest current listing of each product in the feed.
pub fn apply_ram(list: &mut Catalog, text: &str) -> Option<String> {
    let rows = csv(text);
    let head = rows.first()?;
    let column = |name: &str| head.iter().position(|h| h == name);
    let (day, label, gb, seller, price) = (column("capture_date_utc")?, column("product_label")?,
        column("kit_capacity_gb")?, column("seller")?, column("price_usd")?);
    let date = |t: &str| chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d").ok();
    let newest = rows.iter().skip(1).filter_map(|r| date(r.get(day)?)).max()?;
    let mut latest: std::collections::BTreeMap<(String, String), (chrono::NaiveDate, Ram)> = Default::default();
    for r in rows.iter().skip(1).filter(|r| r.len() == head.len()) {
        let (Some(when), Ok(usd), Ok(size)) = (date(&r[day]), r[price].parse::<f64>(), r[gb].parse::<u32>()) else { continue };
        if (newest - when).num_days() > FRESH_DAYS || !(20.0..20_000.0).contains(&usd) {
            continue;
        }
        let kit = Ram { name: r[label].clone(), gb: size, usd, store: r[seller].clone(), seen: when.to_string() };
        let entry = latest.entry((r[label].clone(), r[seller].clone())).or_insert((when, kit.clone()));
        if when >= entry.0 {
            *entry = (when, kit);
        }
    }
    let mut cheapest: std::collections::BTreeMap<String, Ram> = Default::default();
    for (_, kit) in latest.into_values() {
        if cheapest.get(&kit.name).is_none_or(|k| kit.usd < k.usd) {
            cheapest.insert(kit.name.clone(), kit);
        }
    }
    if cheapest.is_empty() {
        return None;
    }
    list.ram = cheapest.into_values().collect();
    Some(newest.to_string())
}

/// The newest parts list from the project (if it is newer than `have`), with today's listings on top.
fn latest(have: Catalog) -> (String, Option<Catalog>) {
    let mut list = have;
    let mut changed = false;
    if let Some(text) = crate::update::fetch(REMOTE) {
        if let Some(newer) = parse(&text).filter(|c| c.as_of > list.as_of) {
            if let Some(p) = cache_path() {
                let _ = p.parent().map(std::fs::create_dir_all);
                let _ = std::fs::write(p, &text);
            }
            (list, changed) = (newer, true);
        }
    }
    if crate::update::fetch(RAM_PRICES).and_then(|t| apply_ram(&mut list, &t)).is_some() {
        changed = true;
    }
    let note = match crate::update::fetch(PRICES).and_then(|t| apply_prices(&mut list, &t)) {
        Some((chips, day)) => {
            changed = true;
            format!("LIVE GRAPHICS CARD AND RAM PRICES: {chips} CHIPS, LAST SEEN {day}. OTHER PRICES ARE FROM THE LIST.")
        }
        None => "LIVE PRICES COULD NOT BE READ. SHOWING THE LIST'S PRICES.".to_string(),
    };
    (note, changed.then_some(list))
}

/// Looks prices up online. Runs only when the user clicks the button, and sends nothing about this PC.
pub fn refresh(handle: &Arc<Mutex<Refresh>>, have: Catalog, wake: impl Fn() + Send + 'static) {
    {
        let mut r = handle.lock().unwrap();
        if r.busy {
            return;
        }
        (r.busy, r.note) = (true, "LOOKING UP TODAY'S PRICES...".into());
    }
    let out = handle.clone();
    thread::spawn(move || {
        let (note, list) = latest(have);
        let mut r = out.lock().unwrap();
        (r.busy, r.note, r.list) = (false, note, list);
        drop(r);
        wake();
    });
}

/// The listed chip for an adapter name. Laptop chips share names with desktop ones but are slower, so they never match.
pub fn find_gpu<'a>(list: &'a [Gpu], name: &str, vram_gb: Option<f64>) -> Option<&'a Gpu> {
    let lower = name.to_lowercase();
    if lower.contains("laptop") || lower.contains("max-q") {
        return None;
    }
    let cleaned = ["nvidia", "amd", "intel(r)", "intel", "geforce", "radeon", "(tm)", "graphics", "rtx", "gtx"]
        .iter().fold(lower, |s, word| s.replace(word, " "));
    let mut key: Vec<&str> = cleaned.split_whitespace().filter(|w| !w.ends_with("gb")).collect();
    if key.first() == Some(&"rx") {
        key.remove(0);
    }
    let same: Vec<&Gpu> = list.iter().filter(|g| {
        let chip = g.chip.to_lowercase();
        chip.split_whitespace().filter(|w| *w != "rx").eq(key.iter().copied())
    }).collect();
    match vram_gb {
        // Cards sold with two memory sizes are told apart by it; a size the list does not have is not guessed.
        Some(v) => same.into_iter().find(|g| (g.vram as f64 - v).abs() < 1.5),
        None => same.first().copied(),
    }
}

pub fn find_cpu<'a>(list: &'a [Cpu], name: &str) -> Option<&'a Cpu> {
    let words: Vec<String> = name.split(|c: char| c.is_whitespace() || c == '-')
        .map(|w| w.strip_suffix("KF").map(|t| format!("{t}K")).unwrap_or_else(|| w.to_string())).collect();
    list.iter().find(|c| {
        let parts: Vec<&str> = c.model.split(' ').collect();
        // "225" alone would be too loose without the Ultra in front of it.
        (c.model != "225" || name.contains("Ultra"))
            && words.windows(parts.len()).any(|w| w.iter().zip(&parts).all(|(a, b)| a == b))
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Limit {
    Unsure,
    Graphics,
    Processor,
}

/// What a recorded session showed, with the same thresholds as the session verdicts.
pub fn measured_limit(st: &Stats) -> Limit {
    if !st.ready() {
        return Limit::Unsure;
    }
    let share = |n: u64| 100.0 * n as f64 / st.judged as f64;
    if share(st.gpu_bound) >= 50.0 { Limit::Graphics } else if share(st.cpu_bound) >= 25.0 { Limit::Processor } else { Limit::Unsure }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub index: usize, // into the catalog's gpus or cpus
    pub price: f64,
    pub ratio: f64, // times faster than the current part
    /// (current, this part) frame rates when both were measured in the chosen game.
    pub measured: Option<(f64, f64)>,
}

/// Faster parts within budget, most performance gained per dollar first.
fn rank(items: impl Iterator<Item = Pick>, budget: f64) -> Vec<Pick> {
    let mut picks: Vec<Pick> = items.filter(|p| p.ratio >= MIN_GAIN && p.price <= budget).collect();
    let value = |p: &Pick| (p.ratio - 1.0) / p.price;
    picks.sort_by(|a, b| value(b).total_cmp(&value(a)));
    picks
}

/// With a game table, cards it holds together with yours are judged by their measured frame rates there.
pub fn gpu_picks(list: &Catalog, current: &Gpu, res: usize, budget: f64, table: Option<&Table>) -> Vec<Pick> {
    let mine = table.and_then(|t| list.table_fps(t, current));
    rank(list.gpus.iter().enumerate().filter_map(|(index, g)| {
        let price = g.price()?;
        let measured = mine.zip(table.and_then(|t| list.table_fps(t, g)));
        let ratio = measured.map_or(g.score[res] / current.score[res], |(old, new)| new / old);
        Some(Pick { index, price, ratio, measured })
    }), budget)
}

pub fn cpu_picks(list: &Catalog, current: &Cpu, budget: f64) -> Vec<Pick> {
    rank(list.cpus.iter().enumerate().filter_map(|(index, c)| c.usd.map(|price| Pick { index, price, ratio: c.score / current.score, measured: None })), budget)
}

/// FrameScope's editorial estimates of graphics card speed, for cards no benchmark table here covers. They are
/// not measurements, and are only ever compared with each other, never with the measured scores.
const ESTIMATES: &str = include_str!("../assets/data/estimates.tsv");
pub const ESTIMATES_CREDIT: &str = "https://frame-scope.com/en/gpu-hierarchy";

/// The words that tell one chip from another, and the memory size if the name states one.
fn chip_words(name: &str) -> (Vec<String>, Option<u32>) {
    let cleaned = ["nvidia", "amd", "intel(r)", "intel", "geforce", "radeon", "(tm)", "graphics", "series", "rtx", "gtx"]
        .iter().fold(name.to_lowercase(), |s, word| s.replace(word, " "));
    let (mut words, mut gb) = (Vec::new(), None);
    for w in cleaned.split_whitespace() {
        match w.strip_suffix("gb").and_then(|v| v.parse().ok()) {
            Some(v) => gb = Some(v),
            None => words.push(w.to_string()),
        }
    }
    (words, gb)
}

/// The estimate for a card, with the name it was matched to. Two memory sizes are told apart by it.
pub fn estimate(name: &str, vram_gb: Option<f64>) -> Option<(&'static str, f64)> {
    let lower = name.to_lowercase();
    if lower.contains("laptop") || lower.contains("max-q") {
        return None;
    }
    let (words, named) = chip_words(name);
    let vram = vram_gb.or(named.map(f64::from));
    let same: Vec<(&str, f64, Option<u32>)> = ESTIMATES.lines().filter_map(|l| {
        let (chip, index) = l.trim_end().split_once('\t')?;
        let (chip_key, gb) = chip_words(chip);
        (chip_key == words).then_some((chip, index.parse().ok()?, gb))
    }).collect();
    let found = match vram {
        Some(v) => same.iter().find(|e| e.2.is_none_or(|g| (f64::from(g) - v).abs() < 1.5)),
        None if same.len() == 1 => same.first(),
        None => None,
    };
    found.map(|e| (e.0, e.1))
}

/// Cards on sale that the same estimates put clearly above the user's.
pub fn estimated_picks(list: &Catalog, mine: f64, budget: f64) -> Vec<Pick> {
    rank(list.gpus.iter().enumerate().filter_map(|(index, g)| {
        let (_, theirs) = estimate(&g.chip, Some(f64::from(g.vram)))?;
        Some(Pick { index, price: g.price()?, ratio: theirs / mine, measured: None })
    }), budget)
}

/// Text for the query part of a web address: everything but letters and digits is escaped.
pub fn encode(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> Catalog {
        parse(BUNDLED).expect("bundled list parses")
    }

    #[test]
    fn adapter_names_match_the_right_chip() {
        let l = list();
        let chip = |n: &str, v: Option<f64>| find_gpu(&l.gpus, n, v).map(|g| (g.chip.as_str(), g.vram));
        assert_eq!(chip("NVIDIA GeForce RTX 5070 Ti", Some(15.9)), Some(("5070 Ti", 16)));
        assert_eq!(chip("NVIDIA GeForce RTX 5070", Some(11.9)), Some(("5070", 12)));
        assert_eq!(chip("NVIDIA GeForce RTX 5060 Ti", Some(8.0)), Some(("5060 Ti", 8)));
        assert_eq!(chip("NVIDIA GeForce RTX 4070 Ti SUPER", Some(16.0)), Some(("4070 Ti Super", 16)));
        assert_eq!(chip("AMD Radeon RX 9070 XT", None), Some(("RX 9070 XT", 16)));
        assert_eq!(chip("Intel(R) Arc(TM) B580 Graphics", None), Some(("Arc B580", 12)));
        assert_eq!(chip("NVIDIA GeForce RTX 4070 Laptop GPU", Some(8.0)), None);
        assert_eq!(chip("NVIDIA GeForce RTX 3060", Some(8.0)), None, "the 8 GB 3060 is a different, slower card");
        assert_eq!(chip("AMD Radeon(TM) Graphics", None), None);
    }

    #[test]
    fn older_cards_get_an_estimate_and_only_the_right_one() {
        assert_eq!(estimate("NVIDIA GeForce GTX 1060 6GB", Some(6.0)), Some(("GTX 1060 6GB", 37.0)));
        assert_eq!(estimate("NVIDIA GeForce GTX 1060 3GB", None), Some(("GTX 1060 3GB", 32.0)));
        assert_eq!(estimate("NVIDIA GeForce GTX 1060", None), None, "which of the two is unknown");
        assert_eq!(estimate("Radeon RX 580 Series", None), Some(("RX 580 8GB", 38.0)));
        assert_eq!(estimate("NVIDIA GeForce GTX 1080", Some(8.0)), Some(("GTX 1080", 65.0)));
        assert_eq!(estimate("NVIDIA GeForce RTX 2070 SUPER", None), Some(("RTX 2070 Super", 90.0)));
        assert_eq!(estimate("NVIDIA GeForce GTX 1060 Laptop GPU", Some(6.0)), None);
        assert!(ESTIMATES.lines().all(|l| l.split_once('\t').is_some_and(|(_, v)| v.trim().parse::<f64>().is_ok())));
        let picks = estimated_picks(&list(), 37.0, 600.0);
        assert!(!picks.is_empty() && picks.iter().all(|p| p.ratio >= MIN_GAIN && p.price <= 600.0 && p.measured.is_none()));
    }

    #[test]
    fn processor_names_match_the_right_model() {
        let l = list();
        let cpu = |n: &str| find_cpu(&l.cpus, n).map(|c| c.model.as_str());
        assert_eq!(cpu("AMD Ryzen 7 9800X3D 8-Core Processor"), Some("9800X3D"));
        assert_eq!(cpu("Intel(R) Core(TM) i7-14700KF"), Some("14700K"));
        assert_eq!(cpu("Intel(R) Core(TM) Ultra 7 270K Plus"), Some("270K Plus"));
        assert_eq!(cpu("AMD Ryzen 5 9600X 6-Core Processor"), Some("9600X"));
        assert_eq!(cpu("AMD Ryzen 5 3600 6-Core Processor"), None);
    }

    #[test]
    fn live_prices_replace_the_listed_boards() {
        let mut l = list();
        let feed = "capture_date_utc,product_label,vram_gb,msrp_source,title,seller,price_usd\n\
            2026-12-30,NVIDIA GeForce RTX 5070 12GB,12,\"a, \"\"quoted\"\"\nnote\",Board A,Newegg,700.00\n\
            2026-12-31,NVIDIA GeForce RTX 5070 12GB,12,x,Board A,Newegg,650.00\n\
            2026-12-31,NVIDIA GeForce RTX 5070 12GB,12,x,Board B,Best Buy,640.00\n\
            2026-11-01,NVIDIA GeForce RTX 5070 12GB,12,x,Gone,Newegg,100.00\n\
            2026-12-31,NVIDIA GeForce RTX 5070 12GB,12,x,Broken,Newegg,free\n";
        assert_eq!(apply_prices(&mut l, feed), Some((1, "2026-12-31".to_string())));
        let g = find_gpu(&l.gpus, "RTX 5070", None).unwrap();
        let boards: Vec<(&str, f64)> = g.models.iter().map(|m| (m.name.as_str(), m.usd)).collect();
        assert_eq!(boards, [("Board B", 640.0), ("Board A", 650.0)]);
        assert!(find_gpu(&l.gpus, "RTX 5080", None).unwrap().price().is_some(), "chips not in the feed keep their price");
        assert_eq!(apply_prices(&mut l, "<html>not found</html>"), None);
    }

    #[test]
    fn game_tables_name_known_cards_and_drive_the_ranking() {
        let l = list();
        for t in &l.tables {
            for (chip, fps) in &t.fps {
                let vram = chip.strip_suffix("GB").and_then(|c| c.rsplit(' ').next()).and_then(|v| v.parse().ok());
                assert!(find_gpu(&l.gpus, chip, vram).is_some() && *fps > 0.0, "{} in {}", chip, t.game);
            }
        }
        let t = l.tables.iter().find(|t| t.game == "Cyberpunk 2077" && t.res == 1 && t.preset == "Ultra").unwrap();
        let mine = find_gpu(&l.gpus, "RTX 5070", None).unwrap();
        assert_eq!(l.table_fps(t, mine), Some(69.3));
        let picks = gpu_picks(&l, mine, 1, 100_000.0, Some(t));
        let five090 = picks.iter().find(|p| l.gpus[p.index].chip == "5090").unwrap();
        assert_eq!(five090.measured, Some((69.3, 135.0)));
        assert!(l.game_list().iter().any(|g| *g == ("Call of Duty: Warzone", false)));
        assert!(l.psus.iter().all(|p| (300..=2000).contains(&p.watts)) && !l.ram.is_empty() && l.ram.iter().all(|r| r.speed().is_some()));
    }

    #[test]
    fn retail_names() {
        let l = list();
        let name = |m: &str| l.cpus.iter().find(|c| c.model == m).unwrap().full_name();
        for (model, full) in [("9850X3D", "Ryzen 7 9850X3D"), ("9950X3D", "Ryzen 9 9950X3D"), ("9600X", "Ryzen 5 9600X"),
            ("5800X3D", "Ryzen 7 5800X3D"), ("14900K", "Core i9-14900K"), ("14400", "Core i5-14400"),
            ("270K Plus", "Core Ultra 7 270K Plus"), ("225", "Core Ultra 5 225"), ("285K", "Core Ultra 9 285K")] {
            assert_eq!(name(model), full);
        }
    }

    #[test]
    fn only_faster_parts_within_budget_best_value_first() {
        let l = list();
        let old = find_gpu(&l.gpus, "RTX 3060", Some(12.0)).unwrap();
        let picks = gpu_picks(&l, old, 1, 1000.0, None);
        assert!(!picks.is_empty());
        assert!(picks.iter().all(|p| p.price <= 1000.0 && l.gpus[p.index].score[1] >= old.score[1] * MIN_GAIN));
        assert!(picks.windows(2).all(|w| (w[0].ratio - 1.0) / w[0].price >= (w[1].ratio - 1.0) / w[1].price));
        let best = find_gpu(&l.gpus, "RTX 5090", None).unwrap();
        assert!(gpu_picks(&l, best, 1, 100_000.0, None).is_empty(), "nothing beats the fastest card");
        assert!(gpu_picks(&l, old, 1, 10.0, None).is_empty());
    }

    #[test]
    fn nonsense_lists_are_refused_and_links_are_escaped() {
        assert!(parse("{}").is_none());
        assert!(parse(&BUNDLED.replacen("\"schema\": 1", "\"schema\": 9", 1)).is_none());
        assert_eq!(encode("a b\"&=?"), "a%20b%22%26%3D%3F");
    }
}

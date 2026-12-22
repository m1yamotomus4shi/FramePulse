//! Part specifications from BuildCores OpenDB (CC BY-NC-SA 4.0). They are read from their own files next to the
//! program, with their own licence, and are not part of the program. Specifications only: no speeds, no prices.
use std::path::PathBuf;
use std::sync::OnceLock;

pub const CREDIT: &str = "https://github.com/buildcores/buildcores-open-db";

pub struct Psu {
    pub name: String,
    pub watts: u32,
    pub rating: String, // empty when the database does not say
}

pub struct GpuModel {
    pub chip: String,
    pub name: String,
    pub vram: Option<u32>,
    pub watts: Option<u32>,
    pub length_mm: Option<u32>,
}

pub struct Cpu {
    pub name: String,
    pub socket: String,
    pub ddr: String,
}

#[derive(Clone)]
pub struct Board {
    pub name: String,
    pub socket: String,
    pub chipset: String,
    pub ddr: String,
    pub max_ram: String,
    pub m2: String,
    pub size: String,
    pub wifi: String,
}

pub struct Ram {
    pub name: String,
    pub ddr: String,
    pub speed: u32,
    pub modules: u32,
    pub gb: u32,
}

#[derive(Default)]
pub struct Db {
    pub psus: Vec<Psu>,
    pub gpus: Vec<GpuModel>,
    pub cpus: Vec<Cpu>,
    pub boards: Vec<Board>,
    pub ram: Vec<Ram>,
}

/// Next to the program, or in the project folder when the program is run from its build folder.
fn folder() -> Option<PathBuf> {
    let beside = std::env::current_exe().ok()?.parent()?.join("opendb");
    if beside.is_dir() {
        return Some(beside);
    }
    // The build folders (target\release, and deeper ones for tests) are inside the project.
    std::env::current_exe().ok()?.ancestors().skip(1).take(8).map(|a| a.join("assets").join("opendb"))
        .find(|p| p.is_dir() && p.ancestors().nth(2).is_some_and(|root| root.join("Cargo.toml").is_file()))
}

fn rows<T>(dir: &std::path::Path, file: &str, columns: usize, make: impl Fn(&[&str]) -> Option<T>) -> Vec<T> {
    let text = std::fs::read_to_string(dir.join(file)).unwrap_or_default();
    text.lines().filter_map(|l| {
        let f: Vec<&str> = l.split('\t').collect();
        (f.len() == columns).then(|| make(&f)).flatten()
    }).collect()
}

/// Loaded on first use. Missing files leave the lists empty; the rest of the app works without them.
pub fn db() -> &'static Db {
    static DB: OnceLock<Db> = OnceLock::new();
    DB.get_or_init(|| {
        let Some(d) = folder() else { return Db::default() };
        let s = |t: &str| t.to_string();
        Db {
            psus: rows(&d, "psu.tsv", 3, |f| Some(Psu { name: s(f[0]), watts: f[1].parse().ok()?, rating: s(f[2]) })),
            gpus: rows(&d, "gpu.tsv", 5, |f| Some(GpuModel { chip: s(f[0]), name: s(f[1]), vram: f[2].parse().ok(), watts: f[3].parse().ok(), length_mm: f[4].parse::<f64>().ok().map(|v| v as u32) })),
            cpus: rows(&d, "cpu.tsv", 3, |f| Some(Cpu { name: s(f[0]), socket: s(f[1]), ddr: s(f[2]) })),
            boards: rows(&d, "board.tsv", 8, |f| Some(Board { name: s(f[0]), socket: s(f[1]), chipset: s(f[2]), ddr: s(f[3]), max_ram: s(f[4]), m2: s(f[5]), size: s(f[6]), wifi: s(f[7]) })),
            ram: rows(&d, "ram.tsv", 5, |f| Some(Ram { name: s(f[0]), ddr: s(f[1]), speed: f[2].parse().ok()?, modules: f[3].parse().ok()?, gb: f[4].parse().ok()? })),
        }
    })
}

/// The processor entry for the name Windows reports, e.g. "AMD Ryzen 5 3600 6-Core Processor".
pub fn find_cpu<'a>(list: &'a [Cpu], windows_name: &str) -> Option<&'a Cpu> {
    let words = |t: &str| -> Vec<String> {
        t.replace("(R)", " ").replace("(TM)", " ").split(|c: char| c.is_whitespace() || c == '-').filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
    };
    let have = words(windows_name);
    // The last word of the database name is the model number; the whole word must be in Windows' name.
    list.iter().find(|c| words(&c.name).last().is_some_and(|model| model.len() >= 3 && have.contains(model)))
}

/// The motherboard entry whose name holds the product name Windows reports. The shortest such name is the plain model.
pub fn find_board<'a>(list: &'a [Board], maker: &str, product: &str) -> Option<&'a Board> {
    let squash = |t: &str| t.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    let wanted = squash(product);
    let brand = maker.split_whitespace().next().unwrap_or("").to_lowercase();
    if wanted.len() < 4 {
        return None;
    }
    list.iter().filter(|b| b.name.to_lowercase().starts_with(&brand) && squash(&b.name).contains(&wanted)).min_by_key(|b| b.name.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_files_load_and_match_old_and_new_parts() {
        let d = db();
        assert!(d.psus.len() > 2500 && d.gpus.len() > 3000 && d.cpus.len() > 500 && d.boards.len() > 2500 && d.ram.len() > 3000,
            "{} {} {} {} {}", d.psus.len(), d.gpus.len(), d.cpus.len(), d.boards.len(), d.ram.len());
        for (name, socket) in [("AMD Ryzen 5 3600 6-Core Processor", "AM4"), ("Intel(R) Core(TM) i7-4790K CPU @ 4.00GHz", "LGA1150"),
            ("Intel(R) Core(TM) i5-8400 CPU @ 2.80GHz", "LGA1151"), ("AMD Ryzen 5 9600X 6-Core Processor", "AM5")] {
            assert_eq!(find_cpu(&d.cpus, name).map(|c| c.socket.as_str()), Some(socket), "{name}");
        }
        let b = find_board(&d.boards, "Gigabyte Technology Co., Ltd.", "B650 GAMING X AX").expect("board found");
        assert_eq!((b.socket.as_str(), b.ddr.as_str()), ("AM5", "DDR5"));
        for ddr in ["DDR3", "DDR4", "DDR5"] {
            assert!(d.ram.iter().any(|r| r.ddr == ddr));
        }
        assert!(d.gpus.iter().any(|g| g.chip == "GeForce GTX 1060"));
    }
}

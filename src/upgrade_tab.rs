//! The UPGRADES tab: asks what the user wants to run better, then lists parts by kind, each comparable with
//! what is in the PC now. Frame rates are shown only where a published test measured them.
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, RichText, vec2};

use crate::session::Stats;
use crate::upgrade::{self, Catalog, Gpu, Limit, Pick, Table};
use crate::{kb, opendb, psu, scan, theme, update, widgets};

const RESOLUTIONS: [&str; 3] = ["1080p", "1440p", "4K"];
const SHOWN: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Gpu,
    Cpu,
    Board,
    Ram,
    Psu,
}

impl Part {
    pub const ALL: [(Part, &'static str); 5] = [(Part::Psu, "PSU"), (Part::Gpu, "GPU"), (Part::Cpu, "CPU"), (Part::Board, "MOTHERBOARD"), (Part::Ram, "RAM")];
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Value,
    Gain,
    Price,
}

/// Choices in reading order: "8 GB" before "16 GB", "800 W" before "1000 W".
fn choices(values: impl Iterator<Item = String>) -> Vec<String> {
    let mut list: Vec<String> = values.filter(|v| !v.is_empty()).collect::<BTreeSet<_>>().into_iter().collect();
    list.sort_by_cached_key(|v| (number_at_start(v), v.clone()));
    list
}

fn number_at_start(text: &str) -> u32 {
    text.split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// A "show only" selector. Returns what is picked, empty for any.
fn filter(ui: &mut egui::Ui, s: &mut State, key: &'static str, label: &str, options: impl Iterator<Item = String>) -> String {
    let options = choices(options);
    let chosen = s.filters.entry(key).or_default();
    line(ui, label, 15.0, theme::muted());
    egui::ComboBox::from_id_salt(key).selected_text(RichText::new(if chosen.is_empty() { "any" } else { chosen.as_str() }).font(theme::hud(16.0)))
        .height(300.0).show_ui(ui, |ui| {
            ui.selectable_value(chosen, String::new(), "any");
            for option in options {
                ui.selectable_value(chosen, option.clone(), option);
            }
        });
    chosen.clone()
}

/// Whether a value passes a selector.
fn is(chosen: &str, value: &str) -> bool {
    chosen.is_empty() || chosen == value
}

/// Maker and video memory selectors for graphics cards; returns the test a card must pass.
fn gpu_filter(ui: &mut egui::Ui, s: &mut State) -> impl Fn(&Gpu) -> bool + use<> {
    let priced: Vec<(String, u32)> = s.catalog.gpus.iter().filter(|g| g.price().is_some()).map(|g| (maker(&g.chip).to_string(), g.vram)).collect();
    let (mut brand, mut memory) = (String::new(), String::new());
    ui.horizontal_wrapped(|ui| {
        brand = filter(ui, s, "gpu_maker", "MAKER", priced.iter().map(|g| g.0.clone()));
        memory = filter(ui, s, "gpu_vram", "VIDEO MEMORY, AT LEAST", priced.iter().map(|g| format!("{} GB", g.1)));
    });
    let least = number_at_start(&memory);
    move |g| is(&brand, maker(&g.chip)) && g.vram >= least
}

fn group_heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(12.0);
    line(ui, format!("== {text} =="), 20.0, theme::ice());
}

fn nothing_matches(ui: &mut egui::Ui) {
    frame(ui, |ui| line(ui, "Nothing matches these selectors. Set one back to \"any\".", 17.0, theme::amber()));
}

/// Puts a list under group headings, keeping its order inside each group. Each item comes with the heading to
/// draw above it, if it starts a group. At most `most` items are kept per group, or in all when not grouped.
fn arrange<T>(mut items: Vec<T>, grouped: bool, group: impl Fn(&T) -> String, most: usize) -> Vec<(Option<String>, T)> {
    if !grouped {
        return items.into_iter().take(most).map(|i| (None, i)).collect();
    }
    items.sort_by_cached_key(|i| group(i));
    let (mut out, mut last, mut count) = (Vec::new(), None, 0);
    for item in items {
        let name = group(&item);
        let new = last.as_ref() != Some(&name);
        count = if new { 1 } else { count + 1 };
        if count <= most {
            out.push((new.then(|| name.clone()), item));
        }
        last = Some(name);
    }
    out
}

fn maker(chip: &str) -> &'static str {
    if chip.starts_with("RX") { "AMD" } else if chip.starts_with("Arc") { "INTEL" } else { "NVIDIA" }
}

/// SORT BY and GROUP BY, with the choices that mean something on this page.
fn toolbar(ui: &mut egui::Ui, s: &mut State, sorts: &[(Sort, &str)], group: &str) {
    if !sorts.iter().any(|(v, _)| *v == s.sort) {
        s.sort = sorts[0].0;
    }
    ui.horizontal_wrapped(|ui| {
        line(ui, "SORT BY", 15.0, theme::muted());
        for (value, label) in sorts {
            choice(ui, &mut s.sort, *value, label);
        }
        ui.add_space(12.0);
        line(ui, "GROUP BY", 15.0, theme::muted());
        choice(ui, &mut s.grouped, false, "NOTHING");
        choice(ui, &mut s.grouped, true, group);
    });
}

/// The PC as scanned, in one place, to read the lists against.
fn your_pc(ui: &mut egui::Ui, pc: &Pc, board: Option<&opendb::Board>, supply: &psu::State) {
    heading(ui, "YOUR PC NOW");
    let cpu = opendb::find_cpu(&opendb::db().cpus, &pc.cpu);
    let vram = pc.vram_gb.map_or(String::new(), |v| format!("  |  {v:.0} GB"));
    let socket = board.map(|b| b.socket.as_str()).or(cpu.map(|c| c.socket.as_str())).map_or(String::new(), |v| format!("  |  {v}"));
    let kind = ddr_name(pc.ddr).unwrap_or("");
    let speed = pc.ram_speed.map_or(String::new(), |v| format!("  |  {v} MT/s"));
    let rows = [
        ("PROCESSOR", format!("{}{}", pc.cpu, cpu.map_or(String::new(), |c| format!("  |  {}", c.socket)))),
        ("GRAPHICS", format!("{}{vram}", pc.gpu)),
        ("MOTHERBOARD", format!("{}{socket}", pc.board)),
        ("MEMORY", format!("{:.0} GB {kind}  |  {} module{}{speed}", pc.ram_gb, pc.modules, if pc.modules == 1 { "" } else { "s" })),
        ("POWER SUPPLY", supply.label().unwrap_or_else(|| "not set: tell FramePulse on the PSU page".into())),
    ];
    frame(ui, |ui| {
        egui::Grid::new("your_pc").num_columns(2).spacing(vec2(20.0, 3.0)).show(ui, |ui| {
            for (name, value) in rows {
                line(ui, name, 14.0, theme::muted());
                line(ui, value, 16.0, theme::text());
                ui.end_row();
            }
        });
    });
}

/// The user's answers. Kept in memory only.
pub struct State {
    pub part: Part,
    catalog: Catalog,
    refresh: Arc<Mutex<upgrade::Refresh>>,
    game: String,
    preset: String,
    game_filter: String,
    fps: String,
    target: String,
    budget: String,
    country: Option<usize>,
    country_filter: String,
    board_filter: String,
    ram_filter: String,
    model_filter: String,
    /// Database board models per chip, found once: the list is redrawn far more often than it changes.
    models: std::collections::HashMap<String, Vec<&'static opendb::GpuModel>>,
    sort: Sort,
    grouped: bool,
    /// What each "show only" selector is set to.
    filters: std::collections::HashMap<&'static str, String>,
    /// The user's board in the database, looked up once.
    my_board: Option<Option<&'static opendb::Board>>,
    res: Option<usize>, // None until the screen is known or the user picks
    limit: Limit,
    compared: BTreeSet<String>, // parts whose comparison is open
}

impl Default for State {
    fn default() -> Self {
        State { part: Part::Gpu, catalog: upgrade::load(), refresh: Default::default(), game: String::new(), preset: String::new(),
                game_filter: String::new(), fps: String::new(), target: String::new(), budget: String::new(), country: None,
                country_filter: String::new(), board_filter: String::new(), ram_filter: String::new(), model_filter: String::new(), models: Default::default(), sort: Sort::Value, grouped: false, filters: Default::default(), my_board: None, res: None, limit: Limit::Unsure, compared: BTreeSet::new() }
    }
}

impl State {
    fn table(&self) -> Option<&Table> {
        let res = self.res.unwrap_or(1);
        let mut here = self.catalog.tables.iter().filter(|t| t.game == self.game && t.res == res);
        let first = here.clone().next();
        here.find(|t| t.preset == self.preset).or(first)
    }

    fn country_name(&self) -> &'static str {
        self.country.map(|i| widgets::countries()[i].name).unwrap_or("")
    }

    fn country_code(&self) -> &'static str {
        self.country.map(|i| widgets::countries()[i].code).unwrap_or("")
    }
}

/// What the scan knows that this tab needs.
struct Pc {
    cpu: String,
    gpu: String,
    board: String,
    board_maker: String,
    board_product: String,
    nvidia: bool,
    adapters: Vec<String>,
    vram_gb: Option<f64>,
    ram_gb: f64,
    modules: usize,
    ram_speed: Option<u32>,
    ddr: u32, // SMBIOS memory type
}

impl Pc {
    fn gpu_entry<'a>(&self, list: &'a Catalog, res: usize) -> Option<&'a Gpu> {
        // The measured NVIDIA card if there is one, otherwise the fastest listed adapter.
        if self.nvidia {
            return upgrade::find_gpu(&list.gpus, &self.gpu, self.vram_gb);
        }
        self.adapters.iter().filter_map(|a| upgrade::find_gpu(&list.gpus, a, None)).max_by(|a, b| a.score[res].total_cmp(&b.score[res]))
    }
}

fn number(text: &str) -> Option<f64> {
    text.trim().trim_start_matches('$').replace(',', "").parse().ok().filter(|v: &f64| v.is_finite() && *v > 0.0)
}

fn line(ui: &mut egui::Ui, text: impl Into<String>, size: f32, color: egui::Color32) {
    ui.label(RichText::new(text).font(theme::hud(size)).color(color));
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(text).font(theme::display(11.0)).color(theme::muted()));
}

fn frame(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(theme::glass()).stroke(egui::Stroke::new(1.0, theme::line())).inner_margin(8.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
    ui.add_space(4.0);
}

fn choice<T: PartialEq + Copy>(ui: &mut egui::Ui, current: &mut T, value: T, label: &str) {
    let chosen = *current == value;
    let color = if chosen { theme::ice() } else { theme::muted() };
    let mark = if chosen { format!("[ {label} ]") } else { label.to_string() };
    if theme::button(ui, &mark, color, vec2(70.0, 26.0)).clicked() {
        *current = value;
    }
}

fn link(ui: &mut egui::Ui, label: &str, url: String) {
    if theme::button(ui, label, theme::azure(), vec2(120.0, 26.0)).clicked() {
        update::open_url(&url);
    }
}

fn amazon(code: &str) -> Option<&'static str> {
    Some(match code {
        "us" => "amazon.com", "ca" => "amazon.ca", "mx" => "amazon.com.mx", "br" => "amazon.com.br", "gb" => "amazon.co.uk",
        "de" => "amazon.de", "fr" => "amazon.fr", "es" => "amazon.es", "it" => "amazon.it", "nl" => "amazon.nl", "pl" => "amazon.pl",
        "se" => "amazon.se", "tr" => "amazon.com.tr", "ae" => "amazon.ae", "sa" => "amazon.sa", "in" => "amazon.in",
        "jp" => "amazon.co.jp", "au" => "amazon.com.au", "sg" => "amazon.sg", _ => return None,
    })
}

/// Price and benchmark searches in the browser, so the numbers can be checked before buying.
fn links(ui: &mut egui::Ui, s: &State, part: &str, benchmark: Option<&str>) {
    ui.horizontal_wrapped(|ui| {
        link(ui, "FIND PRICE", format!("https://www.google.com/search?q={}", upgrade::encode(&format!("{part} price {}", s.country_name()))));
        if let Some(domain) = amazon(s.country_code()) {
            link(ui, "AMAZON", format!("https://www.{domain}/s?k={}", upgrade::encode(part)));
        }
        if let Some(chip) = benchmark {
            let query = format!("{chip} {} {} benchmark", s.game, RESOLUTIONS[s.res.unwrap_or(1)]);
            link(ui, "BENCHMARKS", format!("https://www.google.com/search?q={}", upgrade::encode(&query)));
        }
    });
}

/// The "compare with mine" button and, when open, a table of both parts and what it comes to.
fn compare(ui: &mut egui::Ui, open: &mut BTreeSet<String>, key: &str, rows: &[(&str, String, String)], why: &[(bool, String)]) {
    let shown = open.contains(key);
    if theme::button(ui, if shown { "HIDE COMPARISON" } else { "COMPARE WITH MINE" }, theme::good(), vec2(210.0, 26.0)).clicked() {
        if shown { open.remove(key); } else { open.insert(key.to_string()); }
    }
    if !shown {
        return;
    }
    egui::Grid::new(("compare", key)).num_columns(3).striped(true).spacing(vec2(24.0, 4.0)).show(ui, |ui| {
        for text in ["", "YOURS NOW", "THIS PART"] {
            line(ui, text, 13.0, theme::muted());
        }
        ui.end_row();
        for (label, mine, new) in rows {
            line(ui, *label, 15.0, theme::muted());
            line(ui, mine.clone(), 16.0, theme::text());
            line(ui, new.clone(), 16.0, theme::ice());
            ui.end_row();
        }
    });
    line(ui, "WHY", 13.0, theme::muted());
    for (good, text) in why {
        line(ui, format!("{}  {text}", if *good { "+" } else { "!" }), 16.0, if *good { theme::good() } else { theme::amber() });
    }
}

fn sort_picks(picks: &mut [Pick], sort: Sort) {
    match sort {
        Sort::Value => {} // they arrive with the most speed per dollar first
        Sort::Gain => picks.sort_by(|a, b| b.ratio.total_cmp(&a.ratio)),
        Sort::Price => picks.sort_by(|a, b| a.price.total_cmp(&b.price)),
    }
}

fn gain(pick: &Pick, fps: Option<f64>, target: Option<f64>, game: &str) -> String {
    let more = (pick.ratio - 1.0) * 100.0;
    let mut text = match pick.measured {
        Some((old, new)) => format!("MEASURED IN {}: {new:.0} FPS AGAINST YOUR CARD'S {old:.0} ({more:+.0}%)", game.to_uppercase()),
        None => format!("ABOUT {more:.0}% FASTER ACROSS MANY GAMES"),
    };
    if let Some(fps) = fps {
        let expected = fps * pick.ratio;
        text.push_str(&format!("  |  FROM YOUR {fps:.0} FPS: UP TO ABOUT {expected:.0}"));
        if let Some(t) = target {
            text.push_str(if expected >= t { "  |  CAN REACH YOUR TARGET" } else { "  |  SHORT OF YOUR TARGET" });
        }
    }
    text
}

fn inputs(ui: &mut egui::Ui, s: &mut State, session: Option<&Stats>) {
    frame(ui, |ui| {
        let field = |ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str, width: f32| {
            line(ui, label, 15.0, theme::muted());
            ui.add(egui::TextEdit::singleline(value).hint_text(hint).char_limit(12).desired_width(width));
        };
        ui.horizontal_wrapped(|ui| {
            line(ui, "GAME YOU WANT TO RUN BETTER", 15.0, theme::muted());
            let games: Vec<(String, bool)> = s.catalog.game_list().into_iter().map(|(n, f)| (n.to_string(), f)).collect();
            let names: Vec<&str> = games.iter().map(|g| g.0.as_str()).collect();
            let shown = if s.game.is_empty() { "choose a game".to_string() } else { s.game.clone() };
            if let Some(i) = widgets::search(ui, "game", &shown, 260.0, &mut s.game_filter, &names) {
                s.game = games[i].0.clone();
                s.preset.clear();
            }
            let res = s.res.unwrap_or(1);
            let presets: Vec<String> = s.catalog.tables.iter().filter(|t| t.game == s.game && t.res == res).map(|t| t.preset.clone()).collect();
            if !presets.is_empty() {
                line(ui, "GRAPHICS PRESET", 15.0, theme::muted());
                let current = s.table().map(|t| t.preset.clone()).unwrap_or_default();
                egui::ComboBox::from_id_salt("preset").selected_text(RichText::new(&current).font(theme::hud(16.0))).width(220.0).show_ui(ui, |ui| {
                    for p in presets {
                        ui.selectable_value(&mut s.preset, p.clone(), p);
                    }
                });
            }
        });
        ui.horizontal_wrapped(|ui| {
            line(ui, "RESOLUTION", 15.0, theme::muted());
            let mut res = s.res.unwrap_or(1);
            for (i, name) in RESOLUTIONS.iter().enumerate() {
                choice(ui, &mut res, i, name);
            }
            s.res = Some(res);
        });
        ui.horizontal_wrapped(|ui| {
            field(ui, "FPS NOW", &mut s.fps, "e.g. 70", 70.0);
            field(ui, "FPS YOU WANT", &mut s.target, "e.g. 120", 70.0);
            field(ui, "BUDGET (US $)", &mut s.budget, "e.g. 600", 90.0);
            line(ui, "COUNTRY", 15.0, theme::muted());
            widgets::country(ui, &mut s.country, &mut s.country_filter);
        });
        ui.horizontal_wrapped(|ui| {
            line(ui, "WHAT HOLDS IT BACK", 15.0, theme::muted());
            choice(ui, &mut s.limit, Limit::Unsure, "NOT SURE");
            choice(ui, &mut s.limit, Limit::Graphics, "GRAPHICS CARD");
            choice(ui, &mut s.limit, Limit::Processor, "PROCESSOR");
        });
        if let Some(st) = session {
            if theme::button(ui, "USE MY RECORDED SESSION", theme::good(), vec2(260.0, 28.0)).clicked() {
                if s.game.is_empty() {
                    s.game = st.name.trim_end_matches(".exe").to_string();
                }
                if st.frames.frames >= 100 {
                    s.fps = format!("{:.0}", st.frames.avg_fps());
                }
                s.limit = upgrade::measured_limit(st);
            }
        }
    });
}

/// What the chosen game's figures say, or that there are none.
fn game_note(ui: &mut egui::Ui, s: &State, mine: Option<&Gpu>) {
    if s.game.is_empty() {
        return;
    }
    frame(ui, |ui| {
        let res = s.res.unwrap_or(1);
        let Some(t) = s.table() else {
            line(ui, format!("No published per-card figures for {} at {} that FramePulse could verify, so cards are compared by their general speed. Record a session to use your own frame rate.", s.game, RESOLUTIONS[res]), 16.0, theme::amber());
            links(ui, s, &s.game, Some(mine.map(|g| g.chip.as_str()).unwrap_or("")));
            return;
        };
        let yours = mine.and_then(|g| s.catalog.table_fps(t, g));
        match yours {
            Some(fps) => line(ui, format!("{} at {}, {}: your graphics card averaged {fps:.0} FPS in {}'s test.", t.game, RESOLUTIONS[res], t.preset, t.outlet), 18.0, theme::ice()),
            None => line(ui, format!("{} at {}, {}: {}'s test did not include your graphics card.", t.game, RESOLUTIONS[res], t.preset, t.outlet), 17.0, theme::amber()),
        }
        line(ui, format!("Their test PC: {}, {}. Your frame rate will differ with another processor, map or patch.", t.cpu, t.date), 15.0, theme::muted());
        link(ui, "OPEN SOURCE", t.url.clone());
    });
}

pub fn show(ui: &mut egui::Ui, s: &mut State, supply: &mut psu::State, scan: &scan::Handle, session: Option<Stats>, vram_gb: Option<f64>) {
    if let Some(new) = s.refresh.lock().unwrap().list.take() {
        s.catalog = new;
    }
    let (done, pc, width, laptop) = {
        let scan = scan.lock().unwrap();
        let i = &scan.inventory;
        let nvidia = i.nv.as_ref().map(|n| n.name.clone());
        let pc = Pc {
            cpu: i.cpu_name.clone(),
            gpu: nvidia.clone().unwrap_or_else(|| i.gpus.join(", ")),
            nvidia: nvidia.is_some(),
            adapters: i.gpus.clone(),
            board: format!("{} {}", i.board_maker, i.board_product).trim().to_string(),
            board_maker: i.board_maker.clone(),
            board_product: i.board_product.clone(),
            vram_gb,
            ram_gb: i.modules.iter().map(|m| m.capacity as f64 / 1073741824.0).sum(),
            modules: i.modules.len(),
            ram_speed: i.modules.iter().filter_map(|m| m.speed).min(),
            ddr: i.modules.first().map(|m| m.mem_type).unwrap_or(0),
        };
        (scan.done, pc, i.displays.first().map(|d| d.width), scan.done && kb::is_laptop(i))
    };
    if !done {
        line(ui, "READY WHEN THE HARDWARE SCAN FINISHES...", 16.0, theme::azure());
        return;
    }
    if s.res.is_none() {
        s.res = width.map(|w| if w >= 3840 { 2 } else if w >= 2560 { 1 } else { 0 });
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        line(ui, format!("PARTS LIST OF {}  |  US PRICES, THEY CHANGE  |  YOUR SPECS STAY ON THIS PC", s.catalog.as_of), 15.0, theme::muted());
        ui.horizontal_wrapped(|ui| {
            if theme::button(ui, "GET LATEST PRICES", theme::good(), vec2(200.0, 26.0)).clicked() {
                let ctx = ui.ctx().clone();
                upgrade::refresh(&s.refresh, s.catalog.clone(), move || ctx.request_repaint());
            }
            link(ui, "PRICE SOURCE", upgrade::PRICES_CREDIT.to_string());
            line(ui, "Live graphics card and RAM prices: TechFuel HQ, CC BY 4.0", 14.0, theme::muted());
            link(ui, "SPEC SOURCE", opendb::CREDIT.to_string());
            line(ui, "Part specifications: BuildCores OpenDB, CC BY-NC-SA 4.0", 14.0, theme::muted());
        });
        line(ui, s.refresh.lock().unwrap().note.clone(), 15.0, theme::ice());
        if laptop {
            frame(ui, |ui| line(ui, "This is a laptop. Its processor and graphics chip cannot be swapped for desktop parts, so no parts are suggested.", 17.0, theme::amber()));
            return;
        }
        let board = *s.my_board.get_or_insert_with(|| opendb::find_board(&opendb::db().boards, &pc.board_maker, &pc.board_product));
        your_pc(ui, &pc, board, supply);
        inputs(ui, s, session.as_ref());
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for (part, name) in Part::ALL {
                choice(ui, &mut s.part, part, name);
            }
        });
        match s.part {
            Part::Gpu => gpu_parts(ui, s, supply, &pc),
            Part::Cpu => cpu_parts(ui, s, &pc),
            Part::Board => board_parts(ui, s, &pc),
            Part::Ram => ram_parts(ui, s, &pc),
            Part::Psu => psu_parts(ui, s, supply, &pc),
        }
    });
}

/// Common to the two kinds of part that add frames. False when there is no reason to list any.
fn worth_buying(ui: &mut egui::Ui, s: &State, this: Limit) -> bool {
    if let (Some(f), Some(t)) = (number(&s.fps), number(&s.target)) {
        if f >= t {
            frame(ui, |ui| line(ui, "You already reach the frame rate you asked for. Nothing to buy.", 18.0, theme::good()));
            return false;
        }
    }
    frame(ui, |ui| {
        line(ui, "Free fixes come first: check the FINDINGS tab, and try a lower preset or upscaling.", 16.0, theme::text());
        if s.limit == Limit::Unsure {
            line(ui, "It is not known what holds the game back. Play it for a few minutes with FramePulse open, then press USE MY RECORDED SESSION.", 16.0, theme::amber());
        } else if s.limit != this {
            line(ui, format!("You said the {} holds the game back, so a part from this page would gain little.",
                if s.limit == Limit::Graphics { "graphics card" } else { "processor" }), 16.0, theme::amber());
        }
    });
    if number(&s.budget).is_none() {
        frame(ui, |ui| line(ui, "Enter a budget to see parts.", 17.0, theme::azure()));
        return false;
    }
    true
}

fn gpu_parts(ui: &mut egui::Ui, s: &mut State, supply: &psu::State, pc: &Pc) {
    let res = s.res.unwrap_or(1);
    let mine = pc.gpu_entry(&s.catalog, res).cloned();
    heading(ui, "YOUR GRAPHICS CARD");
    frame(ui, |ui| line(ui, format!("{}{}", pc.gpu, if mine.is_none() { "  (not in the benchmark list, so it cannot be compared)" } else { "" }), 17.0, theme::text()));
    game_note(ui, s, mine.as_ref());
    let Some(mine) = mine else {
        let estimate = if pc.nvidia {
            upgrade::estimate(&pc.gpu, pc.vram_gb)
        } else {
            pc.adapters.iter().filter_map(|a| upgrade::estimate(a, None)).max_by(|a, b| a.1.total_cmp(&b.1))
        };
        match estimate {
            Some(mine) => estimated_cards(ui, s, supply, pc, mine),
            None => unranked_cards(ui, s, pc),
        }
        return;
    };
    if !worth_buying(ui, s, Limit::Graphics) {
        return;
    }
    let (fps, target, budget) = (number(&s.fps), number(&s.target), number(&s.budget).unwrap_or(0.0));
    let table = s.table().cloned();
    let picks = upgrade::gpu_picks(&s.catalog, &mine, res, budget, table.as_ref());
    heading(ui, "GRAPHICS CARDS");
    if picks.is_empty() {
        let next = upgrade::gpu_picks(&s.catalog, &mine, res, f64::MAX, table.as_ref()).into_iter().map(|p| p.price).reduce(f64::min);
        let text = match next {
            Some(p) => format!("No card at least 10% faster than yours fits this budget. The cheapest one costs about ${p:.0}."),
            None => "No listed card is at least 10% faster than yours. Keep it.".to_string(),
        };
        frame(ui, |ui| line(ui, text, 17.0, theme::good()));
        return;
    }
    let mine_psu = kb::gpu_spec(&pc.gpu, false).psu_w;
    toolbar(ui, s, &[(Sort::Value, "BEST VALUE"), (Sort::Gain, "MOST IMPROVEMENT"), (Sort::Price, "LOWEST PRICE")], "MAKER");
    let fits = gpu_filter(ui, s);
    let mut picks = picks;
    picks.retain(|p| fits(&s.catalog.gpus[p.index]));
    if picks.is_empty() {
        nothing_matches(ui);
    }
    sort_picks(&mut picks, s.sort);
    let chips: Vec<&str> = picks.iter().map(|p| maker(&s.catalog.gpus[p.index].chip)).collect();
    let listed = arrange(picks.into_iter().zip(chips).collect(), s.grouped, |(_, m)| m.to_string(), if s.grouped { 4 } else { SHOWN });
    for (group, (p, _)) in &listed {
        if let Some(name) = group {
            group_heading(ui, name);
        }
        let g = s.catalog.gpus[p.index].clone();
        let brand = if g.chip.starts_with("RX") { "Radeon" } else if g.chip.starts_with("Arc") { "Intel" } else { "GeForce RTX" };
        let chip = format!("{brand} {} {}GB", g.chip, g.vram);
        let small_psu = supply.watts.is_some_and(|w| g.psu > w);
        let mut rows = vec![
            ("General speed", "100".to_string(), format!("{:.0}", 100.0 * g.score[res] / mine.score[res])),
            ("Video memory", format!("{} GB", mine.vram), format!("{} GB", g.vram)),
            ("Power supply suggested", mine_psu.map_or("?".into(), |w| format!("{w} W")), if g.psu > 0 { format!("{} W", g.psu) } else { "?".into() }),
            ("Price", "owned".to_string(), format!("from ${:.0}", p.price)),
        ];
        if let Some((old, new)) = p.measured {
            rows.insert(0, ("FPS in this game", format!("{old:.0}"), format!("{new:.0}")));
        }
        let mut why = vec![(true, format!("{:.0}% more {} at {}.", (p.ratio - 1.0) * 100.0,
            if p.measured.is_some() { "frames in the measured test" } else { "speed across many games" }, RESOLUTIONS[res]))];
        if g.vram > mine.vram {
            why.push((true, format!("{} GB more video memory, which helps high textures and newer games.", g.vram - mine.vram)));
        } else if g.vram < mine.vram {
            why.push((false, format!("{} GB less video memory than you have now.", mine.vram - g.vram)));
        }
        if small_psu {
            why.push((false, format!("Your power supply is too small for it: {} W suggested.", g.psu)));
        }
        why.push((false, "If the processor is the limit in a game, the gain will be smaller than shown.".into()));
        frame(ui, |ui| {
            line(ui, format!("{chip}  |  FROM ${:.0}", p.price), 19.0, theme::ice());
            line(ui, gain(p, fps, target, &s.game), 16.0, theme::good());
            if small_psu {
                line(ui, format!("YOUR {} W POWER SUPPLY IS TOO SMALL: add a {} W or larger one to the budget.", supply.watts.unwrap_or(0), g.psu), 16.0, theme::amber());
            } else if supply.watts.is_none() && g.psu > 0 {
                line(ui, format!("Needs a {} W or larger power supply. Tell FramePulse yours on the PSU page.", g.psu), 15.0, theme::muted());
            }
            compare(ui, &mut s.compared, &chip, &rows, &why);
            all_models(ui, s, &g, &chip);
            if g.models.is_empty() {
                line(ui, format!("No specific model priced. Tracked price seen {}.", g.seen.as_deref().unwrap_or("?")), 15.0, theme::muted());
                links(ui, s, &chip, Some(&chip));
            }
            for (i, m) in g.models.iter().enumerate() {
                line(ui, format!("{}  |  ${:.2} at {}, {}", m.name, m.usd, m.store, m.seen), 16.0, theme::text());
                ui.push_id(i, |ui| links(ui, s, &m.name, Some(&chip)));
            }
        });
    }
    line(ui, "Boards with the same chip perform within a few percent of each other. They differ mainly in cooling, noise, size and price. Check the card fits your case.", 15.0, theme::muted());
}

/// Every board the database knows for one chip: what to check against your case and power supply.
fn all_models(ui: &mut egui::Ui, s: &mut State, gpu: &Gpu, chip: &str) {
    let models = s.models.entry(chip.to_string()).or_insert_with(|| {
        opendb::db().gpus.iter().filter(|m| upgrade::find_gpu(std::slice::from_ref(gpu), &m.chip, m.vram.map(f64::from)).is_some()).collect()
    });
    if models.is_empty() {
        return;
    }
    egui::CollapsingHeader::new(RichText::new(format!("ALL {} BOARD MODELS KNOWN", models.len())).font(theme::hud(15.0)))
        .id_salt(("models", chip)).show(ui, |ui| {
            ui.add(egui::TextEdit::singleline(&mut s.model_filter).hint_text("search by maker or model").char_limit(60).desired_width(300.0));
            egui::ScrollArea::vertical().id_salt(("model_list", chip)).max_height(220.0).show(ui, |ui| {
                for m in models.iter().filter(|m| widgets::matches(&m.name, &s.model_filter)) {
                    let mut text = m.name.clone();
                    if let Some(mm) = m.length_mm.filter(|v| *v > 0) {
                        text.push_str(&format!("  |  {mm} mm long"));
                    }
                    if let Some(w) = m.watts.filter(|v| *v > 0) {
                        text.push_str(&format!("  |  {w} W"));
                    }
                    line(ui, text, 15.0, theme::text());
                }
            });
        });
}

/// The user's card has no measured speed, but an estimate: compare estimates with estimates, and say so.
fn estimated_cards(ui: &mut egui::Ui, s: &mut State, supply: &psu::State, pc: &Pc, (matched, mine): (&str, f64)) {
    frame(ui, |ui| {
        line(ui, format!("ESTIMATES ONLY. No benchmark here includes your card, so these comparisons use FrameScope's editorial estimate from specifications, not measured frame rates. Your card is counted as: {matched}."), 16.0, theme::amber());
        link(ui, "ESTIMATE SOURCE", upgrade::ESTIMATES_CREDIT.to_string());
    });
    if !worth_buying(ui, s, Limit::Graphics) {
        return;
    }
    let mut picks = upgrade::estimated_picks(&s.catalog, mine, number(&s.budget).unwrap_or(0.0));
    heading(ui, "GRAPHICS CARDS  |  ESTIMATED SPEED");
    if picks.is_empty() {
        frame(ui, |ui| line(ui, "No card with a tracked price within this budget is estimated to be at least 10% faster than yours.", 17.0, theme::good()));
        return;
    }
    toolbar(ui, s, &[(Sort::Value, "BEST VALUE"), (Sort::Gain, "MOST IMPROVEMENT"), (Sort::Price, "LOWEST PRICE")], "MAKER");
    let fits = gpu_filter(ui, s);
    picks.retain(|p| fits(&s.catalog.gpus[p.index]));
    if picks.is_empty() {
        nothing_matches(ui);
    }
    sort_picks(&mut picks, s.sort);
    let chips: Vec<&str> = picks.iter().map(|p| maker(&s.catalog.gpus[p.index].chip)).collect();
    let listed = arrange(picks.into_iter().zip(chips).collect(), s.grouped, |(_, m)| m.to_string(), if s.grouped { 4 } else { SHOWN });
    for (group, (p, _)) in &listed {
        if let Some(name) = group {
            group_heading(ui, name);
        }
        let g = s.catalog.gpus[p.index].clone();
        let brand = if g.chip.starts_with("RX") { "Radeon" } else if g.chip.starts_with("Arc") { "Intel" } else { "GeForce RTX" };
        let chip = format!("{brand} {} {}GB", g.chip, g.vram);
        let small_psu = supply.watts.is_some_and(|w| g.psu > w);
        let more = (p.ratio - 1.0) * 100.0;
        let rows = [
            ("Speed (estimate)", "100".to_string(), format!("{:.0}", 100.0 * p.ratio)),
            ("Video memory", pc.vram_gb.map_or("?".into(), |v| format!("{v:.0} GB")), format!("{} GB", g.vram)),
            ("Power supply suggested", "?".to_string(), if g.psu > 0 { format!("{} W", g.psu) } else { "?".into() }),
            ("Price", "owned".to_string(), format!("from ${:.0}", p.price)),
        ];
        let mut why = vec![(true, format!("Estimated about {more:.0}% faster. An estimate, not a test result."))];
        if small_psu {
            why.push((false, format!("Your power supply is too small for it: {} W suggested.", g.psu)));
        }
        why.push((false, "An older processor may hold a much faster card back.".into()));
        frame(ui, |ui| {
            line(ui, format!("{chip}  |  FROM ${:.0}", p.price), 19.0, theme::ice());
            line(ui, format!("ESTIMATE: ABOUT {more:.0}% FASTER THAN YOUR CARD"), 16.0, theme::amber());
            if small_psu {
                line(ui, format!("YOUR {} W POWER SUPPLY IS TOO SMALL: add a {} W or larger one to the budget.", supply.watts.unwrap_or(0), g.psu), 16.0, theme::amber());
            }
            compare(ui, &mut s.compared, &chip, &rows, &why);
            all_models(ui, s, &g, &chip);
            links(ui, s, &chip, Some(&format!("{chip} vs {}", pc.gpu)));
        });
    }
}

/// No measured speed exists for the user's card: list what is on sale, and claim nothing about the gain.
fn unranked_cards(ui: &mut egui::Ui, s: &mut State, pc: &Pc) {
    frame(ui, |ui| line(ui, "FramePulse has no measured speed for your card, so it cannot say how much faster another one is. These are current cards with a tracked price within your budget; check the BENCHMARKS button before buying.", 16.0, theme::amber()));
    let Some(budget) = number(&s.budget) else {
        frame(ui, |ui| line(ui, "Enter a budget to see cards.", 17.0, theme::azure()));
        return;
    };
    let mut cards: Vec<Gpu> = s.catalog.gpus.iter().filter(|g| g.price().is_some_and(|p| p <= budget)).cloned().collect();
    cards.sort_by(|a, b| a.price().unwrap_or(0.0).total_cmp(&b.price().unwrap_or(0.0)));
    toolbar(ui, s, &[(Sort::Price, "LOWEST PRICE")], "MAKER");
    let fits = gpu_filter(ui, s);
    cards.retain(fits);
    if cards.is_empty() {
        nothing_matches(ui);
    }
    for (group, g) in arrange(cards, s.grouped, |g| maker(&g.chip).to_string(), usize::MAX) {
        if let Some(name) = group {
            group_heading(ui, &name);
        }
        let brand = if g.chip.starts_with("RX") { "Radeon" } else if g.chip.starts_with("Arc") { "Intel" } else { "GeForce RTX" };
        let chip = format!("{brand} {} {}GB", g.chip, g.vram);
        frame(ui, |ui| {
            line(ui, format!("{chip}  |  FROM ${:.0}", g.price().unwrap_or(0.0)), 18.0, theme::ice());
            all_models(ui, s, &g, &chip);
            links(ui, s, &chip, Some(&format!("{chip} vs {}", pc.gpu)));
        });
    }
}

fn cpu_parts(ui: &mut egui::Ui, s: &mut State, pc: &Pc) {
    let mine = upgrade::find_cpu(&s.catalog.cpus, &pc.cpu).cloned();
    heading(ui, "YOUR PROCESSOR");
    frame(ui, |ui| line(ui, format!("{}{}", pc.cpu, match &mine {
        None => "  (not in the benchmark list, as most older AM4 chips are not, so none can be ranked)",
        Some(c) if c.estimated => "  (its benchmark figure is an estimate)",
        Some(_) => "",
    }), 17.0, theme::text()));
    let Some(mine) = mine else {
        if let Some(c) = opendb::find_cpu(&opendb::db().cpus, &pc.cpu) {
            frame(ui, |ui| line(ui, format!("Socket {}, {} memory. The MOTHERBOARD and RAM pages use this.", c.socket, c.ddr), 16.0, theme::text()));
        }
        return;
    };
    if !worth_buying(ui, s, Limit::Processor) {
        return;
    }
    let (fps, target, budget) = (number(&s.fps), number(&s.target), number(&s.budget).unwrap_or(0.0));
    let picks = upgrade::cpu_picks(&s.catalog, &mine, budget);
    heading(ui, "PROCESSORS");
    if picks.is_empty() {
        frame(ui, |ui| line(ui, "No listed processor within this budget is at least 10% faster than yours.", 17.0, theme::good()));
    }
    toolbar(ui, s, &[(Sort::Value, "BEST VALUE"), (Sort::Gain, "MOST IMPROVEMENT"), (Sort::Price, "LOWEST PRICE")], "SOCKET");
    let mut picks = picks;
    let offered: Vec<String> = picks.iter().map(|p| s.catalog.cpus[p.index].socket.clone()).collect();
    let mut socket = String::new();
    ui.horizontal_wrapped(|ui| socket = filter(ui, s, "cpu_socket", "SOCKET", offered.into_iter()));
    let had = !picks.is_empty();
    picks.retain(|p| is(&socket, &s.catalog.cpus[p.index].socket));
    if had && picks.is_empty() {
        nothing_matches(ui);
    }
    sort_picks(&mut picks, s.sort);
    let sockets: Vec<String> = picks.iter().map(|p| s.catalog.cpus[p.index].socket.clone()).collect();
    let listed = arrange(picks.into_iter().zip(sockets).collect(), s.grouped, |(_, k)| k.clone(), if s.grouped { 4 } else { SHOWN });
    for (group, (p, _)) in &listed {
        if let Some(name) = group {
            group_heading(ui, &format!("SOCKET {name}{}", if *name == mine.socket { "  |  FITS YOUR BOARD'S SOCKET" } else { "" }));
        }
        let c = s.catalog.cpus[p.index].clone();
        let name = c.full_name();
        let same = c.socket == mine.socket;
        let rows = [
            ("Gaming speed", "100".to_string(), format!("{:.0}", 100.0 * p.ratio)),
            ("Socket", mine.socket.clone(), c.socket.clone()),
            ("Price", "owned".to_string(), format!("${:.0}", p.price)),
        ];
        let why = [
            (true, format!("{:.0}% faster where the processor is the limit (measured at 1080p with a very fast graphics card).", (p.ratio - 1.0) * 100.0)),
            if same { (true, "Fits your motherboard's socket. Check the maker's support list and update the BIOS first.".to_string()) }
            else { (false, "Different socket: it also needs a new motherboard, maybe new RAM, not counted in the price.".to_string()) },
            (false, "Where the graphics card is the limit, you will see little or no change.".to_string()),
        ];
        frame(ui, |ui| {
            line(ui, format!("{name}  |  ${:.0}  |  SOCKET {}", p.price, c.socket), 19.0, theme::ice());
            line(ui, gain(p, fps, target, &s.game), 16.0, theme::good());
            compare(ui, &mut s.compared, &name, &rows, &why);
            line(ui, format!("Price seen {}.", c.seen.as_deref().unwrap_or("?")), 15.0, theme::muted());
            links(ui, s, &name, Some(&name));
        });
    }
}

fn board_rows(mine: Option<&opendb::Board>, socket: &str, new: &opendb::Board) -> Vec<(&'static str, String, String)> {
    let known = |v: &str| if v.is_empty() { "?".to_string() } else { v.to_string() };
    let old = |f: fn(&opendb::Board) -> &str| known(mine.map(f).unwrap_or(""));
    vec![
        ("Socket", known(socket), known(&new.socket)),
        ("Chipset", old(|b| &b.chipset), known(&new.chipset)),
        ("Memory type", old(|b| &b.ddr), known(&new.ddr)),
        ("Most RAM (GB)", old(|b| &b.max_ram), known(&new.max_ram)),
        ("M.2 slots", old(|b| &b.m2), known(&new.m2)),
        ("Size", old(|b| &b.size), known(&new.size)),
        ("Wi-Fi", old(|b| &b.wifi), known(&new.wifi)),
    ]
}

fn board_parts(ui: &mut egui::Ui, s: &mut State, pc: &Pc) {
    let db = opendb::db();
    let mine = s.my_board.flatten();
    let socket = mine.map(|b| b.socket.clone()).or_else(|| opendb::find_cpu(&db.cpus, &pc.cpu).map(|c| c.socket.clone())).unwrap_or_default();
    heading(ui, "YOUR MOTHERBOARD");
    frame(ui, |ui| {
        line(ui, format!("{}{}", pc.board, if socket.is_empty() { String::new() } else { format!("  |  SOCKET {socket}") }), 17.0, theme::text());
        line(ui, "A motherboard by itself adds no frames. Buy one only to move to a processor with another socket, or because yours is faulty or lacks a connector you need.", 16.0, theme::amber());
    });
    heading(ui, &format!("SEARCH {} MOTHERBOARDS", db.boards.len()));
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::TextEdit::singleline(&mut s.board_filter).hint_text("maker, chipset, model").char_limit(60).desired_width(320.0));
    });
    let (mut want_socket, mut chipset, mut memory) = (String::new(), String::new(), String::new());
    ui.horizontal_wrapped(|ui| {
        want_socket = filter(ui, s, "board_socket", "SOCKET", db.boards.iter().map(|b| b.socket.clone()));
        // Only the chipsets that go with the socket picked, so the list stays short.
        chipset = filter(ui, s, "board_chipset", "CHIPSET", db.boards.iter().filter(|b| is(&want_socket, &b.socket)).map(|b| b.chipset.clone()));
        memory = filter(ui, s, "board_memory", "MEMORY", db.boards.iter().map(|b| b.ddr.clone()));
    });
    let searching = !s.board_filter.trim().is_empty() || !want_socket.is_empty() || !chipset.is_empty() || !memory.is_empty();
    line(ui, if searching { "Showing matches from the database, which has no prices." } else { "Showing boards with tracked prices. Use a selector or type to search all." }, 15.0, theme::muted());
    toolbar(ui, s, &[(Sort::Value, "NAME"), (Sort::Price, "LOWEST PRICE")], "SOCKET");
    // With nothing typed: the few boards a price is known for. Otherwise the whole database.
    let budget = number(&s.budget).unwrap_or(f64::MAX);
    let mut found: Vec<(opendb::Board, Option<(f64, String)>)> = if !searching {
        s.catalog.boards.iter().filter(|b| b.usd.is_none_or(|p| p <= budget)).map(|b| {
            let spec = db.boards.iter().filter(|d| widgets::matches(&d.name, &b.name)).min_by_key(|d| d.name.len()).cloned().unwrap_or_else(|| opendb::Board {
                name: String::new(), socket: b.socket.clone(), chipset: b.chipset.clone(), ddr: String::new(), max_ram: String::new(), m2: String::new(), size: String::new(), wifi: String::new() });
            (opendb::Board { name: b.name.clone(), ..spec }, b.usd.zip(b.seen.clone()))
        }).collect()
    } else {
        db.boards.iter().filter(|b| is(&want_socket, &b.socket) && is(&chipset, &b.chipset) && is(&memory, &b.ddr) && widgets::matches(&format!("{} {} {} {}", b.name, b.socket, b.chipset, b.ddr), &s.board_filter))
            .map(|b| (b.clone(), None)).collect()
    };
    if found.is_empty() {
        frame(ui, |ui| line(ui, "Nothing matches.", 17.0, theme::amber()));
    }
    match s.sort {
        Sort::Price => found.sort_by(|a, b| a.1.as_ref().map_or(f64::MAX, |p| p.0).total_cmp(&b.1.as_ref().map_or(f64::MAX, |p| p.0))),
        _ => found.sort_by(|a, b| a.0.name.cmp(&b.0.name)),
    }
    let most = if s.grouped { 6 } else { 15 };
    for (group, (b, price)) in arrange(found, s.grouped, |f| f.0.socket.clone(), most) {
        if let Some(name) = group {
            group_heading(ui, &format!("SOCKET {name}{}", if name == socket { "  |  SAME AS YOURS" } else { "" }));
        }
        let why = [
            if socket.is_empty() { (false, "Your socket could not be read: check which processors it takes.".to_string()) }
            else if socket == b.socket { (false, "Same socket as yours: it would not make your current processor faster.".to_string()) }
            else { (true, format!("Takes {} processors, which your board cannot.", b.socket)) },
            if mine.is_some_and(|m| !m.ddr.is_empty() && !b.ddr.is_empty() && m.ddr != b.ddr) { (false, format!("Uses {} memory: your current RAM will not fit.", b.ddr)) }
            else { (false, "Changing the board usually means reinstalling or reactivating things. Check the size fits your case.".to_string()) },
        ];
        frame(ui, |ui| {
            let money = price.as_ref().map_or(String::new(), |(p, _)| format!("  |  about ${p:.0}"));
            line(ui, format!("{}  |  {}  |  {}{money}", b.name, b.socket, b.ddr), 18.0, theme::ice());
            compare(ui, &mut s.compared, &b.name, &board_rows(mine, &socket, &b), &why);
            if let Some((_, seen)) = &price {
                line(ui, format!("Price from: {seen}. Check it before buying."), 15.0, theme::muted());
            }
            links(ui, s, &b.name, None);
        });
    }
}

/// DDR generation from the code Windows reports.
fn ddr_name(code: u32) -> Option<&'static str> {
    match code {
        24 => Some("DDR3"),
        26 => Some("DDR4"),
        34 => Some("DDR5"),
        _ => None,
    }
}

/// Kits of the user's memory type from the database, which holds no prices.
fn all_kits(ui: &mut egui::Ui, s: &mut State, pc: &Pc, ddr: &str) {
    let kits: Vec<&opendb::Ram> = opendb::db().ram.iter().filter(|k| k.ddr == ddr && f64::from(k.gb) + 1.0 >= pc.ram_gb.max(16.0)).collect();
    heading(ui, &format!("SEARCH {} {ddr} KITS  |  NO TRACKED PRICES", kits.len()));
    ui.add(egui::TextEdit::singleline(&mut s.ram_filter).hint_text("maker, speed, size").char_limit(60).desired_width(320.0));
    let chosen = |key| s.filters.get(key).cloned().unwrap_or_default();
    let (speed, size, sticks) = (chosen("ram_speed"), chosen("ram_gb"), chosen("ram_sticks"));
    if s.ram_filter.trim().is_empty() && speed.is_empty() && size.is_empty() && sticks.is_empty() {
        line(ui, "Type or use a selector to search. Check your motherboard's supported speeds before buying.", 15.0, theme::muted());
        return;
    }
    let mut found: Vec<&opendb::Ram> = kits.into_iter().filter(|k| widgets::matches(&format!("{} {} {}GB", k.name, k.speed, k.gb), &s.ram_filter)
        && is(&speed, &format!("{} MT/s", k.speed)) && is(&size, &format!("{} GB", k.gb)) && is(&sticks, &k.modules.to_string())).collect();
    if s.sort == Sort::Gain {
        found.sort_by(|a, b| (b.gb, b.speed).cmp(&(a.gb, a.speed)));
    }
    for (group, k) in arrange(found, s.grouped, |k| format!("{:05} MT/s", k.speed), if s.grouped { 3 } else { 12 }) {
        if let Some(name) = group {
            group_heading(ui, name.trim_start_matches('0'));
        }
        let rows = [
            ("Capacity", format!("{:.0} GB", pc.ram_gb), format!("{} GB", k.gb)),
            ("Modules", pc.modules.to_string(), k.modules.to_string()),
            ("Speed", pc.ram_speed.map_or("?".into(), |v| format!("{v} MT/s")), format!("{} MT/s (rated)", k.speed)),
        ];
        let mut why = Vec::new();
        if f64::from(k.gb) > pc.ram_gb + 1.0 {
            why.push((true, "More memory.".to_string()));
        }
        if pc.modules == 1 && k.modules >= 2 {
            why.push((true, "Two or more modules give dual channel.".to_string()));
        }
        if pc.ram_speed.is_some_and(|v| k.speed > v + 200) {
            why.push((true, "Faster rated speed, if your board and processor support it.".to_string()));
        }
        if why.is_empty() {
            why.push((false, "No clear improvement over what you have.".to_string()));
        }
        frame(ui, |ui| {
            line(ui, k.name.clone(), 17.0, theme::ice());
            compare(ui, &mut s.compared, &k.name, &rows, &why);
            links(ui, s, &k.name, None);
        });
    }
}

fn ram_parts(ui: &mut egui::Ui, s: &mut State, pc: &Pc) {
    let speed = pc.ram_speed.map_or("?".to_string(), |v| format!("{v} MT/s"));
    heading(ui, "YOUR MEMORY");
    frame(ui, |ui| line(ui, format!("{:.0} GB in {} module{}, running at {speed}", pc.ram_gb, pc.modules, if pc.modules == 1 { "" } else { "s" }), 17.0, theme::text()));
    let Some(ddr) = ddr_name(pc.ddr) else {
        frame(ui, |ui| line(ui, "Your memory type could not be read, so no kits are suggested.", 17.0, theme::amber()));
        return;
    };
    let slow = match pc.ddr { 34 => 5600, 26 => 3000, _ => 1600 };
    let short = pc.ram_gb < 30.0 || pc.modules == 1 || pc.ram_speed.is_some_and(|v| v < slow);
    frame(ui, |ui| {
        if short {
            line(ui, "A RAM upgrade can help here: less than 32 GB, a single module, or a low speed.", 17.0, theme::good());
        } else {
            line(ui, "Your memory is already good for games. Buying RAM would gain little or nothing.", 17.0, theme::good());
        }
    });
    toolbar(ui, s, &[(Sort::Price, "LOWEST PRICE"), (Sort::Gain, "MOST CAPACITY AND SPEED")], "SPEED");
    let of_type = || opendb::db().ram.iter().filter(|k| k.ddr == ddr);
    let (mut speed_is, mut size_is, mut sticks_are) = (String::new(), String::new(), String::new());
    ui.horizontal_wrapped(|ui| {
        speed_is = filter(ui, s, "ram_speed", "SPEED", of_type().map(|k| format!("{} MT/s", k.speed)));
        size_is = filter(ui, s, "ram_gb", "CAPACITY", of_type().map(|k| format!("{} GB", k.gb)));
        sticks_are = filter(ui, s, "ram_sticks", "MODULES", of_type().map(|k| k.modules.to_string()));
    });
    if ddr != "DDR5" {
        all_kits(ui, s, pc, ddr);
        return;
    }
    heading(ui, "DDR5 KITS WITH TRACKED PRICES");
    let budget = number(&s.budget).unwrap_or(f64::MAX);
    let mut kits: Vec<upgrade::Ram> = s.catalog.ram.iter().filter(|k| k.usd <= budget
        && is(&speed_is, &format!("{} MT/s", k.speed().unwrap_or(0))) && is(&size_is, &format!("{} GB", k.gb)) && is(&sticks_are, "2")).cloned().collect();
    kits.sort_by(|a, b| a.usd.total_cmp(&b.usd));
    if kits.is_empty() {
        frame(ui, |ui| line(ui, "No kit with a tracked price matches your budget and selectors. The search below has the others.", 17.0, theme::amber()));
    }
    if s.sort == Sort::Gain {
        kits.sort_by(|a, b| (b.gb, b.speed()).cmp(&(a.gb, a.speed())));
    }
    for (group, k) in arrange(kits, s.grouped, |k| format!("{:05} MT/s", k.speed().unwrap_or(0)), usize::MAX) {
        if let Some(name) = group {
            group_heading(ui, name.trim_start_matches('0'));
        }
        let kit_speed = k.speed().unwrap_or(0);
        let rows = [
            ("Capacity", format!("{:.0} GB", pc.ram_gb), format!("{} GB", k.gb)),
            ("Modules", pc.modules.to_string(), "2".to_string()),
            ("Speed", speed.clone(), format!("{kit_speed} MT/s (rated)")),
            ("Price", "owned".to_string(), format!("${:.0}", k.usd)),
        ];
        let mut why = Vec::new();
        if (k.gb as f64) > pc.ram_gb + 1.0 {
            why.push((true, "More memory: less stutter when a game and background programs fill it.".to_string()));
        }
        if pc.modules == 1 {
            why.push((true, "Two modules give dual channel, often a clear gain in frame rate.".to_string()));
        }
        if pc.ram_speed.is_some_and(|v| kit_speed > v + 200) {
            why.push((true, "Faster rated speed, once its profile is turned on in the BIOS.".to_string()));
        }
        if why.is_empty() {
            why.push((false, "No improvement over what you have.".to_string()));
        }
        why.push((false, "Replace your modules with this kit; do not mix two kits.".to_string()));
        frame(ui, |ui| {
            line(ui, format!("{}  |  ${:.2}", k.name, k.usd), 18.0, theme::ice());
            compare(ui, &mut s.compared, &k.name, &rows, &why);
            line(ui, format!("At {}, seen {}.", k.store, k.seen), 15.0, theme::muted());
            links(ui, s, &k.name, None);
        });
    }
    all_kits(ui, s, pc, ddr);
}

fn psu_parts(ui: &mut egui::Ui, s: &mut State, supply: &mut psu::State, pc: &Pc) {
    heading(ui, "YOUR POWER SUPPLY  |  WINDOWS CANNOT READ IT, SO TELL FRAMEPULSE");
    frame(ui, |ui| {
        psu::picker(ui, supply);
        line(ui, supply.label().unwrap_or_else(|| "Not set.".into()), 17.0, theme::ice());
    });
    let need = kb::gpu_spec(&pc.gpu, false).psu_w;
    frame(ui, |ui| match (need, supply.watts) {
        (Some(need), Some(have)) if have >= need => line(ui, format!("Your {have} W covers your graphics card's suggested {need} W. A new power supply would add no frames."), 17.0, theme::good()),
        (Some(need), Some(have)) => line(ui, format!("Your {have} W is below the {need} W suggested for your graphics card."), 17.0, theme::amber()),
        (Some(need), None) => line(ui, format!("Your graphics card suggests {need} W or more. Set your power supply above to check it."), 17.0, theme::azure()),
        (None, _) => line(ui, "There is no suggested wattage for your graphics card, so the check cannot be made.", 17.0, theme::amber()),
    });
    let Some(need) = need else { return };
    heading(ui, &format!("POWER SUPPLIES OF {need} W OR MORE, GOLD OR BETTER"));
    let good_enough = |r: &str| psu::RATINGS.iter().position(|x| *x == r).is_some_and(|i| i >= 4);
    let mut list: Vec<upgrade::Psu> = s.catalog.psus.iter().filter(|p| p.watts >= need && good_enough(&p.rating)).cloned().collect();
    list.sort_by(|a, b| a.watts.cmp(&b.watts).then_with(|| a.brand.cmp(&b.brand)));
    toolbar(ui, s, &[(Sort::Value, "LOWEST SUFFICIENT WATTAGE"), (Sort::Gain, "HIGHEST RATING AND WATTAGE")], "BRAND");
    let (mut brand, mut rating, mut watts) = (String::new(), String::new(), String::new());
    ui.horizontal_wrapped(|ui| {
        brand = filter(ui, s, "psu_brand", "BRAND", list.iter().map(|p| p.brand.clone()));
        rating = filter(ui, s, "psu_rating_is", "80 PLUS", list.iter().map(|p| p.rating.clone()));
        watts = filter(ui, s, "psu_watts", "WATTS, AT LEAST", list.iter().map(|p| format!("{} W", p.watts)));
    });
    list.retain(|p| is(&brand, &p.brand) && is(&rating, &p.rating) && p.watts >= number_at_start(&watts));
    if list.is_empty() {
        nothing_matches(ui);
    }
    if s.sort == Sort::Gain {
        let rank = |r: &str| psu::RATINGS.iter().position(|x| *x == r);
        list.sort_by(|a, b| (rank(&b.rating), b.watts).cmp(&(rank(&a.rating), a.watts)));
    }
    for (group, p) in arrange(list, s.grouped, |p| p.brand.clone(), if s.grouped { 3 } else { 10 }) {
        if let Some(name) = group {
            group_heading(ui, &name.to_uppercase());
        }
        let name = format!("{} {}", p.brand, p.model);
        let have = supply.watts;
        let rows = [
            ("Wattage", have.map_or("not set".into(), |w| format!("{w} W")), format!("{} W", p.watts)),
            ("80 PLUS", supply.rating.map_or("not set".into(), |r| psu::RATINGS[r].to_string()), p.rating.clone()),
            ("Spare above your card's need", have.map_or("?".into(), |w| format!("{} W", w as i64 - need as i64)), format!("{} W", p.watts - need)),
        ];
        let mut why = Vec::new();
        match have {
            Some(w) if w < need => why.push((true, "Meets the suggested wattage, which yours does not.".to_string())),
            Some(w) if p.watts > w => why.push((true, format!("{} W more room for a future graphics card.", p.watts - w))),
            Some(_) => why.push((false, "No more wattage than you already have.".to_string())),
            None => why.push((true, "Meets the suggested wattage for your card.".to_string())),
        }
        if supply.rating.is_some_and(|r| psu::RATINGS.iter().position(|x| *x == p.rating).is_some_and(|n| n > r)) {
            why.push((true, "Higher efficiency rating: a little less heat and power draw. It does not add frames.".to_string()));
        }
        why.push((false, "Never reuse the old unit's modular cables with a new one.".to_string()));
        frame(ui, |ui| {
            line(ui, format!("{name}  |  {} W  |  80 PLUS {}", p.watts, p.rating), 18.0, theme::ice());
            compare(ui, &mut s.compared, &name, &rows, &why);
            ui.horizontal_wrapped(|ui| {
                link(ui, "SPEC PAGE", p.url.clone());
                links(ui, s, &name, None);
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{Module, ScanState};

    /// Draws every page in both themes with a made-up PC, so a crash or a bad id shows up without a window.
    #[test]
    fn every_page_draws_in_both_themes() {
        let mut scan_state = ScanState { done: true, ..Default::default() };
        let i = &mut scan_state.inventory;
        i.cpu_name = "AMD Ryzen 5 9600X 6-Core Processor".into();
        i.gpus = vec!["NVIDIA GeForce RTX 5070".into()];
        i.board_maker = "ASRock".into();
        i.board_product = "B650M-HDV".into();
        i.modules = vec![Module { bank: String::new(), locator: String::new(), capacity: 16 << 30, speed: Some(4800), mem_type: 34, part: String::new() }];
        let scan: scan::Handle = Arc::new(Mutex::new(scan_state));
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut s = State { budget: "9000".into(), game: "Cyberpunk 2077".into(), fps: "60".into(), target: "120".into(), country: Some(0), ..Default::default() };
        let mut supply = psu::State::default();
        supply.set("Test".into(), 550, "Bronze");
        // Open every comparison there could be.
        s.compared = s.catalog.gpus.iter().map(|g| format!("GeForce RTX {} {}GB", g.chip, g.vram))
            .chain(s.catalog.cpus.iter().map(|c| c.full_name())).chain(s.catalog.boards.iter().map(|b| b.name.clone()))
            .chain(s.catalog.ram.iter().map(|r| r.name.clone())).chain(s.catalog.psus.iter().map(|p| format!("{} {}", p.brand, p.model))).collect();
        for light in [false, true] {
            theme::set_light(&ctx, light);
            for (part, _) in Part::ALL {
                s.part = part;
                for _ in 0..2 {
                    let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1180.0, 4000.0))), ..Default::default() };
                    let mut out = ctx.run_ui(input, |ui| show(ui, &mut s, &mut supply, &scan, None, Some(12.0)));
                    out.textures_delta.clear(); // nothing draws them here
                    assert!(!out.shapes.is_empty());
                }
            }
        }
        theme::set_light(&ctx, false);
        for (sort, grouped) in [(Sort::Gain, true), (Sort::Price, false), (Sort::Price, true)] {
            (s.sort, s.grouped) = (sort, grouped);
            for (part, _) in Part::ALL {
                s.part = part;
                let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1180.0, 4000.0))), ..Default::default() };
                ctx.run_ui(input, |ui| show(ui, &mut s, &mut supply, &scan, None, Some(12.0))).textures_delta.clear();
            }
        }
        let groups = arrange(vec![("b", 1), ("a", 2), ("b", 3), ("b", 4)], true, |i| i.0.to_string(), 2);
        assert_eq!(groups, [(Some("a".to_string()), ("a", 2)), (Some("b".to_string()), ("b", 1)), (None, ("b", 3))]);
        // Every selector set, to something that matches and to something that cannot.
        for value in ["AM5", "no such thing"] {
            for key in ["gpu_maker", "cpu_socket", "board_socket", "board_chipset", "board_memory", "ram_speed", "ram_gb", "ram_sticks", "psu_brand", "psu_rating_is"] {
                s.filters.insert(key, value.to_string());
            }
            for (part, _) in Part::ALL {
                s.part = part;
                let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1180.0, 4000.0))), ..Default::default() };
                ctx.run_ui(input, |ui| show(ui, &mut s, &mut supply, &scan, None, Some(12.0))).textures_delta.clear();
            }
        }
        s.filters.clear();
        assert_eq!(choices(["16 GB", "8 GB", "", "16 GB"].map(String::from).into_iter()), ["8 GB", "16 GB"]);
        // An old PC: no speed figures, DDR4, searches typed in.
        {
            let mut old = scan.lock().unwrap();
            old.inventory.cpu_name = "AMD Ryzen 5 3600 6-Core Processor".into();
            old.inventory.gpus = vec!["NVIDIA GeForce GTX 1060 6GB".into()];
            old.inventory.modules[0].mem_type = 26;
        }
        (s.board_filter, s.ram_filter, supply.filter) = ("b550".into(), "3600".into(), "corsair 750".into());
        for (part, _) in Part::ALL {
            s.part = part;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1180.0, 4000.0))), ..Default::default() };
            ctx.run_ui(input, |ui| show(ui, &mut s, &mut supply, &scan, None, Some(6.0))).textures_delta.clear();
        }
    }
}

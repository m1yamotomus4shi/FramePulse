// No console window behind the app in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod admin;
mod analyze;
mod analyze_stab;
mod analyze_win;
mod bios;
mod collect;
mod drivers;
mod events;
mod findings;
mod frames;
mod game;
mod kb;
mod monitor;
mod opendb;
mod procs;
mod psu;
mod report;
mod scan;
mod session;
mod settings;
mod theme;
mod update;
mod upgrade;
mod upgrade_tab;
mod widgets;

use eframe::egui::{self, RichText, vec2};
use egui_plot::{Line, Plot, PlotPoints};
use monitor::{Handle, Sample};

#[derive(PartialEq)]
enum Mode {
    Ask,     // not elevated, user has not chosen yet
    Full,    // running with administrator rights
    Limited, // user chose to continue without them
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Live,
    System,
    Findings,
    Bios,
    Upgrades,
}

struct App {
    data: Handle,
    scan: scan::Handle,
    tab: Tab,
    mode: Mode,
    note: Option<&'static str>,
    intentional: std::collections::BTreeSet<String>,
    report_note: String,  // the user's own words, saved inside the next report
    report_status: String, // where the last report went, or why it failed
    pin_check: Option<Vec<findings::Finding>>, // None until the user asks for it
    update: update::Handle, // stays idle until the user clicks CHECK UPDATES
    upgrades: upgrade_tab::State,
    psu: psu::State, // what the user says their power supply is; memory only
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        if std::env::args().any(|a| a == "--light") {
            theme::set_light(&cc.egui_ctx, true);
        }
        let ctx = cc.egui_ctx.clone();
        let mode = if admin::is_elevated() {
            Mode::Full
        } else if std::env::args().any(|a| a == "--limited") {
            Mode::Limited // skips the access question (handy for testing)
        } else {
            Mode::Ask
        };
        let wake = ctx.clone();
        // The hardware scan starts at once, before anything is asked, so it never gets skipped.
        let scan = scan::start(move || wake.request_repaint());
        let tab = match arg_value("--tab").as_deref() {
            Some("findings") => Tab::Findings,
            Some("live") => Tab::Live,
            Some("bios") => Tab::Bios,
            Some("upgrades") => Tab::Upgrades,
            _ => Tab::System,
        };
        Self { data: monitor::start(move || ctx.request_repaint()), scan, tab, mode, note: None, intentional: settings::load_intentional(),
               report_note: String::new(), report_status: String::new(), pin_check: None, update: Default::default(),
               upgrades: {
                   let mut u = upgrade_tab::State::default();
                   if let Some(name) = arg_value("--sub") {
                       u.part = upgrade_tab::Part::ALL.iter().find(|(_, n)| n.eq_ignore_ascii_case(&name)).map(|p| p.0).unwrap_or(u.part);
                   }
                   u
               }, psu: Default::default() }
    }
}

fn graph(ui: &mut egui::Ui, id: &str, history: &[Sample], pick: impl Fn(&Sample) -> Option<f64>,
         max: f64, color: egui::Color32, height: f32) {
    let ys: Vec<f64> = history.iter().filter_map(pick).collect();
    let n = ys.len();
    let points: PlotPoints = ys.iter().enumerate().map(|(i, y)| [(monitor::HISTORY - n + i) as f64, *y]).collect();
    ui.scope(|ui| {
    ui.visuals_mut().override_text_color = Some(theme::line()); // the plot grid takes its colour from the text colour
    Plot::new(id)
        .height(height)
        .show_axes([false, false])
        .show_grid([true, true])
        .allow_zoom(false).allow_drag(false).allow_scroll(false).allow_boxed_zoom(false)
        .show_x(false).show_y(false).show_background(false)
        .include_y(0.0).include_y(max)
        .include_x(0.0).include_x(monitor::HISTORY as f64)
        .show(ui, |plot| {
            if n > 1 {
                plot.line(Line::new(id, points).color(color).width(2.0).fill(0.0));
            }
        });
    });
}

impl App {
    /// Scan findings with what the user's power supply adds to them.
    fn with_psu(&self) -> Vec<findings::Finding> {
        let (mut list, gpu, laptop) = {
            let s = self.scan.lock().unwrap();
            let i = &s.inventory;
            let gpu = i.nv.as_ref().map(|n| n.name.clone()).or_else(|| i.gpus.first().cloned()).unwrap_or_default();
            (s.findings.clone(), gpu, s.done && kb::is_laptop(i))
        };
        psu::fill_in(&self.psu, &mut list);
        list.extend(psu::finding(&self.psu, &gpu, laptop).filter(|_| !laptop));
        list
    }

    /// Writes the report. This runs only from the SAVE REPORT button.
    fn save_report(&mut self) {
        let mut list = self.with_psu();
        let (sections, done) = {
            let s = self.scan.lock().unwrap();
            list.extend(s.bios.clone()); // the settings to compare after a BIOS update
            (s.sections.clone(), s.done)
        };
        list.extend(self.pin_check.clone().unwrap_or_default());
        let (session, playing) = {
            let d = self.data.lock().unwrap();
            match (&d.session, &d.last_session) {
                // A game that has only just started must not replace a finished session worth keeping.
                (Some(now), last) if now.ready() || last.is_none() => (Some(now.clone()), true),
                (_, last) => (last.clone(), false),
            }
        };
        list.extend(session.iter().flat_map(session::analyze));
        findings::sort(&mut list);
        let now = chrono::Local::now();
        let text = report::build(&report::Input {
            when: now.format("%Y-%m-%d %H:%M:%S").to_string(), note: self.report_note.trim(), scan_done: done,
            sections: &sections, session, playing, findings: &list, intentional: &self.intentional,
        });
        self.report_status = match report::save(&text, &now.format("%Y-%m-%d_%H%M%S").to_string()) {
            Ok(path) => format!("SAVED: {}", path.display()),
            Err(e) => format!("NOT SAVED: {e}"),
        };
    }

    /// The answer to CHECK UPDATES, with the button that installs one.
    fn update_row(&mut self, ui: &mut egui::Ui) {
        let state = self.update.lock().unwrap().clone();
        let text = |ui: &mut egui::Ui, t: &str, c: egui::Color32| {
            ui.label(RichText::new(t).font(theme::hud(15.0)).color(c));
        };
        match state {
            update::State::Idle => {}
            update::State::Busy(what) => text(ui, what, theme::azure()),
            update::State::Note(note) => text(ui, &note, theme::ice()),
            update::State::Available(release) if !update::is_installed() => {
                ui.horizontal_wrapped(|ui| {
                    if theme::button(ui, "OPEN DOWNLOAD PAGE", theme::good(), vec2(210.0, 26.0)).clicked() {
                        update::open_download_page();
                    }
                    text(ui, &format!("VERSION {} IS AVAILABLE (YOU HAVE {}). DOWNLOAD THE NEW ZIP AND REPLACE THIS FOLDER.",
                        release.version, update::CURRENT), theme::amber());
                });
            }
            update::State::Available(release) => {
                ui.horizontal_wrapped(|ui| {
                    if theme::button(ui, "INSTALL UPDATE", theme::good(), vec2(170.0, 26.0)).clicked() {
                        let ctx = ui.ctx().clone();
                        update::install(&self.update, release.clone(), move || ctx.request_repaint());
                    }
                    text(ui, &format!("VERSION {} IS AVAILABLE (YOU HAVE {}). FRAMEPULSE WILL RESTART: SAVE A REPORT FIRST TO KEEP THIS SESSION.",
                        release.version, update::CURRENT), theme::amber());
                });
            }
            update::State::Installing => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    fn update_button(&mut self, ui: &mut egui::Ui) {
        let busy = matches!(*self.update.lock().unwrap(), update::State::Busy(_) | update::State::Installing);
        if theme::button(ui, "CHECK UPDATES", theme::muted(), vec2(150.0, 26.0)).clicked() && !busy {
            let ctx = ui.ctx().clone();
            update::check(&self.update, move || ctx.request_repaint());
        }
    }

    fn bottom_controls(&mut self, ui: &mut egui::Ui) {
        if self.mode == Mode::Limited && theme::button(ui, "ADMIN MODE", theme::azure(), vec2(150.0, 28.0)).clicked() {
            self.elevate(ui.ctx());
        }
        if self.mode != Mode::Ask {
            if theme::button(ui, if theme::is_light() { "DARK MODE" } else { "LIGHT MODE" }, theme::muted(), vec2(140.0, 28.0)).clicked() {
                theme::set_light(ui.ctx(), !theme::is_light());
            }
            if theme::button(ui, "SAVE REPORT", theme::azure(), vec2(150.0, 28.0)).clicked() {
                self.save_report();
            }
            let width = 260.0 * theme::scale(ui.ctx());
            ui.add(egui::TextEdit::singleline(&mut self.report_note).hint_text("Note for the report (e.g. Gen 5, cap 141)")
                .char_limit(120).desired_width(width));
        }
    }

    fn elevate(&mut self, ctx: &egui::Context) {
        if admin::relaunch_elevated() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close); // the elevated copy takes over
        } else {
            self.note = Some("   //  ADMIN REQUEST WAS CANCELLED");
        }
    }

    /// Verdicts of the current session once it is long enough, otherwise of the last finished one.
    fn session_findings(&self) -> Vec<findings::Finding> {
        let d = self.data.lock().unwrap();
        d.session.as_ref().filter(|s| s.ready()).or(d.last_session.as_ref()).map(session::analyze).unwrap_or_default()
    }

    /// The session as it happens, on the LIVE tab: progress, running numbers, then the verdicts.
    fn session_panel(&mut self, ui: &mut egui::Ui) {
        let (now, last, frame_status) = {
            let d = self.data.lock().unwrap();
            (d.session.clone(), d.last_session.clone(), d.frame_status)
        };
        let playing = now.is_some();
        let Some(st) = now.or(last) else { return };
        egui::Frame::new().fill(theme::glass()).stroke(egui::Stroke::new(1.0, theme::line())).inner_margin(8.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = if playing { "RECORDING SESSION" } else { "LAST SESSION" };
            ui.label(RichText::new(format!("{title}  //  {}  //  {}:{:02}", st.name, st.seconds / 60, st.seconds % 60))
                .font(theme::display(12.0)).color(theme::azure()));
            ui.label(RichText::new(st.summary()).font(theme::hud(16.0)).color(theme::text()));
            if let Some(line) = st.frame_line() {
                ui.label(RichText::new(line).font(theme::hud(18.0)).color(theme::ice()));
            }
            if playing {
                ui.label(RichText::new(frame_status).font(theme::hud(14.0)).color(theme::muted()));
            }
            // The timeline is live from the end of the warm-up, newest first.
            ui.add_space(4.0);
            ui.label(RichText::new(format!("TIMELINE  ({} CAUGHT)", st.events.len() + st.hitches.len())).font(theme::display(11.0)).color(theme::muted()));
            if st.events.is_empty() && st.hitches.is_empty() {
                let text = if playing { "Watching every second. Nothing has gone wrong so far." } else { "Nothing went wrong." };
                ui.label(RichText::new(text).font(theme::hud(15.0)).color(theme::muted()));
            }
            let lines = st.timeline(playing);
            for (at, text, on) in lines.iter().take(8) {
                ui.label(RichText::new(format!("{}:{:02}  {text}", at / 60, at % 60)).font(theme::hud(16.0))
                    .color(if *on { theme::amber() } else { theme::text() }));
            }
            if !st.ready() {
                ui.label(RichText::new(format!("FIRST VERDICT IN {} s", session::MIN_SECONDS.saturating_sub(st.seconds)))
                    .font(theme::hud(15.0)).color(theme::muted()));
                ui.add(egui::ProgressBar::new(st.seconds as f32 / session::MIN_SECONDS as f32).desired_height(6.0).fill(theme::azure()));
                return;
            }
            ui.add_space(4.0);
            ui.label(RichText::new("WHOLE-SESSION VERDICT  (UPDATES EVERY SECOND)").font(theme::display(11.0)).color(theme::muted()));
            let mut list = session::analyze(&st);
            findings::sort(&mut list);
            for f in &list {
                ui.horizontal(|ui| {
                    theme::badge(ui, f.severity.label(), f.severity.color());
                    ui.label(RichText::new(&f.title).font(theme::hud(17.0)).color(theme::ice()));
                });
            }
            if theme::button(ui, "SEE DETAILS", theme::azure(), vec2(150.0, 26.0)).clicked() {
                self.tab = Tab::Findings;
            }
        });
    }

    fn bios_tab(&mut self, ui: &mut egui::Ui) {
        let (items, done) = {
            let s = self.scan.lock().unwrap();
            (s.bios.clone(), s.done)
        };
        if !done {
            ui.label(RichText::new("READY WHEN THE HARDWARE SCAN FINISHES...").font(theme::hud(16.0)).color(theme::azure()));
            return;
        }
        ui.label(RichText::new("CLICK A LINE FOR DETAILS  |  NOTHING ON YOUR PC WAS CHANGED").font(theme::hud(15.0)).color(theme::muted()));
        ui.add_space(6.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mut unused = None; // these items are checklists, so there is nothing to mark as intentional
            for f in &items {
                finding_row(ui, f, false, false, &mut unused);
            }
            ui.add_space(10.0);
            ui.label(RichText::new("OPTIONAL  |  ONLY IF YOUR WINDOWS PIN STOPPED WORKING").font(theme::display(11.0)).color(theme::muted()));
            ui.add_space(4.0);
            match &self.pin_check {
                None => {
                    if theme::button(ui, "CHECK PIN / TPM", theme::muted(), vec2(200.0, 28.0)).clicked() {
                        self.pin_check = Some(bios::pin_check());
                    }
                }
                Some(list) => {
                    for f in list {
                        finding_row(ui, f, false, false, &mut unused);
                    }
                }
            }
        });
    }

    fn findings_tab(&mut self, ui: &mut egui::Ui) {
        use findings::Severity::*;
        let done = self.scan.lock().unwrap().done;
        let all = self.with_psu();
        if !done {
            ui.label(RichText::new("ANALYSIS RUNS WHEN THE HARDWARE SCAN FINISHES...").font(theme::hud(16.0)).color(theme::azure()));
            return;
        }
        // The current or last gaming session adds its own findings (kept in memory only).
        let mut all = all;
        {
            all.extend(self.session_findings());
        }
        findings::sort(&mut all);
        let (hidden, list): (Vec<_>, Vec<_>) = all.into_iter().partition(|f| self.intentional.contains(&f.key()));
        ui.horizontal(|ui| {
            for sev in [Critical, Warning, Good, Tip] {
                let n = list.iter().filter(|f| f.severity == sev).count();
                ui.label(RichText::new(format!("{} {n}", sev.label())).font(theme::display(12.0)).color(sev.color()));
                ui.add_space(14.0);
            }
            ui.label(RichText::new("CLICK A LINE FOR DETAILS  |  NOTHING ON YOUR PC WAS CHANGED").font(theme::hud(15.0)).color(theme::muted()));
        });
        ui.add_space(6.0);
        let mut action: Option<(bool, String)> = None; // (mark as intentional?, finding key)
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for f in &list {
                finding_row(ui, f, false, true, &mut action);
            }
            if !hidden.is_empty() {
                ui.add_space(10.0);
                ui.label(RichText::new(format!("MARKED AS INTENTIONAL ({})  |  HIDDEN FROM THE COUNTS ABOVE", hidden.len()))
                    .font(theme::display(11.0)).color(theme::muted()));
                ui.add_space(4.0);
                for f in &hidden {
                    finding_row(ui, f, true, true, &mut action);
                }
            }
        });
        if let Some((mark, key)) = action {
            if mark { self.intentional.insert(key); } else { self.intentional.remove(&key); }
            settings::save_intentional(&self.intentional);
        }
    }

    fn system_tab(&mut self, ui: &mut egui::Ui) {
        let (sections, stage, done, steps_done, steps_total) = {
            let s = self.scan.lock().unwrap();
            (s.sections.clone(), s.stage.clone(), s.done, s.steps_done, s.steps_total)
        };
        let status = if done {
            "SCAN COMPLETE  |  READ-ONLY, KEPT IN MEMORY ONLY".to_string()
        } else {
            format!("SCANNING {stage}  ({steps_done}/{steps_total})")
        };
        ui.label(RichText::new(status).font(theme::hud(16.0)).color(if done { theme::muted() } else { theme::azure() }));
        if !done {
            ui.add(egui::ProgressBar::new(steps_done as f32 / steps_total.max(1) as f32).desired_height(6.0).fill(theme::azure()));
        }
        // The one part Windows cannot report, so it is asked for here as well as on the UPGRADES tab.
        egui::Frame::new().fill(theme::glass()).stroke(egui::Stroke::new(1.0, theme::line())).inner_margin(8.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = self.psu.label().unwrap_or_else(|| "not set. Windows cannot read it".into());
            ui.label(RichText::new(format!("POWER SUPPLY  |  {title}")).font(theme::hud(17.0)).color(theme::ice()));
            psu::picker(ui, &mut self.psu);
        });
        let gap = 12.0;
        // One column on a narrow window, so values are not cut short.
        let columns = if ui.available_width() < 900.0 { 1 } else { 2 };
        let col_w = (ui.available_width() - gap * (columns - 1) as f32 - 14.0) / columns as f32;
        let height = |s: &scan::Section| 62.0 + s.rows.len() as f32 * 24.0;
        let mut cols: [Vec<&scan::Section>; 2] = [Vec::new(), Vec::new()];
        let mut used = [0.0f32; 2];
        for s in &sections {
            let c = if columns == 1 || used[0] <= used[1] { 0 } else { 1 };
            used[c] += height(s) + gap;
            cols[c].push(s);
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            ui.horizontal_top(|ui| {
                for (c, list) in cols.iter().enumerate() {
                    ui.vertical(|ui| {
                        for s in list {
                            let accent = if (c + s.rows.len()) % 2 == 0 { theme::azure() } else { theme::ice() };
                            theme::panel(ui, vec2(col_w, height(s)), &s.title, &s.tag, accent, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let widest = s.rows.iter()
                                    .map(|(l, _)| ui.painter().layout_no_wrap(l.clone(), theme::hud(15.0), theme::muted()).size().x)
                                    .fold(0.0, f32::max);
                                let label_w = (widest + 4.0).max(130.0).min(col_w * 0.55);
                                for (label, value) in &s.rows {
                                    ui.horizontal(|ui| {
                                        let (r, _) = ui.allocate_exact_size(vec2(label_w, 22.0), egui::Sense::hover());
                                        let g = theme::elided(ui, label, theme::hud(15.0), theme::muted(), label_w);
                                        ui.painter().galley(egui::pos2(r.left(), r.center().y - g.size().y / 2.0), g, theme::muted());
                                        ui.add(egui::Label::new(RichText::new(value).font(theme::hud(17.0))).truncate());
                                    });
                                }
                            });
                            ui.add_space(gap);
                        }
                    });
                }
            });
        });
    }

    fn gate(&mut self, ui: &mut egui::Ui) {
        let size = vec2(620.0, 270.0);
        let free = ui.available_size();
        ui.add_space(((free.y - size.y) / 2.0).max(0.0));
        ui.horizontal(|ui| {
            ui.add_space(((free.x - size.x) / 2.0).max(0.0));
            theme::panel(ui, size, "ACCESS LEVEL", "STEP 1 OF 1", theme::azure(), |ui| {
                ui.add_space(6.0);
                ui.label(RichText::new("FULL PERFORMANCE CHECK").font(theme::display(17.0)).color(theme::ice()));
                ui.add_space(4.0);
                ui.label(RichText::new("We use administrator rights so we can do a full performance check of your current hardware: \
                    frame timing, BIOS and firmware details, and every available sensor.").font(theme::hud(18.0)));
                ui.label(RichText::new("FramePulse stays read-only. It never changes your PC settings and uploads none of your data.")
                    .font(theme::hud(16.0)).color(theme::muted()));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if theme::button(ui, "YES - FULL ACCESS", theme::azure(), vec2(250.0, 40.0)).clicked() {
                        self.elevate(ui.ctx());
                    }
                    if theme::button(ui, "NO - LIMITED MODE", theme::muted(), vec2(250.0, 40.0)).clicked() {
                        self.mode = Mode::Limited;
                    }
                });
                if let Some(note) = self.note {
                    ui.label(RichText::new(note.trim()).font(theme::hud(15.0)).color(theme::amber()));
                }
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let (history, cpu_name, threads, gpu_name, top_mem, game) = {
            let s = self.data.lock().unwrap();
            (s.history.iter().cloned().collect::<Vec<_>>(), s.cpu_name.clone(), s.cpu_threads, s.gpu_name.clone(),
             s.top_mem.clone(), s.game.clone())
        };
        let now = history.last().cloned().unwrap_or_default();

        egui::Panel::top("top").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let k = theme::scale(ui.ctx());
                let whole = |t: &str, f: egui::FontId, c| egui::Label::new(RichText::new(t).font(f).color(c)).extend();
                ui.add(whole("FRAMEPULSE", theme::display(20.0 * k), theme::azure()));
                ui.add(whole("// SYSTEM TELEMETRY", theme::hud(16.0 * k), theme::muted()));
                if self.mode != Mode::Ask {
                    ui.add_space(24.0);
                    let attention = {
                        self.with_psu().iter().chain(self.session_findings().iter()).filter(|f| matches!(f.severity, findings::Severity::Critical | findings::Severity::Warning)
                            && !self.intentional.contains(&f.key())).count()
                    };
                    let findings_label = if attention > 0 { format!("FINDINGS ({attention})") } else { "FINDINGS".to_string() };
                    for (tab, name) in [(Tab::System, "SYSTEM".to_string()), (Tab::Findings, findings_label), (Tab::Live, "LIVE".to_string()), (Tab::Bios, "BIOS UPDATE".to_string()), (Tab::Upgrades, "UPGRADES".to_string())] {
                        let color = if self.tab == tab { theme::ice() } else { theme::muted() };
                        if theme::button(ui, &name, color, vec2(match tab { Tab::Findings => 140.0, Tab::Bios => 130.0, Tab::Live => 70.0, _ => 90.0 }, 26.0)).clicked() {
                            self.tab = tab;
                        }
                    }
                }
                // Right-aligned while there is room for it, otherwise it follows the tabs onto the next row.
                if ui.available_size_before_wrap().x >= 230.0 * k {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.update_button(ui);
                        ui.add(whole(&format!("v{}", update::CURRENT), theme::hud(14.0 * k), theme::muted()));
                    });
                } else {
                    self.update_button(ui);
                }
            });
        });

        egui::Panel::bottom("bottom").show(ui, |ui| {
            self.update_row(ui);
            if !self.report_status.is_empty() {
                ui.label(RichText::new(&self.report_status).font(theme::hud(15.0)).color(theme::ice()));
            }
            let (text, color) = match self.mode {
                Mode::Full => ("MODE: FULL  |  ADMINISTRATOR ACCESS ACTIVE", theme::azure()),
                Mode::Limited => ("MODE: LIMITED  |  FRAME TIMING AND SOME DETAILS NEED ADMIN MODE", theme::amber()),
                Mode::Ask => ("MODE: WAITING FOR YOUR CHOICE", theme::muted()),
            };
            let status = |ui: &mut egui::Ui, note: Option<&str>| {
                ui.label(RichText::new(text).font(theme::hud(15.0)).color(color));
                if let Some(note) = note {
                    ui.label(RichText::new(note).font(theme::hud(15.0)).color(theme::amber()));
                }
            };
            // One row on a wide window; otherwise the status gets its own line and the controls wrap below it.
            if ui.available_width() >= 1140.0 * theme::scale(ui.ctx()) {
                ui.horizontal(|ui| {
                    status(ui, self.note);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.bottom_controls(ui));
                });
            } else {
                ui.horizontal_wrapped(|ui| status(ui, self.note));
                ui.horizontal_wrapped(|ui| self.bottom_controls(ui));
            }
        });

        if self.mode == Mode::Ask {
            egui::CentralPanel::default().show(ui, |ui| self.gate(ui));
            return;
        }

        if self.tab == Tab::System {
            egui::CentralPanel::default().show(ui, |ui| self.system_tab(ui));
            return;
        }
        if self.tab == Tab::Findings {
            egui::CentralPanel::default().show(ui, |ui| self.findings_tab(ui));
            return;
        }

        if self.tab == Tab::Bios {
            egui::CentralPanel::default().show(ui, |ui| self.bios_tab(ui));
            return;
        }

        if self.tab == Tab::Upgrades {
            let session = {
                let d = self.data.lock().unwrap();
                d.session.clone().filter(|s| s.ready()).or_else(|| d.last_session.clone())
            };
            let vram = now.gpu.as_ref().map(|g| g.vram_total_mb / 1024.0);
            egui::CentralPanel::default().show(ui, |ui| upgrade_tab::show(ui, &mut self.upgrades, &mut self.psu, &self.scan, session, vram));
            return;
        }

        egui::CentralPanel::default().show(ui, |ui| {
            let gap = 12.0;
            let size = vec2((ui.available_width() - gap - 14.0) / 2.0, ((ui.available_height() - 2.0 * gap) / 3.0).max(215.0));
            let graph_h = (size.y - 112.0).max(40.0);
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            game_banner(ui, &game);
            self.session_panel(ui);
            ui.horizontal_top(|ui| {
                theme::panel(ui, size, "CPU", &format!("{cpu_name}  {threads}T"), theme::azure(), |ui| {
                    ui.horizontal(|ui| {
                        theme::readout(ui, "TOTAL LOAD", &format!("{:.0}%", now.cpu_total), theme::level(now.cpu_total));
                        ui.add_space(20.0);
                        theme::readout(ui, "BUSIEST THREAD", &format!("{:.0}%", now.cpu_busiest), theme::level(now.cpu_busiest));
                    });
                    graph(ui, "cpu", &history, |s| Some(s.cpu_total), 100.0, theme::azure(), graph_h);
                });
                theme::panel(ui, size, "GPU", gpu_name.as_deref().unwrap_or("NO NVIDIA SENSOR"), theme::ice(), |ui| {
                    match &now.gpu {
                        Some(g) => ui.horizontal(|ui| {
                            theme::readout(ui, "LOAD", &format!("{:.0}%", g.util), theme::level(g.util));
                            ui.add_space(14.0);
                            theme::readout(ui, "TEMP", &format!("{:.0} C", g.temp), theme::level(g.temp / 0.9));
                            ui.add_space(14.0);
                            theme::readout(ui, "CLOCK", &format!("{:.0} MHz", g.clock_mhz), theme::text());
                            ui.add_space(14.0);
                            theme::readout(ui, "POWER", &format!("{:.0} W", g.power_w), theme::text());
                        }).response,
                        None => ui.label(RichText::new("GPU live data needs an NVIDIA card").font(theme::hud(16.0)).color(theme::muted())),
                    };
                    graph(ui, "gpu", &history, |s| s.gpu.as_ref().map(|g| g.util), 100.0, theme::ice(), graph_h);
                });
            });
            ui.horizontal_top(|ui| {
                theme::panel(ui, size, "MEMORY", "SYSTEM RAM", theme::azure(), |ui| {
                    ui.horizontal(|ui| {
                        theme::readout(ui, "IN USE", &format!("{:.0}%", now.ram_pct), theme::level(now.ram_pct));
                        ui.add_space(20.0);
                        theme::readout(ui, "USED", &format!("{:.1} / {:.0} GB", now.ram_used_gb, now.ram_total_gb), theme::text());
                        ui.add_space(20.0);
                        theme::readout(ui, "FREE", &format!("{:.1} GB", (now.ram_total_gb - now.ram_used_gb).max(0.0)), theme::text());
                    });
                    graph(ui, "ram", &history, |s| Some(s.ram_pct), 100.0, theme::azure(), graph_h);
                });
                theme::panel(ui, size, "VIDEO MEMORY", "VRAM", theme::ice(), |ui| {
                    let vram = now.gpu.as_ref().map(|g| 100.0 * g.vram_used_mb / g.vram_total_mb.max(1.0)).unwrap_or(0.0);
                    ui.horizontal(|ui| {
                        theme::readout(ui, "IN USE", &format!("{vram:.0}%"), theme::level(vram));
                        ui.add_space(20.0);
                        if let Some(g) = &now.gpu {
                            theme::readout(ui, "USED", &format!("{:.1} / {:.0} GB", g.vram_used_mb / 1024.0, g.vram_total_mb / 1024.0), theme::text());
                        }
                    });
                    graph(ui, "vram", &history, |s| s.gpu.as_ref().map(|g| 100.0 * g.vram_used_mb / g.vram_total_mb.max(1.0)),
                          100.0, theme::ice(), graph_h);
                });
            });
            ui.horizontal_top(|ui| {
                theme::panel(ui, size, "PROGRAM I/O", "FILES AND NETWORK", theme::azure(), |ui| {
                    let total = now.disk_read_mb_s + now.disk_write_mb_s;
                    ui.horizontal(|ui| {
                        theme::readout(ui, "READ", &format!("{:.1} MB/s", now.disk_read_mb_s), theme::azure());
                        ui.add_space(20.0);
                        theme::readout(ui, "WRITE", &format!("{:.1} MB/s", now.disk_write_mb_s), theme::azure());
                    });
                    let peak = history.iter().map(|s| s.disk_read_mb_s + s.disk_write_mb_s).fold(10.0, f64::max).max(total);
                    graph(ui, "disk", &history, |s| Some(s.disk_read_mb_s + s.disk_write_mb_s), peak, theme::azure(), graph_h);
                });
                theme::panel(ui, size, "TOP MEMORY USERS", "BY PROGRAM", theme::ice(), |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    let biggest = top_mem.first().map(|t| t.1).unwrap_or(1.0).max(0.1);
                    for (name, gb, count) in &top_mem {
                        let label = if *count > 1 { format!("{name} x{count}") } else { name.clone() };
                        theme::bar_row(ui, &label, &format!("{gb:.2} GB"), (gb / biggest) as f32, theme::ice());
                    }
                });
            });
            });
        });
    }
}

/// Says which game is being watched, or that none is. Detection is explained so a missing game is never a mystery.
fn game_banner(ui: &mut egui::Ui, game: &Option<game::Game>) {
    egui::Frame::new().fill(theme::glass()).stroke(egui::Stroke::new(1.0, theme::line())).inner_margin(8.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| match game {
            Some(g) => {
                theme::badge(ui, "GAME", theme::good());
                ui.label(RichText::new(&g.name).font(theme::hud(19.0)).color(theme::ice()));
                let window = if g.covers_screen { "FULLSCREEN / BORDERLESS" } else if g.foreground { "WINDOWED" } else { "IN THE BACKGROUND" };
                ui.label(RichText::new(format!("GPU 3D {:.0}%  |  VRAM {:.1} GB  |  {window}  |  {}:{:02}", g.gpu_3d, g.vram_gb, g.seconds / 60, g.seconds % 60))
                    .font(theme::hud(16.0)).color(theme::muted()));
            }
            None => {
                theme::badge(ui, "IDLE", theme::muted());
                ui.label(RichText::new("NO GAME DETECTED").font(theme::hud(19.0)).color(theme::muted()));
                ui.label(RichText::new("A game is found by its GPU use, not by a list, and is never touched").font(theme::hud(15.0)).color(theme::muted()));
            }
        });
    });
}

/// One expandable finding. Non-good findings can be marked as intentional (and restored later).
fn finding_row(ui: &mut egui::Ui, f: &findings::Finding, hidden: bool, can_mark: bool, action: &mut Option<(bool, String)>) {
    let id = ui.make_persistent_id(("finding", &f.id));
    let mut open = ui.data_mut(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    egui::Frame::new().fill(theme::glass()).stroke(egui::Stroke::new(1.0, theme::line())).inner_margin(8.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        // Category and source sit on the right, or drop to their own line when the title needs the room.
        // Decided from the measured widths, before anything is placed.
        let tail = format!("{}  |  {}", f.category.to_uppercase(), f.source);
        let width = |t: &str, size: f32| ui.painter().layout_no_wrap(t.to_string(), theme::hud(size), theme::muted()).size().x;
        let fits = 86.0 + width(&f.title, 19.0) + width(&tail, 14.0) + 32.0 <= ui.available_width();
        let tail = RichText::new(tail).font(theme::hud(14.0)).color(theme::muted());
        let head = ui.horizontal_wrapped(|ui| {
            theme::badge(ui, f.severity.label(), if hidden { theme::muted() } else { f.severity.color() });
            ui.label(RichText::new(&f.title).font(theme::hud(19.0)).color(if hidden { theme::muted() } else { theme::ice() }));
            if fits {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(tail));
            } else {
                ui.end_row();
                ui.label(tail);
            }
        });
        if ui.interact(head.response.rect, id.with("click"), egui::Sense::click()).clicked() {
            open = !open;
        }
        if open {
            ui.add_space(4.0);
            for (label, text) in [("WHAT", &f.what), ("WHY IT MATTERS", &f.why), ("EXPECTED IMPACT", &f.impact)] {
                if !text.is_empty() {
                    ui.label(RichText::new(label).font(theme::hud(13.0)).color(theme::muted()));
                    ui.label(RichText::new(text).font(theme::hud(17.0)));
                }
            }
            if !f.steps.is_empty() {
                ui.label(RichText::new("STEPS").font(theme::hud(13.0)).color(theme::muted()));
                for (i, step) in f.steps.iter().enumerate() {
                    ui.label(RichText::new(format!("{}.  {step}", i + 1)).font(theme::hud(17.0)));
                }
            }
            if !f.undo.is_empty() {
                ui.label(RichText::new(format!("UNDO:  {}", f.undo)).font(theme::hud(16.0)).color(theme::muted()));
            }
            if hidden {
                ui.add_space(4.0);
                if theme::button(ui, "RESTORE", theme::azure(), vec2(150.0, 28.0)).clicked() {
                    *action = Some((false, f.key()));
                }
            } else if can_mark && f.severity != findings::Severity::Good {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if theme::button(ui, "MARK AS INTENTIONAL", theme::azure(), vec2(240.0, 28.0)).clicked() {
                        *action = Some((true, f.key()));
                    }
                    ui.label(RichText::new("Use this if you chose this setting on purpose. It comes back if the setting changes.")
                        .font(theme::hud(15.0)).color(theme::muted()));
                });
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(id, open));
    ui.add_space(4.0);
}

/// Value after a command-line option, e.g. `--tab findings`.
fn arg_value(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("FramePulse")
        .with_inner_size([1180.0, 840.0])
        .with_min_inner_size([760.0, 520.0]);
    // Test options: place the window on a chosen monitor and keep it from stealing focus from a running game.
    if let Some((x, y)) = arg_value("--at").and_then(|v| v.split_once(',').map(|(a, b)| (a.to_string(), b.to_string()))) {
        if let (Ok(x), Ok(y)) = (x.trim().parse::<f32>(), y.trim().parse::<f32>()) {
            viewport = viewport.with_position([x, y]);
        }
    }
    if let Some((w, h)) = arg_value("--size").and_then(|v| v.split_once(',').map(|(a, b)| (a.to_string(), b.to_string()))) {
        if let (Ok(w), Ok(h)) = (w.trim().parse::<f32>(), h.trim().parse::<f32>()) {
            viewport = viewport.with_inner_size([w, h]);
        }
    }
    if std::env::args().any(|a| a == "--no-focus") {
        viewport = viewport.with_active(false);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let result = eframe::run_native("FramePulse", options, Box::new(|cc| Ok(Box::new(App::new(cc)))));
    frames::shutdown();
    result
}

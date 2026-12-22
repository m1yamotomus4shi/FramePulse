//! The power supply. Windows cannot read it, so the user says which one it is. Kept in memory only.
use eframe::egui::{self, RichText, vec2};

use crate::findings::{Finding, Severity::Warning};
use crate::{kb, opendb, theme, widgets};

/// How many matches the search shows at once, so a list of thousands stays quick.
const SHOWN: usize = 40;

pub const RATINGS: [&str; 7] = ["Not certified", "White", "Bronze", "Silver", "Gold", "Platinum", "Titanium"];

#[derive(Default)]
pub struct State {
    /// What the user chose or typed; None until a wattage is known.
    pub watts: Option<u32>,
    pub rating: Option<usize>, // into RATINGS
    pub model: String,
    pub filter: String,
    typed_watts: String,
    /// The choice is made: the search and the boxes are put away until CHANGE is pressed.
    chosen: bool,
}

impl State {
    pub fn set(&mut self, model: String, watts: u32, rating: &str) {
        self.model = model;
        self.watts = Some(watts);
        self.typed_watts = watts.to_string();
        self.rating = RATINGS.iter().position(|r| *r == rating);
        self.chosen = true;
    }

    pub fn label(&self) -> Option<String> {
        let watts = self.watts?;
        let name = if self.model.trim().is_empty() { "Power supply" } else { self.model.trim() };
        let rating = match self.rating { Some(0) => ", not certified".to_string(), Some(r) => format!(", 80 PLUS {}", RATINGS[r]), None => String::new() };
        Some(format!("{name}: {watts} W{rating}"))
    }
}

/// A wattage typed by hand; only figures a PC power supply could have.
fn typed(text: &str) -> Option<u32> {
    text.trim().trim_end_matches(['w', 'W']).trim().parse().ok().filter(|w| (200..=3000).contains(w))
}

/// Search the database, or type it in.
pub fn picker(ui: &mut egui::Ui, s: &mut State) {
    let text = |t: &str| RichText::new(t).font(theme::hud(15.0)).color(theme::muted());
    if s.chosen && s.watts.is_some() {
        if theme::button(ui, "CHANGE", theme::azure(), vec2(110.0, 24.0)).clicked() {
            s.chosen = false;
        }
        return;
    }
    let list = &opendb::db().psus;
    ui.horizontal_wrapped(|ui| {
        ui.label(text(&format!("FIND YOUR POWER SUPPLY ({} KNOWN)", list.len())));
        ui.add(egui::TextEdit::singleline(&mut s.filter).hint_text("brand, model or wattage").char_limit(60).desired_width(300.0));
    });
    if !s.filter.trim().is_empty() {
        let found: Vec<&opendb::Psu> = list.iter().filter(|p| widgets::matches(&format!("{} {}w", p.name, p.watts), &s.filter)).collect();
        egui::ScrollArea::vertical().id_salt("psu_results").max_height(170.0).show(ui, |ui| {
            for p in found.iter().take(SHOWN) {
                if ui.selectable_label(false, RichText::new(format!("{}  |  {} W", p.name, p.watts)).font(theme::hud(16.0))).clicked() {
                    s.set(p.name.clone(), p.watts, &p.rating);
                    s.filter.clear();
                }
            }
        });
        if found.len() > SHOWN {
            ui.label(text(&format!("{} more: type more of the name", found.len() - SHOWN)));
        } else if found.is_empty() {
            ui.label(text("Nothing matches. Type it in below."));
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(text("NOT LISTED? MODEL"));
        ui.add(egui::TextEdit::singleline(&mut s.model).hint_text("on its label").char_limit(60).desired_width(200.0));
        ui.label(text("WATTS"));
        if ui.add(egui::TextEdit::singleline(&mut s.typed_watts).hint_text("e.g. 750").char_limit(6).desired_width(70.0)).changed() {
            s.watts = typed(&s.typed_watts);
        }
        ui.label(text("80 PLUS"));
        egui::ComboBox::from_id_salt("psu_rating").selected_text(s.rating.map(|r| RATINGS[r]).unwrap_or("choose")).show_ui(ui, |ui| {
            for (i, r) in RATINGS.iter().enumerate() {
                ui.selectable_value(&mut s.rating, Some(i), *r);
            }
        });
        // Typed by hand: putting the boxes away on the first valid number would cut the typing short.
        if s.watts.is_some() && theme::button(ui, "DONE", theme::good(), vec2(90.0, 24.0)).clicked() {
            s.chosen = true;
        }
    });
}

/// What the PSU means for this graphics card, once both are known.
pub fn finding(s: &State, gpu_name: &str, laptop: bool) -> Option<Finding> {
    let (watts, label) = (s.watts?, s.label()?);
    let need = kb::gpu_spec(gpu_name, laptop).psu_w?;
    let why = "The card maker's suggested figure covers the whole PC, including short power spikes. Wattage is what you entered; FramePulse cannot test the unit itself.";
    Some(if watts < need {
        Finding::new("psu_size", Warning, "Hardware", format!("Power supply is {watts} W, {need} W is suggested for your graphics card"))
            .what(format!("{label}. Suggested for {gpu_name}: at least {need} W.")).why(why)
            .impact("Possible sudden shutdowns or restarts under load.")
            .steps(&["If the PC is stable, watch for sudden restarts while gaming.", "When you next buy parts, include a power supply of at least the suggested wattage."])
            .source("Your entry and the card's specification")
    } else {
        Finding::good("psu_size", "Hardware", format!("Power supply is large enough: {watts} W ({need} W suggested)"),
            format!("{label}. {why}"))
    })
}

/// Replaces "cannot be read from Windows" notes with what the user entered.
pub fn fill_in(s: &State, list: &mut [Finding]) {
    let Some(label) = s.label() else { return };
    for f in list {
        for field in [&mut f.what, &mut f.why, &mut f.impact] {
            *field = field.replace("the real rating cannot be read from Windows.", &format!("you entered: {label}."))
                .replace("(cannot be read from Windows)", &format!("(yours: {label})"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::Severity;

    #[test]
    fn too_small_and_big_enough() {
        let mut s = State::default();
        assert!(finding(&s, "NVIDIA GeForce RTX 5070 Ti", false).is_none(), "nothing is said until the user says what they have");
        s.set("X".into(), 650, "Gold");
        assert_eq!(finding(&s, "NVIDIA GeForce RTX 5070 Ti", false).unwrap().severity, Severity::Warning);
        s.set("X".into(), 850, "Gold");
        assert_eq!(finding(&s, "NVIDIA GeForce RTX 5070 Ti", false).unwrap().severity, Severity::Good);
        assert_eq!((typed("750 W"), typed("75"), typed("abc")), (Some(750), None, None));
    }
}

//! Searchable drop-down lists, and the country list with its flags.
use std::sync::OnceLock;

use eframe::egui::{self, RichText, vec2};

use crate::theme;

const FLAG: [usize; 2] = [24, 16];
const ROW: f32 = 24.0;
/// Flag pictures from flagcdn.com (public domain), in the order of countries.tsv, as raw RGBA.
const FLAGS: &[u8] = include_bytes!("../assets/data/flags.rgba");

pub struct Country {
    pub code: &'static str,
    pub name: &'static str,
}

pub fn countries() -> &'static [Country] {
    static LIST: OnceLock<Vec<Country>> = OnceLock::new();
    LIST.get_or_init(|| include_str!("../assets/data/countries.tsv").lines()
        .filter_map(|l| l.trim_end().split_once('\t').map(|(code, name)| Country { code, name })).collect())
}

fn flag(ui: &mut egui::Ui, index: usize) {
    let id = egui::Id::unique(("flag", index));
    let texture: egui::TextureHandle = ui.data_mut(|d| d.get_temp(id)).unwrap_or_else(|| {
        let bytes = FLAG[0] * FLAG[1] * 4;
        let pixels = FLAGS.get(index * bytes..(index + 1) * bytes).map(|p| egui::ColorImage::from_rgba_unmultiplied(FLAG, p))
            .unwrap_or_else(|| egui::ColorImage::filled(FLAG, egui::Color32::TRANSPARENT));
        let texture = ui.ctx().load_texture(format!("flag{index}"), pixels, egui::TextureOptions::LINEAR);
        ui.data_mut(|d| d.insert_temp(id, texture.clone()));
        texture
    });
    ui.add(egui::Image::new((texture.id(), vec2(FLAG[0] as f32, FLAG[1] as f32))));
}

/// Every typed word must appear somewhere in the text.
pub fn matches(text: &str, filter: &str) -> bool {
    let text = text.to_lowercase();
    filter.to_lowercase().split_whitespace().all(|w| text.contains(w))
}

/// A drop-down with a search box. Returns the index picked this frame.
fn combo(ui: &mut egui::Ui, id: &str, shown: &str, width: f32, filter: &mut String, items: &[&str],
         mut icon: impl FnMut(&mut egui::Ui, usize)) -> Option<usize> {
    let mut picked = None;
    egui::ComboBox::from_id_salt(id).selected_text(RichText::new(shown).font(theme::hud(16.0))).width(width).height(380.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            ui.set_min_width(width);
            ui.add(egui::TextEdit::singleline(filter).hint_text("type to search").desired_width(width - 10.0));
            let found: Vec<usize> = (0..items.len()).filter(|i| matches(items[*i], filter)).collect();
            if found.is_empty() {
                ui.label(RichText::new("Nothing matches").font(theme::hud(15.0)).color(theme::muted()));
            }
            // Only the rows in view are built: with 250 countries and their flags, building them all made the list drag.
            // The usual couple of rows per wheel notch is a long way through 250 countries.
            egui::ScrollArea::vertical().id_salt((id, "rows")).max_height(300.0).wheel_scroll_multiplier(vec2(1.0, 3.0)).show_rows(ui, ROW, found.len(), |ui, range| {
                for &i in &found[range] {
                    ui.allocate_ui_with_layout(vec2(width, ROW), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_height(ROW);
                        icon(ui, i);
                        if ui.selectable_label(items[i] == shown, RichText::new(items[i]).font(theme::hud(16.0))).clicked() {
                            picked = Some(i);
                        }
                    });
                }
            });
            if picked.is_some() {
                filter.clear();
                ui.close();
            }
        });
    picked
}

pub fn search(ui: &mut egui::Ui, id: &str, shown: &str, width: f32, filter: &mut String, items: &[&str]) -> Option<usize> {
    combo(ui, id, shown, width, filter, items, |_, _| {})
}

/// The country drop-down, each entry with its flag.
pub fn country(ui: &mut egui::Ui, selected: &mut Option<usize>, filter: &mut String) {
    let list = countries();
    let names: Vec<&str> = list.iter().map(|c| c.name).collect();
    if let Some(i) = *selected {
        flag(ui, i);
    }
    let shown = selected.map(|i| list[i].name).unwrap_or("choose your country");
    if let Some(i) = combo(ui, "country", shown, 220.0, filter, &names, flag) {
        *selected = Some(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_country_has_a_flag_and_search_finds_it() {
        assert_eq!(FLAGS.len(), countries().len() * FLAG[0] * FLAG[1] * 4);
        assert!(countries().iter().any(|c| c.code == "do" && matches(c.name, "domin rep")));
        assert!(!matches("Canada", "xyz"));
    }
}

//! HUD look: deep blue glass, light-blue linework with a soft glow, chamfered double-line frames.
//! Inspired by sci-fi game menus (Star Citizen, Mass Effect, KOTOR, early Alienware); copies none of them.
//! Amber and red are reserved for warnings so they always stand out.
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect, Response, Stroke, Ui, Vec2, pos2, vec2};

static LIGHT: AtomicBool = AtomicBool::new(false);

pub fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// One colour of the palette in each theme: (dark, light).
fn pick(dark: (u8, u8, u8), light: (u8, u8, u8)) -> Color32 {
    let (r, g, b) = if is_light() { light } else { dark };
    Color32::from_rgb(r, g, b)
}

pub fn bg() -> Color32 { pick((3, 10, 20), (228, 237, 246)) }
pub fn glass() -> Color32 { pick((7, 22, 38), (250, 253, 255)) }
pub fn glass_hi() -> Color32 { pick((12, 38, 62), (216, 232, 247)) }
pub fn azure() -> Color32 { pick((118, 204, 255), (0, 98, 168)) } // main accent
pub fn ice() -> Color32 { pick((196, 238, 255), (8, 50, 92)) } // stronger secondary
pub fn line() -> Color32 { pick((40, 104, 148), (138, 176, 204)) }
pub fn good() -> Color32 { pick((104, 226, 170), (0, 122, 80)) }
pub fn amber() -> Color32 { pick((255, 176, 52), (156, 88, 0)) }
pub fn red() -> Color32 { pick((255, 84, 78), (190, 30, 26)) }
pub fn text() -> Color32 { pick((206, 236, 250), (20, 42, 64)) }
pub fn muted() -> Color32 { pick((104, 150, 182), (74, 104, 132)) }

/// Controls grow and shrink with the window, within limits that stay readable.
pub fn scale(ctx: &egui::Context) -> f32 {
    (ctx.content_rect().width() / 1180.0).clamp(0.85, 1.3)
}

/// One line of text that ends in "..." instead of running into what is next to it.
pub fn elided(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    ui.painter().layout_job(job)
}

/// Light blue when healthy, amber when high, red at the limit.
pub fn level(pct: f64) -> Color32 {
    if pct >= 92.0 { red() } else if pct >= 75.0 { amber() } else { azure() }
}

pub fn display(size: f32) -> FontId { FontId::new(size, FontFamily::Name("display".into())) }
pub fn hud(size: f32) -> FontId { FontId::new(size, FontFamily::Name("hud".into())) }

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("orbitron".into(), std::sync::Arc::new(FontData::from_static(include_bytes!("../assets/fonts/Orbitron.ttf"))));
    fonts.font_data.insert("rajdhani".into(), std::sync::Arc::new(FontData::from_static(include_bytes!("../assets/fonts/Rajdhani-SemiBold.ttf"))));
    fonts.families.insert(FontFamily::Name("display".into()), vec!["orbitron".into()]);
    fonts.families.insert(FontFamily::Name("hud".into()), vec!["rajdhani".into()]);
    fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "rajdhani".into());
    ctx.set_fonts(fonts);
}

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    apply(ctx);
}

pub fn set_light(ctx: &egui::Context, light: bool) {
    LIGHT.store(light, Ordering::Relaxed);
    apply(ctx);
}

fn apply(ctx: &egui::Context) {
    ctx.set_theme(if is_light() { egui::Theme::Light } else { egui::Theme::Dark });
    ctx.all_styles_mut(|style| {
        let mut v = if is_light() { egui::Visuals::light() } else { egui::Visuals::dark() };
        v.panel_fill = bg();
        v.window_fill = glass();
        v.extreme_bg_color = if is_light() { Color32::WHITE } else { Color32::from_rgb(2, 7, 14) };
        v.override_text_color = Some(text());
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, line());
        style.visuals = v;
        style.spacing.item_spacing = vec2(8.0, 6.0);
    });
}

fn chamfer(rect: Rect, c: f32) -> Vec<Pos2> {
    vec![
        pos2(rect.left() + c, rect.top()), rect.right_top(), pos2(rect.right(), rect.bottom() - c),
        pos2(rect.right() - c, rect.bottom()), rect.left_bottom(), pos2(rect.left(), rect.top() + c),
    ]
}

/// A chamfered HUD panel: glow, outer and inner frame lines, a title tab and corner ticks.
pub fn panel(ui: &mut Ui, size: Vec2, title: &str, tag: &str, accent: Color32, body: impl FnOnce(&mut Ui)) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let p = ui.painter();
    let glow = |a: u8| Stroke::new(5.0, Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), a));
    p.add(egui::Shape::closed_line(chamfer(rect, 18.0), glow(18)));
    p.add(egui::Shape::convex_polygon(chamfer(rect, 18.0), glass(), Stroke::new(1.4, line())));
    p.add(egui::Shape::closed_line(chamfer(rect.shrink(4.0), 15.0), Stroke::new(0.8, pick((22, 62, 94), (198, 218, 234)))));
    // title strip
    let strip = Rect::from_min_max(pos2(rect.left() + 20.0, rect.top() + 6.0), pos2(rect.right() - 20.0, rect.top() + 24.0));
    p.rect_filled(strip, 2.0, glass_hi());
    let (l, t, r, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    p.line_segment([pos2(l + 20.0, t + 24.0), pos2(l + 110.0, t + 24.0)], Stroke::new(2.0, accent));
    p.line_segment([pos2(l, t + 18.0), pos2(l + 18.0, t)], Stroke::new(2.4, accent));
    p.line_segment([pos2(r, b - 18.0), pos2(r - 18.0, b)], Stroke::new(2.4, accent));
    for i in 0..4 {
        let x = r - 30.0 - i as f32 * 7.0;
        p.line_segment([pos2(x, b - 6.0), pos2(x - 4.0, b - 10.0)], Stroke::new(1.2, line()));
    }
    let used = p.text(pos2(l + 28.0, t + 15.0), egui::Align2::LEFT_CENTER, title, display(11.5), accent);
    let tag = elided(ui, tag, hud(14.0), muted(), r - 28.0 - used.right() - 12.0);
    ui.painter().galley(pos2(r - 28.0 - tag.size().x, t + 15.0 - tag.size().y / 2.0), tag, muted());
    let inner = Rect::from_min_max(pos2(l + 16.0, t + 32.0), pos2(r - 16.0, b - 14.0));
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)), body);
}

/// Big number with a small label above it.
pub fn readout(ui: &mut Ui, label: &str, value: &str, color: Color32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.label(egui::RichText::new(label).font(hud(13.0)).color(muted()));
        let size = 32.0 * scale(ui.ctx());
        ui.label(egui::RichText::new(value).font(hud(size)).color(color));
    });
}

/// Chamfered HUD button. `size` is for the default window; it scales with the window and never cuts off its text.
pub fn button(ui: &mut Ui, text: &str, accent: Color32, size: Vec2) -> Response {
    let k = scale(ui.ctx());
    let font = display(12.0 * k);
    let needed = ui.painter().layout_no_wrap(text.to_string(), font.clone(), accent).size().x + 24.0 * k;
    let (rect, resp) = ui.allocate_exact_size(vec2((size.x * k).max(needed), size.y * k), egui::Sense::click());
    let fill = if resp.is_pointer_button_down_on() { glass_hi() } else if resp.hovered() { pick((10, 32, 52), (232, 244, 255)) } else { glass() };
    let pts = vec![pos2(rect.left() + 10.0, rect.top()), rect.right_top(), pos2(rect.right(), rect.bottom() - 10.0),
                   pos2(rect.right() - 10.0, rect.bottom()), rect.left_bottom(), pos2(rect.left(), rect.top() + 10.0)];
    let p = ui.painter();
    if resp.hovered() {
        p.add(egui::Shape::closed_line(pts.clone(), Stroke::new(5.0, Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 40))));
    }
    p.add(egui::Shape::convex_polygon(pts, fill, Stroke::new(1.4, accent)));
    p.text(rect.center(), egui::Align2::CENTER_CENTER, text, font, if resp.hovered() { ice() } else { accent });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// One row of a ranked list: name, a bar scaled to `fraction` (0..1) and a value on the right.
pub fn bar_row(ui: &mut Ui, name: &str, value: &str, fraction: f32, color: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 20.0), egui::Sense::hover());
    let p = ui.painter();
    let bar = Rect::from_min_max(pos2(rect.left() + 190.0, rect.top() + 5.0), pos2(rect.right() - 110.0, rect.bottom() - 5.0));
    p.rect_filled(bar, 1.0, pick((12, 34, 54), (214, 229, 242)));
    let mut fill = bar;
    fill.set_width(bar.width() * fraction.clamp(0.0, 1.0));
    p.rect_filled(fill, 1.0, color);
    p.text(rect.right_center(), egui::Align2::RIGHT_CENTER, value, hud(16.0), color);
    let name = elided(ui, name, hud(16.0), text(), 182.0);
    ui.painter().galley(pos2(rect.left(), rect.center().y - name.size().y / 2.0), name, text());
}

/// Small coloured label such as CRITICAL / WARNING / good().
pub fn badge(ui: &mut Ui, text: &str, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(86.0, 22.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2.0, Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 32));
    p.rect_stroke(rect, 2.0, Stroke::new(1.0, color), egui::StrokeKind::Inside);
    p.text(rect.center(), egui::Align2::CENTER_CENTER, text, display(10.5), color);
}

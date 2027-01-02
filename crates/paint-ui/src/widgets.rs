//! Pieces of the window that several places use.

use eframe::egui::{self, Color32, Stroke};
use egui_phosphor::regular as icon;

use crate::theme;

/// The height of one tool in the strip: its icon over its name.
const TOOL: f32 = 46.0;
/// As above, without the name.
const SLIM_TOOL: f32 = 36.0;
/// Width of the names of settings that are below each other.
const LABELS: f32 = 84.0;
/// The same for the number beside a slider.
const NUMBER: f32 = 58.0;

/// A tool in the strip: its icon over its name, or only the icon.
pub fn tool_button(ui: &mut egui::Ui, is_chosen: bool, picture: &str, label: &str, is_slim: bool) -> egui::Response {
    let size = egui::vec2(ui.available_width(), if is_slim { SLIM_TOOL } else { TOOL });
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, is_chosen, label));
    let style = ui.style().interact_selectable(&response, is_chosen);
    if is_chosen || response.hovered() {
        ui.painter().rect_filled(rect, style.corner_radius, style.weak_bg_fill);
    }
    let (painter, colour) = (ui.painter(), style.text_color());
    let line = |height: f32, text: &str, size: f32| {
        let at = egui::pos2(rect.center().x, rect.top() + height);
        painter.text(at, egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(size), colour);
    };
    if is_slim {
        line(SLIM_TOOL / 2.0, picture, 22.0);
    } else {
        line(17.0, picture, 22.0);
        line(36.0, label, 11.0);
    }
    response
}

/// Something that is on or off. It looks like a button either way: with an outline and a hollow dot while it is off.
pub fn switch(ui: &mut egui::Ui, is_on: &mut bool, label: &str) -> egui::Response {
    const DOT: f32 = 7.0;
    const GAP: f32 = 6.0;
    let text = ui.painter().layout_no_wrap(
        label.to_owned(),
        egui::TextStyle::Button.resolve(ui.style()),
        Color32::PLACEHOLDER,
    );
    let padding = ui.spacing().button_padding;
    let size = text.size() + 2.0 * padding + egui::vec2(DOT + GAP, 0.0);
    let (rect, mut response) =
        ui.allocate_at_least(size.max(egui::vec2(0.0, ui.spacing().interact_size.y)), egui::Sense::click());
    if response.clicked() {
        *is_on = !*is_on;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), *is_on, label));
    let style = ui.style().interact_selectable(&response, *is_on);
    let edge = if *is_on { style.bg_stroke } else { Stroke::new(1.0, theme::palette(ui.ctx()).switch_edge) };
    let fill = if *is_on || response.hovered() { style.weak_bg_fill } else { Color32::TRANSPARENT };
    let (painter, colour) = (ui.painter(), style.text_color());
    painter.rect(rect, style.corner_radius, fill, edge, egui::StrokeKind::Inside);
    let dot = rect.left_center() + egui::vec2(padding.x + DOT / 2.0, 0.0);
    painter.circle(dot, DOT / 2.0 - 0.75, if *is_on { colour } else { Color32::TRANSPARENT }, Stroke::new(1.5, colour));
    painter.galley(egui::pos2(dot.x + DOT / 2.0 + GAP, rect.center().y - text.size().y / 2.0), text, colour);
    response
}

/// One of several things that can be chosen, which looks like a button also while another one is.
pub fn choice(ui: &mut egui::Ui, is_chosen: bool, label: impl Into<egui::WidgetText>) -> egui::Response {
    ui.add(egui::Button::new(label.into()).selected(is_chosen))
}

/// The name of a setting and what it is set with: after each other in a row, or on a line of their own in a panel, where
/// the sliders are as long as fits.
pub fn setting<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    if !ui.layout().is_vertical() {
        ui.label(label);
        return add(ui);
    }
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(LABELS, ui.spacing().interact_size.y), egui::Sense::hover());
        let font = egui::TextStyle::Body.resolve(ui.style());
        ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, label, font, ui.visuals().text_color());
        ui.spacing_mut().interact_size.x = NUMBER;
        ui.spacing_mut().slider_width = (ui.available_width() - NUMBER - ui.spacing().item_spacing.x).max(40.0);
        add(ui)
    })
    .inner
}

/// Things that stay beside each other in a panel too.
pub fn group<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    if ui.layout().is_vertical() { ui.horizontal_wrapped(add).inner } else { add(ui) }
}

/// A large button: an icon, what it does, and a line about that.
pub fn big_button(ui: &mut egui::Ui, is_chosen: bool, picture: &str, label: &str, details: &str) -> egui::Response {
    const MARGIN: f32 = 12.0;
    const ICON: f32 = 24.0;
    let width = ui.available_width();
    let left = 2.0 * MARGIN + ICON;
    let text = |style: egui::TextStyle, text: &str| {
        let font = style.resolve(ui.style());
        ui.painter().layout(text.to_owned(), font, Color32::PLACEHOLDER, width - left - MARGIN)
    };
    let (name, line) = (text(egui::TextStyle::Body, label), {
        let font = egui::FontId::proportional(egui::TextStyle::Body.resolve(ui.style()).size - 1.5);
        ui.painter().layout(details.to_owned(), font, Color32::PLACEHOLDER, width - left - MARGIN)
    });
    let height = name.size().y + line.size().y + 20.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), is_chosen, label));
    let style = ui.style().interact_selectable(&response, is_chosen);
    let (painter, colour) = (ui.painter(), style.text_color());
    painter.rect(rect, style.corner_radius, style.weak_bg_fill, style.bg_stroke, egui::StrokeKind::Inside);
    let at = egui::pos2(rect.left() + MARGIN + ICON / 2.0, rect.center().y);
    painter.text(at, egui::Align2::CENTER_CENTER, picture, egui::FontId::proportional(ICON), colour);
    let at = rect.left_top() + egui::vec2(left, 10.0);
    let below = at + egui::vec2(0.0, name.size().y);
    painter.galley(at, name, colour);
    painter.galley(below, line, colour);
    response
}

/// A field to search with, which has the keys as soon as it appears.
pub fn search_field(ui: &mut egui::Ui, search: &mut String, hint: &str) -> egui::Response {
    let id = ui.scope_id().with("search");
    let pass = ui.ctx().cumulative_pass_nr();
    let before: Option<u64> = ui.data(|data| data.get_temp(id));
    ui.data_mut(|data| data.insert_temp(id, pass));
    let hint = format!("{}  {hint}", icon::MAGNIFYING_GLASS);
    let field = egui::TextEdit::singleline(search).hint_text(hint).desired_width(f32::INFINITY);
    let response = ui.add(field.margin(egui::vec2(8.0, 6.0)));
    if before.is_none_or(|before| before + 1 < pass) {
        response.request_focus();
    }
    response
}

/// A small button that must be clicked twice, as what it deletes does not come back.
pub fn delete_button(ui: &mut egui::Ui, hint: &str) -> bool {
    let id = ui.next_auto_id().with("delete");
    let is_asking = ui.data(|data| data.get_temp(id)).unwrap_or(false);
    let label = if is_asking { "Delete for good?" } else { "x" };
    let button = ui.small_button(label).on_hover_text(hint);
    let is_clicked = button.clicked(); // not within `data_mut`: both lock the context
    if is_clicked || button.clicked_elsewhere() {
        ui.data_mut(|data| data.insert_temp(id, is_clicked && !is_asking));
    }
    is_asking && is_clicked
}

/// A slider for a share from 0 to 1, shown as a percentage.
pub fn percent_slider(ui: &mut egui::Ui, label: &str, value: &mut f32, lowest: f32, hint: &str) -> egui::Response {
    let mut percent = *value * 100.0;
    let slider = egui::Slider::new(&mut percent, lowest..=100.0).fixed_decimals(0).suffix("%");
    let response = setting(ui, label, |ui| ui.add(slider)).on_hover_text(hint);
    if response.changed() {
        *value = percent / 100.0;
    }
    response
}

pub fn shortened(name: &str, most: usize) -> String {
    if name.chars().count() <= most {
        name.to_owned()
    } else {
        format!("{}...", name.chars().take(most - 3).collect::<String>())
    }
}

pub fn row_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body) + ui.text_style_height(&egui::TextStyle::Small) + 10.0
}

/// A button with the sign of a list, which the font does not have. `width`: of the list.
pub fn list_button(ui: &mut egui::Ui, label: &str, width: f32, content: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let menu = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let button = egui::containers::menu::MenuButton::new(format!("{label}     ")).config(menu);
    let (button, _) = button.ui(ui, |ui| {
        ui.set_width(width);
        content(ui);
    });
    let colour = ui.visuals().text_color();
    paint_arrow(ui.painter(), button.rect.right_center() - egui::vec2(12.0, 0.0), true, colour);
    button
}

/// Points down, or to the right.
pub fn paint_arrow(painter: &egui::Painter, at: egui::Pos2, is_down: bool, colour: egui::Color32) {
    let corners = [[-4.0, -2.0], [4.0, -2.0], [0.0, 3.0]];
    let corners = corners.map(|[x, y]| at + if is_down { egui::vec2(x, y) } else { egui::vec2(y, -x) });
    painter.add(egui::Shape::convex_polygon(corners.into(), colour, egui::Stroke::NONE));
}

pub fn row_text(
    ui: &egui::Ui,
    rect: egui::Rect,
    name: &str,
    details: &str,
    colour: egui::Color32,
    weak: egui::Color32,
) {
    let painter = ui.painter_at(rect.with_max_x(rect.right() - rect.height()));
    let line = |at, text: &str, font: egui::TextStyle, colour| {
        painter.text(at, egui::Align2::LEFT_TOP, text, font.resolve(ui.style()), colour).left_bottom()
    };
    let below = line(rect.min + egui::vec2(8.0, 4.0), name, egui::TextStyle::Body, colour);
    line(below, details, egui::TextStyle::Small, weak);
}

/// What of a row was clicked.
pub enum Clicked {
    Row,
    Star,
}

/// Name on the first line, details on the second, and the star that makes it a favourite. `is_favourite`: `None` for no
/// star.
pub fn list_row(
    ui: &mut egui::Ui,
    name: &str,
    details: &str,
    hint: &str,
    is_current: bool,
    is_favourite: Option<bool>,
    height: f32,
) -> Option<Clicked> {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::click());
    let style = ui.style().interact_selectable(&response, is_current);
    if is_current || response.hovered() {
        ui.painter().rect_filled(rect, style.corner_radius, style.weak_bg_fill);
    }
    let details_colour = if is_current { style.text_color() } else { ui.visuals().weak_text_color() };
    row_text(ui, rect, name, details, style.text_color(), details_colour);
    if let Some(is_favourite) = is_favourite {
        let (_, star) = rect.split_left_right_at_x(rect.right() - height);
        let star = ui.interact(star, response.id.with("star"), egui::Sense::click());
        if is_favourite || response.hovered() || star.hovered() {
            let colour = if star.hovered() { ui.visuals().strong_text_color() } else { style.text_color() };
            paint_star(ui.painter(), star.rect.center(), is_favourite, colour);
        }
        let hint = if is_favourite { "No longer a favourite" } else { "Keep it at the top, as a favourite" };
        if star.on_hover_text(hint).clicked() {
            return Some(Clicked::Star);
        }
    }
    response.on_hover_text(hint).clicked().then_some(Clicked::Row)
}

fn paint_star(painter: &egui::Painter, centre: egui::Pos2, is_filled: bool, colour: egui::Color32) {
    let point = |number: usize| {
        let length = if number.is_multiple_of(2) { 7.0 } else { 3.0 };
        centre + length * egui::Vec2::angled(std::f32::consts::TAU * (number as f32 / 10.0 - 0.25))
    };
    let outline: Vec<_> = (0..10).map(point).collect();
    if is_filled {
        // a star is not convex, but the kites from its middle to its tips are
        let mut fill = egui::Mesh::default();
        fill.colored_vertex(centre, colour);
        outline.iter().for_each(|corner| fill.colored_vertex(*corner, colour));
        (0..10).for_each(|number| fill.add_triangle(0, number + 1, (number + 1) % 10 + 1));
        painter.add(fill);
    }
    painter.add(egui::Shape::closed_line(outline, egui::Stroke::new(1.0, colour)));
}

//! Pieces of the window that several places use.

use eframe::egui;
use egui_phosphor::regular as icon;

/// The height of one tool in the strip: its icon over its name.
const TOOL: f32 = 46.0;

/// A tool in the strip: its icon over its name.
pub fn tool_button(ui: &mut egui::Ui, is_chosen: bool, picture: &str, label: &str) -> egui::Response {
    let size = egui::vec2(ui.available_width(), TOOL);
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
    line(17.0, picture, 22.0);
    line(36.0, label, 11.0);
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
    ui.label(label);
    let mut percent = *value * 100.0;
    let slider = egui::Slider::new(&mut percent, lowest..=100.0).fixed_decimals(0).suffix("%");
    let response = ui.add(slider).on_hover_text(hint);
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

//! Styles and setups to choose from, and the window that asks for them once.

use eframe::egui::{
    self, Align2, Color32, FontId, Id, Modal, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, TextStyle, pos2,
    vec2,
};
use serde::{Deserialize, Serialize};

use crate::app::Panels;
use crate::theme::Style;

/// Which panels there are, and where.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Setup {
    #[default]
    Standard,
    Painter,
    Guided,
}

const SETUPS: [(Setup, &str, &str); 3] = [
    (Setup::Standard, "Standard", "3D, UV and layers side by side"),
    (Setup::Painter, "Painter", "Large view, colour and brush always open"),
    (Setup::Guided, "Guided", "Five steps, no UV, large buttons"),
];

const GAP: f32 = 8.0;
/// Around what is in a card.
const MARGIN: f32 = 7.0;
/// Of its picture.
const HEIGHT: f32 = 66.0;

pub fn styles(ui: &mut egui::Ui, style: &mut Style) {
    ui.strong("Style");
    cards(ui, style, Style::ALL, |painter, rect, style, _| paint_style(painter, rect, style));
}

pub fn setups(ui: &mut egui::Ui, setup: &mut Setup) {
    ui.strong("Setup");
    cards(ui, setup, SETUPS, paint_setup);
}

/// A row of pictures with a name and a few words, one of which is chosen.
fn cards<T: Copy + PartialEq, const COUNT: usize>(
    ui: &mut egui::Ui,
    chosen: &mut T,
    all: [(T, &str, &str); COUNT],
    paint: impl Fn(&Painter, Rect, T, Color32),
) {
    let width = (ui.available_width() - GAP * (COUNT - 1) as f32) / COUNT as f32;
    let body = TextStyle::Body.resolve(ui.style());
    let small = FontId::proportional(body.size - 1.5);
    let lay = |text: &str, font: &FontId| {
        ui.painter().layout(text.into(), font.clone(), Color32::PLACEHOLDER, width - 2.0 * MARGIN)
    };
    let texts = all.map(|(_, name, words)| [lay(name, &body), lay(words, &small)]);
    let highest = texts.iter().map(|[name, words]| name.size().y + words.size().y).fold(0.0, f32::max);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        for ((value, name, _), [title, words]) in all.into_iter().zip(texts) {
            let size = vec2(width, HEIGHT + highest + 2.0 * MARGIN + 4.0);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            let is_chosen = *chosen == value;
            response
                .widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), is_chosen, name));
            if response.clicked() {
                *chosen = value;
            }
            let look = ui.style().interact_selectable(&response, is_chosen);
            let (painter, colour) = (ui.painter(), look.text_color());
            painter.rect(rect, look.corner_radius, look.weak_bg_fill, look.bg_stroke, StrokeKind::Inside);
            let inside = rect.shrink(MARGIN);
            paint(painter, inside.with_max_y(inside.top() + HEIGHT), value, colour);
            let at = pos2(inside.left(), inside.top() + HEIGHT + 4.0);
            let below = at + vec2(0.0, title.size().y);
            painter.galley(at, title, colour);
            painter.galley(below, words, colour);
        }
    });
}

/// A window in small, in the colours of the style.
fn paint_style(painter: &Painter, rect: Rect, style: Style) {
    let palette = style.palette();
    let at = |x: f32, y: f32| rect.min + vec2(x, y) * rect.size();
    let part = |from: Pos2, to: Pos2, colour| painter.rect_filled(Rect::from_min_max(from, to), 1.0, colour);
    part(rect.min, rect.max, palette.panel);
    for (number, colour) in [palette.accent, palette.button[0], palette.button[0]].into_iter().enumerate() {
        let corner = rect.min + vec2(4.0, 6.0 + 15.0 * number as f32);
        part(corner, corner + vec2(10.0, 10.0), colour);
    }
    let [r, g, b] = palette.view;
    part(at(0.15, 0.0), at(0.64, 1.0), Color32::from_rgb(r, g, b));
    let van = [(0.23, 0.78), (0.23, 0.5), (0.29, 0.4), (0.48, 0.4), (0.57, 0.62), (0.57, 0.78)];
    let van = van.map(|(x, y)| at(x, y)).to_vec();
    painter.add(Shape::convex_polygon(van, Color32::from_rgb(0xc8, 0x64, 0x1e), Stroke::NONE));
    part(at(0.68, 0.09), at(0.96, 0.21), palette.accent);
    for (y, length) in [(0.32, 0.25), (0.46, 0.28), (0.6, 0.19)] {
        part(at(0.68, y), at(0.68 + length, y) + vec2(0.0, 2.5), palette.text);
    }
}

/// The edges of the panels.
fn paint_setup(painter: &Painter, rect: Rect, setup: Setup, colour: Color32) {
    let stroke = Stroke::new(1.5, colour);
    let at = |x: f32, y: f32| rect.min + vec2(x, y) * rect.size();
    let line = |from: (f32, f32), to: (f32, f32)| {
        painter.line_segment([at(from.0, from.1), at(to.0, to.1)], stroke);
    };
    let word = |x, y, text: &str| {
        painter.text(at(x, y), Align2::CENTER_CENTER, text, FontId::proportional(12.0), colour);
    };
    painter.rect_stroke(rect, 0.0, stroke, StrokeKind::Inside);
    match setup {
        Setup::Standard => {
            line((0.0, 0.14), (1.0, 0.14));
            line((0.08, 0.14), (0.08, 1.0));
            line((0.63, 0.14), (0.63, 1.0));
            line((0.63, 0.6), (1.0, 0.6));
            word(0.35, 0.57, "3D");
            word(0.815, 0.37, "UV");
        }
        Setup::Painter => {
            line((0.05, 0.0), (0.05, 1.0));
            line((0.75, 0.0), (0.75, 1.0));
            line((0.75, 0.53), (1.0, 0.53));
            word(0.4, 0.5, "3D");
            painter.circle_stroke(at(0.875, 0.27), 10.0, stroke);
        }
        Setup::Guided => {
            line((0.0, 0.18), (1.0, 0.18));
            line((0.26, 0.18), (0.26, 1.0));
            line((0.81, 0.18), (0.81, 1.0));
            for number in 0..3 {
                painter.circle_stroke(at(0.06, 0.09) + vec2(20.0 * number as f32, 0.0), 3.0, stroke);
                let y = 0.34 + 0.18 * number as f32;
                line((0.05, y), (0.21, y));
            }
            word(0.535, 0.59, "3D");
        }
    }
}

/// The window that asks for a style and a setup: at the first start, and once after an update to a version that has them.
pub struct Welcome {
    /// Nothing was painted or set up with the program so far.
    is_new: bool,
    /// What there was when it was opened.
    before: (Style, Setup),
}

impl Panels {
    /// Asks, unless that was done. Damaged settings are mended first, as the answer could not be kept.
    pub fn welcome(&mut self, is_new: bool) {
        if !self.settings.now.welcomed && self.settings.problem.is_none() {
            let look = &self.settings.now.look;
            self.welcome = Some(Welcome { is_new, before: (look.style, look.setup) });
        }
    }

    /// What is clicked is seen at once. Nothing else closes it, as it does not come again.
    pub fn show_welcome(&mut self, ctx: &egui::Context) {
        let Some(Welcome { is_new, before }) = self.welcome else { return };
        let (mut is_done, mut wants_tutorial) = (false, false);
        let look = &mut self.settings.now.look;
        Modal::new(Id::unique("welcome")).show(ctx, |ui| {
            ui.set_width(660.0);
            if is_new {
                ui.heading("Welcome to ArmaLivery");
                ui.label("Choose how it looks and where things are. Click one to see it.");
            } else {
                ui.heading("ArmaLivery has new styles and setups");
                ui.label("Click one to see it, or keep what you have.");
            }
            ui.add_space(8.0);
            styles(ui, &mut look.style);
            ui.add_space(6.0);
            setups(ui, &mut look.setup);
            ui.weak("You can change both at any time: Settings, Appearance.");
            ui.add_space(10.0);
            let main = |label| egui::Button::new(label).selected(true).min_size(vec2(0.0, 30.0));
            let other = |label| egui::Button::new(label).min_size(vec2(0.0, 30.0));
            if is_new {
                ui.separator();
                ui.label("The tutorial paints a first livery with you, in five steps. The start screen has it too.");
                ui.horizontal(|ui| {
                    wants_tutorial = ui.add(main("Start the tutorial")).clicked();
                    is_done = ui.add(other("Skip the tutorial")).clicked() || wants_tutorial;
                });
            } else {
                ui.horizontal(|ui| {
                    if (look.style, look.setup) != before {
                        is_done = ui.add(main("Use this")).clicked();
                    }
                    let keep = ui.add(other("Keep it as it was")).on_hover_text("Changes nothing");
                    if keep.clicked() {
                        ((look.style, look.setup), is_done) = (before, true);
                    }
                });
            }
        });
        if is_done {
            self.welcome = None;
            self.settings.now.welcomed = true;
            self.error = self.settings.save().err().map(|error| format!("{error:#}"));
            if wants_tutorial {
                self.start_tutorial();
            }
        }
    }
}

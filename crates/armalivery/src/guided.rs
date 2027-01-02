//! The setup with five steps, which is also the tutorial. Each step has a few large buttons for the tools that there are.

use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Sense, Stroke, StrokeKind, TextStyle, vec2};
use egui_phosphor::regular as icon;
use paint_core::Document;
use paint_ui::widgets::{big_button, setting, switch};

use crate::app::Panels;
use crate::appearance::Setup;
use crate::canvas::{FillBy, Hand, Kind, Tool};
use crate::catalogue::Subject;
use crate::live::World;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Step {
    #[default]
    Choose,
    Base,
    Add,
    Finish,
    Game,
}

const STEPS: [(Step, &str); 5] = [
    (Step::Choose, "Choose"),
    (Step::Base, "Base colour"),
    (Step::Add, "Stripes and lettering"),
    (Step::Finish, "Finish"),
    (Step::Game, "In the game"),
];

#[derive(Default)]
pub struct Guide {
    pub step: Step,
    /// Shown instead of the user's own setup, which comes back after it.
    pub is_tutorial: bool,
}

/// Width of the panel with the step.
pub const WIDTH: f32 = 308.0;
/// Width of the layers beside it.
pub const LAYERS: f32 = 268.0;
/// Of the bar with the steps.
pub const BAR: f32 = 44.0;

/// The layer under all others that has the base colour.
const BASE: &str = "Base colour";

/// Colours that liveries often have.
const COLOURS: [[u8; 3]; 16] = [
    [0xf0, 0xef, 0xe8],
    [0xb9, 0xbe, 0xc2],
    [0x5b, 0x61, 0x67],
    [0x15, 0x18, 0x1c],
    [0xc8, 0x64, 0x1e],
    [0xe8, 0x70, 0x3a],
    [0xf2, 0xc2, 0x30],
    [0x7d, 0x1d, 0x22],
    [0x1c, 0x2f, 0x66],
    [0x2b, 0x62, 0xb4],
    [0x7f, 0xb0, 0xd8],
    [0x1d, 0x6b, 0x66],
    [0x3d, 0x5a, 0x2d],
    [0x7c, 0x7a, 0x52],
    [0xb5, 0x9a, 0x6a],
    [0x4b, 0x38, 0x2a],
];

impl Panels {
    /// The one to show now.
    pub fn setup(&self) -> Setup {
        if self.guide.is_tutorial { Setup::Guided } else { self.settings.now.look.setup }
    }

    /// Begins with the list of what can be painted. The setup in the settings stays what it is.
    pub fn start_tutorial(&mut self) {
        self.log.write("Tutorial");
        self.guide = Guide { step: Step::Choose, is_tutorial: true };
        self.choosing = true;
    }

    fn leave_tutorial(&mut self) {
        self.guide.is_tutorial = false;
        if self.open.is_none() {
            self.choosing = false;
        }
    }

    pub fn go_to_step(&mut self, step: Step) {
        self.step(|_| {}); // which puts down what is moved
        self.guide.step = step;
        // a click on the model does no harm until something is chosen
        self.tool.kind = Kind::Eyedropper;
    }

    /// The bar with the steps, and the way out.
    pub fn steps_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            let current = if self.open.is_some() { self.guide.step } else { Step::Choose };
            for (number, (step, name)) in STEPS.into_iter().enumerate() {
                let can_go = self.open.is_some() || step == Step::Choose;
                let button = ui.add_enabled_ui(can_go, |ui| step_button(ui, step == current, number + 1, name)).inner;
                if button.on_disabled_hover_text("Choose what to paint first").clicked() {
                    self.go_to_step(step);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.guide.is_tutorial {
                    let hint = "Everything you painted stays open, in the setup that you have chosen in the settings";
                    let button = egui::Button::new("Leave the tutorial").min_size(vec2(0.0, 30.0));
                    if ui.add(button).on_hover_text(hint).clicked() {
                        self.leave_tutorial();
                    }
                } else {
                    let hint = "Goes to the setup Standard, with every tool, the texture and the slots. The settings have Guided again";
                    if ui.add(egui::Button::new("All tools").min_size(vec2(0.0, 30.0))).on_hover_text(hint).clicked() {
                        self.settings.now.look.setup = Setup::Standard;
                        self.error = self.settings.save().err().map(|error| format!("{error:#}"));
                    }
                }
            });
        });
    }

    /// The panel with what there is to do in the step.
    pub fn guide(&mut self, ui: &mut egui::Ui) {
        let place = STEPS.iter().position(|(step, _)| *step == self.guide.step).unwrap_or_default();
        let (before, after) = (place.checked_sub(1).map(|before| STEPS[before]), STEPS.get(place + 1));
        egui::Panel::bottom("guide buttons").frame(egui::Frame::new().inner_margin(12)).show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some((step, _)) = before
                    && ui.add(egui::Button::new("Back").min_size(vec2(58.0, 36.0))).clicked()
                {
                    self.go_to_step(step);
                }
                let label = match after {
                    Some((_, name)) => format!("Next: {}", name.to_lowercase()),
                    None if self.guide.is_tutorial => "End the tutorial".to_owned(),
                    None => return,
                };
                let next = egui::Button::new(label).selected(true).min_size(vec2(ui.available_width(), 36.0));
                if ui.add(next).clicked() {
                    match after {
                        Some((step, _)) => self.go_to_step(*step),
                        None => self.leave_tutorial(),
                    }
                }
            });
        });
        egui::CentralPanel::no_frame().frame(egui::Frame::new().inner_margin(14)).show(ui, |ui| {
            if self.guide.is_tutorial {
                ui.weak(format!("Tutorial, step {} of {}", place + 1, STEPS.len()));
            }
            if self.guide.step == Step::Choose {
                return self.choose_step(ui); // the list scrolls by itself
            }
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.guide.step {
                Step::Choose => {}
                Step::Base => self.base_step(ui),
                Step::Add => self.add_step(ui),
                Step::Finish => self.finish_step(ui),
                Step::Game => self.game_step(ui),
            });
        });
        self.grant_wish(ui.ctx());
    }

    fn choose_step(&mut self, ui: &mut egui::Ui) {
        title(
            ui,
            "What do you want to paint?",
            "Another one is opened in a tab of its own. What you have painted stays open.",
        );
        self.object_list(ui);
    }

    fn base_step(&mut self, ui: &mut egui::Ui) {
        let what = match self.open.as_ref().map(|open| open.vehicle.category.subject()) {
            Some(Subject::Uniform) => "uniform",
            Some(Subject::Backpack) => "backpack",
            _ => "vehicle",
        };
        title(
            ui,
            "Pick the base colour",
            &format!("It goes over the whole {what}, on a layer of its own. You can change it later."),
        );
        self.colours(ui);
        ui.add_space(8.0);
        if big_button(ui, false, icon::PAINT_BUCKET, &format!("Colour the whole {what}"), "All its textures at once")
            .clicked()
            && let Some(open) = &mut self.open
        {
            open.canvas.fill_base(&open.vehicle, &self.display, self.tool.colour, BASE);
        }
        let is_part = self.tool.kind == Kind::Fill;
        if big_button(ui, is_part, icon::SELECTION, "Colour one part", "Then click the part").clicked() {
            (self.tool.kind, self.tool.fill_by, self.tool.fill_opacity) = (Kind::Fill, FillBy::Island, 1.0);
            self.step(|document| {
                document.choose_base_layer(BASE);
                document.commit();
            });
        }
    }

    fn add_step(&mut self, ui: &mut egui::Ui) {
        title(
            ui,
            "Add stripes and lettering",
            "Each thing you add is a layer, so nothing is lost when you change your mind.",
        );
        let kind = self.tool.kind;
        let stripe = big_button(ui, kind == Kind::Brush, icon::PAINT_BRUSH, "Paint a stripe", "Drag along the side");
        if stripe.on_hover_text("Each click here starts a new layer").clicked() {
            self.tool.kind = Kind::Brush;
            self.step(|document| {
                let layer = &document.layers()[document.active()];
                if !(layer.is_empty() && layer.is_shown()) {
                    Document::add_layer(document);
                }
            });
        }
        if kind == Kind::Brush {
            self.colours(ui);
            let mut centimetres = self.tool.brush.size * 100.0;
            let range = Tool::SIZES.start() * 100.0..=Tool::SIZES.end() * 100.0;
            let slider = egui::Slider::new(&mut centimetres, range).logarithmic(true).max_decimals(1).suffix(" cm");
            if setting(ui, "Width", |ui| ui.add(slider)).changed() {
                self.tool.brush.size = centimetres / 100.0;
            }
            switch(ui, &mut self.tool.mirror, "Same on the other side");
            ui.add_space(8.0);
        }
        for (tool, picture, label, details) in [
            (Kind::Text, icon::TEXT_T, "Add lettering", "Type it, then click where it goes"),
            (Kind::Picture, icon::IMAGE, "Add a logo or picture", "PNG, JPEG, WebP and others"),
        ] {
            if big_button(ui, kind == tool, picture, label, details).clicked() {
                (self.tool.kind, self.tool.hand) = (tool, Hand::Another);
            }
            if kind == tool {
                self.editor().tool_panel(ui, |_, _| {});
                ui.add_space(8.0);
            }
        }
    }

    fn finish_step(&mut self, ui: &mut egui::Ui) {
        let name = self.open.as_ref().map(|open| {
            let document = &open.canvas.document;
            document.layers()[document.active()].name.clone()
        });
        let text = format!(
            "For \u{201c}{}\u{201d}. Choose another layer on the right to change that one.",
            name.unwrap_or_default()
        );
        title(ui, "How should it shine?", &text);
        self.finish_panel(ui, false);
    }

    fn game_step(&mut self, ui: &mut egui::Ui) {
        title(
            ui,
            "See it in Arma 3",
            "Send it, then open ArmaLivery_live_test in the editor and play it. Paint on and send again: it changes after about a second.",
        );
        let can_send = self.can_send();
        ui.horizontal(|ui| {
            for world in World::ALL {
                ui.radio_value(&mut self.world, world, world.in_editor()).on_hover_text(world.hint());
            }
        });
        ui.add_space(4.0);
        ui.add_enabled_ui(can_send, |ui| {
            if big_button(ui, false, icon::PAPER_PLANE_TILT, "Send to game", "To look at it yourself").clicked() {
                self.send_to_game(ui.ctx());
            }
        });
        let details = "Files for a mission or a server, to use or to send";
        if big_button(ui, false, icon::EXPORT, "Export...", details).clicked() {
            self.choose_export(ui.ctx());
        }
        ui.add_space(8.0);
        ui.weak("To go on with it another day, save it: File, Save.");
    }

    /// The colours to choose from, and any other.
    fn colours(&mut self, ui: &mut egui::Ui) {
        const COLUMNS: usize = 8;
        const GAP: f32 = 5.0;
        let side = (ui.available_width() - GAP * (COLUMNS - 1) as f32) / COLUMNS as f32;
        for row in COLOURS.chunks(COLUMNS) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for &colour in row {
                    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(side), Sense::click());
                    let [r, g, b] = colour;
                    let fill = Color32::from_rgb(r, g, b);
                    ui.painter().rect(rect, 4.0, fill, (1.0, Color32::from_black_alpha(90)), StrokeKind::Inside);
                    if self.tool.colour == colour || response.hovered() {
                        let edge = Stroke::new(2.0, ui.visuals().strong_text_color());
                        ui.painter().rect_stroke(rect, 4.0, edge, StrokeKind::Outside);
                    }
                    if response.on_hover_text(format!("#{r:02x}{g:02x}{b:02x}")).clicked() {
                        self.tool.colour = colour;
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            self.palettes.button(ui, &self.remembered.now.colours, &mut self.tool.colour);
            ui.label("Another colour...");
        });
    }
}

fn title(ui: &mut egui::Ui, title: &str, text: &str) {
    ui.heading(title);
    ui.add_space(2.0);
    ui.label(text);
    ui.add_space(8.0);
}

/// Its number in a circle, and its name.
fn step_button(ui: &mut egui::Ui, is_current: bool, number: usize, name: &str) -> egui::Response {
    const CIRCLE: f32 = 22.0;
    let text =
        ui.painter().layout_no_wrap(name.to_owned(), TextStyle::Button.resolve(ui.style()), Color32::PLACEHOLDER);
    let (rect, response) = ui.allocate_exact_size(vec2(CIRCLE + text.size().x + 28.0, 34.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), is_current, name));
    let style = ui.style().interact_selectable(&response, is_current);
    let (painter, colour) = (ui.painter(), style.text_color());
    if is_current || response.hovered() {
        painter.rect_filled(rect, style.corner_radius, style.weak_bg_fill);
    }
    let middle = rect.left_center() + vec2(10.0 + CIRCLE / 2.0, 0.0);
    painter.circle_stroke(middle, CIRCLE / 2.0, Stroke::new(1.5, colour));
    painter.text(middle, Align2::CENTER_CENTER, number, FontId::proportional(12.0), colour);
    painter.galley(egui::pos2(middle.x + CIRCLE / 2.0 + 8.0, rect.center().y - text.size().y / 2.0), text, colour);
    response
}

//! What the panels of a window work on, whatever the game: the tools in the strip, the keys, undo and the two views.

use std::sync::Arc;

use eframe::egui;
use egui_phosphor::regular as icon;
use glam::Vec2;
use paint_core::{Document, Picture};

use crate::brushes::Brushes;
use crate::camera::View;
use crate::canvas::{Canvas, Hand, Kind, Tool};
use crate::controls::Mouse;
use crate::decals::Decals;
use crate::model::{Display, Glass, Opened, Worn};
use crate::open::Open;
use crate::palettes::{Colour, Palettes};
use crate::shortcuts::{Action, Shortcuts};
use crate::views::Work;
use crate::widgets::{switch, tool_button};

/// Borrows from the program what painting takes, for as long as a panel is drawn.
pub struct Editor<'a, V> {
    /// The program's name.
    pub program: &'static str,
    pub open: Option<&'a mut Open<V>>,
    pub display: &'a mut Display,
    pub tool: &'a mut Tool,
    pub brushes: &'a mut Brushes,
    pub palettes: &'a mut Palettes,
    pub decals: &'a mut Decals,
    pub shortcuts: &'a Shortcuts,
    /// The colours that were used last.
    pub recent: &'a [Colour],
    pub error: &'a mut Option<String>,
    /// When a slider or a field last changed the document, until that is made a step to undo.
    pub unfinished: &'a mut Option<f64>,
    /// The window with the chosen layer's effects is open.
    pub effects_open: &'a mut bool,
    pub wish: &'a mut Option<Wish>,
}

/// What the user wants that is up to the program.
pub enum Wish {
    /// The chosen layer is the only one: to be asked about.
    DeleteLastLayer,
    /// A text or a picture was placed on another model. Shows that one as it was then: its name and what was shown of it.
    ShowModel(String, serde_json::Value),
}

/// How the program shows the 3D view.
pub struct Scenery<'a> {
    pub mouse: &'a Mouse,
    /// Behind the model.
    pub background: [u8; 3],
    pub worn: Option<&'a Arc<Worn>>,
}

impl<V: Opened> Editor<'_, V> {
    /// Does what a key is for, other than what is up to the program: files, settings and the game.
    pub fn act(&mut self, ctx: &egui::Context, action: Action) {
        let Some(open) = self.open.as_deref_mut() else { return };
        let look_from = |open: &mut Open<V>, view| {
            open.model_view.camera.look_from(view);
            open.frame();
        };
        match action {
            Action::Brush => self.tool.kind = Kind::Brush,
            Action::Eraser => self.tool.kind = Kind::Eraser,
            Action::Clone => self.tool.kind = Kind::Clone,
            Action::Fill => self.tool.kind = Kind::Fill,
            Action::Eyedropper => self.tool.kind = Kind::Eyedropper,
            Action::Select => self.tool.kind = Kind::Select,
            Action::Transform => self.tool.kind = Kind::Transform,
            Action::Text => self.tool.kind = Kind::Text,
            Action::Picture => self.tool.kind = Kind::Picture,
            Action::SmallerBrush => self.tool.resize(1.0 / 1.15),
            Action::LargerBrush => self.tool.resize(1.15),
            Action::Mirror => self.tool.mirror = !self.tool.mirror,
            Action::ClearSelection => self.step(|document| document.select(None)),
            Action::InvertSelection => self.invert_selection(),
            Action::CopyPaint => self.copy(ctx),
            Action::PastePaint => self.paste(),
            Action::Apply => self.end_transform(Canvas::apply_transform),
            Action::Cancel if open.canvas.is_transforming() => self.end_transform(Canvas::cancel_transform),
            // of several layers only one stays chosen
            Action::Cancel => self.step(|document| document.select_layer(document.active())),
            Action::Undo => self.step(Document::undo),
            Action::Redo => self.step(Document::redo),
            Action::NewLayer => self.step(Document::add_layer),
            Action::DuplicateLayer => self.duplicate_layer(),
            Action::MergeDown => self.merge_down(),
            Action::DeleteLayer => self.delete(),
            Action::Frame => open.frame(),
            Action::FitTexture => open.uv_view.fit(),
            Action::Shared => self.display.shared = !self.display.shared,
            Action::ViewFrontCorner => look_from(open, View::FrontCorner),
            Action::ViewRearCorner => look_from(open, View::RearCorner),
            Action::ViewFront => look_from(open, View::Front),
            Action::ViewRear => look_from(open, View::Rear),
            Action::ViewLeft => look_from(open, View::Left),
            Action::ViewRight => look_from(open, View::Right),
            Action::ViewTop => look_from(open, View::Top),
            Action::ViewBottom => look_from(open, View::Bottom),
            Action::Open
            | Action::Save
            | Action::SaveAs
            | Action::Export
            | Action::SendToGame
            | Action::ExportGif
            | Action::NewTab
            | Action::CloseTab
            | Action::NextTab
            | Action::PreviousTab
            | Action::SwitchView
            | Action::Settings => {}
            Action::NudgeLeft
            | Action::NudgeRight
            | Action::NudgeUp
            | Action::NudgeDown
            | Action::NudgeLeftFar
            | Action::NudgeRightFar
            | Action::NudgeUpFar
            | Action::NudgeDownFar => {
                if let Some(way) = action.nudge() {
                    self.nudge(ctx, way);
                }
            }
        }
    }

    /// Undo, redo or a change to the layers or the selection, but not in the middle of a stroke. Paint that is being
    /// transformed is put down first.
    pub fn step(&mut self, step: impl FnOnce(&mut Document)) {
        if let Some(open) = self.open.as_deref_mut().filter(|open| !open.canvas.is_painting()) {
            open.canvas.apply_transform();
            let document = &mut open.canvas.document;
            // before the layer gets another number, or goes
            if let Some((number, name)) = open.renaming.take().filter(|(_, name)| !name.trim().is_empty()) {
                document.change_layer(number, |layer| layer.name = name.trim().to_owned());
                document.commit();
            }
            step(document);
        }
    }

    /// As [`Self::step`], for sliders and fields that change the document many times: all of it becomes one step.
    pub fn change_live(&mut self, ctx: &egui::Context, change: impl FnOnce(&mut Document)) {
        self.step(change);
        *self.unfinished = Some(ctx.input(|input| input.time));
    }

    /// Makes what sliders and fields changed a step to undo: when the button is released, or in a pause of typing.
    pub fn finish_change(&mut self, ctx: &egui::Context) {
        /// Seconds.
        const PAUSE: f64 = 0.8;
        let Some(changed) = *self.unfinished else { return };
        let (now, is_held) = ctx.input(|input| (input.time, input.pointer.any_down()));
        if ctx.egui_wants_keyboard_input() && now - changed < PAUSE {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(PAUSE));
        } else if !is_held {
            *self.unfinished = None;
            self.step(Document::commit);
        }
    }

    pub fn end_transform(&mut self, end: impl FnOnce(&mut Canvas)) {
        if let Some(open) = self.open.as_deref_mut().filter(|open| open.canvas.is_transforming()) {
            end(&mut open.canvas);
        }
    }

    /// Moves the box in hand by steps of a texel on a texture, or of a centimetre on the model.
    fn nudge(&mut self, ctx: &egui::Context, way: Vec2) {
        let Some(open) = self.open.as_deref_mut().filter(|open| !open.canvas.is_painting()) else { return };
        let (slot, canvas) = (open.slot, &mut open.canvas);
        let result = canvas.nudge(&open.vehicle, self.display, self.tool, slot, way);
        match result {
            // a text or a picture has changed, which is a step to undo after a pause
            Ok(true) => *self.unfinished = Some(ctx.input(|input| input.time)),
            Ok(false) => {}
            Err(error) => *self.error = Some(format!("{error:#}")),
        }
    }

    pub fn invert_selection(&mut self) {
        self.step(|document| {
            if let Some(selection) = document.selection().cloned() {
                document.select(selection.inverted());
            }
        });
    }

    pub fn copy(&mut self, ctx: &egui::Context) {
        let Some(open) = self.open.as_deref_mut().filter(|open| !open.canvas.is_painting()) else { return };
        match open.canvas.copy() {
            Ok(copied) => {
                (self.tool.copied, *self.error) = (copied, None);
                // Ctrl+V only arrives when there is something on the clipboard
                ctx.copy_text(format!("Paint copied in {}", self.program));
            }
            Err(error) => *self.error = Some(format!("{error:#}")),
        }
    }

    /// The new layers are most likely to be moved next.
    pub fn paste(&mut self) {
        let Some(open) = self.open.as_deref_mut().filter(|open| !open.canvas.is_painting()) else { return };
        if self.tool.copied.is_empty() {
            return;
        }
        *self.error = match open.canvas.paste(&self.tool.copied) {
            Ok(true) => None,
            Ok(false) => Some("Some of the copied paint was on textures that this model does not have".into()),
            Err(error) => return *self.error = Some(format!("{error:#}")),
        };
        (self.tool.kind, self.tool.hand) = (Kind::Transform, Hand::Chosen);
    }

    /// The next click puts it on the model.
    pub fn take_picture(&mut self, picture: Picture) {
        *self.error = None;
        self.tool.kind = Kind::Picture;
        self.tool.placing.picture = Some(picture);
        // the one on the chosen layer stays what it is
        self.tool.hand = Hand::Another;
    }

    /// The strip on the left.
    pub fn tools(&mut self, ui: &mut egui::Ui) {
        self.tool_strip(ui, false);
    }

    /// The same with the icons only.
    pub fn slim_tools(&mut self, ui: &mut egui::Ui) {
        self.tool_strip(ui, true);
    }

    fn tool_strip(&mut self, ui: &mut egui::Ui, is_slim: bool) {
        // the window can be too low for all of them when everything is large
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (kind, picture, label, hint) in [
                (Kind::Brush, icon::PAINT_BRUSH, "Brush", "Paint on the chosen layer"),
                (Kind::Eraser, icon::ERASER, "Eraser", "Take the chosen layer's paint away"),
                (
                    Kind::Clone,
                    icon::STAMP,
                    "Clone",
                    "Copy from one place of the model to another; Alt+click chooses the first",
                ),
                (Kind::Fill, icon::PAINT_BUCKET, "Fill", "Fill a part of the texture with a click"),
                (
                    Kind::Eyedropper,
                    icon::EYEDROPPER,
                    "Eyedropper",
                    "Take a colour from the model. Alt+click does it with another tool",
                ),
                (
                    Kind::Select,
                    icon::SELECTION,
                    "Select",
                    "Choose where the other tools may paint, and what is transformed or copied",
                ),
                (
                    Kind::Transform,
                    icon::ARROWS_OUT_CARDINAL,
                    "Transform",
                    "Move, turn, scale or flip the selected paint of the chosen layers, and texts and pictures. Shift+click \
                     chooses several of those",
                ),
                (Kind::Text, icon::TEXT_T, "Text", "Put a text on the model, or change the one on the chosen layer"),
                (
                    Kind::Picture,
                    icon::IMAGE,
                    "Picture",
                    "Put a picture on the model, or change the one on the chosen layer",
                ),
            ] {
                let hint = self.shortcuts.hint(hint, Action::of_tool(kind));
                let hint = if is_slim { format!("{label}: {hint}") } else { hint };
                // first what paints, then what chooses and moves, then what is put on
                if matches!(kind, Kind::Select | Kind::Text) {
                    let width = ui.available_width() * 0.7;
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 11.0), egui::Sense::hover());
                    let line = egui::Rect::from_center_size(rect.center(), egui::vec2(width, 0.0));
                    ui.painter().hline(line.x_range(), line.center().y, ui.visuals().widgets.noninteractive.bg_stroke);
                }
                if tool_button(ui, self.tool.kind == kind, picture, label, is_slim).on_hover_text(hint).clicked() {
                    self.tool.kind = kind;
                }
            }
        });
    }

    /// The button that shows the whole model, and the menu of directions to look from.
    pub fn view_buttons(&mut self, ui: &mut egui::Ui) {
        let Some(open) = self.open.as_deref_mut() else { return };
        let shortcuts = self.shortcuts;
        let hint = shortcuts.hint("Show the whole model", Action::Frame);
        let frame = ui.button("Frame").on_hover_text(hint).clicked();
        let mut look = None;
        ui.menu_button("View", |ui| {
            look = View::ALL.into_iter().find(|&(view, label)| {
                let key = shortcuts.of(Action::of_view(view)).map_or(String::new(), |key| key.to_string());
                ui.add(egui::Button::new(label).shortcut_text(key)).clicked()
            });
        });
        if let Some((view, _)) = look {
            open.model_view.camera.look_from(view);
        }
        if frame || look.is_some() {
            open.frame();
        }
    }

    /// The menu with how the model is shown. `hidden_parts`: which those are, if there are any.
    pub fn show_button(&mut self, ui: &mut egui::Ui, hidden_parts: Option<&str>) {
        let (button, _) = staying_open("Show").ui(ui, |ui| show_menu(ui, self.display, hidden_parts));
        button.on_hover_text("Lighting, wireframe, grid, glass, and parts that are not seen at first");
    }

    /// The switch for what the slots are made of and the light on it, for a model of which that is known. `check`: how to see what
    /// it really looks like.
    pub fn materials_button(&mut self, ui: &mut egui::Ui, check: &str) {
        if self.open.as_deref().is_none_or(|open| open.vehicle.shine.is_none()) {
            return;
        }
        let Display { lit, materials, sun, .. } = &mut *self.display;
        let (button, _) = staying_open("Materials").ui(ui, |ui| {
            ui.add_enabled(*lit, egui::Checkbox::new(materials, "Show materials and finishes"))
                .on_hover_text("Shine, reflections, bumps and glow. Off shows plain paint in simple light")
                .on_disabled_hover_text("Needs \"Lit\" in the menu Show");
            ui.weak(format!("Approximate. {check}"));
            ui.separator();
            ui.add_enabled_ui(*lit && *materials, |ui| {
                ui.add(
                    egui::Slider::new(&mut sun.turn, 0.0..=360.0).suffix("\u{b0}").fixed_decimals(0).text("Light from"),
                )
                .on_hover_text("0 is from behind, 90 from the right, 180 from the front");
                ui.add(
                    egui::Slider::new(&mut sun.height, 0.0..=90.0)
                        .suffix("\u{b0}")
                        .fixed_decimals(0)
                        .text("Light height"),
                )
                .on_hover_text("0 is at the horizon, 90 straight above");
            });
        });
        button.on_hover_text("What shines and how, and where the light comes from");
    }

    /// `example`: of parts that can share their paint.
    pub fn shared_button(&mut self, ui: &mut egui::Ui, example: &str) {
        let hint = format!(
            "Marks where several parts, such as {example}, use the same place on the texture: paint on one of them is on all"
        );
        let button = switch(ui, &mut self.display.shared, "Shared");
        button.on_hover_text(self.shortcuts.hint(&hint, Action::Shared));
    }

    /// The 3D view. A click with the right button chooses the slot under it.
    pub fn model(&mut self, ui: &mut egui::Ui, scenery: &Scenery<'_>) {
        let Some(open) = self.open.as_deref_mut() else { return };
        let work = Work {
            model: &open.vehicle,
            canvas: &mut open.canvas,
            tool: self.tool,
            display: self.display,
            hover: open.hover.as_ref(),
            shared: open.shared.as_ref().filter(|_| self.display.shared),
            selected: open.selected.as_ref(),
            worn: scenery.worn,
            error: self.error,
            mouse: scenery.mouse,
            background: scenery.background,
        };
        let (hover, response) = open.model_view.show(ui, work);
        if response.secondary_clicked()
            && let Some(slot) = hover.as_ref().and_then(|hover| open.vehicle.mesh.group_of(hover.triangles[0]).slot)
        {
            open.select_slot(slot);
        }
        if response.contains_pointer() {
            open.set_hover(ui.ctx(), hover);
        }
    }

    /// The UV view under its buttons. `title`: of the slot that it shows.
    pub fn uv(&mut self, ui: &mut egui::Ui, title: &str, scenery: &Scenery<'_>) {
        let Some(open) = self.open.as_deref_mut() else { return };
        ui.horizontal(|ui| {
            switch(ui, &mut open.uv_view.wireframe, "Wireframe");
            let hint = self.shortcuts.hint("Show the whole texture", Action::FitTexture);
            if ui.button("Fit").on_hover_text(hint).clicked() {
                open.uv_view.fit();
            }
            ui.weak(title);
        });
        let work = Work {
            model: &open.vehicle,
            canvas: &mut open.canvas,
            tool: self.tool,
            display: self.display,
            hover: open.hover.as_ref(),
            shared: open.shared.as_ref().filter(|_| self.display.shared),
            selected: open.selected.as_ref(),
            worn: scenery.worn,
            error: self.error,
            mouse: scenery.mouse,
            background: scenery.background,
        };
        let hover = open.uv_view.show(ui, work, open.slot);
        if ui.ui_contains_pointer() {
            open.set_hover(ui.ctx(), hover);
        }
    }
}

/// A button whose menu stays open while things in it are clicked.
pub fn staying_open(label: &str) -> egui::containers::menu::MenuButton<'_> {
    let menu = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    egui::containers::menu::MenuButton::new(label).config(menu)
}

/// How the model is shown.
fn show_menu(ui: &mut egui::Ui, display: &mut Display, hidden_parts: Option<&str>) {
    ui.checkbox(&mut display.lit, "Lit").on_hover_text("Simple shading; off shows the plain texture colours");
    ui.checkbox(&mut display.wireframe, "Wireframe");
    ui.checkbox(&mut display.grid, "Grid").on_hover_text("One-metre squares");
    if let Some(which) = hidden_parts {
        ui.checkbox(&mut display.hidden_parts, "Hidden parts").on_hover_text(which);
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Glass");
        for (glass, label) in [(Glass::Tinted, "Tinted"), (Glass::Dark, "Dark"), (Glass::Hidden, "Hidden")] {
            ui.selectable_value(&mut display.glass, glass, label);
        }
    });
}

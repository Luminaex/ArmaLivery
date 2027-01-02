//! The row with the settings of the tool in hand.

use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use eframe::egui;
use paint_core::{Combine, Content, Document, Lie, Picture, Placed, Text, TextAlign, Typesetting};

use crate::canvas::{Canvas, FillBy, FitTo, Hand, Kind, Tool};
use crate::controls::BRUSH_DRAG;
use crate::editor::{Editor, Wish, staying_open};
use crate::lettering::{Fonts, read_png};
use crate::model::{Display, Model, Opened};
use crate::palettes::{Colour, Palettes};
use crate::picture_files::{self, FORMATS};
use crate::placing::SIZES;
use crate::selecting::Shape;
use crate::shortcuts::Action;
use crate::transforming::{Placement, SCALES};
use crate::widgets::{group, percent_slider, setting, switch};

impl<V: Opened> Editor<'_, V> {
    /// The row with the settings of the tool in hand.
    pub fn tool_options(&mut self, ui: &mut egui::Ui) {
        self.tool_options_with(ui, |_, _| {});
    }

    /// `more_to_fill`: what the program adds to the settings of the fill tool.
    pub fn tool_options_with(&mut self, ui: &mut egui::Ui, more_to_fill: impl FnOnce(&mut Self, &mut egui::Ui)) {
        let usual = ui.spacing().interact_size.y;
        // as high for every tool, or the views would move when another one is chosen: letters and swatches differ by a little
        ui.spacing_mut().interact_size.y = (usual + 1.0).max(23.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = usual;
            ui.spacing_mut().slider_width = 64.0;
            if self.tool.has_colour() {
                ui.label("Colour");
                self.palettes.button_with_recent(ui, self.recent, &mut self.tool.colour);
                ui.separator();
            }
            self.tool_settings(ui, more_to_fill);
        });
    }

    /// The same below each other, and with the colours always open.
    pub fn tool_panel(&mut self, ui: &mut egui::Ui, more_to_fill: impl FnOnce(&mut Self, &mut egui::Ui)) {
        if self.tool.has_colour() {
            self.palettes.panel(ui, self.recent, &mut self.tool.colour);
            ui.separator();
        }
        self.tool_settings(ui, more_to_fill);
    }

    fn mirror_switch(&mut self, ui: &mut egui::Ui) {
        if self.open.as_deref().is_some_and(|open| open.canvas.paints_picture(self.tool)) {
            ui.strong("On the picture").on_hover_text(
                "The chosen layer is a picture, and this changes the picture itself. It can still be moved, turned and scaled. \
                 Choose another layer to paint on that",
            );
        } else {
            let hint = "Paint the same on the other side of the model, left and right";
            let hint = self.shortcuts.hint(hint, Action::Mirror);
            switch(ui, &mut self.tool.mirror, "Mirror").on_hover_text(hint);
        }
    }

    /// Without the colour. In a row after each other, or below each other in a panel.
    fn tool_settings(&mut self, ui: &mut egui::Ui, more_to_fill: impl FnOnce(&mut Self, &mut egui::Ui)) {
        let is_panel = ui.layout().is_vertical();
        match self.tool.kind {
            Kind::Brush | Kind::Eraser | Kind::Clone => {
                group(ui, |ui| {
                    if let Err(error) = self.brushes.menu(ui, self.tool) {
                        *self.error = Some(format!("{error:#}"));
                    }
                    if is_panel {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.mirror_switch(ui));
                    }
                });
                let tool = &mut *self.tool;
                let brush = &mut tool.brush;
                let mut centimetres = brush.size * 100.0;
                let range = Tool::SIZES.start() * 100.0..=Tool::SIZES.end() * 100.0;
                let slider = egui::Slider::new(&mut centimetres, range).logarithmic(true).suffix(" cm");
                let shortcuts = self.shortcuts;
                let hint = shortcuts.hint("Diameter on the model. Smaller", Action::SmallerBrush);
                let hint = shortcuts.hint(&format!("{hint}, larger"), Action::LargerBrush);
                let hint = format!("{hint}. {BRUSH_DRAG}");
                if setting(ui, "Size", |ui| ui.add(slider)).on_hover_text(hint).changed() {
                    brush.size = centimetres / 100.0;
                }
                if tool.tip_image.is_none() {
                    let hardness = "How much of the brush is painted in full before it fades";
                    percent_slider(ui, "Hardness", &mut brush.hardness, 0.0, hardness);
                }
                let opacity = "The most that one stroke covers, however often it crosses itself";
                percent_slider(ui, "Opacity", &mut brush.opacity, 1.0, opacity);
                let slider = egui::Slider::new(&mut tool.smoothing, 0.0..=100.0).fixed_decimals(0);
                setting(ui, "Smoothing", |ui| ui.add(slider)).on_hover_text(
                    "The brush follows the pointer on a rope of this length on the screen, which steadies the line",
                );
                if !is_panel {
                    self.mirror_switch(ui);
                }
                let has_source = self.open.as_deref().is_none_or(|open| open.canvas.has_clone_source());
                if self.tool.kind == Kind::Clone && !has_source {
                    ui.weak("Alt+click the place to copy from");
                }
            }
            Kind::Fill => {
                let tool = &mut *self.tool;
                let opacity = "How much the fill covers what is under it";
                percent_slider(ui, "Opacity", &mut tool.fill_opacity, 1.0, opacity);
                ui.separator();
                group(ui, |ui| {
                    ui.selectable_value(&mut tool.fill_by, FillBy::Triangle, "Triangle")
                        .on_hover_text("Only the triangle you click. The views show them all");
                    ui.selectable_value(&mut tool.fill_by, FillBy::Island, "Whole island")
                        .on_hover_text("Everything that hangs together on the texture with the place you click");
                    ui.selectable_value(&mut tool.fill_by, FillBy::Similar, "Similar colour").on_hover_text(
                        "From where you click as far as the colour stays much the same, within the island",
                    );
                });
                ui.add_enabled_ui(tool.fill_by == FillBy::Similar, |ui| {
                    let hint = "How different a colour may be from the one you click; all layers count";
                    percent_slider(ui, "Tolerance", &mut tool.tolerance, 0.0, hint);
                });
                more_to_fill(self, ui);
            }
            Kind::Eyedropper => drop(ui.weak("Click or drag over the model or its texture")),
            Kind::Select => self.select_options(ui),
            Kind::Transform | Kind::Text | Kind::Picture => {
                let object = self.open.as_deref().and_then(|open| open.canvas.edited(self.tool)).cloned();
                if self.tool.kind == Kind::Transform && object.is_none() {
                    self.transform_options(ui);
                } else {
                    self.object_options(ui, object.as_deref());
                }
            }
        }
        let has_selection = self.open.as_deref().is_some_and(|open| open.canvas.document.selection().is_some());
        if has_selection && matches!(self.tool.kind, Kind::Brush | Kind::Eraser | Kind::Clone | Kind::Fill) {
            ui.separator();
            self.clear_selection_button(ui);
        }
    }

    /// Fills all that is shown of the slot in the UV view.
    pub fn fill_slot_button(&mut self, ui: &mut egui::Ui) {
        let hint = "Fills everything that the model shows of the slot in the UV view, on the chosen layer. With a selection, only \
                    what is selected";
        if !ui.button("Fill whole slot").on_hover_text(hint).clicked() {
            return;
        }
        self.step(|_| {}); // which puts down what is moved
        if let Some(open) = self.open.as_deref_mut().filter(|open| !open.canvas.is_painting()) {
            let result = open.canvas.fill_slot(&open.vehicle, self.display, self.tool, open.slot);
            *self.error = result.err().map(|error| format!("{error:#}"));
        }
    }

    fn clear_selection_button(&mut self, ui: &mut egui::Ui) {
        let hint = "Only what is selected is painted now; this selects nothing, so that everything can be";
        if ui.button("Clear selection").on_hover_text(self.shortcuts.hint(hint, Action::ClearSelection)).clicked() {
            self.step(|document| document.select(None));
        }
    }

    fn select_options(&mut self, ui: &mut egui::Ui) {
        let select = &mut self.tool.select;
        let shapes = [
            (Shape::Rectangle, "Rectangle", "Drag over what you see of the model, or over the texture"),
            (Shape::Lasso, "Lasso", "Draw around it"),
            (
                Shape::Island,
                "Island",
                "Click parts one by one: each is everything that hangs together on the texture there",
            ),
            (
                Shape::Triangle,
                "Triangle",
                "Click or drag over single triangles of the mesh, which are shown for it. In the 3D view only those that you see",
            ),
            (
                Shape::Colour,
                "Colour",
                "Click: what has much the same colour, all layers together. On the picture of the chosen layer only that \
                 counts",
            ),
        ];
        group(ui, |ui| {
            for (shape, label, hint) in shapes {
                ui.selectable_value(&mut select.shape, shape, label).on_hover_text(hint);
            }
        });
        ui.separator();
        if matches!(select.shape, Shape::Island | Shape::Triangle) {
            let what = if select.shape == Shape::Island { "part" } else { "triangle" };
            ui.weak(format!("Click a {what} to add it, and again to take it out"));
        } else {
            group(ui, |ui| {
                for (combine, label, hint) in [
                    (Combine::Replace, "New", "Selects this and nothing else"),
                    (Combine::Add, "Add", "Selects this too (or hold Shift)"),
                    (Combine::Subtract, "Subtract", "Takes this out of the selection (or hold Alt)"),
                ] {
                    ui.selectable_value(&mut select.combine, combine, label).on_hover_text(hint);
                }
            });
        }
        if select.shape == Shape::Colour {
            ui.separator();
            let hint = "How different a colour may be from the one you click";
            percent_slider(ui, "Tolerance", &mut select.tolerance, 0.0, hint);
            switch(ui, &mut select.everywhere, "Everywhere").on_hover_text(
                "On the whole model, in every slot, or in the whole picture; off, only as far as the colour hangs together with where you click",
            );
        }
        ui.separator();
        let canvas = self.open.as_deref().map(|open| &open.canvas);
        let has_selection = canvas.is_some_and(|canvas| canvas.document.selection().is_some());
        let has_copy = !self.tool.copied.is_empty();
        group(ui, |ui| self.selection_buttons(ui, has_selection, has_copy));
    }

    fn selection_buttons(&mut self, ui: &mut egui::Ui, has_selection: bool, has_copy: bool) {
        ui.add_enabled_ui(has_selection, |ui| {
            let hint = self.shortcuts.hint("Select everything else", Action::InvertSelection);
            if ui.button("Invert").on_hover_text(hint).clicked() {
                self.invert_selection();
            }
            self.clear_selection_button(ui);
            let hint = self.shortcuts.hint("The selected paint of the chosen layers", Action::CopyPaint);
            if ui.button("Copy").on_hover_text(hint).clicked() {
                self.copy(ui.ctx());
            }
        });
        let paste = ui.add_enabled(has_copy, egui::Button::new("Paste"));
        let hint = self.shortcuts.hint("On new layers, where it was, ready to be moved", Action::PastePaint);
        if paste.on_hover_text(hint).clicked() {
            self.paste();
        }
    }

    fn transform_options(&mut self, ui: &mut egui::Ui) {
        let Some(canvas) = self.open.as_deref().map(|open| &open.canvas) else { return };
        if !self.tool.holds_chosen() {
            ui.weak(
                "Click a text or a picture, the paint of the chosen layer, or a layer in the list to take hold of it",
            );
            return;
        }
        if !canvas.has_transformable_paint() {
            ui.weak("There is no paint on what is chosen, within the selection");
            return;
        }
        let count = canvas.document.chosen().len();
        if count > 1 {
            ui.strong(format!("{count} chosen"))
                .on_hover_text("The box is around the paint of all of them, and texts and pictures go along with it");
        }
        let now = canvas.placement();
        let (mut turn, mut scale, mut flips) =
            now.map_or((0.0, 1.0, [false; 2]), |now| (now.turn, now.scale, now.flips));
        let mut is_changed = false;
        let targets = [
            (false, "On the model", "Along the surface, from one texture to another, in the size it has there"),
            (true, "On the texture", "Flat in the UV view, by whole pixels"),
        ];
        if canvas.has_part() {
            ui.strong("The selected part").on_hover_text(
                "Only what is selected of the picture is moved, turned and scaled. With nothing selected it is all of it",
            );
        }
        group(ui, |ui| {
            for (on_texture, label, hint) in targets.into_iter().filter(|_| !canvas.has_part()) {
                let button = ui.selectable_value(&mut self.tool.transform_on_texture, on_texture, label);
                is_changed |= button.on_hover_text(hint).changed() && now.is_some();
            }
        });
        ui.separator();
        is_changed |= turn_field(ui, &mut turn);
        let mut percent = scale * 100.0;
        let range = SCALES.start() * 100.0..=SCALES.end() * 100.0;
        let field = egui::DragValue::new(&mut percent).range(range).max_decimals(1).suffix("%");
        let hint = "The corners and sides of the box resize it too";
        if setting(ui, "Scale", |ui| ui.add(field)).on_hover_text(hint).changed() {
            (scale, is_changed) = (percent / 100.0, true);
        }
        is_changed |= group(ui, |ui| flip_buttons(ui, &mut flips));
        ui.separator();
        let is_moving = now.is_some();
        group(ui, |ui| {
            if !is_moving {
                ui.disable();
            }
            let hint = self.shortcuts.hint("Leave it there. Choosing another tool does the same", Action::Apply);
            if ui.button("Apply").on_hover_text(hint).clicked() {
                self.end_transform(Canvas::apply_transform);
            }
            if ui
                .button("Cancel")
                .on_hover_text(self.shortcuts.hint("Put it back where it was", Action::Cancel))
                .clicked()
            {
                self.end_transform(Canvas::cancel_transform);
            }
        });
        if now.is_none() {
            ui.weak("Drag the box, or Ctrl+click where it should go")
                .on_hover_text("A click beside the box lets go of it");
        }
        if let Some(open) = self.open.as_deref_mut().filter(|_| is_changed) {
            let (slot, canvas) = (open.slot, &mut open.canvas);
            let change = |placement: &mut Placement| {
                (placement.turn, placement.scale, placement.flips) = (turn, scale, flips);
            };
            let result = canvas.change_transform(&open.vehicle, self.display, self.tool, slot, change);
            *self.error = result.err().map(|error| format!("{error:#}"));
        }
    }

    /// For the text or picture on the chosen layer, or for the next one if there is none to change.
    fn object_options(&mut self, ui: &mut egui::Ui, object: Option<&Placed>) {
        let canvas = self.open.as_deref().map(|open| &open.canvas);
        if let Some(object) = canvas.and_then(|canvas| canvas.shown_otherwise(self.tool, self.display)) {
            return self.other_view_options(ui, &object);
        }
        let count = canvas.filter(|_| object.is_some()).map_or(0, |canvas| canvas.document.chosen().len());
        let texts_colour = canvas.and_then(|canvas| canvas.edited_text(self.tool)).map(|text| text.colour);
        if count > 1 {
            let is_object = |&layer: &usize| canvas.is_some_and(|c| c.document.layers()[layer].object().is_some());
            let objects = canvas.map_or(0, |canvas| canvas.document.chosen().iter().filter(|l| is_object(l)).count());
            let (label, hint) = if objects == count {
                (
                    format!("{count} chosen"),
                    "They move, turn and grow with the one that has the handles, and get its letters and colour. What lies \
                     flat on another texture stays where it is. Shift+click adds one or takes it out, Esc leaves only this \
                     one",
                )
            } else {
                (
                    format!("{objects} of {count} chosen"),
                    "This changes only the texts and pictures. To move, turn or scale the chosen paint with them, use the \
                     Transform tool",
                )
            };
            ui.strong(label).on_hover_text(hint);
        }
        let settings = &mut self.tool.placing;
        let is_text = object.map_or(self.tool.kind == Kind::Text, |object| matches!(object.content, Content::Text(_)));
        // what is shown, and changed below
        let mut content = object.map(|object| object.content.clone());
        let mut lie = object.map(|object| object.lie);
        let (mut is_changed, mut new_colour) = (false, None);
        if is_text {
            let text = match &mut content {
                Some(Content::Text(text)) => text,
                _ => &mut settings.text,
            };
            is_changed |= text_fields(ui, text, &mut settings.fonts, self.palettes, self.recent);
            settings.text = text.clone(); // the next one is like it
        } else {
            let current = match &content {
                Some(Content::Picture(picture)) => Some(picture),
                _ => settings.picture.as_ref(),
            };
            let mut chosen = self.decals.menu(ui, current);
            let label = current.map_or("Choose a picture...".to_owned(), |picture| format!("{}...", picture.name));
            let button = ui.add(egui::Button::new(label).truncate());
            if button.on_hover_text(format!("Choose the picture: {FORMATS}. It may be see-through")).clicked() {
                match choose_picture() {
                    Ok(picture) => chosen = picture,
                    Err(error) => *self.error = Some(format!("{error:#}")),
                }
            }
            if let Some(mut colour) = texts_colour.filter(|_| count > 1) {
                ui.label("Texts");
                new_colour = self.palettes.button(ui, self.recent, &mut colour).then_some(colour);
            }
            if let Some(Content::Picture(picture)) = &content {
                settings.picture = Some(picture.clone()); // the next one is like it
            }
            if let Some(picture) = chosen {
                settings.picture = Some(picture.clone());
                if let Some((content, lie)) = content.as_mut().zip(lie.as_mut()) {
                    (*content, is_changed) = (Content::Picture(picture), true);
                    lie.stretch = 1.0; // it has its own proportions
                }
            }
        }
        ui.separator();
        let what = if is_text { "Letters" } else { "Height" };
        let hint =
            "The height of a capital letter, or of the whole picture. The corners and sides of the box resize it too";
        match &mut lie {
            Some(Lie { slot: Some(_), size, .. }) => {
                let field = egui::DragValue::new(size).range(1.0..=8192.0).max_decimals(1).suffix(" px");
                let field = field.clamp_existing_to_range(false); // fitted to a texture or a panel it may be larger
                is_changed |= setting(ui, what, |ui| ui.add(field)).on_hover_text(hint).changed();
            }
            lie => {
                let next = if is_text { &mut settings.text_size } else { &mut settings.picture_size };
                let size = lie.as_mut().map_or(next, |lie| &mut lie.size);
                let mut centimetres = *size * 100.0;
                let range = SIZES.start() * 100.0..=SIZES.end() * 100.0;
                let field = egui::DragValue::new(&mut centimetres).range(range).max_decimals(1).suffix(" cm");
                let field = field.clamp_existing_to_range(false); // as above, once it is brought to the model
                if setting(ui, what, |ui| ui.add(field.speed(0.2))).on_hover_text(hint).changed() {
                    (*size, is_changed) = (centimetres / 100.0, true);
                }
            }
        }
        if let Some(lie) = &mut lie {
            is_changed |= turn_field(ui, &mut lie.turn);
            is_changed |= group(ui, |ui| flip_buttons(ui, &mut lie.flips));
        }
        let fit = object
            .filter(|_| !is_text)
            .and_then(|object| group(ui, |ui| fit_buttons(ui, object.lie.slot.is_some(), count)));
        if lie.is_none_or(|lie| lie.slot.is_none()) {
            let both_sides = lie.as_mut().map_or(&mut settings.both_sides, |lie| &mut lie.both_sides);
            let button = switch(ui, both_sides, "Both sides");
            is_changed |= button.on_hover_text("On the left and the right of the model, readable on both").changed();
        }
        ui.separator();
        let mut is_another = self.tool.hand == Hand::Another;
        if self.tool.kind != Kind::Transform && count < 2 && (object.is_some() || is_another) {
            let hint = "The next click puts another one on the model, on a layer of its own, even on top of this one";
            if switch(ui, &mut is_another, "Another").on_hover_text(hint).clicked() {
                self.tool.hand = if is_another { Hand::Another } else { Hand::Chosen };
            }
        }
        let mut turn_into_paint = false;
        if object.is_some() {
            let hint = if is_text {
                "Makes it ordinary paint: it can be painted on then, but no longer changed as a text"
            } else {
                "Makes it ordinary paint, which is no longer moved and scaled as a picture. The brush and the eraser change \
                 the picture itself without this, and Delete takes out what is selected of it"
            };
            turn_into_paint = ui.button("To paint").on_hover_text(hint).clicked();
        } else {
            ui.weak("Click where it should go, or one that is there to change it");
        }

        if let Some((content, lie)) = content.zip(lie).filter(|_| is_changed) {
            let change = |object: &mut Placed| (object.content, object.lie) = (content, lie);
            self.change_canvas(ui.ctx(), |canvas, model, display, tool| {
                canvas.change_object(model, display, tool, change)
            });
        }
        if let Some(to) = fit {
            self.change_canvas(ui.ctx(), |canvas, model, display, tool| canvas.fit_picture(model, display, tool, to));
            self.step(Document::commit);
            // so that the UV view shows where it is now
            if let Some(open) = self.open.as_deref_mut() {
                let document = &open.canvas.document;
                let object = document.layers()[document.active()].object();
                open.slot = object.and_then(|object| object.lie.slot).unwrap_or(open.slot);
            }
        }
        if let Some(colour) = new_colour {
            self.change_canvas(ui.ctx(), |canvas, model, display, tool| {
                canvas.colour_texts(model, display, tool, colour)
            });
        }
        if turn_into_paint {
            self.step(Document::turn_into_paint);
        }
    }

    /// Changes texts and pictures, as [`Self::change_live`] does it.
    fn change_canvas(
        &mut self,
        ctx: &egui::Context,
        change: impl FnOnce(&mut Canvas, &Model, &Display, &mut Tool) -> Result<()>,
    ) {
        let Some(open) = self.open.as_deref_mut() else { return };
        let result = change(&mut open.canvas, &open.vehicle, self.display, self.tool);
        *self.error = result.err().map(|error| format!("{error:#}"));
        *self.unfinished = Some(ctx.input(|input| input.time));
    }

    /// Instead of the options of a text or picture that was placed while other parts of the model were shown.
    fn other_view_options(&mut self, ui: &mut egui::Ui, object: &Placed) {
        let model = object.view["model"].as_str();
        let is_elsewhere = model.is_some_and(|model| model != self.display.model);
        if is_elsewhere {
            ui.weak("This was placed on another variant of the model.");
        } else {
            ui.weak("Other parts of the model are shown than when this was placed.");
        }
        let hint = "Opens, closes, shows and hides parts and slots as they were then, on the variant that was open";
        if ui.button("Show them as they were").on_hover_text(hint).clicked() {
            match model.filter(|_| is_elsewhere) {
                Some(model) => *self.wish = Some(Wish::ShowModel(model.to_owned(), object.view.clone())),
                None => *self.error = self.display.show_again(&object.view).err().map(|error| format!("{error:#}")),
            }
        }
        let hint = "Lays it on what is shown now. What it had on parts that are hidden or elsewhere now is gone";
        if ui.button("Use what is shown now").on_hover_text(hint).clicked()
            && let Some(open) = self.open.as_deref_mut()
        {
            let result = open.canvas.use_view(&open.vehicle, self.display, self.tool);
            *self.error = result.err().map(|error| format!("{error:#}"));
            self.step(Document::commit);
        }
    }
}

/// The words, the font and the colour. Returns whether something was changed.
fn text_fields(
    ui: &mut egui::Ui,
    text: &mut Text,
    fonts: &mut Fonts,
    palettes: &mut Palettes,
    recent: &[Colour],
) -> bool {
    let rows = (text.text.matches('\n').count() + 1).min(4);
    let width = if ui.layout().is_vertical() { f32::INFINITY } else { 140.0 };
    let field = egui::TextEdit::multiline(&mut text.text).desired_rows(rows).desired_width(width).hint_text("Text");
    let is_changed = ui.add(field).on_hover_text("What it says. Enter starts another line").changed();
    is_changed | group(ui, |ui| letter_fields(ui, text, fonts, palettes, recent))
}

/// The font, its styles and the colour. Returns whether something was changed.
fn letter_fields(
    ui: &mut egui::Ui,
    text: &mut Text,
    fonts: &mut Fonts,
    palettes: &mut Palettes,
    recent: &[Colour],
) -> bool {
    let mut is_changed = false;
    let search = ui.scope_id().with("font search");
    let combo = egui::ComboBox::from_id_salt("font").width(110.0).height(400.0).selected_text(&text.font).truncate();
    let combo = combo.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    combo.show_ui(ui, |ui| {
        let mut wanted: String = ui.data(|data| data.get_temp(search)).unwrap_or_default();
        ui.add(egui::TextEdit::singleline(&mut wanted).hint_text("Search"));
        let words = wanted.to_lowercase();
        for family in fonts.families().iter().filter(|family| family.to_lowercase().contains(&words)) {
            if ui.selectable_label(*family == text.font, family).clicked() {
                (text.font, is_changed) = (family.clone(), true);
                ui.close();
            }
        }
        ui.data_mut(|data| data.insert_temp(search, wanted));
    });
    let styles = fonts.styles(&text.font);
    for (has, value, label, hint) in
        [(styles.bold, &mut text.bold, "B", "Bold"), (styles.italic, &mut text.italic, "I", "Italic")]
    {
        let button = ui.add_enabled(has, egui::Button::selectable(*value && has, label));
        if button.on_hover_text(hint).on_disabled_hover_text("This font has no such letters").clicked() {
            (*value, is_changed) = (!*value, true);
        }
    }
    is_changed |= typesetting_menu(ui, &mut text.typesetting);
    is_changed | palettes.button(ui, recent, &mut text.colour)
}

/// How the letters stand to each other. Returns whether something was changed.
fn typesetting_menu(ui: &mut egui::Ui, set: &mut Typesetting) -> bool {
    let before = *set;
    let (button, _) = staying_open("Spacing").ui(ui, |ui| {
        egui::Grid::new("typesetting").num_columns(2).show(ui, |ui| {
            let hint = "Between the letters, in heights of a capital letter. Less than 0 brings them closer";
            percent_row(ui, "Letter spacing", &mut set.letter_spacing, Typesetting::LETTER_SPACINGS, hint);
            let hint = "From one line to the next. 100% is the usual for the font";
            percent_row(ui, "Line spacing", &mut set.line_spacing, Typesetting::LINE_SPACINGS, hint);
            ui.label("Slant");
            let slider = egui::Slider::new(&mut set.slant, Typesetting::SLANTS).max_decimals(1).suffix("°");
            ui.add(slider)
                .on_hover_text("Leans the letters, to the right above 0. Works with every font, also without italics");
            ui.end_row();
            ui.label("Lines");
            ui.horizontal(|ui| {
                for (align, label, hint) in [
                    (TextAlign::Left, "Left", "All lines start at the left"),
                    (TextAlign::Centre, "Centre", "Every line is in the middle"),
                    (TextAlign::Right, "Right", "All lines end at the right"),
                ] {
                    ui.selectable_value(&mut set.align, align, label).on_hover_text(hint);
                }
            });
            ui.end_row();
        });
        let is_usual = *set == Typesetting::default();
        if ui.add_enabled(!is_usual, egui::Button::new("Reset")).on_hover_text("As the font has it, centred").clicked()
        {
            *set = Typesetting::default();
        }
    });
    button.on_hover_text(
        "Letter and line spacing, slant, and how lines are aligned. Drag a side of the box for the width",
    );
    *set != before
}

fn percent_row(ui: &mut egui::Ui, label: &str, value: &mut f32, range: RangeInclusive<f32>, hint: &str) {
    ui.label(label);
    let mut percent = *value * 100.0;
    let slider = egui::Slider::new(&mut percent, range.start() * 100.0..=range.end() * 100.0);
    if ui.add(slider.max_decimals(1).suffix("%")).on_hover_text(hint).changed() {
        *value = percent / 100.0;
    }
    ui.end_row();
}

/// `None` when the user changed their mind.
fn choose_picture() -> Result<Option<Picture>> {
    picture_files::choose().map(|path| read_picture(&path)).transpose()
}

fn turn_field(ui: &mut egui::Ui, turn: &mut f32) -> bool {
    let mut degrees = turn.to_degrees();
    let field = egui::DragValue::new(&mut degrees).range(-180.0..=180.0).max_decimals(1).suffix("°");
    let hint = "Clockwise. The round handle turns it too, with Shift only in steps of 15°";
    let is_changed = setting(ui, "Turn", |ui| ui.add(field)).on_hover_text(hint).changed();
    if is_changed {
        *turn = degrees.to_radians();
    }
    is_changed
}

fn flip_buttons(ui: &mut egui::Ui, flips: &mut [bool; 2]) -> bool {
    let mut is_changed = false;
    for (side, label, hint) in [(0, "Flip across", "Left and right"), (1, "Flip down", "Top and bottom")] {
        if ui.button(label).on_hover_text(hint).clicked() {
            flips[side] = !flips[side];
            is_changed = true;
        }
    }
    is_changed
}

/// `count`: of the layers that are chosen.
fn fit_buttons(ui: &mut egui::Ui, is_flat: bool, count: usize) -> Option<FitTo> {
    let flat_only = "Only for a picture that lies flat on a texture: Ctrl+click in the UV view brings this one there";
    let panel = "Makes the picture as large as fits into the upright rectangle around the UV panel under its middle. One on the \
                 model comes to lie flat on that texture";
    let texture = "Makes the picture as large as fits into the whole texture";
    let mut clicked = None;
    for (to, label, hint) in [(FitTo::Panel, "Fit panel", panel), (FitTo::Texture, "Fit texture", texture)] {
        let hint = format!("{hint}. It keeps its own proportions, and if it leans it is turned straight");
        let is_possible = is_flat || to == FitTo::Panel;
        let why_not = if is_possible { "Choose only this picture to fit it" } else { flat_only };
        let button = ui.add_enabled(is_possible && count < 2, egui::Button::new(label));
        if button.on_hover_text(hint).on_disabled_hover_text(why_not).clicked() {
            clicked = Some(to);
        }
    }
    clicked
}

/// The picture in a file, as a PNG.
pub fn read_picture(path: &Path) -> Result<Picture> {
    let file = picture_files::read(path)?;
    read_png(&file).with_context(|| format!("could not use {}", path.display()))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(Picture { name, file: Arc::new(file) })
}

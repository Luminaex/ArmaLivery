//! The layer panel.

use eframe::egui::{self, Align2, Key, Sense, Stroke, TextStyle};
use paint_core::{Blend, Content, Document, Effects, Layer};

use crate::editor::{Editor, Wish};
use crate::model::Opened;
use crate::open::Open;
use crate::palettes::{Colour, Palettes};
use crate::shortcuts::{Action, Shortcuts};
use crate::widgets::percent_slider;

/// The menu behind the right button.
#[derive(Clone, Copy)]
enum Command {
    Duplicate,
    MergeDown,
    Clear,
    DeleteSelected,
    Delete,
    Rename,
}

/// What is dragged when a layer is moved: its number.
struct Dragged(usize);

impl<V: Opened> Editor<'_, V> {
    pub fn layers(&mut self, ui: &mut egui::Ui) {
        let Some(open) = self.open.as_deref() else { return };
        let can_merge = open.canvas.document.can_merge_down();
        let has_selection = open.canvas.document.selection().is_some();
        let hint = |shortcuts: &Shortcuts, text, action| shortcuts.hint(text, action);
        ui.horizontal_wrapped(|ui| {
            let new = hint(self.shortcuts, "An empty layer above the chosen one", Action::NewLayer);
            if ui.button("New").on_hover_text(new).clicked() {
                self.step(Document::add_layer);
            }
            let duplicate = hint(self.shortcuts, "A copy of this layer above it", Action::DuplicateLayer);
            if ui.button("Duplicate").on_hover_text(duplicate).clicked() {
                self.step(Document::duplicate_layer);
            }
            let merge = ui.add_enabled(can_merge, egui::Button::new("Merge down"));
            let merge = merge.on_disabled_hover_text(
                "Needs a layer below. Both must be shown, and the lower one must have the blend mode Normal.",
            );
            let text = "Make this layer and the one below it a single one. A blend mode of this layer then no longer \
                        changes the game's texture or layers further down. Texts, pictures and effects become paint";
            if merge.on_hover_text(hint(self.shortcuts, text, Action::MergeDown)).clicked() {
                self.merge_down();
            }
            let (label, text) = if has_selection {
                let text = "Delete the selected paint on this layer. For the whole layer, clear the selection first or \
                            right click the layer";
                ("Delete selected", text)
            } else {
                ("Delete", "Delete this layer")
            };
            if ui.button(label).on_hover_text(hint(self.shortcuts, text, Action::DeleteLayer)).clicked() {
                self.delete();
            }
        });
        self.active_layer_settings(ui);
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let count = self.open.as_deref().map_or(0, |open| open.canvas.document.layers().len());
            // the top layer is the first in the list; a change ends it, as the numbers may not be right any more
            for number in (0..count).rev() {
                if self.layer_row(ui, number) {
                    break;
                }
            }
            ui.weak("The original texture lies under all layers.");
        });
    }

    /// Does nothing where the button for it is grey.
    pub fn merge_down(&mut self) {
        self.step(|document| {
            if document.can_merge_down() {
                document.merge_down();
            }
        });
    }

    /// The selected paint, or the layer when nothing is selected.
    pub fn delete(&mut self) {
        let has_selection = |open: &Open<V>| open.canvas.document.selection().is_some();
        if self.open.as_deref().is_some_and(has_selection) { self.delete_selected() } else { self.delete_layer() }
    }

    fn delete_selected(&mut self) {
        self.step(|_| {}); // which puts down what is moved
        if let Some(open) = self.open.as_deref_mut().filter(|open| !open.canvas.is_painting()) {
            *self.error = open.canvas.delete_selected().err().map(|error| format!("{error:#}"));
        }
    }

    /// Asks first when it is the only one.
    pub fn delete_layer(&mut self) {
        let Some(open) = self.open.as_deref().filter(|open| !open.canvas.is_painting()) else { return };
        if open.canvas.document.layers().len() == 1 {
            *self.wish = Some(Wish::DeleteLastLayer);
        } else {
            self.step(Document::delete_layer);
        }
    }

    fn active_layer_settings(&mut self, ui: &mut egui::Ui) {
        let Some(open) = self.open.as_deref() else { return };
        let active = open.canvas.document.active();
        let Layer { mut opacity, blend, .. } = *open.canvas.document.layers()[active];
        ui.horizontal_wrapped(|ui| {
            let mut chosen = blend;
            egui::ComboBox::from_id_salt("blend").selected_text(blend.label()).height(500.0).show_ui(ui, |ui| {
                for blend in Blend::ALL {
                    ui.selectable_value(&mut chosen, blend, blend.label());
                }
            });
            if chosen != blend {
                self.step(|document| {
                    document.change_layer(active, |layer| layer.blend = chosen);
                    document.commit();
                });
            }
            let hint = "Of everything on the layer";
            let slider = percent_slider(ui, "Opacity", &mut opacity, 0.0, hint);
            if slider.changed() {
                self.change_live(ui.ctx(), |document| document.change_layer(active, |layer| layer.opacity = opacity));
            }
            let hint = "Outline, shadow and a change of colours for everything on this layer";
            ui.toggle_value(self.effects_open, "Effects").on_hover_text(hint);
        });
    }

    /// The window with the effects of the chosen layer.
    pub fn effects(&mut self, ctx: &egui::Context) {
        let Some(open) = self.open.as_deref() else { return };
        let active = open.canvas.document.active();
        let layer = &open.canvas.document.layers()[active];
        let (before, title) = (layer.effects, format!("Effects of \"{}\"", layer.name));
        let (mut effects, mut is_open) = (before, *self.effects_open);
        let window = egui::Window::new(title).id(egui::Id::unique("effects")).open(&mut is_open);
        window.resizable(false).default_pos([480.0, 110.0]).show(ctx, |ui| {
            effect_settings(ui, &mut effects, self.palettes, self.recent);
        });
        *self.effects_open = is_open;
        if effects != before {
            self.change_live(ctx, |document| document.change_layer(active, |layer| layer.effects = effects));
        }
    }

    /// What there is to do with a layer, which is chosen by the click that opens the menu. Returns whether the numbers of
    /// the layers may have changed.
    fn layer_menu(&mut self, response: &egui::Response, number: usize) -> bool {
        if response.secondary_clicked() {
            self.step(|document| document.select_layer(number));
        }
        let Some(document) = self.open.as_deref().map(|open| &open.canvas.document) else { return false };
        let (can_merge, is_empty) = (document.can_merge_down(), document.layers()[number].is_empty());
        let (clear, delete) = if document.selection().is_some() {
            let clear = (Command::DeleteSelected, "Delete selected paint", Some(Action::DeleteLayer), !is_empty);
            (clear, (Command::Delete, "Delete layer", None, true))
        } else {
            let delete = (Command::Delete, "Delete layer", Some(Action::DeleteLayer), true);
            ((Command::Clear, "Clear", None, !is_empty), delete)
        };
        let shortcuts = self.shortcuts;
        let mut chosen = None;
        response.context_menu(|ui| {
            for (command, label, key, is_possible) in [
                (Command::Duplicate, "Duplicate", Some(Action::DuplicateLayer), true),
                (Command::MergeDown, "Merge down", Some(Action::MergeDown), can_merge),
                clear,
                delete,
                (Command::Rename, "Rename", None, true),
            ] {
                let key = key.and_then(|action| shortcuts.of(action)).map_or(String::new(), |key| key.to_string());
                if ui.add_enabled(is_possible, egui::Button::new(label).shortcut_text(key)).clicked() {
                    chosen = Some(command);
                }
            }
        });
        let Some(command) = chosen else { return false };
        self.step(|document| document.select_layer(number)); // a key may have chosen another one meanwhile
        match command {
            Command::Duplicate => self.step(Document::duplicate_layer),
            Command::MergeDown => self.merge_down(),
            Command::Clear => self.step(Document::clear_layer),
            Command::DeleteSelected => self.delete_selected(),
            Command::Delete => self.delete_layer(),
            Command::Rename => {
                if let Some(open) = self.open.as_deref_mut() {
                    open.renaming = Some((number, open.canvas.document.layers()[number].name.clone()));
                }
            }
        }
        true
    }

    /// Returns whether the numbers of the layers may have changed.
    fn layer_row(&mut self, ui: &mut egui::Ui, number: usize) -> bool {
        let Some(open) = self.open.as_deref_mut() else { return false };
        let document = &open.canvas.document;
        let (layer, is_active) = (document.layers()[number].clone(), document.active() == number);
        let mut moved = false;
        ui.horizontal(|ui| {
            let mut visible = layer.visible;
            let hint = "Show this layer. Alt+click: show only this one, and again: those that were shown before";
            if ui.checkbox(&mut visible, "").on_hover_text(hint).changed() {
                let is_alone = ui.input(|input| input.modifiers.alt);
                self.step(
                    |document| {
                        if is_alone { document.show_alone(number) } else { document.set_visible(number, visible) }
                    },
                );
            }
            if self.rename_field(ui, number) {
                return;
            }
            let height = ui.text_style_height(&TextStyle::Body) + 8.0;
            let size = egui::vec2(ui.available_width(), height);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
            let style = ui.style().interact_selectable(&response, is_active);
            let painter = ui.painter_at(rect);
            if is_active || response.hovered() {
                painter.rect_filled(rect, style.corner_radius, style.weak_bg_fill);
            }
            let colour = if layer.is_shown() { style.text_color() } else { ui.visuals().weak_text_color() };
            let font = TextStyle::Body.resolve(ui.style());
            let inside = rect.shrink2(egui::vec2(6.0, 0.0));
            let settings = match (layer.blend, (layer.opacity * 100.0).round()) {
                (Blend::Normal, 100.0) => String::new(),
                (Blend::Normal, percent) => format!("{percent}%"),
                (blend, 100.0) => blend.label().to_owned(),
                (blend, percent) => format!("{}, {percent}%", blend.label()),
            };
            let kind = layer.object().map(|object| match object.content {
                Content::Text(_) => "text",
                Content::Picture(_) => "picture",
            });
            let effects = (!layer.effects.is_none()).then_some("effects");
            let details = [Some(settings.as_str()).filter(|settings| !settings.is_empty()), effects, kind];
            let details = details.into_iter().flatten().collect::<Vec<_>>().join(", ");
            let details = painter.text(inside.right_center(), Align2::RIGHT_CENTER, details, font.clone(), colour);
            let for_name = inside.with_max_x(details.left() - 8.0);
            ui.painter_at(for_name).text(inside.left_center(), Align2::LEFT_CENTER, &layer.name, font, colour);

            response.dnd_set_drag_payload(Dragged(number));
            if let Some(dragged) = response.dnd_hover_payload::<Dragged>()
                && dragged.0 != number
            {
                // it takes this layer's place, which moves over to where it came from
                let y = if dragged.0 < number { rect.top() } else { rect.bottom() };
                painter.hline(rect.x_range(), y, Stroke::new(3.0, ui.visuals().selection.stroke.color));
            }
            if let Some(dragged) = response.dnd_release_payload::<Dragged>()
                && dragged.0 != number
            {
                self.step(|document| document.move_layer(dragged.0, number));
                moved = true;
            } else if response.double_clicked() {
                if let Some(open) = self.open.as_deref_mut() {
                    open.renaming = Some((number, layer.name.clone()));
                }
            } else if response.clicked() {
                self.step(|document| document.select_layer(number));
            }
            moved |= self.layer_menu(&response, number);
            response
                .on_hover_text("Click: work on this layer. Double click: rename it. Drag: move it. Right click: more.");
        });
        moved
    }

    /// The field for a layer's new name; returns whether this layer is being renamed.
    fn rename_field(&mut self, ui: &mut egui::Ui, number: usize) -> bool {
        let Some((_, name)) =
            self.open.as_deref_mut().and_then(|open| open.renaming.as_mut()).filter(|(renamed, _)| *renamed == number)
        else {
            return false;
        };
        let field = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
        if !field.lost_focus() {
            field.request_focus();
            return true;
        }
        if ui.input(|input| input.key_pressed(Key::Escape))
            && let Some(open) = self.open.as_deref_mut()
        {
            open.renaming = None;
        }
        self.step(|_| {}); // which takes the name
        true
    }
}

fn effect_settings(ui: &mut egui::Ui, effects: &mut Effects, palettes: &mut Palettes, recent: &[Colour]) {
    let centimetres = |ui: &mut egui::Ui, label: &str, metres: &mut f32, lowest: f32, hint: &str| {
        ui.label(label);
        let mut value = *metres * 100.0;
        let slider = egui::Slider::new(&mut value, lowest..=20.0).logarithmic(true).smallest_positive(0.1);
        if ui.add(slider.max_decimals(1).suffix(" cm")).on_hover_text(hint).changed() {
            *metres = value / 100.0;
        }
        ui.end_row();
    };
    egui::Grid::new("effects").num_columns(2).show(ui, |ui| {
        let mut has_outline = effects.outline.is_some();
        if ui.checkbox(&mut has_outline, "Outline").changed() {
            effects.outline = has_outline.then(Default::default);
        }
        if let Some(outline) = &mut effects.outline {
            palettes.button(ui, recent, &mut outline.colour);
            ui.end_row();
            centimetres(ui, "Width", &mut outline.width, 0.1, "Around the paint, measured on the model");
        } else {
            ui.end_row();
        }
        let mut has_shadow = effects.shadow.is_some();
        if ui.checkbox(&mut has_shadow, "Shadow").changed() {
            effects.shadow = has_shadow.then(Default::default);
        }
        if let Some(shadow) = &mut effects.shadow {
            palettes.button(ui, recent, &mut shadow.colour);
            ui.end_row();
            percent_slider(ui, "Opacity", &mut shadow.opacity, 0.0, "How dark it is");
            ui.end_row();
            ui.label("Direction");
            let mut degrees = shadow.direction.to_degrees();
            let slider = egui::Slider::new(&mut degrees, -180.0..=180.0).fixed_decimals(0).suffix("°");
            if ui.add(slider).on_hover_text("0 is to the right as one looks at the surface, 90 is down").changed() {
                shadow.direction = degrees.to_radians();
            }
            ui.end_row();
            centimetres(ui, "Distance", &mut shadow.distance, 0.0, "How far it is moved, measured on the model");
            centimetres(ui, "Softness", &mut shadow.softness, 0.0, "How wide its edge is");
        } else {
            ui.end_row();
        }
        ui.label("Hue");
        let slider = egui::Slider::new(&mut effects.hue, -180.0..=180.0).fixed_decimals(0).suffix("°");
        ui.add(slider).on_hover_text("Turns the colours of the paint round the colour circle");
        ui.end_row();
        for (label, value, hint) in [
            ("Saturation", &mut effects.saturation, "Down to grey, up to twice as colourful"),
            ("Brightness", &mut effects.brightness, "Down to black, up to white"),
        ] {
            percent_slider(ui, label, value, -100.0, hint);
            ui.end_row();
        }
    });
    if ui.add_enabled(!effects.is_none(), egui::Button::new("Reset")).on_hover_text("No effects").clicked() {
        *effects = Effects::default();
    }
}

//! The layer panel.

use eframe::egui::{self, Align2, Color32, FontId, Key, Sense, Stroke, StrokeKind, TextStyle};
use egui_phosphor::regular as icon;
use paint_core::{Blend, Content, Document, Effects, Finish, OutlineEffect, Pattern, PatternKind, ShadowEffect};

use crate::canvas::Hand;
use crate::editor::{Editor, Wish};
use crate::menus::Menus;
use crate::model::Opened;
use crate::open::Open;
use crate::palettes::{Colour, Palettes};
use crate::samples::{Sample, samples};
use crate::shortcuts::Action;
use crate::theme;
use crate::widgets::{percent_slider, setting, shortened};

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

/// Side of the square with a layer's colour.
const CHIP: f32 = 18.0;
/// Width of the eye before it.
const EYE: f32 = 24.0;

/// What the samples show. The names are short, as the samples are narrow.
const FINISHES: [Sample; 8] = {
    const fn known(name: &'static str, number: usize, hint: &'static str) -> Sample {
        Sample { name, look: Some(Finish::ALL[number].1), hint }
    }
    [
        Sample {
            name: "As the game",
            look: None,
            hint: "Leaves the shine as it is under these layers: the game's, or that of a layer further down",
        },
        known("Matte", 0, "Dull paint without any reflection"),
        known("Satin", 1, "A soft glow"),
        known("Gloss", 2, "Like a clean car"),
        known("Polished", 3, "Clear reflections in the colours of the layer"),
        known("Chrome", 4, "Nearly a mirror; the colours are dark under it"),
        known(
            "Carbon",
            5,
            "Carbon fibre: a weave in the colours of the layer, under clear varnish. It looks best on dark grey",
        ),
        known("Metallic", 6, "Metallic paint: fine flakes in the colours of the layer"),
    ]
};

/// What a finish does apart from its shine.
fn more_finish(ui: &mut egui::Ui, old: Finish, picked: &mut Finish, dragged: &mut Finish) {
    let hint = "Above 0 the paint stands out from the surface, and below 0 it is cut into it, such as lettering, rivets and \
                panel lines. Its edges are what you see of it";
    let mut percent = dragged.relief * 100.0;
    let slider = egui::Slider::new(&mut percent, -100.0..=100.0).fixed_decimals(0).suffix("%");
    if setting(ui, "Relief", |ui| ui.add(slider)).on_hover_text(hint).changed() {
        dragged.relief = percent / 100.0;
    }
    setting(ui, "Wear", |ui| {
        let label = old.pattern.map_or("none", |pattern| pattern.kind.label());
        let list = egui::ComboBox::from_id_salt("pattern").selected_text(label);
        let list = list.show_ui(ui, |ui| {
            if ui.selectable_label(old.pattern.is_none(), "none").clicked() {
                picked.pattern = None;
            }
            for kind in PatternKind::ALL {
                let is_it = old.pattern.is_some_and(|pattern| pattern.kind == kind);
                if ui.selectable_label(is_it, kind.label()).clicked() && !is_it {
                    picked.pattern = Some(Pattern::new(kind));
                }
            }
        });
        list.response.on_hover_text(
            "Only a part of the paint is seen, as scratches, chips or grime. Fill a layer with the colour of bare metal or of dirt and \
             choose one. It is part of the paint, so an export has it too",
        );
    });
    if let Some(pattern) = &mut dragged.pattern {
        percent_slider(ui, "Amount", &mut pattern.amount, 0.0, "How much of the surface has it");
        let size = egui::Slider::new(&mut pattern.size, Pattern::SIZES[0]..=Pattern::SIZES[1]);
        let size = size.logarithmic(true).fixed_decimals(2).suffix(" m");
        setting(ui, "Size", |ui| ui.add(size)).on_hover_text("How large its pieces are");
    }
    setting(ui, "Heat", |ui| {
        let mut is_marked = old.heat.is_some();
        let hint = "How warm the paint is for a thermal camera, whatever its colour: a marking that only is seen there. The 3D view does \
                    not show it. With \"Finish only\" it is not seen without one";
        if ui.checkbox(&mut is_marked, "Thermal").on_hover_text(hint).changed() {
            picked.heat = is_marked.then_some(1.0);
        }
        if let Some(heat) = &mut dragged.heat {
            ui.spacing_mut().slider_width = (ui.available_width() - 130.0).max(40.0);
            percent_slider(
                ui,
                "Warmth",
                heat,
                0.0,
                "0 stays as cold as its surroundings, and 100 is as warm as a hot engine",
            );
        }
    });
}

impl<V: Opened> Editor<'_, V> {
    pub fn layers(&mut self, ui: &mut egui::Ui) {
        let Some(open) = self.open.as_deref() else { return };
        let merging = open.canvas.document.merging().map_err(|error| format!("{error:#}"));
        let count = open.canvas.document.chosen().len();
        let deletes_paint = deletes_paint(&open.canvas.document);
        ui.horizontal(|ui| {
            let hint = self.shortcuts.hint("An empty layer above the chosen one", Action::NewLayer);
            if ui.button((icon::PLUS, "New layer")).on_hover_text(hint).clicked() {
                self.step(Document::add_layer);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = match (deletes_paint, count) {
                    (true, _) => {
                        "Delete the selected paint on the chosen layers. For whole layers, clear the selection first or right \
                         click one"
                    }
                    (false, 1) => "Delete this layer",
                    (false, _) => "Delete the chosen layers",
                };
                let hint = self.shortcuts.hint(text, Action::DeleteLayer);
                let delete = named(ui.button(icon::TRASH), if deletes_paint { "Delete selected" } else { "Delete" });
                if delete.on_hover_text(hint).clicked() {
                    self.delete();
                }
                let text = "Make this layer and the one below it, or the chosen ones, a single one. A blend mode of an upper \
                            one then no longer changes the game's texture or layers further down. Texts, pictures and effects \
                            become paint";
                let hint = self.shortcuts.hint(text, Action::MergeDown);
                let merge = ui.add_enabled(merging.is_ok(), egui::Button::new(icon::ARROW_LINE_DOWN));
                let merge = named(merge, if count > 1 { "Merge" } else { "Merge down" });
                let merge = merge.on_disabled_hover_text(merging.err().unwrap_or_default());
                if merge.on_hover_text(hint).clicked() {
                    self.merge_down();
                }
                let hint = self.shortcuts.hint("A copy of each chosen layer above them", Action::DuplicateLayer);
                if named(ui.button(icon::COPY), "Duplicate").on_hover_text(hint).clicked() {
                    self.duplicate_layer();
                }
            });
        });
        // what comes under the list keeps its place while there are many layers
        let (row, gap) = (
            ui.spacing().interact_size.y.max(ui.text_style_height(&TextStyle::Body) + 6.0),
            ui.spacing().item_spacing.y,
        );
        let below = 2.0 * row + 6.0 + 4.0 * gap;
        let highest = (ui.available_height() - below).max(2.0 * row);
        egui::ScrollArea::vertical().auto_shrink([false, true]).max_height(highest).show(ui, |ui| {
            let count = self.open.as_deref().map_or(0, |open| open.canvas.document.layers().len());
            // the top layer is the first in the list; a change ends it, as the numbers may not be right any more
            for number in (0..count).rev() {
                if self.layer_row(ui, number) {
                    break;
                }
            }
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), row_height(ui)), Sense::hover());
            let chip = egui::Rect::from_center_size(
                egui::pos2(rect.left() + EYE + 8.0 + 7.0 + CHIP / 2.0, rect.center().y),
                egui::Vec2::splat(CHIP),
            );
            let weak = ui.visuals().weak_text_color();
            ui.painter().text(chip.center(), Align2::CENTER_CENTER, icon::STACK, FontId::proportional(16.0), weak);
            let font = TextStyle::Body.resolve(ui.style());
            let at = egui::pos2(chip.right() + 8.0, rect.center().y);
            ui.painter().text(at, Align2::LEFT_CENTER, "The game's own texture", font, weak);
            response.on_hover_text("It lies under all layers, and is seen where they have no paint");
        });
        ui.separator();
        self.active_layer_settings(ui);
    }

    /// Says why not where the button for it is grey.
    pub fn merge_down(&mut self) {
        let mut result = Ok(());
        self.step(|document| result = document.merge_down());
        *self.error = result.err().map(|error| format!("{error:#}"));
    }

    pub fn duplicate_layer(&mut self) {
        self.tool.hand = Hand::Chosen;
        self.step(Document::duplicate_layer);
    }

    /// The selected paint, or the chosen layers when nothing is selected.
    pub fn delete(&mut self) {
        let has_paint = |open: &Open<V>| deletes_paint(&open.canvas.document);
        if self.open.as_deref().is_some_and(has_paint) { self.delete_selected() } else { self.delete_layer() }
    }

    fn delete_selected(&mut self) {
        self.step(|_| {}); // which puts down what is moved
        if let Some(open) = self.open.as_deref_mut().filter(|open| !open.canvas.is_painting()) {
            *self.error = open
                .canvas
                .delete_selected(&open.vehicle, self.display, self.tool)
                .err()
                .map(|error| format!("{error:#}"));
        }
    }

    /// Asks first when no other one would be left.
    pub fn delete_layer(&mut self) {
        let Some(open) = self.open.as_deref().filter(|open| !open.canvas.is_painting()) else { return };
        let document = &open.canvas.document;
        if document.layers().len() == document.chosen().len() {
            *self.wish = Some(Wish::DeleteLastLayer);
        } else {
            self.step(Document::delete_layer);
        }
    }

    fn active_layer_settings(&mut self, ui: &mut egui::Ui) {
        let Some(open) = self.open.as_deref() else { return };
        let (active, chosen_layers) = (open.canvas.document.active(), open.canvas.document.chosen());
        let layer = &open.canvas.document.layers()[active];
        let (name, mut opacity, blend) = (layer.name.clone(), layer.opacity, layer.blend);
        ui.horizontal(|ui| {
            let letters = ((ui.available_width() - 172.0) / 7.0).max(6.0) as usize;
            ui.label(match chosen_layers.len() {
                1 => format!("{}:", shortened(&name, letters)),
                count => format!("{count} layers:"),
            });
            let mut chosen = blend;
            let list = egui::ComboBox::from_id_salt("blend").width(80.0).selected_text(blend.label()).height(500.0);
            let list = list.show_ui(ui, |ui| {
                for blend in Blend::ALL {
                    ui.selectable_value(&mut chosen, blend, blend.label());
                }
            });
            list.response.on_hover_text("How the chosen layers mix with what is under them");
            if chosen != blend {
                self.step(|document| {
                    chosen_layers.iter().for_each(|&layer| document.change_layer(layer, |layer| layer.blend = chosen));
                    document.commit();
                });
            }
            let hint = "Outline, shadow and a change of colours for everything on the chosen layers";
            if ui.button("Effects...").on_hover_text(hint).clicked() {
                *self.effects_open = !*self.effects_open;
            }
        });
        if percent_slider(ui, "Opacity", &mut opacity, 0.0, "Of everything on the chosen layers").changed() {
            self.change_live(ui.ctx(), |document| {
                let layers = chosen_layers.iter();
                layers.for_each(|&layer| document.change_layer(layer, |layer| layer.opacity = opacity));
            });
        }
    }

    /// The finish of the active layer, or of one that has none.
    fn layers_finish(&self) -> Option<(Option<Finish>, Vec<usize>)> {
        let document = &self.open.as_deref()?.canvas.document;
        Some((document.layers()[document.active()].finish, document.chosen()))
    }

    /// How the chosen layers shine where they are painted, for a program that has a use for it.
    pub fn finish_samples(&mut self, ui: &mut egui::Ui) {
        let Some((finish, chosen)) = self.layers_finish() else { return };
        let old = finish.unwrap_or(Finish::NONE);
        let shines_as = |sample: &Sample| old.shining_as(sample.look.unwrap_or(Finish::NONE)) == old;
        if let Some(number) = samples(ui, &FINISHES, FINISHES.iter().position(shines_as)) {
            let new = old.shining_as(FINISHES[number].look.unwrap_or(Finish::NONE));
            self.step(|document| {
                set_finish(document, &chosen, new);
                document.commit();
            });
        }
    }

    /// The same by numbers, and what else the chosen layers make of the surface.
    pub fn finish_details(&mut self, ui: &mut egui::Ui) {
        let Some((finish, chosen)) = self.layers_finish() else { return };
        let old = finish.unwrap_or(Finish::NONE);
        // what is picked is a step of its own, and what is dragged becomes one once that ends
        let (mut picked, mut dragged) = (old, old);
        if !old.keeps_shine {
            let hint = "How much light it gives back: from dull paint to a mirror";
            percent_slider(ui, "Shine", &mut dragged.shine, 0.0, hint);
            let hint = "How small and clear the lights on it are: from a wide glow to points";
            percent_slider(ui, "Sharpness", &mut dragged.sharpness, 0.0, hint);
        }
        if finish.is_some() {
            ui.checkbox(&mut picked.alone, "Finish only").on_hover_text(
                "Only the finish is seen, and not the colours of the layer. Paint it first and then tick this, as you would not \
                 see what you paint",
            );
        }
        egui::CollapsingHeader::new("Relief, wear and heat").id_salt("more finish").show(ui, |ui| {
            more_finish(ui, old, &mut picked, &mut dragged);
        });
        if picked != old {
            self.step(|document| {
                set_finish(document, &chosen, picked);
                document.commit();
            });
        } else if dragged != old {
            self.change_live(ui.ctx(), |document| set_finish(document, &chosen, dragged));
        }
    }

    /// The window with the effects of the active layer. What is changed there changes on others that are chosen, too. A
    /// click beside it closes it.
    pub fn effects(&mut self, ctx: &egui::Context) {
        if !*self.effects_open {
            return;
        }
        let Some(open) = self.open.as_deref() else { return };
        let (active, chosen) = (open.canvas.document.active(), open.canvas.document.chosen());
        let layers = open.canvas.document.layers();
        let has_effects = chosen.iter().any(|&layer| !layers[layer].effects.is_none());
        let (before, title) = match chosen.len() {
            1 => (layers[active].effects, format!("Effects of \"{}\"", layers[active].name)),
            count => (layers[active].effects, format!("Effects of {count} layers")),
        };
        let (mut effects, mut is_open, mut is_reset) = (before, true, false);
        let window = egui::Window::new(title).id(egui::Id::unique("effects")).open(&mut is_open);
        let shown = window.resizable(false).default_pos([480.0, 110.0]).show(ctx, |ui| {
            effect_settings(ui, &mut effects, self.palettes, self.recent);
            let reset = ui.add_enabled(has_effects, egui::Button::new("Reset"));
            is_reset = reset.on_hover_text("No effects").clicked();
        });
        let is_left = shown.is_some_and(|shown| Menus::closes(ctx, shown.response.layer_id));
        *self.effects_open = is_open && !is_left;
        if is_reset || effects != before {
            self.change_live(ctx, |document| {
                for layer in chosen {
                    document.change_layer(layer, |layer| {
                        let changed = changed_effects(layer.effects, before, effects);
                        layer.effects = if is_reset { Effects::default() } else { changed };
                    });
                }
            });
        }
    }

    /// What there is to do with a layer, which is chosen by the click that opens the menu. Returns whether the numbers of
    /// the layers may have changed.
    fn layer_menu(&mut self, response: &egui::Response, number: usize) -> bool {
        if response.secondary_clicked() {
            self.tool.hand = Hand::Chosen;
            self.step(|document| choose_for_menu(document, number));
        }
        let Some(document) = self.open.as_deref().map(|open| &open.canvas.document) else { return false };
        let chosen = document.chosen();
        let is_empty = chosen.iter().all(|&layer| document.layers()[layer].is_empty());
        let merging = document.merging().map_err(|error| format!("{error:#}"));
        let label = |of_one: &str, verb: &str| match chosen.len() {
            1 => of_one.to_owned(),
            count => format!("{verb} {count} layers"),
        };
        let (clear, delete) = (label("Clear", "Clear"), label("Delete layer", "Delete"));
        let (clear, delete) = if deletes_paint(document) {
            let selected = "Delete selected paint".to_owned();
            let clear = (Command::DeleteSelected, selected, Some(Action::DeleteLayer), !is_empty);
            (clear, (Command::Delete, delete, None, true))
        } else {
            ((Command::Clear, clear, None, !is_empty), (Command::Delete, delete, Some(Action::DeleteLayer), true))
        };
        let (duplicate, merge) = (label("Duplicate", "Duplicate"), label("Merge down", "Merge"));
        let shortcuts = self.shortcuts;
        let mut chosen = None;
        response.context_menu(|ui| {
            for (command, label, key, is_possible) in [
                (Command::Duplicate, duplicate, Some(Action::DuplicateLayer), true),
                (Command::MergeDown, merge, Some(Action::MergeDown), merging.is_ok()),
                clear,
                delete,
                (Command::Rename, "Rename".to_owned(), None, true),
            ] {
                let key = key.and_then(|action| shortcuts.of(action)).map_or(String::new(), |key| key.to_string());
                let mut button = ui.add_enabled(is_possible, egui::Button::new(label).shortcut_text(key));
                if let (Command::MergeDown, Err(reason)) = (command, &merging) {
                    button = button.on_disabled_hover_text(reason);
                }
                if button.clicked() {
                    chosen = Some(command);
                }
            }
        });
        let Some(command) = chosen else { return false };
        self.step(|document| choose_for_menu(document, number)); // a key may have chosen another one meanwhile
        match command {
            Command::Duplicate => self.duplicate_layer(),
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
        let (layer, chosen) = (document.layers()[number].clone(), document.chosen());
        let (is_chosen, is_active) = (chosen.contains(&number), document.active() == number);
        // what is done with a chosen one is done with all of them
        let together = if is_chosen { chosen } else { vec![number] };
        let mut moved = false;
        ui.horizontal(|ui| {
            let mut visible = layer.visible;
            let hint = "Show this layer. Alt+click: show only this one, and again: those that were shown before. \
                        With a chosen one the others follow";
            if eye(ui, &mut visible).on_hover_text(hint).changed() {
                let is_alone = ui.input(|input| input.modifiers.alt);
                self.step(
                    |document| {
                        if is_alone {
                            document.show_alone(&together)
                        } else {
                            document.set_visible(&together, visible)
                        }
                    },
                );
            }
            if self.rename_field(ui, number) {
                return;
            }
            let size = egui::vec2(ui.available_width(), row_height(ui));
            let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
            let style = ui.style().interact_selectable(&response, is_chosen);
            let painter = ui.painter_at(rect);
            if is_chosen || response.hovered() {
                // the one that is painted on stands out from others that are chosen with it
                let strength = if is_chosen && !is_active { 0.5 } else { 1.0 };
                painter.rect_filled(rect, style.corner_radius, style.weak_bg_fill.gamma_multiply(strength));
            }
            let takes = |dragged: &Dragged| !(dragged.0 == number || is_chosen && together.contains(&dragged.0));
            let colour = if layer.is_shown() { style.text_color() } else { ui.visuals().weak_text_color() };
            let font = TextStyle::Body.resolve(ui.style());
            let inside = rect.shrink2(egui::vec2(7.0, 0.0));
            let kind = layer.object().map(|object| match object.content {
                Content::Text(_) => icon::TEXT_T,
                Content::Picture(_) => icon::IMAGE,
            });
            let chip = egui::Rect::from_center_size(
                egui::pos2(inside.left() + CHIP / 2.0, rect.center().y),
                egui::Vec2::splat(CHIP),
            );
            paint_chip(&painter, chip, layer.main_colour(), kind, colour);
            let settings = match (layer.blend, (layer.opacity * 100.0).round()) {
                (Blend::Normal, 100.0) => String::new(),
                (Blend::Normal, percent) => format!("{percent}%"),
                (blend, 100.0) => blend.label().to_owned(),
                (blend, percent) => format!("{}, {percent}%", blend.label()),
            };
            let effects = (!layer.effects.is_none()).then_some("effects");
            let finish = layer.finish.map(|finish| format!("{}  {}", icon::SPARKLE, finish.words()));
            let settings = Some(settings.as_str()).filter(|settings| !settings.is_empty());
            let details = [settings, effects, finish.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(", ");
            let details = painter.text(inside.right_center(), Align2::RIGHT_CENTER, details, font.clone(), colour);
            let for_name = inside.with_min_x(chip.right() + 8.0).with_max_x(details.left() - 8.0);
            ui.painter_at(for_name).text(for_name.left_center(), Align2::LEFT_CENTER, &layer.name, font, colour);

            response.dnd_set_drag_payload(Dragged(number));
            if let Some(dragged) = response.dnd_hover_payload::<Dragged>()
                && takes(&dragged)
            {
                // it takes this layer's place, which moves over to where it came from
                let y = if dragged.0 < number { rect.top() } else { rect.bottom() };
                painter.hline(rect.x_range(), y, Stroke::new(3.0, ui.visuals().selection.stroke.color));
            }
            if let Some(dragged) = response.dnd_release_payload::<Dragged>()
                && takes(&dragged)
            {
                self.step(|document| document.move_layer(dragged.0, number));
                moved = true;
            } else if response.double_clicked() {
                if let Some(open) = self.open.as_deref_mut() {
                    open.renaming = Some((number, layer.name.clone()));
                }
            } else if response.clicked() {
                self.click_layer(number, ui.input(|input| input.modifiers.shift || input.modifiers.command));
            }
            moved |= self.layer_menu(&response, number);
            response
                .on_hover_text(
                "Click: work on this layer. Shift or Ctrl+click: choose several. Double click: rename it. Drag: move it, \
                 or all that are chosen. Right click: more.",
            );
        });
        moved
    }

    /// `too`: together with those that are chosen.
    fn click_layer(&mut self, number: usize, too: bool) {
        self.tool.hand = Hand::Chosen;
        self.step(|document| if too { document.choose_too(number) } else { document.select_layer(number) });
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

/// Of a layer in the list.
fn row_height(ui: &egui::Ui) -> f32 {
    (ui.text_style_height(&TextStyle::Body) + 8.0).max(CHIP + 5.0)
}

/// Says what a button with only an icon does to what reads the window aloud, and to tests.
fn named(button: egui::Response, name: &str) -> egui::Response {
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, button.enabled(), name));
    button
}

/// Whether a layer is seen.
fn eye(ui: &mut egui::Ui, is_open: &mut bool) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(EYE, row_height(ui)), Sense::click());
    if response.clicked() {
        *is_open = !*is_open;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), *is_open, "Shown"));
    let colour = match (*is_open, response.hovered()) {
        (_, true) => ui.visuals().strong_text_color(),
        (true, _) => ui.visuals().text_color(),
        (false, _) => ui.visuals().weak_text_color(),
    };
    let picture = if *is_open { icon::EYE } else { icon::EYE_SLASH };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, picture, FontId::proportional(16.0), colour);
    response
}

/// The colour that most of a layer has, with the sign of what it is unless that is paint; empty while there is no paint.
fn paint_chip(
    painter: &egui::Painter,
    chip: egui::Rect,
    paint: Option<[u8; 3]>,
    kind: Option<&str>,
    text_colour: Color32,
) {
    let edge = Stroke::new(1.0, Color32::from_black_alpha(100));
    let on_it = match paint {
        Some([r, g, b]) => {
            painter.rect(chip, 3.0, Color32::from_rgb(r, g, b), edge, StrokeKind::Inside);
            theme::readable_on(Color32::from_rgb(r, g, b))
        }
        None => {
            painter.rect_stroke(chip, 3.0, Stroke::new(1.0, text_colour.gamma_multiply(0.5)), StrokeKind::Inside);
            text_colour
        }
    };
    if let Some(kind) = kind {
        painter.text(chip.center(), Align2::CENTER_CENTER, kind, FontId::proportional(14.0), on_it);
    }
}

fn set_finish(document: &mut Document, layers: &[usize], finish: Finish) {
    let finish = finish.if_any();
    layers.iter().for_each(|&layer| document.change_layer(layer, |layer| layer.finish = finish));
}

/// Whether deleting is about the selected paint. Several texts and pictures have none, so that it is about them.
fn deletes_paint(document: &Document) -> bool {
    let chosen = document.chosen();
    let is_text = |layer: usize| {
        document.layers()[layer].object().is_some_and(|object| matches!(object.content, Content::Text(_)))
    };
    let has_paint = chosen.iter().any(|&layer| !is_text(layer));
    document.selection().is_some() && (chosen.len() == 1 || has_paint)
}

/// The menu is for all that are chosen when it is opened on one of them.
fn choose_for_menu(document: &mut Document, layer: usize) {
    if document.chosen().contains(&layer) { document.lead(layer) } else { document.select_layer(layer) }
}

/// Another layer's effects after those of the active one were changed.
fn changed_effects(mut effects: Effects, before: Effects, after: Effects) -> Effects {
    match (&mut effects.outline, before.outline, after.outline) {
        (Some(outline), Some(before), Some(after)) => {
            let OutlineEffect { colour, width } = outline;
            follow(colour, before.colour, after.colour);
            follow(width, before.width, after.width);
        }
        (outline, before, after) => follow(outline, before, after),
    }
    match (&mut effects.shadow, before.shadow, after.shadow) {
        (Some(shadow), Some(before), Some(after)) => {
            let ShadowEffect { colour, opacity, direction, distance, softness } = shadow;
            follow(colour, before.colour, after.colour);
            follow(opacity, before.opacity, after.opacity);
            follow(direction, before.direction, after.direction);
            follow(distance, before.distance, after.distance);
            follow(softness, before.softness, after.softness);
        }
        (shadow, before, after) => follow(shadow, before, after),
    }
    follow(&mut effects.hue, before.hue, after.hue);
    follow(&mut effects.saturation, before.saturation, after.saturation);
    follow(&mut effects.brightness, before.brightness, after.brightness);
    effects
}

/// Gives a setting the new value if that is not the old one.
fn follow<T: PartialEq>(setting: &mut T, before: T, after: T) {
    if before != after {
        *setting = after;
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
}

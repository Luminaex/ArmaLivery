//! The layer panel.

use eframe::egui::{self, Align2, Key, Sense, Stroke, TextStyle};
use paint_core::{Blend, Document, Layer};

use crate::app::{Panels, percent_slider};

/// What is dragged when a layer is moved: its number.
struct Dragged(usize);

impl Panels {
    pub fn layers(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &self.open else { return };
        let document = &open.canvas.document;
        let (can_merge, can_delete) = (document.can_merge_down(), document.can_delete_layer());
        ui.horizontal_wrapped(|ui| {
            if ui.button("New").on_hover_text("An empty layer above the chosen one (Ctrl+Shift+N)").clicked() {
                self.step(Document::add_layer);
            }
            if ui.button("Duplicate").on_hover_text("Ctrl+J").clicked() {
                self.step(Document::duplicate_layer);
            }
            let merge = ui.add_enabled(can_merge, egui::Button::new("Merge down"));
            let merge = merge.on_disabled_hover_text(
                "Needs a layer below. Both must be shown, and the lower one must have the blend mode Normal.",
            );
            let hint = "Make this layer and the one below it a single one (Ctrl+E). A blend mode of this layer then no \
                        longer changes the game's texture or layers further down.";
            if merge.on_hover_text(hint).clicked() {
                self.step(Document::merge_down);
            }
            let delete = ui.add_enabled(can_delete, egui::Button::new("Delete"));
            if delete.on_disabled_hover_text("The last layer stays").clicked() {
                self.step(Document::delete_layer);
            }
        });
        self.active_layer_settings(ui);
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let count = self.open.as_ref().map_or(0, |open| open.canvas.document.layers().len());
            // the top layer is the first in the list; a change ends it, as the numbers may not be right any more
            for number in (0..count).rev() {
                if self.layer_row(ui, number) {
                    break;
                }
            }
            ui.weak("The game's texture lies under all layers.");
        });
    }

    fn active_layer_settings(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &self.open else { return };
        let active = open.canvas.document.active();
        // paint that is being transformed is not the slider's business
        let document_is_settled = open.canvas.document.is_settled() || open.canvas.is_transforming();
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
            let is_unfinished = !document_is_settled && !slider.dragged();
            if slider.changed() || is_unfinished {
                self.step(|document| {
                    if slider.changed() {
                        document.change_layer(active, |layer| layer.opacity = opacity);
                    }
                    if !slider.dragged() {
                        document.commit();
                    }
                });
            }
        });
    }

    /// Returns whether it moved a layer.
    fn layer_row(&mut self, ui: &mut egui::Ui, number: usize) -> bool {
        let Some(open) = &mut self.open else { return false };
        let document = &open.canvas.document;
        let (layer, is_active) = (document.layers()[number].clone(), document.active() == number);
        let mut moved = false;
        ui.horizontal(|ui| {
            let mut visible = layer.visible;
            if ui.checkbox(&mut visible, "").on_hover_text("Show this layer").changed() {
                self.step(|document| {
                    document.change_layer(number, |layer| layer.visible = visible);
                    document.commit();
                });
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
            let details = match (layer.blend, (layer.opacity * 100.0).round()) {
                (Blend::Normal, 100.0) => String::new(),
                (Blend::Normal, percent) => format!("{percent}%"),
                (blend, 100.0) => blend.label().to_owned(),
                (blend, percent) => format!("{}, {percent}%", blend.label()),
            };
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
                if let Some(open) = &mut self.open {
                    open.renaming = Some((number, layer.name.clone()));
                }
            } else if response.clicked() {
                self.step(|document| document.select_layer(number));
            }
            response.on_hover_text("Click: work on this layer. Double click: rename it. Drag: move it.");
        });
        moved
    }

    /// The field for a layer's new name; returns whether this layer is being renamed.
    fn rename_field(&mut self, ui: &mut egui::Ui, number: usize) -> bool {
        let Some((_, name)) =
            self.open.as_mut().and_then(|open| open.renaming.as_mut()).filter(|(renamed, _)| *renamed == number)
        else {
            return false;
        };
        let field = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
        if !field.lost_focus() {
            field.request_focus();
            return true;
        }
        let name = name.trim().to_owned();
        if let Some(open) = &mut self.open {
            open.renaming = None;
        }
        if !name.is_empty() && !ui.input(|input| input.key_pressed(Key::Escape)) {
            self.step(|document| {
                document.change_layer(number, |layer| layer.name = name);
                document.commit();
            });
        }
        true
    }
}

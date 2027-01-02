//! The panel with what the slot is made of and the finish of the chosen layers.

use eframe::egui::{self, RichText};
use egui_phosphor::regular as icon;
use paint_core::{Document, Finish};

use crate::app::{OpenVehicle, Panels, slot_title};
use crate::materials::{self, AS_THE_GAME, Preset, SlotMaterial};
use crate::palettes::{Colour, Palettes};

/// A few words, and the whole sentence while the pointer is on them.
type Note = (String, String);

const GAME_ONLY: &str = "Only the game shows how it really looks: press Send to game. The 3D view shows it roughly";

impl Panels {
    pub fn material(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let Some(open) = &self.open else { return };
            let document = &open.canvas.document;
            let has_finish = document.layers()[document.active()].finish.is_some();
            let none = open.vehicle.materials.is_empty();
            if none {
                ui.weak("Only vehicles can have a material or a finish in the game.");
                if !has_finish {
                    return; // one can come along with paint that is pasted
                }
            }
            // the layer's first, so that the whole slot is not changed by mistake
            self.layer_finish(ui);
            if !none {
                ui.separator();
                self.whole_slot(ui);
            }
        });
    }

    /// Folded away; its title says what the slot has when that is not the game's own.
    fn whole_slot(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &self.open else { return };
        let key = &open.vehicle.mesh.slots[open.slot].origin.key;
        let has = materials::chosen(&open.canvas.document, key);
        let mut title = "Whole slot material".to_owned();
        if has != SlotMaterial::default() {
            title = format!("{title}: {}{}", has.label(), if has.glow { ", glows" } else { "" });
        }
        egui::CollapsingHeader::new(title).id_salt("whole slot").show(ui, |ui| self.slot_material(ui));
    }

    fn slot_material(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &self.open else { return };
        let (vehicle, document, slot) = (&open.vehicle, &open.canvas.document, open.slot);
        heading(
            ui,
            &format!("Slot {}", slot_title(vehicle, slot)),
            "whole texture of this slot",
            "Everything on this slot has it, painted or not. The finishes of layers lie over it. For another slot choose that in the \
             tab Slots, or right click it on the model",
        );
        let others = match vehicle.materials.others(slot) {
            Some(Ok(others)) => others,
            Some(Err(problem)) => {
                ui.weak("No other material possible").on_hover_text(problem);
                return;
            }
            None => {
                ui.weak("No other material possible").on_hover_text("It has no material that could be changed");
                return;
            }
        };
        let key = vehicle.mesh.slots[slot].origin.key.clone();
        let before = materials::chosen(document, &key);
        let chosen = material_choice(ui, before, (&mut self.palettes, &self.remembered.now.colours));
        if before != SlotMaterial::default() {
            ui.horizontal_wrapped(|ui| {
                tag(ui, "game only", GAME_ONLY);
                tag(ui, "not exported", "Materials are a test: an export leaves them out");
            });
        }
        if before.glow {
            let hint = "The whole texture of this slot glows in the game, not only what you paint";
            warning(ui, &("The whole texture glows".into(), hint.into()));
        }
        if before != SlotMaterial::default() && !others.is_empty() {
            warning(ui, &lost(others));
        }
        if chosen == before {
            return;
        }
        let choose = |document: &mut Document| materials::choose(document, &key, chosen);
        if (before.label(), before.glow) == (chosen.label(), chosen.glow) {
            // only its colour, which is dragged
            self.editor().change_live(ui.ctx(), choose);
        } else {
            self.log.write(&format!(
                "Material of slot {slot}: {}{}",
                chosen.label(),
                if chosen.glow { ", glows" } else { "" }
            ));
            self.step(|document| {
                choose(document);
                document.commit();
            });
        }
    }

    fn layer_finish(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &self.open else { return };
        let document = &open.canvas.document;
        let layer = &document.layers()[document.active()];
        let (title, reach) = match document.chosen().len() {
            1 => (format!("Layer \"{}\"", layer.name), "only where this layer is painted"),
            count => (format!("{count} layers"), "only where these layers are painted"),
        };
        let hint = "The rest of the slot stays as it is. For another layer choose that in the tab Layers";
        heading(ui, &title, reach, hint);
        let notes = layer.finish.map(|finish| finish_notes(open, finish));
        self.editor().finish(ui);
        let Some(notes) = notes else { return };
        if !self.open.as_ref().is_some_and(|open| open.vehicle.materials.is_empty()) {
            ui.horizontal_wrapped(|ui| {
                tag(ui, "game only", GAME_ONLY);
                let hint = "An export of the textures has the colours and the wear, and leaves out the rest";
                tag(ui, "partly exported", hint);
            });
        }
        notes.iter().for_each(|note| warning(ui, note));
    }
}

/// `reach`: where it has an effect.
fn heading(ui: &mut egui::Ui, title: &str, reach: &str, hint: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.strong(title);
        tag(ui, reach, hint);
    });
}

fn tag(ui: &mut egui::Ui, text: &str, hint: &str) {
    let text = RichText::new(format!(" {text} ")).small().background_color(ui.visuals().extreme_bg_color);
    ui.label(text).on_hover_text(hint);
}

fn warning(ui: &mut egui::Ui, (text, hint): &Note) {
    let text = RichText::new(format!("{} {text}", icon::WARNING)).color(ui.visuals().warn_fg_color);
    ui.label(text).on_hover_text(hint);
}

/// What is the matter with the chosen layer's finish on the slots that it is on.
fn finish_notes(open: &OpenVehicle, finish: Finish) -> Vec<Note> {
    let (vehicle, document) = (&open.vehicle, &open.canvas.document);
    if vehicle.materials.is_empty() {
        return Vec::new(); // the panel says so
    }
    let layer = &document.layers()[document.active()];
    let slots = vehicle.mesh.slots.iter().enumerate();
    let slots = slots.filter(|&(index, slot)| slot.number.is_some() && layer.is_on(index));
    let note = |(index, slot): (usize, &crate::mesh::Slot)| {
        let chosen = materials::chosen(document, &slot.origin.key);
        let (text, hint) = match vehicle.materials.problem(index, chosen, finish) {
            Some(problem) => ("not everything is possible".to_owned(), problem),
            None => match vehicle.materials.others(index)? {
                Ok(others) if !others.is_empty() => lost(others),
                _ => return None,
            },
        };
        Some((format!("{}: {text}", slot.selection), hint))
    };
    slots.filter_map(note).collect()
}

/// `others`: as [`materials::Materials::others`] has them, each with its file in brackets.
fn lost(others: &[String]) -> Note {
    let mut kinds: Vec<&str> = Vec::new();
    for other in others {
        let kind = other.split(" (").next().unwrap_or(other);
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let hint = format!("This slot also has {}. They get the same material in the game", others.join(", "));
    let lose = match kinds.as_slice() {
        [one] if one.starts_with("another ") => "loses its",
        _ => "lose their",
    };
    (format!("{} {lose} own material", kinds.join(", ")), hint)
}

/// What a slot is made of from now on.
fn material_choice(
    ui: &mut egui::Ui,
    before: SlotMaterial,
    (palettes, recent): (&mut Palettes, &[Colour]),
) -> SlotMaterial {
    let (mut chosen, label) = (before, before.label());
    ui.horizontal_wrapped(|ui| {
        let list = egui::ComboBox::from_id_salt("material").selected_text(format!("Material: {label}"));
        list.show_ui(ui, |ui| {
            ui.selectable_value(&mut chosen.preset, None, AS_THE_GAME);
            for preset in Preset::ALL {
                let is_it = label == preset.label();
                if ui.selectable_label(is_it, preset.label()).on_hover_text(preset.hint()).clicked() && !is_it {
                    chosen.preset = Some(preset);
                }
            }
        });
        if let Some(Preset::Metallic(colour)) = &mut chosen.preset {
            ui.label("Light");
            palettes.button(ui, recent, colour);
        }
        ui.checkbox(&mut chosen.glow, "Glow").on_hover_text(
            "The whole slot shines by itself, whatever its material. Black stays dark, and nothing around it is lit",
        );
    });
    chosen
}

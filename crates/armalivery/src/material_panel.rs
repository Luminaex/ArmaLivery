//! The panel with what the slot is made of and the finish of the chosen layers.

use eframe::egui::{self, RichText};
use egui_phosphor::regular as icon;
use paint_core::{Document, Finish};

use crate::app::{OpenVehicle, Panels, slot_title};
use crate::materials::{self, AS_THE_GAME, Preset, SlotMaterial};
use crate::palettes::{Colour, Palettes};
use crate::samples::{Sample, samples};
use crate::widgets::choice;

/// A few words, and the whole sentence while the pointer is on them.
type Note = (String, String);

const GAME_ONLY: &str = "Only the game shows how it really looks: press Send to game. The 3D view shows it roughly";
const EXPORTED: &str =
    "File, Export... writes it to any folder, with the code for the vehicle and a readme. It works in multiplayer";

impl Panels {
    pub fn material(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.finish_panel(ui, true));
    }

    /// What the chosen layers or the whole slot are made of. `has_details`: with more than the samples.
    pub fn finish_panel(&mut self, ui: &mut egui::Ui, has_details: bool) {
        let Some(open) = &self.open else { return };
        let document = &open.canvas.document;
        if open.vehicle.materials.is_empty() {
            ui.weak("Only vehicles can have a material or a finish in the game.");
            // one can come along with paint that is pasted
            if document.layers()[document.active()].finish.is_some() {
                self.layer_finish(ui, has_details);
            }
            return;
        }
        let has = materials::chosen(document, &open.vehicle.mesh.slots[open.slot].origin.key);
        ui.horizontal_wrapped(|ui| {
            let hint = "Only where the chosen layers are painted. The rest of the slot stays as it is";
            if choice(ui, !self.whole_slot, "This layer").on_hover_text(hint).clicked() {
                self.whole_slot = false;
            }
            let mut label = "Whole slot".to_owned();
            if has != SlotMaterial::default() {
                label = format!("{label}: {}{}", has.label(), if has.glow { ", glows" } else { "" });
            }
            let hint = "Everything on the slot has it, painted or not. The finishes of layers lie over it";
            if choice(ui, self.whole_slot, label).on_hover_text(hint).clicked() {
                self.whole_slot = true;
            }
        });
        ui.add_space(4.0);
        if self.whole_slot { self.slot_material(ui) } else { self.layer_finish(ui, has_details) }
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
                tag(ui, "exported", EXPORTED);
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

    fn layer_finish(&mut self, ui: &mut egui::Ui, has_details: bool) {
        let Some(open) = &self.open else { return };
        let document = &open.canvas.document;
        let layer = &document.layers()[document.active()];
        if has_details {
            let (title, reach) = match document.chosen().len() {
                1 => (format!("Finish of \u{201c}{}\u{201d}", layer.name), "only where this layer is painted"),
                count => (format!("Finish of {count} layers"), "only where these layers are painted"),
            };
            heading(ui, &title, reach, "For another layer choose that in the tab Layers");
        }
        let notes = layer.finish.map(|finish| finish_notes(open, finish));
        self.editor().finish_samples(ui);
        if has_details {
            ui.add_space(4.0);
            self.editor().finish_details(ui);
        }
        let Some(notes) = notes else { return };
        if !self.open.as_ref().is_some_and(|open| open.vehicle.materials.is_empty()) {
            ui.horizontal_wrapped(|ui| {
                tag(ui, "game only", GAME_ONLY);
                tag(ui, "exported", EXPORTED);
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
    let mut chosen = before;
    let metal = Finish { shine: 0.5, sharpness: 0.45, mirror: true, ..Finish::CUSTOM };
    let [matte, glossy, metallic, carbon, bare, chrome] = Preset::ALL.map(Some);
    let [dull, _, gloss, _, mirror, weave, flakes] = Finish::ALL.map(|(_, finish)| Some(finish));
    // the names are short, as the samples are narrow
    let all = [
        (None, AS_THE_GAME, None),
        (matte, "Matte", dull),
        (glossy, "Glossy", gloss),
        (metallic, "Metallic", flakes),
        (carbon, "Carbon", weave),
        (bare, "Metal", Some(metal)),
        (chrome, "Chrome", mirror),
    ];
    let hint = |preset: Option<Preset>| preset.map_or("The game's own material", Preset::hint);
    let shown = all.map(|(preset, name, look)| Sample { name, look, hint: hint(preset) });
    let is_it = |preset: Option<Preset>| preset.map(Preset::label) == before.preset.map(Preset::label);
    let current = all.iter().position(|&(preset, ..)| is_it(preset));
    if let Some(number) = samples(ui, &shown, current).filter(|number| Some(*number) != current) {
        chosen.preset = all[number].0;
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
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

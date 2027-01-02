//! The panel for the fine details of a vehicle, such as panel lines and rivets. Each kind is a layer of its own that the program makes
//! from the game's textures; `detail_finder` finds them.

use std::sync::Arc;

use anyhow::{Result, ensure};
use eframe::egui::{self, RichText, Slider};
use egui_phosphor::regular as icon;
use paint_core::{Blend, Document, Finish, Made};

use crate::app::Panels;
use crate::detail_finder::{Details, Kind, Source};
use crate::mesh::Hidden;
use crate::raster::Mask;
use crate::tasks::Done;
use crate::vehicle::Vehicle;
use crate::widgets::switch;

/// What of a model's path says that the measures were made for it.
const TUNED: &str = "heli_transport_01";
/// How strong a new one is.
const STRENGTH: f32 = 0.78;

/// What was made, and which slots have nothing of it and why.
pub struct Found {
    made: Vec<Made>,
    problems: Vec<String>,
}

impl Kind {
    const ALL: [Self; 7] =
        [Self::PanelLines, Self::Rivets, Self::Plates, Self::Edges, Self::Hardware, Self::Seams, Self::Vents];

    fn label(self) -> &'static str {
        match self {
            Self::Hardware => "Hardware accents",
            Self::PanelLines => "Panel lines",
            Self::Rivets => "Rivet rows",
            Self::Seams => "Armour seams",
            Self::Vents => "Mesh vents",
            Self::Plates => "Plates and bolts",
            Self::Edges => "Edge highlights",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Hardware => "More contrast on grilles, brackets and the like that you have not painted over",
            Self::PanelLines => "The lines between the panels, dark with a little light below",
            Self::Rivets => "New rivets along the panel lines and seams, and round unpainted parts",
            Self::Seams => "Grooves of doors, hatches and armour",
            Self::Vents => {
                "Fine meshes as an even dark, as their holes would flicker in the game. On white they look grey"
            }
            Self::Plates => "The edges of small plates and hatches, with a ring of bolts",
            Self::Edges => "Light on raised edges, which also shows on black",
        }
    }

    /// In projects, so it must stay as it is.
    fn mark(self) -> String {
        let name = match self {
            Self::Hardware => "hardware",
            Self::PanelLines => "panel lines",
            Self::Rivets => "rivets",
            Self::Seams => "seams",
            Self::Vents => "vents",
            Self::Plates => "plates",
            Self::Edges => "edges",
        };
        format!("detail: {name}")
    }

    fn blend(self) -> Blend {
        match self {
            Self::Hardware => Blend::Overlay,
            Self::Edges => Blend::Screen,
            _ => Blend::Normal,
        }
    }

    /// What it has in the game's relief if that is wanted; `None` for what is there already.
    fn relief(self) -> Option<Finish> {
        let relief = match self {
            Self::PanelLines => -0.5,
            Self::Rivets => 0.5,
            _ => return None,
        };
        Some(Finish { relief, ..Finish::NONE })
    }
}

/// Bottom first.
fn marks() -> Vec<String> {
    let mut kinds = Kind::ALL;
    kinds.sort_unstable();
    kinds.map(Kind::mark).to_vec()
}

/// What a click in the panel asks for.
enum Wish {
    Show(Vec<Kind>),
    Hide(Vec<Kind>),
    /// Makes those that there are again.
    Update,
    Delete,
    Relief(bool),
}

impl Panels {
    pub fn details(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.details_panel(ui));
    }

    fn details_panel(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &self.open else { return };
        if open.vehicle.materials.is_empty() {
            ui.weak("Only vehicles of the game have details to add.");
            return;
        }
        let document = &open.canvas.document;
        ui.label("Fine details for your paint, drawn again from the game's own textures.").on_hover_text(
            "Each is a layer of its own over your paint and under texts and pictures. Your own layers are never changed. \
             The lines are where you have painted, or everywhere while there is no paint at all",
        );
        if !open.vehicle.model.contains(TUNED) {
            let text = format!("{} Made for the Ghost Hawk. Not tuned for this vehicle", icon::WARNING);
            ui.label(RichText::new(text).color(ui.visuals().warn_fg_color)).on_hover_text(
                "Some details can be missing here, and some can be where there is nothing. Have a close look before you use them",
            );
        }
        ui.add_space(4.0);
        let layer_of = |kind: Kind| document.marked(&kind.mark());
        let strengths = Kind::ALL.map(|kind| layer_of(kind).map(|layer| document.layers()[layer].opacity));
        let (mut wish, mut strength) = (None, None);
        egui::Grid::new("details").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
            for (kind, known) in Kind::ALL.into_iter().zip(strengths) {
                let is_shown = layer_of(kind).is_some_and(|layer| document.layers()[layer].visible);
                let mut is_on = is_shown;
                if ui.checkbox(&mut is_on, kind.label()).on_hover_text(kind.hint()).changed() {
                    wish = Some(if is_on { Wish::Show(vec![kind]) } else { Wish::Hide(vec![kind]) });
                }
                let mut percent = known.unwrap_or(STRENGTH) * 100.0;
                let slider = Slider::new(&mut percent, 0.0..=100.0).fixed_decimals(0).suffix("%");
                if ui.add_enabled(is_shown, slider).on_hover_text("How strong it is").changed() {
                    strength = layer_of(kind).map(|layer| (layer, percent / 100.0));
                }
                ui.end_row();
            }
        });
        ui.add_space(4.0);
        let is_any = strengths.iter().any(Option::is_some);
        ui.horizontal_wrapped(|ui| {
            if ui.button("All on").clicked() {
                wish = Some(Wish::Show(Kind::ALL.to_vec()));
            }
            ui.add_enabled_ui(is_any, |ui| {
                if ui.button("All off").clicked() {
                    wish = Some(Wish::Hide(Kind::ALL.to_vec()));
                }
                let hint = "Makes them again, to fit what you have painted since. What you changed on these layers by hand is lost";
                if ui.button(format!("{} Update", icon::ARROWS_CLOCKWISE)).on_hover_text(hint).clicked() {
                    wish = Some(Wish::Update);
                }
                if ui.button("Delete").on_hover_text("Deletes the layers of all details").clicked() {
                    wish = Some(Wish::Delete);
                }
            });
        });
        ui.add_space(4.0);
        let can_be_raised = |kind: &Kind| kind.relief().is_some() && layer_of(*kind).is_some();
        ui.add_enabled_ui(Kind::ALL.iter().any(can_be_raised), |ui| {
            let mut has_relief = has_relief(document);
            let hint = "Panel lines are cut in and rivets stand out in the light of the game. The mission needs the materials of the export for that";
            if switch(ui, &mut has_relief, "Relief in the game").on_hover_text(hint).changed() {
                wish = Some(Wish::Relief(has_relief));
            }
        });

        if let Some((layer, strength)) = strength {
            let change = |document: &mut Document| document.change_layer(layer, |layer| layer.opacity = strength);
            self.editor().change_live(ui.ctx(), change);
        }
        if let Some(wish) = wish.filter(|_| !self.is_blocked()) {
            self.change_details(ui.ctx(), wish);
        }
    }

    fn change_details(&mut self, ctx: &egui::Context, wish: Wish) {
        let Some(open) = &self.open else { return };
        let document = &open.canvas.document;
        let there =
            |kinds: &[Kind]| -> Vec<usize> { kinds.iter().filter_map(|kind| document.marked(&kind.mark())).collect() };
        match wish {
            Wish::Show(kinds) => {
                let layers = there(&kinds);
                let missing: Vec<_> =
                    kinds.into_iter().filter(|kind| document.marked(&kind.mark()).is_none()).collect();
                if !layers.is_empty() {
                    self.step(|document| document.set_visible(&layers, true));
                }
                if !missing.is_empty() {
                    self.make_details(ctx, missing);
                }
            }
            Wish::Hide(kinds) => {
                let layers = there(&kinds);
                self.step(|document| document.set_visible(&layers, false));
            }
            Wish::Update => {
                let kinds = Kind::ALL.into_iter().filter(|kind| document.marked(&kind.mark()).is_some()).collect();
                self.make_details(ctx, kinds);
            }
            Wish::Delete => self.step(|document| {
                document.commit();
                document.delete_made(&marks());
                document.commit();
            }),
            Wish::Relief(is_wanted) => self.step(|document| {
                document.commit();
                for kind in Kind::ALL.into_iter().filter(|kind| kind.relief().is_some()) {
                    if let Some(layer) = document.marked(&kind.mark()) {
                        let finish = kind.relief().filter(|_| is_wanted);
                        document.change_layer(layer, |layer| layer.finish = finish);
                    }
                }
                document.commit();
            }),
        }
    }

    fn make_details(&mut self, ctx: &egui::Context, kinds: Vec<Kind>) {
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        let (vehicle, document) = (open.vehicle.clone(), open.canvas.document.clone());
        self.start(ctx, "Drawing the details".into(), None, move || {
            Ok(Done::FoundDetails(found(&vehicle, &document, &kinds)?))
        });
    }

    pub fn put_details(&mut self, Found { mut made, problems }: Found) {
        let is_nothing = |made: &Made| made.images.iter().all(Vec::is_empty);
        let names: Vec<_> = made.iter().filter(|made| is_nothing(made)).map(|made| made.name.clone()).collect();
        let mut notes = problems;
        if !names.is_empty() {
            notes.push(format!("Nothing was found for: {}", names.join(", ")));
        }
        let document = self.open.as_ref().map(|open| &open.canvas.document);
        made.retain(|made| !is_nothing(made) || document.is_some_and(|document| document.marked(&made.mark).is_some()));
        self.step(|document| {
            document.commit();
            document.put_made(made, &marks());
            document.commit();
        });
        self.notice = (!notes.is_empty()).then(|| notes.join(". "));
    }
}

fn has_relief(document: &Document) -> bool {
    let layers = Kind::ALL.into_iter().filter(|kind| kind.relief().is_some());
    let mut layers = layers.filter_map(|kind| document.marked(&kind.mark()));
    layers.any(|layer| document.layers()[layer].finish.is_some_and(|finish| finish.relief != 0.0))
}

/// Takes a second or two.
fn found(vehicle: &Arc<Vehicle>, document: &Document, kinds: &[Kind]) -> Result<Found> {
    /// Texels. Many lines are at the very edge of a piece of the texture, and the body goes on around that.
    const MARGIN: u32 = 6;
    /// So little paint is a spot, and no livery.
    const LEAST: f32 = 0.01;
    let all = document.slots().iter().enumerate();
    let areas: Vec<_> = all
        .map(|(number, slot)| {
            let covered = covered(vehicle, number, slot.size());
            let painted = painted(document, number, &covered);
            (covered, painted)
        })
        .collect();
    let has_paint = areas.iter().any(|(covered, painted)| painted.count() as f32 > LEAST * covered.count() as f32);
    let mut problems = Vec::new();
    let mut slots = Vec::new();
    for (number, (slot, (covered, painted))) in document.slots().iter().zip(areas).enumerate() {
        if covered.count() == 0 {
            slots.push(None); // another variant has it, or the model has no part there
            continue;
        }
        // the paint says what is body and what is left as it was; without any it is all body
        let body = if has_paint { painted } else { covered.clone() };
        let bare = covered.map(|n, covered| covered && !body.at[n]);
        match vehicle.materials.bumps(number, slot.size()) {
            Ok(bumps) => {
                let body = body.grown(MARGIN).map(|n, near| near && !bare.at[n]);
                let spins = covered_by_spinning(vehicle, number, slot.size());
                let source = Source { colours: slot.base(), bumps: &bumps, body, bare, spins };
                slots.push(Some(Details::find(slot.size(), source)));
            }
            Err(error) => {
                problems.push(format!("No details on {}: {error:#}", slot.name));
                slots.push(None);
            }
        }
    }
    ensure!(slots.iter().any(Option::is_some), "The details cannot be drawn. {}", problems.join(". "));
    let has_relief = has_relief(document);
    let made = kinds.iter().map(|&kind| Made {
        mark: kind.mark(),
        name: kind.label().into(),
        opacity: STRENGTH,
        blend: kind.blend(),
        finish: kind.relief().filter(|_| has_relief),
        images: slots.iter().map(|slot| slot.as_ref().map_or_else(Vec::new, |details| details.image(kind))).collect(),
    });
    Ok(Found { made: made.collect(), problems })
}

/// Where the model shows a slot's texture.
fn covered(vehicle: &Vehicle, slot: usize, size: [u32; 2]) -> Mask {
    covered_by(vehicle, slot, size, |_| true)
}

fn covered_by_spinning(vehicle: &Vehicle, slot: usize, size: [u32; 2]) -> Mask {
    let spins = |corner: u32| vehicle.spins.get(corner as usize) == Some(&true);
    covered_by(vehicle, slot, size, |triangle| triangle.into_iter().all(spins))
}

fn covered_by(vehicle: &Vehicle, slot: usize, size: [u32; 2], is_wanted: impl Fn([u32; 3]) -> bool) -> Mask {
    let mesh = &vehicle.mesh;
    let [width, height] = size.map(|side| side as i64);
    let mut out = Mask::new(size.map(|side| side as usize), false);
    for group in mesh.groups.iter().filter(|group| group.slot == Some(slot) && group.hidden != Hidden::Helper) {
        for &triangle in mesh.triangles[group.triangles.clone()].iter().filter(|triangle| is_wanted(**triangle)) {
            let at = triangle.map(|corner| {
                let uv = mesh.uvs[corner as usize];
                [f64::from(uv.x) * width as f64, f64::from(uv.y) * height as f64]
            });
            let heights = at.map(|[_, y]| y);
            let first = heights.into_iter().fold(f64::INFINITY, f64::min).floor() as i64;
            let last = heights.into_iter().fold(f64::NEG_INFINITY, f64::max).ceil() as i64;
            for y in first..last {
                // where the row through the middles of the texels crosses the sides
                let row = y as f64 + 0.5;
                let (mut from, mut to) = (f64::INFINITY, f64::NEG_INFINITY);
                for (a, b) in [(at[0], at[1]), (at[1], at[2]), (at[2], at[0])] {
                    if (a[1] <= row) != (b[1] <= row) {
                        let x = a[0] + (b[0] - a[0]) * (row - a[1]) / (b[1] - a[1]);
                        (from, to) = (from.min(x), to.max(x));
                    }
                }
                let start = y.rem_euclid(height) * width;
                for x in (from - 0.5).ceil() as i64..=(to - 0.5).floor() as i64 {
                    out.at[(start + x.rem_euclid(width)) as usize] = true;
                }
            }
        }
    }
    out
}

/// Where the user has painted on a slot.
fn painted(document: &Document, slot: usize, covered: &Mask) -> Mask {
    /// A copy of the game's texture differs by less.
    const SAME: u8 = 6;
    let (own, base) = (document.flatten_own(slot), document.slots()[slot].base());
    let is_other = covered.map(|n, _| (0..3).any(|channel| own[n][channel].abs_diff(base[n][channel]) > SAME));
    // paint can have the very colour of the texture here and there
    let closed = is_other.grown(2).shrunk(2);
    closed.map(|n, closed| covered.at[n] && (closed || is_other.at[n]))
}

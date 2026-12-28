//! Variants of one model, such as a truck with a tank or with a box, and its colours: the classes whose first texture is laid
//! out alike. They are painted together. The document has a slot for every layout of those that were open; the ones that the
//! open class does not have keep their paint and are left alone. What lies under the paint is the texture of the open class.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use eframe::egui;
use paint_core::{Document, Origin, Triangle};
use serde_json::Value;

use crate::app::Panels;
use crate::catalogue::{Catalogue, Category, Object};
use crate::mesh::{Mesh, SQUAD_LOGO, Slot};
use crate::tasks::Done;
use crate::vehicle::Vehicle;

pub struct Family {
    pub name: String,
    /// Of all members.
    pub factions: String,
    /// The numbers of the listed classes, by name.
    pub members: Vec<usize>,
    /// Those of listed classes first.
    pub colours: Vec<Colour>,
}

/// The classes of a family whose first texture is the same image.
pub struct Colour {
    pub name: String,
    /// As in [`Family::members`]; empty when only classes that are not listed have it.
    pub members: Vec<usize>,
}

impl Family {
    /// Of those that can be chosen.
    pub fn colour_count(&self) -> usize {
        self.colours.iter().filter(|colour| !colour.members.is_empty()).count()
    }
}

/// What tells families apart.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Mark {
    Layout(usize),
    /// Of a class that is not listed, where no listed one has it.
    Image(Category, String),
}

impl Family {
    /// Sorts all classes into families, which are in the order of their first members.
    pub fn find(catalogue: &mut Catalogue) -> Vec<Self> {
        let mut families: Vec<Self> = Vec::new();
        let mut known: BTreeMap<Mark, usize> = BTreeMap::new();
        // the image of each colour
        let mut images: Vec<Vec<Option<String>>> = Vec::new();
        for number in 0..catalogue.objects.len() {
            let object = &catalogue.objects[number];
            // those without an image have the model's name in their keys
            let image = catalogue.slot_keys(object).into_iter().find(|key| !key.contains('@'));
            let mark = image.clone().map(|image| match catalogue.layouts.of(object.category, &image) {
                Some(layout) => Mark::Layout(layout),
                None => Mark::Image(object.category, image),
            });
            let family = mark.map_or(families.len(), |mark| *known.entry(mark).or_insert(families.len()));
            if family == families.len() {
                let (name, factions) = Default::default();
                families.push(Self { name, factions, members: Vec::new(), colours: Vec::new() });
                images.push(Vec::new());
            }
            let colour = images[family].iter().position(|known| *known == image).unwrap_or(images[family].len());
            if colour == images[family].len() {
                images[family].push(image);
                families[family].colours.push(Colour { name: String::new(), members: Vec::new() });
            }
            if object.is_listed {
                families[family].members.push(number);
                families[family].colours[colour].members.push(number);
            }
            let object = &mut catalogue.objects[number];
            (object.family, object.colour) = (family, colour);
        }
        for (family, images) in families.iter_mut().zip(&images) {
            let names: Vec<_> = family.members.iter().map(|&member| catalogue.objects[member].name.as_str()).collect();
            family.name = common_name(&names);
            family.factions = factions(catalogue, &family.members);
            let names = colour_names(catalogue, family, images);
            family.colours.iter_mut().zip(names).for_each(|(colour, name)| colour.name = name);
        }
        families
    }
}

fn factions(catalogue: &Catalogue, members: &[usize]) -> String {
    let factions: BTreeSet<_> = members.iter().map(|&member| catalogue.objects[member].faction.as_str()).collect();
    factions.into_iter().filter(|faction| !faction.is_empty()).collect::<Vec<_>>().join(", ")
}

/// What to call the colours of a family, each differently: what the game says, or else what only their names have in
/// brackets, or the factions. `images`: that of each colour.
fn colour_names(catalogue: &Catalogue, family: &Family, images: &[Option<String>]) -> Vec<String> {
    let objects = |members: &[usize]| -> Vec<&Object> { members.iter().map(|&m| &catalogue.objects[m]).collect() };
    let brackets = |members: &[usize]| -> Vec<_> {
        members.iter().map(|&member| in_brackets(&catalogue.objects[member].name)).collect()
    };
    let (all, all_brackets) = (objects(&family.members), brackets(&family.members));
    let said = |colour: &Colour, image: &Option<String>| {
        let image = image.as_ref()?;
        objects(&colour.members).iter().chain(&all).find_map(|object| catalogue.colour_name(object, image))
    };
    let listed = || family.colours.iter().zip(images).filter(|(colour, _)| !colour.members.is_empty());
    let mut names: Vec<_> = listed()
        .map(|(colour, image)| {
            let name = said(colour, image).or_else(|| own_words(&brackets(&colour.members), &all_brackets));
            let factions = factions(catalogue, &colour.members);
            name.or_else(|| (!factions.is_empty()).then_some(factions)).unwrap_or_else(|| "Standard".into())
        })
        .collect();
    let more: [&dyn Fn(&Colour) -> String; 3] = [
        &|colour| {
            let names: Vec<_> = objects(&colour.members).iter().map(|object| object.name.as_str()).collect();
            common_name(&names)
        },
        &|colour| factions(catalogue, &colour.members),
        &|colour| colour.members.first().map_or(String::new(), |&first| catalogue.objects[first].class.clone()),
    ];
    for more in more {
        let before = names.clone();
        let is_twice = |name: &String| before.iter().filter(|other| *other == name).count() > 1;
        for (name, (colour, _)) in names.iter_mut().zip(listed()).filter(|(name, _)| is_twice(name)) {
            let more = more(colour);
            if !more.is_empty() && *name != more {
                *name = format!("{name}, {more}");
            }
        }
    }
    let mut names = names.into_iter();
    family
        .colours
        .iter()
        .map(|colour| if colour.members.is_empty() { None } else { names.next() }.unwrap_or_default())
        .collect()
}

/// The words of a name that are in brackets.
fn in_brackets(name: &str) -> Vec<String> {
    let parts = name.split(['(', '[']).skip(1).filter_map(|part| part.split([')', ']']).next());
    parts.flat_map(|part| part.split(", ")).map(str::to_owned).collect()
}

/// Those that all of a colour's names have, but not all of the family's.
fn own_words(own: &[Vec<String>], all: &[Vec<String>]) -> Option<String> {
    let in_all = |names: &[Vec<String>], word: &String| names.iter().all(|name| name.contains(word));
    let words: Vec<_> =
        own.first()?.iter().filter(|word| in_all(own, word) && !in_all(all, word)).map(String::as_str).collect();
    (!words.is_empty()).then(|| words.join(", "))
}

/// The words that all of the names have if that says what they are, or else the first few names.
fn common_name(names: &[&str]) -> String {
    const MOST: usize = 3;
    let Some((first, others)) = names.split_first() else { return String::new() };
    if others.iter().all(|name| name == first) {
        return (*first).to_owned();
    }
    let plain = |word: &str| word.trim_matches(|c: char| "()[],".contains(c)).to_owned();
    let is_common = |word: &&str| others.iter().all(|name| name.split(' ').any(|other| plain(other) == plain(word)));
    let is_faction = |word: &str| word.starts_with('[') && word.ends_with(']');
    // the first word says what they are; the rest may be just a colour or a faction
    if first.split(' ').next().is_some_and(|word| is_common(&word)) {
        let words = first.split(' ').filter(is_common);
        let words: Vec<_> = words.map(|word| if is_faction(word) { word.to_owned() } else { plain(word) }).collect();
        return words.join(" ");
    }
    let outside = |name: &str| name.split(['(', '[']).next().unwrap_or_default().trim().to_owned();
    let mut different: Vec<_> = names.iter().map(|name| outside(name)).collect();
    different.sort();
    different.dedup();
    let words: Vec<_> = first.split(' ').take_while(|word| !word.starts_with(['(', '['])).filter(is_common).collect();
    let words = words.join(" ");
    if words.contains(' ') || different.contains(&words) {
        return words;
    }
    let more = if different.len() > MOST { " / ..." } else { "" };
    different.truncate(MOST);
    different.join(" / ") + more
}

/// A slot that a document has, and its size.
pub type Known = (Origin, [u32; 2]);

/// Puts the slots of a mesh in the order of the known ones, and those that are new after them. The known ones that it does
/// not have come from the class that had them; returns their part of its model. `category`: that of the mesh's class.
pub fn arrange(mesh: &mut Mesh, catalogue: &Catalogue, category: Category, known: &[Known]) -> Result<Vec<Triangle>> {
    let keys: Vec<_> = mesh.slots.iter().map(|slot| slot.origin.key.clone()).collect();
    let known_keys: Vec<_> = known.iter().map(|(origin, _)| origin.key.as_str()).collect();
    let known_places = catalogue.layouts.places(category, &keys, &known_keys);
    let mut own: Vec<_> = std::mem::take(&mut mesh.slots).into_iter().map(Some).collect();
    let mut places = vec![0; own.len()];
    let mut others: BTreeMap<&str, Mesh> = BTreeMap::new();
    let mut elsewhere = Vec::new();
    for (place, (origin, _)) in known.iter().enumerate() {
        if let Some(number) = known_places.iter().position(|&known| known == Some(place)) {
            places[number] = mesh.slots.len();
            mesh.slots.extend(own[number].take().map(|slot| Slot { origin: origin.clone(), ..slot }));
            continue;
        }
        if !others.contains_key(origin.class.as_str()) {
            others.insert(&origin.class, Mesh::build(catalogue, catalogue.object(&origin.class)?, true)?);
        }
        let other = &others[origin.class.as_str()];
        let from = other.slots.iter().position(|slot| slot.origin.key == origin.key);
        let from =
            from.with_context(|| format!("{} does not have the texture {} any more", origin.class, origin.key))?;
        for group in other.groups.iter().filter(|group| group.slot == Some(from)) {
            elsewhere.extend(group.triangles.clone().map(|triangle| Triangle {
                slot: mesh.slots.len(),
                uvs: other.corner_uvs(triangle),
                corners: other.corners(triangle),
            }));
        }
        mesh.slots.push(Slot { number: None, origin: origin.clone(), ..other.slots[from].clone() });
    }
    for (place, slot) in places.iter_mut().zip(own) {
        if let Some(slot) = slot {
            *place = mesh.slots.len();
            mesh.slots.push(slot);
        }
    }
    for slot in mesh.groups.iter_mut().filter_map(|group| group.slot.as_mut()) {
        *slot = places[*slot];
    }
    Ok(elsewhere)
}

/// The slots that a document has now.
pub fn known_slots(document: &Document) -> Vec<Known> {
    document.slots().iter().map(|slot| (slot.origin.clone(), slot.size())).collect()
}

/// The side of the document's canvas for the squad's logo, if it has one.
fn logo_side(document: &Document) -> Option<u32> {
    document.slots().iter().find(|slot| slot.name == SQUAD_LOGO).map(|slot| slot.size()[0])
}

impl Panels {
    /// Whether a class is another variant or colour of what is open.
    pub fn is_variant(&self, class: &str) -> bool {
        let family = |class: &str| self.catalogue.object(class).ok().map(|object| object.family);
        let Some(open) = &self.open else { return false };
        open.vehicle.class != class && family(class).is_some() && family(class) == family(&open.vehicle.class)
    }

    /// Goes on with the same painting on another variant or colour. `view`: what of it is to be shown, as it was kept with a text or
    /// a picture.
    pub fn switch_variant(&mut self, ctx: &egui::Context, class: &str, view: Option<Value>) {
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        let (mut document, class) = (open.canvas.document.clone(), class.to_owned());
        let (catalogue, gpu) = (self.catalogue.clone(), self.gpu.clone());
        self.start(ctx, format!("Switching to {class}"), None, move || {
            let (vehicle, slots) =
                Vehicle::open(&catalogue, &gpu, &class, logo_side(&document), &known_slots(&document))?;
            document.switch_slots(slots);
            Ok(Done::Refitted(Box::new((vehicle, document, view))))
        });
    }

    /// The class of the variant with a model, in the colour that is open if it comes in that.
    pub fn variant_with(&self, model: &str) -> Option<String> {
        let object = self.catalogue.object(&self.open.as_ref()?.vehicle.class).ok()?;
        let mut all = self.catalogue.variants(object).chain(self.catalogue.family(object));
        all.find(|variant| variant.model == model).map(|variant| variant.class.clone())
    }

    /// Says so when some of the paint cannot be seen on what is open: it does not have the part, or has it laid out
    /// differently.
    pub fn note_left_behind(&mut self) {
        let Some(open) = &self.open else { return };
        let (document, slots) = (&open.canvas.document, &open.vehicle.mesh.slots);
        let is_left = |slot: &usize| slots[*slot].number.is_none() && document.is_painted(*slot);
        let left = (0..slots.len()).filter(is_left).count();
        if left > 0 {
            let (are, it) =
                if left == 1 { ("1 painted texture is", "it") } else { ("Some painted textures are", "them") };
            self.notice = Some(format!(
                "{are} not on this one, which has no such part or has it laid out differently. The paint is kept; the \
                 Slots tab says which class has {it}."
            ));
        }
    }

    /// Undo or redo. Says so when what changed is on a texture that cannot be seen now.
    pub fn undo(&mut self, step: fn(&mut Document)) {
        self.step(step);
        if let Some(open) = &self.open
            && let Some(slot) = open.canvas.document.changed_elsewhere()
        {
            let class = &open.vehicle.mesh.slots[slot].origin.class;
            let name = self.catalogue.object(class).map_or(class, |object| &object.name);
            self.notice = Some(if open.vehicle.is_own() {
                "That was on a texture that the model does not have any more.".into()
            } else {
                format!("That was on a part of {name} ({class}), which this variant does not have.")
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_family_is_called_what_its_members_have_in_common() {
        assert_eq!(common_name(&["HEMTT Ammo", "HEMTT", "HEMTT Transport (Covered)"]), "HEMTT");
        assert_eq!(common_name(&["Plastic Case (Large, Black)", "Plastic Case (Small, Black)"]), "Plastic Case Black");
        assert_eq!(common_name(&["MH-80 DAP Ghost Hawk", "UH-80 Ghost Hawk"]), "Ghost Hawk");
        assert_eq!(common_name(&["Fuel Truck", "Truck", "Truck Boxer"]), "Truck");
        assert_eq!(common_name(&["Large Sacks (Brown)", "Sack (Brown)"]), "Large Sacks / Sack");
        assert_eq!(common_name(&["M4 Scorcher", "M2A1 Slammer"]), "M2A1 Slammer / M4 Scorcher");
        assert_eq!(
            common_name(&["Assault Boat", "Rescue Boat", "Raft", "Dinghy"]),
            "Assault Boat / Dinghy / Raft / ..."
        );
        assert_eq!(common_name(&["Offroad (AT)", "Offroad (AT)"]), "Offroad (AT)");
        assert_eq!(common_name(&[]), "");
    }

    #[test]
    fn a_colour_is_called_what_only_its_names_have_in_brackets() {
        let names = |names: &[&str]| -> Vec<_> { names.iter().map(|name| in_brackets(name)).collect() };
        let all = names(&["Pack (Large, Black)", "Pack (Large, Olive) [AAF]", "Pack (Large, Olive)", "Pack (Large)"]);
        let own = |own: &[&str]| own_words(&names(own), &all);
        assert_eq!(own(&["Pack (Large, Black)"]).as_deref(), Some("Black"));
        assert_eq!(own(&["Pack (Large, Olive) [AAF]"]).as_deref(), Some("Olive, AAF"));
        assert_eq!(own(&["Pack (Large, Olive) [AAF]", "Pack (Large, Olive)"]).as_deref(), Some("Olive"));
        assert_eq!((own(&["Pack (Large)"]), own(&[])), (None, None));
    }
}

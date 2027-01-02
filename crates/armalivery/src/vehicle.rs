//! An opened vehicle, uniform or backpack: from the game's files to a model that can be shown and painted. One of the user's own is
//! made in `own_model`.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::sync::{Arc, Mutex};

use a3_formats::paa::Image;
use anyhow::{Result, ensure};
use paint_core::{Document, Slot, mips};
use rayon::prelude::*;

use crate::catalogue::{Catalogue, Category, Subject};
use crate::family::{self, Known};
use crate::gpu::{self, Gpu};
use crate::materials::{self, Materials};
use crate::mesh::{Group, Kind, Mesh, PartState, SQUAD_LOGO};
use crate::model::{Display, Look, Model, SlotLayout, Worn};
use crate::moving::Rig;
use crate::parts::Parts;
use crate::patterns;
use crate::shine::{Shine, Surface};
use crate::textures::{self, Texture, Use};

/// Side of the canvas for a slot that has a plain colour or no image at all.
pub const PLAIN_SLOT_SIZE: u32 = 2048;
/// Sides of the canvas for the squad's logo, the usual one first.
pub const LOGO_SIZES: [u32; 2] = [256, 512];
pub const ALPHA_CUTOFF: f32 = 0.5;
/// For surfaces whose texture is missing (the problem list says why).
pub const NO_TEXTURE: [f32; 4] = [0.54, 0.56, 0.59, 1.0];

/// What is open: a vehicle, or the soldier who wears a uniform, or a backpack, or a model of the user's own.
pub struct Vehicle {
    /// For a model of the user's own its path, as for `model`.
    pub class: String,
    pub category: Category,
    pub name: String,
    pub model: String,
    /// What is missing, in words.
    pub problems: Vec<String>,
    /// Whether the model has plates for a squad's logo that are not one of the class's own slots.
    pub has_logo_plates: bool,
    pub parts: Parts,
    pub rig: Rig,
    /// As [`Mesh::spins`].
    pub spins: Vec<bool>,
    /// What the slots are made of in the game.
    pub materials: Materials,
    /// What the document said of them when it was last brought to the 3D view.
    materials_shown: Mutex<Option<Arc<BTreeMap<String, serde_json::Value>>>>,
    /// The parts as the mesh has them now.
    posed: Vec<PartState>,
    shown: Model,
}

impl Deref for Vehicle {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.shown
    }
}

impl DerefMut for Vehicle {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.shown
    }
}

/// What lies under the paint of a slot.
pub struct Base {
    pub image: Image,
    /// Whether it is one of the game's images.
    pub has_image: bool,
    /// What is wrong with it, in words.
    pub problem: Option<String>,
}

impl Base {
    /// `size`: what the painting has for it already. The game's image can have another one, as some colours do.
    pub fn load(catalogue: &Catalogue, texture: &str, size: Option<[u32; 2]>) -> Result<Self> {
        let loaded = match texture {
            "" => Texture::Colour(NO_TEXTURE), // the slot list says so
            path => textures::load(&catalogue.files, path, Use::Slot)?,
        };
        let has_image = matches!(loaded, Texture::Image(_));
        let (image, mut problem) = match loaded {
            Texture::Image(mut images) => (images.swap_remove(0), None),
            Texture::Colour(colour) => (plain_image(colour, [PLAIN_SLOT_SIZE; 2]), None),
            Texture::Missing(problem) => (plain_image(NO_TEXTURE, [PLAIN_SLOT_SIZE; 2]), Some(problem)),
        };
        let (own, size) = ([image.width, image.height], size.unwrap_or([image.width, image.height]));
        if own == size {
            return Ok(Self { image, has_image, problem });
        }
        if has_image {
            problem = Some(format!(
                "{texture} is {} x {} in the game. This painting has it as {} x {}, as the class it was begun on.",
                own[0], own[1], size[0], size[1]
            ));
        }
        let pixels = mips::resized(image.rgba.as_chunks::<4>().0.to_vec(), own, size);
        let image = Image { width: size[0], height: size[1], rgba: pixels.into_flattened() };
        Ok(Self { image, has_image, problem })
    }
}

impl Vehicle {
    /// Also returns the slots' textures as the game has them. The slots on the graphics card are still empty.
    /// `logo`: the side of the canvas for the squad's logo, which becomes a slot if the model has plates for it.
    /// `known`: the slots that a document has already, which come first and keep their sizes, whether this class has them
    /// or not.
    pub fn open(
        catalogue: &Catalogue,
        gpu: &Gpu,
        class: &str,
        logo: Option<u32>,
        known: &[Known],
    ) -> Result<(Self, Vec<Slot>)> {
        let object = catalogue.object(class)?;
        let mut mesh = Mesh::build(catalogue, object, logo.is_some())?;
        let elsewhere = family::arrange(&mut mesh, catalogue, object.category, known)?;
        let logo_slot = mesh.slots.iter().position(|slot| slot.origin.key == SQUAD_LOGO).zip(logo);

        let is_context =
            |group: &&Group| group.slot.is_none() && group.kind == Kind::Textured && !group.texture.is_empty();
        let paths: BTreeSet<&str> = mesh.groups.iter().filter(is_context).map(|group| group.texture.as_str()).collect();
        let loaded =
            paths.into_par_iter().map(|path| Ok((path, textures::load(&catalogue.files, path, Use::Context)?)));
        let mut problems = Vec::new();
        let mut looks = BTreeMap::new();
        for (path, texture) in loaded.collect::<Result<Vec<_>>>()? {
            let look = match texture {
                Texture::Image(images) => {
                    let levels: Vec<_> =
                        images.iter().map(|image| (&*image.rgba, [image.width, image.height])).collect();
                    ContextLook::Image(gpu.texture(&levels))
                }
                Texture::Colour(colour) => ContextLook::Colour(colour),
                Texture::Missing(problem) => {
                    problems.push(problem);
                    ContextLook::Colour(NO_TEXTURE)
                }
            };
            looks.insert(path, look);
        }
        let mut slots = Vec::new();
        let mut layouts = Vec::new();
        let loaded = mesh.slots.par_iter().enumerate().map(|(index, slot)| {
            if let Some((_, side)) = logo_slot.filter(|(slot, _)| *slot == index) {
                ensure!(LOGO_SIZES.contains(&side), "a squad logo cannot be {side} x {side}");
                return Ok(Base { image: plain_image([0.0; 4], [side; 2]), has_image: false, problem: None });
            }
            Base::load(catalogue, &slot.texture, known.get(index).map(|(_, size)| *size))
        });
        for (index, base) in loaded.collect::<Result<Vec<_>>>()?.into_iter().enumerate() {
            let Base { image, has_image, problem } = base;
            problems.extend(problem);
            let size = [image.width, image.height];
            let info = &mesh.slots[index];
            let mut slot = Slot::new(info.selection.clone(), size, image.rgba.as_chunks::<4>().0.to_vec())?;
            let layout = catalogue.layouts.of(object.category, &info.origin.key);
            slot.layout = layout.map_or_else(|| info.origin.key.clone(), |layout| format!("layout {layout}"));
            slots.push(slot.of(info.origin.clone(), info.number));
            layouts.push(SlotLayout::new(gpu, &mesh, index, size, has_image));
        }

        let drawn = mesh.groups.iter().map(|group| group_look(gpu, group, &looks, &layouts, &slots)).collect();
        let is_vehicle = object.category.subject() == Subject::Vehicle;
        let materials = if is_vehicle { Materials::read(&catalogue.files, &mesh) } else { Materials::default() };
        let read_maps = |slot: usize| {
            let mut problems = Vec::new();
            (materials.maps(&catalogue.files, gpu, slot, &mut problems), problems)
        };
        let (maps, wrong): (Vec<_>, Vec<_>) = (0..layouts.len()).into_par_iter().map(read_maps).unzip();
        problems.extend(wrong.into_iter().flatten());
        let shine = is_vehicle.then(|| Shine::new(gpu, &layouts, maps, &patterns::pairs()));
        let mut shown = Model::new(gpu, mesh.shape, layouts, drawn, elsewhere);
        shown.shine = shine;
        let vehicle = Self {
            materials,
            materials_shown: Mutex::default(),
            class: object.class.clone(),
            category: object.category,
            name: object.name.clone(),
            model: object.model.clone(),
            problems,
            has_logo_plates: mesh.has_logo_plates,
            parts: mesh.parts,
            posed: mesh.rig.start(),
            rig: mesh.rig,
            spins: mesh.spins,
            shown,
        };
        Ok((vehicle, slots))
    }

    /// To be called before the model is drawn: brings the 3D view up to date with what the document says that the slots are made of.
    pub fn show_materials(&self, gpu: &Gpu, document: &Document) {
        let Some(shine) = &self.shown.shine else { return };
        let mut before = self.materials_shown.lock().expect("nothing panics while it has this");
        if before.as_ref().is_some_and(|before| Arc::ptr_eq(before, document.notes())) {
            return;
        }
        *before = Some(document.notes().clone());
        for (index, slot) in self.shown.mesh.slots.iter().enumerate() {
            let is_cut_out = self.shown.slots[index].has_image && textures::has_transparency(&slot.texture);
            let alpha_cutoff = if is_cut_out { ALPHA_CUTOFF } else { 0.0 };
            // one that is not understood is shown plain; the panel Material says why
            let surface = {
                let chosen = materials::chosen(document, &slot.origin.key);
                self.materials.surface(index, self.shown.slots[index].size, chosen).ok()
            };
            shine.set(gpu, index, surface.map(|surface| Surface { alpha_cutoff, ..surface }));
        }
    }

    /// A model of the user's own, whose parts do not move.
    pub fn own(path: String, model: Model) -> Self {
        Self {
            name: file_stem(&path),
            model: path.clone(),
            class: path,
            category: Category::Own,
            problems: Vec::new(),
            has_logo_plates: false,
            parts: Parts::default(),
            rig: Rig::default(),
            spins: Vec::new(),
            materials: Materials::default(),
            materials_shown: Mutex::default(),
            posed: Vec::new(),
            shown: model,
        }
    }

    pub fn is_own(&self) -> bool {
        self.category == Category::Own
    }

    /// What files made from it are called.
    pub fn file_name(&self) -> &str {
        if self.is_own() { &self.name } else { &self.class }
    }

    /// Moves the parts to where `display` has them. Says whether that changed anything.
    pub fn pose(&mut self, gpu: &Gpu, display: &Display) -> bool {
        // a hidden part may stay where it is
        let moved = self.posed.iter_mut().zip(&display.parts).fold(false, |moved, (now, &wanted)| {
            moved | (wanted != PartState::Hidden && std::mem::replace(now, wanted) != wanted)
        });
        if moved {
            self.rig.pose(&mut self.shown.mesh, &self.posed);
            self.shown.moved(gpu);
        }
        moved
    }
}

fn file_stem(path: &str) -> String {
    Path::new(path).file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// A backpack on the soldier whose uniform is open.
pub fn worn(catalogue: &Catalogue, gpu: &Gpu, class: &str) -> Result<Worn> {
    Ok(Worn::new(gpu, &Mesh::build(catalogue, catalogue.object(class)?, false)?.shape))
}

/// A texture that cannot be painted.
enum ContextLook {
    Image(gpu::Texture),
    Colour([f32; 4]),
}

pub fn plain_image(colour: [f32; 4], [width, height]: [u32; 2]) -> Image {
    let pixel = colour.map(|channel| (channel * 255.0).round() as u8);
    Image { width, height, rgba: pixel.repeat((width * height) as usize) }
}

fn group_look(
    gpu: &Gpu,
    group: &Group,
    looks: &BTreeMap<&str, ContextLook>,
    layouts: &[SlotLayout],
    slots: &[Slot],
) -> Look {
    let textured = |texture, transparent: bool| {
        // painted glass blends; nets, grilles and decals are cut out
        let see_through = transparent && group.material.contains("glass");
        let cutoff = if transparent && !see_through { ALPHA_CUTOFF } else { 0.0 };
        Look { material: gpu.material(Some(texture), [1.0; 4], cutoff), see_through }
    };
    match (group.slot, looks.get(group.texture.as_str())) {
        // a transparent plain colour blends, as it does elsewhere
        (Some(slot), _) if !layouts[slot].has_image => Look {
            material: gpu.material(Some(&layouts[slot].texture), [1.0; 4], 0.0),
            see_through: slots[slot].is_transparent(),
        },
        (Some(slot), _) => textured(&layouts[slot].texture, textures::has_transparency(&group.texture)),
        (None, Some(ContextLook::Image(texture))) => textured(texture, textures::has_transparency(&group.texture)),
        (None, Some(ContextLook::Colour(colour))) => {
            Look { material: gpu.material(None, *colour, 0.0), see_through: colour[3] < 1.0 }
        }
        (None, None) => Look { material: gpu.material(None, NO_TEXTURE, 0.0), see_through: false },
    }
}

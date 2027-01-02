//! How the slots of a model shine in the 3D view: an approximation of the game, for programs that know what the slots are made of.

use std::sync::Mutex;

use bytemuck::{Pod, Zeroable};
use paint_core::{Layered, NO_DETAIL, Patch};

use crate::gpu::{Gpu, Maps, Shiny, Texture, Values};
use crate::model::SlotLayout;

/// What a slot is made of, in the order that the shader has it. Strengths of light are shares of the sun's.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Surface {
    /// The colour of its lights, of which the strongest channel is 1.
    pub tint: [f32; 3],
    /// Pixels whose alpha is below this are left out.
    pub alpha_cutoff: f32,
    /// How strong and how sharp (the power of a cosine) its lights are where the map says 1.
    pub strength: f32,
    pub power: f32,
    /// What the map of strength and sharpness says everywhere. Only used if `has_map` is 0; otherwise that is 1.
    pub even: [f32; 2],
    pub has_map: f32,
    /// How strong the lights of a finish with full shine are; they grow with its square.
    pub finish_strength: f32,
    /// The power for a finish without sharpness, and with all of it.
    pub finish_power: [f32; 2],
    /// How much of the surroundings is reflected straight on, and how much more at the very edge.
    pub reflects: [f32; 2],
    /// How bright the surroundings are that it reflects.
    pub surroundings: f32,
    /// How much of the light the paint gives back, compared with the plain look.
    pub paint: f32,
    /// How much the paint shines by itself.
    pub glow: f32,
    /// Which of the patterns from [`Shine::new`] is repeated all over it: 0 for none, or else its number from 1.
    pub pattern: f32,
    /// How often, along the texture and down.
    pub repeats: [f32; 2],
}

/// How much the height of a finish with full relief is, in texels. The shader has the same number.
pub const DEPTH: f32 = 2.4;

/// Of all slots of a model.
pub struct Shine {
    slots: Vec<Option<Slot>>,
    patterns: Texture,
}

struct Slot {
    maps: Maps,
    values: Values,
    now: Mutex<Now>,
}

/// What can change while the model is shown.
struct Now {
    /// What the finishes do and their details, once there is one on the slot.
    finishes: Option<[Texture; 2]>,
    shiny: Shiny,
    /// It is known what the slot is made of.
    is_known: bool,
}

impl Shine {
    /// `maps`: one per slot, `None` for those that are always shown plain. So are the others until [`Self::set`]. `patterns`: a tile
    /// of two patterns, as a pair of numbers for each texel, and its smaller versions. One half changes nothing.
    pub fn new(gpu: &Gpu, layouts: &[SlotLayout], maps: Vec<Option<Maps>>, patterns: &[(Vec<u8>, [u32; 2])]) -> Self {
        let patterns = gpu.pairs(patterns);
        let slot = |(maps, layout): (Option<Maps>, &SlotLayout)| {
            let maps = maps?;
            let values = gpu.values();
            let shiny = gpu.shiny(&values, &layout.texture, &maps, None, &patterns);
            Some(Slot { maps, values, now: Mutex::new(Now { finishes: None, shiny, is_known: false }) })
        };
        Self { slots: maps.into_iter().zip(layouts).map(slot).collect(), patterns }
    }

    /// Says what a slot is made of now; `None` shows it plain.
    pub fn set(&self, gpu: &Gpu, slot: usize, surface: Option<Surface>) {
        let Some(slot) = &self.slots[slot] else { return };
        slot.now.lock().expect("nothing panics while it has this").is_known = surface.is_some();
        if let Some(surface) = surface {
            gpu.write_values(&slot.values, &surface);
        }
    }

    /// Brings a slot's finishes or their details up to date.
    pub fn write(&self, gpu: &Gpu, layout: &SlotLayout, patch: &Patch) {
        let Some(slot) = &self.slots[patch.slot] else { return };
        let mut now = slot.now.lock().expect("nothing panics while it has this");
        if now.finishes.is_none() {
            let textures = [[0; 4], NO_DETAIL].map(|texel| gpu.even_numbers(layout.size, texel));
            now.shiny = gpu.shiny(&slot.values, &layout.texture, &slot.maps, Some(&textures), &self.patterns);
            now.finishes = Some(textures);
        }
        if let Some([finishes, details]) = &now.finishes {
            let texture = if patch.what == Layered::Details { details } else { finishes };
            gpu.write_texture(texture, patch.level, [patch.x, patch.y], patch.size, patch.pixels.as_flattened());
        }
    }

    /// What to draw a slot with; `None` if it is shown plain.
    pub(crate) fn of(&self, slot: usize) -> Option<Shiny> {
        let now = self.slots[slot].as_ref()?.now.lock().expect("nothing panics while it has this");
        now.is_known.then(|| now.shiny.clone())
    }
}

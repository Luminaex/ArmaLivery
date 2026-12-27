//! What has to be sent to a mip-mapped copy of the document's textures (the one on the graphics card) after a change.

use rayon::prelude::*;

use crate::document::Document;
use crate::mips::{self, halve};
use crate::tiles::{Pixel, TILE, area_of, tiles_across};

/// The version of a texture in which a whole tile is one pixel. Up to there every tile can be shrunk on its own.
const TILE_LEVEL: u32 = TILE.ilog2();
/// Keeps the memory for patches below 100 MB when everything is sent.
const TILES_AT_A_TIME: usize = 256;

pub struct Preview {
    /// Per slot, its version at `TILE_LEVEL`: one pixel per tile.
    tile_colours: Vec<Vec<Pixel>>,
}

/// New pixels for a rectangle of one version of a slot's texture.
pub struct Patch {
    pub slot: usize,
    /// 0 is the full size, 1 half of it and so on.
    pub level: u32,
    pub x: u32,
    pub y: u32,
    pub size: [u32; 2],
    pub pixels: Vec<Pixel>,
}

impl Preview {
    pub fn new(document: &Document) -> Self {
        let count = |size: [u32; 2]| (tiles_across(size[0]) * tiles_across(size[1])) as usize;
        Self { tile_colours: document.slots().iter().map(|slot| vec![[0; 4]; count(slot.size())]).collect() }
    }

    /// Sends everything that changed since the last call; the first time that is everything.
    pub fn update(&mut self, document: &mut Document, mut send: impl FnMut(Patch)) {
        let changed = document.take_changed();
        let document = &*document;
        for changed in changed.chunks(TILES_AT_A_TIME) {
            let patches: Vec<Vec<Patch>> =
                changed.par_iter().map(|&(slot, tile)| tile_patches(document, slot, tile)).collect();
            for (&(slot, tile), patches) in changed.iter().zip(patches) {
                if let Some(patch) = patches.get(TILE_LEVEL as usize) {
                    self.tile_colours[slot][tile] = patch.pixels[0];
                }
                patches.into_iter().for_each(&mut send);
            }
        }
        let mut slots: Vec<usize> = changed.iter().map(|&(slot, _)| slot).collect();
        slots.dedup();
        for slot in slots {
            let size = document.slots()[slot].size().map(tiles_across);
            let smaller = mips::chain(self.tile_colours[slot].clone(), size).into_iter().zip(TILE_LEVEL..).skip(1);
            smaller.for_each(|((pixels, size), level)| send(Patch { slot, level, x: 0, y: 0, size, pixels }));
        }
    }
}

/// One tile in every size down to a single pixel.
fn tile_patches(document: &Document, slot: usize, tile: usize) -> Vec<Patch> {
    let texture = document.slots()[slot].size();
    let levels = texture[0].max(texture[1]).ilog2();
    let area = area_of(texture, tile);
    let mut image = (document.flatten_tile(slot, tile).1, [area.width, area.height]);
    let mut out = Vec::new();
    for level in 0..=levels.min(TILE_LEVEL) {
        if level > 0 {
            image = halve(&image.0, image.1);
        }
        let (pixels, size) = image.clone();
        out.push(Patch { slot, level, x: area.x >> level, y: area.y >> level, size, pixels });
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::document::Slot;
    use crate::tiles::TILE_PIXELS;

    #[test]
    fn patches_give_the_same_versions_as_shrinking_the_whole_texture() {
        let noise = |i: u32| (i.wrapping_mul(2_654_435_761) >> 13).to_le_bytes();
        let sizes = [[1024, 512], [512, 64], [128, 128], [4, 1024]];
        let slots =
            sizes.map(|size| Slot::new("slot".into(), size, (0..size[0] * size[1]).map(noise).collect()).unwrap());
        let mut document = Document::new(slots.to_vec());
        let mut copies: Vec<Vec<_>> = (0..sizes.len())
            .map(|slot| mips::chain(vec![[0; 4]; (sizes[slot][0] * sizes[slot][1]) as usize], sizes[slot]))
            .collect();
        let mut preview = Preview::new(&document);

        for painted in [None, Some((0, 5)), Some((1, 1))] {
            if let Some((slot, tile)) = painted {
                let pixels = (0..TILE_PIXELS as u32).map(|i| noise(i + 77)).collect();
                document.replace_tile(0, slot, tile, Some(Arc::new(pixels)));
                document.change_layer(0, |layer| (layer.opacity, layer.blend) = (0.7, crate::Blend::Overlay));
            }
            let mut patches = Vec::new();
            preview.update(&mut document, |patch| patches.push(patch));
            assert!(painted.is_none_or(|(slot, _)| patches.iter().all(|patch| patch.slot == slot)));
            for patch in patches {
                let (pixels, size) = &mut copies[patch.slot][patch.level as usize];
                for (y, row) in patch.pixels.chunks(patch.size[0] as usize).enumerate() {
                    let start = (patch.y as usize + y) * size[0] as usize + patch.x as usize;
                    pixels[start..start + row.len()].copy_from_slice(row);
                }
            }
            for (slot, copy) in copies.iter().enumerate() {
                assert!(*copy == mips::chain(document.flatten(slot), sizes[slot]), "slot {slot}, painted {painted:?}");
            }
        }
        preview.update(&mut document, |_| panic!("nothing changed"));
    }
}

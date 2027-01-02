//! What has to be sent to a mip-mapped copy of the document's textures (the one on the graphics card) after a change.

use rayon::prelude::*;

use crate::document::{Document, LEVEL};
use crate::mips;
use crate::tiles::{Area, Pixel, TILE, tile_count, tiles_across};

/// The version of a texture in which a whole tile is one pixel. Up to there every tile can be shrunk on its own.
const TILE_LEVEL: u32 = TILE.ilog2();
/// Keeps the memory for patches below 100 MB when everything is sent.
const TILES_AT_A_TIME: usize = 256;

pub struct Preview {
    /// Per slot, its version at `TILE_LEVEL`: one pixel per tile.
    tile_colours: Vec<Vec<Pixel>>,
    /// The same of its finishes and their details; empty as long as it has never had one.
    tile_finishes: Vec<Vec<Pixel>>,
    tile_details: Vec<Vec<Pixel>>,
}

/// The textures that are kept of a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layered {
    Colours,
    /// Numbers that are no colours: the root of the light it gives back, the sharpness, and how much they cover of what is under
    /// them, all in red, green and blue. The first two are as much as they count already. Nothing is sent for a slot before it has
    /// a finish; until then all of it is 0, and so is what was not sent.
    Finishes,
    /// What else they do, as numbers too: in red the height of the surface, which is [`LEVEL`] where nothing changes it, and in
    /// green how much of it is a mirror. They are sent together with the finishes; what was not sent
    /// is [`NO_DETAIL`].
    Details,
}

/// See [`Layered::Details`].
pub const NO_DETAIL: Pixel = [LEVEL, 0, 0, 255];

/// New pixels for a rectangle of one version of a slot's texture.
pub struct Patch {
    pub slot: usize,
    pub what: Layered,
    /// 0 is the full size, 1 half of it and so on.
    pub level: u32,
    pub x: u32,
    pub y: u32,
    pub size: [u32; 2],
    pub pixels: Vec<Pixel>,
}

impl Preview {
    pub fn new(document: &Document) -> Self {
        let slots = document.slots();
        Self {
            tile_colours: slots.iter().map(|slot| vec![[0; 4]; tile_count(slot.size())]).collect(),
            tile_finishes: vec![Vec::new(); slots.len()],
            tile_details: vec![Vec::new(); slots.len()],
        }
    }

    /// Sends everything that changed since the last call; the first time that is everything.
    pub fn update(&mut self, document: &mut Document, mut send: impl FnMut(Patch)) {
        let changed = document.take_changed();
        let document = &*document;
        let mut slots: Vec<usize> = changed.iter().map(|&(slot, _)| slot).collect();
        slots.dedup();
        send_tiles(document, Layered::Colours, &changed, &mut self.tile_colours, &mut send);

        for &slot in &slots {
            let finishes = &mut self.tile_finishes[slot];
            if finishes.is_empty() && !document.finishes(slot).is_empty() {
                *finishes = vec![[0, 0, 0, 255]; tile_count(document.slots()[slot].size())];
                self.tile_details[slot] = vec![NO_DETAIL; finishes.len()];
            }
        }
        let with_finish: Vec<_> =
            changed.into_iter().filter(|&(slot, _)| !self.tile_finishes[slot].is_empty()).collect();
        send_tiles(document, Layered::Finishes, &with_finish, &mut self.tile_finishes, &mut send);
        send_tiles(document, Layered::Details, &with_finish, &mut self.tile_details, &mut send);
    }
}

/// `smallest`: of each slot its version at `TILE_LEVEL`, which is brought up to date.
fn send_tiles(
    document: &Document,
    what: Layered,
    changed: &[(usize, usize)],
    smallest: &mut [Vec<Pixel>],
    send: &mut impl FnMut(Patch),
) {
    for changed in changed.chunks(TILES_AT_A_TIME) {
        let patches: Vec<Vec<Patch>> =
            changed.par_iter().map(|&(slot, tile)| tile_patches(document, what, slot, tile)).collect();
        for (&(slot, tile), patches) in changed.iter().zip(patches) {
            if let Some(patch) = patches.get(TILE_LEVEL as usize) {
                smallest[slot][tile] = patch.pixels[0];
            }
            patches.into_iter().for_each(&mut *send);
        }
    }
    let mut slots: Vec<usize> = changed.iter().map(|&(slot, _)| slot).collect();
    slots.dedup();
    for slot in slots {
        let size = document.slots()[slot].size().map(tiles_across);
        let chain = match what {
            Layered::Colours => mips::chain,
            Layered::Finishes | Layered::Details => mips::chain_of_numbers,
        };
        let smaller = chain(smallest[slot].clone(), size).into_iter().zip(TILE_LEVEL..).skip(1);
        smaller.for_each(|((pixels, size), level)| send(Patch { slot, what, level, x: 0, y: 0, size, pixels }));
    }
}

/// One tile in every size down to a single pixel.
fn tile_patches(document: &Document, what: Layered, slot: usize, tile: usize) -> Vec<Patch> {
    let texture = document.slots()[slot].size();
    let levels = texture[0].max(texture[1]).ilog2();
    let (area, pixels): (Area, _) = match what {
        Layered::Colours => document.flatten_tile(slot, tile),
        Layered::Finishes => document.finish_tile(slot, tile),
        Layered::Details => document.detail_tile(slot, tile),
    };
    let halve = match what {
        Layered::Colours => mips::halve,
        Layered::Finishes | Layered::Details => mips::halve_numbers,
    };
    let mut image = (pixels, [area.width, area.height]);
    let mut out = Vec::new();
    for level in 0..=levels.min(TILE_LEVEL) {
        if level > 0 {
            image = halve(&image.0, image.1);
        }
        let (pixels, size) = image.clone();
        out.push(Patch { slot, what, level, x: area.x >> level, y: area.y >> level, size, pixels });
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::document::Slot;
    use crate::finish::Finish;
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
            assert!(patches.iter().all(|patch| patch.what == Layered::Colours));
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

    #[test]
    fn finishes_are_sent_once_there_are_any_and_only_where_they_changed() {
        let size = [1024, 512];
        let base = vec![[9, 9, 9, 255]; (size[0] * size[1]) as usize];
        let mut document = Document::new(vec![Slot::new("slot".into(), size, base).unwrap()]);
        let mut preview = Preview::new(&document);
        let mut copy = mips::chain_of_numbers(vec![[0, 0, 0, 255]; (size[0] * size[1]) as usize], size);
        // returns how many tiles of finishes and of colours were sent
        let mut update = |document: &mut Document| {
            let mut sent = [0, 0];
            preview.update(document, |patch| {
                sent[usize::from(patch.what == Layered::Colours)] +=
                    usize::from(patch.level == 0 && patch.what != Layered::Details);
                if patch.what == Layered::Finishes {
                    let (pixels, size) = &mut copy[patch.level as usize];
                    for (y, row) in patch.pixels.chunks(patch.size[0] as usize).enumerate() {
                        let start = (patch.y as usize + y) * size[0] as usize + patch.x as usize;
                        pixels[start..start + row.len()].copy_from_slice(row);
                    }
                }
            });
            assert!(
                copy == mips::chain_of_numbers(copy[0].0.clone(), size),
                "the smaller versions are those of the full one"
            );
            (sent, copy[0].0[0], copy[0].0[300])
        };
        let paint = |document: &mut Document, layer, tile, alpha| {
            document.replace_tile(layer, 0, tile, Some(Arc::new(vec![[200, 0, 0, alpha]; TILE_PIXELS])));
        };
        let none = [0, 0, 0, 255];
        paint(&mut document, 0, 0, 255);
        assert_eq!(update(&mut document), ([0, 8], none, none));

        let finish = Finish { shine: 0.8, sharpness: 0.4, ..Finish::CUSTOM };
        document.change_layer(0, |layer| layer.finish = Some(finish));
        assert_eq!(update(&mut document), ([1, 1], [204, 102, 255, 255], none));
        document.change_layer(0, |layer| layer.finish = Some(Finish { sharpness: 1.0, ..finish }));
        assert_eq!(update(&mut document), ([1, 1], [204, 255, 255, 255], none));

        // light is what is mixed, and half of what is under it is still to be seen
        document.add_layer();
        document.change_layer(1, |layer| {
            layer.finish = Some(Finish { shine: 0.0, sharpness: 0.0, alone: true, ..Finish::CUSTOM })
        });
        for tile in [0, 1] {
            paint(&mut document, 1, tile, 255);
        }
        document.change_layer(1, |layer| layer.opacity = 0.5);
        assert_eq!(update(&mut document), ([2, 2], [144, 128, 255, 255], [0, 0, 128, 255]));
        document.change_layer(1, |layer| layer.visible = false);
        document.change_layer(0, |layer| layer.finish = None);
        assert_eq!(update(&mut document), ([2, 2], none, none));
    }
}

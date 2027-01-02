//! Paint that was taken from a layer, to be put down somewhere else: moved, turned and scaled, or pasted on a new layer.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::blend::{Blend, over};
use crate::document::{Document, Layer, Slot};
use crate::effects::Effects;
use crate::finish::Finish;
use crate::mips::halve;
use crate::selection::Selection;
use crate::surface::Surface;
use crate::texels::{Ball, by_tile, visit};
use crate::tiles::{Pixel, TILE, TILE_PIXELS, Tile, Tiles, area_of, on_slots, tiles_across};

/// Places between two texels are rounded to one of this many, so that a texel that comes to lie on another one, but for
/// the rounding of the numbers, keeps its colour.
const PARTS_OF_A_TEXEL: f32 = 256.0;
/// So many rows of a tile are looked up at a time. No square of [`spots`] is larger.
const BAND: usize = 32;

/// The selected paint of a layer, or all of it when nothing is selected, where it was.
pub struct Cutout {
    /// One per slot.
    slots: Vec<Tiles>,
    sizes: Vec<[u32; 2]>,
    /// Of each slot the key of its origin and its layout, to find it in another document.
    names: Vec<(String, String)>,
    /// Of the layer.
    opacity: f32,
    blend: Blend,
    effects: Effects,
    finish: Option<Finish>,
    /// Per slot and tile its smaller versions, each half as large as the one before, once they are wanted.
    smaller: Vec<Vec<OnceLock<Vec<Vec<Pixel>>>>>,
}

/// How much of a cut-out a document can take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Everything,
    Part,
    Nothing,
}

/// A texel that has cut-out paint, on the surface.
#[derive(Debug, Clone, Copy)]
pub struct Texel {
    pub place: Vec3,
    pub triangle: usize,
}

/// How much paint some cut-outs have in each square of their texels, to tell how much of it finds a place somewhere.
pub struct Squares {
    side: u32,
    source: Option<usize>,
    /// Per slot how many squares there are across, and the paint in each.
    slots: Vec<(u32, Vec<f32>)>,
}

/// Where the texels of a new place get their paint from, by slot and tile.
pub type Spots = Vec<((usize, usize), Vec<Spot>)>;

pub struct Spot {
    /// The texel's number in its tile.
    index: usize,
    /// The slot and the place on its texture, in texels.
    from: (usize, Vec2),
    /// The version of the cut-out paint whose texels are about as large as the texel here; 0 is the full size.
    level: usize,
}

impl Squares {
    /// The squares are large enough that some spot is in each, if its paint has a place. `sides`: as for [`spots`].
    pub fn side(spots: &Spots, sides: &[usize]) -> u32 {
        let level = spots.iter().flat_map(|(_, spots)| spots).map(|spot| spot.level).max();
        let apart = spots.iter().map(|((slot, _), _)| sides[*slot] as u32).max();
        ((2 * apart.unwrap_or(1)).max(8) << level.unwrap_or(0)).min(TILE)
    }

    /// `cutouts`: at least one, all of the same document. `source`: the only slot that counts, if not all do.
    pub fn new(cutouts: &[(usize, Arc<Cutout>)], side: u32, source: Option<usize>) -> Self {
        let counts = |slot: usize| source.is_none_or(|source| source == slot);
        let slots = cutouts[0].1.sizes.iter().enumerate().map(|(slot, &[width, height])| {
            let across = width.div_ceil(side);
            let mut paint = vec![0.0; (across * height.div_ceil(side)) as usize];
            let tiles = cutouts.iter().filter(|_| counts(slot)).flat_map(|(_, cutout)| cutout.slots[slot].existing());
            for (number, tile) in tiles {
                let area = area_of([width, height], number);
                for (i, pixel) in tile.iter().enumerate().filter(|(_, pixel)| pixel[3] > 0) {
                    let (x, y) = (area.x + i as u32 % TILE, area.y + i as u32 / TILE);
                    paint[(y / side * across + x / side) as usize] += f32::from(pixel[3]);
                }
            }
            (across, paint)
        });
        Self { side, source, slots: slots.collect() }
    }

    pub fn is_for(&self, side: u32, source: Option<usize>) -> bool {
        (self.side, self.source) == (side, source)
    }

    /// The share of the paint that comes to some spot, from 0 to 1.
    pub fn held(&self, spots: &Spots) -> f32 {
        let mut is_held: Vec<_> = self.slots.iter().map(|(_, paint)| vec![false; paint.len()]).collect();
        for spot in spots.iter().flat_map(|(_, spots)| spots) {
            let (slot, at) = spot.from;
            let (across, paint) = &self.slots[slot];
            let [x, y] = [at.x, at.y].map(|at| at.max(0.0) as u32 / self.side);
            if let Some(is_held) =
                is_held[slot].get_mut((y * across + x.min(across - 1)) as usize).filter(|_| !paint.is_empty())
            {
                *is_held = true;
            }
        }
        let all: f32 = self.slots.iter().flat_map(|(_, paint)| paint).sum();
        let held = self.slots.iter().zip(&is_held).flat_map(|((_, paint), is_held)| paint.iter().zip(is_held));
        held.filter(|(_, is_held)| **is_held).map(|(paint, _)| paint).sum::<f32>() / all
    }
}

impl Cutout {
    /// Of a layer, where the open model has it; `None` when there is no paint within the selection. The document
    /// stays as it is.
    pub fn take(document: &Document, layer: usize) -> Option<Self> {
        let layer = &document.layers()[layer];
        let selection = document.selection();
        let taken: Vec<_> = layer.tiles().filter(|&(slot, ..)| document.slots()[slot].number.is_some()).collect();
        let taken = taken.into_par_iter().filter_map(|(slot, number, tile)| {
            let Some(selection) = selection else { return Some((slot, number, tile.clone())) };
            let mask = selection.tile((slot, number))?;
            let part = |(pixel, &amount): (&Pixel, &u8)| faded(*pixel, f32::from(amount) / 255.0);
            Some((slot, number, Arc::new(tile.iter().zip(mask).map(part).collect())))
        });
        let taken: Vec<_> = taken.filter(|(.., tile)| has_paint(tile)).collect();
        if taken.is_empty() {
            return None;
        }
        let sizes: Vec<_> = document.slots().iter().map(|slot| slot.size()).collect();
        let names = document.slots().iter().map(|slot| (slot.origin.key.clone(), slot.layout.clone())).collect();
        let mut slots: Vec<_> = sizes.iter().map(|&size| Tiles::new(size)).collect();
        for (slot, number, tile) in taken {
            slots[slot].replace(number, Some(tile));
        }
        let count = |slot: &Tiles| (0..slot.count()).map(|_| OnceLock::new()).collect();
        let smaller = slots.iter().map(count).collect();
        let Layer { opacity, blend, effects, finish, .. } = **layer;
        Some(Self { slots, sizes, names, opacity, blend, effects, finish, smaller })
    }

    pub fn is_on(&self, slot: usize) -> bool {
        self.slots[slot].existing().next().is_some()
    }

    /// The first and the last column and row with paint on a slot, the last ones not included.
    pub fn bounds(&self, slot: usize) -> Option<[Vec2; 2]> {
        let size = self.sizes[slot];
        let tiles: Vec<_> = self.slots[slot].existing().collect();
        let of_tile = |(number, tile): (usize, &Tile)| {
            let area = area_of(size, number);
            let painted = tile.iter().enumerate().filter(|(_, pixel)| pixel[3] > 0);
            let texels = painted.map(|(i, _)| glam::UVec2::new(area.x + i as u32 % TILE, area.y + i as u32 / TILE));
            texels.fold((glam::UVec2::MAX, glam::UVec2::ZERO), |(min, max), at| (min.min(at), max.max(at + 1)))
        };
        let bounds = tiles.into_par_iter().map(of_tile).reduce_with(|a, b| (a.0.min(b.0), a.1.max(b.1)))?;
        Some([bounds.0.as_vec2(), bounds.1.as_vec2()])
    }

    /// Where the paint is on some triangles of the surface. A texel that several of them show is only at one of its places:
    /// the one with the lowest `rank` (of the place and the triangle's normal). Also tells whether there were any such.
    pub fn on_surface(
        &self,
        surface: &Surface,
        triangles: &[usize],
        rank: impl Fn(Vec3, Vec3) -> f32 + Sync,
    ) -> (Vec<Texel>, bool) {
        let found = by_tile(
            surface,
            triangles,
            Ball::EVERYTHING,
            |(slot, tile)| self.slots[slot].get(tile).is_some(),
            |pieces| {
                let (slot, number) = pieces[0].tile;
                let paint = self.slots[slot].get(number)?;
                let mut best: Vec<Option<(f32, Texel)>> = vec![None; TILE_PIXELS];
                let mut is_shared = false;
                for piece in pieces {
                    let normal = surface.normal(piece.triangle);
                    visit(surface, piece, Ball::EVERYTHING, |index, _, place| {
                        if paint[index][3] == 0 {
                            return;
                        }
                        let rank = rank(place, normal);
                        if let Some((other, texel)) = best[index] {
                            // more than the rounding along the edge between two triangles
                            is_shared |= texel.place.distance(place) > surface.triangles[piece.triangle].texel * 2.0;
                            if other <= rank {
                                return;
                            }
                        }
                        best[index] = Some((rank, Texel { place, triangle: piece.triangle }));
                    });
                }
                Some((best.into_iter().flatten().map(|(_, texel)| texel).collect::<Vec<_>>(), is_shared))
            },
        );
        let is_shared = found.iter().any(|(_, (_, is_shared))| *is_shared);
        (found.into_iter().flat_map(|(_, (texels, _))| texels).collect(), is_shared)
    }

    /// For each slot of a document the one here whose paint fits on it: that with the same texture, otherwise one that is
    /// laid out alike.
    fn places(&self, slots: &[Slot]) -> Vec<Option<usize>> {
        let is_alike = |own: usize, slot: &Slot| self.names[own].1 == slot.layout && self.sizes[own] == slot.size();
        let is_same = |own: usize, slot: &Slot| self.names[own].0 == slot.origin.key && is_alike(own, slot);
        let is_free = |own: usize| !slots.iter().any(|slot| is_same(own, slot));
        let all = 0..self.slots.len();
        let place = |slot: &Slot| {
            let same = all.clone().find(|&own| is_same(own, slot));
            same.or_else(|| all.clone().find(|&own| is_alike(own, slot) && is_free(own)))
        };
        slots.iter().map(place).collect()
    }

    /// How much of the paint a document has textures for.
    pub fn fit(&self, document: &Document) -> Fit {
        let places = self.places(document.slots());
        let (there, left): (Vec<_>, Vec<_>) =
            (0..self.slots.len()).filter(|&own| self.is_on(own)).partition(|own| places.contains(&Some(*own)));
        match (there.is_empty(), left.is_empty()) {
            (true, _) => Fit::Nothing,
            (_, true) => Fit::Everything,
            _ => Fit::Part,
        }
    }

    /// As a layer of its own over a document's slots.
    pub(crate) fn layer(&self, name: String, slots: &[Slot]) -> Layer {
        let new: Vec<_> = slots.iter().map(Slot::size).zip(self.places(slots)).collect();
        Layer {
            name,
            visible: true,
            opacity: self.opacity,
            blend: self.blend,
            effects: self.effects,
            finish: self.finish,
            mark: None,
            slots: on_slots(&self.slots, &new),
            object: None,
            under: None,
            patterned: None,
            grained: None,
            visible_before: None,
        }
    }

    /// The pixel of one of the versions; the texture repeats beyond its sides.
    fn pixel(&self, slot: usize, level: usize, x: i32, y: i32) -> Pixel {
        let size = self.sizes[slot];
        let [width, height] = size.map(|side| (side >> level).max(1));
        let (x, y) = (x.rem_euclid(width as i32) as u32, y.rem_euclid(height as i32) as u32);
        let side = TILE >> level;
        let number = (y / side * tiles_across(size[0]) + x / side) as usize;
        let Some(tile) = self.slots[slot].get(number) else { return [0; 4] };
        if level == 0 {
            return tile[(y % TILE * TILE + x % TILE) as usize];
        }
        let smaller = self.smaller[slot][number].get_or_init(|| {
            let mut image = (tile.to_vec(), [TILE; 2]);
            let halves = std::iter::from_fn(|| {
                image = halve(&image.0, image.1);
                Some(image.0.clone())
            });
            halves.take(Self::LAST_LEVEL).collect()
        });
        smaller[level - 1][(y % side * side + x % side) as usize]
    }

    /// In the last version a tile is one pixel.
    const LAST_LEVEL: usize = TILE.ilog2() as usize;

    /// The colour at a spot, as [`mixed`] gives it.
    fn colour(&self, spot: &Spot) -> (Pixel, f32) {
        let (slot, at) = spot.from;
        mixed(at / (1 << spot.level) as f32, |x, y| self.pixel(slot, spot.level, x, y))
    }
}

/// The colour at a place between pixels, mixed from the four around it, with an alpha from 0 to 1.
pub(crate) fn mixed(at: Vec2, pixel: impl Fn(i32, i32) -> Pixel) -> (Pixel, f32) {
    let mut sum = [0.0; 4];
    for ((x, y), share) in around(at) {
        let pixel = pixel(x, y);
        let alpha = f32::from(pixel[3]) * share;
        (0..3).for_each(|c| sum[c] += f32::from(pixel[c]) * alpha);
        sum[3] += alpha;
    }
    let [r, g, b] = [sum[0], sum[1], sum[2]].map(|c| (c / sum[3].max(f32::MIN_POSITIVE) + 0.5) as u8);
    ([r, g, b, 255], sum[3] / 255.0)
}

/// The four pixels around a place, and how much of each there is.
fn around(at: Vec2) -> [((i32, i32), f32); 4] {
    let at = ((at - 0.5) * PARTS_OF_A_TEXEL).round() / PARTS_OF_A_TEXEL;
    let (first, share) = (at.floor(), at - at.floor());
    let (x, y) = (first.x as i32, first.y as i32);
    [
        ((x, y), (1.0 - share.x) * (1.0 - share.y)),
        ((x + 1, y), share.x * (1.0 - share.y)),
        ((x, y + 1), (1.0 - share.x) * share.y),
        ((x + 1, y + 1), share.x * share.y),
    ]
}

/// Looks up where the texels of some triangles, within `radius` of `centre`, get their paint from.
///
/// `source`: for a place on the surface and the direction it faces, a slot and a place on its texture in texels, or `None`;
/// its number is as for [`crate::Source`]. `densities`: per slot, how many texels of the cut-out paint are as long as 1 is
/// here. `sides`: per slot; squares of this many texels get their paint from one place, which saves time while something is
/// dragged.
pub fn spots(
    surface: &Surface,
    triangles: &[usize],
    centre: Vec3,
    radius: f32,
    densities: &[f32],
    sides: &[usize],
    source: impl Fn(Vec3, Vec3, &mut usize) -> Option<(usize, Vec2)> + Sync,
) -> Spots {
    let ball = Ball { centre, radius };
    by_tile(
        surface,
        triangles,
        ball,
        |_| true,
        |pieces| {
            let side = sides[pieces[0].tile.0];
            let across = TILE as usize / side;
            // paint is often on a few tiles only, which would leave most of the processor idle
            let in_band = |band: usize| {
                let (mut out, mut hint) = (Vec::new(), 0);
                // parts that share a place on the texture cannot both have their way: the first one that finds something does
                let mut is_found = vec![false; TILE_PIXELS];
                // each with the piece that it was looked up for, as the next one does not lie in the same place
                let mut squares = vec![(usize::MAX, None); if side > 1 { across * across } else { 0 }];
                for (number, piece) in pieces.iter().enumerate() {
                    let triangle = &surface.triangles[piece.triangle];
                    visit(surface, piece, ball, |index, _, from_centre| {
                        let (x, y) = (index % TILE as usize, index / TILE as usize);
                        if y / BAND != band || is_found[index] {
                            return;
                        }
                        let mut look_up = || source(centre + from_centre, triangle.normal, &mut hint);
                        let from = match squares.get_mut(y / side * across + x / side) {
                            Some((of, from)) if *of == number => *from,
                            Some(square) => {
                                *square = (number, look_up());
                                square.1
                            }
                            None => look_up(),
                        };
                        if let Some(from) = from {
                            is_found[index] = true;
                            let ratio = (triangle.texel * densities[from.0]).max(1.0);
                            let level = (ratio.log2().round() as usize).min(Cutout::LAST_LEVEL);
                            out.push(Spot { index, from, level });
                        }
                    });
                }
                out
            };
            let out: Vec<_> = (0..TILE as usize / BAND).into_par_iter().flat_map_iter(in_band).collect();
            (!out.is_empty()).then_some(out)
        },
    )
}

/// Cut-out paint on its way to another place, on the layers it was taken from. What is shown is in the document at once; it
/// becomes a step to undo with [`Moving::finish`].
pub struct Moving {
    parts: Vec<Part>,
    /// Texts and pictures that somebody else moves along with the paint, as they were.
    along: Vec<(usize, Arc<Layer>)>,
    selection: Option<Arc<Selection>>,
}

/// The paint of one layer.
struct Part {
    layer: usize,
    /// As it was.
    original: Arc<Layer>,
    cutout: Arc<Cutout>,
    /// What stays behind in the tiles from which something was taken.
    rests: BTreeMap<(usize, usize), Option<Tile>>,
    /// The tiles that are not as they were.
    changed: BTreeSet<(usize, usize)>,
}

impl Moving {
    /// `cutouts`: what [`Cutout::take`] gives for these layers of the document as it is now; at least one. `along`: the
    /// layers of texts and pictures that are put back together with the paint.
    pub fn new(document: &Document, cutouts: Vec<(usize, Arc<Cutout>)>, along: &[usize]) -> Self {
        let selection = document.selection().cloned();
        let part = |(layer, cutout)| Part::new(document, layer, cutout, selection.as_deref());
        let parts = cutouts.into_iter().map(part).collect();
        let along = along.iter().map(|&layer| (layer, document.layers()[layer].clone())).collect();
        Self { parts, along, selection }
    }

    /// Takes the paint away from where it was on the slots that `is_lifted` names, and puts it down in the new place.
    pub fn place(&mut self, document: &mut Document, spots: &Spots, is_lifted: impl Fn(usize) -> bool + Sync) {
        self.parts.iter_mut().for_each(|part| part.place(document, spots, &is_lifted));
    }

    /// Everything is as it was, and the paint can be placed again.
    pub fn restore(&mut self, document: &mut Document) {
        self.parts.iter_mut().for_each(|part| part.restore(document));
        for (layer, original) in &self.along {
            document.put_back(*layer, original.clone());
        }
        document.commit(); // comes to nothing
    }

    /// Makes it one step to undo. The selection goes with the paint. The arguments are those of the last [`Self::place`].
    pub fn finish(self, document: &mut Document, spots: &Spots, is_lifted: impl Fn(usize) -> bool + Sync) {
        self.parts.iter().for_each(|part| part.drop_empty_tiles(document));
        if let Some(old) = &self.selection {
            let sizes = &self.parts[0].cutout.sizes;
            let moved = spots.par_iter().map(|(tile, spots)| {
                let mut mask = vec![0; TILE_PIXELS];
                for spot in spots {
                    let (slot, at) = spot.from;
                    let size = sizes[slot];
                    let amount = |((x, y), share): ((i32, i32), f32)| {
                        let texel = [x.rem_euclid(size[0] as i32) as u32, y.rem_euclid(size[1] as i32) as u32];
                        f32::from(old.amount(slot, texel)) * share
                    };
                    mask[spot.index] = (around(at).map(amount).iter().sum::<f32>() + 0.5) as u8;
                }
                (*tile, mask)
            });
            let moved = Selection::from_tiles(sizes, moved.collect::<Vec<_>>());
            let rest = old.without(is_lifted);
            document.change_selection(Selection::combined(Some(&rest), moved, crate::Combine::Add));
        }
        document.commit();
    }
}

impl Part {
    fn new(document: &Document, layer: usize, cutout: Arc<Cutout>, selection: Option<&Selection>) -> Self {
        let original = document.layers()[layer].clone();
        let rest = |(slot, number, tile): (usize, usize, &Tile)| {
            let mask = selection.map(|selection| selection.tile((slot, number)));
            let content = match mask {
                None => None,
                Some(None) => Some(tile.clone()),
                Some(Some(mask)) => {
                    let part = |(pixel, &amount): (&Pixel, &u8)| faded(*pixel, 1.0 - f32::from(amount) / 255.0);
                    Some(Arc::new(tile.iter().zip(mask).map(part).collect::<Vec<_>>())).filter(has_paint)
                }
            };
            ((slot, number), content)
        };
        let taken: Vec<_> =
            original.tiles().filter(|(slot, tile, _)| cutout.slots[*slot].get(*tile).is_some()).collect();
        let rests = taken.into_par_iter().map(rest).collect::<Vec<_>>().into_iter().collect();
        Self { layer, original, cutout, rests, changed: BTreeSet::new() }
    }

    fn place(&mut self, document: &mut Document, spots: &Spots, is_lifted: impl Fn(usize) -> bool + Sync) {
        let mut wanted: BTreeMap<(usize, usize), &[Spot]> =
            self.rests.keys().filter(|(slot, _)| is_lifted(*slot)).map(|&tile| (tile, [].as_slice())).collect();
        wanted.extend(spots.iter().map(|(tile, spots)| (*tile, spots.as_slice())));
        let content = |(&at, spots): (&(usize, usize), &&[Spot])| {
            let rest = self.rests.get(&at).filter(|_| is_lifted(at.0));
            let below = match rest {
                Some(rest) => rest.clone(),
                None => self.original.slots[at.0].get(at.1).cloned(),
            };
            if spots.is_empty() {
                return (at, below);
            }
            let mut pixels = below.map_or_else(|| vec![[0; 4]; TILE_PIXELS], |tile| tile.to_vec());
            for spot in *spots {
                let (colour, alpha) = self.cutout.colour(spot);
                pixels[spot.index] = over(pixels[spot.index], colour, alpha);
            }
            (at, Some(Arc::new(pixels)))
        };
        let contents: Vec<_> = wanted.par_iter().map(content).collect();
        let now: BTreeSet<_> = wanted.keys().copied().collect();
        self.put_back(document, |tile| !now.contains(tile));
        for ((slot, tile), content) in contents {
            document.replace_tile(self.layer, slot, tile, content);
        }
        // outline and shadow come back once it is put down
        document.show_under(self.layer, None);
        self.changed = now;
    }

    fn put_back(&mut self, document: &mut Document, wanted: impl Fn(&(usize, usize)) -> bool) {
        for &(slot, tile) in self.changed.iter().filter(|tile| wanted(tile)) {
            document.replace_tile(self.layer, slot, tile, self.original.slots[slot].get(tile).cloned());
        }
    }

    fn restore(&mut self, document: &mut Document) {
        self.put_back(document, |_| true);
        document.show_under(self.layer, self.original.under.clone());
        self.changed.clear();
    }

    fn drop_empty_tiles(&self, document: &mut Document) {
        for &(slot, tile) in &self.changed {
            let content = document.layers()[self.layer].slots[slot].get(tile);
            if content.is_some_and(|pixels| !has_paint(pixels)) {
                document.replace_tile(self.layer, slot, tile, None);
            }
        }
    }
}

pub(crate) fn faded(pixel: Pixel, share: f32) -> Pixel {
    match (f32::from(pixel[3]) * share + 0.5) as u8 {
        0 => [0; 4],
        alpha => [pixel[0], pixel[1], pixel[2], alpha],
    }
}

pub(crate) fn has_paint(tile: &Tile) -> bool {
    tile.iter().any(|pixel| pixel[3] > 0)
}

#[cfg(test)]
mod tests {
    use glam::Affine2;

    use super::*;
    use crate::Outline;
    use crate::surface::Triangle;

    const GREY: Pixel = [100, 100, 100, 255];
    const SIZES: [[u32; 2]; 2] = [[512, 512], [1024, 512]];
    const LEFT: usize = 0;

    /// An F of 40 x 60 texels, which looks like itself in one position only, with its top left corner at (150, 170), and
    /// some paint further down that stays.
    fn document() -> Document {
        let slot = |size: [u32; 2]| Slot::new("camo".into(), size, vec![GREY; (size[0] * size[1]) as usize]).unwrap();
        let mut document = Document::new(SIZES.map(slot).to_vec());
        let mut tile = vec![[0; 4]; TILE_PIXELS];
        for (x, y) in (0..40).flat_map(|x| (0..60).map(move |y| (x, y))) {
            if x < 12 || y < 12 || (24..36).contains(&y) && x < 28 {
                tile[(y + 170) * 256 + x + 150] = [200, x as u8 * 5, y as u8 * 4, 255];
            }
        }
        (0..256).for_each(|x| tile[250 * 256 + x] = [9, 9, 9, 255]);
        document.replace_tile(0, LEFT, 0, Some(tile.into()));
        document.commit();
        document
    }

    #[test]
    fn it_is_known_how_much_paint_has_a_place() {
        let document = document();
        let cutouts = [(0, Arc::new(Cutout::take(&document, 0).unwrap()))];
        let textures = Surface::flat(&SIZES);
        // everything above a row stays where it is, and the rest has no place
        let held = |row: f32| {
            let source = |place: Vec3, _: Vec3, _: &mut usize| (place.y < row).then_some((LEFT, place.truncate()));
            let spots = spots(&textures, &[0, 1], Vec3::new(128.0, 128.0, 0.0), 300.0, &[1.0; 2], &[1; 2], source);
            Squares::new(&cutouts, Squares::side(&spots, &[1; 2]), None).held(&spots)
        };
        assert_eq!((held(512.0), held(0.0)), (1.0, 0.0));
        // of 1536 texels 256 are in the line at the bottom
        let above = held(240.0);
        assert!((0.75..0.9).contains(&above), "{above}");
    }

    #[test]
    fn a_fine_texture_does_not_make_a_coarse_one_rough() {
        let textures = Surface::flat(&SIZES);
        let source = |place: Vec3, _: Vec3, _: &mut usize| Some((LEFT, place.truncate()));
        let places = |sides: &[usize]| {
            let spots = spots(&textures, &[0, 1, 2, 3], Vec3::ZERO, 200.0, &[1.0; 2], sides, source);
            let count = |slot: usize| {
                let all = spots.iter().filter(|((other, _), _)| *other == slot).flat_map(|(_, spots)| spots);
                let all: Vec<_> = all.map(|spot| spot.from.1.to_array().map(f32::to_bits)).collect();
                (all.len(), all.into_iter().collect::<BTreeSet<_>>().len())
            };
            ([0, 1].map(count), Squares::side(&spots, sides))
        };
        let ([coarse, fine], side) = places(&[1, 8]);
        assert_eq!((coarse.0, side), (coarse.1, 16));
        assert!(fine.0 == coarse.0 && (fine.0 / 64..fine.0 / 40).contains(&fine.1), "{fine:?}");
        // where each was looked up, small squares tell how much finds a place
        assert_eq!(places(&[1, 1]).1, 8);
    }

    #[test]
    fn paint_on_another_texture_is_not_lost_when_one_is_moved() {
        let mut document = document();
        document.replace_tile(0, 1, 0, Some(vec![[9, 9, 9, 255]; TILE_PIXELS].into()));
        document.commit();
        let cutouts = [(0, Arc::new(Cutout::take(&document, 0).unwrap()))];
        let source = |place: Vec3, _: Vec3, _: &mut usize| Some((LEFT, place.truncate()));
        let spots =
            spots(&Surface::flat(&SIZES), &[0, 1], Vec3::new(128.0, 128.0, 0.0), 300.0, &[1.0; 2], &[1; 2], source);
        let held = |source| Squares::new(&cutouts, Squares::side(&spots, &[1; 2]), source).held(&spots);
        assert_eq!(held(Some(LEFT)), 1.0);
        assert!(held(None) < 0.1);
    }

    fn select(document: &mut Document, [left, top, right, bottom]: [f32; 4]) {
        let points = [[left, top], [right, top], [right, bottom], [left, bottom]].map(Vec2::from);
        let (textures, outline) = (Surface::flat(&SIZES), Outline::new(&points).unwrap());
        let seen_at = |place: Vec3| Some(place.truncate());
        document.select(Selection::outlined(&textures, &[0, 1], &outline, seen_at, |_, _| true));
    }

    /// Moves what is selected on the first texture: `way` takes a texel to its new place, on the texture of `to`.
    fn transform(document: &mut Document, to: usize, way: Affine2) {
        let cutout = Arc::new(Cutout::take(document, 0).unwrap());
        let [min, max] = cutout.bounds(LEFT).unwrap();
        let (back, middle) = (way.inverse(), way.transform_point2((min + max) / 2.0));
        let scale = way.matrix2.determinant().abs().sqrt();
        let source = |place: Vec3, _: Vec3, _: &mut usize| {
            let from = back.transform_point2(place.truncate());
            (from.cmpge(min - 1.0).all() && from.cmple(max + 1.0).all()).then_some((LEFT, from))
        };
        let (centre, radius) = (middle.extend(0.0), (min.distance(max) / 2.0 + 2.0) * scale);
        let textures = Surface::flat(&SIZES);
        let spots = spots(&textures, &[2 * to, 2 * to + 1], centre, radius, &[1.0 / scale; 2], &[1; 2], source);
        let mut moving = Moving::new(document, vec![(0, cutout)], &[]);
        moving.place(document, &spots, |slot| slot == LEFT);
        moving.finish(document, &spots, |slot| slot == LEFT);
    }

    /// Turns, scales and flips about a whole texel, and then moves.
    fn way(turn: f32, scale: Vec2, offset: [f32; 2]) -> Affine2 {
        let middle = Vec2::new(170.0, 200.0);
        Affine2::from_translation(middle + Vec2::from(offset))
            * Affine2::from_scale_angle_translation(scale, turn, Vec2::ZERO)
            * Affine2::from_translation(-middle)
    }

    const F: [f32; 4] = [140.0, 165.0, 200.0, 240.0];
    const QUARTER: f32 = std::f32::consts::FRAC_PI_2;

    #[test]
    fn a_move_by_whole_texels_changes_no_colour_and_is_one_step() {
        let mut document = document();
        let before = document.flatten(LEFT);
        select(&mut document, F);
        transform(&mut document, LEFT, way(0.0, Vec2::ONE, [200.0, 100.0]));
        let after = document.flatten(LEFT);
        for (x, y) in (0..512).flat_map(|x| (0..512).map(move |y| (x, y))) {
            let is_in = |left: usize, top: usize| (left..left + 60).contains(&x) && (top..top + 75).contains(&y);
            let expected = match (is_in(340, 265), is_in(140, 165)) {
                (true, _) => before[(y - 100) * 512 + x - 200],
                (_, true) => GREY,
                _ => before[y * 512 + x],
            };
            assert_eq!(after[y * 512 + x], expected, "{x}, {y}");
        }
        // the selection went with it
        let selection = document.selection().unwrap();
        assert_eq!((selection.amount(LEFT, [160, 180]), selection.amount(LEFT, [360, 280])), (0, 255));
        document.undo();
        assert_eq!(document.selection().unwrap().amount(LEFT, [160, 180]), 255);
        assert!(document.flatten(LEFT) == before);
        document.redo();
        assert!(document.flatten(LEFT) == after);
    }

    #[test]
    fn quarter_turns_and_flips_come_back_without_a_loss() {
        let mut document = document();
        let before = document.flatten(LEFT);
        select(&mut document, F);
        transform(&mut document, LEFT, way(QUARTER, Vec2::ONE, [0.0, 0.0]));
        // the F's top left corner, 20 to the left of the middle and 30 above it, is at the top right
        assert_eq!(document.colour_at(LEFT, [170 + 29, 200 - 20]), before[170 * 512 + 150]);
        assert!(document.flatten(LEFT) != before);
        (0..3).for_each(|_| transform(&mut document, LEFT, way(QUARTER, Vec2::ONE, [0.0, 0.0])));
        assert!(document.flatten(LEFT) == before);
        for flip in [Vec2::new(-1.0, 1.0), Vec2::new(1.0, -1.0)] {
            transform(&mut document, LEFT, way(0.0, flip, [0.0, 0.0]));
            assert!(document.flatten(LEFT) != before);
            transform(&mut document, LEFT, way(0.0, flip, [0.0, 0.0]));
            assert!(document.flatten(LEFT) == before);
        }
    }

    #[test]
    fn turning_and_scaling_there_and_back_gives_much_the_same() {
        let mut document = document();
        let before = document.flatten(LEFT);
        select(&mut document, F);
        transform(&mut document, LEFT, way(0.5, Vec2::splat(2.0), [60.0, 0.0]));
        let there = Affine2::from_translation(Vec2::new(-60.0, 0.0));
        // the middle of the turn has moved too
        let back = way(-0.5, Vec2::splat(0.5), [0.0, 0.0]) * there;
        transform(&mut document, LEFT, back);
        let after = document.flatten(LEFT);
        // well inside the strokes of the F, and outside it
        for (x, y) in [(155, 175), (185, 176), (155, 225), (165, 200), (180, 215), (145, 200)] {
            let (a, b) = (before[y * 512 + x], after[y * 512 + x]);
            assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 6), "{x}, {y}: {a:?}, then {b:?}");
        }
    }

    #[test]
    fn shrunk_paint_is_an_average() {
        let mut document = document();
        let tile = (0..TILE_PIXELS).map(|i| if i % 2 == 0 { [255, 255, 255, 255] } else { [0, 0, 0, 255] });
        document.replace_tile(0, LEFT, 0, Some(tile.collect::<Vec<_>>().into()));
        document.commit();
        select(&mut document, [0.0, 0.0, 256.0, 256.0]);
        transform(&mut document, LEFT, Affine2::from_scale(Vec2::splat(0.25)));
        // half of the light of white, not half of its value; single texels would be black or white
        assert_eq!(document.colour_at(LEFT, [30, 30]), [188, 188, 188, 255]);
        assert_eq!(document.colour_at(LEFT, [70, 70]), GREY);
    }

    /// Two panels of 1 m beside each other, facing +z. The left one is on slot 0, upright, 256 texels a metre; the right one on
    /// slot 1, a quarter turn round, 128 texels a metre.
    fn panels() -> Surface {
        let corners =
            |left: f32| [[0.0, 0.5], [1.0, 0.5], [1.0, -0.5], [0.0, -0.5]].map(|[x, y]| Vec3::new(left + x, y, 0.0));
        let upright = [[0.25, 0.25], [0.75, 0.25], [0.75, 0.75], [0.25, 0.75]];
        let turned = [[0.375, 0.25], [0.375, 0.5], [0.25, 0.5], [0.25, 0.25]];
        let triangles =
            [(0, corners(-1.0), upright), (1, corners(0.0), turned)].into_iter().flat_map(|(slot, c, uvs)| {
                [[0, 2, 1], [0, 3, 2]].map(|t| Triangle {
                    slot,
                    uvs: t.map(|i| uvs[i].into()),
                    corners: t.map(|i| c[i]),
                })
            });
        Surface::new(&SIZES, triangles.collect())
    }

    #[test]
    fn a_patch_moves_to_a_panel_on_another_slot_that_lies_differently() {
        let (surface, mut document) = (panels(), document());
        let before = document.flatten(LEFT);
        select(&mut document, F);
        let cutout = Arc::new(Cutout::take(&document, 0).unwrap());
        let (texels, is_shared) = cutout.on_surface(&surface, &[0, 1, 2, 3], |_, _| 0.0);
        assert!(!is_shared && texels.iter().all(|texel| texel.place.x < 0.0));
        // one metre to the right on the surface
        let source = |place: Vec3, normal: Vec3, _: &mut usize| {
            assert_eq!(normal, Vec3::Z);
            let from = place - Vec3::X;
            (from.x < 0.0).then(|| (LEFT, Vec2::new(from.x + 1.0, 0.5 - from.y) * 256.0 + 128.0))
        };
        let spots = spots(&surface, &[0, 1, 2, 3], Vec3::new(0.5, 0.0, 0.0), 0.6, &[256.0; 2], &[1; 2], source);
        let mut moving = Moving::new(&document, vec![(0, cutout)], &[]);
        moving.place(&mut document, &spots, |_| true);
        moving.finish(&mut document, &spots, |_| true);

        // texel (128 + a, 128 + b) of the left panel is now at (384 - b / 2, 128 + a / 2) of the other texture
        let there = |[x, y]: [u32; 2]| document.colour_at(1, [384 - (y - 128) / 2 - 1, 128 + (x - 128) / 2]);
        for texel in [[156, 176], [180, 176], [156, 222], [166, 200], [180, 216], [145, 200]] {
            let (a, b) = (before[(texel[1] * 512 + texel[0]) as usize], there(texel));
            assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 5), "{texel:?}: {a:?}, then {b:?}");
        }
        assert_eq!(document.colour_at(LEFT, [156, 176]), GREY);
        assert_eq!(document.colour_at(LEFT, [156, 250]), [9, 9, 9, 255], "it was not selected");
        let selection = document.selection().unwrap();
        assert!(!selection.is_on(LEFT) && selection.amount(1, [384 - 24 - 1, 128 + 14]) == 255);
        document.undo();
        assert!(
            document.flatten(LEFT) == before && !document.is_painted(1) && document.selection().unwrap().is_on(LEFT)
        );
    }

    #[test]
    fn paint_that_is_put_back_leaves_no_trace() {
        let mut document = document();
        select(&mut document, F);
        let (before, version) = (document.flatten(LEFT), document.version());
        let cutout = Arc::new(Cutout::take(&document, 0).unwrap());
        let mut moving = Moving::new(&document, vec![(0, cutout)], &[]);
        let source = |place: Vec3, _: Vec3, _: &mut usize| Some((LEFT, place.truncate()));
        let spots =
            spots(&Surface::flat(&SIZES), &[2, 3], Vec3::new(170.0, 200.0, 0.0), 80.0, &[1.0; 2], &[1; 2], source);
        moving.place(&mut document, &spots, |_| true);
        assert!(document.flatten(LEFT) != before && document.is_painted(1) && !document.is_settled());
        moving.restore(&mut document);
        assert!(document.flatten(LEFT) == before && !document.is_painted(1));
        assert!(document.is_settled() && document.version() == version);
    }

    #[test]
    fn paint_of_several_layers_moves_in_one_step() {
        let mut document = document();
        document.duplicate_layer();
        document.change_layer(1, |layer| layer.opacity = 0.5);
        document.commit();
        document.choose_too(0);
        select(&mut document, F);
        let before = document.flatten(LEFT);
        let cutouts = |document: &Document| {
            document
                .chosen()
                .into_iter()
                .map(|layer| (layer, Arc::new(Cutout::take(document, layer).unwrap())))
                .collect()
        };
        let source = |place: Vec3, _: Vec3, _: &mut usize| {
            let from = place.truncate() - Vec2::new(200.0, 100.0);
            (from.cmpge(Vec2::ZERO).all()).then_some((LEFT, from))
        };
        let spots =
            spots(&Surface::flat(&SIZES), &[0, 1], Vec3::new(370.0, 300.0, 0.0), 80.0, &[1.0; 2], &[1; 2], source);
        let mut moving = Moving::new(&document, cutouts(&document), &[]);
        moving.place(&mut document, &spots, |slot| slot == LEFT);
        moving.restore(&mut document);
        assert!(document.is_settled() && document.flatten(LEFT) == before);
        moving.place(&mut document, &spots, |slot| slot == LEFT);
        moving.finish(&mut document, &spots, |slot| slot == LEFT);
        for layer in document.layers() {
            assert!(layer.is_painted_at(LEFT, [355, 275]) && !layer.is_painted_at(LEFT, [155, 175]));
            assert!(layer.is_painted_at(LEFT, [155, 250]), "it was not selected");
        }
        assert_eq!(document.selection().unwrap().amount(LEFT, [360, 280]), 255);
        document.undo();
        assert!(document.flatten(LEFT) == before);

        // copied, they come to lie on layers of their own
        let copies: Vec<_> = (0..2).map(|layer| Cutout::take(&document, layer).unwrap()).collect();
        document.select_layer(1);
        document.paste(&copies);
        assert_eq!((document.chosen(), document.active(), document.layers().len()), (vec![2, 3], 3, 4));
        assert_eq!([2, 3].map(|layer| document.layers()[layer].opacity), [1.0, 0.5]);
        document.undo();
        assert_eq!((document.layers().len(), document.chosen()), (2, vec![1]));
    }

    #[test]
    fn a_cut_out_goes_to_another_document_where_the_textures_fit() {
        let slot = |key: &str, layout: &str, side: u32| {
            let mut slot = Slot::new(key.into(), [side; 2], vec![GREY; (side * side) as usize]).unwrap();
            slot.layout = layout.into();
            slot
        };
        let red = [200, 0, 0, 255];
        let mut from = Document::new(vec![slot("green cab", "cab", 256), slot("green box", "box", 512)]);
        for number in 0..2 {
            from.replace_tile(0, number, 0, Some(Arc::new(vec![red; TILE_PIXELS])));
        }
        from.commit();
        let cutout = Cutout::take(&from, 0).unwrap();
        assert_eq!(cutout.fit(&from), Fit::Everything);
        let pasted = |slots: Vec<Slot>| {
            let mut to = Document::new(slots);
            let fit = cutout.fit(&to);
            to.paste([&cutout]);
            (fit, (0..to.slots().len()).map(|slot| to.is_painted(slot)).collect::<Vec<_>>())
        };
        let sand = || vec![slot("sand box", "box", 512), slot("sand cab", "cab", 256)];
        assert_eq!(pasted(sand()), (Fit::Everything, vec![true, true]), "another colour, in another order");
        let other_size = vec![slot("sand box", "box", 256), slot("sand cab", "cab", 256)];
        assert_eq!(pasted(other_size), (Fit::Part, vec![false, true]));
        let both = vec![slot("sand cab", "cab", 256), slot("green cab", "cab", 256)];
        assert_eq!(pasted(both), (Fit::Part, vec![false, true]), "its own texture comes first");
        assert_eq!(pasted(vec![slot("door", "door", 256)]), (Fit::Nothing, vec![false]));
    }

    #[test]
    fn a_cut_out_is_pasted_on_a_layer_of_its_own() {
        let mut document = document();
        document.change_layer(0, |layer| layer.opacity = 0.5);
        document.commit();
        select(&mut document, F);
        let before = document.flatten(LEFT);
        let cutout = Cutout::take(&document, 0).unwrap();
        document.paste([&cutout]);
        assert_eq!((document.active(), document.layers()[1].name.as_str()), (1, "Layer 2"));
        assert!(document.selection().is_none() && document.layers()[1].opacity == 0.5);
        document.change_layer(0, |layer| layer.visible = false);
        assert_eq!(document.colour_at(LEFT, [155, 175]), before[175 * 512 + 155]);
        assert_eq!(document.colour_at(LEFT, [155, 250]), GREY, "only what was selected");
        document.undo();
        document.undo();
        assert!(document.flatten(LEFT) == before && document.layers().len() == 1 && document.selection().is_some());

        select(&mut document, [300.0, 300.0, 400.0, 400.0]);
        assert!(Cutout::take(&document, 0).is_none(), "there is no paint");
        document.select(None);
        assert_eq!(
            Cutout::take(&document, 0).unwrap().bounds(LEFT),
            Some([Vec2::new(0.0, 170.0), Vec2::new(256.0, 251.0)])
        );
        assert!(document.selection().is_none());
    }

    #[test]
    fn half_selected_paint_is_taken_by_half() {
        let mut document = document();
        select(&mut document, [150.5, 160.0, 160.0, 240.0]);
        let cutout = Arc::new(Cutout::take(&document, 0).unwrap());
        assert_eq!([150, 151].map(|x| cutout.pixel(LEFT, 0, x, 175)[3]), [127, 255]);
        let mut moving = Moving::new(&document, vec![(0, cutout)], &[]);
        moving.place(&mut document, &Vec::new(), |_| true);
        assert_eq!([149, 150, 151, 160].map(|x| document.colour_at(LEFT, [x, 175])[0]), [100, 150, 100, 200]);
        moving.restore(&mut document);
    }

    #[test]
    fn of_several_parts_with_the_same_paint_the_nearest_counts() {
        // the left panel once more, 3 m further back
        let mut triangles: Vec<Triangle> = Vec::new();
        for z in [0.0, -3.0] {
            let c = [[-1.0, 0.5], [0.0, 0.5], [0.0, -0.5], [-1.0, -0.5]].map(|[x, y]| Vec3::new(x, y, z));
            let uvs = [[0.25, 0.25], [0.75, 0.25], [0.75, 0.75], [0.25, 0.75]];
            let half = |t: [usize; 3]| Triangle { slot: 0, uvs: t.map(|i| uvs[i].into()), corners: t.map(|i| c[i]) };
            triangles.extend([half([0, 2, 1]), half([0, 3, 2])]);
        }
        let surface = Surface::new(&SIZES, triangles);
        let mut document = document();
        select(&mut document, F);
        let cutout = Cutout::take(&document, 0).unwrap();
        for (eye, z) in [(Vec3::Z * 5.0, 0.0), (Vec3::Z * -8.0, -3.0)] {
            let (texels, is_shared) = cutout.on_surface(&surface, &[0, 1, 2, 3], |place, _| place.distance(eye));
            assert!(is_shared && texels.iter().all(|texel| texel.place.z == z));
            assert_eq!(texels.len(), 12 * 60 + 28 * 12 + 16 * 12);
        }
    }
}

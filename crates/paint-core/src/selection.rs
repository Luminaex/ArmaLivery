//! What tools may change: one mask over the textures of all slots.

use std::sync::Arc;

use glam::Vec2;
use rayon::prelude::*;

use crate::document::Document;
use crate::fill::{Reach, Texel, everywhere_similar, region};
use crate::placed::{Lie, Rendered};
use crate::sheet::PictureMask;
use crate::surface::Surface;
use crate::texels::{Ball, by_tile, visit};
use crate::tiles::{TILE, TILE_PIXELS, area_of, tile_count, tiles_across};

/// A tile's texels from 0 (not selected) to 255, in rows of [`TILE`]. Shared until it is changed.
type MaskTile = Arc<Vec<u8>>;

/// How much of each texel is selected. Something is, always: a document without a selection has none of these.
#[derive(Clone)]
pub struct Selection {
    slots: Vec<Mask>,
    /// Where it was made on a placed picture: how that lies, and what is selected of it. The texels only show that.
    on_picture: Option<(Lie, PictureMask)>,
}

#[derive(Clone)]
struct Mask {
    size: [u32; 2],
    /// A tile that is missing is not selected at all.
    tiles: Vec<Option<MaskTile>>,
}

/// What becomes of the old selection when something is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combine {
    Replace,
    Add,
    Subtract,
}

/// A closed line on a view. Where it crosses itself, every second area is inside.
pub struct Outline {
    min: Vec2,
    max: Vec2,
    /// The sides that touch each of some equally high rows, from the top: a point only has to be compared with those.
    rows: Vec<Vec<[Vec2; 2]>>,
}

impl Outline {
    const ROWS: usize = 256;

    /// `None` when the points enclose nothing.
    pub fn new(points: &[Vec2]) -> Option<Self> {
        let min = points.iter().copied().reduce(Vec2::min)?;
        let max = points.iter().copied().reduce(Vec2::max)?;
        if min.x == max.x || min.y == max.y {
            return None;
        }
        let mut out = Self { min, max, rows: vec![Vec::new(); Self::ROWS] };
        for (index, &from) in points.iter().enumerate() {
            let to = points[(index + 1) % points.len()];
            for row in out.row(from.y.min(to.y))..=out.row(from.y.max(to.y)) {
                out.rows[row].push([from, to]);
            }
        }
        Some(out)
    }

    fn row(&self, y: f32) -> usize {
        ((y - self.min.y) / (self.max.y - self.min.y) * Self::ROWS as f32).clamp(0.0, Self::ROWS as f32 - 1.0) as usize
    }

    fn contains(&self, at: Vec2) -> bool {
        self.is_near(at, 0.0)
            && self.rows[self.row(at.y)].iter().fold(false, |inside, [from, to]| {
                let crosses = (from.y > at.y) != (to.y > at.y)
                    && at.x < from.x + (at.y - from.y) / (to.y - from.y) * (to.x - from.x);
                inside != crosses
            })
    }

    fn is_near(&self, at: Vec2, distance: f32) -> bool {
        at.cmpge(self.min - distance).all() && at.cmple(self.max + distance).all()
    }
}

impl Selection {
    /// What an outline on a view encloses. `triangles`: those of the surface that may be selected. `seen_at`: where the
    /// view shows a place of the surface. `is_seen`: whether nothing is in front of a place on a triangle.
    ///
    /// Returns `None`, as the other ways to select do, when that is nothing.
    pub fn outlined(
        surface: &Surface,
        triangles: &[usize],
        outline: &Outline,
        seen_at: impl Fn(glam::Vec3) -> Option<Vec2> + Sync,
        is_seen: impl Fn(usize, glam::Vec3) -> bool + Sync,
    ) -> Option<Self> {
        /// Of a texel, for smooth edges: these parts of it are looked at.
        const PARTS: [Vec2; 4] =
            [Vec2::new(-0.25, -0.25), Vec2::new(0.25, -0.25), Vec2::new(-0.25, 0.25), Vec2::new(0.25, 0.25)];
        let is_near = |&number: &usize| {
            let [Some(a), Some(b), Some(c)] = surface.triangles[number].corners.map(&seen_at) else { return true };
            let (min, max) = (a.min(b).min(c), a.max(b).max(c));
            const SMOOTH_EDGE: f32 = 2.0;
            max.cmpge(outline.min - SMOOTH_EDGE).all() && min.cmple(outline.max + SMOOTH_EDGE).all()
        };
        let near: Vec<usize> = triangles.par_iter().copied().filter(is_near).collect();
        let tiles = by_tile(
            surface,
            &near,
            Ball::EVERYTHING,
            |_| true,
            |pieces| {
                let mut mask = Vec::new();
                for piece in pieces {
                    let steps = surface.triangles[piece.triangle].steps.unwrap_or_default();
                    // the texels of a triangle have much the same size on the view
                    let mut size = None;
                    visit(surface, piece, Ball::EVERYTHING, |index, _, place| {
                        let Some(middle) = seen_at(place) else { return };
                        let part_at = |part: Vec2| seen_at(place + steps[0] * part.x + steps[1] * part.y);
                        let size = *size.get_or_insert_with(|| {
                            PARTS
                                .iter()
                                .filter_map(|&part| part_at(part * 4.0))
                                .map(|at| at.distance(middle))
                                .sum::<f32>()
                        });
                        if !outline.is_near(middle, size) {
                            return;
                        }
                        let inside =
                            PARTS.iter().filter(|&&p| part_at(p).is_some_and(|at| outline.contains(at))).count();
                        let amount = (inside * 255 / PARTS.len()) as u8;
                        if amount > 0
                            && mask.get(index).is_none_or(|&other| other < amount)
                            && is_seen(piece.triangle, place)
                        {
                            mask.resize(TILE_PIXELS, 0);
                            mask[index] = amount;
                        }
                    });
                }
                (!mask.is_empty()).then_some(mask)
            },
        );
        Self::from_tiles(&surface.sizes, tiles)
    }

    /// The UV islands of some triangles, or with [`Reach::Similar`] the parts of them that hang together and have much
    /// the same colour. As for [`crate::fill`].
    pub fn around(
        document: &Document,
        surface: &Surface,
        triangles: &[usize],
        texel: [u32; 2],
        shown: impl Fn(usize) -> bool,
        reach: Reach,
    ) -> Option<Self> {
        let map = region(document, surface, triangles, texel, shown, reach)?;
        Self::from_maps(&surface.sizes, vec![(surface.triangles[triangles[0]].slot, map)])
    }

    /// Some triangles, with the gutter that belongs to them. Those without a texel of their own have nothing to select.
    pub fn of_triangles(surface: &Surface, triangles: &[usize]) -> Option<Self> {
        let tiles = by_tile(
            surface,
            triangles,
            Ball::EVERYTHING,
            |_| true,
            |pieces| {
                let mut mask = vec![0; TILE_PIXELS];
                pieces
                    .iter()
                    .for_each(|piece| visit(surface, piece, Ball::EVERYTHING, |index, _, _| mask[index] = 255));
                Some(mask)
            },
        );
        Self::from_tiles(&surface.sizes, tiles)
    }

    /// Whether more than half of the other one is in this one.
    pub fn has_most_of(&self, other: &Self) -> bool {
        let (mut both, mut all) = (0, 0);
        for (slot, mask) in other.slots.iter().enumerate() {
            for (number, tile) in
                mask.tiles.iter().enumerate().filter_map(|(number, tile)| Some((number, tile.as_ref()?)))
            {
                let own = self.tile((slot, number));
                all += tile.iter().map(|&amount| u64::from(amount)).sum::<u64>();
                both += own.map_or(0, |own| own.iter().zip(&**tile).map(|(&a, &b)| u64::from(a.min(b))).sum());
            }
        }
        both * 2 > all
    }

    /// Everything on the shown triangles, in every slot, that has much the same colour as one sees at a texel.
    /// `tolerance`: as in [`Reach::Similar`].
    pub fn similar_everywhere(
        document: &Document,
        surface: &Surface,
        (slot, texel): (usize, [u32; 2]),
        tolerance: f32,
        shown: impl Fn(usize) -> bool,
    ) -> Option<Self> {
        let colour = document.colour_at(slot, texel);
        let slots = 0..surface.sizes.len();
        let maps = slots.map(|slot| (slot, everywhere_similar(document, surface, slot, colour, tolerance, &shown)));
        Self::from_maps(&surface.sizes, maps)
    }

    fn from_maps(sizes: &[[u32; 2]], maps: impl IntoIterator<Item = (usize, Vec<Texel>)>) -> Option<Self> {
        let tiles = maps.into_iter().flat_map(|(slot, map)| {
            let size = sizes[slot];
            let tile = |number: usize| {
                let area = area_of(size, number);
                let mut mask = vec![0; TILE_PIXELS];
                for y in 0..area.height {
                    let row = &map[((area.y + y) * size[0] + area.x) as usize..][..area.width as usize];
                    for (out, texel) in mask[(y * TILE) as usize..].iter_mut().zip(row) {
                        *out = if *texel == Texel::Filled { 255 } else { 0 };
                    }
                }
                Some(((slot, number), mask))
            };
            (0..tile_count(size)).into_par_iter().filter_map(tile).collect::<Vec<_>>()
        });
        Self::from_tiles(sizes, tiles)
    }

    pub(crate) fn from_tiles(
        sizes: &[[u32; 2]],
        tiles: impl IntoIterator<Item = ((usize, usize), Vec<u8>)>,
    ) -> Option<Self> {
        let empty = |&size| Mask { size, tiles: vec![None; tile_count(size)] };
        let mut out = Self { slots: sizes.iter().map(empty).collect(), on_picture: None };
        for ((slot, tile), mask) in tiles {
            out.slots[slot].tiles[tile] = Some(mask).filter(|mask| is_any(mask)).map(Arc::new);
        }
        out.if_any()
    }

    fn if_any(self) -> Option<Self> {
        self.slots.iter().any(|mask| mask.tiles.iter().any(Option::is_some)).then_some(self)
    }

    /// What is selected of a picture that lies there. `rendered`: what of [`PictureMask::image`] is on the textures.
    pub fn of_picture(sizes: &[[u32; 2]], lie: Lie, mask: PictureMask, rendered: Rendered) -> Option<Self> {
        let amounts = |tile: &[crate::Pixel]| tile.iter().map(|pixel| pixel[3]).collect();
        let tiles = rendered.tiles.into_iter().map(|(at, tile)| (at, amounts(&tile)));
        Self::from_tiles(sizes, tiles).map(|selection| selection.with_mask(lie, mask))
    }

    /// The same, made on a picture that lies there.
    pub fn with_mask(self, lie: Lie, mask: PictureMask) -> Self {
        Self { on_picture: Some((lie, mask)), ..self }
    }

    /// What is selected of a picture that lies there, if it was selected on that.
    pub fn mask_on(&self, lie: &Lie) -> Option<&PictureMask> {
        self.on_picture.as_ref().filter(|(on, _)| on == lie).map(|(_, mask)| mask)
    }

    /// The selection after something new was selected. Of a picture it only knows the texels.
    pub fn combined(old: Option<&Self>, new: Option<Self>, combine: Combine) -> Option<Self> {
        match (old, new, combine) {
            (_, new, Combine::Replace) | (None, new, Combine::Add) => new,
            (None, _, Combine::Subtract) => None,
            (Some(old), None, _) => old.changed(|_, tile| tile.cloned()).if_any(),
            (Some(old), Some(new), Combine::Add) => {
                old.changed(|at, tile| merged(tile, new.shared(at), |old, new| old.max(new))).if_any()
            }
            (Some(old), Some(new), Combine::Subtract) => {
                old.changed(|at, tile| merged(tile, new.shared(at), |old, new| old.min(255 - new))).if_any()
            }
        }
    }

    /// The same for other slots, as [`crate::tiles::on_slots`].
    pub(crate) fn on_slots(&self, new: &[([u32; 2], Option<usize>)]) -> Option<Self> {
        let mask = |&(size, old): &([u32; 2], Option<usize>)| {
            old.map_or_else(|| Mask { size, tiles: vec![None; tile_count(size)] }, |old| self.slots[old].clone())
        };
        Self { slots: new.iter().map(mask).collect(), on_picture: None }.if_any()
    }

    /// Everything but this.
    pub fn inverted(&self) -> Option<Self> {
        let inverted = self.changed(|(slot, number), tile| {
            let area = area_of(self.slots[slot].size, number);
            let mut mask = tile.map_or_else(|| vec![0; TILE_PIXELS], |tile| tile.to_vec());
            for row in mask.chunks_mut(TILE as usize).take(area.height as usize) {
                row[..area.width as usize].iter_mut().for_each(|amount| *amount = 255 - *amount);
            }
            Some(mask).filter(|mask| is_any(mask)).map(Arc::new)
        });
        let on_picture = self.on_picture.as_ref().map(|(lie, mask)| (*lie, mask.inverted()));
        Self { on_picture, ..inverted }.if_any()
    }

    /// `change`: gets a slot and a tile, and what is there.
    fn changed(&self, change: impl Fn((usize, usize), Option<&MaskTile>) -> Option<MaskTile> + Sync) -> Self {
        let slot = |(slot, mask): (usize, &Mask)| {
            let tiles = mask.tiles.par_iter().enumerate().map(|(number, tile)| change((slot, number), tile.as_ref()));
            Mask { size: mask.size, tiles: tiles.collect() }
        };
        Self { slots: self.slots.iter().enumerate().map(slot).collect(), on_picture: None }
    }

    /// Without what is selected on some slots.
    pub(crate) fn without(&self, is_left_out: impl Fn(usize) -> bool + Sync) -> Self {
        self.changed(|(slot, _), tile| tile.filter(|_| !is_left_out(slot)).cloned())
    }

    fn shared(&self, (slot, tile): (usize, usize)) -> Option<&MaskTile> {
        self.slots[slot].tiles[tile].as_ref()
    }

    /// The mask of a slot's tile, in rows of [`TILE`]; `None` where nothing is selected.
    pub(crate) fn tile(&self, at: (usize, usize)) -> Option<&[u8]> {
        self.shared(at).map(|tile| tile.as_slice())
    }

    /// How much of a texel is selected, 0 to 255.
    pub fn amount(&self, slot: usize, [x, y]: [u32; 2]) -> u8 {
        let across = tiles_across(self.slots[slot].size[0]);
        let tile = self.tile((slot, (y / TILE * across + x / TILE) as usize));
        tile.map_or(0, |mask| mask[(y % TILE * TILE + x % TILE) as usize])
    }

    /// Whether anything is selected on the slot.
    pub fn is_on(&self, slot: usize) -> bool {
        self.slots[slot].tiles.iter().any(Option::is_some)
    }

    /// The mask of a whole slot, rows from the top, and its smaller versions down to a single texel.
    pub fn levels(&self, slot: usize) -> Vec<(Vec<u8>, [u32; 2])> {
        let size = self.slots[slot].size;
        let width = size[0] as usize;
        let mut mask = vec![0; width * size[1] as usize];
        mask.par_chunks_mut(width * TILE as usize).enumerate().for_each(|(row, out)| {
            for (column, tile) in self.slots[slot].tiles[row * width.div_ceil(TILE as usize)..].iter().enumerate() {
                let x = column * TILE as usize;
                if x >= width {
                    break;
                }
                let Some(tile) = tile else { continue };
                for (out, line) in out.chunks_mut(width).zip(tile.chunks(TILE as usize)) {
                    let out = &mut out[x..];
                    let end = out.len().min(line.len());
                    out[..end].copy_from_slice(&line[..end]);
                }
            }
        });
        let mut out = vec![(mask, size)];
        while let Some((mask, size)) = out.last().filter(|(_, size)| *size != [1, 1]) {
            let smaller = halved(mask, *size);
            out.push(smaller);
        }
        out
    }

    pub(crate) fn is_same(&self, other: &Self) -> bool {
        let is_same_on_picture = match (&self.on_picture, &other.on_picture) {
            (Some((a, mask)), Some((b, other))) => a == b && mask.is_same(other),
            (a, b) => a.is_none() && b.is_none(),
        };
        is_same_on_picture && self.slots.iter().zip(&other.slots).all(|(a, b)| a.tiles == b.tiles)
    }

    /// The size of the tiles that the other one does not share.
    pub(crate) fn bytes_beside(&self, other: Option<&Self>) -> usize {
        let is_own = |slot: usize, number: usize, tile: &MaskTile| {
            other.and_then(|other| other.shared((slot, number))).is_none_or(|other| !Arc::ptr_eq(other, tile))
        };
        let of_slot = |(slot, mask): (usize, &Mask)| {
            let tiles = mask.tiles.iter().enumerate();
            tiles.filter(|(number, tile)| tile.as_ref().is_some_and(|tile| is_own(slot, *number, tile))).count()
        };
        let mask = |of: &Self| of.on_picture.as_ref().map(|(_, mask)| mask.clone());
        let on_picture = mask(self).map_or(0, |own| own.bytes_beside(other.and_then(mask).as_ref()));
        self.slots.iter().enumerate().map(of_slot).sum::<usize>() * TILE_PIXELS + on_picture
    }
}

/// How much of a pixel a tool may change, 0 to 1. `mask`: the selection's tile, or `None` when there is no selection.
pub(crate) fn share_of(mask: Option<&[u8]>, index: usize) -> f32 {
    mask.map_or(1.0, |mask| f32::from(mask[index]) / 255.0)
}

fn is_any(mask: &[u8]) -> bool {
    mask.iter().any(|&amount| amount > 0)
}

fn merged(old: Option<&MaskTile>, new: Option<&MaskTile>, merge: impl Fn(u8, u8) -> u8) -> Option<MaskTile> {
    let Some(new) = new else { return old.cloned() };
    let mask: Vec<u8> = match old {
        Some(old) => old.iter().zip(&**new).map(|(&old, &new)| merge(old, new)).collect(),
        None => new.iter().map(|&new| merge(0, new)).collect(),
    };
    is_any(&mask).then(|| Arc::new(mask))
}

fn halved(mask: &[u8], [width, height]: [u32; 2]) -> (Vec<u8>, [u32; 2]) {
    let half = [width, height].map(|side| (side / 2).max(1));
    let steps = [width / half[0], height / half[1]].map(|step| step as usize);
    let mut out = vec![0; (half[0] * half[1]) as usize];
    out.par_chunks_mut(half[0] as usize).enumerate().for_each(|(y, row)| {
        let line = |y: usize| &mask[y * width as usize..][..width as usize];
        let (above, below) = (line(y * steps[1]), line(y * steps[1] + steps[1] - 1));
        for (x, out) in row.iter_mut().enumerate() {
            let (left, right) = (x * steps[0], x * steps[0] + steps[0] - 1);
            let sum: u32 = [above[left], above[right], below[left], below[right]].map(u32::from).iter().sum();
            *out = ((sum + 2) / 4) as u8;
        }
    });
    (out, half)
}

/// A whole slot's mask.
#[cfg(test)]
pub(crate) fn amounts(selection: &Selection, slot: usize) -> Vec<u8> {
    selection.levels(slot).swap_remove(0).0
}

#[cfg(test)]
mod tests {
    use glam::Vec3;

    use super::*;
    use crate::Pixel;
    use crate::document::Slot;
    use crate::surface::Triangle;
    use crate::{Brush, Dab, Fill, Ink, Source, Stroke, Tip, fill};

    const GREY: Pixel = [100, 100, 100, 255];
    const RED: Pixel = [255, 0, 0, 255];
    const SIZES: [[u32; 2]; 2] = [[512, 256], [128, 256]];

    fn document() -> Document {
        let slot = |size: [u32; 2]| Slot::new("camo".into(), size, vec![GREY; (size[0] * size[1]) as usize]).unwrap();
        Document::new(SIZES.map(slot).to_vec())
    }

    /// A square in the plane z = `z` as two triangles, showing the texels from the first corner to the second.
    fn square(slot: usize, [left, top, right, bottom]: [f32; 4], corner: Vec3, side: f32) -> [Triangle; 2] {
        let size = Vec2::new(SIZES[slot][0] as f32, SIZES[slot][1] as f32);
        let at = |x: usize, y: usize| {
            let texel = Vec2::new([left, right][x], [top, bottom][y]);
            (texel / size, corner + Vec3::new(x as f32, -(y as f32), 0.0) * side)
        };
        [[(0, 0), (0, 1), (1, 1)], [(0, 0), (1, 1), (1, 0)]].map(|corners| {
            let corners = corners.map(|(x, y)| at(x, y));
            Triangle { slot, uvs: corners.map(|(uv, _)| uv), corners: corners.map(|(_, place)| place) }
        })
    }

    /// Seen from +z, x to the right: a square of 1 m on slot 0, one on slot 1 beside it, and a third behind the first, also on
    /// slot 0.
    fn surface() -> Surface {
        let front = square(0, [32.0, 32.0, 96.0, 96.0], Vec3::new(0.0, 1.0, 0.0), 1.0);
        let beside = square(1, [32.0, 128.0, 96.0, 192.0], Vec3::new(1.0, 1.0, 0.0), 1.0);
        let behind = square(0, [320.0, 32.0, 384.0, 96.0], Vec3::new(0.0, 1.0, -1.0), 1.0);
        Surface::new(&SIZES, front.into_iter().chain(beside).chain(behind).collect())
    }

    fn rectangle(from: [f32; 2], to: [f32; 2]) -> Outline {
        let points = [from, [to[0], from[1]], to, [from[0], to[1]]].map(Vec2::from);
        Outline::new(&points).unwrap()
    }

    /// On the front of the model, as a camera at +z sees it.
    fn on_model(surface: &Surface, outline: &Outline) -> Option<Selection> {
        let all: Vec<_> = (0..surface.triangles.len()).collect();
        Selection::outlined(surface, &all, outline, |place| Some(place.truncate()), |_, place| place.z == 0.0)
    }

    fn selected(selection: &Selection, slot: usize) -> usize {
        amounts(selection, slot).iter().filter(|&&amount| amount > 0).count()
    }

    #[test]
    fn a_rectangle_on_the_model_selects_across_slots_and_only_what_is_seen() {
        let surface = surface();
        // the right half of the first square and the left half of the second, 32 texels high
        let selection = on_model(&surface, &rectangle([0.5, 0.25], [1.5, 0.75])).unwrap();
        assert_eq!((selection.amount(0, [64, 48]), selection.amount(0, [63, 48])), (255, 0));
        assert_eq!((selection.amount(0, [95, 79]), selection.amount(0, [95, 80])), (255, 0));
        assert_eq!((selection.amount(1, [63, 144]), selection.amount(1, [64, 144])), (255, 0));
        assert_eq!(selection.amount(0, [98, 60]), 255, "the gutter comes along");
        assert_eq!(selection.amount(0, [350, 60]), 0, "it is hidden behind the first square");
        assert_eq!(selected(&selection, 0), 32 * (32 + 4));
        assert!(on_model(&surface, &rectangle([-2.0, 0.0], [-1.0, 1.0])).is_none(), "beside the model");
    }

    #[test]
    fn an_outline_on_a_texture_has_smooth_edges() {
        let textures = Surface::flat(&SIZES);
        let on_texture = |points: &[[f32; 2]]| {
            let points: Vec<_> = points.iter().copied().map(Vec2::from).collect();
            let outline = Outline::new(&points)?;
            Selection::outlined(&textures, &[0, 1], &outline, |place| Some(place.truncate()), |_, _| true)
        };
        let selection = on_texture(&[[10.0, 20.0], [300.5, 20.0], [300.5, 40.0], [10.0, 40.0]]).unwrap();
        let amounts: Vec<_> = [9, 10, 299, 300, 301].map(|x| selection.amount(0, [x, 30])).into();
        assert_eq!(amounts, [0, 255, 255, 127, 0]);
        assert_eq!((selected(&selection, 0), selected(&selection, 1)), (291 * 20, 0));
        // a lasso, half of a square
        let selection = on_texture(&[[0.0, 0.0], [100.0, 0.0], [0.0, 100.0]]).unwrap();
        assert_eq!([[20, 20], [70, 70]].map(|texel| selection.amount(0, texel)), [255, 0]);
        assert!(on_texture(&[[5.0, 5.0]; 3]).is_none(), "a click encloses nothing");
    }

    #[test]
    fn islands_and_colours_are_selected() {
        let (surface, mut document) = (surface(), document());
        let island = Selection::around(&document, &surface, &[0], [40, 40], |_| true, Reach::Island).unwrap();
        assert_eq!([[32, 32], [95, 95], [30, 50], [320, 32]].map(|t| island.amount(0, t)), [255, 255, 255, 0]);

        // a red spot on each of the squares
        for (slot, x) in [(0, 40), (0, 80), (0, 330), (1, 40)] {
            let mut tile =
                document.layers()[0].slots[slot].get(x / 256).map_or(vec![[0; 4]; TILE_PIXELS], |t| t.to_vec());
            let y = if slot == 0 { 40 } else { 150 };
            (0..5).for_each(|i| tile[(y + i) * 256 + x % 256 + i] = RED);
            (0..5).for_each(|i| tile[(y + i) * 256 + x % 256 + i + 1] = [240, 10, 0, 255]);
            document.replace_tile(0, slot, x / 256, Some(tile.into()));
        }
        document.commit();
        let connected = |tolerance| {
            let reach = Reach::Similar(tolerance);
            Selection::around(&document, &surface, &[0], [40, 40], |_| true, reach).unwrap()
        };
        assert_eq!((selected(&connected(0.0), 0), selected(&connected(0.1), 0)), (1, 10));
        let everywhere = |shown: fn(usize) -> bool| {
            Selection::similar_everywhere(&document, &surface, (0, [40, 40]), 0.1, shown).unwrap()
        };
        assert_eq!((selected(&everywhere(|_| true), 0), selected(&everywhere(|_| true), 1)), (30, 10));
        assert_eq!(selected(&everywhere(|triangle| triangle < 4), 0), 20, "not on what is not shown");
    }

    #[test]
    fn selections_are_added_subtracted_and_inverted() {
        let surface = surface();
        let part = |from, to| on_model(&surface, &rectangle(from, to));
        let (left, right) = (part([0.0, 0.0], [0.5, 1.0]).unwrap(), || part([0.25, 0.0], [2.0, 1.0]));
        let look = |selection: Option<Selection>| {
            selection.map(|s| ([34, 50, 80].map(|x| s.amount(0, [x, 50])), s.amount(1, [50, 150]), s.is_on(1)))
        };
        let combined = |new, combine| look(Selection::combined(Some(&left), new, combine));
        assert_eq!(combined(right(), Combine::Add), Some(([255; 3], 255, true)));
        assert_eq!(combined(right(), Combine::Subtract), Some(([255, 0, 0], 0, false)));
        assert_eq!(combined(right(), Combine::Replace), Some(([0, 255, 255], 255, true)));
        assert_eq!(combined(None, Combine::Replace), None);
        assert_eq!(combined(None, Combine::Subtract), Some(([255, 255, 0], 0, false)));
        assert_eq!(look(Selection::combined(None, right(), Combine::Subtract)), None);
        let whole = part([-1.0, -1.0], [3.0, 3.0]);
        assert_eq!(look(Selection::combined(Some(&left), whole, Combine::Subtract)), None);

        assert_eq!(look(left.inverted()), Some(([0, 0, 255], 255, true)));
        assert!(left.inverted().unwrap().inverted().unwrap().is_same(&left));
        // slot 1 is narrower than a tile, and nothing is selected beside it
        let left = part([-1.0, -1.0], [0.5, 2.0]).unwrap();
        let everything = Selection::combined(Some(&left), left.inverted(), Combine::Add).unwrap();
        assert!(everything.inverted().is_none());
    }

    #[test]
    fn the_smaller_versions_are_averages() {
        let selection = on_model(&surface(), &rectangle([0.5, 0.25], [1.5, 0.75])).unwrap();
        let levels = selection.levels(1);
        assert_eq!(levels.iter().map(|(_, size)| *size).collect::<Vec<_>>()[..2], [[128, 256], [64, 128]]);
        assert_eq!(levels.last().unwrap().1, [1, 1]);
        assert_eq!(levels[1].0[72 * 64 + 31], 255);
        assert_eq!(levels[1].0[72 * 64 + 32], 0);
    }

    #[test]
    fn a_selection_is_a_step_to_undo_but_nothing_to_save() {
        let (surface, mut document) = (surface(), document());
        let selection = || on_model(&surface, &rectangle([0.0, 0.0], [0.5, 1.0]));
        document.select(selection());
        assert!(document.can_undo() && !document.has_unsaved_changes() && document.is_settled());
        document.select(selection());
        document.select(None);
        document.undo();
        assert!(document.selection().is_some());
        document.undo();
        assert!(document.selection().is_none() && !document.can_undo(), "selecting the same again is no step");
        document.redo();
        assert!(document.selection().is_some() && document.version() == 0);
    }

    #[test]
    fn tools_only_change_what_is_selected() {
        let (surface, mut document) = (surface(), document());
        document.select(on_model(&surface, &rectangle([0.5, 0.0], [1.5, 1.0])));
        let triangles: Vec<_> = (0..4).collect();
        let stroke = |document: &mut Document, ink: Ink<'_>| {
            let mut stroke = Stroke::new(0, Brush { tip: Tip::Round { hardness: 1.0 }, opacity: 1.0 });
            let (centre, axes) = (Vec3::new(1.0, 0.5, 0.0), [Vec3::X, Vec3::NEG_Y]);
            let dab = Dab { centre, normal: Vec3::Z, axes, radius: 2.0, opacity: 1.0, triangles: triangles.clone() };
            stroke.add(document, &surface, &[dab], ink);
            stroke.finish(document);
        };
        let look = |document: &Document| {
            [(0, [63, 50]), (0, [64, 50]), (1, [63, 150]), (1, [64, 150])]
                .map(|(s, texel)| document.colour_at(s, texel))
        };
        let within = |colour| [GREY, colour, colour, GREY];
        stroke(&mut document, Ink::Colour([255, 0, 0]));
        assert_eq!(look(&document), within(RED));
        let blue: &Source<'_> = &|_, _, _| Some([0, 0, 255, 255]);
        stroke(&mut document, Ink::Copy(blue));
        assert_eq!(look(&document), within([0, 0, 255, 255]));

        // paint everywhere, and then the eraser within the selection
        let selection = Selection::combined(document.selection().map(|s| &**s), None, Combine::Add);
        document.select(None);
        stroke(&mut document, Ink::Colour([255, 0, 0]));
        document.select(selection);
        stroke(&mut document, Ink::Erase);
        assert_eq!(look(&document), [RED, GREY, GREY, RED]);

        let green = Fill { colour: [0, 255, 0], opacity: 1.0, reach: Reach::Island };
        assert!(fill(&mut document, &surface, &[0], [40, 40], |_| true, green));
        assert_eq!(look(&document), [RED, [0, 255, 0, 255], GREY, RED]);
        let version = document.version();
        assert!(fill(&mut document, &surface, &[4], [330, 40], |_| true, green));
        assert_eq!(document.version(), version, "nothing is selected there");
        assert!(document.layers()[0].slots[0].get(1).is_none());
    }

    #[test]
    fn selected_paint_is_deleted_on_all_slots_in_one_step() {
        let slot = || Slot::new("slot".into(), [256; 2], vec![GREY; 256 * 256]).unwrap();
        let mut document = Document::new(vec![slot(), slot(), slot()]);
        let paint = |document: &mut Document, layer| {
            for slot in 0..3 {
                document.replace_tile(layer, slot, 0, Some(Arc::new(vec![RED; TILE_PIXELS])));
            }
            document.commit();
        };
        paint(&mut document, 0);
        document.add_layer();
        paint(&mut document, 1);
        assert!(!document.delete_selected(), "nothing is selected");

        // all of the first slot, some of the second with a half selected texel, nothing of the third
        let mut some = vec![0; TILE_PIXELS];
        (some[5], some[6]) = (255, 128);
        let mask = |tile: Vec<u8>| Mask { size: [256; 2], tiles: vec![Some(Arc::new(tile))] };
        let nothing = Mask { size: [256; 2], tiles: vec![None] };
        document.select(Some(Selection {
            slots: vec![mask(vec![255; TILE_PIXELS]), mask(some), nothing],
            on_picture: None,
        }));
        let alphas = |document: &Document, slot: usize| {
            let layer = &document.layers()[1];
            layer.slots[slot].get(0).map(|tile| [4, 5, 6, 7].map(|texel| tile[texel][3]))
        };
        assert!(document.delete_selected());
        assert_eq!([0, 1, 2].map(|slot| alphas(&document, slot)), [None, Some([255, 0, 127, 255]), Some([255; 4])]);
        assert!(document.selection().is_some() && document.layers()[0].slots[0].get(0).is_some());
        document.undo();
        assert_eq!([0, 1, 2].map(|slot| alphas(&document, slot)), [Some([255; 4]); 3]);
        assert!(document.selection().is_some(), "it is a single step");
        document.redo();
        assert_eq!(alphas(&document, 0), None);
        document.undo();

        // where the layer has no paint there is nothing to delete, and no step
        document.add_layer();
        let version = document.version();
        assert!(!document.delete_selected());
        assert_eq!(document.version(), version);
    }
}

//! The fill tool: colours a triangle, a whole UV island, the part of it that has much the same colour as where one
//! clicked, or all that is used of a slot's texture.

use rayon::prelude::*;

use crate::blend::over;
use crate::document::Document;
use crate::selection::share_of;
use crate::surface::{GUTTER, Surface, row_span};
use crate::tiles::{Pixel, TILE, TILE_PIXELS, area_of, tile_count};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fill {
    pub colour: [u8; 3],
    pub opacity: f32,
    pub reach: Reach,
}

/// How far a fill goes from where it starts. Only [`Reach::Slot`] leaves the UV island.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reach {
    /// The clicked triangles and nothing beside them.
    Triangle,
    Island,
    /// As far as the colours one sees, all layers together, hang together and are no further than this from the first
    /// one: the share (0 to 1) of the whole scale that the most different channel may be off.
    Similar(f32),
    /// Every shown triangle of the slot, wherever it starts.
    Slot,
}

/// What a texel is to the fill, from least to most.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Texel {
    Outside,
    /// Paint runs into it, but it is not on the surface.
    Gutter,
    Island,
    Filled,
}

/// Fills on the active layer, within the selection if there is one, as one step to undo. `triangles`: those of the surface that were clicked, all of one slot.
/// `texel`: the place on the slot's texture. `shown`: which of the surface's triangles may be painted.
///
/// Returns false when there is no texel to start from: a part that is smaller than one on the texture.
pub fn fill(
    document: &mut Document,
    surface: &Surface,
    triangles: &[usize],
    texel: [u32; 2],
    shown: impl Fn(usize) -> bool,
    fill: Fill,
) -> bool {
    let is_filled = lay(document, surface, triangles, texel, shown, fill);
    document.commit();
    is_filled
}

/// Fills all that is shown of several slots on the active layer, as one step to undo. `triangles`: one of the surface for each slot.
pub fn fill_slots(
    document: &mut Document,
    surface: &Surface,
    triangles: &[usize],
    shown: impl Fn(usize) -> bool,
    colour: [u8; 3],
) {
    for triangle in triangles {
        lay(document, surface, &[*triangle], [0, 0], &shown, Fill { colour, opacity: 1.0, reach: Reach::Slot });
    }
    document.commit();
}

/// As [`fill`], but no step yet.
fn lay(
    document: &mut Document,
    surface: &Surface,
    triangles: &[usize],
    texel: [u32; 2],
    shown: impl Fn(usize) -> bool,
    fill: Fill,
) -> bool {
    let Some(map) = region(document, surface, triangles, texel, shown, fill.reach) else { return false };
    let slot = surface.triangles[triangles[0]].slot;
    let size = surface.sizes[slot];

    let active = document.active();
    let layer = &document.layers()[active].slots[slot];
    let [r, g, b] = fill.colour;
    let selection = document.selection();
    let filled = (0..tile_count(size)).into_par_iter().filter_map(|tile| {
        let area = area_of(size, tile);
        let row = |y: u32| &map[((area.y + y) * size[0] + area.x) as usize..][..area.width as usize];
        if !(0..area.height).any(|y| row(y).contains(&Texel::Filled)) {
            return None;
        }
        let selected = match selection {
            Some(selection) => Some(selection.tile((slot, tile))?),
            None => None,
        };
        let before = layer.get(tile);
        let mut pixels = before.map_or_else(|| vec![[0; 4]; TILE_PIXELS], |tile| tile.to_vec());
        for (y, line) in (0..area.height).zip(pixels.chunks_mut(TILE as usize)) {
            for (x, (pixel, texel)) in line.iter_mut().zip(row(y)).enumerate() {
                if *texel == Texel::Filled {
                    let share = share_of(selected, (y * TILE) as usize + x);
                    *pixel = over(*pixel, [r, g, b, 255], fill.opacity * share);
                }
            }
        }
        let is_changed = before.map_or_else(|| pixels.iter().any(|pixel| pixel[3] > 0), |before| **before != pixels);
        is_changed.then(|| (tile, pixels.into()))
    });
    for (tile, pixels) in filled.collect::<Vec<_>>() {
        document.replace_tile(active, slot, tile, Some(pixels));
    }
    true
}

/// The texels that a fill reaches, marked [`Texel::Filled`] in a map of the slot's texture. As for [`fill`], `None` when
/// there is no texel to start from.
pub(crate) fn region(
    document: &Document,
    surface: &Surface,
    triangles: &[usize],
    texel: [u32; 2],
    shown: impl Fn(usize) -> bool,
    reach: Reach,
) -> Option<Vec<Texel>> {
    let slot = surface.triangles[*triangles.first()?].slot;
    let size = surface.sizes[slot];
    let islands: Vec<usize> = triangles.iter().map(|&triangle| surface.triangles[triangle].island).collect();
    let on_islands = |number: usize| match reach {
        Reach::Triangle => triangles.contains(&number),
        Reach::Slot => shown(number),
        _ => islands.contains(&surface.triangles[number].island) && shown(number),
    };
    let mut map = texel_map(surface, slot, on_islands);
    match reach {
        Reach::Triangle | Reach::Island | Reach::Slot => {
            map.iter_mut().filter(|texel| **texel != Texel::Outside).for_each(|texel| *texel = Texel::Filled);
        }
        Reach::Similar(tolerance) => {
            let start = nearest_on_island(&map, size, texel)?;
            flood(&mut map, size, start, &document.flatten(slot), tolerance, true);
            spread_into_gutter(&mut map, size);
        }
    }
    Some(map)
}

/// As [`region`], for every texel of the slot that shown triangles use and whose colour is similar to `colour`.
pub(crate) fn everywhere_similar(
    document: &Document,
    surface: &Surface,
    slot: usize,
    colour: Pixel,
    tolerance: f32,
    shown: impl Fn(usize) -> bool,
) -> Vec<Texel> {
    let mut map = texel_map(surface, slot, shown);
    let colours = document.flatten(slot);
    map.par_iter_mut().zip(colours).for_each(|(texel, other)| {
        if *texel == Texel::Island && is_similar(colour, other, tolerance) {
            *texel = Texel::Filled;
        }
    });
    spread_into_gutter(&mut map, surface.sizes[slot]);
    map
}

/// `tolerance`: as in [`Reach::Similar`].
pub(crate) fn is_similar(a: Pixel, b: Pixel, tolerance: f32) -> bool {
    let most = (tolerance * 255.0).round() as u8;
    (0..4).all(|c| a[c].abs_diff(b[c]) <= most)
}

/// The texels of a slot that the wanted triangles have, with the gutter around them.
fn texel_map(surface: &Surface, slot: usize, wanted: impl Fn(usize) -> bool) -> Vec<Texel> {
    let [width, height] = surface.sizes[slot].map(|side| side as i32);
    let mut map = vec![Texel::Outside; (width * height) as usize];
    let of_slot = surface.triangles.iter().enumerate();
    for (_, triangle) in of_slot.filter(|(number, t)| t.slot == slot && wanted(*number)) {
        for texel in &surface.gutter[triangle.gutter.clone()] {
            let texel = &mut map[usize::from(texel.y) * width as usize + usize::from(texel.x)];
            *texel = Texel::Gutter.max(*texel);
        }
        if triangle.steps.is_none() {
            continue;
        }
        let ([_, top], [_, bottom]) = triangle.bounds();
        let edges = triangle.edges();
        for y in (top - 1.0).floor() as i32..(bottom + 1.0).ceil() as i32 {
            let (from, to) = row_span(&edges, y as f32 + 0.5);
            let row = (y.rem_euclid(height) * width) as usize;
            for x in (from - 0.5).ceil() as i32..=(to - 0.5).floor() as i32 {
                map[row + x.rem_euclid(width) as usize] = Texel::Island;
            }
        }
    }
    map
}

/// The place one clicked is on a triangle, but the middle of its texel need not be.
fn nearest_on_island(map: &[Texel], [width, height]: [u32; 2], [x, y]: [u32; 2]) -> Option<usize> {
    let far = GUTTER as i32;
    let around = (-far..=far).flat_map(|down| (-far..=far).map(move |right| (right, down)));
    let index = |(right, down): (i32, i32)| {
        let (x, y) = ((x as i32 + right).rem_euclid(width as i32), (y as i32 + down).rem_euclid(height as i32));
        y as usize * width as usize + x as usize
    };
    let on_island = around.filter(|&offset| map[index(offset)] == Texel::Island);
    on_island.min_by_key(|(right, down)| right * right + down * down).map(index)
}

/// `repeats`: what leaves at one edge goes on at the opposite one, as on a texture.
pub(crate) fn flood(
    map: &mut [Texel],
    [width, height]: [u32; 2],
    start: usize,
    colours: &[Pixel],
    tolerance: f32,
    repeats: bool,
) {
    let first = colours[start];
    let (width, height) = (width as usize, height as usize);
    map[start] = Texel::Filled;
    let mut waiting = vec![start];
    while let Some(index) = waiting.pop() {
        let (x, y) = (index % width, index / width);
        let next = [
            (x + 1 < width || repeats, y * width + (x + 1) % width),
            (x > 0 || repeats, y * width + (x + width - 1) % width),
            (y + 1 < height || repeats, (y + 1) % height * width + x),
            (y > 0 || repeats, (y + height - 1) % height * width + x),
        ];
        for (_, next) in next.into_iter().filter(|(is_there, _)| *is_there) {
            if map[next] == Texel::Island && is_similar(colours[next], first, tolerance) {
                map[next] = Texel::Filled;
                waiting.push(next);
            }
        }
    }
}

/// The gutter beside filled texels is filled too, whatever colour it has: it is not seen, but filtering finds it.
fn spread_into_gutter(map: &mut [Texel], [width, height]: [u32; 2]) {
    let (width, height) = (width as usize, height as usize);
    let mut gutter: Vec<usize> = (0..map.len()).filter(|&index| map[index] == Texel::Gutter).collect();
    for _ in 0..GUTTER as usize {
        let is_beside = |&index: &usize| {
            let (x, y) = (index % width, index / width);
            [height - 1, 0, 1].iter().any(|down| {
                let row = (y + down) % height * width;
                [width - 1, 0, 1].iter().any(|right| map[row + (x + right) % width] == Texel::Filled)
            })
        };
        let (reached, rest): (Vec<_>, Vec<_>) = gutter.into_iter().partition(is_beside);
        reached.into_iter().for_each(|index| map[index] = Texel::Filled);
        gutter = rest;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use glam::Vec2;

    use super::*;
    use crate::document::Slot;
    use crate::selection::Selection;
    use crate::surface::Triangle;

    const SIZE: [u32; 2] = [512, 256];
    const GREY: Pixel = [100, 100, 100, 255];
    const RED: Pixel = [255, 0, 0, 255];

    /// Columns 32 to 63 and 72 to 299 as two islands, rows 32 to 95; triangles 0, 1 and 2, 3.
    fn surface() -> Surface {
        let square = |left: f32, right: f32| {
            let [l, r, t, b] = [left / 512.0, right / 512.0, 32.0 / 256.0, 96.0 / 256.0];
            [[[l, t], [r, t], [r, b]], [[l, t], [r, b], [l, b]]].map(|uvs| {
                let uvs = uvs.map(Vec2::from);
                Triangle { slot: 0, uvs, corners: uvs.map(|uv| (uv * Vec2::new(2.0, 1.0)).extend(0.0)) }
            })
        };
        Surface::new(&[SIZE], square(32.0, 64.0).into_iter().chain(square(72.0, 300.0)).collect())
    }

    /// Grey, with one darker column.
    fn document(column: usize, dark: Pixel) -> Document {
        let mut base = vec![GREY; (SIZE[0] * SIZE[1]) as usize];
        base.chunks_mut(SIZE[0] as usize).for_each(|row| row[column] = dark);
        Document::new(vec![Slot::new("camo1".into(), SIZE, base).unwrap()])
    }

    fn red(reach: Reach) -> Fill {
        Fill { colour: [255, 0, 0], opacity: 1.0, reach }
    }

    /// Which columns are red in row 50, as the first and the last of each run.
    fn red_columns(document: &Document) -> Vec<(usize, usize)> {
        let flat = document.flatten(0);
        let row = &flat[50 * SIZE[0] as usize..][..SIZE[0] as usize];
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for x in (0..row.len()).filter(|&x| row[x] == RED) {
            match runs.last_mut() {
                Some((_, last)) if *last + 1 == x => *last = x,
                _ => runs.push((x, x)),
            }
        }
        runs
    }

    #[test]
    fn a_triangle_is_filled_without_the_one_beside_it() {
        let mut document = document(200, [0, 0, 0, 255]);
        assert!(fill(&mut document, &surface(), &[2], [280, 40], |_| true, red(Reach::Triangle)));
        // above the diagonal of the square, and into the gutter on the right
        assert_eq!(red_columns(&document), [(138, 303)]);
    }

    #[test]
    fn an_island_is_filled_with_its_gutter_and_no_other() {
        let mut document = document(200, [0, 0, 0, 255]);
        assert!(fill(&mut document, &surface(), &[2], [80, 50], |_| true, red(Reach::Island)));
        assert_eq!(red_columns(&document), [(68, 303)]);
        let flat = document.flatten(0);
        let red_rows = (0..256).filter(|y| flat[y * 512 + 100] == RED);
        assert_eq!((red_rows.clone().min(), red_rows.max()), (Some(28), Some(99)));
        document.undo();
        assert!(red_columns(&document).is_empty() && !document.can_undo(), "one step");
    }

    #[test]
    fn a_slot_is_filled_on_every_shown_island_within_the_selection() {
        let (mut document, surface) = (document(200, [0, 0, 0, 255]), surface());
        assert!(fill(&mut document, &surface, &[0], [0, 0], |_| true, red(Reach::Slot)));
        assert_eq!(red_columns(&document), [(28, 303)], "the gutters of the two meet");
        document.undo();
        assert!(red_columns(&document).is_empty() && !document.can_undo(), "one step");
        fill(&mut document, &surface, &[0], [0, 0], |triangle| triangle < 2, red(Reach::Slot));
        assert_eq!(red_columns(&document), [(28, 67)], "what is hidden stays as it is");
        document.undo();
        document.select(Selection::around(&document, &surface, &[0], [40, 40], |_| true, Reach::Island));
        fill(&mut document, &surface, &[0], [0, 0], |_| true, red(Reach::Slot));
        assert_eq!(red_columns(&document), [(28, 67)], "only what is selected");
    }

    #[test]
    fn a_flood_stops_at_another_colour() {
        let mut document = document(200, [80, 100, 100, 255]);
        let surface = surface();
        fill(&mut document, &surface, &[3], [80, 50], |_| true, red(Reach::Similar(0.05)));
        assert_eq!(red_columns(&document), [(68, 199)]);
        document.undo();
        fill(&mut document, &surface, &[3], [80, 50], |_| true, red(Reach::Similar(0.1)));
        assert_eq!(red_columns(&document), [(68, 303)]);
    }

    #[test]
    fn a_flood_goes_by_what_one_sees() {
        // the line is on a layer above the one that is filled
        let mut document = document(0, GREY);
        document.add_layer();
        let mut line = vec![[0; 4]; TILE_PIXELS];
        line.chunks_mut(TILE as usize).for_each(|row| row[150] = [0, 0, 0, 255]);
        document.replace_tile(1, 0, 0, Some(Arc::new(line)));
        document.commit();
        document.select_layer(0);
        fill(&mut document, &surface(), &[2], [80, 50], |_| true, red(Reach::Similar(0.1)));
        assert_eq!(red_columns(&document), [(68, 149)]);
        assert_eq!(document.layers()[1].tiles().count(), 1, "only the active layer changes");
    }

    #[test]
    fn hidden_triangles_and_opacity_count() {
        let mut document = document(0, GREY);
        let half = Fill { opacity: 0.5, ..red(Reach::Island) };
        fill(&mut document, &surface(), &[0], [40, 90], |triangle| triangle != 1, half);
        let flat = document.flatten(0);
        // the first triangle is the upper right half
        assert_eq!((flat[40 * 512 + 60], flat[90 * 512 + 36]), ([178, 50, 50, 255], GREY));
    }

    #[test]
    fn filling_with_the_same_colour_again_is_no_step() {
        let mut document = document(0, GREY);
        let surface = surface();
        for _ in 0..2 {
            fill(&mut document, &surface, &[0], [40, 50], |_| true, red(Reach::Island));
        }
        document.undo();
        assert!(!document.can_undo());
    }

    #[test]
    fn a_part_without_a_texel_of_its_own_can_only_be_filled_whole() {
        let speck = Triangle {
            slot: 0,
            uvs: [Vec2::splat(0.5); 3],
            corners: [Vec2::ZERO, Vec2::X, Vec2::Y].map(|c| c.extend(0.0)),
        };
        let surface = Surface::new(&[SIZE], vec![speck]);
        let mut document = document(0, GREY);
        assert!(!fill(&mut document, &surface, &[0], [256, 128], |_| true, red(Reach::Similar(0.1))));
        assert!(!document.can_undo());
        assert!(fill(&mut document, &surface, &[0], [256, 128], |_| true, red(Reach::Island)));
        assert!(document.can_undo());
    }
}

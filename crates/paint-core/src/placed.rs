//! Text and pictures that lie on a layer and can still be changed: what they are, where they lie, and the pixels that come
//! of it.
//!
//! They are projected straight onto the surface, as a slide projector would. Only what faces the projector gets paint, and
//! only where nothing is in the way. The app may let steps in that surface have some too, such as the underside of a ledge.

use std::collections::BTreeMap;
use std::f32::consts::FRAC_PI_2;
use std::ops::RangeInclusive;
use std::sync::Arc;

use anyhow::{Result, ensure};
use glam::{IVec2, Mat3, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::cutout::mixed;
use crate::document::Layer;
use crate::mips;
use crate::selection::Selection;
use crate::sheet::{PictureMask, full};
use crate::surface::Surface;
use crate::symmetry::mirrored;
use crate::texels::{BAND_PIXELS, Ball, by_band, by_tile, visit, visit_covered};
use crate::tiles::{Pixel, TILE_PIXELS, Tile};
use crate::tip::upright;

/// Surfaces that turn away further than this (cosine of the angle) only get paint as steps in what is painted: it is
/// stretched beyond recognition there.
pub const STEEP: f32 = 0.15;
/// Those that turn away even further than this get none.
pub const TURNED_AWAY: f32 = -0.6;
/// A picture is reduced to half its size once this many of its pixels, as a power of two, fall on a texel.
const HALVE_AT: f32 = 0.75;

/// Small parts that are used all over a model, such as reflective strips, are no reason to speak of shared sides. This
/// share of the paint is.
const SHARED: f32 = 0.1;

/// What lies on a layer and can be changed. The layer's pixels are made from it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    pub content: Content,
    pub lie: Lie,
    /// Width and height of the content as it is without [`Lie::stretch`], in multiples of [`Lie::size`].
    pub extent: Vec2,
    /// What of the model was shown when it was placed, in whatever way the app writes it. Null on a texture.
    pub view: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Content {
    Text(Text),
    Picture(Picture),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Text {
    pub text: String,
    /// The family's name.
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    pub colour: [u8; 3],
    /// Since version 7 of the projects.
    #[serde(default)]
    pub typesetting: Typesetting,
}

/// How the letters of a text stand to each other.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Typesetting {
    /// Added between letters, in heights of a capital letter.
    pub letter_spacing: f32,
    /// This many times the usual way from one line to the next.
    pub line_spacing: f32,
    /// How far the letters lean to the right, in degrees. Italic letters lean this much further.
    pub slant: f32,
    pub align: TextAlign,
}

/// Where lines go that are shorter than the longest one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextAlign {
    Left,
    Centre,
    Right,
}

impl Default for Typesetting {
    fn default() -> Self {
        Self { letter_spacing: 0.0, line_spacing: 1.0, slant: 0.0, align: TextAlign::Centre }
    }
}

impl Typesetting {
    pub const LETTER_SPACINGS: RangeInclusive<f32> = -0.5..=3.0;
    pub const LINE_SPACINGS: RangeInclusive<f32> = 0.4..=4.0;
    pub const SLANTS: RangeInclusive<f32> = -45.0..=45.0;

    pub(crate) fn check(&self) -> Result<()> {
        for (name, value, range) in [
            ("letter spacing", self.letter_spacing, Self::LETTER_SPACINGS),
            ("line spacing", self.line_spacing, Self::LINE_SPACINGS),
            ("slant", self.slant, Self::SLANTS),
        ] {
            ensure!(range.contains(&value), "it has a {name} of {value}");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    pub name: String,
    /// The PNG as it was loaded. In a project it is a file of its own.
    #[serde(skip)]
    pub file: Arc<Vec<u8>>,
}

/// How something lies on the model or on a texture.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Lie {
    /// The slot whose texture it lies on, flat; `None` on the model. All lengths are in texels or metres accordingly.
    pub slot: Option<usize>,
    pub centre: Vec3,
    pub facing: Vec3,
    /// From upright, clockwise, in radians.
    pub turn: f32,
    /// Height of a capital letter, or of the whole picture.
    pub size: f32,
    /// This many times as wide as its proportions make it. Since version 6 of the projects.
    #[serde(default = "unstretched")]
    pub stretch: f32,
    /// Left and right, and top and bottom.
    pub flips: [bool; 2],
    /// The same lies on the other side of the model too, readable there.
    pub both_sides: bool,
}

/// The pixels of a text or a picture, in several sizes.
pub struct Image {
    levels: Vec<(Vec<Pixel>, [u32; 2])>,
    /// The part of the largest version that is used; the rest is empty.
    size: Vec2,
    /// This many of its pixels are as long as [`Lie::size`].
    unit: f32,
}

/// The tiles that something placed comes to, by slot and tile.
pub struct Rendered {
    pub tiles: Vec<((usize, usize), Tile)>,
    /// Both sides use the same place on the texture for a good part of it, so that only the first one could have it.
    pub is_shared: bool,
}

fn unstretched() -> f32 {
    1.0
}

impl Lie {
    /// The sides of something that lies there. `extent`: as in [`Placed`].
    pub fn sides_of(&self, extent: Vec2) -> Vec2 {
        extent * Vec2::new(self.stretch, 1.0) * self.size
    }

    /// Its edges go along the rows and columns of the texture that it lies on.
    fn is_straight(&self) -> bool {
        let quarters = self.turn / FRAC_PI_2;
        self.slot.is_some() && (quarters - quarters.round()).abs() < 1e-5
    }

    /// To the right and down as one reads it, and the direction it faces.
    pub fn axes(&self) -> Mat3 {
        let [right, down] = if self.slot.is_some() { [Vec3::X, Vec3::Y] } else { upright(self.facing) };
        let (sin, cos) = self.turn.sin_cos();
        Mat3::from_cols(right * cos + down * sin, down * cos - right * sin, self.facing)
    }

    /// The one on the other side of the model. A line that rises to the front does so there too.
    fn other_side(&self) -> Self {
        Self { centre: mirrored(self.centre), facing: mirrored(self.facing), turn: -self.turn, ..*self }
    }

    /// All there are of it.
    pub fn sides(&self) -> Vec<Self> {
        if self.both_sides && self.slot.is_none() { vec![*self, self.other_side()] } else { vec![*self] }
    }

    pub(crate) fn check(&self, slots: usize) -> Result<()> {
        let is_length = |length: f32| length.is_finite() && length > 0.0;
        let is_finite = self.centre.is_finite() && self.turn.is_finite();
        ensure!(
            is_finite && is_length(self.size) && is_length(self.stretch) && self.facing.is_normalized(),
            "it lies nowhere"
        );
        ensure!(self.slot.is_none_or(|slot| slot < slots), "it lies on a slot that does not exist");
        Ok(())
    }
}

impl Image {
    /// `pixels`: rows from the top. `unit`: this many pixels are as long as the size of its [`Lie`].
    pub fn new(pixels: &[Pixel], [width, height]: [u32; 2], unit: f32) -> Self {
        assert_eq!(pixels.len(), width as usize * height as usize);
        let full = [width, height].map(u32::next_power_of_two);
        let mut padded = vec![[0; 4]; full[0] as usize * full[1] as usize];
        for (to, from) in padded.chunks_mut(full[0] as usize).zip(pixels.chunks(width as usize)) {
            to[..from.len()].copy_from_slice(from);
        }
        Self { levels: mips::chain(padded, full), size: Vec2::new(width as f32, height as f32), unit }
    }

    /// Width and height in multiples of the size.
    pub fn extent(&self) -> Vec2 {
        self.size / self.unit
    }

    /// What it can reach where it lies.
    fn ball(&self, side: &Lie, depth: f32) -> Ball {
        Ball { centre: side.centre, radius: (side.sides_of(self.extent()) / 2.0).extend(depth).length() }
    }

    /// The colour at a place in pixels of the largest version, and its alpha from 0 to 1. `footprint`: this many of
    /// these pixels fall on one that is painted. `is_sharp`: it ends at its edge at once, and does not fade out there.
    pub(crate) fn colour(&self, at: Vec2, footprint: f32, is_sharp: bool) -> (Pixel, f32) {
        if is_sharp && !(at.cmpge(Vec2::ZERO).all() && at.cmplt(self.size).all()) {
            return ([0; 4], 0.0);
        }
        let level = ((footprint.max(1.0).log2() + 1.0 - HALVE_AT) as usize).min(self.levels.len() - 1);
        let (pixels, [width, height]) = &self.levels[level];
        // the last that is full
        let last = (self.size / (1 << level) as f32).as_ivec2().max(IVec2::ONE) - 1;
        mixed(at / (1 << level) as f32, |x, y| {
            let (x, y) = if is_sharp { (x.clamp(0, last.x), y.clamp(0, last.y)) } else { (x, y) };
            let is_inside = (0..*width as i32).contains(&x) && (0..*height as i32).contains(&y);
            if is_inside { pixels[y as usize * *width as usize + x as usize] } else { [0; 4] }
        })
    }
}

/// How something that lies there throws the pixels of its image onto the surface, and back.
pub struct Beam {
    centre: Vec3,
    to_image: Mat3,
    /// Pixels in a metre or a texel, across and down.
    pub per_length: Vec2,
    flip: Vec2,
    half: Vec2,
}

impl Beam {
    /// Of one side of a picture that has this many pixels.
    pub fn new(lie: &Lie, size: [u32; 2]) -> Self {
        Self::of(lie, Vec2::new(size[0] as f32, size[1] as f32), size[1] as f32)
    }

    fn of(lie: &Lie, size: Vec2, unit: f32) -> Self {
        let flip = Vec2::from(lie.flips.map(|is_flipped| if is_flipped { -1.0 } else { 1.0 }));
        let (to_image, half) = (lie.axes().transpose(), size / 2.0);
        Self { centre: lie.centre, to_image, per_length: unit / lie.sides_of(Vec2::ONE), flip, half }
    }

    /// The pixel that falls on a place, and how high the place is over the middle.
    pub fn pixel_at(&self, place: Vec3) -> (Vec2, f32) {
        self.seen_along(place - self.centre)
    }

    /// The place in the plane of the picture that a pixel lies on.
    pub fn place_of(&self, pixel: Vec2) -> Vec3 {
        let within = (pixel - self.half) * self.flip / self.per_length;
        self.centre + self.to_image.transpose() * within.extend(0.0)
    }

    fn seen_along(&self, way: Vec3) -> (Vec2, f32) {
        let within = self.to_image * way;
        (within.truncate() * self.per_length * self.flip + self.half, within.z)
    }
}

/// Projects an image onto the surface.
///
/// `triangles`: for a side, those that may get some of it. `depth`: how far before and behind its middle the image
/// reaches. `is_lit`: whether a place gets some that has this height over the middle and faces this direction, for a side.
pub fn render(
    surface: &Surface,
    lie: &Lie,
    image: &Image,
    depth: f32,
    triangles: impl Fn(&Lie, f32) -> Vec<usize>,
    is_lit: impl Fn(&Lie, Vec3, f32, Vec3) -> bool + Sync,
) -> Rendered {
    render_marked(surface, lie, image, depth, &triangles, &is_lit, None)
}

/// As [`render`], for an image of which only the pixels in a rectangle, from `min` to `max`, are other ones than when `layer`
/// got its tiles. Only the texels that show those are worked out, and the other tiles stay the same ones. It does not find
/// out whether both sides use the same place.
#[allow(clippy::too_many_arguments, reason = "it takes what `render` takes, and what has changed")]
pub fn render_again(
    surface: &Surface,
    lie: &Lie,
    image: &Image,
    depth: f32,
    triangles: impl Fn(&Lie, f32) -> Vec<usize>,
    is_lit: impl Fn(&Lie, Vec3, f32, Vec3) -> bool + Sync,
    [min, max]: [Vec2; 2],
    layer: &Layer,
) -> Rendered {
    let mut marked = Marked::new();
    for side in lie.sides() {
        let beam = Beam::of(&side, image.size, image.unit);
        let ball = image.ball(&side, depth);
        // a texel mixes the pixels around it, more of them where the image is reduced
        let reach =
            |triangle: usize| 2.5 * (surface.triangles[triangle].texel * beam.per_length.max_element()).max(1.0);
        let shows = |triangle: &usize| {
            let corners = surface.triangles[*triangle].corners.map(|corner| beam.pixel_at(corner).0);
            let (least, most) =
                (corners[0].min(corners[1]).min(corners[2]), corners[0].max(corners[1]).max(corners[2]));
            let reach = reach(*triangle);
            let is_near = most.cmpge(min - reach).all() && least.cmple(max + reach).all();
            is_near && surface.normal(*triangle).dot(side.facing) > TURNED_AWAY
        };
        let triangles: Vec<_> = triangles(&side, ball.radius).into_iter().filter(shows).collect();
        let found = by_tile(
            surface,
            &triangles,
            ball,
            |_| true,
            |pieces| {
                let mut texels = vec![false; TILE_PIXELS];
                for piece in pieces {
                    let reach = reach(piece.triangle);
                    visit(surface, piece, ball, |index, _, from_centre| {
                        let (at, height) = beam.seen_along(from_centre);
                        texels[index] |=
                            height.abs() <= depth && at.cmpge(min - reach).all() && at.cmple(max + reach).all();
                    });
                }
                texels.contains(&true).then_some(texels)
            },
        );
        for (tile, texels) in found {
            match marked.get_mut(&tile) {
                Some(before) => before.iter_mut().zip(texels).for_each(|(before, new)| *before |= new),
                None => drop(marked.insert(tile, texels)),
            }
        }
    }
    let new = render_marked(surface, lie, image, depth, &triangles, &is_lit, Some(&marked));
    let mut tiles: BTreeMap<_, _> = layer.tiles().map(|(slot, tile, pixels)| ((slot, tile), pixels.clone())).collect();
    let mut new: BTreeMap<_, _> = new.tiles.into_iter().collect();
    for (tile, texels) in marked {
        let (old, new) = (tiles.remove(&tile), new.remove(&tile));
        let pixel = |of: &Option<Tile>, index: usize| of.as_ref().map_or([0; 4], |pixels| pixels[index]);
        let pixels = texels.iter().enumerate().map(|(i, &is_new)| pixel(if is_new { &new } else { &old }, i));
        let pixels: Vec<_> = pixels.collect();
        if old.as_ref().is_some_and(|old| **old == pixels) {
            tiles.extend(old.map(|old| (tile, old)));
        } else if pixels.iter().any(|pixel| pixel[3] > 0) {
            tiles.insert(tile, Arc::new(pixels));
        }
    }
    Rendered { tiles: tiles.into_iter().collect(), is_shared: false }
}

/// Of some tiles, the texels that are to be worked out.
type Marked = BTreeMap<(usize, usize), Vec<bool>>;

/// `marked`: `None` for all there are.
fn render_marked(
    surface: &Surface,
    lie: &Lie,
    image: &Image,
    depth: f32,
    triangles: &impl Fn(&Lie, f32) -> Vec<usize>,
    is_lit: &(impl Fn(&Lie, Vec3, f32, Vec3) -> bool + Sync),
    marked: Option<&Marked>,
) -> Rendered {
    let mut out: BTreeMap<(usize, usize), Reached> = BTreeMap::new();
    let mut shared = 0;
    for side in lie.sides() {
        let ball = image.ball(&side, depth);
        let triangles = triangles(&side, ball.radius);
        for (tile, pixels) in render_side(surface, &side, image, depth, ball, &triangles, is_lit, marked) {
            let Some(before) = out.get_mut(&tile) else {
                out.insert(tile, pixels);
                continue;
            };
            for (before, new) in before.iter_mut().zip(pixels) {
                // also between the letters, where the other side's would show otherwise
                if before.is_none() {
                    *before = new;
                } else if new.is_some_and(|new| new[3] > 0) {
                    shared += 1;
                }
            }
        }
    }
    let is_seen = |pixel: &Pixel| pixel[3] > 0;
    let painted = out.values().flatten().flatten().filter(|pixel| is_seen(pixel)).count();
    let is_shared = shared as f32 > painted as f32 * SHARED;
    let tiles = out.into_iter().filter(|(_, pixels)| pixels.iter().flatten().any(is_seen));
    let plain = |pixels: Reached| Arc::new(pixels.into_iter().map(Option::unwrap_or_default).collect());
    Rendered { tiles: tiles.map(|(tile, pixels)| (tile, plain(pixels))).collect(), is_shared }
}

/// The pixels of a tile; `None` where the box does not reach.
type Reached = Vec<Option<Pixel>>;

#[allow(clippy::too_many_arguments, reason = "it is a part of `render_marked`")]
fn render_side(
    surface: &Surface,
    lie: &Lie,
    image: &Image,
    depth: f32,
    ball: Ball,
    triangles: &[usize],
    is_lit: &(impl Fn(&Lie, Vec3, f32, Vec3) -> bool + Sync),
    marked: Option<&Marked>,
) -> Vec<((usize, usize), Reached)> {
    let beam = Beam::of(lie, image.size, image.unit);
    let faces = |triangle: usize| surface.normal(triangle).dot(lie.facing);
    let facing: Vec<usize> = triangles.iter().copied().filter(|&triangle| faces(triangle) > TURNED_AWAY).collect();
    by_tile(
        surface,
        &facing,
        ball,
        |tile| marked.is_none_or(|marked| marked.contains_key(&tile)),
        |pieces| {
            let marked = marked.map(|marked| &marked[&pieces[0].tile]);
            // where several show the same texel, a step is the last to get it
            let (steps, plain): (Vec<_>, Vec<_>) = pieces.iter().partition(|piece| faces(piece.triangle) <= STEEP);
            let ordered: Vec<_> = plain.into_iter().chain(steps).collect();
            let bands = by_band(surface, &ordered, |first, pieces| {
                let mut pixels = vec![None; BAND_PIXELS];
                for piece in pieces {
                    let normal = surface.normal(piece.triangle);
                    let footprint = surface.triangles[piece.triangle].texel * beam.per_length.max_element();
                    visit(surface, piece, ball, |index, _, from_centre| {
                        if marked.is_some_and(|marked| !marked[index]) {
                            return;
                        }
                        let index = index - first;
                        let (at, height) = beam.seen_along(from_centre);
                        if height.abs() > depth || pixels[index].is_some_and(|pixel: Pixel| pixel[3] > 0) {
                            return;
                        }
                        // the edge fades out a little further on
                        let is_inside = (at - beam.half).abs().cmple(beam.half + 2.0 * footprint.max(1.0)).all();
                        let (colour, alpha) = image.colour(at, footprint, lie.is_straight());
                        let alpha = (alpha * 255.0 + 0.5) as u8;
                        if (alpha > 0 || is_inside && lie.both_sides)
                            && is_lit(lie, lie.centre + from_centre, height, normal)
                        {
                            pixels[index] =
                                Some(if alpha > 0 { [colour[0], colour[1], colour[2], alpha] } else { [0; 4] });
                        }
                    });
                }
                pixels
            });
            bands.iter().flatten().any(Option::is_some).then(|| bands.concat())
        },
    )
}

/// What a selection on the textures selects of a picture of this size: each pixel what the nearest texel is that shows
/// the picture. So it goes on as at the edge where the surface has ended. The rest is as for [`render`].
pub fn selected_on(
    surface: &Surface,
    lie: &Lie,
    size: [u32; 2],
    selection: &Selection,
    depth: f32,
    triangles: impl Fn(&Lie, f32) -> Vec<usize>,
    is_lit: impl Fn(&Lie, Vec3, f32, Vec3) -> bool + Sync,
) -> PictureMask {
    let width = full(size)[0] as usize;
    let mut amounts = vec![0; width * size[1] as usize];
    for side in lie.sides() {
        let beam = Beam::new(&side, size);
        let radius = (beam.half / beam.per_length).extend(depth).length();
        let mut triangles = triangles(&side, radius);
        triangles.retain(|&triangle| surface.normal(triangle).dot(side.facing) > TURNED_AWAY);
        let ball = Ball { centre: side.centre, radius };
        let found = by_tile(
            surface,
            &triangles,
            ball,
            |_| true,
            |pieces| {
                let bands = by_band(surface, &pieces.iter().collect::<Vec<_>>(), |_, pieces| {
                    let mut found = Vec::new();
                    for piece in pieces {
                        let mask = selection.tile(piece.tile);
                        let normal = surface.normal(piece.triangle);
                        // what paint runs into beside an island is seen nowhere
                        visit_covered(surface, piece, ball, |index, _, from_centre| {
                            let (at, height) = beam.seen_along(from_centre);
                            let is_inside = at.cmpge(Vec2::ZERO).all() && at.cmplt(beam.half * 2.0).all();
                            if height.abs() <= depth
                                && is_inside
                                && is_lit(&side, side.centre + from_centre, height, normal)
                            {
                                found.push(([at.x as u32, at.y as u32], mask.map_or(0, |mask| mask[index])));
                            }
                        });
                    }
                    found
                });
                Some(bands.concat())
            },
        );
        let mut known = vec![None; amounts.len()];
        for ([x, y], amount) in found.into_iter().flat_map(|(_, found)| found) {
            let known = &mut known[y as usize * width + x as usize];
            *known = Some(known.unwrap_or(0).max(amount));
        }
        for (amount, of_side) in amounts.iter_mut().zip(nearest(&known, width, size)) {
            *amount = of_side.max(*amount);
        }
    }
    PictureMask::new(size, |index| amounts.get(index).copied().unwrap_or(0))
}

/// For each pixel what is known of the nearest one; 0 if nothing is. `width`: of the rows, of which only the start is used.
fn nearest(known: &[Option<u8>], width: usize, size: [u32; 2]) -> Vec<u8> {
    let [columns, rows] = size.map(|side| side as i32);
    // the way to the nearest pixel, as far as it has been found
    let mut ways: Vec<Option<[i32; 2]>> = known.iter().map(|known| known.map(|_| [0, 0])).collect();
    let length = |way: Option<[i32; 2]>| way.map_or(i64::MAX, |[x, y]| i64::from(x).pow(2) + i64::from(y).pow(2));
    let index = |x: i32, y: i32| y as usize * width + x as usize;
    // down and then up again, each row to both sides
    for direction in [1, -1] {
        for y in 0..rows {
            let y = if direction == 1 { y } else { rows - 1 - y };
            let mut look = |x: i32, beside: &[[i32; 2]]| {
                for &[right, down] in beside {
                    let (from_x, from_y) = (x + right, y + down);
                    if !(0..columns).contains(&from_x) || !(0..rows).contains(&from_y) {
                        continue;
                    }
                    let way = ways[index(from_x, from_y)].map(|[x, y]| [x + right, y + down]);
                    if length(way) < length(ways[index(x, y)]) {
                        ways[index(x, y)] = way;
                    }
                }
            };
            (0..columns).for_each(|x| look(x, &[[-1, 0], [-1, -direction], [0, -direction], [1, -direction]]));
            (0..columns).rev().for_each(|x| look(x, &[[1, 0]]));
        }
    }
    let of = |(at, way): (usize, &Option<[i32; 2]>)| {
        let [right, down] = (*way)?;
        known[(at as i64 + i64::from(down) * width as i64 + i64::from(right)) as usize]
    };
    ways.iter().enumerate().map(|pixel| of(pixel).unwrap_or(0)).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::Triangle;

    const RED: Pixel = [200, 0, 0, 255];
    const BLUE: Pixel = [0, 0, 200, 255];
    pub const SIZES: [[u32; 2]; 3] = [[512, 256], [256, 256], [256, 256]];

    /// A box, 2 m wide, 1 m high and 2 m deep (towards the rear). Its right side is on two slots: the front half on slot 0
    /// and the rear half on slot 1, turned by a quarter. The left side is on the lower half of slot 0. Slot 2 has a wall
    /// 0.1 m inside the right one, facing the same way. All have 256 texels a metre or 128.
    pub fn a_box() -> Surface {
        let mut triangles = Vec::new();
        let mut wall = |slot: usize, corners: [[f32; 3]; 4], uvs: [[f32; 2]; 4]| {
            for [a, b, c] in [[0, 1, 2], [0, 2, 3]] {
                let (corners, uvs) = ([a, b, c].map(|i| corners[i].into()), [a, b, c].map(|i| uvs[i].into()));
                triangles.push(Triangle { slot, uvs, corners });
            }
        };
        // from the right one looks along -x and sees the front, -z, on the right
        let right = |x: f32, rear: f32, front: f32| [[x, 1.0, rear], [x, 0.0, rear], [x, 0.0, front], [x, 1.0, front]];
        let (upper, lower) =
            ([[0.0, 0.0], [0.0, 0.5], [0.5, 0.5], [0.5, 0.0]], [[0.0, 0.5], [0.0, 1.0], [1.0, 1.0], [1.0, 0.5]]);
        wall(0, right(1.0, 0.0, -1.0), upper);
        wall(1, right(1.0, 1.0, 0.0), [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
        wall(2, right(0.9, 1.0, -1.0), [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]);
        wall(0, [[-1.0, 1.0, -1.0], [-1.0, 0.0, -1.0], [-1.0, 0.0, 1.0], [-1.0, 1.0, 1.0]], lower);
        Surface::new(&SIZES, triangles)
    }

    /// Red on the left and blue on the right, twice as wide as high.
    pub fn two_colours() -> Image {
        let pixels: Vec<_> = (0..64 * 32).map(|i| if i % 64 < 32 { RED } else { BLUE }).collect();
        Image::new(&pixels, [64, 32], 32.0)
    }

    /// The document of the box with [`two_colours`] on a layer of its own.
    pub fn with_an_object(lie: Lie) -> crate::Document {
        let slot = |size: [u32; 2]| {
            crate::Slot::new("camo".into(), size, vec![[100, 100, 100, 255]; (size[0] * size[1]) as usize]).unwrap()
        };
        let mut document = crate::Document::new(SIZES.map(slot).to_vec());
        let surface = Arc::new(a_box());
        document.set_surface(surface);
        let (object, rendered) = object(lie);
        document.add_object("Crest".into(), object, rendered);
        document.commit();
        document
    }

    pub fn object(lie: Lie) -> (Placed, Rendered) {
        let content = Content::Picture(Picture { name: "crest.png".into(), file: Arc::new(vec![1, 2, 3]) });
        let extent = two_colours().extent();
        (Placed { content, lie, extent, view: serde_json::json!({ "doors": [0, 1] }) }, rendered(&lie, INSIDE).0)
    }

    pub fn on_the_right() -> Lie {
        let centre = Vec3::new(1.0, 0.5, 0.0);
        Lie {
            slot: None,
            centre,
            facing: Vec3::X,
            turn: 0.0,
            size: 0.5,
            stretch: 1.0,
            flips: [false; 2],
            both_sides: false,
        }
    }

    fn rendered(lie: &Lie, is_lit: impl Fn(&Lie, Vec3, f32, Vec3) -> bool + Sync) -> (Rendered, Surface) {
        let surface = a_box();
        let all: Vec<usize> = (0..surface.triangles.len()).collect();
        (render(&surface, lie, &two_colours(), 0.3, |_, _| all.clone(), is_lit), surface)
    }

    /// The slot and the texel at a place of the surface that faces a direction.
    pub fn texel_at(surface: &Surface, place: Vec3, facing: Vec3) -> (usize, [u32; 2]) {
        let found = surface.triangles.iter().find_map(|triangle| {
            let [across, down] = triangle.steps?;
            let way = place - triangle.corners[0];
            let at = triangle.at[0]
                + Vec2::new(way.dot(across) / across.length_squared(), way.dot(down) / down.length_squared());
            let is_here = triangle.normal.dot(facing) > 0.9 && way.dot(triangle.normal).abs() < 1e-3;
            (is_here && triangle.nearest(at).0 == 0.0).then_some((triangle.slot, [at.x as u32, at.y as u32]))
        });
        found.expect("a place on the surface")
    }

    fn colour_at(rendered: &Rendered, surface: &Surface, place: Vec3, facing: Vec3) -> Pixel {
        let (slot, [x, y]) = texel_at(surface, place, facing);
        let tile = (y / 256 * surface.sizes[slot][0].div_ceil(256) + x / 256) as usize;
        let pixels = rendered.tiles.iter().find(|(number, _)| *number == (slot, tile));
        pixels.map_or([0; 4], |(_, pixels)| pixels[(y % 256 * 256 + x % 256) as usize])
    }

    pub const INSIDE: fn(&Lie, Vec3, f32, Vec3) -> bool = |_, place, _, _| place.x.abs() > 0.95;

    #[test]
    fn a_changed_part_of_a_picture_is_worked_out_like_the_whole() {
        let surface = a_box();
        let all: Vec<usize> = (0..surface.triangles.len()).collect();
        for lie in [
            on_the_right(),
            Lie { both_sides: true, turn: 0.4, size: 0.9, ..on_the_right() },
            Lie { stretch: 0.4, turn: 0.4, size: 0.9, ..on_the_right() },
        ] {
            let document = with_an_object(lie);
            let layer = &document.layers()[1];
            // a hole, a green spot and something half see-through, from pixel 10, 5 to 40, 20
            let changed = |i: usize| match (i % 64, i / 64) {
                (10..15, 5..12) => [0; 4],
                (30..40, 8..20) => [0, 200, 0, 255],
                (15..20, 12..20) => [9, 9, 9, 100],
                (..32, _) => RED,
                _ => BLUE,
            };
            let image = Image::new(&(0..64 * 32).map(changed).collect::<Vec<_>>(), [64, 32], 32.0);
            let whole = render(&surface, &lie, &image, 0.3, |_, _| all.clone(), INSIDE);
            let within = [Vec2::new(10.0, 5.0), Vec2::new(40.0, 20.0)];
            let again = render_again(&surface, &lie, &image, 0.3, |_, _| all.clone(), INSIDE, within, layer);
            assert!(!whole.tiles.is_empty() && whole.tiles == again.tiles);
            let nothing = [Vec2::splat(-900.0), Vec2::splat(-800.0)];
            let same = render_again(&surface, &lie, &image, 0.3, |_, _| all.clone(), INSIDE, nothing, layer);
            assert!(same.tiles.iter().zip(layer.tiles()).all(|(new, (.., old))| Arc::ptr_eq(&new.1, old)));
        }
    }

    #[test]
    fn stretched_and_straight_it_fills_its_place_up_to_the_edges() {
        // 200 x 100 texels from 20, 30 on, each pixel much larger than one of them; and the same on its side
        let turned = |turn: f32, size: f32, stretch: f32| {
            let (centre, facing) = (Vec3::new(120.0, 80.0, 0.0), Vec3::Z);
            Lie { slot: Some(1), centre, facing, turn, size, stretch, ..on_the_right() }
        };
        let (flat, picture) = (Surface::flat(&SIZES), Image::new(&[RED, BLUE], [2, 1], 1.0));
        for (lie, blue_at) in [(turned(0.0, 100.0, 1.0), [215, 35]), (turned(FRAC_PI_2, 200.0, 0.25), [25, 125])] {
            let out = render(&flat, &lie, &picture, 1.0, |_, _| vec![2, 3], |_, _, _, _| true);
            let [(_, pixels)] = &out.tiles[..] else { panic!("not one tile") };
            let is_right = |i: usize| {
                let is_inside = (20..220).contains(&(i % 256)) && (30..130).contains(&(i / 256));
                pixels[i][3] == if is_inside { 255 } else { 0 }
            };
            assert!((0..256 * 256).all(is_right));
            assert_eq!([pixels[blue_at[1] * 256 + blue_at[0]], pixels[35 * 256 + 25]], [BLUE, RED]);
        }
    }

    #[test]
    fn it_crosses_from_one_slot_to_another() {
        let (rendered, surface) = rendered(&on_the_right(), INSIDE);
        let at = |y, z| colour_at(&rendered, &surface, Vec3::new(1.0, y, z), Vec3::X);
        // the reader's left is the rear, on slot 1
        assert_eq!([at(0.5, 0.3), at(0.3, 0.03), at(0.7, -0.03), at(0.5, -0.45)], [RED, RED, BLUE, BLUE]);
        assert_eq!([at(0.5, 0.55), at(0.2, 0.1), at(0.8, -0.1), at(0.5, -0.55)], [[0; 4]; 4]);
        let slots: BTreeSet<_> = rendered.tiles.iter().map(|((slot, _), _)| *slot).collect();
        assert_eq!((slots, rendered.is_shared), (BTreeSet::from([0, 1]), false));
    }

    #[test]
    fn nothing_reaches_the_far_side_or_what_is_covered() {
        // so deep that the other side is within reach
        let surface = a_box();
        let all: Vec<usize> = (0..surface.triangles.len()).collect();
        let place = |is_lit: &(dyn Fn(&Lie, Vec3, f32, Vec3) -> bool + Sync)| {
            render(&surface, &on_the_right(), &two_colours(), 5.0, |_, _| all.clone(), is_lit)
        };
        let open = place(&|_, _, _, _| true);
        let left = Vec3::new(-1.0, 0.5, 0.2);
        assert_eq!(colour_at(&open, &surface, left, Vec3::NEG_X), [0; 4], "it faces the other way");
        assert_eq!(colour_at(&open, &surface, Vec3::new(0.9, 0.5, 0.2), Vec3::X), RED, "nothing said it is covered");
        let covered = place(&INSIDE);
        assert!(covered.tiles.iter().all(|((slot, _), _)| *slot != 2));
        assert_eq!(colour_at(&covered, &surface, Vec3::new(1.0, 0.5, 0.2), Vec3::X), RED);
    }

    /// The left half, where the picture is red, comes back from the texels however it lies, and goes on where the wall has
    /// ended.
    #[test]
    fn what_is_selected_of_it_comes_back_from_the_texels() {
        let surface = a_box();
        let all: Vec<usize> = (0..surface.triangles.len()).collect();
        let half = PictureMask::new([64, 32], |index| if index % 64 < 32 { 255 } else { 0 });
        let lie = |change: fn(&mut Lie)| {
            let mut lie = on_the_right();
            change(&mut lie);
            lie
        };
        for lie in [
            on_the_right(),
            lie(|lie| (lie.turn, lie.flips) = (0.4, [true, false])),
            lie(|lie| (lie.both_sides, lie.turn) = (true, -0.3)),
            lie(|lie| (lie.stretch, lie.turn, lie.size) = (0.5, 0.4, 0.7)),
            lie(|lie| (lie.centre.y, lie.size) = (0.95, 0.4)),
            lie(|lie| {
                (lie.slot, lie.facing, lie.centre, lie.size) = (Some(1), Vec3::Z, Vec3::new(90.0, 60.0, 0.0), 90.0)
            }),
        ] {
            let flat = Surface::flat(&SIZES);
            let (surface, all) = if lie.slot.is_some() { (&flat, vec![2, 3]) } else { (&surface, all.clone()) };
            let is_lit: &(dyn Fn(&Lie, Vec3, f32, Vec3) -> bool + Sync) =
                if lie.slot.is_some() { &|_, _, _, _| true } else { &INSIDE };
            let rendered = render(surface, &lie, &half.image(), 0.3, |_, _| all.clone(), is_lit);
            let selection = Selection::of_picture(&SIZES, lie, half.clone(), rendered).unwrap();
            assert!(selection.mask_on(&lie).unwrap().is_same(&half));
            assert!(selection.mask_on(&Lie { turn: 1.0, ..lie }).is_none(), "it was moved since");
            assert!(selection.inverted().unwrap().mask_on(&lie).unwrap().amount([0, 0]) == 0);
            let back = selected_on(surface, &lie, [64, 32], &selection, 0.3, |_, _| all.clone(), is_lit);
            for (x, y) in [0, 10, 30, 33, 50, 63].into_iter().flat_map(|x| [0, 15, 31].map(|y| (x, y))) {
                assert_eq!(back.amount([x, y]) > 127, x < 32, "{lie:?} {x} {y}");
            }
        }
    }

    #[test]
    fn it_is_readable_on_both_sides() {
        let lie = Lie { both_sides: true, turn: 0.3, ..on_the_right() };
        let (rendered, surface) = rendered(&lie, INSIDE);
        let at = |x: f32, y, z| colour_at(&rendered, &surface, Vec3::new(x, y, z), Vec3::X * x);
        // red is on the reader's left: at the rear on the right side, at the front on the left side
        assert_eq!([at(1.0, 0.5, 0.2), at(1.0, 0.5, -0.2)], [RED, BLUE]);
        assert_eq!([at(-1.0, 0.5, 0.2), at(-1.0, 0.5, -0.2)], [BLUE, RED]);
        // clockwise by the reader on the right, so the front is lower, and so it is on the other side
        for side in [1.0, -1.0] {
            assert_eq!([at(side, 0.28, -0.4), at(side, 0.72, -0.4)].map(|pixel| pixel[3]), [255, 0]);
        }
        assert!(!rendered.is_shared);
    }

    #[test]
    fn where_both_sides_share_the_texture_the_first_one_has_it() {
        // two sides on the same place of the texture
        let uvs = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0]].map(Vec2::from);
        let right = [[1.0, 1.0, 1.0], [1.0, -1.0, 1.0], [1.0, -1.0, -1.0]].map(Vec3::from);
        let left = right.map(mirrored);
        let turned = |[a, b, c]: [Vec3; 3]| [a, c, b];
        let triangles = vec![
            Triangle { slot: 0, uvs, corners: right },
            Triangle { slot: 0, uvs: [uvs[0], uvs[2], uvs[1]], corners: turned(left) },
        ];
        let surface = Surface::new(&[[256, 256]], triangles);
        let centre = Vec3::new(1.0, -0.4, 0.4);
        let lie = Lie { centre, both_sides: true, size: 0.4, ..on_the_right() };
        // half of it is see-through: the other side's does not show there either
        let half: Vec<_> = (0..64 * 32).map(|i| if i % 64 < 40 { RED } else { [0; 4] }).collect();
        for image in [two_colours(), Image::new(&half, [64, 32], 32.0)] {
            let render = |lie: &Lie| render(&surface, lie, &image, 0.1, |_, _| vec![0, 1], |_, _, _, _| true);
            let (both, one) = (render(&lie), render(&Lie { both_sides: false, ..lie }));
            assert_eq!((both.is_shared, one.is_shared), (true, false));
            assert!(both.tiles == one.tiles);
        }
    }

    #[test]
    fn it_turns_and_flips_as_one_reads_it() {
        let at = |lie: &Lie, y, z| {
            let (rendered, surface) = rendered(lie, INSIDE);
            colour_at(&rendered, &surface, Vec3::new(1.0, y, z), Vec3::X)
        };
        let quarter = Lie { turn: std::f32::consts::FRAC_PI_2, ..on_the_right() };
        assert_eq!([at(&quarter, 0.7, 0.1), at(&quarter, 0.3, 0.1)], [RED, BLUE], "the left end is up");
        let flipped = Lie { flips: [true, false], ..on_the_right() };
        assert_eq!([at(&flipped, 0.5, 0.2), at(&flipped, 0.5, -0.2)], [BLUE, RED]);
    }

    #[test]
    fn flat_on_a_texture_it_keeps_every_pixel() {
        let surface = Surface::flat(&SIZES);
        let centre = Vec3::new(260.0, 100.0, 0.0);
        let lie = Lie { slot: Some(0), centre, facing: Vec3::Z, size: 32.0, ..on_the_right() };
        let rendered = render(&surface, &lie, &two_colours(), 1.0, |_, _| vec![0, 1], |_, _, _, _| true);
        let count = |colour| rendered.tiles.iter().flat_map(|(_, tile)| tile.iter()).filter(|p| **p == colour).count();
        assert_eq!((rendered.tiles.len(), count(RED), count(BLUE)), (2, 32 * 32, 32 * 32));
    }

    #[test]
    fn a_large_picture_is_averaged_and_not_picked_from() {
        // stripes one pixel wide, at an eighth of the size
        let pixels: Vec<Pixel> = (0..256 * 256).map(|i| [(i % 2) as u8 * 255, 0, 0, 255]).collect();
        let image = Image::new(&pixels, [256, 256], 256.0);
        let surface = Surface::flat(&SIZES);
        let lie =
            Lie { slot: Some(1), centre: Vec3::new(99.3, 99.7, 0.0), facing: Vec3::Z, size: 32.0, ..on_the_right() };
        let rendered = render(&surface, &lie, &image, 1.0, |_, _| vec![2, 3], |_, _, _, _| true);
        let inside = rendered.tiles[0].1[100 * 256 + 100];
        assert!((186..=190).contains(&inside[0]), "{inside:?} is not half the light");
    }
}

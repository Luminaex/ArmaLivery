//! Text and pictures that lie on a layer and can still be changed: what they are, where they lie, and the pixels that come
//! of it.
//!
//! They are projected straight onto the surface, as a slide projector would. Only what faces the projector gets paint, and
//! only where nothing is in the way.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Result, ensure};
use glam::{Mat3, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::cutout::mixed;
use crate::mips;
use crate::surface::Surface;
use crate::symmetry::mirrored;
use crate::texels::{Ball, by_tile, visit};
use crate::tiles::{Pixel, TILE_PIXELS, Tile};
use crate::tip::upright;

/// Surfaces that turn away further than this (cosine of the angle) get no paint: it would be stretched beyond
/// recognition.
const FACING: f32 = 0.15;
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
    /// Width and height of the content, in multiples of [`Lie::size`].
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

impl Lie {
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
        let is_finite = self.centre.is_finite() && self.turn.is_finite() && self.size.is_finite() && self.size > 0.0;
        ensure!(is_finite && self.facing.is_normalized(), "it lies nowhere");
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

    /// The colour at a place in pixels of the largest version, and its alpha from 0 to 1. `footprint`: this many of
    /// these pixels fall on one that is painted.
    fn colour(&self, at: Vec2, footprint: f32) -> (Pixel, f32) {
        let level = ((footprint.max(1.0).log2() + 1.0 - HALVE_AT) as usize).min(self.levels.len() - 1);
        let (pixels, [width, height]) = &self.levels[level];
        mixed(at / (1 << level) as f32, |x, y| {
            let is_inside = (0..*width as i32).contains(&x) && (0..*height as i32).contains(&y);
            if is_inside { pixels[y as usize * *width as usize + x as usize] } else { [0; 4] }
        })
    }
}

/// Projects an image onto the surface.
///
/// `triangles`: for a side, those that may get some of it. `depth`: how far before and behind its middle the image
/// reaches. `is_lit`: whether nothing is in the way of a place that has this height over the middle, for a side.
pub fn render(
    surface: &Surface,
    lie: &Lie,
    image: &Image,
    depth: f32,
    triangles: impl Fn(&Lie, f32) -> Vec<usize>,
    is_lit: impl Fn(&Lie, Vec3, f32) -> bool + Sync,
) -> Rendered {
    let mut out: BTreeMap<(usize, usize), Reached> = BTreeMap::new();
    let mut shared = 0;
    for side in lie.sides() {
        let half = image.extent() * side.size / 2.0;
        let radius = half.extend(depth).length();
        let triangles = triangles(&side, radius);
        for (tile, pixels) in render_side(surface, &side, image, depth, radius, &triangles, &is_lit) {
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

fn render_side(
    surface: &Surface,
    lie: &Lie,
    image: &Image,
    depth: f32,
    radius: f32,
    triangles: &[usize],
    is_lit: &(impl Fn(&Lie, Vec3, f32) -> bool + Sync),
) -> Vec<((usize, usize), Reached)> {
    let to_image = lie.axes().transpose();
    let per_length = image.unit / lie.size;
    let flip = Vec2::from(lie.flips.map(|is_flipped| if is_flipped { -1.0 } else { 1.0 }));
    let facing: Vec<usize> =
        triangles.iter().copied().filter(|&t| surface.normal(t).dot(lie.facing) > FACING).collect();
    let ball = Ball { centre: lie.centre, radius };
    let half = image.size / 2.0;
    by_tile(
        surface,
        &facing,
        ball,
        |_| true,
        |pieces| {
            let (mut pixels, mut is_any) = (vec![None; TILE_PIXELS], false);
            for piece in pieces {
                let footprint = surface.triangles[piece.triangle].texel * per_length;
                visit(surface, piece, ball, |index, _, from_centre| {
                    let within = to_image * from_centre;
                    if within.z.abs() > depth || pixels[index].is_some_and(|pixel: Pixel| pixel[3] > 0) {
                        return;
                    }
                    let at = within.truncate() * per_length * flip;
                    // the edge fades out a little further on
                    let is_inside = at.abs().cmple(half + 2.0 * footprint.max(1.0)).all();
                    let at = at + half;
                    let (colour, alpha) = image.colour(at, footprint);
                    let alpha = (alpha * 255.0 + 0.5) as u8;
                    if (alpha > 0 || is_inside && lie.both_sides) && is_lit(lie, lie.centre + from_centre, within.z) {
                        pixels[index] = Some(if alpha > 0 { [colour[0], colour[1], colour[2], alpha] } else { [0; 4] });
                        is_any = true;
                    }
                });
            }
            is_any.then_some(pixels)
        },
    )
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
        Lie { slot: None, centre, facing: Vec3::X, turn: 0.0, size: 0.5, flips: [false; 2], both_sides: false }
    }

    fn rendered(lie: &Lie, is_lit: impl Fn(&Lie, Vec3, f32) -> bool + Sync) -> (Rendered, Surface) {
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

    pub const INSIDE: fn(&Lie, Vec3, f32) -> bool = |_, place, _| place.x.abs() > 0.95;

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
        let place = |is_lit: &(dyn Fn(&Lie, Vec3, f32) -> bool + Sync)| {
            render(&surface, &on_the_right(), &two_colours(), 5.0, |_, _| all.clone(), is_lit)
        };
        let open = place(&|_, _, _| true);
        let left = Vec3::new(-1.0, 0.5, 0.2);
        assert_eq!(colour_at(&open, &surface, left, Vec3::NEG_X), [0; 4], "it faces the other way");
        assert_eq!(colour_at(&open, &surface, Vec3::new(0.9, 0.5, 0.2), Vec3::X), RED, "nothing said it is covered");
        let covered = place(&INSIDE);
        assert!(covered.tiles.iter().all(|((slot, _), _)| *slot != 2));
        assert_eq!(colour_at(&covered, &surface, Vec3::new(1.0, 0.5, 0.2), Vec3::X), RED);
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
            let render = |lie: &Lie| render(&surface, lie, &image, 0.1, |_, _| vec![0, 1], |_, _, _| true);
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
        let rendered = render(&surface, &lie, &two_colours(), 1.0, |_, _| vec![0, 1], |_, _, _| true);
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
        let rendered = render(&surface, &lie, &image, 1.0, |_, _| vec![2, 3], |_, _, _| true);
        let inside = rendered.tiles[0].1[100 * 256 + 100];
        assert!((186..=190).contains(&inside[0]), "{inside:?} is not half the light");
    }
}

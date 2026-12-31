//! What a dab leaves behind: a round spot, or a picture of how much paint goes where.
//!
//! The chalk, sponge and spatter tips and the noise under them are adapted from PhotoCraft
//! (crates/paint/src/procedural.rs), Copyright (c) 2026 ArtCraft Team and the PhotoCraft contributors, MIT OR Apache-2.0.
//! Changed: grains that do not depend on the picture's size, other proportions, pictures of bytes.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use anyhow::{Result, ensure};
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::random::random;

/// Side of the generated pictures.
const BUILT_IN_SIDE: usize = 512;
/// Larger pictures are reduced to this side.
const LARGEST_SIDE: usize = 1024;
/// Pictures may not be larger than this in the first place.
const MAX_SOURCE_SIDE: usize = 4096;
/// Surfaces steeper than this (sine of the angle) are walls, on which a tip stands upright.
pub const WALL: f32 = 0.9;

#[derive(Clone)]
pub enum Tip {
    Round {
        /// Share of the radius that is painted in full, 0 to 1.
        hardness: f32,
    },
    /// The dab's radius is half the picture's side.
    Image(Arc<TipImage>),
}

/// A square picture of how much paint goes where, in several sizes.
pub struct TipImage {
    /// Each half the size of the one before, down to a single pixel.
    levels: Vec<Level>,
    /// How far from the middle there is paint; 1 is the middle of a side.
    extent: f32,
}

pub(crate) struct Level {
    side: usize,
    /// With a border of zeros, one wide.
    values: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BuiltIn {
    Square,
    Chalk,
    Sponge,
    Spatter,
    Grain,
}

impl BuiltIn {
    pub const ALL: [Self; 5] = [Self::Square, Self::Chalk, Self::Sponge, Self::Spatter, Self::Grain];

    pub fn label(self) -> &'static str {
        match self {
            Self::Square => "Square",
            Self::Chalk => "Chalk",
            Self::Sponge => "Sponge",
            Self::Spatter => "Spatter",
            Self::Grain => "Grain",
        }
    }
}

impl Tip {
    /// How far from its centre a dab can leave paint.
    pub fn reach(&self, radius: f32) -> f32 {
        match self {
            Self::Round { .. } => radius,
            Self::Image(image) => radius * image.extent,
        }
    }
}

impl TipImage {
    /// `amounts`: rows from the top, 0 for no paint and 255 for full. What is not square is put in the middle of a square.
    pub fn new(amounts: &[u8], [width, height]: [usize; 2]) -> Result<Self> {
        let longest = width.max(height);
        ensure!(width.min(height) > 0 && amounts.len() == width * height, "the picture is not complete");
        ensure!(longest <= MAX_SOURCE_SIDE, "the picture is {width} x {height}; {MAX_SOURCE_SIDE} is the most");
        ensure!(amounts.iter().any(|&amount| amount > 0), "the picture is empty, so it would not paint anything");
        let mut square = vec![0.0; longest * longest];
        let (left, top) = ((longest - width) / 2, (longest - height) / 2);
        for (y, row) in amounts.chunks(width).enumerate() {
            let start = (top + y) * longest + left;
            square[start..start + width].iter_mut().zip(row).for_each(|(to, &from)| *to = f32::from(from));
        }
        let side = longest.next_power_of_two().min(LARGEST_SIDE);
        // once along the rows and once along the columns
        let half_done = resize_and_turn(&square, longest, side);
        Ok(Self::with_levels(resize_and_turn(&half_done, longest, side), side))
    }

    pub fn built_in(which: BuiltIn) -> Self {
        let side = BUILT_IN_SIDE;
        let draw = drawing(which);
        let place = |i: usize| (i as f32 + 0.5) / side as f32 * 2.0 - 1.0;
        let values = (0..side * side).map(|i| draw(Vec2::new(place(i % side), place(i / side))) * 255.0);
        Self::with_levels(values.collect(), side)
    }

    fn with_levels(mut values: Vec<f32>, mut side: usize) -> Self {
        let from_middle = |i: usize| ((i as f32 + 0.5) / side as f32 * 2.0 - 1.0).abs() + 1.0 / side as f32;
        let used = (0..side * side).filter(|&i| values[i] >= 0.5);
        let extent = used.map(|i| Vec2::new(from_middle(i % side), from_middle(i / side)).length()).fold(0.0, f32::max);
        let mut levels = vec![Level::new(&values, side)];
        while side > 1 {
            let half = side / 2;
            let mean = |i: usize| {
                let first = (i / half * side + i % half) * 2;
                (values[first] + values[first + 1] + values[first + side] + values[first + side + 1]) / 4.0
            };
            values = (0..half * half).map(mean).collect();
            side = half;
            levels.push(Level::new(&values, side));
        }
        Self { levels, extent }
    }

    /// The smallest version that has a pixel for each of a dab's texels, if there is one. `texels`: along the dab's side.
    pub(crate) fn level_for(&self, texels: f32) -> &Level {
        let halvings = (self.levels[0].side as f32 / texels.max(1.0)).log2().max(0.0) as usize;
        &self.levels[halvings.min(self.levels.len() - 1)]
    }

    /// A version of at most `side` pixels, to be shown: its side and its rows from the top.
    pub fn small(&self, side: usize) -> (usize, Vec<u8>) {
        let last = &self.levels[self.levels.len() - 1];
        let level = self.levels.iter().find(|level| level.side <= side).unwrap_or(last);
        let rows = level.values.chunks(level.side + 2).skip(1).take(level.side);
        (level.side, rows.flat_map(|row| &row[1..=level.side]).copied().collect())
    }
}

impl Level {
    fn new(values: &[f32], side: usize) -> Self {
        let mut bordered = vec![0; (side + 2) * (side + 2)];
        for (y, row) in values.chunks(side).enumerate() {
            let start = (y + 1) * (side + 2) + 1;
            bordered[start..start + side].iter_mut().zip(row).for_each(|(to, from)| *to = (from + 0.5) as u8);
        }
        Self { side, values: bordered }
    }

    /// The amount of paint, 0 to 255, at a place from (-1, -1), the top left corner, to (1, 1); nothing beyond.
    pub fn at(&self, place: Vec2) -> f32 {
        if !(place.x.abs() <= 1.0 && place.y.abs() <= 1.0) {
            return 0.0;
        }
        let at = (place + 1.0) * (self.side as f32 / 2.0) + 0.5;
        let (x, y) = (at.x as usize, at.y as usize);
        let share = at - Vec2::new(x as f32, y as f32);
        let first = y * (self.side + 2) + x;
        let row = |start: usize| {
            let (left, right) = (f32::from(self.values[start]), f32::from(self.values[start + 1]));
            left + (right - left) * share.x
        };
        let (above, below) = (row(first), row(first + self.side + 2));
        above + (below - above) * share.y
    }
}

/// Resizes the rows of a square picture to `to` pixels, each the mean of what it covers, and makes columns of them.
/// The picture has rows of `from` pixels, any number of them.
fn resize_and_turn(values: &[f32], from: usize, to: usize) -> Vec<f32> {
    let rows = values.len() / from;
    let step = from as f32 / to as f32;
    let mut out = vec![0.0; to * rows];
    for (y, row) in values.chunks(from).enumerate() {
        for x in 0..to {
            let (start, end) = (x as f32 * step, (x + 1) as f32 * step);
            let covered = start as usize..(end.ceil() as usize).min(from);
            let sum: f32 = covered.map(|i| row[i] * (end.min(i as f32 + 1.0) - start.max(i as f32))).sum();
            out[x * rows + y] = (sum / step).clamp(0.0, 255.0);
        }
    }
    out
}

/// How a tip lies on a surface: the directions of its right and lower side. It stands upright on walls; on what is level,
/// its top points to the front.
pub fn upright(normal: Vec3) -> [Vec3; 2] {
    let up = if normal.y.abs() < WALL { Vec3::Y } else { Vec3::NEG_Z };
    let right = up.cross(normal).normalize();
    [right, right.cross(normal)]
}

/// The amount of paint, 0 to 1, at a place from (-1, -1) to (1, 1).
fn drawing(which: BuiltIn) -> Box<dyn Fn(Vec2) -> f32> {
    /// A disc whose radius wavers `waves` times on the way round.
    fn ragged_disc(at: Vec2, radius: f32, wavering: f32, waves: u32, sharpness: f32, seed: u64) -> f32 {
        let round = (at.y.atan2(at.x) + PI) / TAU * waves as f32;
        let edge = radius + wavering * noise(Vec2::new(round, 0.5), waves, seed);
        ((edge - at.length()) * sharpness).clamp(0.0, 1.0)
    }
    match which {
        // a little smaller than its picture, so that its edge can be smooth
        BuiltIn::Square => Box::new(|at| ((0.99 - at.abs().max_element()) * 128.0).clamp(0.0, 1.0)),
        BuiltIn::Chalk => Box::new(|at| {
            let grain = noise((at + 1.0) * 60.0, 120, 11);
            ragged_disc(at, 0.8, 0.18, 19, 8.0, 10) * ((grain - 0.22) * 6.0).clamp(0.15, 1.0)
        }),
        BuiltIn::Sponge => Box::new(|at| {
            let pores = layered_noise((at + 1.0) / 2.0, 6, 3, 21);
            ragged_disc(at, 0.78, 0.2, 16, 6.0, 20) * ((pores - 0.42) * 6.0).clamp(0.0, 1.0)
        }),
        BuiltIn::Spatter => {
            let drop = |i: u64| {
                let (turn, way) = (random(30, i, 0) * TAU, random(30, i, 1).sqrt() * 0.8);
                (Vec2::from_angle(turn) * way, 0.02 + 0.16 * random(30, i, 2).powi(3))
            };
            let drops: Vec<_> = (0..60).map(drop).collect();
            Box::new(move |at| {
                let amounts = drops.iter().map(|(middle, radius)| (radius - at.distance(*middle)) * 128.0 + 0.5);
                amounts.fold(0.0, f32::max).clamp(0.0, 1.0)
            })
        }
        // fine specks, fewer towards the edge
        BuiltIn::Grain => Box::new(|at| {
            let density = (1.0 - at.length()).max(0.0).sqrt() * 0.6;
            ((noise((at + 1.0) * 64.0, 128, 41) - (1.0 - density)) * 6.0).clamp(0.0, 1.0)
        }),
    }
}

/// Smooth noise from 0 to 1, which repeats after `period` cells.
fn noise(at: Vec2, period: u32, seed: u64) -> f32 {
    let cell = at.floor();
    let share = at - cell;
    let share = share * share * (3.0 - 2.0 * share);
    let value = |x: i32, y: i32| {
        let [x, y] = [cell.x as i32 + x, cell.y as i32 + y].map(|i| i.rem_euclid(period as i32) as u64);
        random(seed, y << 32 | x, 0)
    };
    let row = |y: i32| value(0, y) + (value(1, y) - value(0, y)) * share.x;
    row(0) + (row(1) - row(0)) * share.y
}

/// Noise with finer noise on it. `at`: 0 to 1; `cells`: of the coarsest one.
fn layered_noise(at: Vec2, cells: u32, layers: u32, seed: u64) -> f32 {
    let (mut sum, mut weights) = (0.0, 0.0);
    for layer in 0..layers {
        let (cells, weight) = (cells << layer, 0.5f32.powi(layer as i32));
        sum += noise(at * cells as f32, cells, seed + u64::from(layer)) * weight;
        weights += weight;
    }
    sum / weights
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mean(level: &Level) -> f32 {
        level.values.iter().map(|&value| u64::from(value)).sum::<u64>() as f32 / (level.side * level.side) as f32
    }

    #[test]
    fn built_in_tips_paint_within_their_picture_and_keep_their_strength_in_every_size() {
        for which in BuiltIn::ALL {
            let tip = TipImage::built_in(which);
            let full = mean(&tip.levels[0]);
            assert!((10.0..252.0).contains(&full), "{which:?}: {full}");
            assert!(tip.levels[0].values.iter().any(|&value| value > 240), "{which:?} is never full");
            for level in &tip.levels {
                assert!((mean(level) - full).abs() < 2.0, "{which:?} at {}: {}, not {full}", level.side, mean(level));
            }
            assert_eq!(tip.levels[0].values, TipImage::built_in(which).levels[0].values);
        }
    }

    #[test]
    fn a_picture_keeps_its_proportions_and_its_sides() {
        // full on the left half
        let amounts: Vec<u8> = (0..32).map(|i| if i % 8 < 4 { 255 } else { 0 }).collect();
        let tip = TipImage::new(&amounts, [8, 4]).unwrap();
        let level = tip.level_for(8.0);
        assert_eq!(level.side, 8);
        let at = |x: f32, y: f32| level.at(Vec2::new(x, y));
        assert_eq!((at(-0.5, 0.0), at(0.5, 0.0), at(-0.5, -0.8), at(-0.5, 0.8)), (255.0, 0.0, 0.0, 0.0));
        assert_eq!((at(-1.1, 0.0), at(f32::NAN, 0.0)), (0.0, 0.0));
        assert_eq!((tip.level_for(3.0).side, tip.level_for(0.1).side, tip.level_for(5000.0).side), (4, 1, 8));
        assert_eq!(tip.small(4).1.len(), 16);
        // the furthest it paints is the left end of the picture's upper and lower side
        assert!((tip.extent - Vec2::new(1.0, 0.5).length()).abs() < 1e-6);
    }

    #[test]
    fn pictures_that_cannot_be_tips_are_refused() {
        let problem = |amounts: &[u8], size| TipImage::new(amounts, size).err().unwrap().to_string();
        assert!(problem(&[0; 4], [2, 2]).contains("empty"));
        assert!(problem(&[9; 4], [3, 2]).contains("not complete"));
        assert!(problem(&[9; 5000], [5000, 1]).contains("5000 x 1"));
        let large = TipImage::new(&vec![255; 3000 * 2000], [3000, 2000]).unwrap();
        assert_eq!(large.levels[0].side, LARGEST_SIDE);
        assert!((mean(&large.levels[0]) - 170.0).abs() < 0.5);
    }

    #[test]
    fn tips_stand_upright_on_walls_and_point_forward_on_roofs() {
        assert_eq!(upright(Vec3::Z), [Vec3::X, Vec3::NEG_Y]);
        assert_eq!(upright(Vec3::NEG_X), [Vec3::Z, Vec3::NEG_Y]);
        assert_eq!(upright(Vec3::Y), [Vec3::X, Vec3::Z]);
        let [right, down] = upright(Vec3::new(0.6, 0.6, 0.4).normalize());
        assert!(right.y.abs() < 1e-6 && down.y < 0.0 && right.dot(down).abs() < 1e-6);
    }
}

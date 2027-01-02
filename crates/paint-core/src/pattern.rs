//! Where a layer's paint is seen if it is a wear of the surface: scratches, chips or grime. Patterns are laid through the space
//! that the model is in, so they go on across UV seams and have the same size everywhere.

use std::sync::{Arc, OnceLock, Weak};

use anyhow::{Result, ensure};
use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::surface::Surface;
use crate::texels::{Ball, by_tile, visit};
use crate::tiles::{TILE_PIXELS, tile_count};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PatternKind {
    Scratches,
    Chips,
    Grime,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pattern {
    pub kind: PatternKind,
    /// How much of the surface has it, 0 to 1.
    pub amount: f32,
    /// How large its pieces are, in metres.
    pub size: f32,
}

impl PatternKind {
    pub const ALL: [Self; 3] = [Self::Scratches, Self::Chips, Self::Grime];

    pub fn label(self) -> &'static str {
        match self {
            Self::Scratches => "scratches",
            Self::Chips => "chips",
            Self::Grime => "grime",
        }
    }
}

impl Pattern {
    /// In metres.
    pub const SIZES: [f32; 2] = [0.05, 2.0];

    pub fn new(kind: PatternKind) -> Self {
        Self { kind, amount: 0.4, size: 0.4 }
    }

    pub(crate) fn check(self) -> Result<()> {
        let Self { amount, size, .. } = self;
        let is_possible = (0.0..=1.0).contains(&amount) && (Self::SIZES[0]..=Self::SIZES[1]).contains(&size);
        ensure!(is_possible, "its pattern has an amount of {amount} and a size of {size} m");
        Ok(())
    }

    /// How much of the paint is seen at a place on the model. `texel`: how large a texel is there, so that edges are smooth.
    fn share(self, at: Vec3, texel: f32) -> f32 {
        let (Self { amount, size, .. }, at) = (self, at / self.size);
        // a soft step where `value` passes `edge`; noise changes by about 3 over its size
        let step = |edge: f32, value: f32, soft: f32| {
            let soft = soft.max(texel / size * 1.5);
            smooth(((value - edge) / (2.0 * soft) + 0.5).clamp(0.0, 1.0))
        };
        match self.kind {
            // longer up and down, as it runs
            PatternKind::Grime => step(0.76 - 0.52 * amount, clouds(at * Vec3::new(1.0, 0.45, 1.0), 5), 0.12),
            // small flakes, most of them where the paint has suffered
            PatternKind::Chips => {
                let worn = clouds(at, 2) - 0.5;
                step(0.8 - 0.36 * amount, clouds(at * 5.0 + 31.7, 3) + worn * 0.5, 0.004)
            }
            // lines where two sides of a stretched noise meet, broken off by another one
            PatternKind::Scratches => {
                let lines = SCRATCHES.iter().cycle().take(9).enumerate().map(|(number, &[along, aside, up])| {
                    let (own, shift) = (number as f32, number as f32 * 17.3 + 5.1);
                    let stretched = Vec3::new(at.dot(aside) * 5.0, at.dot(up) * 5.0, at.dot(along) * 0.2) + shift;
                    let here = noise(stretched);
                    // how far the line is, from how fast the noise changes across it
                    let slope = [Vec3::X, Vec3::Y].map(|way| (noise(stretched + way * 0.05) - here) / 0.05);
                    let from_line = (here - 0.5).abs() / slope[0].hypot(slope[1]).max(0.05);
                    // where it changes slowly the line is wide, or turns round
                    let is_straight = smooth(((slope[0].abs().min(slope[1].abs()) - 0.25) * 4.0).clamp(0.0, 1.0));
                    let is_there = step(0.68 - 0.6 * amount, clouds(at * 1.6 + shift * 2.0 + own, 2), 0.03);
                    // about 2 mm wide, or a texel if that is more
                    let width = (0.001f32.max(texel * 0.6) / size * 5.0).min(0.2);
                    is_there * is_straight * (1.0 - smooth((from_line / width - 0.5).clamp(0.0, 1.0)))
                });
                lines.fold(0.0, f32::max)
            }
        }
    }
}

/// Which way the scratches run, and two directions across. Most of them along the model.
const SCRATCHES: [[Vec3; 3]; 3] = [
    [Vec3::new(0.06, 0.1, 0.993), Vec3::new(0.998, 0.0, -0.06), Vec3::new(0.0, 0.995, -0.1)],
    [Vec3::new(-0.1, -0.24, 0.966), Vec3::new(0.995, 0.0, 0.103), Vec3::new(0.0, 0.97, 0.241)],
    [Vec3::new(0.25, 0.6, 0.76), Vec3::new(0.95, 0.0, -0.312), Vec3::new(0.0, 0.785, -0.62)],
];

fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// A number from 0 to 1 that changes smoothly, with new ones at every whole step.
fn noise(at: Vec3) -> f32 {
    let cell = at.floor();
    let [x, y, z] = (at - cell).to_array().map(smooth);
    let cell = cell.as_ivec3();
    let corner = |dx: i32, dy: i32, dz: i32| {
        let [x, y, z] = [cell.x + dx, cell.y + dy, cell.z + dz].map(|n| n as u32);
        let mut hash = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77) ^ z.wrapping_mul(0xC2B2_AE3D);
        hash = (hash ^ hash >> 15).wrapping_mul(0x2C1B_3C6D);
        hash = (hash ^ hash >> 12).wrapping_mul(0x297A_2D39);
        (hash ^ hash >> 15) as f32 / u32::MAX as f32
    };
    let mix = |a: f32, b: f32, share: f32| a + (b - a) * share;
    let row = |dy, dz| mix(corner(0, dy, dz), corner(1, dy, dz), x);
    mix(mix(row(0, 0), row(1, 0), y), mix(row(0, 1), row(1, 1), y), z)
}

/// Noise with finer and finer noise on it, 0 to 1 and mostly around the middle.
fn clouds(at: Vec3, octaves: i32) -> f32 {
    let (mut sum, mut whole) = (0.0, 0.0);
    for octave in 0..octaves {
        let weight = 0.5f32.powi(octave);
        sum += weight * noise(at * 2.03f32.powi(octave) + octave as f32 * 9.7);
        whole += weight;
    }
    sum / whole
}

/// A pattern on the texels of a model, worked out tile by tile.
pub(crate) struct Patterned {
    surface: Weak<Surface>,
    pattern: Pattern,
    /// By slot and tile, the share of each texel's paint that is seen.
    tiles: Vec<Vec<OnceLock<Vec<u8>>>>,
}

impl Patterned {
    /// `wanted`: the tiles that are looked at soon. Others are worked out when they are.
    pub fn new(surface: &Arc<Surface>, pattern: Pattern, wanted: impl Fn((usize, usize)) -> bool + Sync) -> Self {
        let tiles = surface.sizes.iter().map(|&size| (0..tile_count(size)).map(|_| OnceLock::new()).collect());
        let out = Self { surface: Arc::downgrade(surface), pattern, tiles: tiles.collect() };
        for ((slot, tile), shares) in shares(surface, pattern, wanted) {
            out.tiles[slot][tile].get_or_init(|| shares);
        }
        out
    }

    pub fn is_for(&self, surface: &Arc<Surface>, pattern: Pattern) -> bool {
        self.pattern == pattern && self.surface.as_ptr() == Arc::as_ptr(surface)
    }

    pub fn tile(&self, slot: usize, tile: usize) -> &[u8] {
        self.tiles[slot][tile].get_or_init(|| {
            let surface = self.surface.upgrade().expect("the document keeps its surface");
            let found = shares(&surface, self.pattern, |at| at == (slot, tile)).pop();
            found.map_or_else(|| vec![0; TILE_PIXELS], |(_, shares)| shares)
        })
    }
}

fn shares(
    surface: &Surface,
    pattern: Pattern,
    wanted: impl Fn((usize, usize)) -> bool + Sync,
) -> Vec<((usize, usize), Vec<u8>)> {
    let all: Vec<_> = (0..surface.triangles.len()).collect();
    by_tile(surface, &all, Ball::EVERYTHING, wanted, |pieces| {
        let mut out = vec![0; TILE_PIXELS];
        for piece in pieces {
            let texel = surface.triangles[piece.triangle].texel;
            visit(surface, piece, Ball::EVERYTHING, |index, _, at| {
                out[index] = (pattern.share(at, texel) * 255.0 + 0.5) as u8;
            });
        }
        Some(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How much of a square of 4 m has it.
    fn covered(pattern: Pattern) -> f32 {
        let texels = (0..250_000).map(|i| Vec3::new(0.3, (i % 500) as f32, (i / 500) as f32) * 0.008);
        texels.map(|at| pattern.share(at, 0.008)).sum::<f32>() / 250_000.0
    }

    /// Pictures of them go to `%TEMP%\ArmaLiveryScratch\patterns`.
    #[test]
    #[ignore = "makes pictures to look at"]
    fn draws_the_patterns() {
        let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("patterns");
        std::fs::create_dir_all(&folder).unwrap();
        for kind in PatternKind::ALL {
            let mut image = b"P5 1536 512 255\n".to_vec();
            for y in 0..512 {
                for x in 0..1536 {
                    let amount = [0.2, 0.4, 0.8][x / 512];
                    let at = Vec3::new(0.3, y as f32, x as f32) * 0.005;
                    image.push((Pattern { amount, ..Pattern::new(kind) }.share(at, 0.005) * 255.0) as u8);
                }
            }
            std::fs::write(folder.join(format!("{kind:?}.pgm")), image).unwrap();
        }
    }

    #[test]
    fn more_of_a_pattern_covers_more() {
        for kind in PatternKind::ALL {
            let amounts = [0.0, 0.4, 1.0].map(|amount| covered(Pattern { amount, ..Pattern::new(kind) }));
            println!("{kind:?}: {amounts:?}");
            assert!(amounts[0] < 0.06 && amounts[0] < amounts[1] && amounts[1] < amounts[2], "{kind:?}: {amounts:?}");
            assert!(amounts[1] > 0.01 && amounts[2] > 0.05, "{kind:?}: {amounts:?}");
        }
    }

    #[test]
    fn a_tile_is_the_same_whenever_it_is_worked_out() {
        let surface = Arc::new(Surface::flat(&[[512, 256]]));
        let pattern = Pattern { size: 2.0, ..Pattern::new(PatternKind::Grime) };
        let (at_once, later) =
            (Patterned::new(&surface, pattern, |_| true), Patterned::new(&surface, pattern, |_| false));
        for tile in 0..2 {
            assert!(at_once.tile(0, tile) == later.tile(0, tile));
        }
        assert!(at_once.is_for(&surface, pattern) && !at_once.is_for(&surface, Pattern { amount: 0.9, ..pattern }));
    }
}

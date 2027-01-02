//! What the paint of a layer looks like from near: the weave of carbon fibre or the flakes of metallic paint, as lighter and darker
//! places in its colours. It is laid along the texture, where the pieces are as large as they can be told apart.

use std::sync::{Arc, Weak};

use serde::{Deserialize, Serialize};

use crate::surface::Surface;
use crate::tiles::{Area, Pixel, TILE};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Grain {
    Weave,
    Flakes,
}

/// A square that can be repeated.
pub struct GrainTile {
    pub side: u32,
    /// Shares of the light, as numbers of which one half changes nothing. That is also their average.
    pub shares: Vec<u8>,
}

/// Strands of the weave along a tile. A whole number of its repeats, which are four strands.
const STRANDS: u32 = 16;
/// Side of a tile of flakes, in texels.
const FLAKES_SIDE: u32 = 512;
/// The smallest strand that still looks like one, in texels.
const FINEST: f32 = 4.0;
const COARSEST: f32 = 32.0;

impl Grain {
    pub fn label(self) -> &'static str {
        match self {
            Self::Weave => "Carbon fibre",
            Self::Flakes => "Metallic paint",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Weave => "A weave in the colours of the layer, under clear varnish. It looks best on dark grey",
            Self::Flakes => "Fine flakes in the colours of the layer",
        }
    }

    /// `piece`: how large a strand or a flake is, in texels.
    pub fn tile(self, piece: u32) -> GrainTile {
        let (side, most) = match self {
            Self::Weave => (STRANDS * piece, 0.3),
            Self::Flakes => (FLAKES_SIDE, 0.16),
        };
        let at = |number: u32| (number % side, number / side);
        let values = (0..side * side).map(at).map(|(x, y)| match self {
            Self::Weave => weave(x, y, piece),
            Self::Flakes => random([x / piece, y / piece, 3]).powi(4), // most are dull, and a few are bright
        });
        let values: Vec<_> = values.collect();
        let mean = values.iter().sum::<f32>() / values.len() as f32;
        let largest = values.iter().map(|value| (value - mean).abs()).fold(0.0, f32::max);
        let share = |value: f32| (127.5 + (value - mean) / largest * most * 255.0).round() as u8;
        GrainTile { side, shares: values.into_iter().map(share).collect() }
    }

    /// In texels, where one has this size in metres.
    fn piece(self, texel: f32) -> u32 {
        match self {
            Self::Weave => (0.3 / STRANDS as f32 / texel).clamp(FINEST, COARSEST).round() as u32,
            Self::Flakes => (0.0012 / texel).clamp(1.0, 4.0).round() as u32,
        }
    }
}

/// A twill: each strand goes over two others and then under two, one further in each row.
fn weave(x: u32, y: u32, strand: u32) -> f32 {
    let (column, row) = (x / strand, y / strand);
    let goes_up = (column + row) % 4 < 2;
    // how far across the strand that is on top, and where along the part that is seen of it, which is two strands long
    let (across, along, begun) = if goes_up {
        (x % strand, y % strand, (column + row) % 4)
    } else {
        (y % strand, x % strand, (column + row) % 4 - 2)
    };
    let share = |at: u32, of: u32| (at as f32 + 0.5) / of as f32;
    let round = |at: f32| (at * std::f32::consts::PI).sin();
    let fibres = random(if goes_up { [x, row, 1] } else { [y, column, 2] }) - 0.5;
    let light = if goes_up { 0.75 } else { 0.4 };
    light * round(share(across, strand)).sqrt() * (0.55 + 0.45 * round(share(begun * strand + along, 2 * strand)))
        + 0.12 * fibres
}

/// 0 to 1, the same each time.
fn random(at: [u32; 3]) -> f32 {
    let mix = |hash: u32, next: u32| {
        let hash = (hash ^ next).wrapping_mul(0x9E37_79B1);
        (hash ^ hash >> 15).wrapping_mul(0x85EB_CA77)
    };
    let hash = at.into_iter().fold(0x1234_5678, mix);
    (hash ^ hash >> 13) as f32 / u32::MAX as f32
}

/// A grain on the slots of a model.
pub(crate) struct Grained {
    surface: Weak<Surface>,
    grain: Grain,
    /// By slot, the side of a tile and what a number of a colour is multiplied by.
    tiles: Vec<(u32, Vec<f32>)>,
}

impl Grained {
    pub fn new(surface: &Arc<Surface>, grain: Grain) -> Self {
        let tile = |texel: f32| {
            let GrainTile { side, shares } = grain.tile(grain.piece(texel));
            // of the light, but the numbers of a colour are about its root
            (side, shares.into_iter().map(|share| (f32::from(share) / 127.5).powf(1.0 / 2.2)).collect())
        };
        let tiles = (0..surface.sizes.len()).map(|slot| tile(surface.mean_texel(slot))).collect();
        Self { surface: Arc::downgrade(surface), grain, tiles }
    }

    pub fn is_for(&self, surface: &Arc<Surface>, grain: Grain) -> bool {
        self.grain == grain && self.surface.as_ptr() == Arc::as_ptr(surface)
    }

    /// `pixels`: those of a whole tile of the document, which is at `area`.
    pub fn lay(&self, slot: usize, area: &Area, pixels: &mut [Pixel]) {
        let (side, factors) = &self.tiles[slot];
        for (row, y) in pixels.chunks_mut(TILE as usize).zip(area.y..) {
            for (pixel, x) in row.iter_mut().zip(area.x..) {
                let factor = factors[(y % side * side + x % side) as usize];
                pixel[..3].iter_mut().for_each(|channel| *channel = (f32::from(*channel) * factor + 0.5) as u8);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grain_leaves_the_brightness_as_it_is() {
        for (grain, piece) in [(Grain::Weave, 4), (Grain::Weave, 32), (Grain::Flakes, 1), (Grain::Flakes, 2)] {
            let GrainTile { side, shares } = grain.tile(piece);
            assert_eq!(shares.len(), (side * side) as usize);
            let mean = shares.iter().map(|&share| f64::from(share)).sum::<f64>() / shares.len() as f64;
            assert!((mean - 127.5).abs() < 1.0, "{grain:?} {piece}: {mean}");
            assert!(shares.iter().max().unwrap() - shares.iter().min().unwrap() > 35);
        }
    }

    #[test]
    fn pieces_are_as_large_as_can_be_told_apart() {
        assert_eq!([0.001, 0.0005, 0.02].map(|texel| Grain::Weave.piece(texel)), [19, 32, 4]);
        assert_eq!([0.0006, 0.005].map(|texel| Grain::Flakes.piece(texel)), [2, 1]);
    }
}

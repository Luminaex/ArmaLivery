//! Patterns that are repeated all over a slot, for its detail texture: the weave of carbon fibre and the flakes of metallic paint. Both are
//! made here, so that nothing of anybody else's is in the program.

use std::sync::LazyLock;

use a3_formats::paa;
use anyhow::Result;
use paint_core::{Pixel, mips};

use crate::export;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    Weave,
    Flakes,
}

/// In texels.
const SIDE: u32 = 512;
/// Strands of the weave in a tile. A whole number of its repeats, which are four strands.
const STRANDS: u32 = 16;
/// Texels of a flake.
const FLAKE: u32 = 2;

/// A tile of the weave in red and one of the flakes in green, and the smaller versions. One half changes nothing.
static TILES: LazyLock<Vec<(Vec<Pixel>, [u32; 2])>> = LazyLock::new(|| {
    let texels = || (0..SIDE * SIDE).map(|number| (number % SIDE, number / SIDE));
    let (weave, flakes) =
        (grey(texels().map(|(x, y)| weave(x, y)), 0.3), grey(texels().map(|(x, y)| flake(x, y)), 0.16));
    let pixels = weave.zip(flakes).map(|(weave, flake)| [weave, flake, 128, 255]).collect();
    mips::chain_of_numbers(pixels, [SIDE; 2])
});

impl Pattern {
    /// How much of the model a tile covers, in metres.
    pub fn metres(self) -> f32 {
        0.3
    }

    /// The `_dt` texture.
    pub fn file(self) -> Result<Vec<u8>> {
        let own = |pixel: &Pixel| {
            let grey = pixel[self as usize];
            [grey, grey, grey, 255]
        };
        let tiles = TILES.iter().map(|(pixels, size)| (pixels.iter().map(own).collect(), *size)).collect();
        Ok(paa::write_detail(&export::images(tiles))?)
    }
}

/// Both as pairs of numbers, for the 3D view.
pub fn pairs() -> Vec<(Vec<u8>, [u32; 2])> {
    TILES.iter().map(|(pixels, size)| (pixels.iter().flat_map(|pixel| [pixel[0], pixel[1]]).collect(), *size)).collect()
}

/// Around one half, which has to be the average, and up to `most` away from it.
fn grey(values: impl Iterator<Item = f32>, most: f32) -> impl Iterator<Item = u8> {
    let values: Vec<_> = values.collect();
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    let largest = values.iter().map(|value| (value - mean).abs()).fold(0.0, f32::max);
    values.into_iter().map(move |value| (127.5 + (value - mean) / largest * most * 255.0).round() as u8)
}

/// A twill: each strand goes over two others and then under two, one further in each row.
fn weave(x: u32, y: u32) -> f32 {
    let strand = SIDE / STRANDS;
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

/// Most are dull, and a few are bright.
fn flake(x: u32, y: u32) -> f32 {
    random([x / FLAKE, y / FLAKE, 3]).powi(4)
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

#[cfg(test)]
mod tests {
    use a3_formats::paa::Paa;

    use super::*;

    #[test]
    fn a_pattern_leaves_the_brightness_as_it_is() {
        for pattern in [Pattern::Weave, Pattern::Flakes] {
            let file = pattern.file().unwrap();
            let paa = Paa::parse(&file).unwrap();
            for level in 0..paa.mips.len() {
                let image = paa.decode(level).unwrap();
                let greys = image.rgba.as_chunks::<4>().0.iter().map(|pixel| f32::from(pixel[1]));
                let mean = greys.clone().sum::<f32>() / greys.len() as f32;
                assert!((mean - 127.5).abs() < 3.0, "{pattern:?} {level}: {mean}");
                let spread = greys.clone().fold(0.0, f32::max) - greys.fold(255.0, f32::min);
                assert!(
                    if level < 2 { spread > 30.0 } else { level < 6 || spread < 30.0 },
                    "{pattern:?} {level}: {spread}"
                );
            }
        }
    }
}

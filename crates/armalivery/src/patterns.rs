//! Patterns that are repeated all over a slot, for its detail texture: the weave of carbon fibre and the flakes of metallic paint. Both are
//! those of [`Grain`], so that nothing of anybody else's is in the program.

use std::sync::LazyLock;

use a3_formats::paa;
use anyhow::Result;
use paint_core::{Grain, Pixel, mips};

use crate::export;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    Weave,
    Flakes,
}

/// Of a tile, in texels.
const SIDE: u32 = 512;

/// A tile of the weave in red and one of the flakes in green, and the smaller versions. One half changes nothing.
static TILES: LazyLock<Vec<(Vec<Pixel>, [u32; 2])>> = LazyLock::new(|| {
    let [weave, flakes] = [(Grain::Weave, 32), (Grain::Flakes, 2)].map(|(grain, piece)| grain.tile(piece));
    assert!(weave.side == SIDE && flakes.side == SIDE);
    let pixels = weave.shares.into_iter().zip(flakes.shares).map(|(weave, flake)| [weave, flake, 128, 255]).collect();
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

//! Smaller versions of a texture, averaged as light (not as sRGB values) and weighted by alpha, as ImageToPAA does.

use std::sync::LazyLock;

use rayon::prelude::*;

use crate::tiles::Pixel;

/// Entries of the table back to sRGB. Its steps are a fifth of the smallest step between two sRGB values.
const LIGHT_STEPS: usize = 1 << 14;

static TO_LIGHT: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|value| {
        let value = value as f32 / 255.0;
        if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    })
});

static TO_SRGB: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let to_srgb = |step| {
        let light = step as f32 / LIGHT_STEPS as f32;
        let value = if light <= 0.0031308 { light * 12.92 } else { 1.055 * light.powf(1.0 / 2.4) - 0.055 };
        (value * 255.0 + 0.5) as u8
    };
    (0..=LIGHT_STEPS).map(to_srgb).collect()
});

/// An image half as wide and high, but at least 1. Sides must be powers of two.
pub fn halve(pixels: &[Pixel], size: [u32; 2]) -> (Vec<Pixel>, [u32; 2]) {
    let [width, height] = size.map(|side| side as usize);
    assert_eq!(pixels.len(), width * height);
    let (to_light, to_srgb) = (&*TO_LIGHT, TO_SRGB.as_slice());
    let half = size.map(|side| (side / 2).max(1));
    let (step_x, step_y) = (width / half[0] as usize, height / half[1] as usize);
    let mut out = vec![[0; 4]; (half[0] * half[1]) as usize];
    let halve_row = |(y, row): (usize, &mut [Pixel])| {
        let above = &pixels[y * step_y * width..][..width];
        let below = &pixels[(y * step_y + step_y - 1) * width..][..width];
        for (x, out) in row.iter_mut().enumerate() {
            let (left, right) = (x * step_x, x * step_x + step_x - 1);
            *out = average([above[left], above[right], below[left], below[right]], to_light, to_srgb);
        }
    };
    if half[0] >= 512 {
        out.par_chunks_mut(half[0] as usize).enumerate().for_each(halve_row);
    } else {
        out.chunks_mut(half[0] as usize).enumerate().for_each(halve_row);
    }
    (out, half)
}

fn average(pixels: [Pixel; 4], to_light: &[f32; 256], to_srgb: &[u8]) -> Pixel {
    let alpha: u32 = pixels.iter().map(|pixel| u32::from(pixel[3])).sum();
    // where nothing is visible the colours still matter a little: filtering can bring them to the edge of what is
    let weight = |pixel: &Pixel| if alpha == 0 { 0.25 } else { f32::from(pixel[3]) / alpha as f32 };
    let weights = [weight(&pixels[0]), weight(&pixels[1]), weight(&pixels[2]), weight(&pixels[3])];
    let channel = |c: usize| {
        let light: f32 = (0..4).map(|i| to_light[usize::from(pixels[i][c])] * weights[i]).sum();
        to_srgb[((light * LIGHT_STEPS as f32 + 0.5) as usize).min(LIGHT_STEPS)]
    };
    [channel(0), channel(1), channel(2), ((alpha + 2) / 4) as u8]
}

/// The image and all its smaller versions, down to a single pixel.
pub fn chain(pixels: Vec<Pixel>, size: [u32; 2]) -> Vec<(Vec<Pixel>, [u32; 2])> {
    let mut out = vec![(pixels, size)];
    while let Some((pixels, size)) = out.last().filter(|(_, size)| *size != [1, 1]) {
        let smaller = halve(pixels, *size);
        out.push(smaller);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_colour_stays_exactly_the_same() {
        for value in 0..=255u8 {
            let colour = [value, 255 - value, value / 2, value];
            assert_eq!(halve(&[colour; 4], [2, 2]), (vec![colour], [1, 1]));
        }
    }

    #[test]
    fn averages_light_and_ignores_the_colour_of_transparent_pixels() {
        let (black, white) = ([0, 0, 0, 255], [255; 4]);
        assert_eq!(halve(&[black, white, white, black], [2, 2]).0, [[188, 188, 188, 255]]);
        let (red, clear_blue) = ([255, 0, 0, 255], [0, 0, 255, 0]);
        assert_eq!(halve(&[red, clear_blue, clear_blue, red], [2, 2]).0, [[255, 0, 0, 128]]);
    }

    #[test]
    fn long_images_shrink_to_one_pixel() {
        let sizes: Vec<_> = chain(vec![[9; 4]; 32], [16, 2]).into_iter().map(|(_, size)| size).collect();
        assert_eq!(sizes, [[16, 2], [8, 1], [4, 1], [2, 1], [1, 1]]);
    }
}

//! Smaller versions of a texture, averaged as light (not as sRGB values) and weighted by alpha, as ImageToPAA does; or as
//! the plain numbers that they are where a texture holds no colours.

use std::sync::LazyLock;

use rayon::prelude::*;

use crate::tiles::Pixel;

/// Entries of the table back to sRGB. Its steps are a fifth of the smallest step between two sRGB values.
const LIGHT_STEPS: usize = 1 << 14;

/// How the values of a texture are added up.
struct Scale {
    to_light: [f32; 256],
    to_value: Vec<u8>,
}

impl Scale {
    fn new(to_light: fn(f32) -> f32, to_value: fn(f32) -> f32) -> Self {
        let value = |step| (to_value(step as f32 / LIGHT_STEPS as f32) * 255.0 + 0.5) as u8;
        Self {
            to_light: std::array::from_fn(|value| to_light(value as f32 / 255.0)),
            to_value: (0..=LIGHT_STEPS).map(value).collect(),
        }
    }
}

static SRGB: LazyLock<Scale> = LazyLock::new(|| {
    Scale::new(
        |value| if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) },
        |light| if light <= 0.0031308 { light * 12.92 } else { 1.055 * light.powf(1.0 / 2.4) - 0.055 },
    )
});
static NUMBERS: LazyLock<Scale> = LazyLock::new(|| Scale::new(|value| value, |value| value));

/// The light of an sRGB value, 0 to 1.
pub fn light(value: u8) -> f32 {
    SRGB.to_light[usize::from(value)]
}

/// The sRGB value with this share of the light.
pub fn dimmed(value: u8, share: f32) -> u8 {
    SRGB.to_value[((light(value) * share * LIGHT_STEPS as f32 + 0.5) as usize).min(LIGHT_STEPS)]
}

/// An image half as wide and high, but at least 1. Sides must be powers of two.
pub fn halve(pixels: &[Pixel], size: [u32; 2]) -> (Vec<Pixel>, [u32; 2]) {
    halve_on(&SRGB, pixels, size)
}

/// As [`halve`], for a texture that holds numbers and no colours.
pub(crate) fn halve_numbers(pixels: &[Pixel], size: [u32; 2]) -> (Vec<Pixel>, [u32; 2]) {
    halve_on(&NUMBERS, pixels, size)
}

fn halve_on(scale: &Scale, pixels: &[Pixel], size: [u32; 2]) -> (Vec<Pixel>, [u32; 2]) {
    let [width, height] = size.map(|side| side as usize);
    assert_eq!(pixels.len(), width * height);
    let half = size.map(|side| (side / 2).max(1));
    let (step_x, step_y) = (width / half[0] as usize, height / half[1] as usize);
    let mut out = vec![[0; 4]; (half[0] * half[1]) as usize];
    let halve_row = |(y, row): (usize, &mut [Pixel])| {
        let above = &pixels[y * step_y * width..][..width];
        let below = &pixels[(y * step_y + step_y - 1) * width..][..width];
        for (x, out) in row.iter_mut().enumerate() {
            let (left, right) = (x * step_x, x * step_x + step_x - 1);
            *out = average([above[left], above[right], below[left], below[right]], scale);
        }
    };
    if half[0] >= 512 {
        out.par_chunks_mut(half[0] as usize).enumerate().for_each(halve_row);
    } else {
        out.chunks_mut(half[0] as usize).enumerate().for_each(halve_row);
    }
    (out, half)
}

/// An image with other sides, which must be powers of two as well. A smaller one is averaged, a larger one is smooth.
pub fn resized(pixels: Vec<Pixel>, size: [u32; 2], wanted: [u32; 2]) -> Vec<Pixel> {
    resized_on(&SRGB, pixels, size, wanted)
}

/// As [`resized`], for a texture that holds numbers and no colours.
pub fn resized_numbers(pixels: Vec<Pixel>, size: [u32; 2], wanted: [u32; 2]) -> Vec<Pixel> {
    resized_on(&NUMBERS, pixels, size, wanted)
}

fn resized_on(scale: &Scale, mut pixels: Vec<Pixel>, mut size: [u32; 2], wanted: [u32; 2]) -> Vec<Pixel> {
    // up first, so that no detail is lost on the way when one side grows and the other shrinks
    let larger = [size[0].max(wanted[0]), size[1].max(wanted[1])];
    if larger != size {
        pixels = enlarged(&pixels, size, larger);
        size = larger;
    }
    while size != wanted {
        // only the sides that are too long
        let step = [0, 1].map(|side| (size[side] / wanted[side]).min(2));
        if step == [2, 2] {
            (pixels, size) = halve_on(scale, &pixels, size);
            continue;
        }
        let (width, half) = (size[0] as usize, [size[0] / step[0], size[1] / step[1]]);
        let (beside, below) = (step[0] as usize - 1, (step[1] as usize - 1) * width);
        let pixel = |number: usize| {
            let (x, y) = (number % half[0] as usize, number / half[0] as usize);
            let first = y * step[1] as usize * width + x * step[0] as usize;
            let other = pixels[first + beside + below];
            average([pixels[first], other, pixels[first], other], scale)
        };
        pixels = (0..half[0] as usize * half[1] as usize).into_par_iter().map(pixel).collect();
        size = half;
    }
    pixels
}

fn enlarged(pixels: &[Pixel], [width, height]: [u32; 2], wanted: [u32; 2]) -> Vec<Pixel> {
    // the two pixels beside the middle of a new one, and how much the second counts
    let between = |at: u32, side: u32, wanted: u32| {
        let at = ((at as f32 + 0.5) * side as f32 / wanted as f32 - 0.5).clamp(0.0, (side - 1) as f32);
        (at as u32, (at as u32 + 1).min(side - 1), at.fract())
    };
    let pixel = |number: usize| {
        let (x, y) = (number as u32 % wanted[0], number as u32 / wanted[0]);
        let ((left, right, over), (above, below, down)) = (between(x, width, wanted[0]), between(y, height, wanted[1]));
        let at = |x: u32, y: u32| pixels[(y * width + x) as usize];
        let mix = |a: f32, b: f32, share: f32| a + (b - a) * share;
        std::array::from_fn(|channel| {
            let row = |y| mix(at(left, y)[channel].into(), at(right, y)[channel].into(), over);
            (mix(row(above), row(below), down) + 0.5) as u8
        })
    };
    (0..wanted[0] as usize * wanted[1] as usize).into_par_iter().map(pixel).collect()
}

fn average(pixels: [Pixel; 4], Scale { to_light, to_value }: &Scale) -> Pixel {
    let alpha: u32 = pixels.iter().map(|pixel| u32::from(pixel[3])).sum();
    // where nothing is visible the colours still matter a little: filtering can bring them to the edge of what is
    let weight = |pixel: &Pixel| if alpha == 0 { 0.25 } else { f32::from(pixel[3]) / alpha as f32 };
    let weights = [weight(&pixels[0]), weight(&pixels[1]), weight(&pixels[2]), weight(&pixels[3])];
    let channel = |c: usize| {
        let light: f32 = (0..4).map(|i| to_light[usize::from(pixels[i][c])] * weights[i]).sum();
        to_value[((light * LIGHT_STEPS as f32 + 0.5) as usize).min(LIGHT_STEPS)]
    };
    [channel(0), channel(1), channel(2), ((alpha + 2) / 4) as u8]
}

/// The image and all its smaller versions, down to a single pixel.
pub fn chain(pixels: Vec<Pixel>, size: [u32; 2]) -> Vec<(Vec<Pixel>, [u32; 2])> {
    chain_on(&SRGB, pixels, size)
}

/// As [`chain`], for a texture that holds numbers and no colours.
pub fn chain_of_numbers(pixels: Vec<Pixel>, size: [u32; 2]) -> Vec<(Vec<Pixel>, [u32; 2])> {
    chain_on(&NUMBERS, pixels, size)
}

fn chain_on(scale: &Scale, pixels: Vec<Pixel>, size: [u32; 2]) -> Vec<(Vec<Pixel>, [u32; 2])> {
    let mut out = vec![(pixels, size)];
    while let Some((pixels, size)) = out.last().filter(|(_, size)| *size != [1, 1]) {
        let smaller = halve_on(scale, pixels, *size);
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
            assert_eq!(halve_on(&NUMBERS, &[colour; 4], [2, 2]), (vec![colour], [1, 1]));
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
    fn numbers_are_averaged_as_they_are() {
        let pixels = vec![[255, 0, 40, 255], [255, 200, 20, 255], [255, 200, 20, 255], [255, 0, 40, 255]];
        let chain = chain_of_numbers(pixels.clone(), [2, 2]);
        assert_eq!(chain[1], (vec![[255, 100, 30, 255]], [1, 1]));
        assert_eq!(resized_numbers(pixels, [2, 2], [2, 1]), [[255, 100, 30, 255]; 2]);
    }

    #[test]
    fn an_image_gets_other_sides() {
        let (black, white) = ([0, 0, 0, 255], [255; 4]);
        let pixels = vec![black, white, black, white];
        assert_eq!(resized(pixels.clone(), [2, 2], [2, 2]), pixels);
        assert_eq!(resized(pixels.clone(), [2, 2], [2, 1]), [black, white]);
        assert_eq!(resized(pixels.clone(), [2, 2], [1, 2]), [[188, 188, 188, 255]; 2]);
        assert_eq!(resized(pixels.clone(), [4, 1], [4, 2]), [black, white, black, white, black, white, black, white]);
        let wide = resized(vec![black, white], [2, 1], [4, 1]);
        assert_eq!(wide.iter().map(|pixel| pixel[0]).collect::<Vec<_>>(), [0, 64, 191, 255]);
        assert_eq!(resized(vec![[7, 8, 9, 10]; 4096], [64, 64], [256, 16]), vec![[7, 8, 9, 10]; 4096]);
    }

    #[test]
    fn long_images_shrink_to_one_pixel() {
        let sizes: Vec<_> = chain(vec![[9; 4]; 32], [16, 2]).into_iter().map(|(_, size)| size).collect();
        assert_eq!(sizes, [[16, 2], [8, 1], [4, 1], [2, 1], [1, 1]]);
    }
}

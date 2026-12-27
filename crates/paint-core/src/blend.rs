//! How a layer's colours combine with what is under it.
//!
//! The formulas of the blend modes are adapted from PhotoCraft (crates/color/src/blend.rs),
//! Copyright (c) 2026 ArtCraft Team and the PhotoCraft contributors, MIT OR Apache-2.0. Changed: only the modes used
//! here, only colours from 0 to 1, and applied to whole rows of 8-bit pixels.

use serde::{Deserialize, Serialize};

use crate::tiles::Pixel;

/// The names in project files come from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Blend {
    #[default]
    Normal,
    Darken,
    Multiply,
    ColourBurn,
    LinearBurn,
    Lighten,
    Screen,
    ColourDodge,
    Add,
    Overlay,
    SoftLight,
    HardLight,
    Difference,
    Hue,
    Saturation,
    Colour,
    Luminosity,
}

type Rgb = [f32; 3];

impl Blend {
    /// In the order of a menu.
    pub const ALL: [Self; 17] = [
        Self::Normal,
        Self::Darken,
        Self::Multiply,
        Self::ColourBurn,
        Self::LinearBurn,
        Self::Lighten,
        Self::Screen,
        Self::ColourDodge,
        Self::Add,
        Self::Overlay,
        Self::SoftLight,
        Self::HardLight,
        Self::Difference,
        Self::Hue,
        Self::Saturation,
        Self::Colour,
        Self::Luminosity,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Darken => "Darken",
            Self::Multiply => "Multiply",
            Self::ColourBurn => "Colour burn",
            Self::LinearBurn => "Linear burn",
            Self::Lighten => "Lighten",
            Self::Screen => "Screen",
            Self::ColourDodge => "Colour dodge",
            Self::Add => "Add (linear dodge)",
            Self::Overlay => "Overlay",
            Self::SoftLight => "Soft light",
            Self::HardLight => "Hard light",
            Self::Difference => "Difference",
            Self::Hue => "Hue",
            Self::Saturation => "Saturation",
            Self::Colour => "Colour",
            Self::Luminosity => "Luminosity",
        }
    }
}

/// Puts a row of pixels of a layer onto what is under it.
pub(crate) fn composite(mode: Blend, below: &mut [Pixel], above: &[Pixel], opacity: f32) {
    /// Each channel on its own.
    fn channels(row: Row<'_>, blend: impl Fn(f32, f32) -> f32) {
        row.apply(|below, above| [0, 1, 2].map(|c| blend(below[c], above[c])));
    }
    let row = Row { below, above, opacity };
    match mode {
        Blend::Normal => {
            for (below, above) in row.below.iter_mut().zip(above) {
                *below = over(*below, *above, f32::from(above[3]) / 255.0 * opacity);
            }
        }
        Blend::Darken => channels(row, f32::min),
        Blend::Multiply => channels(row, |below, above| below * above),
        Blend::ColourBurn => channels(row, colour_burn),
        Blend::LinearBurn => channels(row, |below, above| (below + above - 1.0).max(0.0)),
        Blend::Lighten => channels(row, f32::max),
        Blend::Screen => channels(row, |below, above| below + above - below * above),
        Blend::ColourDodge => channels(row, colour_dodge),
        Blend::Add => channels(row, |below, above| (below + above).min(1.0)),
        Blend::Overlay => channels(row, |below, above| hard_light(above, below)),
        Blend::SoftLight => channels(row, soft_light),
        Blend::HardLight => channels(row, hard_light),
        Blend::Difference => channels(row, |below, above| (below - above).abs()),
        Blend::Hue => row.apply(|below, above| with_luminosity(with_saturation(above, saturation(below)), below)),
        Blend::Saturation => {
            row.apply(|below, above| with_luminosity(with_saturation(below, saturation(above)), below));
        }
        Blend::Colour => row.apply(|below, above| with_luminosity(above, below)),
        Blend::Luminosity => row.apply(with_luminosity),
    }
}

struct Row<'a> {
    below: &'a mut [Pixel],
    above: &'a [Pixel],
    opacity: f32,
}

impl Row<'_> {
    /// `blend` gets the colours below and above, 0 to 1. It counts as far as there is something below; the rest of a
    /// see-through pixel takes the plain colour.
    fn apply(self, blend: impl Fn(Rgb, Rgb) -> Rgb) {
        let part = |value: u8| f32::from(value) / 255.0;
        for (below, above) in self.below.iter_mut().zip(self.above) {
            let alpha = part(above[3]) * self.opacity;
            if alpha <= 0.0 {
                continue;
            }
            let colour = [part(above[0]), part(above[1]), part(above[2])];
            let blended = blend([part(below[0]), part(below[1]), part(below[2])], colour);
            let below_alpha = part(below[3]);
            let mixed = [0, 1, 2].map(|c| (colour[c] + (blended[c] - colour[c]) * below_alpha) * 255.0);
            *below = lay(*below, mixed, alpha);
        }
    }
}

/// `above` over `below` with the given alpha (0 to 1) in place of its own.
pub(crate) fn over(below: Pixel, above: Pixel, alpha: f32) -> Pixel {
    if alpha <= 0.0 { below } else { lay(below, [0, 1, 2].map(|c| f32::from(above[c])), alpha) }
}

/// Straight alpha; the colour is 0 to 255, `alpha` more than 0 and up to 1.
fn lay(below: Pixel, colour: Rgb, alpha: f32) -> Pixel {
    let round = |value: f32| (value + 0.5) as u8;
    let below_alpha = f32::from(below[3]) / 255.0;
    let out_alpha = alpha + below_alpha * (1.0 - alpha);
    let share = alpha / out_alpha;
    let channel = |c: usize| {
        let below = f32::from(below[c]);
        round(below + (colour[c] - below) * share)
    };
    [channel(0), channel(1), channel(2), round(out_alpha * 255.0)]
}

fn colour_burn(below: f32, above: f32) -> f32 {
    if below >= 1.0 {
        1.0
    } else if above <= 0.0 {
        0.0
    } else {
        1.0 - ((1.0 - below) / above).min(1.0)
    }
}

fn colour_dodge(below: f32, above: f32) -> f32 {
    if below <= 0.0 {
        0.0
    } else if above >= 1.0 {
        1.0
    } else {
        (below / (1.0 - above)).min(1.0)
    }
}

fn hard_light(below: f32, above: f32) -> f32 {
    if above <= 0.5 {
        below * 2.0 * above
    } else {
        let above = 2.0 * above - 1.0;
        below + above - below * above
    }
}

fn soft_light(below: f32, above: f32) -> f32 {
    if above <= 0.5 {
        2.0 * below * above + below * below * (1.0 - 2.0 * above)
    } else {
        let lighter = if below <= 0.25 { ((16.0 * below - 12.0) * below + 4.0) * below } else { below.sqrt() };
        2.0 * below * (1.0 - above) + lighter * (2.0 * above - 1.0)
    }
}

fn luminosity([r, g, b]: Rgb) -> f32 {
    0.3 * r + 0.59 * g + 0.11 * b
}

fn lowest([r, g, b]: Rgb) -> f32 {
    r.min(g).min(b)
}

fn highest([r, g, b]: Rgb) -> f32 {
    r.max(g).max(b)
}

fn saturation(colour: Rgb) -> f32 {
    highest(colour) - lowest(colour)
}

/// `colour` as light as `like`. What leaves 0 to 1 is pulled towards grey, which keeps the luminosity.
fn with_luminosity(colour: Rgb, like: Rgb) -> Rgb {
    let target = luminosity(like);
    let change = target - luminosity(colour);
    let moved = colour.map(|channel| channel + change);
    let (low, high) = (lowest(moved), highest(moved));
    let mut out = moved;
    if low < 0.0 {
        out = out.map(|channel| target + (channel - target) * target / (target - low).max(f32::MIN_POSITIVE));
    }
    if high > 1.0 {
        out = out.map(|channel| target + (channel - target) * (1.0 - target) / (high - target).max(f32::MIN_POSITIVE));
    }
    out
}

/// Stretches the colour's channels to run from 0 to `saturation`; a grey has nothing to stretch and becomes black.
fn with_saturation(colour: Rgb, saturation: f32) -> Rgb {
    let (low, high) = (lowest(colour), highest(colour));
    if high > low { colour.map(|channel| (channel - low) * saturation / (high - low)) } else { [0.0; 3] }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GREY: Pixel = [100, 100, 100, 255];

    fn blended(mode: Blend, below: Pixel, above: Pixel, opacity: f32) -> Pixel {
        let mut row = [below];
        composite(mode, &mut row, &[above], opacity);
        row[0]
    }

    #[test]
    fn blends_straight_alpha() {
        assert_eq!(over(GREY, [200, 0, 100, 255], 0.5), [150, 50, 100, 255]);
        assert_eq!(over([7, 7, 7, 0], [200, 10, 0, 255], 0.5), [200, 10, 0, 128]);
        assert_eq!(over([0, 0, 0, 128], [90, 90, 90, 255], 0.0), [0, 0, 0, 128]);
        assert_eq!(over(GREY, [1, 2, 3, 255], 1.0), [1, 2, 3, 255]);
    }

    /// Worked out by hand from the formulas in the W3C's "Compositing and Blending" (and, for the linear ones, sums).
    #[test]
    fn every_mode_gives_the_known_colour() {
        let (below, above) = ([51, 102, 204, 255], [204, 153, 51, 255]); // 0.2, 0.4, 0.8 under 0.8, 0.6, 0.2
        let expected = |mode| match mode {
            Blend::Normal => [204, 153, 51],
            Blend::Darken => [51, 102, 51],
            Blend::Multiply => [41, 61, 41],
            Blend::ColourBurn => [0, 0, 0],
            Blend::LinearBurn => [0, 0, 0],
            Blend::Lighten => [204, 153, 204],
            Blend::Screen => [214, 194, 214],
            Blend::ColourDodge => [255, 255, 255],
            Blend::Add => [255, 255, 255],
            Blend::Overlay => [82, 122, 173],
            Blend::SoftLight => [89, 114, 180],
            Blend::HardLight => [173, 133, 82],
            Blend::Difference => [153, 51, 153],
            Blend::Hue | Blend::Colour => [141, 94, 0],
            Blend::Saturation => [51, 102, 204],
            Blend::Luminosity => [114, 161, 255],
        };
        for mode in Blend::ALL {
            let expected: [i32; 3] = expected(mode);
            let found = blended(mode, below, above, 1.0);
            let close = (0..3).all(|c| (i32::from(found[c]) - expected[c]).abs() <= 1);
            assert!(close && found[3] == 255, "{mode:?}: {found:?}, not {expected:?}");
        }
        // both burn to something else than black
        assert_eq!(blended(Blend::ColourBurn, [204, 204, 204, 255], [128, 255, 51, 255], 1.0), [153, 204, 0, 255]);
        assert_eq!(blended(Blend::LinearBurn, [204, 204, 204, 255], [128, 255, 51, 255], 1.0), [77, 204, 0, 255]);
        assert_eq!(blended(Blend::ColourDodge, [51, 51, 51, 255], [128, 0, 204, 255], 1.0), [102, 51, 255, 255]);
    }

    #[test]
    fn the_colour_modes_keep_what_they_are_named_after() {
        let part = |pixel: Pixel| [0, 1, 2].map(|c| f32::from(pixel[c]) / 255.0);
        let (below, above) = ([51, 102, 204, 255], [204, 153, 51, 255]);
        for mode in [Blend::Hue, Blend::Saturation, Blend::Colour] {
            let found = luminosity(part(blended(mode, below, above, 1.0)));
            assert!((found - luminosity(part(below))).abs() < 0.005, "{mode:?}: {found}");
        }
        let lit = blended(Blend::Luminosity, below, above, 1.0);
        assert!((luminosity(part(lit)) - luminosity(part(above))).abs() < 0.005);
        assert!(lit[0] < lit[1] && lit[1] < lit[2], "still blue: {lit:?}");
        // no colour comes from a grey, and the ends of the scale stay what they are
        assert_eq!(blended(Blend::Colour, below, GREY, 1.0)[..3], [98; 3]);
        assert_eq!(blended(Blend::Colour, [0, 0, 0, 255], above, 1.0), [0, 0, 0, 255]);
        assert_eq!(blended(Blend::Hue, [255; 4], above, 1.0), [255; 4]);
    }

    #[test]
    fn opacity_and_alpha_weaken_every_mode_alike() {
        for mode in Blend::ALL {
            let full = blended(mode, [51, 102, 204, 255], [204, 153, 51, 255], 1.0);
            let half = blended(mode, [51, 102, 204, 255], [204, 153, 51, 255], 0.5);
            for (c, below) in [51, 102, 204].into_iter().enumerate() {
                assert!((f32::from(half[c]) - (f32::from(full[c]) + below as f32) / 2.0).abs() <= 1.0, "{mode:?}");
            }
            assert_eq!(blended(mode, GREY, [9, 8, 7, 0], 1.0), GREY, "{mode:?}");
            assert_eq!(blended(mode, GREY, [9, 8, 7, 255], 0.0), GREY, "{mode:?}");
            // nothing to blend with: the plain colour
            assert_eq!(blended(mode, [0; 4], [9, 8, 7, 255], 1.0), [9, 8, 7, 255], "{mode:?}");
        }
    }

    #[test]
    fn the_names_in_project_files_do_not_change() {
        let names = serde_json::to_string(&Blend::ALL).unwrap();
        assert_eq!(
            names,
            "[\"normal\",\"darken\",\"multiply\",\"colour-burn\",\"linear-burn\",\"lighten\",\"screen\",\"colour-dodge\",\
             \"add\",\"overlay\",\"soft-light\",\"hard-light\",\"difference\",\"hue\",\"saturation\",\"colour\",\
             \"luminosity\"]"
        );
    }
}

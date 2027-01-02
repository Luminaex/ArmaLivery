//! A looping GIF of the painted model as it turns round once.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context, Result};
use glam::Vec3;
use rayon::prelude::*;

use crate::camera::Camera;
use crate::gpu::{Filter, Globals, Gpu};
use crate::model::{Display, Worn};
use crate::vehicle::Vehicle;
use crate::whole_file;

pub const SIZE: [u32; 2] = [800, 500];
pub const FRAMES: usize = 135;
/// Hundredths of a second for each frame. Many programs slow down anything below 2.
pub const DELAY: u16 = 3;
/// How far apart, from darkest to lightest, neighbouring pixels are pushed to hide the steps between the few colours.
const DITHER: f32 = 10.0;

type Rgb = [u8; 3];

/// What there is to see, as the 3D view had it when it was asked for.
pub struct Turntable {
    pub gpu: Arc<Gpu>,
    pub vehicle: Arc<Vehicle>,
    pub worn: Option<Arc<Worn>>,
    pub display: Display,
    pub camera: Camera,
    /// As the 3D view's.
    pub background: Rgb,
}

impl Turntable {
    /// `percent`: how much of the work is done.
    pub fn save(mut self, path: &Path, percent: &AtomicU32) -> Result<()> {
        // these are for painting, not for showing
        self.display.grid = false;
        self.display.wireframe = false;
        let pictures = self.pictures(|done| percent.store((done * 80 / FRAMES) as u32, Ordering::Relaxed))?;
        let palette = Palette::of(&pictures, self.background);
        percent.store(85, Ordering::Relaxed);
        let [width, height] = SIZE.map(|side| side as u16);
        let frames: Vec<_> = pictures
            .par_iter()
            .map(|picture| {
                let mut frame = gif::Frame::from_indexed_pixels(width, height, palette.numbers(picture), None);
                frame.delay = DELAY;
                frame.make_lzw_pre_encoded();
                frame
            })
            .collect();
        percent.store(95, Ordering::Relaxed);
        whole_file::write(path, |file| {
            let mut encoder = gif::Encoder::new(file, width, height, palette.colours.as_flattened())?;
            encoder.set_repeat(gif::Repeat::Infinite)?;
            frames.iter().try_for_each(|frame| encoder.write_lzw_pre_encoded_frame(frame))?;
            encoder.into_inner().context("the end of the file")?;
            Ok(())
        })
    }

    fn pictures(&self, progress: impl Fn(usize)) -> Result<Vec<Vec<Rgb>>> {
        let aspect = SIZE[0] as f32 / SIZE[1] as f32;
        let mut points = self.vehicle.shown_points(&self.display);
        points.extend(self.worn.iter().flat_map(|worn| worn.points()));
        let first = self.camera.fitted_to_turn(&points, aspect, FRAMES);
        let (screen, view) = (self.gpu.off_screen(SIZE)?, self.gpu.view_binding(Filter::Smooth));
        let picture = |frame| {
            let camera = first.turned(frame as f32 / FRAMES as f32);
            let globals = Globals {
                view_projection: camera.view_projection(aspect),
                eye: camera.eye(),
                line_offset: 0.0,
                light: self.vehicle.light(&self.display, &camera),
                lit: if self.display.lit { 1.0 } else { 0.0 },
            };
            let picture = self.gpu.draw_off_screen(&screen, &view, &globals, self.background, |pass| {
                if let Some(worn) = &self.worn {
                    worn.draw(pass);
                }
                self.vehicle.draw(pass, &self.display, None, None);
            });
            progress(frame + 1);
            picture
        };
        (0..FRAMES).map(picture).collect()
    }
}

/// The same colours for all frames, so that nothing flickers. The first is the background.
struct Palette {
    colours: Vec<Rgb>,
    /// The number of the nearest one for every [`cell`].
    nearest: Vec<u8>,
}

/// Colours are looked up with this many bits of each channel.
const BITS: u32 = 6;

fn cell(colour: Rgb) -> usize {
    colour.into_iter().fold(0, |cell, channel| cell << BITS | usize::from(channel >> (8 - BITS)))
}

impl Palette {
    fn of(pictures: &[Vec<Rgb>], background: Rgb) -> Self {
        // how often each colour occurs, and one example of it
        let mut found = vec![(0u32, [0; 3]); 1 << (3 * BITS)];
        for &colour in pictures.iter().flatten().filter(|&&colour| colour != background) {
            let (count, example) = &mut found[cell(colour)];
            *count += 1;
            *example = colour;
        }
        // the root keeps small details in another colour from drowning in the large areas
        let samples = found.iter().filter(|(count, _)| *count > 0);
        let samples = samples.map(|&(count, colour)| (Vec3::from(colour.map(f32::from)), (count as f32).sqrt()));
        let mut colours = vec![background];
        colours.extend(spread(samples.collect(), 255));
        let middle = |cell: usize, channel: u32| {
            let value = cell >> (BITS * (2 - channel)) & ((1 << BITS) - 1);
            ((value << (8 - BITS)) + (1 << (7 - BITS))) as i32
        };
        let nearest = (0..found.len()).into_par_iter().map(|cell| {
            let wanted = [0, 1, 2].map(|channel| middle(cell, channel));
            let distance = |colour: &Rgb| -> i32 {
                colour.iter().zip(wanted).map(|(&channel, wanted)| (i32::from(channel) - wanted).pow(2)).sum()
            };
            let nearest = (0..colours.len()).min_by_key(|&number| distance(&colours[number]));
            nearest.unwrap_or_default() as u8
        });
        let nearest = nearest.collect();
        Self { colours, nearest }
    }

    /// The pattern that hides the steps stays put from frame to frame, and leaves the background alone.
    fn numbers(&self, picture: &[Rgb]) -> Vec<u8> {
        let number = |(at, &colour): (usize, &Rgb)| {
            if colour == self.colours[0] {
                return 0;
            }
            let push = threshold(at % SIZE[0] as usize, at / SIZE[0] as usize) * DITHER;
            self.nearest[cell(colour.map(|channel| (f32::from(channel) + push).round() as u8))]
        };
        picture.iter().enumerate().map(number).collect()
    }
}

/// Up to `count` colours that stand for all `samples` (colour and weight): groups of alike colours, of which the one that
/// differs most within is divided again and again.
fn spread(samples: Vec<(Vec3, f32)>, count: usize) -> Vec<Rgb> {
    struct Alike {
        samples: Vec<(Vec3, f32)>,
        mean: Vec3,
        /// How much they differ from the mean, for each channel.
        error: Vec3,
    }
    let alike = |samples: Vec<(Vec3, f32)>| {
        let weight: f32 = samples.iter().map(|(_, weight)| weight).sum();
        let mean = samples.iter().map(|(colour, weight)| colour * weight).sum::<Vec3>() / weight;
        let error = samples.iter().map(|(colour, weight)| (colour - mean).powf(2.0) * weight).sum();
        Alike { samples, mean, error }
    };
    if samples.is_empty() {
        return Vec::new();
    }
    let mut groups = vec![alike(samples)];
    while groups.len() < count {
        let most = |&a: &usize, &b: &usize| groups[a].error.element_sum().total_cmp(&groups[b].error.element_sum());
        let Some(widest) = (0..groups.len()).filter(|&group| groups[group].samples.len() > 1).max_by(most) else {
            break;
        };
        let Alike { samples, mean, error } = groups.swap_remove(widest);
        let channel = error.max_position();
        let (low, high): (Vec<_>, Vec<_>) =
            samples.into_iter().partition(|(colour, _)| colour[channel] < mean[channel]);
        groups.extend([alike(low), alike(high)]);
    }
    groups.iter().map(|group| group.mean.round().to_array().map(|channel| channel as u8)).collect()
}

/// The ordered (Bayer) pattern of 8 by 8 pixels, from -0.5 to 0.5.
fn threshold(x: usize, y: usize) -> f32 {
    let level = (0..3).fold(0, |level, bit| {
        let (x, y) = (x >> bit & 1, y >> bit & 1);
        level << 2 | (x ^ y) << 1 | y
    });
    (level as f32 + 0.5) / 64.0 - 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pattern_has_every_level_once() {
        let mut levels: Vec<_> = (0..64).map(|at| ((threshold(at % 8, at / 8) + 0.5) * 64.0) as usize).collect();
        levels.sort_unstable();
        assert_eq!(levels, (0..64).collect::<Vec<_>>());
    }

    #[test]
    fn colours_stay_close_and_the_background_exact() {
        let size = SIZE[0] as usize * SIZE[1] as usize;
        let background = [27, 30, 34];
        // a dark ramp, a small red mark and the background
        let mut picture: Vec<Rgb> = (0..size).map(|at| [(at % 800 / 10) as u8, (at % 800 / 9) as u8, 60]).collect();
        picture[..size / 2].fill(background);
        picture[size - 200..].fill([210, 20, 30]);
        let palette = Palette::of(std::slice::from_ref(&picture), background);
        assert!(palette.colours.len() <= 256);
        let shown: Vec<_> = palette.numbers(&picture).iter().map(|&n| palette.colours[usize::from(n)]).collect();
        assert!(shown[..size / 2].iter().all(|&colour| colour == background));
        let furthest = picture.iter().zip(&shown).flat_map(|(a, b)| (0..3).map(|c| a[c].abs_diff(b[c]))).max();
        assert!(furthest.unwrap() <= 16, "{furthest:?}");
    }
}

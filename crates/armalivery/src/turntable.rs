//! A looping GIF of the painted model as it turns round once.

use std::io::Write;
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context, Result};
use glam::Vec3;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::camera::Camera;
use crate::gpu::{Filter, Globals, Gpu};
use crate::model::{Display, Worn};
use crate::vehicle::Vehicle;
use crate::whole_file;

pub const SIZE: [u32; 2] = [800, 500];
pub const ASPECT: f32 = SIZE[0] as f32 / SIZE[1] as f32;
pub const FRAMES: usize = 135;
/// Hundredths of a second for each frame. Many programs slow down anything below 2.
pub const DELAY: u16 = 3;
/// How far apart, from darkest to lightest, neighbouring pixels are pushed to hide the steps between the few colours.
const DITHER: f32 = 10.0;

type Rgb = [u8; 3];
/// A pixel of a frame; `None` where nothing but the background is seen.
type Seen = Option<Rgb>;

/// Where the camera is in the first picture, and how near. Degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Shot {
    /// 0 is the front of the model, 90 its right side and -90 its left.
    pub start: f32,
    /// Above the horizon.
    pub tilt: f32,
    /// 1: as large as it can be without being cut off as it turns.
    pub zoom: f32,
}

impl Shot {
    pub const STARTS: RangeInclusive<f32> = -180.0..=180.0;
    pub const TILTS: RangeInclusive<f32> = -90.0..=90.0;
    pub const ZOOMS: RangeInclusive<f32> = 0.5..=3.0;

    /// From where this camera looks, with all of the model in the picture.
    pub fn from(camera: &Camera) -> Self {
        let (yaw, pitch) = camera.degrees();
        Self { start: (360.0 - yaw).rem_euclid(360.0) - 180.0, tilt: pitch, zoom: 1.0 }
    }

    /// As near as the camera as well, as far as that goes.
    pub fn like(camera: &Camera, points: &[Vec3]) -> Self {
        let shot = Self::from(camera);
        let zoom = shot.camera(points).distance() / camera.distance();
        Self { zoom: zoom.clamp(*Self::ZOOMS.start(), *Self::ZOOMS.end()), ..shot }
    }

    pub fn is_usable(&self) -> bool {
        Self::STARTS.contains(&self.start) && Self::TILTS.contains(&self.tilt) && Self::ZOOMS.contains(&self.zoom)
    }

    /// For the first picture of a model with these points.
    pub fn camera(&self, points: &[Vec3]) -> Camera {
        let camera = Camera::framing(Vec3::ZERO, Vec3::ONE).looking(180.0 - self.start, self.tilt);
        camera.fitted_to_turn(points, ASPECT, FRAMES).closer(self.zoom)
    }
}

/// What a GIF shows of it: some things are for painting only.
pub fn shown(display: &Display) -> Display {
    Display { grid: false, wireframe: false, ..display.clone() }
}

/// All that has to be in the picture.
pub fn points(vehicle: &Vehicle, worn: Option<&Worn>, display: &Display) -> Vec<Vec3> {
    let mut points = vehicle.shown_points(display);
    points.extend(worn.iter().flat_map(|worn| worn.points()));
    points
}

pub fn globals(vehicle: &Vehicle, display: &Display, camera: &Camera) -> Globals {
    Globals {
        view_projection: camera.view_projection(ASPECT),
        eye: camera.eye(),
        line_offset: 0.0,
        light: vehicle.light(display, camera),
        lit: if display.lit { 1.0 } else { 0.0 },
    }
}

/// What there is to see, as the 3D view had it when it was asked for.
pub struct Turntable {
    pub gpu: Arc<Gpu>,
    pub vehicle: Arc<Vehicle>,
    pub worn: Option<Arc<Worn>>,
    /// As [`shown`] makes it.
    pub display: Display,
    pub shot: Shot,
    /// Whether it turns the other way round.
    pub is_reversed: bool,
    /// `None`: what is behind the picture shows through.
    pub background: Option<Rgb>,
}

impl Turntable {
    /// `percent`: how much of the work is done.
    pub fn save(self, path: &Path, percent: &AtomicU32) -> Result<()> {
        let pictures = self.pictures(|done| percent.store((done * 80 / FRAMES) as u32, Ordering::Relaxed))?;
        whole_file::write(path, |file| write(file, SIZE, &pictures, self.background, percent))
    }

    fn pictures(&self, progress: impl Fn(usize)) -> Result<Vec<Vec<Seen>>> {
        let first = self.shot.camera(&points(&self.vehicle, self.worn.as_deref(), &self.display));
        let (screen, view) = (self.gpu.off_screen(SIZE)?, self.gpu.view_binding(Filter::Smooth));
        let picture = |frame| {
            let share = frame as f32 / FRAMES as f32;
            let camera = first.turned(if self.is_reversed { -share } else { share });
            let globals = globals(&self.vehicle, &self.display, &camera);
            let draw = |background| {
                self.gpu.draw_off_screen(&screen, &view, &globals, background, |pass| {
                    if let Some(worn) = &self.worn {
                        worn.draw(pass);
                    }
                    self.vehicle.draw(pass, &self.display, None, None);
                })
            };
            let picture = match self.background {
                Some(background) => {
                    draw(background)?.into_iter().map(|pixel| (pixel != background).then_some(pixel)).collect()
                }
                // what is on black and on white tells how much of each pixel is covered
                None => {
                    draw([0; 3])?.into_iter().zip(draw([255; 3])?).map(|(black, white)| cut_out(black, white)).collect()
                }
            };
            progress(frame + 1);
            Ok(picture)
        };
        (0..FRAMES).map(picture).collect()
    }
}

/// What a pixel has without its background, when that was black and when it was white. A GIF has no half-transparent pixels, so
/// what is less than half covered is left out, and the rest keeps nothing of the background, which would be seen as a rim.
fn cut_out(black: Rgb, white: Rgb) -> Seen {
    let through: i32 = white.iter().zip(black).map(|(&white, black)| i32::from(white) - i32::from(black)).sum();
    let covered = 1.0 - through as f32 / (3.0 * 255.0);
    (covered >= 0.5).then(|| black.map(|channel| (f32::from(channel) / covered).round() as u8))
}

/// A GIF of these frames. `background`: as [`Turntable::background`].
fn write(
    file: impl Write,
    size: [u32; 2],
    pictures: &[Vec<Seen>],
    background: Option<Rgb>,
    percent: &AtomicU32,
) -> Result<()> {
    // a program that knows no transparency shows the first colour
    let palette = Palette::of(pictures, background.unwrap_or([255; 3]));
    percent.store(85, Ordering::Relaxed);
    let [width, height] = size.map(|side| side as u16);
    let frames: Vec<_> = pictures
        .par_iter()
        .map(|picture| {
            let numbers = palette.numbers(picture, size[0] as usize);
            let mut frame = gif::Frame::from_indexed_pixels(width, height, numbers, None);
            frame.delay = DELAY;
            if background.is_none() {
                frame.transparent = Some(0);
                // otherwise the frame before it would show through as well
                frame.dispose = gif::DisposalMethod::Background;
            }
            frame.make_lzw_pre_encoded();
            frame
        })
        .collect();
    percent.store(95, Ordering::Relaxed);
    let mut encoder = gif::Encoder::new(file, width, height, palette.colours.as_flattened())?;
    encoder.set_repeat(gif::Repeat::Infinite)?;
    frames.iter().try_for_each(|frame| encoder.write_lzw_pre_encoded_frame(frame))?;
    encoder.into_inner().context("the end of the file")?;
    Ok(())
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
    fn of(pictures: &[Vec<Seen>], background: Rgb) -> Self {
        // how often each colour occurs, and one example of it
        let mut found = vec![(0u32, [0; 3]); 1 << (3 * BITS)];
        for &colour in pictures.iter().flatten().flatten() {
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
            // the background is no colour of the model's, and can be a hole
            let nearest = (1..colours.len()).min_by_key(|&number| distance(&colours[number]));
            nearest.unwrap_or_default() as u8
        });
        let nearest = nearest.collect();
        Self { colours, nearest }
    }

    /// The pattern that hides the steps stays put from frame to frame, and leaves the background alone.
    fn numbers(&self, picture: &[Seen], width: usize) -> Vec<u8> {
        let number = |(at, colour): (usize, &Seen)| {
            let Some(colour) = colour else { return 0 };
            let push = threshold(at % width, at / width) * DITHER;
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
        let mut picture: Vec<Seen> =
            (0..size).map(|at| Some([(at % 800 / 10) as u8, (at % 800 / 9) as u8, 60])).collect();
        picture[..size / 2].fill(None);
        picture[size - 200..].fill(Some([210, 20, 30]));
        let palette = Palette::of(std::slice::from_ref(&picture), background);
        assert!(palette.colours.len() <= 256);
        let numbers = palette.numbers(&picture, SIZE[0] as usize);
        let shown: Vec<_> = numbers.iter().map(|&number| palette.colours[usize::from(number)]).collect();
        assert!(shown[..size / 2].iter().all(|&colour| colour == background));
        let both = picture.iter().zip(&shown).filter_map(|(wanted, shown)| Some((wanted.as_ref()?, shown)));
        let furthest = both.flat_map(|(a, b)| (0..3).map(|c| a[c].abs_diff(b[c]))).max();
        assert!(furthest.unwrap() <= 16, "{furthest:?}");
    }

    #[test]
    fn the_camera_is_where_it_was_put() {
        let points = [Vec3::new(-1.0, 0.0, -4.0), Vec3::new(1.0, 2.0, 4.0)];
        for (start, tilt, from) in
            [(0.0, 0.0, Vec3::NEG_Z), (90.0, 0.0, Vec3::X), (-90.0, 0.0, Vec3::NEG_X), (30.0, 90.0, Vec3::Y)]
        {
            let shot = Shot { start, tilt, zoom: 1.0 };
            let (camera, near) = (shot.camera(&points), Shot { zoom: 2.0, ..shot }.camera(&points));
            let way = camera.eye() - Vec3::Y;
            assert!(way.normalize().dot(from) > 0.9999, "{start} {tilt}: {way}");
            assert!((camera.distance() / near.distance() - 2.0).abs() < 1e-4);
            let again = Shot::like(&near, &points);
            let off = [(again.start - start).abs() % 360.0, again.tilt - tilt, again.zoom - 2.0];
            assert!(off.iter().all(|off| off.abs() < 0.01), "{off:?}");
            assert!(again.is_usable());
        }
        assert!(!Shot { start: 0.0, tilt: 91.0, zoom: 1.0 }.is_usable());
    }

    #[test]
    fn a_half_covered_pixel_keeps_nothing_of_the_background() {
        let paint = [200.0, 90.0, 10.0];
        let on = |covered: f32, background: f32| {
            paint.map(|channel: f32| (channel * covered + background * (1.0 - covered)).round() as u8)
        };
        let cut = |covered| cut_out(on(covered, 0.0), on(covered, 255.0));
        assert_eq!((cut(0.0), cut(0.4), cut(1.0)), (None, None, Some([200, 90, 10])));
        let edge = cut(0.6).unwrap();
        assert!(edge.iter().zip(paint).all(|(&a, b)| (f32::from(a) - b).abs() <= 2.0), "{edge:?}");
    }

    /// Puts the frames of a file together as every viewer does.
    fn played(file: &[u8], [width, height]: [u32; 2]) -> Vec<Vec<[u8; 4]>> {
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options.read_info(file).unwrap();
        let mut canvas = vec![[0; 4]; (width * height) as usize];
        let mut seen = Vec::new();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            assert_eq!([frame.width, frame.height].map(u32::from), [width, height]);
            let pixels = frame.buffer.as_chunks::<4>().0;
            canvas.iter_mut().zip(pixels).filter(|(_, new)| new[3] > 0).for_each(|(old, new)| *old = *new);
            seen.push(canvas.clone());
            if frame.dispose == gif::DisposalMethod::Background {
                canvas.fill([0; 4]);
            }
        }
        seen
    }

    #[test]
    fn what_moves_over_no_background_leaves_nothing_behind() {
        let size = [40, 8];
        // a square that goes to the right
        let square = |frame: usize| move |at: usize| (at % 40 / 8 == frame).then_some([220, 120, 20]);
        let pictures: Vec<Vec<Seen>> = (0..5).map(|frame| (0..320).map(square(frame)).collect()).collect();
        for background in [None, Some([213, 219, 221])] {
            let mut file = Vec::new();
            write(&mut file, size, &pictures, background, &AtomicU32::new(0)).unwrap();
            let frames = played(&file, size);
            assert_eq!(frames.len(), pictures.len());
            for (frame, picture) in frames.iter().zip(&pictures) {
                for (shown, wanted) in frame.iter().zip(picture) {
                    let nothing = background.map_or([0; 4], |[r, g, b]| [r, g, b, 255]);
                    assert_eq!(*shown, wanted.map_or(nothing, |[r, g, b]| [r, g, b, 255]));
                }
            }
        }
    }
}

//! Brush strokes. A stroke is a row of dabs; each dab colours the surface around its centre, in every slot at once.

use std::collections::BTreeMap;
use std::sync::Arc;

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::blend::over;
use crate::document::Document;
use crate::selection::share_of;
use crate::surface::{Prepared, Surface};
use crate::texels::{Ball, Piece, pieces, visit};
use crate::tiles::{Pixel, TILE_PIXELS, Tile};
use crate::tip::Tip;

/// Surfaces turned further away from the dab than this (cosine of the angle) are not painted: the far side of a thin
/// panel, but not the next side of a box.
const FACING: f32 = -0.05;

#[derive(Clone)]
pub struct Brush {
    pub tip: Tip,
    /// 0 to 1. A stroke never gets more opaque than this, however often it crosses itself.
    pub opacity: f32,
}

/// What a stroke does to the pixels it covers. It is the same kind for all of a stroke.
#[derive(Clone, Copy)]
pub enum Ink<'a> {
    Colour([u8; 3]),
    /// Takes the layer's paint away.
    Erase,
    /// Each pixel gets a colour of its own, which is asked for once in a stroke.
    Copy(&'a Source<'a>),
}

/// The colour for a place on the surface and the direction it faces; `None` where there is nothing to paint. The number
/// is for the source's own use: it is 0 at first, and what one call leaves there the next one gets, mostly for a texel
/// nearby.
pub type Source<'a> = dyn Fn(Vec3, Vec3, &mut usize) -> Option<Pixel> + Sync + 'a;

pub struct Dab {
    pub centre: Vec3,
    /// Of the surface at the centre.
    pub normal: Vec3,
    /// The directions of the tip's right and lower side, as long as 1.
    pub axes: [Vec3; 2],
    pub radius: f32,
    /// 0 to 1, on top of the brush's.
    pub opacity: f32,
    /// The surface's triangles within the tip's [reach](Tip::reach).
    pub triangles: Vec<usize>,
}

/// It only changes what is selected in the document, or everything when nothing is.
pub struct Stroke {
    layer: usize,
    brush: Brush,
    /// By slot and tile.
    touched: BTreeMap<(usize, usize), Touched>,
}

struct Touched {
    before: Option<Tile>,
    /// How much of the brush each pixel got: the most of any dab.
    coverage: Vec<u8>,
    /// What [`Ink::Copy`] gave each covered pixel; empty for the others.
    colours: Vec<Pixel>,
    /// What the source of the colours keeps for itself.
    hint: usize,
}

/// One triangle under one dab, within one tile.
struct Job {
    dab: usize,
    piece: Piece,
}

impl Stroke {
    pub fn new(layer: usize, brush: Brush) -> Self {
        Self { layer, brush, touched: BTreeMap::new() }
    }

    /// Paints dabs onto the document. `surface` may differ from call to call.
    pub fn add(&mut self, document: &mut Document, surface: &Surface, dabs: &[Dab], ink: Ink<'_>) {
        let brush = &self.brush;
        let mut jobs: Vec<Job> = dabs
            .par_iter()
            .enumerate()
            .flat_map(|(index, dab)| dab.triangles.par_iter().map(move |&triangle| (index, dab, triangle)))
            .flat_map_iter(|(index, dab, triangle)| jobs_of(surface, &brush.tip, index, dab, triangle))
            .collect();
        let layer = &document.layers()[self.layer];
        if matches!(ink, Ink::Erase) {
            // there is nothing to take away where nothing was painted
            jobs.retain(|job| layer.slots[job.piece.tile.0].get(job.piece.tile.1).is_some());
        }
        let selection = document.selection().cloned();
        if let Some(selection) = &selection {
            jobs.retain(|job| selection.tile(job.piece.tile).is_some());
        }
        // the dab and the triangle count too: the first one to cover a pixel decides which colour is copied to it
        jobs.par_sort_unstable_by_key(|job| (job.piece.tile, job.dab, job.piece.triangle));
        let jobs: BTreeMap<_, _> =
            jobs.chunk_by(|a, b| a.piece.tile == b.piece.tile).map(|jobs| (jobs[0].piece.tile, jobs)).collect();
        for &tile in jobs.keys() {
            self.touched.entry(tile).or_insert_with(|| Touched {
                before: layer.slots[tile.0].get(tile.1).cloned(),
                coverage: vec![0; TILE_PIXELS],
                colours: if matches!(ink, Ink::Copy(_)) { vec![[0; 4]; TILE_PIXELS] } else { Vec::new() },
                hint: 0,
            });
        }

        let work: Vec<_> =
            self.touched.iter_mut().filter_map(|(tile, touched)| Some((*tile, touched, *jobs.get(tile)?))).collect();
        let painted: Vec<_> = work
            .into_par_iter()
            .filter_map(|(tile, touched, jobs)| {
                let mut changed = false;
                for job in jobs {
                    changed |= touched.cover(surface, job, &dabs[job.dab], &brush.tip, ink);
                }
                changed
                    .then(|| (tile, touched.painted(brush.opacity, ink, selection.as_ref().and_then(|s| s.tile(tile)))))
            })
            .collect();
        for ((slot, tile), content) in painted {
            document.replace_tile(self.layer, slot, tile, Some(content));
        }
    }

    /// Makes the stroke one step to undo.
    pub fn finish(self, document: &mut Document) {
        for ((slot, tile), touched) in self.touched {
            let after = document.layers()[self.layer].slots[slot].get(tile);
            if after == touched.before.as_ref() {
                document.replace_tile(self.layer, slot, tile, touched.before);
            } else if after.is_some_and(|pixels| pixels.iter().all(|pixel| pixel[3] == 0)) {
                // a tile without paint is no tile, so that an erased slot counts as unpainted
                document.replace_tile(self.layer, slot, tile, None);
            }
        }
        document.commit();
    }
}

impl Touched {
    /// The pixels from before the stroke with the brush applied once. `selected`: how much of each pixel it may change.
    fn painted(&self, opacity: f32, ink: Ink<'_>, selected: Option<&[u8]>) -> Tile {
        let paint = |(index, &coverage): (usize, &u8)| -> Pixel {
            let before = self.before.as_ref().map_or([0; 4], |pixels| pixels[index]);
            let amount = f32::from(coverage) / 255.0 * opacity * share_of(selected, index);
            match ink {
                Ink::Colour([r, g, b]) => over(before, [r, g, b, 255], amount),
                Ink::Copy(_) => {
                    let colour = self.colours[index];
                    over(before, colour, amount * f32::from(colour[3]) / 255.0)
                }
                Ink::Erase => match (f32::from(before[3]) * (1.0 - amount) + 0.5) as u8 {
                    0 => [0; 4],
                    alpha => [before[0], before[1], before[2], alpha],
                },
            }
        };
        Arc::new(self.coverage.iter().enumerate().map(paint).collect())
    }

    /// Raises the coverage to what one dab gives the tile through one triangle. Returns whether any pixel's changed.
    fn cover(&mut self, surface: &Surface, job: &Job, dab: &Dab, tip: &Tip, ink: Ink<'_>) -> bool {
        let triangle = &surface.triangles[job.piece.triangle];
        let reach = reach(tip, dab, triangle);
        match tip {
            Tip::Round { hardness } => {
                // even a hard brush fades over one texel
                let inner = (dab.radius * hardness).min(reach - triangle.texel).max(0.0);
                self.raise(surface, job, dab, reach, ink, |distance_squared, _| {
                    let t = ((distance_squared.sqrt() - inner) / (reach - inner)).clamp(0.0, 1.0);
                    (1.0 - t * t * (3.0 - 2.0 * t)) * 255.0
                })
            }
            Tip::Image(image) => {
                let radius = at_least_a_texel(dab, triangle);
                let level = image.level_for(radius * 2.0 / triangle.texel);
                let [right, down] = dab.axes;
                self.raise(surface, job, dab, reach, ink, |distance_squared, from_centre| {
                    // it is wrapped around edges, not projected: as far from the centre as the texel is
                    let across = Vec2::new(from_centre.dot(right), from_centre.dot(down));
                    let stretch = (distance_squared / across.length_squared().max(f32::MIN_POSITIVE)).sqrt();
                    level.at(across * stretch / radius)
                })
            }
        }
    }

    /// `amount`: what the tip gives a texel, 0 to 255, by its squared distance and the way to it from the dab's centre.
    fn raise(
        &mut self,
        surface: &Surface,
        job: &Job,
        dab: &Dab,
        reach: f32,
        ink: Ink<'_>,
        amount: impl Fn(f32, Vec3) -> f32,
    ) -> bool {
        let normal = surface.triangles[job.piece.triangle].normal;
        let most = (255.0 * dab.opacity + 0.5) as u8;
        let mut changed = false;
        visit(
            surface,
            &job.piece,
            Ball { centre: dab.centre, radius: reach },
            |index, distance_squared, from_centre| {
                let covered = &mut self.coverage[index];
                if *covered >= most {
                    return; // most of a dab lies on the one before it
                }
                let value = (amount(distance_squared, from_centre) * dab.opacity + 0.5) as u8;
                if value > *covered {
                    if let Ink::Copy(source) = ink
                        && *covered == 0
                    {
                        let colour = source(dab.centre + from_centre, normal, &mut self.hint);
                        self.colours[index] = colour.unwrap_or_default();
                    }
                    *covered = value;
                    changed = true;
                }
            },
        );
        changed
    }
}

/// Even the smallest dab covers the texel it is on.
fn at_least_a_texel(dab: &Dab, triangle: &Prepared) -> f32 {
    dab.radius.max(triangle.texel / 2.0)
}

/// How far from the dab's centre the triangle's texels may get paint.
fn reach(tip: &Tip, dab: &Dab, triangle: &Prepared) -> f32 {
    let fading = match tip {
        Tip::Round { .. } => 0.5,
        Tip::Image(_) => 1.5, // the smaller versions of a picture are a little blurred
    };
    tip.reach(at_least_a_texel(dab, triangle)) + triangle.texel * fading
}

/// The pieces of this triangle that may get paint from the dab.
fn jobs_of(surface: &Surface, tip: &Tip, index: usize, dab: &Dab, number: usize) -> Vec<Job> {
    let triangle = &surface.triangles[number];
    if triangle.normal.dot(dab.normal) < FACING {
        return Vec::new();
    }
    let ball = Ball { centre: dab.centre, radius: reach(tip, dab, triangle) };
    pieces(surface, ball, number).into_iter().map(|piece| Job { dab: index, piece }).collect()
}

/// Places dabs along the pointer's way.
#[derive(Default)]
pub struct Spacing {
    /// Where the pointer was, and how hard it was pressed there.
    last: Option<(Vec3, f32)>,
    /// Way until the next dab.
    rest: f32,
}

impl Spacing {
    /// The dabs for a move to `to`, each with the pressure there. `joined`: whether the surface continues from the last
    /// point to this one; if not, the way starts again here. `step`: the distance from a dab with a given pressure to the
    /// next one, more than 0.
    pub fn move_to(&mut self, to: Vec3, pressure: f32, joined: bool, step: impl Fn(f32) -> f32) -> Vec<(Vec3, f32)> {
        let Some((from, pressure_before)) = self.last.replace((to, pressure)).filter(|_| joined) else {
            self.rest = step(pressure);
            return vec![(to, pressure)];
        };
        let length = from.distance(to);
        let mut out = Vec::new();
        let mut next = self.rest;
        while next <= length {
            let share = next / length;
            let pressure = pressure_before + (pressure - pressure_before) * share;
            out.push((from.lerp(to, share), pressure));
            next += step(pressure);
        }
        self.rest = next - length;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Slot;
    use crate::surface::Triangle;
    use crate::{Alignment, BuiltIn, Snapshot, TipImage, mirrored, upright};

    const GREY: Pixel = [100, 100, 100, 255];
    const RED: [u8; 3] = [255, 0, 0];

    fn document(sizes: &[[u32; 2]]) -> Document {
        let slot = |(index, &size): (usize, &[u32; 2])| {
            Slot::new(format!("camo{index}"), size, vec![GREY; (size[0] * size[1]) as usize]).unwrap()
        };
        Document::new(sizes.iter().enumerate().map(slot).collect())
    }

    fn brush(opacity: f32, hardness: f32) -> Brush {
        Brush { tip: Tip::Round { hardness }, opacity }
    }

    /// A dab facing +z that is tried on every triangle.
    fn dab(surface: &Surface, centre: Vec3, radius: f32) -> Dab {
        let triangles = (0..surface.triangles.len()).collect();
        Dab { centre, normal: Vec3::Z, axes: upright(Vec3::Z), radius, opacity: 1.0, triangles }
    }

    fn paint(document: &mut Document, surface: &Surface, brush: Brush, dabs: &[(Vec3, f32)]) {
        paint_with(document, surface, brush, dabs, Ink::Colour(RED));
    }

    fn paint_with(document: &mut Document, surface: &Surface, brush: Brush, dabs: &[(Vec3, f32)], ink: Ink<'_>) {
        let mut stroke = Stroke::new(0, brush);
        for &(centre, radius) in dabs {
            stroke.add(document, surface, &[dab(surface, centre, radius)], ink);
        }
        stroke.finish(document);
    }

    /// A rectangle in the plane z = 0 as two triangles, showing a rectangle of the slot's texture.
    fn panel(slot: usize, [left, bottom, right, top]: [f32; 4], [u0, v0, u1, v1]: [f32; 4]) -> [Triangle; 2] {
        let corner = |x: usize, y: usize| {
            (Vec3::new([left, right][x], [top, bottom][y], 0.0), Vec2::new([u0, u1][x], [v0, v1][y]))
        };
        [[(0, 1), (1, 1), (1, 0)], [(0, 1), (1, 0), (0, 0)]].map(|corners| {
            let corners = corners.map(|(x, y)| corner(x, y));
            Triangle { slot, uvs: corners.map(|(_, uv)| uv), corners: corners.map(|(position, _)| position) }
        })
    }

    /// Two panels of one metre side by side: the left one on slot 0 (upright, half of 512 x 512), the right one on slot 1
    /// in two islands, the upper one turned upside down.
    fn three_islands() -> Surface {
        let left = panel(0, [-1.0, -0.5, 0.0, 0.5], [0.25, 0.25, 0.75, 0.75]);
        let upper = panel(1, [0.0, 0.0, 1.0, 0.5], [0.9, 0.4, 0.1, 0.1]);
        let lower = panel(1, [0.0, -0.5, 1.0, 0.0], [0.1, 0.6, 0.9, 0.9]);
        Surface::new(&[[512, 512], [1024, 512]], left.into_iter().chain(upper).chain(lower).collect())
    }

    /// The colour of the surface at a point, from the texel it lies on.
    fn colour_at(document: &Document, flat: &[Vec<Pixel>], surface: &Surface, point: Vec3) -> Pixel {
        for triangle in &surface.triangles {
            let [a, b, c] = triangle.corners;
            let normal = (b - a).cross(c - a);
            let share = |from: Vec3, to: Vec3| (to - from).cross(point - from).dot(normal) / normal.length_squared();
            let weights = [share(b, c), share(c, a), share(a, b)];
            if weights.iter().all(|&weight| weight >= -1e-6) {
                let at: Vec2 = triangle.at.iter().zip(weights).map(|(&at, weight)| at * weight).sum();
                let size = document.slots()[triangle.slot].size();
                return flat[triangle.slot]
                    [at.y as usize % size[1] as usize * size[0] as usize + at.x as usize % size[0] as usize];
            }
        }
        panic!("{point} is not on the surface");
    }

    #[test]
    fn a_dab_is_round_across_slots_and_seams() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        let centre = Vec3::new(0.03, 0.02, 0.0);
        paint(&mut document, &surface, brush(1.0, 1.0), &[(centre, 0.3)]);
        let flat = [document.flatten(0), document.flatten(1)];
        let mut painted = 0;
        for i in 0..400 {
            for j in 0..200 {
                let point = Vec3::new((i as f32 + 0.5) / 200.0 - 1.0, (j as f32 + 0.5) / 200.0 - 0.5, 0.0);
                let colour = colour_at(&document, &flat, &surface, point);
                let distance = point.distance(centre);
                if distance < 0.29 {
                    assert_eq!(colour, [255, 0, 0, 255], "{point}");
                    painted += 1;
                } else if distance > 0.31 {
                    assert_eq!(colour, GREY, "{point}");
                }
            }
        }
        assert!(painted > 9000);
    }

    #[test]
    fn paint_runs_into_the_gutter_but_not_onto_the_next_island() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        paint(&mut document, &surface, brush(1.0, 1.0), &[(Vec3::new(-0.05, 0.0, 0.0), 0.04)]);
        let flat = document.flatten(0);
        let at = |x: usize| flat[256 * 512 + x];
        // the panel ends at column 383; its last 10 mm (2.5 texels) are not reached, so nor is the gutter
        assert_eq!((at(370), at(383), at(385)), ([255, 0, 0, 255], GREY, GREY));
        paint(&mut document, &surface, brush(1.0, 1.0), &[(Vec3::ZERO, 0.04)]);
        let flat = document.flatten(0);
        let at = |x: usize| flat[256 * 512 + x];
        assert_eq!((at(383), at(384), at(387), at(388)), ([255, 0, 0, 255], [255, 0, 0, 255], [255, 0, 0, 255], GREY));
    }

    #[test]
    fn every_texel_of_a_fine_mesh_is_covered() {
        // 40 x 40 uneven cells on 256 x 256 texels: any gap between triangles would show
        let line = |i: usize| {
            (i as f32 / 40.0 + if i % 40 == 0 { 0.0 } else { (i as f32 * 1.7).sin() * 0.008 }).clamp(0.0, 1.0)
        };
        let cells = (0..40).flat_map(|x| (0..40).map(move |y| (x, y)));
        let triangles = cells.flat_map(|(x, y)| {
            let [l, r, t, b] = [line(x), line(x + 1), line(y), line(y + 1)];
            panel(0, [l, 1.0 - b, r, 1.0 - t], [l, t, r, b])
        });
        let surface = Surface::new(&[[256, 256]], triangles.collect());
        let mut document = document(&[[256, 256]]);
        paint(&mut document, &surface, brush(1.0, 1.0), &[(Vec3::new(0.5, 0.5, 0.0), 1.0)]);
        assert!(document.flatten(0).iter().all(|&pixel| pixel == [255, 0, 0, 255]));
    }

    #[test]
    fn a_stroke_never_passes_its_opacity_but_the_next_one_does() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        let across = |document: &mut Document| {
            let dabs: Vec<_> = (0..30).map(|i| (Vec3::new(-0.6 + i as f32 * 0.02, 0.0, 0.0), 0.2)).collect();
            paint(document, &surface, brush(0.5, 0.5), &dabs);
        };
        across(&mut document);
        let middle = 256 * 512 + 256;
        assert_eq!(document.flatten(0)[middle], [178, 50, 50, 255]);
        assert!(document.flatten(0).iter().all(|pixel| pixel[0] <= 178));
        across(&mut document);
        assert_eq!(document.flatten(0)[middle], [217, 25, 25, 255]);
        document.undo();
        assert_eq!(document.flatten(0)[middle], [178, 50, 50, 255]);
        document.undo();
        assert!(document.flatten(0).iter().all(|&pixel| pixel == GREY) && !document.is_painted(0));
    }

    #[test]
    fn softness_fades_towards_the_edge() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        paint(&mut document, &surface, brush(1.0, 0.0), &[(Vec3::new(-0.5, 0.0, 0.0), 0.25)]);
        let flat = document.flatten(0);
        let reds: Vec<u8> = (256..256 + 68).map(|x| flat[256 * 512 + x][0]).collect();
        assert!(reds.is_sorted_by(|a, b| a >= b) && reds[0] >= 254 && reds[67] == 100, "{reds:?}");
        assert!(reds[32].abs_diff(178) < 5, "half way it is half as strong: {}", reds[32]);
    }

    #[test]
    fn the_eraser_brings_the_texture_back_and_leaves_no_empty_tiles() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        let centre = Vec3::new(-0.5, 0.0, 0.0);
        let erase = |document: &mut Document, opacity| {
            paint_with(document, &surface, brush(opacity, 1.0), &[(centre, 0.2)], Ink::Erase);
        };
        erase(&mut document, 1.0);
        assert!(!document.can_undo(), "erasing nothing is not an action");

        paint(&mut document, &surface, brush(1.0, 1.0), &[(centre, 0.1)]);
        erase(&mut document, 0.5);
        assert_eq!(document.flatten(0)[256 * 512 + 256], [178, 50, 50, 255]);
        erase(&mut document, 1.0);
        assert!(!document.is_painted(0) && document.flatten(0).iter().all(|&pixel| pixel == GREY));
        document.undo();
        assert!(document.is_painted(0));
    }

    #[test]
    fn the_far_side_of_a_panel_stays_clean() {
        let front = panel(0, [0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.5, 1.0]);
        let mut back = panel(0, [0.0, 0.0, 1.0, 1.0], [0.5, 0.0, 1.0, 1.0]);
        back.iter_mut().for_each(|triangle| {
            triangle.corners.swap(0, 1);
            triangle.uvs.swap(0, 1);
        });
        let surface = Surface::new(&[[256, 128]], front.into_iter().chain(back).collect());
        let mut document = document(&[[256, 128]]);
        paint(&mut document, &surface, brush(1.0, 1.0), &[(Vec3::new(0.5, 0.5, 0.0), 0.2)]);
        let flat = document.flatten(0);
        assert_eq!((flat[64 * 256 + 64], flat[64 * 256 + 192]), ([255, 0, 0, 255], GREY));
    }

    #[test]
    fn paint_wraps_where_the_texture_repeats() {
        let surface = Surface::new(&[[128, 512]], panel(0, [0.0, 0.0, 2.0, 1.0], [0.5, 2.0, 2.5, 3.0]).into());
        let mut document = document(&[[128, 512]]);
        // the middle of the panel shows u = 1.5, 50 mm are 3.2 texels
        paint(&mut document, &surface, brush(1.0, 1.0), &[(Vec3::new(0.5, 0.5, 0.0), 0.05)]);
        let flat = document.flatten(0);
        let row = &flat[256 * 128..][..128];
        assert_eq!((row[0], row[127], row[64]), ([255, 0, 0, 255], [255, 0, 0, 255], GREY));
    }

    #[test]
    fn painting_on_the_texture_itself() {
        let sizes = [[256, 256], [1024, 512]];
        let surface = Surface::flat(&sizes);
        let mut document = document(&sizes);
        let mut stroke = Stroke::new(0, brush(1.0, 1.0));
        let dab = Dab { triangles: vec![2, 3], ..dab(&surface, Vec3::new(1000.5, 256.5, 0.0), 40.0) };
        stroke.add(&mut document, &surface, &[dab], Ink::Colour(RED));
        stroke.finish(&mut document);
        let flat = document.flatten(1);
        let at = |x: usize, y: usize| flat[y * 1024 + x];
        assert_eq!(
            (at(1000, 256), at(1023, 256), at(961, 256), at(959, 256)),
            ([255, 0, 0, 255], [255, 0, 0, 255], [255, 0, 0, 255], GREY)
        );
        assert_eq!((at(0, 256), at(1000, 217), at(1000, 215)), (GREY, [255, 0, 0, 255], GREY));
        assert!(!document.is_painted(0));
    }

    #[test]
    fn the_smallest_brush_still_paints() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        paint(&mut document, &surface, brush(1.0, 1.0), &[(Vec3::new(-0.5, 0.0, 0.0), 1e-5)]);
        assert!(document.is_painted(0));
    }

    #[test]
    fn dabs_are_evenly_spaced_along_the_way() {
        let mut spacing = Spacing::default();
        let mut xs = |x: f32, joined| {
            let dabs = spacing.move_to(Vec3::new(x, 0.0, 0.0), 1.0, joined, |_| 1.0);
            dabs.iter().map(|(dab, _)| dab.x).collect::<Vec<_>>()
        };
        assert_eq!(xs(0.0, true), [0.0]);
        assert_eq!(xs(0.75, true), [0.0; 0]);
        assert_eq!(xs(2.5, true), [1.0, 2.0]);
        assert_eq!(xs(3.0, true), [3.0]);
        assert_eq!(xs(9.0, false), [9.0]);
        assert_eq!(xs(8.0, true), [8.0]);
    }

    #[test]
    fn a_lighter_pen_places_its_dabs_closer() {
        let mut spacing = Spacing::default();
        let step = |pressure: f32| pressure;
        assert_eq!(spacing.move_to(Vec3::ZERO, 1.0, true, step), [(Vec3::ZERO, 1.0)]);
        let dabs = spacing.move_to(Vec3::new(4.0, 0.0, 0.0), 0.0625, true, step);
        assert!(dabs.is_sorted_by(|a, b| a.0.x < b.0.x && a.1 > b.1), "{dabs:?}");
        let (first, last) = (dabs[1].0.x - dabs[0].0.x, dabs[dabs.len() - 1].0.x - dabs[dabs.len() - 2].0.x);
        assert!(first > 0.6 && last < 0.15, "{first} {last}");
    }

    /// A tip of 64 x 64 whose upper left quarter paints.
    fn quarter() -> Tip {
        let amounts: Vec<u8> = (0..64 * 64).map(|i| if i % 64 < 32 && i < 64 * 32 { 255 } else { 0 }).collect();
        Tip::Image(Arc::new(TipImage::new(&amounts, [64, 64]).unwrap()))
    }

    #[test]
    fn a_tip_lies_upright_on_the_surface_across_slots_and_turned_islands() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        let brush = Brush { tip: quarter(), opacity: 1.0 };
        paint(&mut document, &surface, brush, &[(Vec3::new(0.1, 0.0, 0.0), 0.3)]);
        let flat = [document.flatten(0), document.flatten(1)];
        let red = |x: f32, y: f32| colour_at(&document, &flat, &surface, Vec3::new(x, y, 0.0))[0] > 200;
        // up to the corner of the square, and nothing in the other quarters
        for (x, y) in [(-0.18, 0.28), (-0.05, 0.1), (0.05, 0.05), (0.08, 0.28)] {
            assert!(red(x, y) && !red(0.2 - x, y) && !red(x, -y) && !red(0.2 - x, -y), "{x}, {y}");
        }
        assert!(!red(-0.22, 0.1) && !red(0.05, 0.32));
    }

    #[test]
    fn a_tip_turns_with_its_axes() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        let mut stroke = Stroke::new(0, Brush { tip: quarter(), opacity: 1.0 });
        // a quarter turn clockwise takes the upper left quarter to the upper right
        let dab = Dab { axes: [Vec3::NEG_Y, Vec3::NEG_X], ..dab(&surface, Vec3::new(-0.5, 0.0, 0.0), 0.2) };
        stroke.add(&mut document, &surface, &[dab], Ink::Colour(RED));
        stroke.finish(&mut document);
        let flat = document.flatten(0);
        let red = |x: usize, y: usize| flat[y * 512 + x][0] > 200;
        assert_eq!([red(236, 236), red(276, 236), red(236, 276), red(276, 276)], [false, true, false, false]);
    }

    #[test]
    fn a_tip_is_wrapped_around_an_edge() {
        // a wall from the edge of the first panel to the rear
        let front = panel(0, [0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.5, 1.0]);
        let mut side = panel(0, [1.0, 0.0, 2.0, 1.0], [0.5, 0.0, 1.0, 1.0]);
        side.iter_mut().flat_map(|t| &mut t.corners).for_each(|c| *c = Vec3::new(1.0, c.y, 1.0 - c.x));
        let surface = Surface::new(&[[512, 256]], front.into_iter().chain(side).collect());
        let mut document = document(&[[512, 256]]);
        let square = Tip::Image(Arc::new(TipImage::built_in(BuiltIn::Square)));
        paint(&mut document, &surface, Brush { tip: square, opacity: 1.0 }, &[(Vec3::new(0.9, 0.5, 0.0), 0.3)]);
        let flat = document.flatten(0);
        let row: Vec<bool> = (0..512).map(|x| flat[128 * 512 + x][0] > 200).collect();
        let (first, last) = (row.iter().position(|&red| red).unwrap(), row.iter().rposition(|&red| red).unwrap());
        // 0.3 m to the left, and to the right as far as is 0.3 m away around the corner: 0.283 m of the wall
        assert!(first.abs_diff(154) <= 1 && last.abs_diff(256 + 72) <= 2, "{first} to {last}");
    }

    #[test]
    fn a_dab_has_an_opacity_of_its_own() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        let mut stroke = Stroke::new(0, brush(0.5, 1.0));
        for (x, opacity) in [(-0.7, 1.0), (-0.3, 0.5), (-0.3, 0.2)] {
            let dab = Dab { opacity, ..dab(&surface, Vec3::new(x, 0.0, 0.0), 0.1) };
            stroke.add(&mut document, &surface, &[dab], Ink::Colour(RED));
        }
        stroke.finish(&mut document);
        let flat = document.flatten(0);
        let at = |x: f32| flat[256 * 512 + (384.0 + x * 256.0) as usize][0];
        assert_eq!((at(-0.7), at(-0.3)), (178, 139));
    }

    #[test]
    fn both_sides_of_the_model_are_painted_in_their_own_slots() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        let mut stroke = Stroke::new(0, Brush { tip: quarter(), opacity: 1.0 });
        let one = dab(&surface, Vec3::new(-0.5, 0.0, 0.0), 0.2);
        let other =
            Dab { centre: mirrored(one.centre), axes: one.axes.map(mirrored), ..dab(&surface, one.centre, 0.2) };
        stroke.add(&mut document, &surface, &[one, other], Ink::Colour(RED));
        stroke.finish(&mut document);
        let flat = [document.flatten(0), document.flatten(1)];
        let red = |x: f32, y: f32| colour_at(&document, &flat, &surface, Vec3::new(x, y, 0.0))[0] > 200;
        let mut count = 0;
        for i in 0..100 {
            for j in 0..100 {
                let (x, y) = (i as f32 / 100.0 + 0.003, j as f32 / 100.0 - 0.497);
                // texels of the two slots are not alike, so the very edge is not either
                let is_edge = [0.3, 0.5, 0.7].iter().any(|edge| (x - edge).abs() < 0.01)
                    || [0.0, 0.2].iter().any(|edge| (y - edge).abs() < 0.01);
                assert!(is_edge || red(x, y) == red(-x, y), "{x}, {y}");
                count += usize::from(red(x, y));
            }
        }
        assert!((350..450).contains(&count), "{count}");
        document.undo();
        assert!(!document.is_painted(0) && !document.is_painted(1), "one step");
    }

    #[test]
    fn a_dab_on_the_texture_is_found_on_the_other_side() {
        let surface = three_islands();
        // the left panel: 256 texels a metre, x from -1 at texel 128, y down from 0.5 at texel 128
        let near = |a: Vec3, b: Vec3| assert!(a.distance(b) < 1e-4, "{a}, not {b}");
        let lifted = surface.lift(0, Vec2::new(192.0, 256.0), 20.0, |_| true);
        assert_eq!(lifted.len(), 1);
        near(lifted[0].centre, Vec3::new(-0.75, 0.0, 0.0));
        near(lifted[0].nearest, lifted[0].centre);
        near(lifted[0].steps[1] * 256.0, Vec3::NEG_Y);
        assert!((lifted[0].texel - 1.0 / 256.0).abs() < 1e-6);
        // beside the island, where only the dab's edge is on it, and out of reach or hidden
        let beside = surface.lift(0, Vec2::new(118.0, 256.0), 20.0, |_| true);
        near(beside[0].centre, Vec3::new(-1.0 - 10.0 / 256.0, 0.0, 0.0));
        near(beside[0].nearest, Vec3::new(-1.0, 0.0, 0.0));
        assert!(surface.lift(0, Vec2::new(118.0, 256.0), 5.0, |_| true).is_empty());
        assert!(surface.lift(0, Vec2::new(192.0, 256.0), 20.0, |_| false).is_empty());
        // between the two islands of the other slot: both
        assert_eq!(surface.lift(1, Vec2::new(512.0, 256.0), 60.0, |_| true).len(), 2);
    }

    #[test]
    fn a_dab_on_a_repeat_of_the_texture_is_lifted_too() {
        let surface = Surface::new(&[[128, 512]], panel(0, [0.0, 0.0, 1.0, 1.0], [0.75, 0.0, 1.25, 1.0]).into());
        let lifted = surface.lift(0, Vec2::new(16.0, 256.0), 4.0, |_| true);
        assert!(lifted[0].centre.distance(Vec3::new(0.75, 0.5, 0.0)) < 1e-4, "{:?}", lifted);
    }

    #[test]
    fn a_detail_is_cloned_from_one_slot_to_another() {
        let surface = three_islands();
        let mut document = document(&[[512, 512], [1024, 512]]);
        // on the left panel (slot 0) a spot with a smaller one on its upper left
        paint(&mut document, &surface, brush(1.0, 1.0), &[(Vec3::new(-0.5, 0.0, 0.0), 0.1)]);
        let blue = Ink::Colour([0, 0, 255]);
        paint_with(&mut document, &surface, brush(1.0, 1.0), &[(Vec3::new(-0.55, 0.05, 0.0), 0.03)], blue);

        let snapshot = Snapshot::new(&document);
        let (from, to) = (Vec3::new(-0.5, 0.0, 0.0), Vec3::new(0.5, 0.05, 0.0));
        let alignment = Alignment::new((to, Vec3::Z), (from, Vec3::Z));
        // the left panel is all there is to copy from: texels run right and down from (-1, 0.5)
        let source = |place: Vec3, _: Vec3, _: &mut usize| {
            let at = alignment.place(place);
            let texel = Vec2::new(at.x + 1.0, 0.5 - at.y) * 256.0 + 128.0;
            (at.x < 0.0).then(|| snapshot.colour(0, texel))
        };
        let dabs = [(to, 0.2), (to + Vec3::new(0.1, 0.0, 0.0), 0.2)];
        paint_with(&mut document, &surface, brush(1.0, 1.0), &dabs, Ink::Copy(&source));
        let flat = [document.flatten(0), document.flatten(1)];
        let at = |x: f32, y: f32| colour_at(&document, &flat, &surface, Vec3::new(x, y, 0.0));
        assert_eq!(at(0.5, 0.05), [255, 0, 0, 255]);
        assert_eq!(at(0.45, 0.1), [0, 0, 255, 255], "neither mirrored nor upside down");
        assert_eq!(at(0.42, 0.05), [255, 0, 0, 255]);
        assert_eq!((at(0.5, -0.1), at(0.64, 0.05)), (GREY, GREY), "the surroundings come along");
        // where the source ends nothing is painted
        document.undo();
        paint_with(&mut document, &surface, brush(1.0, 1.0), &[(Vec3::new(1.2, 0.0, 0.0), 0.15)], Ink::Copy(&source));
        assert!(!document.is_painted(1));
    }

    #[test]
    fn a_stroke_does_not_clone_its_own_paint() {
        let surface = Surface::flat(&[[512, 64]]);
        let mut document = document(&[[512, 64]]);
        paint(&mut document, &surface, brush(1.0, 1.0), &[(Vec3::new(50.0, 32.0, 0.0), 10.0)]);
        let snapshot = Snapshot::new(&document);
        let source = |place: Vec3, _: Vec3, _: &mut usize| Some(snapshot.colour(0, place.truncate() - Vec2::X * 30.0));
        let dabs: Vec<_> = (0..60).map(|i| (Vec3::new(80.0 + i as f32 * 5.0, 32.0, 0.0), 12.0)).collect();
        paint_with(&mut document, &surface, brush(1.0, 1.0), &dabs, Ink::Copy(&source));
        let flat = document.flatten(0);
        let reds = (0..512).filter(|x| flat[32 * 512 + x] == [255, 0, 0, 255]).count();
        assert_eq!(reds, 40, "the spot and one copy of it");
    }

    /// `cargo test --release -p paint-core -- --ignored --nocapture`
    #[test]
    #[ignore = "measures speed"]
    fn speed_of_a_large_brush() {
        // a ball of one metre, two 4096 textures, 40 000 triangles
        let sizes = [[4096, 4096], [4096, 4096]];
        let point = |i: usize, j: usize| {
            let (turn, height) = (i as f32 / 200.0 * std::f32::consts::TAU, j as f32 / 100.0 * std::f32::consts::PI);
            Vec3::new(turn.cos() * height.sin(), height.cos(), turn.sin() * height.sin())
        };
        let mut triangles = Vec::new();
        for (i, j) in (0..200).flat_map(|i| (0..100).map(move |j| (i, j))) {
            let slot = i / 100;
            let uv = |i: usize, j: usize| Vec2::new((i - slot * 100) as f32 / 100.0, j as f32 / 100.0);
            for corners in [[(i, j), (i + 1, j), (i + 1, j + 1)], [(i, j), (i + 1, j + 1), (i, j + 1)]] {
                triangles.push(Triangle {
                    slot,
                    uvs: corners.map(|(i, j)| uv(i, j)),
                    corners: corners.map(|(i, j)| point(i, j)),
                });
            }
        }
        let start = std::time::Instant::now();
        let surface = Surface::new(&sizes, triangles);
        println!("surface prepared in {:?} ({} gutter texels)", start.elapsed(), surface.gutter.len());
        let mut document = document(&sizes);
        let mut preview = crate::Preview::new(&document);
        let start = std::time::Instant::now();
        preview.update(&mut document, drop);
        println!("first preview in {:?}", start.elapsed());
        let chalk = Tip::Image(Arc::new(TipImage::built_in(BuiltIn::Chalk)));
        let tips = [("round", Tip::Round { hardness: 0.5 }), ("chalk", chalk)];
        let brushes = [0.05, 0.25, 0.5].into_iter().flat_map(|radius| tips.iter().map(move |tip| (radius, tip)));
        for (radius, (name, tip)) in brushes {
            let mut stroke = Stroke::new(0, Brush { tip: tip.clone(), opacity: 0.8 });
            let (mut painting, mut previewing) = (Vec::new(), Vec::new());
            for frame in 0..30 {
                let dabs: Vec<Dab> = (0..4)
                    .map(|i| {
                        let turn = 2.6 + (frame * 4 + i) as f32 * 0.05 * radius * 2.0;
                        let centre = Vec3::new(turn.cos(), 0.0, turn.sin());
                        let near = |t: &usize| {
                            surface.triangles[*t].corners.iter().any(|c| c.distance(centre) < tip.reach(radius) + 0.05)
                        };
                        Dab {
                            centre,
                            normal: centre,
                            axes: upright(centre),
                            radius,
                            opacity: 1.0,
                            triangles: (0..surface.triangles.len()).filter(near).collect(),
                        }
                    })
                    .collect();
                let start = std::time::Instant::now();
                stroke.add(&mut document, &surface, &dabs, Ink::Colour(RED));
                painting.push(start.elapsed());
                let start = std::time::Instant::now();
                preview.update(&mut document, drop);
                previewing.push(start.elapsed());
            }
            let start = std::time::Instant::now();
            stroke.finish(&mut document);
            let ended = start.elapsed();
            assert!(document.is_painted(0) && document.is_painted(1));
            painting.sort();
            previewing.sort();
            println!(
                "{name}, radius {radius} m, 4 dabs a frame: painting {:?} (worst {:?}), preview {:?} (worst {:?}), end {ended:?}",
                painting[15], painting[29], previewing[15], previewing[29]
            );
        }
    }
}

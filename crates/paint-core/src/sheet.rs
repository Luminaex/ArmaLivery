//! A picture's own pixels while they are changed: a small document of its own, so that strokes and selections work on it as
//! they do on a texture. Places are in pixels of the picture, with z = 0.

use std::sync::Arc;

use anyhow::Result;
use glam::{Affine2, Vec2};
use rayon::prelude::*;

use crate::blend::over;
use crate::cutout::{faded, has_paint};
use crate::document::{Document, Slot};
use crate::fill::{Texel, flood, is_similar};
use crate::placed::Image;
use crate::selection::Selection;
use crate::surface::Surface;
use crate::tiles::{Pixel, TILE, TILE_PIXELS, area_of, tile_count};

/// The part of the document that the picture does not fill stays empty: textures have sides of powers of two.
pub struct Sheet {
    pub document: Document,
    /// As from [`Surface::flat`], with one slot.
    pub surface: Surface,
    size: [u32; 2],
}

/// What is selected of a picture, each of its pixels for itself.
#[derive(Clone)]
pub struct PictureMask {
    size: [u32; 2],
    /// `None` when none of its pixels is.
    selection: Option<Arc<Selection>>,
}

/// A part of a picture that was taken out of it, to be put back elsewhere.
pub struct PicturePart {
    size: [u32; 2],
    /// The picture without the part.
    rest: Vec<Pixel>,
    /// The pixels of the picture that the part lies within.
    min: Vec2,
    max: Vec2,
    /// From `min` on.
    paint: Image,
    /// As from [`PictureMask::image`].
    selected: Image,
}

/// A picture after a part of it was put elsewhere.
pub struct MovedPart {
    /// The picture has grown if the part would not fit into it.
    pub pixels: Vec<Pixel>,
    pub size: [u32; 2],
    /// Where its first pixel is on the picture as it was: never right of or below the first one there.
    pub corner: Vec2,
    /// The part, as what is selected of it now.
    pub mask: PictureMask,
}

impl Sheet {
    /// `pixels`: rows from the top.
    pub fn new(pixels: &[Pixel], size: [u32; 2]) -> Result<Self> {
        let full = full(size);
        let base = vec![[0; 4]; full[0] as usize * full[1] as usize];
        let mut document = Document::new(vec![Slot::new("the picture".into(), full, base)?]);
        let tile = |number: usize| {
            let area = area_of(full, number);
            let mut tile = vec![[0; 4]; TILE_PIXELS];
            for y in (area.y..(area.y + area.height).min(size[1])).filter(|_| area.x < size[0]) {
                let row = &pixels[(y * size[0] + area.x) as usize..][..area.width.min(size[0] - area.x) as usize];
                for (to, from) in tile[((y - area.y) * TILE) as usize..].iter_mut().zip(row) {
                    *to = if from[3] > 0 { *from } else { [0; 4] };
                }
            }
            let tile = Arc::new(tile);
            has_paint(&tile).then_some((number, tile))
        };
        let tiles: Vec<_> = (0..tile_count(full)).into_par_iter().filter_map(tile).collect();
        for (number, tile) in tiles {
            document.replace_tile(0, 0, number, Some(tile));
        }
        document.commit();
        Ok(Self { document, surface: Surface::flat(&[full]), size })
    }

    /// Rows from the top.
    pub fn pixels(&self) -> Vec<Pixel> {
        let mut out = vec![[0; 4]; self.size[0] as usize * self.size[1] as usize];
        for (_, number, tile) in self.document.layers()[0].tiles() {
            let area = area_of(full(self.size), number);
            for y in area.y..(area.y + area.height).min(self.size[1]) {
                let width = area.width.min(self.size[0] - area.x) as usize;
                let row = &tile[((y - area.y) * TILE) as usize..][..width];
                out[(y * self.size[0] + area.x) as usize..][..width].copy_from_slice(row);
            }
        }
        out
    }

    /// What has much the same colour as a pixel: as far as it hangs together with that one, or `everywhere` in
    /// the picture. `tolerance`: as in [`crate::Reach::Similar`]. `None` where the picture is see-through or has ended.
    pub fn similar(&self, [x, y]: [u32; 2], tolerance: f32, everywhere: bool) -> Option<PictureMask> {
        let size = full(self.size);
        if x >= self.size[0] || y >= self.size[1] {
            return None;
        }
        let colours = self.document.flatten(0);
        let start = (y * size[0] + x) as usize;
        let first = colours[start];
        if first[3] == 0 {
            return None;
        }
        let mut map: Vec<_> =
            colours.par_iter().map(|pixel| if pixel[3] > 0 { Texel::Island } else { Texel::Outside }).collect();
        if everywhere {
            map.par_iter_mut().zip(&colours).for_each(|(texel, &colour)| {
                if *texel == Texel::Island && is_similar(colour, first, tolerance) {
                    *texel = Texel::Filled;
                }
            });
        } else {
            flood(&mut map, size, start, &colours, tolerance, false);
        }
        Some(PictureMask::new(self.size, |index| if map[index] == Texel::Filled { 255 } else { 0 }))
    }

    /// Restricts strokes to what is selected. Returns whether anything of the picture is.
    pub fn select(&mut self, mask: &PictureMask) -> bool {
        self.document.select(mask.selection.as_deref().cloned());
        mask.selection.is_some()
    }

    /// Takes out what is selected. `None` when that is nothing.
    pub fn part(&self, mask: &PictureMask) -> Option<PicturePart> {
        let selection = mask.selection.as_ref()?;
        let [width, height] = self.size;
        let mut rest = self.pixels();
        let amount = |index: usize| selection.amount(0, [index as u32 % width, index as u32 / width]);
        let part: Vec<Pixel> = rest
            .par_iter_mut()
            .enumerate()
            .map(|(index, pixel)| {
                let share = f32::from(amount(index)) / 255.0;
                let part = faded(*pixel, share);
                *pixel = faded(*pixel, 1.0 - share);
                part
            })
            .collect();
        let is_row = |y: &u32| part[(y * width) as usize..][..width as usize].iter().any(|pixel| pixel[3] > 0);
        let (top, bottom) = ((0..height).find(is_row)?, (0..height).rfind(is_row)?);
        let is_column = |x: &u32| (top..=bottom).any(|y| part[(y * width + x) as usize][3] > 0);
        let (left, right) = ((0..width).find(is_column)?, (0..width).rfind(is_column)?);
        let size = [right - left + 1, bottom - top + 1];
        let cropped = |pixel: &dyn Fn(usize) -> Pixel| {
            let places = (top..=bottom).flat_map(|y| (left..=right).map(move |x| (y * width + x) as usize));
            Image::new(&places.map(pixel).collect::<Vec<_>>(), size, 1.0)
        };
        let (paint, selected) = (cropped(&|at| part[at]), cropped(&|at| [255, 255, 255, amount(at)]));
        let (min, max) = (Vec2::new(left as f32, top as f32), Vec2::new(right as f32 + 1.0, bottom as f32 + 1.0));
        Some(PicturePart { size: self.size, rest, min, max, paint, selected })
    }

    /// Takes away what is selected. Returns whether there was anything.
    pub fn delete(&mut self, mask: &PictureMask) -> bool {
        let Some(selection) = &mask.selection else { return false };
        let left = self.document.layers()[0].tiles().filter_map(|(slot, number, tile)| {
            let mask = selection.tile((slot, number))?;
            let rest = |(pixel, &amount): (&Pixel, &u8)| faded(*pixel, 1.0 - f32::from(amount) / 255.0);
            let rest: Vec<_> = tile.iter().zip(mask).map(rest).collect();
            (rest != **tile).then(|| (number, Arc::new(rest)))
        });
        let left: Vec<_> = left.collect();
        let is_any = !left.is_empty();
        for (number, tile) in left {
            self.document.replace_tile(0, 0, number, Some(tile));
        }
        is_any
    }
}

impl PicturePart {
    /// The corners of what it fills, in pixels of the picture.
    pub fn bounds(&self) -> [Vec2; 2] {
        [self.min, self.max]
    }

    /// Lays it over the rest of the picture. `way`: from the pixels where they were to where they go. `is_allowed`: gets the
    /// size that the picture would have; `None` if that is not.
    pub fn put(&self, way: Affine2, is_allowed: impl Fn([u32; 2]) -> bool) -> Option<MovedPart> {
        let is_exact = way.to_cols_array().iter().all(|part| part.fract() == 0.0);
        // edges between pixels are smooth
        let margin = if is_exact { 0.0 } else { 1.0 };
        let corners = [self.min, Vec2::new(self.max.x, self.min.y), self.max, Vec2::new(self.min.x, self.max.y)];
        let corners = corners.map(|corner| way.transform_point2(corner));
        let first = corners.into_iter().fold(Vec2::INFINITY, Vec2::min).floor() - margin;
        let last = corners.into_iter().fold(Vec2::NEG_INFINITY, Vec2::max).ceil() + margin;
        let old = Vec2::new(self.size[0] as f32, self.size[1] as f32);
        let corner = first.min(Vec2::ZERO);
        let grown = last.max(old) - corner;
        let size = [grown.x as u32, grown.y as u32];
        if !is_allowed(size) {
            return None;
        }
        let (width, old_width) = (size[0] as usize, self.size[0] as usize);
        let full_width = full(size)[0] as usize;
        let mut pixels = vec![[0; 4]; width * size[1] as usize];
        let mut amounts = vec![0; full_width * size[1] as usize];
        let back = way.inverse();
        let footprint = back.matrix2.x_axis.length().max(back.matrix2.y_axis.length());
        let (left, top) = ((-corner.x) as usize, (-corner.y) as usize);
        let columns = (first.x - corner.x) as usize..(last.x - corner.x) as usize;
        let rows = (first.y - corner.y) as usize..(last.y - corner.y) as usize;
        let lines = pixels.par_chunks_mut(width).zip(amounts.par_chunks_mut(full_width)).enumerate();
        lines.for_each(|(y, (pixels, amounts))| {
            if let Some(line) = y.checked_sub(top).filter(|&line| line < self.size[1] as usize) {
                pixels[left..left + old_width].copy_from_slice(&self.rest[line * old_width..][..old_width]);
            }
            for x in columns.clone().filter(|_| rows.contains(&y)) {
                let at = back.transform_point2(Vec2::new(x as f32, y as f32) + 0.5 + corner) - self.min;
                let (colour, alpha) = self.paint.colour(at, footprint, false);
                pixels[x] = over(pixels[x], colour, alpha);
                amounts[x] = (self.selected.colour(at, footprint, false).1 * 255.0 + 0.5) as u8;
            }
        });
        let mask = PictureMask::new(size, |index| amounts.get(index).copied().unwrap_or(0));
        Some(MovedPart { pixels, size, corner, mask })
    }
}

impl PictureMask {
    /// `amount`: by the number of a pixel, in rows as wide as [`full`] has it.
    pub(crate) fn new(size: [u32; 2], amount: impl Fn(usize) -> u8 + Sync) -> Self {
        let full = full(size);
        let tile = |number: usize| {
            let area = area_of(full, number);
            let mut mask = vec![0; TILE_PIXELS];
            for y in 0..area.height {
                let row = ((area.y + y) * full[0] + area.x) as usize;
                for (x, out) in mask[(y * TILE) as usize..].iter_mut().take(area.width as usize).enumerate() {
                    *out = amount(row + x);
                }
            }
            ((0, number), mask)
        };
        let tiles: Vec<_> = (0..tile_count(full)).into_par_iter().map(tile).collect();
        Self { size, selection: Selection::from_tiles(&[full], tiles).map(Arc::new) }
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Everything else of the picture.
    pub(crate) fn inverted(&self) -> Self {
        let selection = match &self.selection {
            Some(selection) => selection.inverted(),
            None => return Self::new(self.size, |_| 255),
        };
        Self { selection: selection.map(Arc::new), ..*self }
    }

    pub fn combined(&self, new: Self, combine: crate::Combine) -> Self {
        let new = new.selection.as_deref().cloned();
        let selection = Selection::combined(self.selection.as_deref(), new, combine);
        Self { selection: selection.map(Arc::new), ..*self }
    }

    pub(crate) fn is_same(&self, other: &Self) -> bool {
        match (&self.selection, &other.selection) {
            (Some(a), Some(b)) => self.size == other.size && (Arc::ptr_eq(a, b) || a.is_same(b)),
            (a, b) => a.is_none() && b.is_none(),
        }
    }

    pub(crate) fn bytes_beside(&self, other: Option<&Self>) -> usize {
        let own = self.selection.as_ref().map(|own| {
            let other = other.filter(|other| other.size == self.size).and_then(|other| other.selection.as_deref());
            own.bytes_beside(other)
        });
        own.unwrap_or_default()
    }

    /// Opaque where the picture is selected, to be laid where the picture lies.
    pub fn image(&self) -> Image {
        let [width, height] = self.size;
        let mut pixels = vec![[255, 255, 255, 0]; width as usize * height as usize];
        if let Some(selection) = &self.selection {
            pixels.par_chunks_mut(width as usize).enumerate().for_each(|(y, row)| {
                for (x, pixel) in row.iter_mut().enumerate() {
                    pixel[3] = selection.amount(0, [x as u32, y as u32]);
                }
            });
        }
        Image::new(&pixels, self.size, height as f32)
    }

    #[cfg(test)]
    pub(crate) fn amount(&self, at: [u32; 2]) -> u8 {
        self.selection.as_ref().map_or(0, |selection| selection.amount(0, at))
    }
}

/// The sides that a document can have.
pub(crate) fn full(size: [u32; 2]) -> [u32; 2] {
    size.map(u32::next_power_of_two)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Combine;

    const RED: Pixel = [200, 0, 0, 255];
    const WHITE: Pixel = [255, 255, 255, 255];

    /// 300 x 40: white with a red frame round a white field, 100 to 199 across and 10 to 29 down, and a see-through corner
    /// at the bottom right.
    fn sheet() -> Sheet {
        let pixel = |i: u32| {
            let (x, y) = (i % 300, i / 300);
            let is_in = |edge: u32| (100 + edge..200 - edge).contains(&x) && (10 + edge..30 - edge).contains(&y);
            if x >= 290 && y >= 30 {
                [9, 9, 9, 0]
            } else if is_in(0) && !is_in(3) {
                RED
            } else {
                WHITE
            }
        };
        Sheet::new(&(0..300 * 40).map(pixel).collect::<Vec<_>>(), [300, 40]).unwrap()
    }

    #[test]
    fn the_background_goes_and_the_rest_stays() {
        let mut sheet = sheet();
        let before = sheet.pixels();
        assert_eq!((before.len(), before[100 + 300 * 10], before[299 + 300 * 39]), (12_000, RED, [0; 4]));
        let background = sheet.similar([0, 0], 0.1, false).unwrap();
        assert_eq!([[299, 0], [150, 20], [101, 11]].map(|at| background.amount(at)), [255, 0, 0]);
        assert!(sheet.delete(&background) && !sheet.delete(&background));
        let after = sheet.pixels();
        assert_eq!([after[0], after[150 + 300 * 20], after[101 + 300 * 11]], [[0; 4], WHITE, RED]);
        assert!(sheet.similar([0, 0], 0.1, false).is_none(), "nothing is there any more");
        assert!(sheet.similar([400, 0], 0.1, false).is_none(), "beside the picture");
    }

    #[test]
    fn a_colour_is_found_everywhere_and_combined() {
        let sheet = sheet();
        let white = sheet.similar([0, 0], 0.1, true).unwrap();
        let red = sheet.similar([100, 10], 0.1, true).unwrap();
        let at = |mask: &PictureMask| [[0, 0], [150, 20], [101, 11]].map(|at| mask.amount(at));
        assert_eq!([at(&white), at(&red)], [[255, 255, 0], [0, 0, 255]]);
        assert_eq!(at(&white.combined(red.clone(), Combine::Add)), [255; 3]);
        let field = white.combined(sheet.similar([0, 0], 0.1, false).unwrap(), Combine::Subtract);
        assert_eq!(at(&field), [0, 255, 0]);
        assert_eq!(at(&field.inverted()), [255, 0, 255]);
        let nothing = red.combined(red.clone(), Combine::Subtract);
        assert_eq!((at(&nothing), at(&nothing.inverted())), ([0; 3], [255; 3]));
    }

    #[test]
    fn a_part_is_moved_and_the_rest_stays() {
        const SIZE: [u32; 2] = [300, 40];
        const RED: Pixel = [200, 0, 0, 255];
        const WHITE: Pixel = [255; 4];
        let is_part = |x: u32, y: u32| (100..200).contains(&x) && (10..30).contains(&y);
        let before: Vec<Pixel> = (0..300 * 40).map(|i| if is_part(i % 300, i / 300) { RED } else { WHITE }).collect();
        let sheet = Sheet::new(&before, SIZE).unwrap();
        let red = PictureMask::new(SIZE, |i| if is_part(i as u32 % 512, i as u32 / 512) { 255 } else { 0 });
        let part = sheet.part(&red).unwrap();
        assert_eq!(part.bounds(), [Vec2::new(100.0, 10.0), Vec2::new(200.0, 30.0)]);
        let put = |way: Affine2| part.put(way, |_| true).unwrap();
        // where it was
        let same = put(Affine2::IDENTITY);
        assert!(same.pixels == before && same.size == SIZE && same.mask.is_same(&red));
        // within the picture: what it leaves is see-through
        let right = put(Affine2::from_translation(Vec2::new(50.0, 5.0)));
        assert_eq!((right.size, right.corner), (SIZE, Vec2::ZERO));
        assert_eq!([[100, 10], [150, 15], [260, 20]].map(|[x, y]| right.pixels[x + 300 * y]), [[0; 4], RED, WHITE]);
        assert_eq!([[100, 10], [150, 15], [260, 20]].map(|at| right.mask.amount(at)), [0, 255, 0]);
        // beyond it to the left and the top: the picture grows, and nothing is lost
        let out = put(Affine2::from_translation(Vec2::new(-130.0, -20.0)));
        assert_eq!((out.size, out.corner), ([330, 50], Vec2::new(-30.0, -10.0)));
        assert_eq!([[0, 0], [150, 11], [140, 25]].map(|[x, y]| out.pixels[x + 330 * y]), [RED, WHITE, [0; 4]]);
        let reds = |pixels: &[Pixel]| pixels.iter().filter(|&&pixel| pixel == RED).count();
        assert_eq!(reds(&out.pixels), reds(&before));
        // flipped it keeps every pixel, and turned and larger about as much as it should
        let flip = Affine2::from_scale_angle_translation(Vec2::new(-1.0, 1.0), 0.0, Vec2::new(300.0, 0.0));
        assert_eq!(reds(&put(flip).pixels), reds(&before));
        let turned = put(Affine2::from_scale_angle_translation(Vec2::splat(2.0), 0.5, Vec2::ZERO));
        let share = reds(&turned.pixels) as f32 / reds(&before) as f32;
        assert!((3.7..4.2).contains(&share), "{share}");
        assert!(part.put(flip, |_| false).is_none());
        assert!(sheet.part(&PictureMask::new(SIZE, |_| 0)).is_none());
    }

    /// As it would on a texture, which repeats.
    #[test]
    fn a_colour_does_not_go_on_at_the_opposite_edge() {
        let pixels: Vec<_> = (0..64 * 64).map(|i| if (20..40).contains(&(i % 64)) { RED } else { WHITE }).collect();
        let sheet = Sheet::new(&pixels, [64, 64]).unwrap();
        let left = sheet.similar([0, 0], 0.1, false).unwrap();
        assert_eq!([[19, 63], [40, 0], [63, 0]].map(|at| left.amount(at)), [255, 0, 0]);
    }
}

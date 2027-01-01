//! Strokes on a placed picture, and moving a part of it. Both change the picture's own pixels, so that it stays one that can be
//! moved, turned and scaled.

use std::io::Cursor;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use glam::{Affine2, Mat2, Vec2, Vec3};
use paint_core::{
    Beam, Document, Image, Layer, Lie, MovedPart, Picture, PictureMask, PicturePart, Pixel, Placed, Rendered,
    Selection, Sheet, project,
};
use rayon::prelude::*;

use crate::canvas::{Place, Target, Tool};
use crate::lettering::{LARGEST_SIDE, decode_png};
use crate::model::Model;
use crate::placing::PlacedBox;
use crate::selecting::Sight;
use crate::strokes::{ActiveStroke, Cloning, Scene};
use crate::transforming::Placement;

/// How a picture lies, to find the pixel under the pointer.
pub struct Laid {
    lie: Lie,
    size: [u32; 2],
    depth: f32,
}

/// A stroke that is being painted on one.
pub struct PictureStroke {
    /// Where the pointer is; the stroke itself is on the picture.
    pub target: Target,
    layer: usize,
    object: Arc<Placed>,
    name: String,
    laid: Laid,
    sheet: Sheet,
    before: Vec<Pixel>,
    /// Those that the layer shows now.
    shown: Vec<Pixel>,
    stroke: ActiveStroke,
    /// Pixels; the brush reaches this far.
    reach: f32,
    /// The brush was on the picture.
    has_reached: bool,
}

/// The pixels of a picture that is to be changed.
pub fn sheet_of(picture: &Picture) -> Result<(Sheet, Vec<Pixel>, [u32; 2])> {
    let (pixels, size) = decode_png(&picture.file).with_context(|| format!("could not use {}", picture.name))?;
    let [width, height] = size;
    ensure!(can_be_written(size), "{} is too large to be changed: {width} x {height}", picture.name);
    Ok((Sheet::new(&pixels, size)?, pixels, size))
}

/// The corners of the rectangle within which two pictures of the same size differ; `None` when they do not.
fn difference(old: &[Pixel], new: &[Pixel], width: u32) -> Option<[Vec2; 2]> {
    let rows = old.par_chunks(width as usize).zip(new.par_chunks(width as usize)).enumerate();
    let rows = rows.filter(|(_, (old, new))| old != new).map(|(y, (old, new))| {
        let is_other = |x: &usize| old[*x] != new[*x];
        let (first, last) = ((0..old.len()).find(is_other), (0..old.len()).rfind(is_other));
        let at = |x: Option<usize>, y: usize| Vec2::new(x.unwrap_or(0) as f32, y as f32);
        [at(first, y), at(last, y) + 1.0]
    });
    rows.reduce_with(|a, b| [a[0].min(b[0]), a[1].max(b[1])])
}

/// Whether it fits into a project again, however badly it can be compressed.
fn can_be_written([width, height]: [u32; 2]) -> bool {
    let is_small = u64::from(width) * u64::from(height) * 4 < project::PICTURE_BYTES / 10 * 9;
    is_small && width.max(height) <= LARGEST_SIDE
}

/// The picture with other pixels.
pub fn repainted(name: &str, pixels: &[Pixel], [width, height]: [u32; 2]) -> Picture {
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(Cursor::new(&mut file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::Fast);
    let written = encoder.write_header().and_then(|mut writer| {
        writer.write_image_data(pixels.as_flattened())?;
        writer.finish()
    });
    written.expect("a picture fits into memory");
    Picture { name: name.to_owned(), file: Arc::new(file) }
}

impl Laid {
    pub fn new(object: &Placed, size: [u32; 2]) -> Self {
        Self { lie: object.lie, size, depth: PlacedBox::of(object).depth() }
    }

    /// The pixel under a place on a target, also beside the picture; `None` where that does not reach. `on_model`: the
    /// places of the model, and the way they face, that a place on a texture shows.
    pub fn pixel(
        &self,
        model: &Model,
        target: Target,
        place: &Place,
        on_model: impl Fn(usize, Vec2) -> Vec<(Vec3, Vec3)>,
    ) -> Option<Vec2> {
        let places = match (self.lie.slot, target) {
            (None, Target::Model) => vec![(place.at, place.normal)],
            (None, Target::Texture(slot)) => on_model(slot, place.at.truncate()),
            (Some(on), Target::Texture(slot)) if on == slot => vec![(place.at, Vec3::Z)],
            (Some(on), Target::Model) if model.mesh.group_of(place.triangle?).slot == Some(on) => {
                let size = Vec2::from(model.slots[on].size.map(|side| side as f32));
                vec![((place.uv.fract_gl() * size).extend(0.0), Vec3::Z)]
            }
            _ => return None,
        };
        let half = Vec2::from(self.size.map(|side| side as f32)) / 2.0;
        let sides = self.lie.sides().into_iter();
        let pixels = sides.flat_map(|side| {
            let beam = Beam::new(&side, self.size);
            let seen = places.iter().filter(move |(_, normal)| normal.dot(side.facing) > 0.0);
            seen.map(move |(at, _)| beam.pixel_at(*at))
        });
        let near = pixels.filter(|(_, height)| height.abs() <= self.depth).map(|(at, _)| at);
        near.min_by(|a, b| a.distance(half).total_cmp(&b.distance(half)))
    }

    /// `reach`: in pixels down the picture.
    fn is_within(&self, at: Vec2, reach: f32) -> bool {
        let reach = Vec2::new(reach / self.lie.stretch, reach);
        let size = Vec2::from(self.size.map(|side| side as f32));
        at.cmpge(-reach).all() && at.cmple(size + reach).all()
    }

    /// Pixels in a length on the target, down the picture.
    fn scale(&self, model: &Model, target: Target) -> Option<f32> {
        let own = self.lie.slot.map_or(Target::Model, Target::Texture);
        let density = |target| match target {
            Target::Model => Some(1.0),
            Target::Texture(slot) => model.slots[slot].density,
        };
        Some(Beam::new(&self.lie, self.size).per_length.y * density(own)? / density(target)?)
    }
}

impl PictureStroke {
    /// `mask`: what may be painted, of a picture of this size. `None`: no part of the model uses the texture.
    pub fn new(
        model: &Model,
        document: &Document,
        tool: &Tool,
        target: Target,
        seed: u64,
        (object, picture): (&Arc<Placed>, &Picture),
        mask: impl FnOnce([u32; 2]) -> Option<PictureMask>,
    ) -> Result<Option<Self>> {
        let (mut sheet, before, size) = sheet_of(picture)?;
        if let Some(mask) = mask(size) {
            sheet.select(&mask);
        }
        let laid = Laid::new(object, size);
        // so that the brush is round where the picture lies
        sheet.surface.stretch(object.lie.stretch);
        let Some(scale) = laid.scale(model, Target::Model) else { return Ok(None) };
        let radius = tool.brush.size / 2.0 * scale;
        let on_picture = Target::Texture(0);
        let stroke = ActiveStroke::new(model, &sheet.document, tool, on_picture, radius, seed).without_mirror();
        Ok(Some(Self {
            target,
            layer: document.active(),
            object: object.clone(),
            name: picture.name.clone(),
            laid,
            sheet,
            shown: before.clone(),
            before,
            stroke,
            reach: tool.tip().reach(radius),
            has_reached: false,
        }))
    }

    /// As [`ActiveStroke::move_to`]. `on_model`: as for [`Laid::pixel`].
    pub fn move_to(
        &mut self,
        scene: &Scene<'_>,
        place: Option<Place>,
        pressure: f32,
        on_model: impl Fn(usize, Vec2) -> Vec<(Vec3, Vec3)>,
    ) {
        let place = place.and_then(|place| {
            let at = self.laid.pixel(scene.model, self.target, &place, on_model)?;
            let jump = place.jump * self.laid.scale(scene.model, self.target)?;
            self.has_reached |= self.laid.is_within(at, self.reach);
            let at = (at * Vec2::new(self.laid.lie.stretch, 1.0)).extend(0.0);
            Some(Place { at, normal: Vec3::Z, jump, uv: Vec2::ZERO, triangle: None })
        });
        self.stroke.move_to(scene, &mut Cloning::default(), place, pressure);
    }

    /// Shows what has been painted. `render`: makes the pixels of the layer again, of which the picture's pixels from one
    /// corner to another have changed.
    pub fn paint(
        &mut self,
        document: &mut Document,
        scene: &Scene<'_>,
        render: impl FnOnce(&Placed, &Image, [Vec2; 2], &Layer) -> Rendered,
    ) {
        if !self.stroke.is_waiting() {
            return;
        }
        self.stroke.paint(&mut self.sheet.document, scene, &self.sheet.surface, &Cloning::default());
        let ([width, height], pixels) = (self.laid.size, self.sheet.pixels());
        let Some(changed) = difference(&self.shown, &pixels, width) else { return };
        let image = Image::new(&pixels, self.laid.size, height as f32);
        let rendered = render(&self.object, &image, changed, &document.layers()[self.layer]);
        document.change_object(self.layer, Placed::clone(&self.object), rendered);
        self.shown = pixels;
    }

    /// Whether the button was pressed and released without coming near the picture.
    pub fn ensure_reached(&self) -> Result<()> {
        ensure!(
            self.has_reached,
            "\"{}\" is a picture, and the brush and the eraser only change the picture itself: to paint beside it, choose \
             another layer or add one",
            self.name
        );
        Ok(())
    }

    /// Makes the stroke one step to undo.
    pub fn finish(self, document: &mut Document) {
        let pixels = self.sheet.pixels();
        if pixels != self.before {
            document.change_picture(self.layer, repainted(&self.name, &pixels, self.laid.size));
        }
        document.commit();
    }
}

/// What the transform tool has in hand of a picture of which something is selected.
pub struct PartInHand {
    /// What it was made for.
    number: usize,
    layer: Arc<Layer>,
    selection: Arc<Selection>,
    /// `None` when nothing of the picture is selected, or its pixels cannot be changed.
    part: Option<HeldPart>,
}

struct HeldPart {
    object: Arc<Placed>,
    name: String,
    size: [u32; 2],
    part: PicturePart,
    /// Where it was, on the side of the model that one looks at.
    start: Placement,
    /// The side's.
    beam: Beam,
    now: Option<Placement>,
    /// What is shown, if it is not the picture as it was.
    moved: Option<MovedPart>,
    is_kept_back: bool,
}

impl PartInHand {
    /// Of a layer's picture. `mask`: what is selected of one of this size.
    pub fn new(
        (number, layer): (usize, &Arc<Layer>),
        selection: &Arc<Selection>,
        (object, picture): (&Arc<Placed>, &Picture),
        sight: &Sight<'_>,
        mask: impl FnOnce([u32; 2]) -> PictureMask,
    ) -> Self {
        let part = sheet_of(picture).ok().and_then(|(sheet, _, size)| {
            let part = sheet.part(&mask(size))?;
            let (start, beam) = placed_on(&object.lie, size, &part, sight);
            let (object, name) = (object.clone(), picture.name.clone());
            Some(HeldPart { object, name, size, part, start, beam, now: None, moved: None, is_kept_back: false })
        });
        Self { number, layer: layer.clone(), selection: selection.clone(), part }
    }

    pub fn is_current(&self, document: &Document) -> bool {
        let is_same = |layer: &Arc<Layer>| Arc::ptr_eq(layer, &self.layer);
        let is_selected = document.selection().is_some_and(|selection| Arc::ptr_eq(selection, &self.selection));
        let is_chosen = document.chosen() == [self.number];
        self.placement().is_some()
            || is_chosen && is_selected && document.layers().get(self.number).is_some_and(is_same)
    }

    /// Of what lies on both sides of the model, the one that is seen has the box.
    pub fn look_from(&mut self, sight: &Sight<'_>) {
        if let Some(held) = self.part.as_mut().filter(|held| held.now.is_none()) {
            (held.start, held.beam) = placed_on(&held.object.lie, held.size, &held.part, sight);
        }
    }

    pub fn has_part(&self) -> bool {
        self.part.is_some()
    }

    /// `None` while it has not been moved.
    pub fn placement(&self) -> Option<Placement> {
        self.part.as_ref()?.now
    }

    /// Where it is now.
    pub fn held(&self) -> Option<Placement> {
        self.part.as_ref().map(|held| held.now.unwrap_or(held.start))
    }

    /// Whether the picture would have become too large, so that the part stayed where it was before.
    pub fn is_kept_back(&self) -> bool {
        self.part.as_ref().is_some_and(|held| held.is_kept_back)
    }

    /// Puts it elsewhere, and shows that. `render`: makes the pixels of the layer, and `again` as for [`PictureStroke::paint`]. It is not a step to undo before
    /// [`Self::apply`]. The selection follows when it `is_over`.
    pub fn put(
        &mut self,
        document: &mut Document,
        to: Placement,
        is_over: bool,
        render: impl Fn(&Placed, &Image) -> Rendered,
        again: impl Fn(&Placed, &Image, [Vec2; 2], &Layer) -> Rendered,
    ) {
        let Some(held) = &mut self.part else { return };
        if held.now != Some(to) {
            let moved = held.part.put(held.way(&to), can_be_written);
            held.is_kept_back = moved.is_none();
            if let Some(moved) = moved {
                held.now = Some(to);
                let image = Image::new(&moved.pixels, moved.size, moved.size[1] as f32);
                let object = held.object_of(&moved, &image);
                // while the picture keeps its size, it only changes where the part was and is
                let last = held.moved.as_ref().filter(|last| (last.size, last.corner) == (moved.size, moved.corner));
                let rendered = match last.map(|last| difference(&last.pixels, &moved.pixels, moved.size[0])) {
                    Some(Some(changed)) => again(&object, &image, changed, &document.layers()[self.number]),
                    _ => render(&object, &image),
                };
                document.change_object(self.number, object, rendered);
                held.moved = Some(moved);
            }
        }
        if let Some(moved) = held.moved.as_ref().filter(|_| is_over) {
            let image = moved.mask.image();
            let object = held.object_of(moved, &image);
            let sizes: Vec<_> = document.slots().iter().map(|slot| slot.size()).collect();
            let selection = Selection::of_picture(&sizes, object.lie, moved.mask.clone(), render(&object, &image));
            document.change_selection(selection);
        }
    }

    /// Leaves it where it is, as one step to undo.
    pub fn apply(self, document: &mut Document) {
        let Some(HeldPart { moved: Some(moved), now: Some(now), name, .. }) = self.part else { return };
        if now.is_where_it_was() {
            document.revert();
        } else {
            document.change_picture(self.number, repainted(&name, &moved.pixels, moved.size));
            document.commit();
        }
    }

    pub fn cancel(self, document: &mut Document) {
        if self.placement().is_some() {
            document.revert();
        }
    }
}

impl HeldPart {
    /// From the picture's pixels where they were to where they go.
    fn way(&self, to: &Placement) -> Affine2 {
        /// Pixels. Far enough for the sake of the digits.
        const APART: f32 = 1000.0;
        let there = |pixel: Vec2| self.beam.pixel_at(to.there(self.beam.place_of(pixel))).0;
        let [min, max] = self.part.bounds();
        let middle = (min + max) / 2.0;
        let to_middle = there(middle);
        if to.turn == 0.0 && to.scale == 1.0 && to.is_unstretched() {
            // by whole pixels, which keeps every colour
            let flip = Vec2::from(to.flips.map(|is_flipped| if is_flipped { -1.0 } else { 1.0 }));
            return Affine2::from_mat2_translation(Mat2::from_diagonal(flip), (to_middle - flip * middle).round());
        }
        let along = |way: Vec2| (there(middle + way * APART) - to_middle) / APART;
        let linear = Mat2::from_cols(along(Vec2::X), along(Vec2::Y));
        Affine2::from_mat2_translation(linear, to_middle - linear * middle)
    }

    /// The picture with the part elsewhere: it may be larger, but what is in it lies where it did.
    fn object_of(&self, moved: &MovedPart, image: &Image) -> Placed {
        let size = Vec2::from(moved.size.map(|side| side as f32));
        let mut lie = self.object.lie;
        lie.centre = Beam::new(&lie, self.size).place_of(moved.corner + size / 2.0);
        lie.size *= size.y / self.size[1] as f32;
        Placed { lie, extent: image.extent(), ..Placed::clone(&self.object) }
    }
}

/// The part where it was, on the side that is seen, and how that side lies.
fn placed_on(lie: &Lie, size: [u32; 2], part: &PicturePart, sight: &Sight<'_>) -> (Placement, Beam) {
    let faces = |side: &Lie| sight.eye.map_or(0.0, |eye| (eye - side.centre).normalize_or_zero().dot(side.facing));
    let side = lie.sides().into_iter().reduce(|a, b| if faces(&b) > faces(&a) { b } else { a }).unwrap_or(*lie);
    let beam = Beam::new(&side, size);
    let [min, max] = part.bounds();
    let placement = Placement::in_plane(&side, beam.place_of((min + max) / 2.0), (max - min) / 2.0 / beam.per_length);
    (placement, beam)
}

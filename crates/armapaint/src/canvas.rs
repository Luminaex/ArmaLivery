//! The tools on an opened vehicle: turns the pointer's way over a view into strokes, fills, picked colours, selections and
//! moved paint.

use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use glam::{Vec2, Vec3};
use paint_core::{Combine, Cutout, Document, Fill, Preview, Reach, Selection, Surface, TipImage, Triangle, fill};

use crate::brushes::BrushSettings;
use crate::gpu::Gpu;
use crate::selecting::{self, SelectSettings, Shape, Sight};
use crate::strokes::{ActiveStroke, Cloning, Scene};
use crate::transforming::{Grip, Handles, Placement, Transforming};
use crate::vehicle::{Display, Vehicle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Brush,
    Eraser,
    Clone,
    Fill,
    Eyedropper,
    Select,
    Transform,
}

/// Which tool is in hand, and the settings of all of them.
pub struct Tool {
    pub kind: Kind,
    pub colour: [u8; 3],
    /// For the brush, the eraser and the clone tool.
    pub brush: BrushSettings,
    /// The picture that the brush's settings name; `None` for the round tip.
    pub tip_image: Option<Arc<TipImage>>,
    /// The brush follows the pointer on a rope of this length, in points, which takes the shake out of a stroke.
    pub smoothing: f32,
    /// Strokes are painted on the other side of the model too.
    pub mirror: bool,
    pub fill_opacity: f32,
    /// A fill stops at other colours, not only at the end of the UV island.
    pub fill_similar: bool,
    /// How different a colour may be for that, 0 to 1.
    pub tolerance: f32,
    pub select: SelectSettings,
    /// The numbers and buttons of the transform tool are for the paint on the texture, not on the model.
    pub transform_on_texture: bool,
}

impl Tool {
    pub const SIZES: std::ops::RangeInclusive<f32> = 0.002..=5.0;

    /// The brush's radius on a target, in metres or texels; `None` where one cannot paint.
    pub fn radius(&self, vehicle: &Vehicle, target: Target) -> Option<f32> {
        match target {
            Target::Model => Some(self.brush.size / 2.0),
            Target::Texture(slot) => vehicle.slots[slot].density.map(|density| self.brush.size / 2.0 * density),
        }
    }

    /// Whether it paints strokes with the brush.
    pub fn is_brush(&self) -> bool {
        matches!(self.kind, Kind::Brush | Kind::Eraser | Kind::Clone)
    }

    fn fill(&self) -> Fill {
        let reach = if self.fill_similar { Reach::Similar(self.tolerance) } else { Reach::Island };
        Fill { colour: self.colour, opacity: self.fill_opacity, reach }
    }
}

impl Default for Tool {
    fn default() -> Self {
        Self {
            kind: Kind::Brush,
            colour: [200, 30, 30],
            brush: BrushSettings::default(),
            tip_image: None,
            smoothing: 0.0,
            mirror: false,
            fill_opacity: 1.0,
            fill_similar: false,
            tolerance: 0.1,
            select: SelectSettings::default(),
            transform_on_texture: false,
        }
    }
}

/// What is painted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The surface of the model; places are in metres.
    Model,
    /// One slot's texture as it lies in the UV view; places are in texels, with z = 0.
    Texture(usize),
}

/// What the pointer did with the paint button.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Move {
    Begin {
        /// Alt is held: takes the colour, or for the clone tool the place to copy from, instead of using the tool. The select
        /// tool subtracts.
        alt: bool,
        /// The select tool adds.
        shift: bool,
    },
    To {
        /// On the view, in points right and down from its middle.
        at: Vec2,
        /// `None`: beside the target.
        place: Option<Place>,
        /// Of the pen, 0 to 1; 1 for a mouse.
        pressure: f32,
    },
    End,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub at: Vec3,
    pub normal: Vec3,
    /// When the last place is further away than this, the pointer jumped to another part of the surface.
    pub jump: f32,
    /// On the texture, 0 to 1 unless the pointer is beside it.
    pub uv: Vec2,
    /// The mesh's triangle there. The UV view does not look for it: many may share a place.
    pub triangle: Option<usize>,
}

/// The document of an opened vehicle and what it takes to paint it.
pub struct Canvas {
    pub document: Document,
    preview: Preview,
    surface: Surface,
    /// The surface's number for each triangle of the mesh, and the other way round.
    numbers: Vec<Option<usize>>,
    mesh_numbers: Vec<usize>,
    textures: Surface,
    action: Option<Action>,
    cloning: Cloning,
    /// How many strokes there have been; each one's chances are its own.
    strokes: u64,
    /// What the transform tool has in hand.
    transforming: Option<Transforming>,
    copied: Option<Cutout>,
}

/// What goes on while the paint button is held.
enum Action {
    Stroke(Box<ActiveStroke>),
    Pick,
    /// Chooses the place to copy from.
    CloneSource,
    /// Fills at the first place, and is over then.
    Fill,
    /// Selects by the first place, and is over then.
    Select(Combine),
    Outline {
        points: Vec<Vec2>,
        combine: Combine,
    },
    Transform(Grip),
}

/// The scene, with only those parts of the canvas borrowed that it needs.
macro_rules! scene {
    ($canvas:expr, $vehicle:expr, $display:expr) => {
        Scene {
            vehicle: $vehicle,
            display: $display,
            surface: &$canvas.surface,
            numbers: &$canvas.numbers,
            mesh_numbers: &$canvas.mesh_numbers,
        }
    };
}

impl Canvas {
    pub fn new(vehicle: &Vehicle, document: Document) -> Self {
        let mesh = &vehicle.mesh;
        let sizes: Vec<_> = document.slots().iter().map(|slot| slot.size()).collect();
        let (mut triangles, mut mesh_numbers) = (Vec::new(), Vec::new());
        let mut numbers = vec![None; mesh.triangles.len()];
        for group in &mesh.groups {
            let Some(slot) = group.slot else { continue };
            for triangle in group.triangles.clone() {
                numbers[triangle] = Some(triangles.len());
                mesh_numbers.push(triangle);
                triangles.push(Triangle { slot, uvs: mesh.corner_uvs(triangle), corners: mesh.corners(triangle) });
            }
        }
        Self {
            preview: Preview::new(&document),
            document,
            surface: Surface::new(&sizes, triangles),
            numbers,
            mesh_numbers,
            textures: Surface::flat(&sizes),
            action: None,
            cloning: Cloning::default(),
            strokes: 0,
            transforming: None,
            copied: None,
        }
    }

    /// Follows the vehicle after its parts have moved.
    pub fn pose(&mut self, vehicle: &Vehicle, display: &Display) {
        self.settle();
        let mesh_numbers = &self.mesh_numbers;
        self.surface.pose(|number| vehicle.mesh.corners(mesh_numbers[number]));
        if let Some((slot, texel)) = self.cloning.source() {
            self.choose_clone_texel(vehicle, display, slot, texel);
        }
    }

    /// As [`Surface::shared`].
    pub fn shared_texels(&self, slot: usize, step: u32) -> Vec<bool> {
        self.surface.shared(slot, step)
    }

    /// Whether the paint button is held on a view.
    pub fn is_painting(&self) -> bool {
        self.action.is_some()
    }

    /// An error is something the user should know: why nothing was painted.
    pub fn paint(
        &mut self,
        vehicle: &Vehicle,
        display: &Display,
        tool: &mut Tool,
        target: Target,
        sight: &Sight<'_>,
        moves: &[Move],
    ) -> Result<()> {
        for &step in moves {
            match step {
                Move::Begin { alt, shift } => {
                    if tool.kind == Kind::Transform {
                        self.end_action();
                    } else {
                        self.settle();
                    }
                    self.action = self.begin(vehicle, tool, target, alt, shift)?;
                }
                Move::To { at, place, pressure } => match &mut self.action {
                    Some(Action::Stroke(active)) if active.target == target => {
                        let scene = scene!(self, vehicle, display);
                        active.move_to(&scene, &mut self.cloning, place, pressure);
                    }
                    Some(Action::Pick) => {
                        if let Some((slot, texel)) = place.and_then(|place| texel_at(vehicle, target, &place)) {
                            let [r, g, b, _] = self.document.colour_at(slot, texel);
                            tool.colour = [r, g, b];
                        }
                    }
                    Some(Action::CloneSource) => {
                        if let Some(place) = place {
                            self.choose_clone_source(vehicle, display, target, &place)?;
                        }
                    }
                    Some(Action::Fill) => {
                        self.action = None;
                        if let Some(place) = place {
                            self.fill(vehicle, display, tool, target, &place)?;
                        }
                    }
                    Some(Action::Select(combine)) => {
                        let combine = *combine;
                        self.action = None;
                        let new = match place {
                            Some(place) => self.clicked(vehicle, display, tool, target, &place)?,
                            None => None, // beside the model there is nothing to select
                        };
                        self.select(new, combine);
                    }
                    Some(Action::Outline { points, .. }) => match (tool.select.shape, points.as_slice()) {
                        (Shape::Rectangle, &[first, ..]) => {
                            *points = vec![first, Vec2::new(at.x, first.y), at, Vec2::new(first.x, at.y)];
                        }
                        (_, &[.., last]) if last.distance(at) < 1.0 => {}
                        _ => points.push(at),
                    },
                    Some(Action::Transform(grip)) => {
                        let scene = scene!(self, vehicle, display);
                        let Some(transforming) = &mut self.transforming else { continue };
                        if matches!(grip, Grip::New) {
                            *grip = transforming.grip(&scene, target, sight, at, place)?;
                            tool.transform_on_texture = target != Target::Model;
                        }
                        transforming.drag(&scene, grip, sight, at, place);
                    }
                    Some(Action::Stroke(_)) | None => {}
                },
                Move::End => {
                    self.place(vehicle, display, true);
                    if let Some(Action::Outline { points, combine }) =
                        self.action.take_if(|a| matches!(a, Action::Outline { .. }))
                    {
                        let slot = if let Target::Texture(slot) = target { Some(slot) } else { None };
                        let scene = scene!(self, vehicle, display);
                        let new = selecting::outlined(&scene, &self.textures, sight, slot, &points);
                        self.select(new, combine);
                    }
                    self.end_action(); // there is only one, even if the UV view has turned to another slot since
                }
            }
        }
        self.place(vehicle, display, false);
        Ok(())
    }

    fn select(&mut self, new: Option<Selection>, combine: Combine) {
        let selection = Selection::combined(self.document.selection().map(|selection| &**selection), new, combine);
        self.document.select(selection);
    }

    fn clicked(
        &self,
        vehicle: &Vehicle,
        display: &Display,
        tool: &Tool,
        target: Target,
        place: &Place,
    ) -> Result<Option<Selection>> {
        let Some(texel) = texel_at(vehicle, target, place) else { return Ok(None) };
        let triangles = self.triangles_at(vehicle, display, texel.0, place);
        if triangles.is_empty() {
            return Ok(None);
        }
        selecting::clicked(&scene!(self, vehicle, display), &self.document, &tool.select, &triangles, texel)
    }

    /// The outline that is being drawn, as [`Sight::at`] gives places.
    pub fn outline(&self) -> Option<&[Vec2]> {
        if let Some(Action::Outline { points, .. }) = &self.action { Some(points) } else { None }
    }

    fn begin(
        &mut self,
        vehicle: &Vehicle,
        tool: &Tool,
        target: Target,
        alt: bool,
        shift: bool,
    ) -> Result<Option<Action>> {
        if tool.kind == Kind::Select {
            let combine = match (alt, shift) {
                (true, _) => Combine::Subtract,
                (_, true) => Combine::Add,
                _ => tool.select.combine,
            };
            let is_drawn = tool.select.shape.is_drawn();
            return Ok(Some(if is_drawn {
                Action::Outline { points: Vec::new(), combine }
            } else {
                Action::Select(combine)
            }));
        }
        if alt && tool.kind == Kind::Clone {
            return Ok(Some(Action::CloneSource));
        }
        if alt || tool.kind == Kind::Eyedropper {
            return Ok(Some(Action::Pick));
        }
        if let Target::Texture(slot) = target
            && let Some(reason) = vehicle.mesh.slots[slot].unpaintable
        {
            bail!("This slot cannot be painted: {reason}");
        }
        let layer = &self.document.layers()[self.document.active()];
        ensure!(layer.visible, "\"{}\" is hidden: show it or choose another layer to paint on", layer.name);
        ensure!(layer.is_shown(), "\"{}\" has an opacity of 0%, so paint on it would not be seen", layer.name);
        if tool.kind == Kind::Fill {
            return Ok(Some(Action::Fill));
        }
        if tool.kind == Kind::Transform {
            return Ok(Some(Action::Transform(Grip::New)));
        }
        if tool.kind == Kind::Clone {
            self.cloning.check(target)?;
        }
        let Some(radius) = tool.radius(vehicle, target) else { return Ok(None) };
        self.strokes += 1;
        let stroke = ActiveStroke::new(vehicle, &self.document, tool, target, radius, self.strokes);
        Ok(Some(Action::Stroke(Box::new(stroke))))
    }

    /// Paints the dabs that have come together, or the moved paint where it is now. `is_over`: the button was released.
    fn place(&mut self, vehicle: &Vehicle, display: &Display, is_over: bool) {
        let scene = scene!(self, vehicle, display);
        match (&mut self.action, &mut self.transforming) {
            (Some(Action::Stroke(active)), _) => {
                active.paint(&mut self.document, &scene, &self.textures, &self.cloning);
            }
            (Some(Action::Transform(_)), Some(transforming)) => {
                transforming.place(&mut self.document, &scene, &self.textures, is_over);
            }
            _ => {}
        }
    }

    /// Gets the box of the transform tool ready for a view. `is_still`: the camera is not being moved.
    pub fn prepare_transform(
        &mut self,
        vehicle: &Vehicle,
        display: &Display,
        target: Target,
        sight: &Sight<'_>,
        is_still: bool,
    ) {
        if self.is_painting() || !self.document.is_settled() && !self.is_transforming() {
            return;
        }
        self.transforming.take_if(|transforming| !transforming.is_current(&self.document));
        let transforming = self.transforming.get_or_insert_with(|| Transforming::new(&self.document));
        transforming.look_from(&scene!(self, vehicle, display), target, sight, is_still);
    }

    /// Whether paint has been moved by the transform tool and not been put down yet.
    pub fn is_transforming(&self) -> bool {
        self.transforming.as_ref().is_some_and(|transforming| transforming.placement.is_some())
    }

    /// Whether the transform tool has something to work on.
    pub fn has_transformable_paint(&self) -> bool {
        self.transforming.as_ref().is_some_and(Transforming::has_paint)
    }

    pub fn placement(&self) -> Option<Placement> {
        self.transforming.as_ref()?.placement
    }

    pub fn transform_handles(&self, target: Target, sight: &Sight<'_>) -> Option<Handles> {
        self.transforming.as_ref()?.handles(target, sight)
    }

    /// Changes the numbers of the paint in hand. `shown_slot`: the one in the UV view.
    pub fn change_transform(
        &mut self,
        vehicle: &Vehicle,
        display: &Display,
        tool: &Tool,
        shown_slot: usize,
        change: impl FnOnce(&mut Placement),
    ) -> Result<()> {
        let layer = &self.document.layers()[self.document.active()];
        ensure!(layer.is_shown(), "\"{}\" is hidden: show it or choose another layer", layer.name);
        if let Some(transforming) = self.transforming.as_mut().filter(|_| self.action.is_none()) {
            let target = transforming.target(tool.transform_on_texture, shown_slot);
            transforming.change(target, change)?;
            transforming.place(&mut self.document, &scene!(self, vehicle, display), &self.textures, true);
        }
        Ok(())
    }

    /// Puts the moved paint down where it is, as one step to undo.
    pub fn apply_transform(&mut self) {
        self.end_action();
        if let Some(transforming) = self.transforming.take() {
            transforming.apply(&mut self.document);
        }
    }

    /// Puts it back where it was.
    pub fn cancel_transform(&mut self) {
        self.end_action();
        if let Some(transforming) = self.transforming.take() {
            transforming.cancel(&mut self.document);
        }
    }

    /// Keeps the selected paint of the chosen layer for [`Self::paste`].
    pub fn copy(&mut self) -> Result<()> {
        self.settle();
        let cutout = Cutout::take(&self.document);
        ensure!(cutout.is_some(), "There is no paint to copy on this layer within the selection");
        self.copied = cutout;
        Ok(())
    }

    pub fn has_copy(&self) -> bool {
        self.copied.is_some()
    }

    /// Puts the copied paint on a new layer, where it was.
    pub fn paste(&mut self) {
        self.settle();
        if let Some(copied) = &self.copied {
            self.document.paste(copied);
        }
    }

    fn choose_clone_source(
        &mut self,
        vehicle: &Vehicle,
        display: &Display,
        target: Target,
        place: &Place,
    ) -> Result<()> {
        let Some((slot, _)) = texel_at(vehicle, target, place) else {
            self.action = None;
            bail!("There is no texture to copy from here");
        };
        let texel = place.uv.fract_gl() * Vec2::from(self.document.slots()[slot].size().map(|side| side as f32));
        match target {
            Target::Model => self.cloning.choose(slot, texel, Some((place.at, place.normal))),
            Target::Texture(_) => self.choose_clone_texel(vehicle, display, slot, texel),
        }
        Ok(())
    }

    /// Several parts may show the texel: the first shown one is taken for copying on the model.
    fn choose_clone_texel(&mut self, vehicle: &Vehicle, display: &Display, slot: usize, texel: Vec2) {
        let shown = |number: usize| display.shows(vehicle.mesh.group_of(self.mesh_numbers[number]));
        let lifted = self.surface.lift(slot, texel, 1.0, shown);
        self.cloning.choose(slot, texel, lifted.first().map(|lifted| (lifted.centre, lifted.normal)));
    }

    /// Where the clone tool copies from when the brush is at `brush`, as a place on the target; `None` when nothing is
    /// chosen or it is not on this target.
    pub fn clone_source(&self, target: Target, brush: Option<Vec3>) -> Option<Vec3> {
        self.cloning.source_for(target, brush)
    }

    pub fn has_clone_source(&self) -> bool {
        self.cloning.has_source()
    }

    fn fill(&mut self, vehicle: &Vehicle, display: &Display, tool: &Tool, target: Target, place: &Place) -> Result<()> {
        let Some((slot, texel)) = texel_at(vehicle, target, place) else { return Ok(()) };
        let clicked = self.triangles_at(vehicle, display, slot, place);
        ensure!(!clicked.is_empty(), "No shown part of the model uses this place on the texture");
        let shown = |number: usize| display.shows(vehicle.mesh.group_of(self.mesh_numbers[number]));
        let filled = fill(&mut self.document, &self.surface, &clicked, texel, shown, tool.fill());
        ensure!(filled, "This part is smaller than a pixel of its texture; fill its whole island instead");
        Ok(())
    }

    /// The surface's triangles at a place: in the UV view every shown one that uses it.
    fn triangles_at(&self, vehicle: &Vehicle, display: &Display, slot: usize, place: &Place) -> Vec<usize> {
        let found = match place.triangle {
            Some(triangle) => vec![triangle],
            None => vehicle.shown_at(slot, place.uv, display),
        };
        found.into_iter().filter_map(|triangle| self.numbers[triangle]).collect()
    }

    fn end_action(&mut self) {
        if let Some(Action::Stroke(active)) = self.action.take() {
            active.finish(&mut self.document);
        }
    }

    /// Makes what has been done so far a step to undo: ends a stroke that is being painted and puts moved paint down.
    pub fn settle(&mut self) {
        self.apply_transform();
        self.document.commit();
    }

    /// Brings the textures on the graphics card up to date.
    pub fn upload(&mut self, gpu: &Gpu, vehicle: &Vehicle) {
        const FLUSH_BYTES: usize = 128 << 20;
        let mut waiting = 0;
        self.preview.update(&mut self.document, |patch| {
            let (texture, rgba) = (&vehicle.slots[patch.slot].texture, patch.pixels.as_flattened());
            gpu.write_texture(texture, patch.level, [patch.x, patch.y], patch.size, rgba);
            waiting += rgba.len();
            if waiting > FLUSH_BYTES {
                gpu.flush();
                waiting = 0;
            }
        });
    }
}

/// The slot and the pixel of its texture; `None` beside the texture and on parts without a slot.
fn texel_at(vehicle: &Vehicle, target: Target, place: &Place) -> Option<(usize, [u32; 2])> {
    let slot = match target {
        Target::Model => vehicle.mesh.group_of(place.triangle?).slot?,
        Target::Texture(slot) if place.uv.cmpge(Vec2::ZERO).all() && place.uv.cmplt(Vec2::ONE).all() => slot,
        Target::Texture(_) => return None,
    };
    let [width, height] = vehicle.slots[slot].size;
    let at = place.uv.fract_gl() * Vec2::new(width as f32, height as f32);
    Some((slot, [(at.x as u32).min(width - 1), (at.y as u32).min(height - 1)]))
}

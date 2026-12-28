//! The tools on an opened model: turns the pointer's way over a view into strokes, fills, picked colours, selections and
//! moved paint.

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use glam::{Vec2, Vec3};
use paint_core::{
    Combine, Content, Cutout, Document, Fill, Layer, Lie, Placed, Preview, Reach, Selection, Surface, TipImage,
    Triangle, fill,
};

use crate::brushes::BrushSettings;
use crate::gpu::Gpu;
use crate::model::{Display, Model};
use crate::placing::{self, PlacedBox, Placer, PlacingSettings};
use crate::selecting::{self, SelectSettings, Shape, Sight};
use crate::strokes::{ActiveStroke, Cloning, Scene};
use crate::transforming::{Grip, Handles, Held, Placement, Transforming, to_the_pointer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Brush,
    Eraser,
    Clone,
    Fill,
    Eyedropper,
    Select,
    Transform,
    Text,
    Picture,
}

impl Kind {
    /// Whether it moves something in a box.
    pub fn has_box(self) -> bool {
        matches!(self, Self::Transform | Self::Text | Self::Picture)
    }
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
    pub placing: PlacingSettings,
}

impl Tool {
    pub const SIZES: std::ops::RangeInclusive<f32> = 0.002..=5.0;

    /// The brush's radius on a target, in metres or texels; `None` where one cannot paint.
    pub fn radius(&self, model: &Model, target: Target) -> Option<f32> {
        match target {
            Target::Model => Some(self.brush.size / 2.0),
            Target::Texture(slot) => model.slots[slot].density.map(|density| self.brush.size / 2.0 * density),
        }
    }

    /// Makes the brush this many times as large.
    pub fn resize(&mut self, times: f32) {
        self.brush.size = (self.brush.size * times).clamp(*Self::SIZES.start(), *Self::SIZES.end());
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
            placing: PlacingSettings::default(),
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

/// The document of an opened model and what it takes to paint it.
pub struct Canvas {
    pub document: Document,
    preview: Preview,
    surface: Arc<Surface>,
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
    placer: Placer,
    /// Where the last text or picture was put, if both sides use the same place on the texture there.
    shared: Option<Lie>,
    /// The colour of the last stroke or fill, for the list of recent ones.
    pub painted_with: Option<[u8; 3]>,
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
    Transform(Grip<Placement>),
    /// Moves a text or a picture; `None` until there is a new place for it.
    Object(Grip<PlacedBox>, Option<PlacedBox>),
}

/// The scene, with only those parts of the canvas borrowed that it needs.
macro_rules! scene {
    ($canvas:expr, $model:expr, $display:expr) => {
        Scene {
            model: $model,
            display: $display,
            surface: &$canvas.surface,
            numbers: &$canvas.numbers,
            mesh_numbers: &$canvas.mesh_numbers,
        }
    };
}

/// What cannot be seen is not changed by hand.
fn ensure_shown(layer: &Layer) -> Result<()> {
    ensure!(layer.visible, "\"{}\" is hidden: show it or choose another layer", layer.name);
    ensure!(layer.is_shown(), "\"{}\" has an opacity of 0%, so a change to its paint would not be seen", layer.name);
    Ok(())
}

fn ensure_paint(layer: &Layer) -> Result<()> {
    ensure!(
        layer.object().is_none(),
        "\"{}\" is a text or a picture: choose another layer, or turn it into paint with the button \"To paint\" of \
         the Text or Picture tool",
        layer.name
    );
    Ok(())
}

impl Canvas {
    /// `model`: with everything that moves as it is at first.
    pub fn new(model: &Model, mut document: Document) -> Self {
        let mesh = &model.mesh;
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
        let surface = Arc::new(Surface::new(&sizes, triangles.clone()));
        if model.elsewhere.is_empty() {
            document.set_surface(surface.clone());
        } else {
            // outlines and shadows stay on the parts of other variants too
            triangles.extend(&model.elsewhere);
            document.set_surface(Arc::new(Surface::new(&sizes, triangles)));
        }
        Self {
            preview: Preview::new(&document),
            document,
            surface,
            numbers,
            mesh_numbers,
            textures: Surface::flat(&sizes),
            action: None,
            cloning: Cloning::default(),
            strokes: 0,
            transforming: None,
            copied: None,
            placer: Placer::default(),
            shared: None,
            painted_with: None,
        }
    }

    /// Follows the model after its parts have moved.
    pub fn pose(&mut self, model: &Model, display: &Display) {
        self.settle();
        let mesh_numbers = &self.mesh_numbers;
        // the document keeps the one it has
        Arc::make_mut(&mut self.surface).pose(|number| model.mesh.corners(mesh_numbers[number]));
        if let Some((slot, texel)) = self.cloning.source() {
            self.choose_clone_texel(model, display, slot, texel);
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
        model: &Model,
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
                    self.action = self.begin(model, tool, target, alt, shift)?;
                }
                Move::To { at, place, pressure } => match &mut self.action {
                    Some(Action::Stroke(active)) if active.target == target => {
                        if place.is_some() && tool.kind == Kind::Brush {
                            self.painted_with = Some(tool.colour);
                        }
                        let scene = scene!(self, model, display);
                        active.move_to(&scene, &mut self.cloning, place, pressure);
                    }
                    Some(Action::Pick) => {
                        if let Some((slot, texel)) = place.and_then(|place| texel_at(model, target, &place)) {
                            let [r, g, b, _] = self.document.colour_at(slot, texel);
                            tool.colour = [r, g, b];
                            if tool.kind == Kind::Text {
                                self.colour_text(model, display, tool)?;
                            }
                        }
                    }
                    Some(Action::CloneSource) => {
                        if let Some(place) = place {
                            self.choose_clone_source(model, display, target, &place)?;
                        }
                    }
                    Some(Action::Fill) => {
                        self.action = None;
                        if let Some(place) = place {
                            self.fill(model, display, tool, target, &place)?;
                        }
                    }
                    Some(Action::Select(combine)) => {
                        let combine = *combine;
                        self.action = None;
                        let new = match place {
                            Some(place) => self.clicked(model, display, tool, target, &place)?,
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
                        let scene = scene!(self, model, display);
                        let Some(transforming) = &mut self.transforming else { continue };
                        if matches!(grip, Grip::New) {
                            *grip = transforming.grip(&scene, target, sight, at, place)?;
                            tool.transform_on_texture = target != Target::Model;
                        }
                        transforming.drag(&scene, grip, sight, at, place);
                    }
                    Some(Action::Object(..)) => self.drag_object(model, display, tool, target, sight, at, place)?,
                    Some(Action::Stroke(_)) | None => {}
                },
                Move::End => {
                    self.place(model, display, tool, true)?;
                    if let Some(Action::Outline { points, combine }) =
                        self.action.take_if(|a| matches!(a, Action::Outline { .. }))
                    {
                        let slot = if let Target::Texture(slot) = target { Some(slot) } else { None };
                        let scene = scene!(self, model, display);
                        let new = selecting::outlined(&scene, &self.textures, sight, slot, &points);
                        self.select(new, combine);
                    }
                    self.end_action(); // there is only one, even if the UV view has turned to another slot since
                }
            }
        }
        self.place(model, display, tool, false)
    }

    fn select(&mut self, new: Option<Selection>, combine: Combine) {
        let selection = Selection::combined(self.document.selection().map(|selection| &**selection), new, combine);
        self.document.select(selection);
    }

    fn clicked(
        &self,
        model: &Model,
        display: &Display,
        tool: &Tool,
        target: Target,
        place: &Place,
    ) -> Result<Option<Selection>> {
        let Some(texel) = texel_at(model, target, place) else { return Ok(None) };
        let triangles = self.triangles_at(model, display, texel.0, place);
        if triangles.is_empty() {
            return Ok(None);
        }
        selecting::clicked(&scene!(self, model, display), &self.document, &tool.select, &triangles, texel)
    }

    /// The outline that is being drawn, as [`Sight::at`] gives places.
    pub fn outline(&self) -> Option<&[Vec2]> {
        if let Some(Action::Outline { points, .. }) = &self.action { Some(points) } else { None }
    }

    fn begin(&mut self, model: &Model, tool: &Tool, target: Target, alt: bool, shift: bool) -> Result<Option<Action>> {
        if !self.is_transforming() {
            // what was typed until now is a step of its own
            self.document.commit();
        }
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
            && let Some(reason) = model.mesh.slots[slot].unpaintable
        {
            bail!("This slot cannot be painted: {reason}");
        }
        let is_new = matches!(tool.kind, Kind::Text | Kind::Picture) && self.edited(tool).is_none();
        if is_new {
            return Ok(Some(Action::Object(Grip::New, None)));
        }
        let layer = &self.document.layers()[self.document.active()];
        ensure_shown(layer)?;
        if self.edited(tool).is_some() {
            return Ok(Some(Action::Object(Grip::New, None)));
        }
        ensure_paint(layer)?;
        if tool.kind == Kind::Fill {
            return Ok(Some(Action::Fill));
        }
        if tool.kind == Kind::Transform {
            return Ok(Some(Action::Transform(Grip::New)));
        }
        if tool.kind == Kind::Clone {
            self.cloning.check(target)?;
        }
        let Some(radius) = tool.radius(model, target) else { return Ok(None) };
        self.strokes += 1;
        let stroke = ActiveStroke::new(model, &self.document, tool, target, radius, self.strokes);
        Ok(Some(Action::Stroke(Box::new(stroke))))
    }

    /// Paints the dabs that have come together, or what is moved where it is now. `is_over`: the button was released.
    fn place(&mut self, model: &Model, display: &Display, tool: &mut Tool, is_over: bool) -> Result<()> {
        if let Some(Action::Object(_, moved)) = &mut self.action {
            let Some(moved) = moved.take() else { return Ok(()) };
            let object = self.document.layers()[self.document.active()].object();
            let mut object = Placed::clone(object.context("the layer has nothing that could be moved")?);
            object.lie = moved.lie;
            object.view = view_for(display, &object.lie);
            return self.put(model, display, tool, object);
        }
        let scene = scene!(self, model, display);
        match (&mut self.action, &mut self.transforming) {
            (Some(Action::Stroke(active)), _) => {
                active.paint(&mut self.document, &scene, &self.textures, &self.cloning);
            }
            (Some(Action::Transform(_)), Some(transforming)) => {
                transforming.place(&mut self.document, &scene, &self.textures, is_over);
            }
            _ => {}
        }
        Ok(())
    }

    /// The text or picture that the tool in hand changes.
    pub fn edited(&self, tool: &Tool) -> Option<&Arc<Placed>> {
        placing::edited(&self.document, tool.kind, &tool.placing)
    }

    /// Whether both sides of the model use the same place on the texture under the text or picture in hand, so that only
    /// one of them can have it. That is known once it was changed.
    pub fn is_object_shared(&self, tool: &Tool) -> bool {
        self.shared.is_some() && self.edited(tool).map(|object| object.lie) == self.shared
    }

    /// Follows the pointer with a text or a picture. The first place on the target gets a new one, if none is edited.
    #[allow(clippy::too_many_arguments, reason = "all of them are what the pointer did, as for `paint`")]
    fn drag_object(
        &mut self,
        model: &Model,
        display: &Display,
        tool: &mut Tool,
        target: Target,
        sight: &Sight<'_>,
        at: Vec2,
        place: Option<Place>,
    ) -> Result<()> {
        let Some(Action::Object(mut grip, _)) = self.action.take() else { return Ok(()) };
        if matches!(grip, Grip::New) {
            grip = match self.edited(tool).map(|object| PlacedBox::of(object)) {
                Some(old) => {
                    let start = old.on(model, target)?;
                    let scene = scene!(self, model, display);
                    let place = place.map(|place| start.place_and_lean(&scene, &place));
                    match start.handles(sight).filter(|_| old.target() == target) {
                        Some(handles) => handles.grip(start, at, place),
                        None => to_the_pointer(start),
                    }
                }
                None => {
                    let Some(place) = place else {
                        self.action = Some(Action::Object(grip, None));
                        return Ok(());
                    };
                    let (content, size) = tool.placing.next(tool.kind)?;
                    let both_sides = tool.placing.both_sides;
                    let (centre, facing) = (place.at, place.normal);
                    let lie = Lie { slot: None, centre, facing, turn: 0.0, size, flips: [false; 2], both_sides };
                    let mut object = Placed { content, lie, extent: Vec2::ONE, view: view_for(display, &lie) };
                    let start = PlacedBox::of(&object).on(model, target)?;
                    object.lie = start.lie;
                    object.view = view_for(display, &object.lie);
                    let scene = scene!(self, model, display);
                    let rendered = self.placer.render(&scene, &self.textures, &mut tool.placing.fonts, &mut object)?;
                    tool.placing.another = false;
                    let start = PlacedBox::of(&object);
                    self.document.add_object(placing::name_of(&object.content), object, rendered);
                    to_the_pointer(start)
                }
            };
        }
        let moved = grip.drag(&scene!(self, model, display), sight, at, place);
        self.action = Some(Action::Object(grip, moved));
        Ok(())
    }

    /// Shows a changed text or picture on the chosen layer. It is not a step to undo yet.
    fn put(&mut self, model: &Model, display: &Display, tool: &mut Tool, mut object: Placed) -> Result<()> {
        let scene = scene!(self, model, display);
        let rendered = self.placer.render(&scene, &self.textures, &mut tool.placing.fonts, &mut object)?;
        self.shared = rendered.is_shared.then_some(object.lie);
        self.document.change_object(self.document.active(), object, rendered);
        Ok(())
    }

    /// Whether other parts of the model are shown than when the text or picture was placed. It cannot be changed then,
    /// other than by moving it, as it would get lost on parts that are hidden or elsewhere now.
    pub fn is_shown_otherwise(&self, tool: &Tool, display: &Display) -> bool {
        self.edited(tool).is_some_and(|object| object.view != view_for(display, &object.lie))
    }

    /// Changes the text or picture in hand. It is not a step to undo before [`Document::commit`].
    pub fn change_object(
        &mut self,
        model: &Model,
        display: &Display,
        tool: &mut Tool,
        change: impl FnOnce(&mut Placed),
    ) -> Result<()> {
        let Some(old) = self.edited(tool).cloned().filter(|_| self.action.is_none()) else { return Ok(()) };
        let mut object = Placed::clone(&old);
        change(&mut object);
        ensure!(
            object.view == view_for(display, &object.lie),
            "Other parts of the model are shown than when this was placed: choose which are right first"
        );
        let active = self.document.active();
        let (old_name, name) = (placing::name_of(&old.content), placing::name_of(&object.content));
        self.put(model, display, tool, object)?;
        // unless the layer was given a name
        if self.document.layers()[active].name == old_name && old_name != name {
            self.document.change_layer(active, |layer| layer.name = name);
        }
        Ok(())
    }

    /// Lets the text or picture lie on what is shown now.
    pub fn use_view(&mut self, model: &Model, display: &Display, tool: &mut Tool) -> Result<()> {
        self.change_object(model, display, tool, |object| object.view = view_for(display, &object.lie))
    }

    /// Gives the text the colour that was picked.
    fn colour_text(&mut self, model: &Model, display: &Display, tool: &mut Tool) -> Result<()> {
        let colour = tool.colour;
        tool.placing.text.colour = colour;
        let picking = self.action.take();
        let result = self.change_object(model, display, tool, |object| {
            if let Content::Text(text) = &mut object.content {
                text.colour = colour;
            }
        });
        self.action = picking;
        result
    }

    /// Gets the box of the transform tool ready for a view. `is_still`: the camera is not being moved.
    pub fn prepare_transform(
        &mut self,
        model: &Model,
        display: &Display,
        target: Target,
        sight: &Sight<'_>,
        is_still: bool,
    ) {
        let has_object = self.document.layers()[self.document.active()].object().is_some();
        if has_object || self.is_painting() || !self.document.is_settled() && !self.is_transforming() {
            return;
        }
        self.transforming.take_if(|transforming| !transforming.is_current(&self.document));
        let transforming = self.transforming.get_or_insert_with(|| Transforming::new(&self.document));
        transforming.look_from(&scene!(self, model, display), target, sight, is_still);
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

    /// The box that the tool in hand moves.
    pub fn handles(&self, tool: &Tool, target: Target, sight: &Sight<'_>) -> Option<Handles> {
        if let Some(object) = self.edited(tool) {
            return Some(PlacedBox::of(object)).filter(|object| object.target() == target)?.handles(sight);
        }
        self.transforming.as_ref().filter(|_| tool.kind == Kind::Transform)?.handles(target, sight)
    }

    /// Changes the numbers of the paint in hand. `shown_slot`: the one in the UV view.
    pub fn change_transform(
        &mut self,
        model: &Model,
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
            transforming.place(&mut self.document, &scene!(self, model, display), &self.textures, true);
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

    /// Takes the selected paint off the chosen layer.
    pub fn delete_selected(&mut self) -> Result<()> {
        self.settle();
        let layer = self.document.layers()[self.document.active()].clone();
        ensure_shown(&layer)?;
        ensure_paint(&layer)?;
        ensure!(self.document.delete_selected(), "\"{}\" has no paint within the selection", layer.name);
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

    fn choose_clone_source(&mut self, model: &Model, display: &Display, target: Target, place: &Place) -> Result<()> {
        let Some((slot, _)) = texel_at(model, target, place) else {
            self.action = None;
            bail!("There is no texture to copy from here");
        };
        let texel = place.uv.fract_gl() * Vec2::from(self.document.slots()[slot].size().map(|side| side as f32));
        match target {
            Target::Model => self.cloning.choose(slot, texel, Some((place.at, place.normal))),
            Target::Texture(_) => self.choose_clone_texel(model, display, slot, texel),
        }
        Ok(())
    }

    /// Several parts may show the texel: the first shown one is taken for copying on the model.
    fn choose_clone_texel(&mut self, model: &Model, display: &Display, slot: usize, texel: Vec2) {
        let shown = |number: usize| display.shows(model.mesh.group_of(self.mesh_numbers[number]));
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

    fn fill(&mut self, model: &Model, display: &Display, tool: &Tool, target: Target, place: &Place) -> Result<()> {
        let Some((slot, texel)) = texel_at(model, target, place) else { return Ok(()) };
        let clicked = self.triangles_at(model, display, slot, place);
        ensure!(!clicked.is_empty(), "No shown part of the model uses this place on the texture");
        let shown = |number: usize| display.shows(model.mesh.group_of(self.mesh_numbers[number]));
        let filled = fill(&mut self.document, &self.surface, &clicked, texel, shown, tool.fill());
        ensure!(filled, "This part is smaller than a pixel of its texture; fill its whole island instead");
        self.painted_with = Some(tool.colour);
        Ok(())
    }

    /// The surface's triangles at a place: in the UV view every shown one that uses it.
    fn triangles_at(&self, model: &Model, display: &Display, slot: usize, place: &Place) -> Vec<usize> {
        let found = match place.triangle {
            Some(triangle) => vec![triangle],
            None => model.shown_at(slot, place.uv, display),
        };
        found.into_iter().filter_map(|triangle| self.numbers[triangle]).collect()
    }

    fn end_action(&mut self) {
        match self.action.take() {
            Some(Action::Stroke(active)) => active.finish(&mut self.document),
            Some(Action::Object(..)) => self.document.commit(),
            // it may have given a text its colour
            Some(Action::Pick) if !self.is_transforming() => self.document.commit(),
            _ => {}
        }
    }

    /// Makes what has been done so far a step to undo: ends a stroke that is being painted and puts moved paint down.
    pub fn settle(&mut self) {
        self.apply_transform();
        self.document.commit();
    }

    /// Brings the textures on the graphics card up to date.
    pub fn upload(&mut self, gpu: &Gpu, model: &Model) {
        const FLUSH_BYTES: usize = 128 << 20;
        let mut waiting = 0;
        self.preview.update(&mut self.document, |patch| {
            if model.mesh.slots[patch.slot].number.is_none() {
                return; // only another variant shows it
            }
            let (texture, rgba) = (&model.slots[patch.slot].texture, patch.pixels.as_flattened());
            gpu.write_texture(texture, patch.level, [patch.x, patch.y], patch.size, rgba);
            waiting += rgba.len();
            if waiting > FLUSH_BYTES {
                gpu.flush();
                waiting = 0;
            }
        });
    }
}

/// What a text or picture that lies there remembers of the display.
fn view_for(display: &Display, lie: &Lie) -> serde_json::Value {
    if lie.slot.is_some() { serde_json::Value::Null } else { display.shown() }
}

/// The slot and the pixel of its texture; `None` beside the texture and on parts without a slot.
fn texel_at(model: &Model, target: Target, place: &Place) -> Option<(usize, [u32; 2])> {
    let slot = match target {
        Target::Model => model.mesh.group_of(place.triangle?).slot?,
        Target::Texture(slot) if place.uv.cmpge(Vec2::ZERO).all() && place.uv.cmplt(Vec2::ONE).all() => slot,
        Target::Texture(_) => return None,
    };
    let [width, height] = model.slots[slot].size;
    let at = place.uv.fract_gl() * Vec2::new(width as f32, height as f32);
    Some((slot, [(at.x as u32).min(width - 1), (at.y as u32).min(height - 1)]))
}

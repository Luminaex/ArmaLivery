//! The tools on an opened model: turns the pointer's way over a view into strokes, fills, picked colours, selections and
//! moved paint.

use std::collections::BTreeSet;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use glam::{Mat2, Vec2, Vec3};
use paint_core::{
    Combine, Content, Cutout, Document, Fill, Fit, Image, Layer, Layered, Lie, Picture, Placed, Preview, Reach,
    Rendered, Selection, Surface, Text, TipImage, Triangle, fill, fill_slots,
};

use crate::brushes::BrushSettings;
use crate::bvh::Ray;
use crate::gpu::Gpu;
use crate::model::{Display, Model};
use crate::picturing::{Laid, PartInHand, PictureStroke, repainted, sheet_of};
use crate::placing::{self, Arrangement, Follower, PlacedBox, Placer, PlacingSettings};
use crate::selecting::{self, SelectSettings, Shape, Sight};
use crate::snapping::{Guide, Snapping};
use crate::strokes::{ActiveStroke, Cloning, Scene};
use crate::transforming::{Grip, Handles, Held, Hold, NO_PAINT, Placement, Transforming, Under, to_the_pointer};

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

/// What the tools with a box work on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hand {
    /// The chosen layers.
    Chosen,
    /// Nothing: a click beside the box of this tool let go of it. A click on something takes hold of that.
    Empty(Kind),
    /// The text or picture that the next click places, whatever is there.
    Another,
}

/// How much a click of the fill tool colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillBy {
    Triangle,
    Island,
    /// As far as the colour stays much the same, within the island.
    Similar,
}

/// Which tool is in hand, and the settings of all of them.
pub struct Tool {
    pub kind: Kind,
    pub hand: Hand,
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
    pub fill_by: FillBy,
    /// How different a colour may be for that, 0 to 1.
    pub tolerance: f32,
    pub select: SelectSettings,
    /// The numbers and buttons of the transform tool are for the paint on the texture, not on the model.
    pub transform_on_texture: bool,
    pub placing: PlacingSettings,
    /// The paint that was copied, of each layer, to be pasted into whatever is open.
    pub copied: Vec<Cutout>,
}

impl Tool {
    pub const SIZES: std::ops::RangeInclusive<f32> = 0.002..=5.0;

    /// Whether the tool uses it or takes another one.
    pub fn has_colour(&self) -> bool {
        matches!(self.kind, Kind::Brush | Kind::Fill | Kind::Eyedropper)
    }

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

    /// Whether the chosen layers are in hand. Otherwise there is no box, and nothing to change.
    pub fn holds_chosen(&self) -> bool {
        match self.hand {
            Hand::Chosen => true,
            Hand::Empty(kind) => kind != self.kind,
            Hand::Another => self.kind == Kind::Transform,
        }
    }

    /// Whether it paints strokes with the brush.
    pub fn is_brush(&self) -> bool {
        matches!(self.kind, Kind::Brush | Kind::Eraser | Kind::Clone)
    }

    /// Whether it selects or fills single triangles. The views show them all then.
    pub fn picks_triangles(&self) -> bool {
        match self.kind {
            Kind::Select => self.select.shape == Shape::Triangle,
            Kind::Fill => self.fill_by == FillBy::Triangle,
            _ => false,
        }
    }

    fn fill(&self) -> Fill {
        let reach = match self.fill_by {
            FillBy::Triangle => Reach::Triangle,
            FillBy::Island => Reach::Island,
            FillBy::Similar => Reach::Similar(self.tolerance),
        };
        Fill { colour: self.colour, opacity: self.fill_opacity, reach }
    }
}

impl Default for Tool {
    fn default() -> Self {
        Self {
            kind: Kind::Brush,
            hand: Hand::Chosen,
            colour: [200, 30, 30],
            brush: BrushSettings::default(),
            tip_image: None,
            smoothing: 0.0,
            mirror: false,
            fill_opacity: 1.0,
            fill_by: FillBy::Island,
            tolerance: 0.1,
            select: SelectSettings::default(),
            transform_on_texture: false,
            placing: PlacingSettings::default(),
            copied: Vec::new(),
        }
    }
}

/// Said of a click with the fill tool on a place of the texture that nothing shows.
pub const UNUSED: &str = "No shown part of the model uses this place on the texture";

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
        /// The select tool adds, and tools with a box choose a text or a picture together with others.
        shift: bool,
        /// Tools with a box bring what they have in hand to the pointer.
        command: bool,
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

/// What a picture is stretched to fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitTo {
    /// The upright rectangle around the UV panel under its middle.
    Panel,
    Texture,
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
    /// The same when a single picture is chosen and something is selected.
    part: Option<PartInHand>,
    placer: Placer,
    /// Whether a text or picture was to go where nothing of it can be seen, and stayed where it was before.
    is_kept_back: bool,
    /// How the texts and pictures lie to each other that were moved together last.
    arrangement: Arrangement,
    /// Where the last text or picture was put, if both sides use the same place on the texture there.
    shared: Option<Lie>,
    /// Where what is dragged was caught, and by what.
    guides: (Target, Vec<Guide>),
    /// The colour of the last stroke or fill, for the list of recent ones.
    pub painted_with: Option<[u8; 3]>,
}

/// What goes on while the paint button is held.
enum Action {
    Stroke(Box<ActiveStroke>),
    /// The same on the picture of the active layer.
    PictureStroke(Box<PictureStroke>),
    Pick,
    /// Chooses the place to copy from.
    CloneSource,
    /// Fills at the first place, and is over then.
    Fill,
    /// Selects by the first place, and is over then.
    Select(Combine),
    /// Selects the triangles that the pointer passes, or takes them out if the first one was selected.
    Triangles {
        /// `None` until there is a first one.
        combine: Option<Combine>,
        passed: BTreeSet<usize>,
    },
    /// Chooses the text or picture at the first place together with others, and is over then.
    Choose,
    Outline {
        points: Vec<Vec2>,
        combine: Combine,
    },
    /// Takes hold of something with a tool that has a box, or lets go of it, by the first place.
    Grasp(Hold),
    Transform(Grip<Placement>),
    /// Moves the selected part of a picture.
    Part {
        grip: Grip<Placement>,
        /// `None` until there is a new place for it.
        moved: Option<Placement>,
    },
    /// Moves a text or a picture, and others that are chosen with it.
    Object {
        grip: Grip<PlacedBox>,
        /// The others, with their layers.
        others: Vec<(usize, Follower)>,
        /// `None` until there is a new place for it.
        moved: Option<PlacedBox>,
    },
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

fn ensure_paintable(model: &Model, target: Target) -> Result<()> {
    if let Target::Texture(slot) = target
        && let Some(reason) = model.mesh.slots[slot].unpaintable
    {
        bail!("This slot cannot be painted: {reason}");
    }
    Ok(())
}

/// `is_for_pictures`: whether what is to be done can be done with a picture.
fn ensure_paint(layer: &Layer, is_for_pictures: bool) -> Result<()> {
    let (what, tool, more) = match layer.object().map(|object| &object.content) {
        Some(Content::Text(_)) => ("text", "Text", ""),
        Some(Content::Picture(_)) if !is_for_pictures => {
            ("picture", "Picture", " Only the brush, the eraser and Delete change the picture itself")
        }
        _ => return Ok(()),
    };
    bail!(
        "\"{}\" is a {what}: choose another layer, or turn it into paint with the button \"To paint\" of the {tool} \
         tool.{more}",
        layer.name
    );
}

/// What was placed can only be changed where all of it is shown.
fn ensure_view(display: &Display, object: &Placed) -> Result<()> {
    ensure!(
        object.view == view_for(display, &object.lie),
        "Other parts of the model are shown than when this was placed: choose which are right first, with the Text or \
         Picture tool"
    );
    Ok(())
}

fn picture_of(layer: &Layer) -> Option<(&Arc<Placed>, &Picture)> {
    let object = layer.object()?;
    if let Content::Picture(picture) = &object.content { Some((object, picture)) } else { None }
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
            part: None,
            placer: Placer::default(),
            is_kept_back: false,
            arrangement: Arrangement::default(),
            shared: None,
            guides: (Target::Model, Vec::new()),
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
        let beside = if tool.kind.has_box() { self.beside(target) } else { Vec::new() };
        for &step in moves {
            match step {
                Move::Begin { alt, shift, command } => {
                    if !tool.kind.has_box() && matches!(tool.hand, Hand::Empty(_)) {
                        tool.hand = Hand::Chosen;
                    }
                    if tool.kind == Kind::Transform {
                        self.end_action();
                    } else {
                        self.settle();
                    }
                    self.is_kept_back = false;
                    self.guides.1.clear();
                    self.action = self.begin(model, display, tool, target, alt, shift, command)?;
                }
                Move::To { at, place, pressure } => {
                    let is_resizing = matches!(self.action, Some(Action::Pick))
                        && tool.kind.has_box()
                        && self
                            .handles(tool, target, sight)
                            .is_some_and(|handles| matches!(handles.under(at), Under::Corner | Under::Side(_)));
                    match &mut self.action {
                        Some(Action::Stroke(active)) if active.target == target => {
                            if place.is_some() && tool.kind == Kind::Brush {
                                self.painted_with = Some(tool.colour);
                            }
                            let scene = scene!(self, model, display);
                            active.move_to(&scene, &mut self.cloning, place, pressure);
                        }
                        Some(Action::PictureStroke(stroke)) if stroke.target == target => {
                            if place.is_some() && tool.kind == Kind::Brush {
                                self.painted_with = Some(tool.colour);
                            }
                            let scene = scene!(self, model, display);
                            stroke.move_to(&scene, place, pressure, |slot, texel| on_model(&scene, slot, texel));
                        }
                        Some(Action::Pick) if is_resizing => {
                            // Alt is for resizing about the middle there
                            self.action = Some(Action::Grasp(Hold::Box));
                            self.paint(model, display, tool, target, sight, &[step])?;
                        }
                        Some(Action::Pick) => {
                            if let Some((slot, texel)) = place.and_then(|place| texel_at(model, target, &place)) {
                                let [r, g, b, _] = self.document.colour_at(slot, texel);
                                tool.colour = [r, g, b];
                                if tool.kind == Kind::Text {
                                    tool.placing.text.colour = tool.colour;
                                    self.colour_texts(model, display, tool, tool.colour)?;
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
                            if tool.select.shape == Shape::Island {
                                self.toggle_island(model, display, tool, target, place)?;
                                continue;
                            }
                            let new = match place {
                                Some(place) => self.clicked(model, display, tool, target, &place)?,
                                None => None, // beside the model there is nothing to select
                            };
                            self.select(model, display, new, combine);
                        }
                        Some(Action::Triangles { .. }) => {
                            if let Some(place) = place {
                                self.pass_triangles(model, display, target, &place)?;
                            }
                        }
                        Some(Action::Choose) => {
                            self.action = None;
                            let handles = self.handles(tool, target, sight);
                            if handles.is_some_and(|handles| {
                                matches!(handles.under(at), Under::Knob | Under::Corner | Under::Side(_))
                            }) {
                                // Shift is for the steps of a turn there
                                self.action = Some(Action::Grasp(Hold::Box));
                                self.paint(model, display, tool, target, sight, &[step])?;
                            } else if let Some(layer) =
                                place.and_then(|place| self.object_at(model, target, &place, |_| true))
                            {
                                self.settle();
                                // a single layer of paint is the one that was painted on, and not one of several
                                let is_first = self.document.chosen().len() == 1
                                    && self.document.layers()[self.document.active()].object().is_none();
                                if is_first || !tool.holds_chosen() {
                                    self.document.select_layer(layer);
                                } else {
                                    self.document.choose_too(layer);
                                }
                                tool.hand = Hand::Chosen;
                            }
                        }
                        Some(Action::Grasp(hold)) => {
                            let hold = *hold;
                            self.action = None;
                            if self.grasp(model, display, tool, target, sight, (at, place), hold)? {
                                self.paint(model, display, tool, target, sight, &[step])?;
                            }
                        }
                        Some(Action::Outline { points, .. }) => match (tool.select.shape, points.as_slice()) {
                            (Shape::Rectangle, &[first, ..]) => {
                                *points = vec![first, Vec2::new(at.x, first.y), at, Vec2::new(first.x, at.y)];
                            }
                            (_, &[.., last]) if last.distance(at) < 1.0 => {}
                            _ => points.push(at),
                        },
                        Some(Action::Transform(grip)) => {
                            let snapping = Snapping { scene: &scene!(self, model, display), sight, others: &beside };
                            let Some(transforming) = &mut self.transforming else { continue };
                            self.guides = (target, transforming.drag(grip, &snapping, at, place));
                        }
                        Some(Action::Part { grip, moved }) => {
                            let snapping = Snapping { scene: &scene!(self, model, display), sight, others: &beside };
                            if let Some((to, guides)) = grip.drag(&snapping, at, place) {
                                (*moved, self.guides) = (Some(to), (target, guides));
                            }
                        }
                        Some(Action::Object { grip, moved, .. }) => {
                            let snapping = Snapping { scene: &scene!(self, model, display), sight, others: &beside };
                            let (to, guides) = grip.drag(&snapping, at, place).unzip();
                            (*moved, self.guides) = (to, (target, guides.unwrap_or_default()));
                        }
                        Some(Action::Stroke(_) | Action::PictureStroke(_)) | None => {}
                    }
                }
                Move::End => {
                    self.guides.1.clear();
                    let placed = self.place(model, display, tool, true);
                    if let Some(Action::Outline { points, combine }) =
                        self.action.take_if(|a| matches!(a, Action::Outline { .. }))
                    {
                        let slot = if let Target::Texture(slot) = target { Some(slot) } else { None };
                        let scene = scene!(self, model, display);
                        let new = selecting::outlined(&scene, &self.textures, sight, slot, &points);
                        self.select(model, display, new, combine);
                    }
                    let reached = match &self.action {
                        Some(Action::PictureStroke(stroke)) => stroke.ensure_reached(),
                        _ => Ok(()),
                    };
                    self.end_action(); // there is only one, even if the UV view has turned to another slot since
                    placed.and(reached)?;
                }
            }
        }
        self.place(model, display, tool, false)
    }

    fn select(&mut self, model: &Model, display: &Display, new: Option<Selection>, combine: Combine) {
        self.document.commit();
        self.change_selection(model, display, new, combine);
        self.document.commit();
    }

    /// It is not a step to undo before [`Document::commit`].
    fn change_selection(&mut self, model: &Model, display: &Display, new: Option<Selection>, combine: Combine) {
        let old = self.document.selection().cloned();
        // what was selected on the chosen picture stays exact, whatever is added or taken out
        let picture = picture_of(&self.document.layers()[self.document.active()]).map(|(object, _)| object.clone());
        let mask = picture.zip(old.as_ref()).filter(|_| combine != Combine::Replace).and_then(|(object, old)| {
            let known = |selection: &Selection| selection.mask_on(&object.lie).cloned();
            let size = known(old).or_else(|| known(new.as_ref()?))?.size();
            let scene = scene!(self, model, display);
            let mask = |selection| placing::mask_on(&scene, &self.textures, &object, size, selection);
            let new = new.as_ref().map(mask);
            Some((object.lie, new.map_or_else(|| mask(old), |new| mask(old).combined(new, combine))))
        });
        let selection = Selection::combined(old.as_deref(), new, combine);
        self.document.change_selection(match mask {
            Some((lie, mask)) => selection.map(|selection| selection.with_mask(lie, mask)),
            None => selection,
        });
    }

    fn pass_triangles(&mut self, model: &Model, display: &Display, target: Target, place: &Place) -> Result<()> {
        let Some((slot, _)) = texel_at(model, target, place) else { return Ok(()) };
        let mut triangles = self.triangles_at(model, display, slot, place);
        let Some(Action::Triangles { combine, passed }) = &mut self.action else { return Ok(()) };
        triangles.retain(|&triangle| passed.insert(triangle));
        if triangles.is_empty() {
            return Ok(());
        }
        let Some(new) = Selection::of_triangles(&self.surface, &triangles) else {
            ensure!(combine.is_some(), "This triangle is smaller than a pixel of its texture and cannot be selected");
            return Ok(()); // on the way to others
        };
        let is_selected = || self.document.selection().is_some_and(|selection| selection.has_most_of(&new));
        let combine = *combine.get_or_insert_with(|| if is_selected() { Combine::Subtract } else { Combine::Add });
        self.change_selection(model, display, Some(new), combine);
        Ok(())
    }

    /// With the select tool's colours: what a place on the chosen picture selects of it. `None` beside the picture and
    /// where that is see-through.
    fn picture_clicked(
        &self,
        model: &Model,
        display: &Display,
        tool: &Tool,
        target: Target,
        place: &Place,
    ) -> Result<Option<Selection>> {
        let layer = &self.document.layers()[self.document.active()];
        let Some((object, picture)) = picture_of(layer).filter(|_| layer.is_shown()) else { return Ok(None) };
        let (sheet, _, size) = sheet_of(picture)?;
        let scene = scene!(self, model, display);
        let at = Laid::new(object, size).pixel(model, target, place, |slot, texel| on_model(&scene, slot, texel));
        let Some(at) = at.filter(|at| at.cmpge(Vec2::ZERO).all()) else { return Ok(None) };
        let pixel = [at.x as u32, at.y as u32];
        let Some(mask) = sheet.similar(pixel, tool.select.tolerance, tool.select.everywhere) else { return Ok(None) };
        ensure_view(display, object)?;
        let rendered = placing::laid(&scene, &self.textures, object, &mask.image());
        let sizes: Vec<_> = self.document.slots().iter().map(|slot| slot.size()).collect();
        Ok(Selection::of_picture(&sizes, object.lie, mask, rendered))
    }

    /// The chosen layer's picture, which the brush and the eraser paint on.
    fn picture(&self) -> Option<&Picture> {
        picture_of(&self.document.layers()[self.document.active()]).map(|(_, picture)| picture)
    }

    /// Whether the tool in hand changes the chosen layer's picture itself.
    pub fn paints_picture(&self, tool: &Tool) -> bool {
        matches!(tool.kind, Kind::Brush | Kind::Eraser) && self.picture().is_some()
    }

    /// Selects an island too, or takes it out if the place is selected already. Beside the model nothing changes.
    fn toggle_island(
        &mut self,
        model: &Model,
        display: &Display,
        tool: &Tool,
        target: Target,
        place: Option<Place>,
    ) -> Result<()> {
        let Some(place) = place else { return Ok(()) };
        let Some((slot, texel)) = texel_at(model, target, &place) else { return Ok(()) };
        let is_selected = self.document.selection().is_some_and(|selection| selection.amount(slot, texel) > 127);
        if let Some(island) = self.clicked(model, display, tool, target, &place)? {
            self.select(model, display, Some(island), if is_selected { Combine::Subtract } else { Combine::Add });
        }
        Ok(())
    }

    /// The layer with the topmost text or picture at a place. One that has paint there comes before one that has only an
    /// empty part of its box there. `is_wanted`: gets the numbers of layers.
    fn object_at(
        &self,
        model: &Model,
        target: Target,
        place: &Place,
        is_wanted: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let layers = self.document.layers();
        let objects = (0..layers.len()).rev().filter(|&layer| layers[layer].is_shown() && is_wanted(layer));
        let objects: Vec<_> = objects.filter_map(|layer| Some((layer, layers[layer].object()?))).collect();
        let painted = texel_at(model, target, place)
            .and_then(|(slot, texel)| objects.iter().find(|(layer, _)| layers[*layer].is_painted_at(slot, texel)));
        let found = painted.or_else(|| objects.iter().find(|(_, object)| PlacedBox::of(object).covers(target, place)));
        found.map(|(layer, _)| *layer)
    }

    fn clicked(
        &self,
        model: &Model,
        display: &Display,
        tool: &Tool,
        target: Target,
        place: &Place,
    ) -> Result<Option<Selection>> {
        if tool.select.shape == Shape::Colour
            && let Some(selection) = self.picture_clicked(model, display, tool, target, place)?
        {
            return Ok(Some(selection));
        }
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

    #[allow(clippy::too_many_arguments, reason = "all of them are what the pointer did, as for `paint`")]
    fn begin(
        &mut self,
        model: &Model,
        display: &Display,
        tool: &Tool,
        target: Target,
        alt: bool,
        shift: bool,
        command: bool,
    ) -> Result<Option<Action>> {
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
            if tool.picks_triangles() {
                return Ok(Some(Action::Triangles { combine: None, passed: BTreeSet::new() }));
            }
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
        if tool.kind.has_box() {
            return Ok(Some(match (shift, command) {
                (true, _) => Action::Choose,
                (_, true) => Action::Grasp(Hold::Bring),
                _ => Action::Grasp(Hold::Box),
            }));
        }
        ensure_paintable(model, target)?;
        let layer = &self.document.layers()[self.document.active()];
        ensure_shown(layer)?;
        ensure_paint(layer, matches!(tool.kind, Kind::Brush | Kind::Eraser))?;
        if let Some((object, picture)) = picture_of(layer) {
            ensure_view(display, object)?;
            self.strokes += 1;
            let scene = scene!(self, model, display);
            let selection = self.document.selection();
            let mask = |size| Some(placing::mask_on(&scene, &self.textures, object, size, selection?));
            let stroke =
                PictureStroke::new(model, &self.document, tool, target, self.strokes, (object, picture), mask)?;
            return Ok(stroke.map(|stroke| Action::PictureStroke(Box::new(stroke))));
        }
        if tool.kind == Kind::Fill {
            return Ok(Some(Action::Fill));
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
        let scene = scene!(self, model, display);
        if let Some(Action::Object { others, moved, .. }) = &mut self.action {
            let Some(moved) = moved.take() else { return Ok(()) };
            let others = others.iter().map(|(layer, other)| (*layer, other.follow(&scene, &moved.lie)));
            let lies: Vec<_> =
                others.chain([(self.document.active(), moved)]).map(|(layer, item)| (layer, item.lie)).collect();
            let mut all = Vec::new();
            for &(layer, lie) in &lies {
                let object = self.document.layers()[layer].object();
                let object = object.context("the layer has nothing that could be moved")?;
                if object.lie != lie {
                    all.push((layer, Placed { lie, view: view_for(display, &lie), ..Placed::clone(object) }));
                }
            }
            self.is_kept_back = false;
            self.put(model, display, tool, all)?;
            if !self.is_kept_back {
                self.arrangement.put(lies);
            }
            return Ok(());
        }
        if let (Some(Action::Part { grip, moved }), Some(part)) = (&mut self.action, &mut self.part) {
            let to = moved.take().or(part.placement()).filter(|to| part.placement().is_some() || *to != grip.start());
            if let Some(to) = to {
                let render = |object: &Placed, image: &Image| placing::laid(&scene, &self.textures, object, image);
                let again = |object: &Placed, image: &Image, changed, layer: &Layer| {
                    placing::laid_again(&scene, &self.textures, object, image, changed, layer)
                };
                part.put(&mut self.document, to, is_over, render, again);
            }
            return Ok(());
        }
        match (&mut self.action, &mut self.transforming) {
            (Some(Action::Stroke(active)), _) => {
                active.paint(&mut self.document, &scene, &self.textures, &self.cloning);
            }
            (Some(Action::PictureStroke(stroke)), _) => {
                stroke.paint(&mut self.document, &scene, |object, image, changed, layer| {
                    placing::laid_again(&scene, &self.textures, object, image, changed, layer)
                });
            }
            (Some(Action::Transform(_)), Some(transforming)) => {
                transforming.place(&mut self.document, &scene, &self.textures, is_over);
                self.put_along(model, display, tool)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Moves the texts and pictures that go along with the paint that is transformed.
    fn put_along(&mut self, model: &Model, display: &Display, tool: &mut Tool) -> Result<()> {
        let Some(transforming) = &self.transforming else { return Ok(()) };
        let all = transforming.moved_along(&scene!(self, model, display)).into_iter().map(|(layer, object)| {
            let is_moved = self.document.layers()[layer].object().is_none_or(|old| old.lie != object.lie);
            let view = if is_moved { view_for(display, &object.lie) } else { object.view.clone() };
            (layer, Placed { view, ..object })
        });
        let all = all.collect();
        self.put(model, display, tool, all)
    }

    /// The text or picture that the tool in hand changes, together with any others that are chosen.
    pub fn edited(&self, tool: &Tool) -> Option<&Arc<Placed>> {
        self.document.layers()[self.leading(tool)?].object()
    }

    /// Its layer.
    fn leading(&self, tool: &Tool) -> Option<usize> {
        let is_part = tool.kind == Kind::Transform && self.has_part();
        placing::leading(&self.document, tool.kind).filter(|_| tool.holds_chosen() && !is_part)
    }

    /// Whether a click beside a box lets go of something. Otherwise it is there to place or to choose something.
    pub fn has_in_hand(&self, tool: &Tool) -> bool {
        let has_paint = || tool.kind == Kind::Transform && tool.holds_chosen() && self.has_transformable_paint();
        self.edited(tool).is_some() || has_paint()
    }

    /// What to know about where the paint, text or picture in hand is now.
    pub fn placing_note(&self, tool: &Tool) -> Option<String> {
        let transforming = self.transforming.as_ref();
        let is_kept_back = self.is_kept_back && self.edited(tool).is_some()
            || transforming.is_some_and(|transforming| transforming.is_kept_back)
            || self.part.as_ref().is_some_and(PartInHand::is_kept_back);
        let kept_back = "There is no room for it there, so it stays at the last place that holds it";
        let lost = transforming.and_then(Transforming::lost).map(|lost| (lost * 100.0).ceil());
        let lost = lost.map(|lost| format!("{lost} % of the paint finds no surface here and is cut off when put down"));
        // it is still in the list of layers, but there is nothing of it to be grabbed
        let unseen = self.document.chosen().into_iter().find_map(|layer| {
            let layer = &self.document.layers()[layer];
            let is_blank = matches!(&layer.object()?.content, Content::Text(text) if text.text.trim().is_empty());
            (!layer.has_pixels() && !is_blank)
                .then(|| format!("\"{}\" lies where nothing of it can be seen", layer.name))
        });
        let notes: Vec<_> = is_kept_back.then(|| kept_back.into()).into_iter().chain(lost).chain(unseen).collect();
        (!notes.is_empty()).then(|| notes.join(". "))
    }

    /// Whether both sides of the model use the same place on the texture under the text or picture in hand, so that only
    /// one of them can have it. That is known once it was changed.
    pub fn is_object_shared(&self, tool: &Tool) -> bool {
        self.shared.is_some() && self.edited(tool).map(|object| object.lie) == self.shared
    }

    /// Decides by where the button was pressed what the pointer does with a tool that has a box. In the box it takes hold of
    /// what is in hand, and beside it it lets go of that and does nothing else. With nothing in hand it takes hold of what
    /// is there, or places a new text or picture. Returns whether it goes to the pointer at once, and not only when that
    /// moves on.
    #[allow(clippy::too_many_arguments, reason = "all of them are what the pointer did, as for `paint`")]
    fn grasp(
        &mut self,
        model: &Model,
        display: &Display,
        tool: &mut Tool,
        target: Target,
        sight: &Sight<'_>,
        (at, place): (Vec2, Option<Place>),
        hold: Hold,
    ) -> Result<bool> {
        // Ctrl may be held from the start, so that nothing is caught
        let is_held_there = || {
            self.handles(tool, target, sight).is_some_and(|handles| match handles.under(at) {
                Under::Knob | Under::Corner | Under::Side(_) => true,
                Under::Inside => target != Target::Model,
                Under::Nothing => false,
            })
        };
        let hold = if hold == Hold::Bring && is_held_there() { Hold::Box } else { hold };
        if self.has_in_hand(tool) {
            self.action = self.grip(model, display, tool, target, sight, (at, place), hold)?;
            if self.action.is_none() {
                self.settle();
                self.document.select_layer(self.document.active());
                tool.hand = Hand::Empty(tool.kind);
            }
            return Ok(hold == Hold::Bring && self.action.is_some());
        }
        let Some(place) = place else {
            self.action = Some(Action::Grasp(hold)); // it may still get to the target
            return Ok(false);
        };
        if tool.hand != Hand::Another {
            let is_for_tool = |layer: usize| match self.document.layers()[layer].object().map(|object| &object.content)
            {
                Some(Content::Text(_)) => tool.kind != Kind::Picture,
                Some(Content::Picture(_)) => tool.kind != Kind::Text,
                None => false,
            };
            let found = self.object_at(model, target, &place, is_for_tool);
            let is_paint = || self.transforming.as_ref()?.handles(target, sight).map(|box_| box_.under(at));
            let is_again = tool.kind == Kind::Transform && is_paint().is_some_and(|under| under != Under::Nothing);
            if let Some(layer) = found {
                self.settle();
                self.document.select_layer(layer);
            }
            if found.is_some() || is_again {
                tool.hand = Hand::Chosen;
                self.action = self.grip(model, display, tool, target, sight, (at, Some(place)), Hold::Place)?;
                return Ok(false);
            }
        }
        if tool.kind == Kind::Transform {
            ensure!(!tool.holds_chosen(), "{NO_PAINT}");
            return Ok(false);
        }
        ensure_paintable(model, target)?;
        let (content, size) = tool.placing.next(tool.kind)?;
        let both_sides = tool.placing.both_sides;
        let (centre, facing) = (place.at, place.normal);
        let lie = Lie { slot: None, centre, facing, turn: 0.0, size, stretch: 1.0, flips: [false; 2], both_sides };
        let mut object = Placed { content, lie, extent: Vec2::ONE, view: view_for(display, &lie) };
        object.lie = PlacedBox::of(&object).on(model, target)?.lie;
        object.view = view_for(display, &object.lie);
        let scene = scene!(self, model, display);
        let rendered = self.placer.render(&scene, &self.textures, &mut tool.placing.fonts, &mut object)?;
        tool.hand = Hand::Chosen;
        let start = PlacedBox::of(&object);
        self.document.add_object(placing::name_of(&object.content), object, rendered);
        self.action = Some(Action::Object { grip: to_the_pointer(start), others: Vec::new(), moved: None });
        Ok(true)
    }

    /// Takes hold of what is in hand; `None` when the pointer is beside it.
    #[allow(clippy::too_many_arguments, reason = "all of them are what the pointer did, as for `paint`")]
    fn grip(
        &mut self,
        model: &Model,
        display: &Display,
        tool: &mut Tool,
        target: Target,
        sight: &Sight<'_>,
        (at, place): (Vec2, Option<Place>),
        hold: Hold,
    ) -> Result<Option<Action>> {
        let chosen = self.document.chosen();
        let of = |layer: usize| self.document.layers()[layer].object().map(|object| PlacedBox::of(object));
        let is_here = |layer| chosen.contains(&layer) && of(layer).is_some_and(|object| object.target() == target);
        let on_object = place.and_then(|place| self.object_at(model, target, &place, is_here));
        if let Some(start) = self.part.as_ref().and_then(PartInHand::held).filter(|_| tool.kind == Kind::Transform) {
            let grip = if hold == Hold::Bring {
                (start.target() == target).then(|| to_the_pointer(start))
            } else {
                let place = place.map(|place| start.place_and_lean(&scene!(self, model, display), &place));
                self.handles(tool, target, sight).and_then(|handles| handles.grip(start, at, place))
            };
            if grip.is_some() {
                self.ensure_chosen_shown()?;
            }
            return Ok(grip.map(|grip| Action::Part { grip, moved: None }));
        }
        let Some(leading) = self.leading(tool) else {
            let Some(transforming) = &self.transforming else { return Ok(None) };
            // a text that goes along can be grabbed too
            let is_beside = self.handles(tool, target, sight).is_none_or(|handles| handles.under(at) == Under::Nothing);
            let hold = if hold == Hold::Box && is_beside && on_object.is_some() { Hold::Place } else { hold };
            let scene = scene!(self, model, display);
            let grip = transforming.grip(&scene, target, sight, at, place, hold)?;
            if grip.is_some() {
                self.ensure_drawable(tool)?;
                ensure_paintable(model, target)?;
                self.ensure_chosen_shown()?;
                tool.transform_on_texture = target != Target::Model;
            }
            return Ok(grip.map(Action::Transform));
        };
        let old = of(leading).context("the layer has nothing that could be moved")?;
        let handles = old.handles(sight).filter(|_| hold == Hold::Box && old.target() == target);
        let handles = handles.filter(|handles| match handles.under(at) {
            Under::Nothing => false,
            Under::Knob | Under::Corner | Under::Side(_) => true,
            // the box is seen from behind as well, through the model
            Under::Inside => place.is_none_or(|place| place.normal.dot(old.lie.facing) > 0.0),
        });
        if handles.is_none() && on_object.is_none() && hold != Hold::Bring {
            return Ok(None);
        }
        self.ensure_drawable(tool)?;
        ensure_paintable(model, target)?;
        self.ensure_chosen_shown()?;
        ensure!(
            tool.kind == Kind::Transform || chosen.iter().all(|&layer| of(layer).is_some()),
            "Paint is chosen together with texts or pictures: move them with the Transform tool"
        );
        ensure!(
            chosen.len() == 1 || old.target() == target || on_object.is_some(),
            "Several texts and pictures are chosen: move them in the view that shows their boxes"
        );
        // the one that is grabbed leads: it has the handles, and the others follow it
        let active = on_object.filter(|_| handles.is_none() && hold != Hold::Bring).unwrap_or(leading);
        let start = of(active).context("the layer has nothing that could be moved")?.on(model, target)?;
        let start =
            place.filter(|_| handles.is_none()).and_then(|place| start.on_side_of(target, &place)).unwrap_or(start);
        let scene = scene!(self, model, display);
        let all = chosen.iter().filter_map(|&layer| Some((layer, if layer == active { start } else { of(layer)? })));
        let others = self.arrangement.followers(&scene, active, all.collect());
        let start = if others.is_empty() { start } else { self.arrangement.leading(active, start) };
        let place = place.map(|place| start.place_and_lean(&scene, &place));
        self.document.lead(active);
        let mut grip = match (hold, handles) {
            (Hold::Bring, _) => to_the_pointer(start),
            (_, Some(handles)) => handles.grip(start, at, place).context("the box is not where it was")?,
            _ => Grip::Move { start, grabbed: place },
        };
        if !others.is_empty() {
            grip.keep_middle();
        }
        Ok(Some(Action::Object { grip, others, moved: None }))
    }

    /// Shows changed texts and pictures on their layers, or none of them if one cannot be made. It is not a step to undo
    /// yet.
    fn put(&mut self, model: &Model, display: &Display, tool: &mut Tool, all: Vec<(usize, Placed)>) -> Result<()> {
        let scene = scene!(self, model, display);
        let (count, layers) = (all.len(), self.document.layers());
        let is_changed = |(layer, new): &(usize, Placed)| layers[*layer].object().is_none_or(|old| **old != *new);
        let all: Vec<_> = all.into_iter().filter(is_changed).collect();
        let mut done = Vec::new();
        for (layer, mut object) in all {
            let rendered = self.placer.render(&scene, &self.textures, &mut tool.placing.fonts, &mut object)?;
            done.push((layer, object, rendered));
        }
        self.placer.keep(count.max(1));
        let is_gone = |(layer, _, rendered): &(usize, Placed, Rendered)| {
            *layer == self.document.active() && rendered.tiles.is_empty()
        };
        if matches!(self.action, Some(Action::Object { .. })) && done.iter().any(is_gone) {
            self.is_kept_back = true;
            self.guides.1.clear();
            return Ok(());
        }
        for (layer, object, rendered) in done {
            if Some(layer) == self.leading(tool) {
                self.shared = rendered.is_shared.then_some(object.lie);
            }
            self.document.change_object(layer, object, rendered);
        }
        Ok(())
    }

    /// What the tool in hand changes: the layers that are chosen, with their texts and pictures.
    fn all_edited(&self, tool: &Tool) -> Vec<(usize, Arc<Placed>)> {
        let chosen = if self.edited(tool).is_some() { self.document.chosen() } else { Vec::new() };
        chosen.into_iter().filter_map(|layer| Some((layer, self.document.layers()[layer].object()?.clone()))).collect()
    }

    /// One of those in hand that was placed while other parts of the model were shown. They cannot be changed then, other
    /// than by moving them, as it would get lost on parts that are hidden or elsewhere now.
    pub fn shown_otherwise(&self, tool: &Tool, display: &Display) -> Option<Arc<Placed>> {
        let mut all = self.all_edited(tool).into_iter().map(|(_, object)| object);
        all.find(|object| object.view != view_for(display, &object.lie))
    }

    /// The text that gives the colour for those in hand: that of the active layer, or else the topmost.
    pub fn edited_text(&self, tool: &Tool) -> Option<Text> {
        let text = |object: &Placed| if let Content::Text(text) = &object.content { Some(text.clone()) } else { None };
        let leading = self.edited(tool).and_then(|object| text(object));
        leading.or_else(|| self.all_edited(tool).iter().rev().find_map(|(_, object)| text(object)))
    }

    /// Changes the text or picture in hand, and with it any others that are chosen: they turn, grow and get the same
    /// letters and colour. It is not a step to undo before [`Document::commit`].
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
        let Some(active) = self.leading(tool) else { return Ok(()) };
        let (old_name, name) = (placing::name_of(&old.content), placing::name_of(&object.content));
        let scene = scene!(self, model, display);
        let all: Vec<_> = self
            .document
            .chosen()
            .into_iter()
            .filter_map(|layer| Some((layer, PlacedBox::of(self.document.layers()[layer].object()?))))
            .collect();
        let mut done = vec![(active, object.clone())];
        for (layer, follower) in self.arrangement.followers(&scene, active, all) {
            let other =
                self.document.layers()[layer].object().context("the layer has nothing that could be changed")?;
            done.push((layer, placing::changed_with(other, follower.follow(&scene, &object.lie).lie, &old, &object)));
        }
        self.arrangement.put(done.iter().map(|(layer, object)| (*layer, object.lie)));
        let all = done;
        self.change_objects(model, display, tool, all)?;
        // unless the layer was given a name
        if self.document.layers()[active].name == old_name && old_name != name {
            self.document.change_layer(active, |layer| layer.name = name);
        }
        Ok(())
    }

    /// Stretches the picture in hand, which lies flat on a texture, to fill the panel under its middle, or all of the texture.
    /// As [`Self::change_object`].
    pub fn fit_picture(&mut self, model: &Model, display: &Display, tool: &mut Tool, to: FitTo) -> Result<()> {
        let Some(object) = self.edited(tool) else { return Ok(()) };
        let flat = match object.lie.slot {
            Some(_) => object.lie,
            None if to == FitTo::Panel => self.laid_flat(model, display, &object.lie)?,
            None => anyhow::bail!("Only a picture that lies flat on a texture can be fitted to all of it"),
        };
        let slot = flat.slot.context("the picture lies on no texture")?;
        let area = match to {
            FitTo::Texture => [Vec2::ZERO, Vec2::from(model.slots[slot].size.map(|side| side as f32))],
            FitTo::Panel => {
                let scene = scene!(self, model, display);
                let panel = self.surface.island_bounds(slot, flat.centre.truncate(), |number| scene.shows(number));
                panel.context("There is no panel under the middle of the picture: move it onto one first")?
            }
        };
        let lie = placing::filling(&Placed { lie: flat, ..Placed::clone(object) }, area);
        let view = view_for(display, &lie);
        self.change_object(model, display, tool, |object| (object.lie, object.view) = (lie, view))
    }

    /// How what is on the model lies flat on the texture under its middle, the same way up.
    fn laid_flat(&self, model: &Model, display: &Display, lie: &Lie) -> Result<Lie> {
        /// Metres; the middle may be this far from the surface.
        const REACH: f32 = 0.1;
        ensure!(!lie.both_sides, "It is on both sides: turn Both sides off to fit it to one panel");
        let ray = Ray { origin: lie.centre + lie.facing * REACH, direction: -lie.facing };
        let nothing = "There is no panel under the middle of the picture: move it onto one first";
        let hit = model.pick(ray, display).filter(|hit| hit.distance <= 2.0 * REACH).context(nothing)?;
        let slot = model.mesh.group_of(hit.triangle).slot.context(nothing)?;
        let uvs = model.mesh.uvs_in_square(hit.triangle);
        let uv: Vec2 = uvs.iter().zip(hit.weights).map(|(&uv, weight)| uv * weight).sum();
        let texel = uv.fract_gl() * Vec2::from(model.slots[slot].size.map(|side| side as f32));
        let scene = scene!(self, model, display);
        let lifted = self.surface.lift(slot, texel, 1.0, |number| scene.shows(number));
        let away = |centre: Vec3| centre.distance_squared(lie.centre);
        let lifted = lifted.into_iter().min_by(|a, b| away(a.centre).total_cmp(&away(b.centre))).context(nothing)?;
        // the ways on the texture that are right and down on the model
        let [across, down] = lifted.steps;
        let (aa, dd, ad) = (across.length_squared(), down.length_squared(), across.dot(down));
        let on_texture = Mat2::from_cols_array(&[aa, ad, ad, dd]).inverse();
        let flat = |way: Vec3| on_texture * Vec2::new(way.dot(across), way.dot(down));
        let [right, below] = [lie.axes().x_axis, lie.axes().y_axis].map(flat);
        let turn = below.to_angle() - FRAC_PI_2;
        let mut flips = lie.flips;
        // where the texture is mirrored
        flips[0] ^= Vec2::from_angle(turn).dot(right) < 0.0;
        let turn = turn - (turn / TAU).round() * TAU;
        Ok(Lie { slot: Some(slot), centre: texel.extend(0.0), facing: Vec3::Z, turn, flips, ..*lie })
    }

    fn change_objects(
        &mut self,
        model: &Model,
        display: &Display,
        tool: &mut Tool,
        all: Vec<(usize, Placed)>,
    ) -> Result<()> {
        all.iter().try_for_each(|(_, object)| ensure_view(display, object))?;
        self.put(model, display, tool, all)
    }

    /// Lets the texts and pictures in hand lie on what is shown now.
    pub fn use_view(&mut self, model: &Model, display: &Display, tool: &mut Tool) -> Result<()> {
        let all = self.all_edited(tool).into_iter();
        let seen = |object: &Placed| Placed { view: view_for(display, &object.lie), ..object.clone() };
        let all = all.map(|(layer, object)| (layer, seen(&object))).collect();
        self.change_objects(model, display, tool, all)
    }

    /// Gives the texts in hand a colour. As [`Self::change_object`].
    pub fn colour_texts(&mut self, model: &Model, display: &Display, tool: &mut Tool, colour: [u8; 3]) -> Result<()> {
        let coloured = |(layer, object): (usize, Arc<Placed>)| {
            let mut object = Placed::clone(&object);
            let Content::Text(text) = &mut object.content else { return None };
            text.colour = colour;
            Some((layer, object))
        };
        let all = self.all_edited(tool).into_iter().filter_map(coloured).collect();
        self.change_objects(model, display, tool, all)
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
        if self.is_painting() || !self.document.is_settled() && !self.is_transforming() {
            return;
        }
        self.part.take_if(|part| !part.is_current(&self.document));
        match &mut self.part {
            Some(part) => part.look_from(sight),
            None => self.part = self.selected_part(model, display, sight),
        }
        if placing::leading(&self.document, Kind::Transform).is_some() {
            return;
        }
        self.transforming.take_if(|transforming| !transforming.is_current(&self.document));
        let transforming = self.transforming.get_or_insert_with(|| Transforming::new(&self.document));
        transforming.look_from(&scene!(self, model, display), target, sight, is_still);
    }

    /// Of the chosen picture, if it is the only layer that is chosen.
    fn selected_part(&self, model: &Model, display: &Display, sight: &Sight<'_>) -> Option<PartInHand> {
        let (selection, number) = (self.document.selection()?, self.document.active());
        let layer = &self.document.layers()[number];
        let (object, picture) = picture_of(layer).filter(|_| self.document.chosen().len() == 1)?;
        ensure_view(display, object).ok()?;
        let scene = scene!(self, model, display);
        let mask = |size| placing::mask_on(&scene, &self.textures, object, size, selection);
        Some(PartInHand::new((number, layer), selection, (object, picture), sight, mask))
    }

    /// Whether the transform tool moves only the selected part of a picture.
    pub fn has_part(&self) -> bool {
        self.part.as_ref().is_some_and(PartInHand::has_part)
    }

    /// Whether paint has been moved by the transform tool and not been put down yet.
    pub fn is_transforming(&self) -> bool {
        self.placement().is_some()
    }

    /// Whether the transform tool has something to work on.
    pub fn has_transformable_paint(&self) -> bool {
        self.has_part() || self.transforming.as_ref().is_some_and(Transforming::has_paint)
    }

    pub fn placement(&self) -> Option<Placement> {
        let part = self.part.as_ref().and_then(PartInHand::placement);
        part.or(self.transforming.as_ref().and_then(|transforming| transforming.placement))
    }

    /// The box that the tool in hand moves.
    pub fn handles(&self, tool: &Tool, target: Target, sight: &Sight<'_>) -> Option<Handles> {
        if !tool.holds_chosen() {
            return None;
        }
        if let Some(object) = self.edited(tool) {
            return Some(PlacedBox::of(object)).filter(|object| object.target() == target)?.handles(sight);
        }
        if tool.kind != Kind::Transform {
            return None;
        }
        if let Some(part) = self.part.as_ref().and_then(PartInHand::held) {
            return part.handles(sight).filter(|_| part.target() == target);
        }
        self.transforming.as_ref()?.handles(target, sight)
    }

    /// What is dragged on a target was caught by these.
    pub fn guides(&self, target: Target) -> &[Guide] {
        if self.guides.0 == target { &self.guides.1 } else { &[] }
    }

    /// The texts and pictures on a target that are not chosen: what is chosen moves together.
    fn beside(&self, target: Target) -> Vec<PlacedBox> {
        let chosen = self.document.chosen();
        let layers = self.document.layers().iter().enumerate();
        let layers = layers.filter(|(number, layer)| layer.is_shown() && !chosen.contains(number));
        let boxes = layers.filter_map(|(_, layer)| layer.object()).map(|object| PlacedBox::of(object));
        boxes.filter(|item| item.target() == target).collect()
    }

    /// The boxes of the others that are chosen with the one that has the handles.
    pub fn others(&self, tool: &Tool, target: Target, sight: &Sight<'_>) -> Vec<Handles> {
        if !self.has_in_hand(tool) || tool.kind == Kind::Transform && self.has_part() {
            return Vec::new();
        }
        let leading = self.leading(tool);
        let others = self.document.chosen().into_iter().filter(|&layer| Some(layer) != leading);
        let others = others.filter_map(|layer| self.document.layers()[layer].object());
        let boxes = others.map(|object| PlacedBox::of(object)).filter(|other| other.target() == target);
        boxes.filter_map(|other| other.handles(sight)).collect()
    }

    /// Moves the box in hand by so many steps to the right and down. `true` when texts or pictures have changed.
    pub fn nudge(
        &mut self,
        model: &Model,
        display: &Display,
        tool: &mut Tool,
        shown_slot: usize,
        way: Vec2,
    ) -> Result<bool> {
        /// Metres; a step on the model.
        const STEP: f32 = 0.01;
        if !tool.holds_chosen() {
            return Ok(false);
        }
        if let Some(object) = self.edited(tool) {
            let mut lie = object.lie;
            let step = if lie.slot.is_some() { 1.0 } else { STEP };
            lie.centre += lie.axes() * (way * step).extend(0.0);
            if lie.slot.is_none() {
                let scene = scene!(self, model, display);
                let moved = PlacedBox::of(&Placed { lie, ..Placed::clone(object) });
                lie = moved.settled(&scene).lie;
            }
            self.change_object(model, display, tool, |object| object.lie = lie)?;
            return Ok(true);
        }
        if tool.kind == Kind::Transform && self.has_transformable_paint() {
            self.change_transform(model, display, tool, shown_slot, |placement| {
                let step = if placement.target == Target::Model { STEP } else { 1.0 };
                placement.nudged(way * step);
            })?;
        }
        Ok(false)
    }

    /// Changes the numbers of the paint in hand. `shown_slot`: the one in the UV view.
    pub fn change_transform(
        &mut self,
        model: &Model,
        display: &Display,
        tool: &mut Tool,
        shown_slot: usize,
        change: impl FnOnce(&mut Placement),
    ) -> Result<()> {
        self.ensure_chosen_shown()?;
        if let Some(part) = self.part.as_mut().filter(|part| part.has_part() && self.action.is_none()) {
            let Some(mut to) = part.held() else { return Ok(()) };
            change(&mut to);
            let scene = scene!(self, model, display);
            let render = |object: &Placed, image: &Image| placing::laid(&scene, &self.textures, object, image);
            let again = |object: &Placed, image: &Image, changed, layer: &Layer| {
                placing::laid_again(&scene, &self.textures, object, image, changed, layer)
            };
            part.put(&mut self.document, to, true, render, again);
            return Ok(());
        }
        self.ensure_drawable(tool)?;
        if let Some(transforming) = self.transforming.as_mut().filter(|_| self.action.is_none()) {
            let target = transforming.target(tool.transform_on_texture, shown_slot);
            transforming.change(target, change)?;
            transforming.place(&mut self.document, &scene!(self, model, display), &self.textures, true);
            self.put_along(model, display, tool)?;
        }
        Ok(())
    }

    /// Puts the moved paint down where it is, as one step to undo.
    pub fn apply_transform(&mut self) {
        self.end_action();
        if let Some(transforming) = self.transforming.take() {
            transforming.apply(&mut self.document);
        }
        if let Some(part) = self.part.take() {
            part.apply(&mut self.document);
        }
    }

    /// Puts it back where it was.
    pub fn cancel_transform(&mut self) {
        self.end_action();
        if let Some(transforming) = self.transforming.take() {
            transforming.cancel(&mut self.document);
        }
        if let Some(part) = self.part.take() {
            part.cancel(&mut self.document);
        }
    }

    /// The selected paint of each chosen layer that has some, for [`Self::paste`].
    pub fn copy(&mut self) -> Result<Vec<Cutout>> {
        self.settle();
        let copied = self.document.chosen().into_iter().filter_map(|layer| Cutout::take(&self.document, layer));
        let copied: Vec<_> = copied.collect();
        ensure!(!copied.is_empty(), "There is no paint to copy on what is chosen, within the selection");
        Ok(copied)
    }

    fn ensure_chosen_shown(&self) -> Result<()> {
        self.document.chosen().into_iter().try_for_each(|layer| ensure_shown(&self.document.layers()[layer]))
    }

    /// Without its font a text cannot be drawn elsewhere, and would stay behind when the others are moved.
    fn ensure_drawable(&self, tool: &mut Tool) -> Result<()> {
        let texts = self.document.chosen().into_iter().filter_map(|layer| {
            let object = self.document.layers()[layer].object()?;
            if let Content::Text(text) = &object.content { Some(&text.font) } else { None }
        });
        texts.into_iter().try_for_each(|font| tool.placing.fonts.ensure_installed(font))
    }

    /// Takes the selected paint off the chosen layers, and what is selected of pictures out of those.
    pub fn delete_selected(&mut self, model: &Model, display: &Display, tool: &mut Tool) -> Result<()> {
        self.settle();
        self.ensure_chosen_shown()?;
        let (chosen, layers) = (self.document.chosen(), self.document.layers());
        chosen.iter().try_for_each(|&layer| ensure_paint(&layers[layer], true))?;
        let scene = scene!(self, model, display);
        let mut cut = Vec::new();
        for (layer, (object, picture)) in chosen.iter().filter_map(|&layer| Some((layer, picture_of(&layers[layer])?)))
        {
            ensure_view(display, object)?;
            let Some(selection) = self.document.selection() else { continue };
            let (mut sheet, _, size) = sheet_of(picture)?;
            if sheet.delete(&placing::mask_on(&scene, &self.textures, object, size, selection)) {
                let content = Content::Picture(repainted(&picture.name, &sheet.pixels(), size));
                cut.push((layer, Placed { content, ..Placed::clone(object) }));
            }
        }
        let is_any = !cut.is_empty();
        self.put(model, display, tool, cut)?;
        let is_any = self.document.delete_selected() || is_any;
        self.document.commit();
        ensure!(is_any, "There is no paint on what is chosen, within the selection");
        Ok(())
    }

    /// Puts copied paint on new layers, where it was. Returns whether all of it is there: it may come from something else
    /// that was open, which has other textures.
    pub fn paste(&mut self, copied: &[Cutout]) -> Result<bool> {
        self.settle();
        let fits: Vec<_> = copied.iter().map(|copied| copied.fit(&self.document)).collect();
        let fitting = copied.iter().zip(&fits).filter(|(_, fit)| **fit != Fit::Nothing).map(|(copied, _)| copied);
        let fitting: Vec<_> = fitting.collect();
        ensure!(!fitting.is_empty(), "The copied paint was on textures that this model does not have");
        self.document.paste(fitting);
        Ok(fits.iter().all(|fit| *fit == Fit::Everything))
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
        ensure!(!clicked.is_empty(), UNUSED);
        let shown = |number: usize| display.shows(model.mesh.group_of(self.mesh_numbers[number]));
        let filled = fill(&mut self.document, &self.surface, &clicked, texel, shown, tool.fill());
        ensure!(filled, "This part is smaller than a pixel of its texture; fill its whole island instead");
        self.painted_with = Some(tool.colour);
        Ok(())
    }

    /// Fills everything of a slot that is shown, on the active layer and within the selection, as one step to undo.
    pub fn fill_slot(&mut self, model: &Model, display: &Display, tool: &Tool, slot: usize) -> Result<()> {
        self.settle();
        ensure_paintable(model, Target::Texture(slot))?;
        let layer = &self.document.layers()[self.document.active()];
        ensure_shown(layer)?;
        ensure_paint(layer, false)?;
        let shown = |number: usize| display.shows(model.mesh.group_of(self.mesh_numbers[number]));
        let is_on_slot = |number: usize| model.mesh.group_of(self.mesh_numbers[number]).slot == Some(slot);
        let first = (0..self.mesh_numbers.len()).find(|&number| is_on_slot(number) && shown(number));
        let first = first.context("No part of the model that uses this slot is shown")?;
        let (before, fill_all) = (self.document.version(), Fill { reach: Reach::Slot, ..tool.fill() });
        fill(&mut self.document, &self.surface, &[first], [0, 0], shown, fill_all);
        let is_changed = self.document.version() != before;
        ensure!(
            is_changed || self.document.selection().is_none(),
            "Nothing was filled: only what is selected can be, and this slot has none of it or has the colour already"
        );
        self.painted_with = Some(tool.colour);
        Ok(())
    }

    /// Gives everything that is shown a colour, on a layer with this name under all others, as one step to undo. What is selected
    /// does not matter.
    pub fn fill_base(&mut self, model: &Model, display: &Display, colour: [u8; 3], layer: &str) {
        self.settle();
        let shown = |number: usize| display.shows(model.mesh.group_of(self.mesh_numbers[number]));
        let slot_of = |number: usize| model.mesh.group_of(self.mesh_numbers[number]).slot;
        let can_paint = |slot: &usize| model.mesh.slots[*slot].unpaintable.is_none();
        let slots = (0..model.mesh.slots.len()).filter(can_paint);
        let first = |slot| (0..self.mesh_numbers.len()).find(|&number| slot_of(number) == Some(slot) && shown(number));
        let triangles: Vec<_> = slots.filter_map(first).collect();
        self.document.choose_base_layer(layer);
        self.document.change_layer(0, |layer| (layer.visible, layer.opacity) = (true, 1.0));
        self.document.change_selection(None);
        fill_slots(&mut self.document, &self.surface, &triangles, shown, colour);
        self.painted_with = Some(colour);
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
            Some(Action::PictureStroke(stroke)) => stroke.finish(&mut self.document),
            Some(Action::Object { .. } | Action::Triangles { .. }) => self.document.commit(),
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
            let (layout, rgba) = (&model.slots[patch.slot], patch.pixels.as_flattened());
            match (patch.what, &model.shine) {
                (Layered::Colours, _) => {
                    gpu.write_texture(&layout.texture, patch.level, [patch.x, patch.y], patch.size, rgba);
                }
                (Layered::Finishes | Layered::Details, Some(shine)) => shine.write(gpu, layout, &patch),
                (Layered::Finishes | Layered::Details, None) => return,
            }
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

/// The places that a texel shows, on shown parts, and the way they face.
fn on_model(scene: &Scene<'_>, slot: usize, texel: Vec2) -> Vec<(Vec3, Vec3)> {
    let lifted = scene.surface.lift(slot, texel, 1.0, |number| scene.shows(number));
    lifted.into_iter().map(|lifted| (lifted.centre, lifted.normal)).collect()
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

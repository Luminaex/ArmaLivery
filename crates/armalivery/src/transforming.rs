//! The transform tool: a box around the selected paint of the active layer, which moves, turns, scales and flips it, on the
//! surface of the model or flat on a slot's texture.
//!
//! Both work the same way. A [`Placement`] says where each place of the target gets its paint from; the texels there look up
//! the texel they show. On the model that place is rarely exactly on the surface, so the nearest one counts, as for the
//! clone tool.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use anyhow::{Context, Result};
use glam::{Mat3, Vec2, Vec3};
use paint_core::{Alignment, Cutout, Document, Layer, Moving, Selection, Spots, Surface, spots, upright};
use rayon::prelude::*;

use crate::canvas::{Place, Target};
use crate::selecting::Sight;
use crate::strokes::Scene;

/// Points. The box's handles are caught from this far away.
const CATCH: f32 = 9.0;
/// Points. How far the handle for turning is above the box.
const KNOB: f32 = 26.0;
/// With Shift the box turns by multiples of this.
const TURN_STEP: f32 = PI / 12.0;
pub const SCALES: std::ops::RangeInclusive<f32> = 0.05..=20.0;
/// Two surfaces that are laid on each other are not alike: they may be this many metres apart, or this share of the paint's
/// size.
const UNLIKE_SURFACES: (f32, f32) = (0.05, 0.25);
/// This many texels are looked up exactly while the pointer is dragged.
const QUICK_TEXELS: f32 = 50_000.0;

/// A box around paint, in the plane of the surface or the texture.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame {
    centre: Vec3,
    /// To the right, down, and the direction it faces.
    axes: Mat3,
    /// The corners from the centre, along the axes.
    min: Vec3,
    max: Vec3,
}

/// How far the paint has been moved, turned and scaled from where it was. It is first turned, scaled and flipped in the plane
/// of its box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub target: Target,
    /// The slot whose paint it is; `None` on the model, where it is that of every slot.
    source: Option<usize>,
    frame: Frame,
    /// This place of the source comes to lie on `to`.
    from: Vec3,
    to: Vec3,
    /// From the directions on the source to those at the new place, before turning.
    lie: Mat3,
    /// Clockwise, in radians.
    pub turn: f32,
    pub scale: f32,
    /// Left and right, and top and bottom.
    pub flips: [bool; 2],
}

/// The box as a view shows it, in points from the view's middle.
#[derive(Debug, Clone, Copy)]
pub struct Handles {
    /// Clockwise from the top left one.
    pub corners: [Vec2; 4],
    pub knob: Vec2,
    middle: Vec2,
}

/// Something in a box that the pointer can take hold of.
pub trait Held: Copy {
    fn target(&self) -> Target;
    /// Where its middle is, and the direction it faces there.
    fn middle(&self) -> (Vec3, Vec3);
    /// The shorter side of the box.
    fn breadth(&self) -> f32;
    /// Turning and scaling it leave its middle where it is from now on.
    fn about_middle(&self) -> Self;
    /// Brings the place that was grabbed to another one, facing as the surface does there.
    fn moved(&self, scene: &Scene<'_>, grabbed: (Vec3, Vec3), to: (Vec3, Vec3)) -> Self;
    fn turn(&self) -> f32;
    fn turned(&self, turn: f32) -> Self;
    fn scaled(&self, factor: f32) -> Self;

    /// A place on the target and the direction the surface faces there, for something as large as this.
    fn place_and_lean(&self, scene: &Scene<'_>, place: &Place) -> (Vec3, Vec3) {
        match self.target() {
            Target::Texture(_) => (place.at, place.normal),
            Target::Model => (place.at, scene.leaning(place.at, place.normal, self.breadth() / 3.0)),
        }
    }
}

/// What the pointer holds.
#[derive(Clone, Copy)]
pub enum Grip<P> {
    /// Nothing yet: the button has only just been pressed.
    New,
    Move {
        start: P,
        /// The place that stays under the pointer, and the direction the surface faces there; `None` until the pointer is on
        /// the target.
        grabbed: Option<(Vec3, Vec3)>,
    },
    Turn {
        start: P,
        middle: Vec2,
        pressed: Vec2,
    },
    Scale {
        start: P,
        middle: Vec2,
        pressed: Vec2,
    },
}

/// The paint that the transform tool has in hand.
pub struct Transforming {
    /// The layer and the selection it was made for.
    basis: (Arc<Layer>, Option<Arc<Selection>>),
    /// `None` when there is nothing to transform.
    cutout: Option<Arc<Cutout>>,
    on_model: Option<OnModel>,
    /// The slot whose paint is moved on the texture.
    texture_source: Option<usize>,
    pub placement: Option<Placement>,
    moving: Option<Moving>,
    /// What is in the document: the placement and whether it is exact.
    placed: Option<(Placement, bool)>,
    spots: Spots,
}

struct OnModel {
    /// `None` when the paint is on no shown part.
    frame: Option<Frame>,
    /// From where it was looked at, if that matters: of parts with the same paint the one that is seen counts.
    eye: Option<Vec3>,
}

impl Placement {
    fn new(target: Target, source: Option<usize>, frame: Frame) -> Self {
        let (from, to) = (frame.centre, frame.centre);
        Self { target, source, frame, from, to, lie: Mat3::IDENTITY, turn: 0.0, scale: 1.0, flips: [false; 2] }
    }

    /// How ways on the source change.
    fn linear(&self) -> Mat3 {
        let (sin, cos) = self.turn.sin_cos();
        let turn = Mat3::from_cols(Vec3::new(cos, sin, 0.0), Vec3::new(-sin, cos, 0.0), Vec3::Z);
        let [right, down] = self.flips.map(|is_flipped| if is_flipped { -1.0 } else { 1.0 });
        let flip = Mat3::from_diagonal(Vec3::new(right, down, 1.0));
        self.lie * self.frame.axes * turn * flip * self.frame.axes.transpose() * self.scale
    }

    fn there(&self, place: Vec3) -> Vec3 {
        self.to + self.linear() * (place - self.from)
    }

    fn brought(&self, (grabbed, faced): (Vec3, Vec3), (to, faces): (Vec3, Vec3)) -> Self {
        match self.target {
            // by whole texels, which keeps every colour
            Target::Texture(_) => Self { to: self.to + (to - grabbed).round(), ..*self },
            Target::Model => {
                let from = self.from + self.linear().inverse() * (grabbed - self.to);
                let lie = Alignment::new((grabbed, faced), (to, faces)).turn() * self.lie;
                Self { from, to, lie, ..*self }
            }
        }
    }

    fn is_where_it_was(&self) -> bool {
        let is_still = self.from.distance(self.to) < 1e-5;
        is_still && self.linear().abs_diff_eq(Mat3::IDENTITY, 1e-4)
    }

    fn handles(&self, sight: &Sight<'_>) -> Option<Handles> {
        let Frame { centre, axes, min, max } = self.frame;
        let at = |x: f32, y: f32| self.there(centre + axes * Vec3::new(x, y, 0.0));
        Handles::new(sight, [at(min.x, min.y), at(max.x, min.y), at(max.x, max.y), at(min.x, max.y)])
    }

    /// Where every texel of the new place gets its paint from. If it need not be `exact`, large paint on the model is
    /// looked up more roughly, to keep up with the pointer.
    fn spots(&self, scene: &Scene<'_>, textures: &Surface, cutout: &Cutout, exact: bool) -> Spots {
        let Frame { centre, axes, min, max } = self.frame;
        let back = self.linear().inverse();
        let to_frame = axes.transpose();
        match (self.target, self.source) {
            (Target::Texture(shown), Some(slot)) => {
                let (min, max) = (min - 1.0, max + 1.0); // smooth edges
                let radius = min.length().max(max.length()) * self.scale;
                let densities = vec![1.0 / self.scale; scene.vehicle.slots.len()];
                let triangles = [2 * shown, 2 * shown + 1];
                spots(textures, &triangles, self.there(centre), radius, &densities, 1, |place, _, _| {
                    let from = self.from + back * (place - self.to);
                    let within = from - centre;
                    let is_inside = within.cmpge(min).all() && within.cmple(max).all();
                    is_inside.then_some((slot, from.truncate()))
                })
            }
            _ => {
                let limit = UNLIKE_SURFACES.0.max((max - min).truncate().length() * UNLIKE_SURFACES.1);
                let beside = Vec3::new(0.01, 0.01, limit);
                let (min, max) = (min - beside, max + beside);
                let middle = self.there(centre + axes * ((min + max) / 2.0));
                let radius = min.distance(max) / 2.0 * self.scale;
                let density = |slot: &crate::vehicle::SlotLayout| slot.density.unwrap_or(0.0) / self.scale;
                let densities: Vec<_> = scene.vehicle.slots.iter().map(density).collect();
                let triangles = scene.triangles(middle, radius);
                let size = (max - min).truncate() * self.scale;
                let densest = scene.vehicle.slots.iter().filter_map(|slot| slot.density).fold(0.0, f32::max);
                let texels = size.element_product() * densest * densest;
                let side = match texels / QUICK_TEXELS {
                    _ if exact => 1,
                    ..1.0 => 1,
                    ..4.0 => 2,
                    ..16.0 => 4,
                    _ => 8,
                };
                spots(scene.surface, &triangles, middle, radius, &densities, side, |place, normal, guess| {
                    let from = self.from + back * (place - self.to);
                    let within = to_frame * (from - centre);
                    if within.cmplt(min).any() || within.cmpgt(max).any() {
                        return None;
                    }
                    let faces = (back * normal).normalize();
                    scene.texel_near(from, faces, limit, guess).filter(|(slot, _)| cutout.is_on(*slot))
                })
            }
        }
    }
}

impl Held for Placement {
    fn target(&self) -> Target {
        self.target
    }

    fn middle(&self) -> (Vec3, Vec3) {
        (self.there(self.frame.centre), self.lie * self.frame.axes.z_axis)
    }

    fn breadth(&self) -> f32 {
        (self.frame.max - self.frame.min).truncate().min_element() * self.scale
    }

    fn about_middle(&self) -> Self {
        Self { from: self.frame.centre, to: self.there(self.frame.centre), ..*self }
    }

    fn moved(&self, _: &Scene<'_>, grabbed: (Vec3, Vec3), to: (Vec3, Vec3)) -> Self {
        self.brought(grabbed, to)
    }

    fn turn(&self) -> f32 {
        self.turn
    }

    fn turned(&self, turn: f32) -> Self {
        Self { turn, ..*self }
    }

    fn scaled(&self, factor: f32) -> Self {
        Self { scale: (self.scale * factor).clamp(*SCALES.start(), *SCALES.end()), ..*self }
    }
}

impl Handles {
    /// `corners`: on the target, clockwise from the top left one. `None` when a part of the box is behind the viewer.
    pub fn new(sight: &Sight<'_>, corners: [Vec3; 4]) -> Option<Self> {
        let middle = sight.at((corners[0] + corners[2]) / 2.0)?;
        let [a, b, c, d] = corners.map(|corner| sight.at(corner));
        let corners = [a?, b?, c?, d?];
        let top = (corners[0] + corners[1]) / 2.0;
        let knob = top + (top - middle).try_normalize().unwrap_or(Vec2::NEG_Y) * KNOB;
        Some(Self { corners, knob, middle })
    }

    fn holds(&self, at: Vec2) -> bool {
        let sides = (0..4).map(|i| (self.corners[(i + 1) % 4] - self.corners[i]).perp_dot(at - self.corners[i]));
        let sides: Vec<f32> = sides.collect();
        sides.iter().all(|&side| side >= 0.0) || sides.iter().all(|&side| side <= 0.0)
    }

    /// What the pointer takes hold of. `place`: as for [`Grip::Move`].
    pub fn grip<P: Held>(&self, start: P, at: Vec2, place: Option<(Vec3, Vec3)>) -> Grip<P> {
        let middle = self.middle;
        // the corners of a small box leave some of it to take hold of
        let shortest =
            (0..4).map(|i| self.corners[i].distance(self.corners[(i + 1) % 4])).fold(f32::INFINITY, f32::min);
        let catch = if self.holds(at) { CATCH.min(shortest / 4.0) } else { CATCH };
        if at.distance(self.knob) <= CATCH {
            Grip::Turn { start: start.about_middle(), middle, pressed: at }
        } else if self.corners.iter().any(|corner| corner.distance(at) <= catch) {
            Grip::Scale { start: start.about_middle(), middle, pressed: at }
        } else if self.holds(at) {
            Grip::Move { start, grabbed: place }
        } else {
            to_the_pointer(start)
        }
    }
}

/// The middle of the box goes where one clicks.
pub fn to_the_pointer<P: Held>(start: P) -> Grip<P> {
    Grip::Move { start, grabbed: Some(start.middle()) }
}

impl<P: Held> Grip<P> {
    /// Follows the pointer. `None` while there is nothing to follow it with.
    pub fn drag(&mut self, scene: &Scene<'_>, sight: &Sight<'_>, at: Vec2, place: Option<Place>) -> Option<P> {
        match self {
            Self::New => None,
            Self::Move { start, grabbed } => {
                let place = start.place_and_lean(scene, &place?);
                Some(start.moved(scene, *grabbed.get_or_insert(place), place))
            }
            Self::Turn { start, middle, pressed } => {
                let turn = start.turn() + (at - *middle).to_angle() - (*pressed - *middle).to_angle();
                let turn = if sight.snap { (turn / TURN_STEP).round() * TURN_STEP } else { turn };
                Some(start.turned(turn - (turn / TAU).round() * TAU))
            }
            Self::Scale { start, middle, pressed } => {
                Some(start.scaled(at.distance(*middle) / pressed.distance(*middle).max(1.0)))
            }
        }
    }
}

impl Transforming {
    pub fn new(document: &Document) -> Self {
        let cutout = Cutout::take(document).map(Arc::new);
        Self {
            basis: (document.layers()[document.active()].clone(), document.selection().cloned()),
            cutout,
            on_model: None,
            texture_source: None,
            placement: None,
            moving: None,
            placed: None,
            spots: Spots::new(),
        }
    }

    /// Whether the paint is still the one it was made for.
    pub fn is_current(&self, document: &Document) -> bool {
        let is_same_selection = match (&self.basis.1, document.selection()) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.placement.is_some()
            || is_same_selection && Arc::ptr_eq(&self.basis.0, &document.layers()[document.active()])
    }

    pub fn has_paint(&self) -> bool {
        self.cutout.is_some()
    }

    /// Gets the box for a view ready. `is_still`: the camera is not being moved.
    pub fn look_from(&mut self, scene: &Scene<'_>, target: Target, sight: &Sight<'_>, is_still: bool) {
        let Some(cutout) = self.cutout.as_ref().filter(|_| self.placement.is_none()) else { return };
        match (target, sight.eye) {
            (Target::Texture(slot), _) if cutout.is_on(slot) => self.texture_source = Some(slot),
            (Target::Model, Some(eye)) => {
                let is_ready =
                    self.on_model.as_ref().is_some_and(|on| on.eye.is_none_or(|old| old == eye || !is_still));
                if !is_ready {
                    self.on_model = Some(OnModel::find(scene, cutout, eye));
                }
            }
            _ => {}
        }
    }

    /// The paint on a target where it was, or where it is now if that is there.
    fn on(&self, target: Target) -> Result<Placement> {
        if let Some(placement) = self.placement.filter(|placement| placement.target == target) {
            return Ok(placement);
        }
        let cutout =
            self.cutout.as_ref().context("There is no paint to transform on this layer within the selection")?;
        let mut placement = match target {
            Target::Model => {
                let frame = self.on_model.as_ref().and_then(|on| on.frame);
                let frame =
                    frame.context("This paint is on no shown part of the model; it can be moved in the UV view")?;
                Placement::new(target, None, frame)
            }
            Target::Texture(shown) => {
                let count = self.basis.0.slot_count();
                let slot = self.texture_source.or_else(|| (0..count).find(|&slot| cutout.is_on(slot)));
                let slot = slot.unwrap_or(shown); // there is paint, so there is a slot with some
                let [min, max] = cutout.bounds(slot).context("This texture has no paint to transform")?;
                // about a corner between texels, so that they come to lie on others after a quarter turn
                let centre = ((min + max) / 2.0).floor();
                let [min, max] = [min, max].map(|corner| (corner - centre).extend(0.0));
                let frame = Frame { centre: centre.extend(0.0), axes: Mat3::IDENTITY, min, max };
                Placement::new(target, Some(slot), frame)
            }
        };
        if let Some(old) = self.placement {
            (placement.turn, placement.scale, placement.flips) = (old.turn, old.scale, old.flips);
        }
        Ok(placement)
    }

    /// The box on a target, unless it is on another one.
    pub fn handles(&self, target: Target, sight: &Sight<'_>) -> Option<Handles> {
        let is_here = match (self.placement, target) {
            (Some(placement), _) => placement.target == target,
            (None, Target::Texture(slot)) => self.cutout.as_ref()?.is_on(slot),
            (None, Target::Model) => true,
        };
        if is_here { self.on(target).ok()?.handles(sight) } else { None }
    }

    /// What the pointer takes hold of. `place`: as for [`Grip::Move`].
    pub fn grip(
        &self,
        scene: &Scene<'_>,
        target: Target,
        sight: &Sight<'_>,
        at: Vec2,
        place: Option<Place>,
    ) -> Result<Grip<Placement>> {
        let start = self.on(target)?;
        let place = place.map(|place| start.place_and_lean(scene, &place));
        Ok(match self.handles(target, sight) {
            Some(handles) => handles.grip(start, at, place),
            None => to_the_pointer(start),
        })
    }

    /// Follows the pointer.
    pub fn drag(
        &mut self,
        scene: &Scene<'_>,
        grip: &mut Grip<Placement>,
        sight: &Sight<'_>,
        at: Vec2,
        place: Option<Place>,
    ) {
        if let Some(placement) = grip.drag(scene, sight, at, place) {
            self.placement = Some(placement);
        }
    }

    /// Turns, scales or flips it about its middle, or puts it back on another target.
    pub fn change(&mut self, target: Target, change: impl FnOnce(&mut Placement)) -> Result<()> {
        let mut placement = self.on(target)?.about_middle();
        change(&mut placement);
        self.placement = Some(placement);
        Ok(())
    }

    /// The target that numbers are for. `on_texture`: which of the two the user wants.
    pub fn target(&self, on_texture: bool, shown_slot: usize) -> Target {
        match self.placement {
            Some(Placement { target: Target::Texture(slot), .. }) if on_texture => Target::Texture(slot),
            _ if on_texture => Target::Texture(self.texture_source.unwrap_or(shown_slot)),
            _ => Target::Model,
        }
    }

    /// Brings the document up to date with the placement. `exact`: not only while the pointer is dragged.
    pub fn place(&mut self, document: &mut Document, scene: &Scene<'_>, textures: &Surface, exact: bool) {
        let (Some(placement), Some(cutout)) = (self.placement, &self.cutout) else { return };
        if self.placed.is_some_and(|(placed, was_exact)| placed == placement && (was_exact || !exact)) {
            return;
        }
        self.placed = Some((placement, exact));
        let moving = self.moving.get_or_insert_with(|| Moving::new(document, cutout.clone()));
        if placement.is_where_it_was() && placement.source.is_none_or(|slot| placement.target == Target::Texture(slot))
        {
            moving.restore(document);
            self.spots.clear();
        } else {
            self.spots = placement.spots(scene, textures, cutout, exact);
            moving.place(document, &self.spots, |slot| placement.source.is_none_or(|source| source == slot));
        }
    }

    /// Makes it one step to undo, unless it is where it was. In the middle of a drag, when it is not exact yet, it is put
    /// back instead.
    pub fn apply(self, document: &mut Document) {
        if self.placed.is_some_and(|(_, is_exact)| !is_exact) {
            return self.cancel(document);
        }
        if let (Some(placement), Some(moving)) = (self.placement, self.moving)
            && !document.is_settled()
        {
            moving.finish(document, &self.spots, |slot| placement.source.is_none_or(|source| source == slot));
        }
    }

    pub fn cancel(self, document: &mut Document) {
        if let Some(mut moving) = self.moving {
            moving.restore(document);
        }
    }
}

impl OnModel {
    fn find(scene: &Scene<'_>, cutout: &Cutout, eye: Vec3) -> Self {
        /// Metres; further than any vehicle is long.
        const TURNED_AWAY: f32 = 1000.0;
        /// When the directions have less than this in common on average, the paint is all around the model.
        const ALL_AROUND: f32 = 0.2;
        let shown = (0..scene.mesh_numbers.len()).into_par_iter().filter(|&number| scene.shows(number));
        let rank = |place: Vec3, normal: Vec3| {
            place.distance(eye) + if normal.dot(eye - place) > 0.0 { 0.0 } else { TURNED_AWAY }
        };
        let (texels, is_shared) = cutout.on_surface(scene.surface, &shown.collect::<Vec<_>>(), rank);
        let eye_matters = is_shared.then_some(eye);
        if texels.is_empty() {
            return Self { frame: None, eye: eye_matters };
        }
        let sum: Vec3 = texels.iter().map(|texel| scene.surface.normal(texel.triangle)).sum();
        let faces = if sum.length() > ALL_AROUND * texels.len() as f32 {
            sum.normalize()
        } else {
            (eye - texels[0].place).normalize()
        };
        let [right, down] = upright(faces);
        let axes = Mat3::from_cols(right, down, faces);
        let within = |place: Vec3| axes.transpose() * (place - texels[0].place);
        let nothing = || (Vec3::MAX, Vec3::MIN);
        let bounds = texels.par_iter().map(|texel| within(texel.place));
        let bounds = bounds.fold(nothing, |(min, max), at| (min.min(at), max.max(at)));
        let (min, max) = bounds.reduce(nothing, |a, b| (a.0.min(b.0), a.1.max(b.1)));
        // the centre is as high as the paint is there
        let middle = (min + max) / 2.0;
        let from_middle = |place: Vec3| (within(place) - middle).truncate().length_squared();
        let nearest = texels.par_iter().min_by(|a, b| from_middle(a.place).total_cmp(&from_middle(b.place)));
        let height = nearest.map_or(middle.z, |texel| within(texel.place).z);
        let centre = Vec3::new(middle.x, middle.y, height);
        let frame = Frame { centre: texels[0].place + axes * centre, axes, min: min - centre, max: max - centre };
        Self { frame: Some(frame), eye: eye_matters }
    }
}

#[cfg(test)]
mod tests {
    use glam::Mat4;

    use super::*;

    fn frame(facing: Vec3) -> Frame {
        let [right, down] = upright(facing);
        let half = Vec3::new(0.4, 0.2, 0.0);
        Frame { centre: Vec3::new(1.0, 2.0, 3.0), axes: Mat3::from_cols(right, down, facing), min: -half, max: half }
    }

    fn near(a: Vec3, b: Vec3) {
        assert!(a.distance(b) < 1e-4, "{a}, not {b}");
    }

    #[test]
    fn what_was_grabbed_stays_under_the_pointer() {
        let start = Placement::new(Target::Model, None, frame(Vec3::X));
        assert!(start.is_where_it_was());
        let mut turned = start;
        (turned.turn, turned.scale, turned.flips) = (0.7, 1.5, [true, false]);
        assert!(!turned.is_where_it_was());
        near(turned.there(start.frame.centre), start.frame.centre);
        for start in [start, turned] {
            let (grabbed, to) = (start.there(Vec3::new(1.0, 2.1, 3.2)), Vec3::new(-5.0, 1.0, 0.0));
            let moved = start.brought((grabbed, Vec3::X), (to, Vec3::NEG_X));
            near(moved.there(Vec3::new(1.0, 2.1, 3.2)), to);
            near(moved.middle().1, Vec3::NEG_X);
            // upright on the other side too, and as large as before
            let up = |placement: &Placement| placement.linear() * Vec3::Y;
            near(up(&moved), Vec3::new(up(&start).x, up(&start).y, -up(&start).z));
            let again = moved.brought((to, Vec3::NEG_X), (grabbed, Vec3::X));
            near(again.there(Vec3::ZERO), start.there(Vec3::ZERO));
            near(moved.about_middle().there(Vec3::ZERO), moved.there(Vec3::ZERO));
        }
    }

    #[test]
    fn it_turns_clockwise_and_flips_as_one_sees_it() {
        // from the right side one looks along -x, the front is to the right
        let mut placement = Placement::new(Target::Model, None, frame(Vec3::X));
        near(placement.frame.axes.x_axis, Vec3::NEG_Z);
        placement.turn = PI / 2.0;
        near(placement.linear() * Vec3::Y, Vec3::NEG_Z);
        placement.turn = 0.0;
        placement.flips = [true, false];
        near(placement.linear() * Vec3::new(1.0, 1.0, 1.0), Vec3::new(1.0, 1.0, -1.0));
        placement.flips = [false, true];
        near(placement.linear() * Vec3::new(1.0, 1.0, 1.0), Vec3::new(1.0, -1.0, 1.0));
    }

    /// Looks at a texture of 400 x 200 texels, one point a texel.
    fn sight() -> Sight<'static> {
        let projection = Mat4::from_translation(Vec3::new(-1.0, 1.0, 0.0))
            * Mat4::from_scale(Vec3::new(2.0 / 400.0, -2.0 / 200.0, 1.0));
        Sight { projection, half: Vec2::new(200.0, 100.0), eye: None, worn: None, snap: false }
    }

    #[test]
    fn handles_are_caught_where_they_are_shown() {
        let half = Vec3::new(50.0, 30.0, 0.0);
        let frame = Frame { centre: Vec3::new(200.0, 100.0, 0.0), axes: Mat3::IDENTITY, min: -half, max: half };
        let start = Placement::new(Target::Texture(0), Some(0), frame);
        let handles = start.handles(&sight()).unwrap();
        near(handles.corners[0].extend(0.0), Vec3::new(-50.0, -30.0, 0.0));
        near(handles.knob.extend(0.0), Vec3::new(0.0, -56.0, 0.0));
        let grip = |x: f32, y: f32| handles.grip(start, Vec2::new(x, y), Some((Vec3::new(x, y, 0.0), Vec3::Z)));
        assert!(matches!(grip(3.0, -57.0), Grip::Turn { .. }));
        assert!(matches!(grip(52.0, 33.0), Grip::Scale { .. }));
        assert!(matches!(grip(10.0, 10.0), Grip::Move { grabbed: Some((Vec3 { x: 10.0, .. }, _)), .. }));
        // beside the box: the middle goes there
        let Grip::Move { start, grabbed: Some(grabbed) } = grip(-150.0, 0.0) else { panic!() };
        near(
            start.brought(grabbed, (Vec3::new(50.4, 100.0, 0.0), Vec3::Z)).there(frame.centre),
            Vec3::new(50.0, 100.0, 0.0),
        );
        // a small box can still be moved
        let small = Frame { min: half / -10.0, max: half / 10.0, ..frame };
        let handles = Placement::new(Target::Texture(0), Some(0), small).handles(&sight()).unwrap();
        assert!(matches!(handles.grip(start, Vec2::ZERO, None), Grip::Move { .. }));
    }
}

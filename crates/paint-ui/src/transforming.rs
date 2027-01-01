//! The transform tool: a box around the selected paint of the chosen layers, which moves, turns, scales and flips it, on the
//! surface of the model or flat on a slot's texture. Texts and pictures that are chosen with it go along.
//!
//! Both work the same way. A [`Placement`] says where each place of the target gets its paint from; the texels there look up
//! the texel they show. On the model that place is rarely exactly on the surface, so the nearest one counts, as for the
//! clone tool.

use std::f32::consts::TAU;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use glam::{Mat3, Vec2, Vec3};
use paint_core::{
    Alignment, Cutout, Document, Layer, Lie, Moving, Placed, STEEP, Selection, Spots, Squares, Surface, spots, upright,
};
use rayon::prelude::*;

use crate::bvh::Ray;
use crate::canvas::{Place, Target};
use crate::placing::PlacedBox;
use crate::selecting::Sight;
use crate::snapping::{Guide, Snapping};
use crate::strokes::Scene;

/// Points. The box's handles are caught from this far away.
const CATCH: f32 = 9.0;
/// Points. How far the handle for turning is above the box.
const KNOB: f32 = 26.0;
pub const SCALES: std::ops::RangeInclusive<f32> = 0.05..=20.0;
/// Two surfaces that are laid on each other are not alike: they may be this many metres apart, or this share of the paint's
/// size.
const UNLIKE_SURFACES: (f32, f32) = (0.05, 0.25);
/// Beyond an edge the surface bends away from the paint: this much for each metre from where the pointer holds it, on what
/// nothing is in front of. Enough for 56 degrees.
const BENT_AWAY: f32 = 1.5;
/// Metres. What lies this close over a place is not in front of it.
const NOT_IN_FRONT: f32 = 0.002;
/// Paint is not moved to where less than this share of what was held before finds a place.
const LEAST_HELD: f32 = 0.5;
/// A smaller share of the paint than this is lost along edges anyway, and nothing to speak of.
const LITTLE: f32 = 0.02;
pub const NO_PAINT: &str = "There is no paint to transform on what is chosen, within the selection";
/// Of each slot this many texels are looked up exactly while the pointer is dragged.
const QUICK_TEXELS: f32 = 30_000.0;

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
    /// The place of the source that lies on the surface: where the pointer holds it, or else its middle.
    touches: Vec3,
    /// From the directions on the source to those at the new place, before turning.
    lie: Mat3,
    /// Clockwise, in radians.
    pub turn: f32,
    /// Of the height of the box.
    pub scale: f32,
    /// Of its width, in multiples of that.
    stretch: f32,
    /// Left and right, and top and bottom.
    pub flips: [bool; 2],
    /// It stays in the plane that it lies in, as a part of a picture does.
    is_flat: bool,
}

/// The box as a view shows it, in points from the view's middle.
#[derive(Debug, Clone, Copy)]
pub struct Handles {
    /// Clockwise from the top left one.
    pub corners: [Vec2; 4],
    pub knob: Vec2,
    middle: Vec2,
}

/// What of a box is under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Under {
    Knob,
    Corner,
    /// The middle of a side: 0 top, 1 right, 2 bottom, 3 left.
    Side(u8),
    Inside,
    Nothing,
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
    /// Its width and height times `factor`, while the place `anchor` of the box stays where it is: (0, 0) is its middle,
    /// (-1, -1) its top left corner and (1, 1) its bottom right one.
    fn resized(&self, factor: Vec2, anchor: Vec2) -> Self;
    /// As large again, about its middle.
    fn scaled(&self, factor: f32) -> Self {
        self.resized(Vec2::splat(factor), Vec2::ZERO)
    }
    /// Down on the surface again, after its middle was moved in its plane.
    fn settled(self, _: &Scene<'_>) -> Self {
        self
    }
    /// The box, clockwise from the top left corner.
    fn corners(&self) -> [Vec3; 4];
    /// Moved within the plane of its target.
    fn shifted(&self, way: Vec3) -> Self;

    fn handles(&self, sight: &Sight<'_>) -> Option<Handles> {
        Handles::new(sight, self.corners())
    }

    /// A place on the target and the direction the surface faces there, for something as large as this.
    fn place_and_lean(&self, scene: &Scene<'_>, place: &Place) -> (Vec3, Vec3) {
        lean(self, scene, place)
    }
}

fn lean(held: &impl Held, scene: &Scene<'_>, place: &Place) -> (Vec3, Vec3) {
    match held.target() {
        Target::Texture(_) => (place.at, place.normal),
        Target::Model => (place.at, scene.leaning(place.at, place.normal, held.breadth() / 3.0)),
    }
}

/// How the pointer takes hold of something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// By what is under it: a handle, or a place in the box.
    Box,
    /// By a place that is known to belong to it.
    Place,
    /// Its middle comes to where the pointer is.
    Bring,
}

/// What the pointer holds.
#[derive(Clone, Copy)]
pub enum Grip<P> {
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
        /// The box on the view when it was taken hold of.
        corners: [Vec2; 4],
        /// The handle that is held, as `anchor` of [`Held::resized`].
        handle: Vec2,
        pressed: Vec2,
        /// About its middle whatever is held: others go along with it.
        is_centred: bool,
    },
}

/// The paint that the transform tool has in hand.
pub struct Transforming {
    /// The chosen layers and the selection it was made for.
    layers: Vec<(usize, Arc<Layer>)>,
    selection: Option<Arc<Selection>>,
    /// The paint of each layer that has some.
    cutouts: Vec<(usize, Arc<Cutout>)>,
    on_model: Option<OnModel>,
    /// The slot whose paint is moved on the texture.
    texture_source: Option<usize>,
    pub placement: Option<Placement>,
    moving: Option<Moving>,
    /// What is in the document: the placement and whether it is exact.
    placed: Option<(Placement, bool)>,
    spots: Spots,
    /// Of the paint: for how large ones they are wanted depends on the placement.
    squares: Option<Squares>,
    /// The share of the paint that has a place on a target where it was.
    first_held: Option<(Target, f32)>,
    /// The share that has one now.
    held: f32,
    /// Whether it was to go where it finds no place, and stayed where it was before.
    pub is_kept_back: bool,
}

struct OnModel {
    /// Per triangle of the mesh whether the paint is on it.
    is_painted: Vec<bool>,
    /// `None` when the paint is on no shown part.
    frame: Option<Frame>,
    /// From where it was looked at, if that matters: of parts with the same paint the one that is seen counts.
    eye: Option<Vec3>,
}

impl Placement {
    fn new(target: Target, source: Option<usize>, frame: Frame) -> Self {
        let (from, to) = (frame.centre, frame.centre);
        let touches = from;
        let (lie, turn, scale, stretch, flips) = (Mat3::IDENTITY, 0.0, 1.0, 1.0, [false; 2]);
        Self { target, source, frame, from, to, touches, lie, turn, scale, stretch, flips, is_flat: false }
    }

    /// Of a part of a picture that lies there. `centre`, `half`: the part's middle and half of its sides.
    pub fn in_plane(lie: &Lie, centre: Vec3, half: Vec2) -> Self {
        let half = half.extend(0.0);
        let frame = Frame { centre, axes: lie.axes(), min: -half, max: half };
        let target = lie.slot.map_or(Target::Model, Target::Texture);
        Self { is_flat: true, ..Self::new(target, lie.slot, frame) }
    }

    /// How ways on the source change.
    fn linear(&self) -> Mat3 {
        let (sin, cos) = self.turn.sin_cos();
        let turn = Mat3::from_cols(Vec3::new(cos, sin, 0.0), Vec3::new(-sin, cos, 0.0), Vec3::Z);
        let [right, down] = self.flips.map(|is_flipped| if is_flipped { -1.0 } else { 1.0 });
        let flip = Mat3::from_diagonal(Vec3::new(right, down, 1.0));
        let size = Mat3::from_diagonal(Vec3::new(self.stretch, 1.0, self.stretch.sqrt()) * self.scale);
        self.lie * self.frame.axes * turn * flip * size * self.frame.axes.transpose()
    }

    pub fn is_unstretched(&self) -> bool {
        self.stretch == 1.0
    }

    /// The larger of how many times as wide and as high it is.
    fn largest(&self) -> f32 {
        self.scale * self.stretch.max(1.0)
    }

    /// Moved by so much along the right and down directions of its box: texels on a texture, metres on the model.
    pub fn nudged(&mut self, way: Vec2) {
        self.to += self.frame.axes * way.extend(0.0);
    }

    pub fn there(&self, place: Vec3) -> Vec3 {
        self.to + self.linear() * (place - self.from)
    }

    fn brought(&self, (grabbed, faced): (Vec3, Vec3), (to, faces): (Vec3, Vec3)) -> Self {
        match self.target {
            // by whole texels, which keeps every colour
            Target::Texture(_) => Self { to: self.to + (to - grabbed).round(), ..*self },
            Target::Model => {
                let from = self.from + self.linear().inverse() * (grabbed - self.to);
                let lie = Alignment::new((grabbed, faced), (to, faces)).turn() * self.lie;
                Self { from, to, touches: from, lie, ..*self }
            }
        }
    }

    pub fn is_where_it_was(&self) -> bool {
        let is_still = self.from.distance(self.to) < 1e-5;
        is_still && self.linear().abs_diff_eq(Mat3::IDENTITY, 1e-4)
    }

    /// Per slot the side of the squares of texels that are looked up at once. If it need not be `exact`, large paint on the
    /// model is looked up more roughly, to keep up with the pointer: as much so as each slot's own texture needs.
    fn sides(&self, scene: &Scene<'_>, exact: bool) -> Vec<usize> {
        let size = (self.frame.max - self.frame.min).truncate().element_product();
        let area = size * self.scale * self.scale * self.stretch;
        let side = |slot: &crate::model::SlotLayout| {
            let texels = area * slot.density.unwrap_or(0.0).powi(2);
            match texels / QUICK_TEXELS {
                _ if exact || self.target != Target::Model => 1,
                ..1.0 => 1,
                ..4.0 => 2,
                ..16.0 => 4,
                _ => 8,
            }
        };
        scene.model.slots.iter().map(side).collect()
    }

    /// Where every texel of the new place gets its paint from. `is_painted`: gets the numbers of the mesh's triangles.
    /// `sides`: from [`Self::sides`].
    fn spots(
        &self,
        scene: &Scene<'_>,
        textures: &Surface,
        is_painted: impl Fn(usize) -> bool + Sync,
        sides: &[usize],
    ) -> Spots {
        let Frame { centre, axes, min, max } = self.frame;
        let back = self.linear().inverse();
        let to_frame = axes.transpose();
        match (self.target, self.source) {
            (Target::Texture(shown), Some(slot)) => {
                let (min, max) = (min - 1.0, max + 1.0); // smooth edges
                let radius = min.length().max(max.length()) * self.largest();
                let densities = vec![1.0 / self.scale; scene.model.slots.len()];
                let triangles = [2 * shown, 2 * shown + 1];
                spots(textures, &triangles, self.there(centre), radius, &densities, sides, |place, _, _| {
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
                let held = to_frame * (self.touches - centre);
                let bent = |within: Vec3| BENT_AWAY * within.truncate().distance(held.truncate());
                let facing = self.lie * axes.z_axis;
                let is_in_front = |place: Vec3, within: Vec3| {
                    let ray = Ray { origin: place + facing * NOT_IN_FRONT, direction: facing };
                    let hit = scene.model.pick(ray, scene.display);
                    hit.is_none_or(|hit| hit.distance > (max.z - within.z) * self.scale)
                };
                let flat = (min, max);
                let deepest = [min.truncate(), max.truncate(), Vec2::new(min.x, max.y), Vec2::new(max.x, min.y)];
                let deepest = deepest.map(|corner| bent(corner.extend(0.0))).into_iter().fold(0.0, f32::max);
                let min = min.with_z(min.z - deepest);
                let middle = self.there(centre + axes * ((min + max) / 2.0));
                let radius = min.distance(max) / 2.0 * self.largest();
                let density = |slot: &crate::model::SlotLayout| slot.density.unwrap_or(0.0) / self.scale;
                let densities: Vec<_> = scene.model.slots.iter().map(density).collect();
                let triangles = scene.triangles(middle, radius);
                spots(scene.surface, &triangles, middle, radius, &densities, sides, |place, normal, guess| {
                    let from = self.from + back * (place - self.to);
                    let within = to_frame * (from - centre);
                    if within.cmplt(min).any() || within.cmpgt(max).any() {
                        return None;
                    }
                    let deeper = flat.0.z - within.z;
                    let is_reached = || {
                        let (before, behind) = ((max.z - within.z) * self.scale, (within.z - min.z) * self.scale);
                        scene.is_reached((place, normal), facing, before, behind)
                    };
                    let is_plain = || normal.dot(facing) > 0.0 && is_in_front(place, within);
                    if deeper > 0.0 && (deeper > bent(within) || !is_plain() && !is_reached()) {
                        return None;
                    }
                    let faces = (back * normal).normalize();
                    let limit = limit + deeper.max(0.0);
                    // a step that is not there where the paint was gets what is behind it
                    scene.texel_near(from, faces, limit, guess, &is_painted).or_else(|| {
                        let is_step = normal.dot(facing) <= STEEP && is_reached();
                        is_step.then(|| scene.texel_near(from, axes.z_axis, limit, guess, &is_painted))?
                    })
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
        ((self.frame.max - self.frame.min).truncate() * Vec2::new(self.stretch, 1.0)).min_element() * self.scale
    }

    fn about_middle(&self) -> Self {
        Self { from: self.frame.centre, to: self.there(self.frame.centre), ..*self }
    }

    fn place_and_lean(&self, scene: &Scene<'_>, place: &Place) -> (Vec3, Vec3) {
        if self.is_flat {
            let facing = self.frame.axes.z_axis;
            return (place.at - facing * facing.dot(place.at - self.frame.centre), facing);
        }
        lean(self, scene, place)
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

    fn resized(&self, factor: Vec2, anchor: Vec2) -> Self {
        let within = |size: f32| size.clamp(*SCALES.start(), *SCALES.end());
        let (width, height) = (within(self.scale * self.stretch * factor.x), within(self.scale * factor.y));
        let mut out = Self { scale: height, stretch: width / height, ..*self };
        if anchor != Vec2::ZERO {
            // what lies at the anchor stays there
            let Frame { centre, axes, min, max } = self.frame;
            let place = (min + max).truncate() / 2.0 + anchor * (max - min).truncate() / 2.0;
            out.from = centre + axes * place.extend(0.0);
            out.to = self.there(out.from);
        }
        out
    }

    fn corners(&self) -> [Vec3; 4] {
        let Frame { centre, axes, min, max } = self.frame;
        let at = |x: f32, y: f32| self.there(centre + axes * Vec3::new(x, y, 0.0));
        [at(min.x, min.y), at(max.x, min.y), at(max.x, max.y), at(min.x, max.y)]
    }

    fn shifted(&self, way: Vec3) -> Self {
        // by whole texels, which keeps every colour, unless that is lost anyway
        let way = if self.scale == 1.0 && self.stretch == 1.0 { way.round() } else { way };
        Self { to: self.to + way, ..*self }
    }
}

/// The corners and the middles of the sides, as places of the box for [`Held::resized`].
const CORNERS: [Vec2; 4] = [Vec2::new(-1.0, -1.0), Vec2::new(1.0, -1.0), Vec2::new(1.0, 1.0), Vec2::new(-1.0, 1.0)];
const SIDES: [Vec2; 4] = [Vec2::new(0.0, -1.0), Vec2::new(1.0, 0.0), Vec2::new(0.0, 1.0), Vec2::new(-1.0, 0.0)];

/// Where a point of the view is in a box, as the anchor of [`Held::resized`] says places.
fn within(corners: [Vec2; 4], at: Vec2) -> Vec2 {
    let (across, down) = ((corners[1] - corners[0]) / 2.0, (corners[3] - corners[0]) / 2.0);
    let middle = (corners[0] + corners[2]) / 2.0;
    let found = glam::Mat2::from_cols(across, down).inverse() * (at - middle);
    if found.is_finite() { found } else { Vec2::ZERO }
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

    /// The middles of the sides that are long enough to have a handle, with their numbers.
    pub fn sides(&self) -> impl Iterator<Item = (u8, Vec2)> {
        (0..4_u8).filter_map(|side| {
            let [a, b] = [side, side + 1].map(|corner| self.corners[usize::from(corner % 4)]);
            (a.distance(b) >= 4.0 * CATCH).then_some((side, a.midpoint(b)))
        })
    }

    fn holds(&self, at: Vec2) -> bool {
        let sides = (0..4).map(|i| (self.corners[(i + 1) % 4] - self.corners[i]).perp_dot(at - self.corners[i]));
        let sides: Vec<f32> = sides.collect();
        sides.iter().all(|&side| side >= 0.0) || sides.iter().all(|&side| side <= 0.0)
    }

    pub fn under(&self, at: Vec2) -> Under {
        // the corners of a small box leave some of it to take hold of
        let shortest =
            (0..4).map(|i| self.corners[i].distance(self.corners[(i + 1) % 4])).fold(f32::INFINITY, f32::min);
        let catch = if self.holds(at) { CATCH.min(shortest / 4.0) } else { CATCH };
        if at.distance(self.knob) <= CATCH {
            Under::Knob
        } else if self.corners.iter().any(|corner| corner.distance(at) <= catch) {
            Under::Corner
        } else if let Some((side, _)) = self.sides().find(|(_, middle)| middle.distance(at) <= catch) {
            Under::Side(side)
        } else if self.holds(at) {
            Under::Inside
        } else {
            Under::Nothing
        }
    }

    /// What the pointer takes hold of; `None` beside the box. `place`: as for [`Grip::Move`].
    pub fn grip<P: Held>(&self, start: P, at: Vec2, place: Option<(Vec3, Vec3)>) -> Option<Grip<P>> {
        let middle = self.middle;
        let scale = |handle| {
            let (start, corners) = (start.about_middle(), self.corners);
            Some(Grip::Scale { start, corners, handle, pressed: at, is_centred: false })
        };
        match self.under(at) {
            Under::Knob => Some(Grip::Turn { start: start.about_middle(), middle, pressed: at }),
            Under::Corner => {
                let nearest =
                    (0..4).min_by(|&a, &b| self.corners[a].distance(at).total_cmp(&self.corners[b].distance(at)));
                scale(CORNERS[nearest.unwrap_or(0)])
            }
            Under::Side(side) => scale(SIDES[usize::from(side)]),
            Under::Inside => Some(Grip::Move { start, grabbed: place }),
            Under::Nothing => None,
        }
    }
}

/// The middle of the box goes to where the pointer is.
pub fn to_the_pointer<P: Held>(start: P) -> Grip<P> {
    Grip::Move { start, grabbed: Some(start.middle()) }
}

impl<P: Held> Grip<P> {
    /// Where it was when the pointer took hold of it.
    pub fn start(&self) -> P {
        let (Self::Move { start, .. } | Self::Turn { start, .. } | Self::Scale { start, .. }) = self;
        *start
    }

    /// Others go along with it, so it is resized about its middle.
    pub fn keep_middle(&mut self) {
        if let Self::Scale { is_centred, .. } = self {
            *is_centred = true;
        }
    }

    /// Follows the pointer, and catches where it is straight. `None` while there is nothing to follow it with.
    pub fn drag(&mut self, snapping: &Snapping<'_>, at: Vec2, place: Option<Place>) -> Option<(P, Vec<Guide>)> {
        let scene = snapping.scene;
        match self {
            Self::Move { start, grabbed } => {
                let place = start.place_and_lean(scene, &place?);
                Some(snapping.moved(start.moved(scene, *grabbed.get_or_insert(place), place)))
            }
            Self::Turn { start, middle, pressed } => {
                let turn = start.turn() + (at - *middle).to_angle() - (*pressed - *middle).to_angle();
                Some(snapping.turned(start, turn - (turn / TAU).round() * TAU, at.distance(*middle)))
            }
            Self::Scale { start, corners, handle, pressed, is_centred } => {
                let sight = snapping.sight;
                // the opposite corner or side stays, or the middle
                let anchor = if sight.is_centred || *is_centred { Vec2::ZERO } else { -*handle };
                let held = [handle.x != 0.0, handle.y != 0.0];
                // a corner keeps the shape, unless Shift is held
                let is_linked = held == [true; 2] && !sight.snap;
                let (now, before) = (within(*corners, at), within(*corners, *pressed));
                let factor = if is_linked {
                    let [a, b, c, d] = *corners;
                    let on_view = |place: Vec2| {
                        a.lerp(b, (place.x + 1.0) / 2.0).lerp(d.lerp(c, (place.x + 1.0) / 2.0), (place.y + 1.0) / 2.0)
                    };
                    let pivot = on_view(anchor);
                    Vec2::splat(at.distance(pivot) / pressed.distance(pivot).max(1.0))
                } else {
                    let along = |axis: usize| {
                        let (now, before) = (now[axis] - anchor[axis], before[axis] - anchor[axis]);
                        // it does not turn inside out
                        if held[axis] && before.abs() > 1e-3 { (now / before).max(0.01) } else { 1.0 }
                    };
                    Vec2::new(along(0), along(1))
                };
                Some(snapping.scaled(start, factor, anchor, held, is_linked))
            }
        }
    }
}

impl Transforming {
    pub fn new(document: &Document) -> Self {
        let layers: Vec<_> =
            document.chosen().into_iter().map(|number| (number, document.layers()[number].clone())).collect();
        let paint = layers.iter().filter(|(_, layer)| layer.object().is_none());
        let cutouts = paint.filter_map(|&(number, _)| Some((number, Arc::new(Cutout::take(document, number)?))));
        Self {
            cutouts: cutouts.collect(),
            layers,
            selection: document.selection().cloned(),
            on_model: None,
            texture_source: None,
            placement: None,
            moving: None,
            placed: None,
            spots: Spots::new(),
            squares: None,
            first_held: None,
            held: 1.0,
            is_kept_back: false,
        }
    }

    /// Whether the paint is still the one it was made for.
    pub fn is_current(&self, document: &Document) -> bool {
        let is_same_selection = match (&self.selection, document.selection()) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let is_same = |(number, layer): &(usize, Arc<Layer>)| {
            document.layers().get(*number).is_some_and(|now| Arc::ptr_eq(now, layer))
        };
        self.placement.is_some()
            || is_same_selection
                && self.layers.iter().map(|(number, _)| *number).eq(document.chosen())
                && self.layers.iter().all(is_same)
    }

    pub fn has_paint(&self) -> bool {
        !self.cutouts.is_empty()
    }

    fn is_on(&self, slot: usize) -> bool {
        self.cutouts.iter().any(|(_, cutout)| cutout.is_on(slot))
    }

    /// The texts and pictures that go along with the paint, as they were.
    fn along(&self) -> impl Iterator<Item = (usize, &Layer, &Placed)> {
        self.layers.iter().filter_map(|(number, layer)| Some((*number, &**layer, &**layer.object()?)))
    }

    /// They cannot if they lie on something else than the paint.
    fn ensure_all_go_along(&self, placement: &Placement) -> Result<()> {
        for (_, layer, object) in self.along() {
            let why = match (placement.source, object.lie.slot) {
                (None, Some(_)) => "lies flat on a texture: move them in the UV view",
                (Some(_), None) => "lies on the model: move them in the 3D view",
                _ => "lies on another texture than the paint",
            };
            ensure!(
                object.lie.slot == placement.source,
                "\"{}\" {why}, or take it out with Ctrl+click in the list of layers",
                layer.name
            );
        }
        Ok(())
    }

    /// Where the texts and pictures come to lie that go along with the paint.
    pub fn moved_along(&self, scene: &Scene<'_>) -> Vec<(usize, Placed)> {
        let Some(placement) = self.placement else { return Vec::new() };
        let moved = |(number, _, object): (usize, &Layer, &Placed)| {
            let mut object = object.clone();
            if !placement.is_where_it_was()
                || placement.source.is_some_and(|slot| placement.target != Target::Texture(slot))
            {
                let slot = if let Target::Texture(slot) = placement.target { Some(slot) } else { None };
                let centre = placement.there(object.lie.centre);
                let about = placement.middle().0;
                object.lie = PlacedBox::of(&object).carried(scene, slot, centre, placement.linear(), about).lie;
            }
            (number, object)
        };
        self.along().map(moved).collect()
    }

    /// Gets the box for a view ready. `is_still`: the camera is not being moved.
    pub fn look_from(&mut self, scene: &Scene<'_>, target: Target, sight: &Sight<'_>, is_still: bool) {
        if !self.has_paint() || self.placement.is_some() {
            return;
        }
        match (target, sight.eye) {
            (Target::Texture(slot), _) if self.is_on(slot) => self.texture_source = Some(slot),
            (Target::Model, Some(eye)) => {
                let is_ready =
                    self.on_model.as_ref().is_some_and(|on| on.eye.is_none_or(|old| old == eye || !is_still));
                if !is_ready {
                    self.on_model = Some(OnModel::find(scene, &self.cutouts, eye));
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
        ensure!(self.has_paint(), "{NO_PAINT}");
        let mut placement = match target {
            Target::Model => {
                let frame = self.on_model.as_ref().and_then(|on| on.frame);
                let frame =
                    frame.context("This paint is on no shown part of the model; it can be moved in the UV view")?;
                Placement::new(target, None, frame)
            }
            Target::Texture(shown) => {
                let count = self.layers[0].1.slot_count();
                let slot = self.texture_source.or_else(|| (0..count).find(|&slot| self.is_on(slot)));
                let slot = slot.unwrap_or(shown); // there is paint, so there is a slot with some
                let bounds = self.cutouts.iter().filter_map(|(_, cutout)| cutout.bounds(slot));
                let bounds = bounds.reduce(|[min, max], [low, high]| [min.min(low), max.max(high)]);
                let [min, max] = bounds.context("This texture has no paint to transform")?;
                // about a corner between texels, so that they come to lie on others after a quarter turn
                let centre = ((min + max) / 2.0).floor();
                let [min, max] = [min, max].map(|corner| (corner - centre).extend(0.0));
                let frame = Frame { centre: centre.extend(0.0), axes: Mat3::IDENTITY, min, max };
                Placement::new(target, Some(slot), frame)
            }
        };
        if let Some(old) = self.placement {
            (placement.turn, placement.scale, placement.flips) = (old.turn, old.scale, old.flips);
            placement.stretch = old.stretch;
        }
        Ok(placement)
    }

    /// The box on a target, unless it is on another one.
    pub fn handles(&self, target: Target, sight: &Sight<'_>) -> Option<Handles> {
        let is_here = match (self.placement, target) {
            (Some(placement), _) => placement.target == target,
            (None, Target::Texture(slot)) => self.is_on(slot),
            (None, Target::Model) => true,
        };
        if is_here { self.on(target).ok()?.handles(sight) } else { None }
    }

    /// What the pointer takes hold of; `None` when that is nothing. `place`: as for [`Grip::Move`].
    pub fn grip(
        &self,
        scene: &Scene<'_>,
        target: Target,
        sight: &Sight<'_>,
        at: Vec2,
        place: Option<Place>,
        hold: Hold,
    ) -> Result<Option<Grip<Placement>>> {
        let handles = self.handles(target, sight).filter(|handles| handles.under(at) != Under::Nothing);
        if hold == Hold::Box && handles.is_none() {
            return Ok(None);
        }
        let start = self.on(target)?;
        self.ensure_all_go_along(&start)?;
        let place = place.map(|place| start.place_and_lean(scene, &place));
        Ok(match hold {
            Hold::Box => handles.and_then(|handles| handles.grip(start, at, place)),
            Hold::Place => Some(Grip::Move { start, grabbed: place }),
            Hold::Bring => Some(to_the_pointer(start)),
        })
    }

    /// Follows the pointer.
    pub fn drag(
        &mut self,
        grip: &mut Grip<Placement>,
        snapping: &Snapping<'_>,
        at: Vec2,
        place: Option<Place>,
    ) -> Vec<Guide> {
        let Some((placement, guides)) = grip.drag(snapping, at, place) else { return Vec::new() };
        (self.placement, self.is_kept_back) = (Some(placement), false);
        guides
    }

    /// Turns, scales or flips it about its middle, or puts it back on another target.
    pub fn change(&mut self, target: Target, change: impl FnOnce(&mut Placement)) -> Result<()> {
        let mut placement = self.on(target)?.about_middle();
        self.ensure_all_go_along(&placement)?;
        change(&mut placement);
        (self.placement, self.is_kept_back) = (Some(placement), false);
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

    /// The share of the paint that finds no place where it is now, and is lost once it is put down; `None` if that is
    /// nothing to speak of.
    pub fn lost(&self) -> Option<f32> {
        Some(1.0 - self.held).filter(|lost| self.placement.is_some() && *lost > LITTLE)
    }

    fn spots_of(&self, placement: &Placement, scene: &Scene<'_>, textures: &Surface, sides: &[usize]) -> Spots {
        let is_painted = |triangle: usize| self.on_model.as_ref().is_some_and(|on| on.is_painted[triangle]);
        placement.spots(scene, textures, is_painted, sides)
    }

    /// The share of the paint that comes to some spot. `sides`: those that the spots were found with.
    fn share(&mut self, spots: &Spots, source: Option<usize>, sides: &[usize]) -> f32 {
        let side = Squares::side(spots, sides);
        let squares = self.squares.take().filter(|squares| squares.is_for(side, source));
        self.squares.insert(squares.unwrap_or_else(|| Squares::new(&self.cutouts, side, source))).held(spots)
    }

    /// Brings the document up to date with the placement, unless too little of the paint would be left: then it stays where
    /// it was before. `exact`: not only while the pointer is dragged.
    pub fn place(&mut self, document: &mut Document, scene: &Scene<'_>, textures: &Surface, exact: bool) {
        let Some(mut placement) = self.placement.filter(|_| self.has_paint()) else { return };
        if self.placed.is_some_and(|(placed, was_exact)| placed == placement && (was_exact || !exact)) {
            return;
        }
        let sides = placement.sides(scene, exact);
        let mut spots = self.spots_of(&placement, scene, textures, &sides);
        self.held = self.share(&spots, placement.source, &sides);
        let last = self.placed.map(|(placed, _)| placed);
        if last != Some(placement) && self.held < LEAST_HELD * self.first_share(&placement, scene, textures) {
            (self.placement, self.is_kept_back) = (last, true);
            let Some(last) = last else { return self.held = 1.0 };
            placement = last;
            let sides = placement.sides(scene, exact);
            spots = self.spots_of(&placement, scene, textures, &sides);
            self.held = self.share(&spots, placement.source, &sides);
        }
        self.placed = Some((placement, exact));
        let moving = self.moving.take().unwrap_or_else(|| {
            let along: Vec<_> = self.along().map(|(number, ..)| number).collect();
            Moving::new(document, self.cutouts.clone(), &along)
        });
        let moving = self.moving.insert(moving);
        if placement.is_where_it_was() && placement.source.is_none_or(|slot| placement.target == Target::Texture(slot))
        {
            moving.restore(document);
            self.spots.clear();
            self.held = 1.0;
        } else {
            self.spots = spots;
            moving.place(document, &self.spots, |slot| placement.source.is_none_or(|source| source == slot));
        }
    }

    /// The share of the paint that has a place on the target of a placement, if it is not moved there.
    fn first_share(&mut self, placement: &Placement, scene: &Scene<'_>, textures: &Surface) -> f32 {
        if let Some((_, share)) = self.first_held.filter(|(target, _)| *target == placement.target) {
            return share;
        }
        let first = Placement::new(placement.target, placement.source, placement.frame);
        let sides = first.sides(scene, true);
        let spots = self.spots_of(&first, scene, textures, &sides);
        let share = self.share(&spots, placement.source, &sides);
        self.first_held = Some((placement.target, share));
        share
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
    fn find(scene: &Scene<'_>, cutouts: &[(usize, Arc<Cutout>)], eye: Vec3) -> Self {
        /// Metres; further than any model is long.
        const TURNED_AWAY: f32 = 1000.0;
        /// When the directions have less than this in common on average, the paint is all around the model.
        const ALL_AROUND: f32 = 0.2;
        let shown = (0..scene.mesh_numbers.len()).into_par_iter().filter(|&number| scene.shows(number));
        let rank = |place: Vec3, normal: Vec3| {
            place.distance(eye) + if normal.dot(eye - place) > 0.0 { 0.0 } else { TURNED_AWAY }
        };
        let shown: Vec<_> = shown.collect();
        let (mut texels, mut is_shared) = (Vec::new(), false);
        for (_, cutout) in cutouts {
            let (found, is_found_shared) = cutout.on_surface(scene.surface, &shown, rank);
            texels.extend(found);
            is_shared |= is_found_shared;
        }
        let eye_matters = is_shared.then_some(eye);
        if texels.is_empty() {
            return Self { is_painted: Vec::new(), frame: None, eye: eye_matters };
        }
        let mut is_painted = vec![false; scene.model.mesh.triangles.len()];
        texels.iter().for_each(|texel| is_painted[scene.mesh_numbers[texel.triangle]] = true);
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
        Self { is_painted, frame: Some(frame), eye: eye_matters }
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;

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
        Sight {
            projection,
            half: Vec2::new(200.0, 100.0),
            eye: None,
            worn: None,
            snap: false,
            is_centred: false,
            is_free: false,
        }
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
        assert!(matches!(grip(3.0, -57.0), Some(Grip::Turn { .. })));
        assert!(matches!(grip(52.0, 33.0), Some(Grip::Scale { .. })));
        assert!(matches!(grip(10.0, 10.0), Some(Grip::Move { grabbed: Some((Vec3 { x: 10.0, .. }, _)), .. })));
        assert!(grip(-150.0, 0.0).is_none(), "beside the box");
        let Grip::Move { start, grabbed: Some(grabbed) } = to_the_pointer(start) else { panic!() };
        near(
            start.brought(grabbed, (Vec3::new(50.4, 100.0, 0.0), Vec3::Z)).there(frame.centre),
            Vec3::new(50.0, 100.0, 0.0),
        );
        // a small box can still be moved
        let small = Frame { min: half / -10.0, max: half / 10.0, ..frame };
        let handles = Placement::new(Target::Texture(0), Some(0), small).handles(&sight()).unwrap();
        assert!(matches!(handles.grip(start, Vec2::ZERO, None), Some(Grip::Move { .. })));
    }
}

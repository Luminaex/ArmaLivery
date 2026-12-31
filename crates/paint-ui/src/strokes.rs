//! A stroke that is being painted: from the pointer's places to dabs on the surface, on one or both sides of the model,
//! and where the clone tool takes its colours from.

use anyhow::{Result, ensure};
use glam::{Vec2, Vec3};
use paint_core::{
    Alignment, Brush, Dab, Document, Dynamics, Ink, Pixel, STEEP, Snapshot, Source, Spacing, Stroke, Surface,
    TURNED_AWAY, Tip, mirrored, upright,
};

use crate::bvh::{Hit, Ray};
use crate::canvas::{Kind, Place, Target, Tool};
use crate::model::{Display, Model};

/// Metres. What is on the other side of the model may be this far from where it would be if both were alike.
const UNLIKE_SIDES: f32 = 0.05;
/// Metres. A place this close to a part counts as on it, even beside its edge.
const CLOSE: f32 = 0.003;

/// What strokes are painted on.
pub struct Scene<'a> {
    pub model: &'a Model,
    pub display: &'a Display,
    pub surface: &'a Surface,
    /// The surface's number for each triangle of the mesh, and the other way round.
    pub numbers: &'a [Option<usize>],
    pub mesh_numbers: &'a [usize],
}

pub struct ActiveStroke {
    pub target: Target,
    stroke: Stroke,
    tip: Tip,
    /// In metres or texels, as everything here that is a place on the target.
    radius: f32,
    dynamics: Dynamics,
    spacing: Spacing,
    /// Between dabs at full pressure.
    step: f32,
    /// Dabs are never closer than this: half a texel.
    least_step: f32,
    mirror: bool,
    seed: u64,
    /// Dabs so far.
    count: u64,
    last: Option<Vec3>,
    ink: StrokeInk,
    /// Dabs that are not painted yet, and those on the other side of the model.
    dabs: Vec<Dab>,
    /// Always on the model, even when the stroke is painted on a texture.
    mirrored: Vec<Dab>,
}

enum StrokeInk {
    Colour([u8; 3]),
    Erase,
    /// What one saw when the stroke began.
    Clone(Box<Snapshot>),
}

/// What the clone tool copies from. The way there stays the same from stroke to stroke until another source is chosen.
#[derive(Default)]
pub struct Cloning {
    source: Option<CloneSource>,
    /// On which target the way holds.
    way: Option<(Target, Way)>,
}

struct CloneSource {
    slot: usize,
    texel: Vec2,
    /// The place and the direction it faces; `None` when no shown part has this texel.
    on_model: Option<(Vec3, Vec3)>,
}

/// From where one paints to where the colour is taken.
#[derive(Clone, Copy)]
enum Way {
    Model(Alignment),
    /// To another place on a slot's texture, by whole texels.
    Texture {
        slot: usize,
        offset: Vec2,
    },
}

impl Cloning {
    pub fn choose(&mut self, slot: usize, texel: Vec2, on_model: Option<(Vec3, Vec3)>) {
        *self = Self { source: Some(CloneSource { slot, texel, on_model }), way: None };
    }

    /// The slot and the texel.
    pub fn source(&self) -> Option<(usize, Vec2)> {
        self.source.as_ref().map(|source| (source.slot, source.texel))
    }

    pub fn has_source(&self) -> bool {
        self.source.is_some()
    }

    /// Whether there is something to copy to the target.
    pub fn check(&self, target: Target) -> Result<()> {
        let Some(source) = &self.source else {
            anyhow::bail!("Alt+click the place to copy from first");
        };
        ensure!(
            target != Target::Model || source.on_model.is_some(),
            "The place to copy from is on no shown part of the model: Alt+click one that is"
        );
        Ok(())
    }

    /// The first dab after a source was chosen lines the two up.
    fn line_up(&mut self, target: Target, place: &Place) {
        if self.way.is_some_and(|(on, _)| on == target) {
            return;
        }
        let Some(source) = &self.source else { return };
        self.way = match (target, source.on_model) {
            (Target::Model, None) => None,
            (Target::Model, Some(to)) => Some((target, Way::Model(Alignment::new((place.at, place.normal), to)))),
            (Target::Texture(_), _) => {
                let offset = (source.texel - place.at.truncate()).round();
                Some((target, Way::Texture { slot: source.slot, offset }))
            }
        };
    }

    pub fn source_for(&self, target: Target, brush: Option<Vec3>) -> Option<Vec3> {
        let source = self.source.as_ref()?;
        let way = self.way.filter(|(on, _)| *on == target).map(|(_, way)| way);
        match (target, way, brush) {
            (Target::Model, Some(Way::Model(alignment)), Some(brush)) => Some(alignment.place(brush)),
            (Target::Model, ..) => source.on_model.map(|(place, _)| place),
            (Target::Texture(shown), ..) if shown != source.slot => None,
            (_, Some(Way::Texture { offset, .. }), Some(brush)) => Some(brush + offset.extend(0.0)),
            _ => Some(source.texel.extend(0.0)),
        }
    }
}

/// Metres. What lies this close over a place is not in the way.
const NOT_HIDING: f32 = 0.002;
/// The way along a step leaves it at this slope, for the sake of steps that are not quite flat.
const OFF_A_STEP: f32 = 0.05;

impl Scene<'_> {
    pub fn shows(&self, number: usize) -> bool {
        self.display.shows(self.model.mesh.group_of(self.mesh_numbers[number]))
    }

    /// The surface's triangles around a place on the model.
    pub fn triangles(&self, centre: Vec3, reach: f32) -> Vec<usize> {
        let near = self.model.paintable_within(centre, reach, self.display);
        near.into_iter().filter_map(|triangle| self.numbers[triangle]).collect()
    }

    /// The direction that the surface around a place faces on the whole, so that a rivet does not count for much, nor the
    /// rim of the gap between two panels or a ledge on them, even if that faces somewhat away from them.
    pub fn leaning(&self, place: Vec3, normal: Vec3, radius: f32) -> Vec3 {
        let mesh = &self.model.mesh;
        let near = self.model.paintable_within(place, radius, self.display);
        let mean = |normal: Vec3, least: f32| {
            let sum: Vec3 = near
                .iter()
                .filter(|&&triangle| mesh.normal(triangle).dot(normal) > least)
                .map(|&triangle| {
                    let [a, b, c] = mesh.corners(triangle);
                    let length = (b - a).length().max((c - b).length()).max((a - c).length());
                    let width = (b - a).cross(c - a).length() / length;
                    // most of a large triangle is somewhere else, and so is most of a long rim
                    mesh.normal(triangle) * length.min(2.0 * radius) * width.min(2.0 * radius)
                })
                .sum();
            sum.try_normalize().unwrap_or(normal)
        };
        mean(mean(normal, -0.5), 0.5)
    }

    /// The point of the surface under or over a place beside it, and the direction it faces. `reach`: how far it is.
    pub fn drop_onto(&self, place: Vec3, normal: Vec3, reach: f32) -> Option<(Vec3, Vec3)> {
        let ray = Ray { origin: place + normal * reach, direction: -normal };
        let hit = self.model.pick(ray, self.display).filter(|hit| hit.distance <= 2.0 * reach)?;
        let faces = self.model.mesh.normal(hit.triangle);
        (faces.dot(normal) > 0.0).then_some((ray.origin + ray.direction * hit.distance, faces))
    }

    /// Whether what is thrown onto the surface gets to a place that faces the direction `normal`. `facing`: where it comes
    /// from. `before`, `behind`: it comes from so far away, and goes so far past the place.
    ///
    /// Steps in what it falls on get some too, such as the underside of a ledge, and so does what lies in the shadow of one.
    /// The way there is along the step then. A step has something behind it that the rest falls on: a belly or a roof has not.
    pub fn is_reached(&self, on: (Vec3, Vec3), facing: Vec3, before: f32, behind: f32) -> bool {
        let towards = |origin: Vec3| self.model.pick(Ray { origin, direction: facing }, self.display);
        self.is_reached_from(on, facing, before, behind, towards)
    }

    /// As [`Self::is_reached`]. `towards`: what is met first from a place in the direction `facing`.
    pub fn is_reached_from(
        &self,
        (place, normal): (Vec3, Vec3),
        facing: Vec3,
        before: f32,
        behind: f32,
        towards: impl Fn(Vec3) -> Option<Hit>,
    ) -> bool {
        let faces = |hit: &Hit| self.model.mesh.normal(hit.triangle).dot(facing);
        let along = |step: Vec3, way: Vec3| (way - step * way.dot(step) + step * OFF_A_STEP).normalize();
        let beside = |direction: Vec3| Ray { origin: place + normal * NOT_HIDING, direction };
        let is_open = |way: Vec3| !self.model.is_blocked(beside(way), before, self.display);
        if normal.dot(facing) > STEEP {
            let in_the_way = towards(place + facing * NOT_HIDING).filter(|hit| hit.distance <= before);
            return in_the_way.is_none_or(|hit| {
                // of a ledge one sees the underside from here
                let is_ledge = (TURNED_AWAY..0.0).contains(&faces(&hit));
                is_ledge && is_open(along(self.model.mesh.normal(hit.triangle), facing))
            });
        }
        let is_backed = || {
            let hit = self.model.pick_within(beside(along(normal, -facing)), behind, self.display);
            hit.is_some_and(|hit| hit.distance <= behind && faces(&hit) > STEEP)
        };
        normal.dot(facing) > TURNED_AWAY && is_open(along(normal, facing)) && is_backed()
    }

    /// The slot and the texel on the surface next to a place that faces a direction; `None` where the surface has ended
    /// or has no texture of its own. `is_wanted`: gets the numbers of the mesh's triangles.
    pub fn texel_near(
        &self,
        place: Vec3,
        normal: Vec3,
        limit: f32,
        guess: &mut usize,
        is_wanted: impl Fn(usize) -> bool,
    ) -> Option<(usize, Vec2)> {
        let mesh = &self.model.mesh;
        let found = self.model.nearest(place, normal, limit, *guess, self.display, is_wanted)?;
        *guess = found.triangle;
        // straight above or below the part, not beside it; bends of up to 120 degrees have no gap
        let height = (place - found.point).dot(mesh.normal(found.triangle)).abs();
        if found.distance > CLOSE && height < found.distance * 0.5 {
            return None;
        }
        let slot = mesh.group_of(found.triangle).slot?;
        let uvs = mesh.corner_uvs(found.triangle).into_iter().zip(found.weights);
        let uv: Vec2 = uvs.map(|(uv, weight)| uv * weight).sum();
        let [width, height] = self.model.slots[slot].size;
        Some((slot, uv.fract_gl() * Vec2::new(width as f32, height as f32)))
    }
}

impl ActiveStroke {
    pub fn new(model: &Model, document: &Document, tool: &Tool, target: Target, radius: f32, seed: u64) -> Self {
        let brush = &tool.brush;
        let least_step = match target {
            Target::Model => {
                let densest = model.slots.iter().filter_map(|slot| slot.density).fold(0.0, f32::max);
                if densest > 0.0 { 0.5 / densest } else { radius }
            }
            Target::Texture(_) => 0.5,
        };
        Self {
            target,
            stroke: Stroke::new(document.active(), Brush { tip: tool.tip(), opacity: brush.opacity }),
            tip: tool.tip(),
            radius,
            dynamics: brush.dynamics,
            spacing: Spacing::default(),
            step: radius * 2.0 * brush.spacing,
            least_step,
            mirror: tool.mirror,
            seed,
            count: 0,
            last: None,
            ink: match tool.kind {
                Kind::Eraser => StrokeInk::Erase,
                Kind::Clone => StrokeInk::Clone(Box::new(Snapshot::new(document))),
                _ => StrokeInk::Colour(tool.colour),
            },
            dabs: Vec::new(),
            mirrored: Vec::new(),
        }
    }

    /// Paints on this side of the model only.
    pub fn without_mirror(self) -> Self {
        Self { mirror: false, ..self }
    }

    /// Whether there are dabs that are not painted yet.
    pub fn is_waiting(&self) -> bool {
        !self.dabs.is_empty()
    }

    /// The pointer went to a place, or off the target.
    pub fn move_to(&mut self, scene: &Scene<'_>, cloning: &mut Cloning, place: Option<Place>, pressure: f32) {
        let last = std::mem::replace(&mut self.last, place.map(|place| place.at));
        let Some(place) = place else { return };
        if matches!(self.ink, StrokeInk::Clone(_)) {
            cloning.line_up(self.target, &place);
        }
        let joined = last.is_some_and(|last| last.distance(place.at) <= place.jump);
        let step = |pressure| (self.step * self.dynamics.size_at(pressure)).max(self.least_step);
        for (centre, pressure) in self.spacing.move_to(place.at, pressure, joined, step) {
            self.add_dab(scene, centre, place.normal, pressure);
        }
    }

    fn add_dab(&mut self, scene: &Scene<'_>, centre: Vec3, normal: Vec3, pressure: f32) {
        let varied = self.dynamics.vary(self.seed, self.count, pressure);
        self.count += 1;
        let radius = self.radius * varied.size;
        let reach = self.tip.reach(radius);
        // on a texture its right and lower side are what they are called
        let axes = |normal| if self.target == Target::Model { upright(normal) } else { [Vec3::X, Vec3::Y] };
        let [right, down] = axes(normal);
        let offset = (right * varied.offset.x + down * varied.offset.y) * self.radius * 2.0;
        let (centre, normal) = match self.target {
            Target::Model if offset != Vec3::ZERO => {
                // the surface may bend away; where it ends there is no dab
                let Some(place) = scene.drop_onto(centre + offset, normal, offset.length()) else { return };
                place
            }
            _ => (centre + offset, normal),
        };
        let [right, down] = axes(normal);
        let (sin, cos) = varied.turn.sin_cos();
        let axes = [right * cos + down * sin, down * cos - right * sin];
        let triangles = match self.target {
            Target::Model => scene.triangles(centre, reach),
            Target::Texture(slot) => vec![2 * slot, 2 * slot + 1],
        };
        let dab = Dab { centre, normal, axes, radius, opacity: varied.opacity, triangles };
        if self.mirror {
            match self.target {
                Target::Model => {
                    let centre = mirrored(centre);
                    let triangles = scene.triangles(centre, reach);
                    let (normal, axes) = (mirrored(normal), axes.map(mirrored));
                    self.mirrored.push(Dab { centre, normal, axes, triangles, ..dab });
                }
                Target::Texture(slot) => self.mirrored.extend(mirrored_from_texture(scene, slot, &dab, reach)),
            }
        }
        self.dabs.push(dab);
    }

    /// Paints the dabs there are. `textures`: the surface for strokes on a texture.
    pub fn paint(&mut self, document: &mut Document, scene: &Scene<'_>, textures: &Surface, cloning: &Cloning) {
        let surface = if self.target == Target::Model { scene.surface } else { textures };
        let (dabs, mirrored_dabs) = (std::mem::take(&mut self.dabs), std::mem::take(&mut self.mirrored));
        let mut add = |here: Ink<'_>, there: Ink<'_>| {
            self.stroke.add(document, surface, &dabs, here);
            self.stroke.add(document, scene.surface, &mirrored_dabs, there);
        };
        let snapshot = match &self.ink {
            StrokeInk::Colour(colour) => return add(Ink::Colour(*colour), Ink::Colour(*colour)),
            StrokeInk::Erase => return add(Ink::Erase, Ink::Erase),
            StrokeInk::Clone(snapshot) => snapshot,
        };
        match cloning.way {
            Some((_, Way::Model(alignment))) => {
                // `side`: from the place on the first side to where it is looked for
                let colour = |place: Vec3, normal: Vec3, guess: &mut usize, side: fn(Vec3) -> Vec3| -> Option<Pixel> {
                    let (from, faces) = (alignment.place(place), alignment.direction(normal));
                    // surfaces that bend in different ways drift apart with the distance
                    let limit = (from.distance(alignment.target()) * 0.5).max(UNLIKE_SIDES);
                    let (slot, texel) = scene.texel_near(side(from), side(faces), limit, guess, |_| true)?;
                    Some(snapshot.colour(slot, texel))
                };
                let here: &Source<'_> = &|place, normal, guess| colour(place, normal, guess, |same| same);
                let there: &Source<'_> =
                    &|place, normal, guess| colour(mirrored(place), mirrored(normal), guess, mirrored);
                add(Ink::Copy(here), Ink::Copy(there));
            }
            Some((Target::Texture(painted), Way::Texture { slot, offset })) => {
                let [width, height] = scene.model.slots[slot].size;
                let size = Vec2::new(width as f32, height as f32);
                let colour = |texel: Vec2| {
                    let from = texel + offset;
                    let is_inside = from.cmpge(Vec2::ZERO).all() && from.cmplt(size).all();
                    is_inside.then(|| snapshot.colour(slot, from))
                };
                let here: &Source<'_> = &|place, _, _| colour(place.truncate());
                let there: &Source<'_> = &|place, normal, guess| {
                    let found = scene.texel_near(mirrored(place), mirrored(normal), UNLIKE_SIDES, guess, |_| true);
                    let (_, texel) = found.filter(|(slot, _)| *slot == painted)?;
                    colour(texel)
                };
                add(Ink::Copy(here), Ink::Copy(there));
            }
            _ => {} // the stroke has not reached the target yet, so there are no dabs
        }
    }

    pub fn finish(self, document: &mut Document) {
        self.stroke.finish(document);
    }
}

/// The dabs on the other side of the model for a dab on a slot's texture: one for each UV island it touches, which stays
/// on that island's counterpart.
fn mirrored_from_texture(scene: &Scene<'_>, slot: usize, dab: &Dab, reach: f32) -> Vec<Dab> {
    let texel = dab.centre.truncate();
    let counterpart = |lifted: paint_core::Lifted| {
        let (nearest, normal) = (mirrored(lifted.nearest), mirrored(lifted.normal));
        let mut triangle = 0;
        let (other_slot, other_texel) = scene.texel_near(nearest, normal, UNLIKE_SIDES, &mut triangle, |_| true)?;
        if other_slot == slot && other_texel.distance(texel) < 1.0 {
            return None; // both sides share this place on the texture, so it is painted already
        }
        let island = scene.surface.island(scene.numbers[triangle]?);
        let centre = mirrored(lifted.centre);
        let mut triangles = scene.triangles(centre, reach * lifted.texel);
        triangles.retain(|&number| scene.surface.island(number) == island);
        let [right, down] = lifted.steps;
        let axes = dab.axes.map(|axis| mirrored((right * axis.x + down * axis.y).normalize()));
        Some(Dab { centre, normal, axes, radius: dab.radius * lifted.texel, opacity: dab.opacity, triangles })
    };
    let lifted = scene.surface.lift(slot, texel, reach, |number| scene.shows(number));
    lifted.into_iter().filter_map(counterpart).collect()
}

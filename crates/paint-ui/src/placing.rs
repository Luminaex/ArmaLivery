//! Texts and pictures on a layer of their own: the box around them, and from what they are to the pixels of the layer.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use glam::{Mat3, Vec2, Vec2Swizzles, Vec3};
use paint_core::{
    Alignment, Content, Document, Image, Layer, Lie, Picture, PictureMask, Placed, Rendered, Selection, Surface, Text,
    Typesetting, render, render_again, selected_on,
};

use crate::canvas::{Kind, Place, Target};
use crate::lettering::Fonts;
use crate::model::Model;
use crate::strokes::Scene;
use crate::transforming::Held;

/// Metres; the height of a capital letter or of a whole picture.
pub const SIZES: std::ops::RangeInclusive<f32> = 0.005..=10.0;
/// It reaches this far before and behind the plane of its box, in metres or as a share of its diagonal, whichever is more.
const DEPTH: (f32, f32) = (0.05, 0.25);
/// Letters are drawn with this many pixels for a texel, at least, so that they stay sharp however they are turned.
const PIXELS_PER_TEXEL: f32 = 2.0;
/// Characters of a text that name its layer.
const NAME: usize = 24;

/// The settings of the text and the picture tool: what is placed next.
pub struct PlacingSettings {
    pub text: Text,
    pub text_size: f32,
    pub picture: Option<Picture>,
    pub picture_size: f32,
    pub both_sides: bool,
    pub fonts: Fonts,
}

impl Default for PlacingSettings {
    fn default() -> Self {
        let text = "Text".into();
        Self {
            text: Text {
                text,
                font: "Arial".into(),
                bold: true,
                italic: false,
                colour: [255; 3],
                typesetting: Typesetting::default(),
            },
            text_size: 0.15,
            picture: None,
            picture_size: 0.4,
            both_sides: false,
            fonts: Fonts::default(),
        }
    }
}

impl PlacingSettings {
    /// What a click places, and its size in metres.
    pub fn next(&self, kind: Kind) -> Result<(Content, f32)> {
        if kind == Kind::Picture {
            let picture = self.picture.clone().context("Choose a picture first, with the button above")?;
            return Ok((Content::Picture(picture), self.picture_size));
        }
        ensure!(!self.text.text.trim().is_empty(), "Write the text first, in the field above");
        Ok((Content::Text(self.text.clone()), self.text_size))
    }
}

/// The name for a layer with this on it.
pub fn name_of(content: &Content) -> String {
    let name = match content {
        Content::Text(text) => text.text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("Text"),
        Content::Picture(picture) => &picture.name,
    };
    name.chars().take(NAME).collect()
}

/// Metres. What the way along the surface gets this close to lies on one sheet, also round an edge.
const REACHED: f32 = 0.02;
/// What faces much the same way (cosine of the angle) does too, even if something is between.
const BESIDE: f32 = 0.7;
/// On the way along the surface one looks this often how it bends.
const STEPS: usize = 8;
/// Tries until the way to a place along the surface is found.
const TRIES: usize = 8;

/// Several that are chosen together, as they lay to each other at first and as they were put last. However often they are
/// moved, it is always reckoned from the first, so that nothing adds up.
#[derive(Default)]
pub struct Arrangement {
    first: Vec<(usize, PlacedBox)>,
    last: Vec<(usize, PlacedBox)>,
}

/// One that goes along with another, as if both were on one sheet that is laid onto the surface.
pub struct Follower {
    item: PlacedBox,
    leader: Lie,
    way: Way,
}

enum Way {
    /// On another target: it stays, and only turns and changes its size.
    None,
    /// Flat on the same texture, or on another side of the model.
    Straight,
    /// So far to the right and down along the surface, seen from the leader, and turned by so much there. `rest`: what
    /// is missing then, as over a gap.
    Along { offset: Vec2, turn: f32, rest: Vec3 },
}

/// The box around something placed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedBox {
    pub lie: Lie,
    /// Width and height, in multiples of the size.
    extent: Vec2,
    /// The first place of one that leads others. It turns as little as paint does when it is moved from there.
    first: Option<Lie>,
}

impl PlacedBox {
    pub fn of(object: &Placed) -> Self {
        let extent = object.lie.sides_of(object.extent) / object.lie.size;
        Self { lie: object.lie, extent, first: None }
    }

    /// The same on another target, as large as before. It still has to be moved there.
    pub fn on(&self, model: &Model, target: Target) -> Result<Self> {
        if self.target() == target {
            return Ok(*self);
        }
        let density = |slot: Option<usize>| match slot {
            None => Ok(1.0),
            Some(slot) => model.slots[slot].density.context("No part of the model uses this texture"),
        };
        let slot = if let Target::Texture(slot) = target { Some(slot) } else { None };
        let size = self.lie.size / density(self.lie.slot)? * density(slot)?;
        let facing = if slot.is_some() { Vec3::Z } else { self.lie.facing };
        Ok(Self { lie: Lie { slot, size, facing, ..self.lie }, ..*self })
    }

    /// How far it reaches before and behind its plane.
    pub fn depth(&self) -> f32 {
        DEPTH.0.max(self.extent.length() * self.lie.size * DEPTH.1)
    }

    /// As it is on that side of the model where a place lies in it.
    pub fn on_side_of(&self, target: Target, place: &Place) -> Option<Self> {
        let sides = self.lie.sides().into_iter().map(|lie| Self { lie: Lie { both_sides: false, ..lie }, ..*self });
        let side = sides.into_iter().find(|side| side.covers(target, place))?;
        Some(Self { lie: Lie { both_sides: self.lie.both_sides, ..side.lie }, ..side })
    }

    /// Whether a place on a target lies in the box, or in the one on the other side.
    pub fn covers(&self, target: Target, place: &Place) -> bool {
        let is_within = |lie: Lie| {
            let within = lie.axes().transpose() * (place.at - lie.centre);
            let is_in_box = within.truncate().abs().cmple(self.extent * lie.size / 2.0).all();
            is_in_box && within.z.abs() <= self.depth() && place.normal.dot(lie.facing) > 0.0
        };
        self.target() == target && self.lie.sides().into_iter().any(is_within)
    }

    /// Where it goes when paint takes it along. `linear`: how ways change there. `about`: the middle of the paint.
    pub fn carried(&self, scene: &Scene<'_>, slot: Option<usize>, centre: Vec3, linear: Mat3, about: Vec3) -> Self {
        let determinant = linear.determinant();
        let axes = linear * self.lie.axes();
        let mut out = self.resized(Vec2::new(axes.x_axis.length(), axes.y_axis.length()), Vec2::ZERO);
        out.lie = Lie { slot, centre, facing: axes.z_axis.normalize(), ..out.lie };
        // flipped paint is turned the other way round, which left and right show
        out.lie.flips[0] ^= determinant < 0.0;
        out.lie.turn = turn_of(&out.lie, axes.x_axis * determinant.signum());
        out.dropped(scene, about)
    }

    /// Down on the surface, if it is on the model. `about`: the middle of what it was moved with.
    fn dropped(mut self, scene: &Scene<'_>, about: Vec3) -> Self {
        let reach = self.extent.length() * self.lie.size + self.lie.centre.distance(about) / 2.0;
        if self.lie.slot.is_none()
            && let Some((place, normal)) = scene.drop_onto(self.lie.centre, self.lie.facing, reach)
        {
            let facing = scene.leaning(place, normal, self.breadth() / 3.0);
            (self.lie.centre, self.lie.turn, self.lie.facing) = (place, turn_on(&self.lie, facing), facing);
        }
        self
    }
}

impl Arrangement {
    /// Those that go along when the one on the layer `leader` is changed, with their layers. `all`: where all of them lie
    /// now.
    pub fn followers(
        &mut self,
        scene: &Scene<'_>,
        leader: usize,
        mut all: Vec<(usize, PlacedBox)>,
    ) -> Vec<(usize, Follower)> {
        let of = |all: &[(usize, PlacedBox)]| all.iter().find(|(layer, _)| *layer == leader).map(|(_, item)| item.lie);
        let Some(lie) = of(&all) else { return Vec::new() };
        if self.last != all {
            for (_, item) in all.iter_mut().filter(|(layer, _)| *layer != leader) {
                // of what is on both sides, the one next to the leader goes with it
                let sides = item.lie.sides().into_iter();
                let next = sides.max_by(|a, b| a.facing.dot(lie.facing).total_cmp(&b.facing.dot(lie.facing)));
                item.lie = next.unwrap_or(item.lie);
            }
            *self = Self { first: all.clone(), last: all };
        }
        let Some(lie) = of(&self.first) else { return Vec::new() };
        let others = self.first.iter().filter(|(layer, _)| *layer != leader);
        others.map(|&(layer, item)| (layer, Follower::new(scene, item, lie))).collect()
    }

    /// The one on a layer that others go along with, as it is moved then.
    pub fn leading(&self, layer: usize, item: PlacedBox) -> PlacedBox {
        let first = self.first.iter().find(|(other, _)| *other == layer);
        PlacedBox { first: first.map(|(_, first)| first.lie), ..item }
    }

    /// Where they were put.
    pub fn put(&mut self, all: impl IntoIterator<Item = (usize, Lie)>) {
        for (layer, lie) in all {
            let is_it = |(other, _): &&mut (usize, PlacedBox)| *other == layer;
            let (Some(first), Some(last)) = (self.first.iter_mut().find(is_it), self.last.iter_mut().find(is_it))
            else {
                continue;
            };
            last.1.lie = lie;
            // what has nothing to do with the place is as it was changed last
            (first.1.lie.flips, first.1.lie.both_sides) = (lie.flips, lie.both_sides);
        }
    }
}

impl Follower {
    fn new(scene: &Scene<'_>, item: PlacedBox, leader: Lie) -> Self {
        let way = if item.lie.slot != leader.slot {
            Way::None
        } else if item.lie.slot.is_some() || item.lie.facing.dot(leader.facing) <= 0.0 {
            Way::Straight
        } else {
            let away = item.lie.centre - leader.centre;
            let mut offset = (leader.axes().transpose() * away).truncate().normalize_or_zero() * away.length();
            let mut tries = 0;
            loop {
                let (at, axes) = walk(scene, &leader, offset, item.breadth());
                let rest = axes.transpose() * (item.lie.centre - at);
                tries += 1;
                if tries == TRIES || rest.truncate().length() < 1e-5 {
                    let right = axes.transpose() * item.lie.axes().x_axis;
                    let is_on_it = rest.length() < REACHED || item.lie.facing.dot(leader.facing) > BESIDE;
                    let along = Way::Along { offset, turn: right.y.atan2(right.x), rest };
                    break if is_on_it { along } else { Way::Straight };
                }
                offset += rest.truncate();
            }
        };
        Self { item, leader, way }
    }

    /// Where it goes when the leader goes to another place.
    pub fn follow(&self, scene: &Scene<'_>, to: &Lie) -> PlacedBox {
        let Self { item, leader, way } = self;
        let is_same =
            (leader.centre, leader.facing, leader.turn, leader.size) == (to.centre, to.facing, to.turn, to.size);
        if is_same {
            return *item;
        }
        let scale = to.size / leader.size;
        let mut out = item.scaled(scale);
        if let Way::Along { offset, turn, rest } = *way {
            let (at, axes) = walk(scene, to, offset * scale, out.breadth());
            (out.lie.centre, out.lie.facing) = (at + axes * rest * scale, axes.z_axis);
            out.lie.turn = turn_of(&out.lie, axes * Vec2::from_angle(turn).extend(0.0));
            return out;
        }
        // seen from the other side of the model it turns the other way
        let is_opposite = item.lie.slot == leader.slot && item.lie.facing.dot(leader.facing) < 0.0;
        let turned = to.turn - leader.turn;
        let turn = item.lie.turn + if is_opposite { -turned } else { turned };
        out = out.turned(turn - (turn / TAU).round() * TAU);
        if let Way::None = way {
            return out;
        }
        let end = Lie { turn: to.turn, ..*leader };
        let around = end.axes() * leader.axes().transpose();
        out.lie.centre = to.centre + around * (item.lie.centre - leader.centre) * scale;
        if item.lie.slot.is_none() {
            out.lie.facing = (around * item.lie.facing).normalize();
        }
        out.dropped(scene, to.centre)
    }
}

/// Goes along the surface, so far to the right and down as something reads that lies there, and says where one is then and
/// what is right, down and out there. `breadth`: of what goes there.
fn walk(scene: &Scene<'_>, from: &Lie, offset: Vec2, breadth: f32) -> (Vec3, Mat3) {
    // a large sheet is stiff: it does not follow every edge that it lies on
    let radius = offset.length().max(breadth) / 3.0;
    let mut at = from.centre;
    let mut axes = faced(from.axes(), scene.leaning(at, from.facing, radius));
    let step = offset / STEPS as f32;
    let reach = step.length().max(breadth / 3.0);
    for _ in 0..STEPS {
        at += axes * step.extend(0.0);
        // over a gap or a window it goes straight on
        if let Some((place, _)) = scene.drop_onto(at, axes.z_axis, reach) {
            axes = faced(axes, scene.leaning(place, axes.z_axis, radius));
            at = place;
        }
    }
    (at, faced(axes, scene.leaning(at, axes.z_axis, breadth / 3.0)))
}

/// What is right, down and out after something was moved to where the surface faces another way: on walls it stays as
/// upright as it was, and otherwise it turns as little as it can.
fn faced(axes: Mat3, facing: Vec3) -> Mat3 {
    let turn = Alignment::new((Vec3::ZERO, axes.z_axis), (Vec3::ZERO, facing)).turn();
    let axes = turn * axes;
    Mat3::from_cols(axes.x_axis, axes.y_axis, facing)
}

/// How far something is turned then.
fn turn_on(from: &Lie, facing: Vec3) -> f32 {
    turn_of(&Lie { facing, ..*from }, faced(from.axes(), facing).x_axis)
}

/// How far something is turned that reads in a direction.
fn turn_of(lie: &Lie, right: Vec3) -> f32 {
    let upright = Lie { turn: 0.0, ..*lie }.axes();
    right.dot(upright.y_axis).atan2(right.dot(upright.x_axis))
}

impl Held for PlacedBox {
    fn target(&self) -> Target {
        self.lie.slot.map_or(Target::Model, Target::Texture)
    }

    fn middle(&self) -> (Vec3, Vec3) {
        (self.lie.centre, self.lie.facing)
    }

    fn breadth(&self) -> f32 {
        self.extent.min_element() * self.lie.size
    }

    fn about_middle(&self) -> Self {
        *self
    }

    /// It stays upright, or as far from it as it is turned.
    fn moved(&self, scene: &Scene<'_>, (grabbed, _): (Vec3, Vec3), (to, facing): (Vec3, Vec3)) -> Self {
        let beside = self.lie.axes().transpose() * (self.lie.centre - grabbed);
        let turn = self.first.map_or(0.0, |first| turn_on(&first, facing) - turn_on(&first, self.lie.facing));
        let turn = self.lie.turn + turn;
        let mut lie = Lie { facing, turn: turn - (turn / TAU).round() * TAU, ..self.lie };
        lie.centre = to + lie.axes() * beside.with_z(0.0);
        if self.target() == Target::Model && beside.truncate() != Vec2::ZERO {
            // the surface bends away from the plane that was grabbed
            let reach = self.extent.length() * self.lie.size;
            lie.centre = scene.drop_onto(lie.centre, facing, reach).map_or(lie.centre, |(place, _)| place);
        }
        Self { lie, ..*self }
    }

    fn turn(&self) -> f32 {
        self.lie.turn
    }

    fn turned(&self, turn: f32) -> Self {
        Self { lie: Lie { turn, ..self.lie }, ..*self }
    }

    fn resized(&self, factor: Vec2, anchor: Vec2) -> Self {
        let size = self.lie.size * factor.y;
        let size = if self.lie.slot.is_some() { size.max(1.0) } else { size.clamp(*SIZES.start(), *SIZES.end()) };
        // the width changes by as much as was asked, whatever the height may be
        let stretch = (self.lie.stretch * factor.x * self.lie.size / size).clamp(0.02, 50.0);
        let extent = self.extent * Vec2::new(stretch / self.lie.stretch, 1.0);
        let shift = anchor * (self.extent * self.lie.size - extent * size) / 2.0;
        let centre = self.lie.centre + self.lie.axes() * shift.extend(0.0);
        Self { lie: Lie { size, stretch, centre, ..self.lie }, extent, ..*self }
    }

    fn settled(self, scene: &Scene<'_>) -> Self {
        self.dropped(scene, self.lie.centre)
    }

    fn corners(&self) -> [Vec3; 4] {
        let axes = self.lie.axes();
        let half = self.extent * self.lie.size / 2.0;
        let corner = |x: f32, y: f32| self.lie.centre + axes * Vec3::new(x * half.x, y * half.y, 0.0);
        [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)]
    }

    fn shifted(&self, way: Vec3) -> Self {
        Self { lie: Lie { centre: self.lie.centre + way, ..self.lie }, ..*self }
    }
}

/// How something lies that is as large as fits into an upright rectangle of its texture, in its own proportions. What leans
/// turns to the nearest quarter turn.
pub fn filling(object: &Placed, [min, max]: [Vec2; 2]) -> Lie {
    let quarters = (object.lie.turn / FRAC_PI_2).round();
    let sides = if quarters as i32 % 2 == 0 { max - min } else { (max - min).yx() };
    let size = (sides / object.extent).min_element();
    Lie { centre: min.midpoint(max).extend(0.0), turn: quarters * FRAC_PI_2, size, stretch: 1.0, ..object.lie }
}

/// What another text or picture, that is chosen together with one, becomes when that one changes from `old` to `new`. Its
/// words or its picture stay. `lie`: where it goes.
pub fn changed_with(other: &Placed, lie: Lie, old: &Placed, new: &Placed) -> Placed {
    let mut out = Placed { lie, ..other.clone() };
    for side in 0..2 {
        out.lie.flips[side] ^= old.lie.flips[side] != new.lie.flips[side];
    }
    if old.lie.both_sides != new.lie.both_sides {
        out.lie.both_sides = new.lie.both_sides && out.lie.slot.is_none();
    }
    if let (Content::Text(text), Content::Text(old), Content::Text(new)) =
        (&mut out.content, &old.content, &new.content)
    {
        follow(&mut text.font, &old.font, &new.font);
        follow(&mut text.bold, &old.bold, &new.bold);
        follow(&mut text.italic, &old.italic, &new.italic);
        follow(&mut text.colour, &old.colour, &new.colour);
        let (set, old, new) = (&mut text.typesetting, &old.typesetting, &new.typesetting);
        follow(&mut set.letter_spacing, &old.letter_spacing, &new.letter_spacing);
        follow(&mut set.line_spacing, &old.line_spacing, &new.line_spacing);
        follow(&mut set.slant, &old.slant, &new.slant);
        follow(&mut set.align, &old.align, &new.align);
    }
    out
}

/// Gives something a new value if that is what has changed.
fn follow<T: PartialEq + Clone>(value: &mut T, old: &T, new: &T) {
    if old != new {
        value.clone_from(new);
    }
}

/// Makes the pixels of what is placed, and keeps the images it had last.
#[derive(Default)]
pub struct Placer {
    /// The newest is at the end.
    last: Vec<(Content, f32, Option<Arc<Image>>)>,
}

impl Placer {
    /// Forgets all but this many images.
    pub fn keep(&mut self, count: usize) {
        self.last.drain(..self.last.len().saturating_sub(count));
    }

    /// Also sets the object's extent.
    pub fn render(
        &mut self,
        scene: &Scene<'_>,
        textures: &Surface,
        fonts: &mut Fonts,
        object: &mut Placed,
    ) -> Result<Rendered> {
        let densest = match object.lie.slot {
            Some(_) => 1.0,
            None => scene.model.slots.iter().filter_map(|slot| slot.density).fold(0.0, f32::max),
        };
        // in steps, so that not every change of the size needs another image
        let unit = (object.lie.size * densest * PIXELS_PER_TEXEL).clamp(16.0, 4096.0);
        let unit = 2.0_f32.powf((unit.log2() * 2.0).ceil() / 2.0);
        let is_last = |(content, size, _): &(Content, f32, Option<Arc<Image>>)| {
            *content == object.content && (*size == unit || matches!(content, Content::Picture(_)))
        };
        let image = match self.last.iter().position(is_last) {
            Some(number) => {
                let last = self.last.remove(number);
                self.last.push(last.clone());
                last.2
            }
            None => {
                let image = fonts.image(&object.content, unit)?.map(Arc::new);
                self.last.push((object.content.clone(), unit, image.clone()));
                image
            }
        };
        let Some(image) = image else {
            return Ok(Rendered { tiles: Vec::new(), is_shared: false });
        };
        object.extent = image.extent();
        Ok(laid(scene, textures, object, &image))
    }
}

/// An image where something lies. Its extent must be that of the image.
pub fn laid(scene: &Scene<'_>, textures: &Surface, object: &Placed, image: &Image) -> Rendered {
    if let Some(slot) = object.lie.slot {
        return render(textures, &object.lie, image, 1.0, |_, _| vec![2 * slot, 2 * slot + 1], |_, _, _, _| true);
    }
    let (depth, extent) = (PlacedBox::of(object).depth(), PlacedBox::of(object).extent);
    let triangles = |lie: &Lie, radius| scene.triangles(lie.centre, radius);
    render(scene.surface, &object.lie, image, depth, triangles, is_lit(scene, &object.lie, extent, depth))
}

/// The same for an image of which only the pixels from one corner to another are not those that `layer` shows.
pub fn laid_again(
    scene: &Scene<'_>,
    textures: &Surface,
    object: &Placed,
    image: &Image,
    changed: [Vec2; 2],
    layer: &Layer,
) -> Rendered {
    let lie = &object.lie;
    if let Some(slot) = lie.slot {
        let triangles = |_: &Lie, _| vec![2 * slot, 2 * slot + 1];
        return render_again(textures, lie, image, 1.0, triangles, |_, _, _, _| true, changed, layer);
    }
    let depth = PlacedBox::of(object).depth();
    let triangles = |lie: &Lie, radius| scene.triangles(lie.centre, radius);
    // these are too few to be sorted for them
    let is_lit = |lie: &Lie, place, height, normal| {
        scene.is_reached((place, normal), lie.facing, depth - height, depth + height)
    };
    render_again(scene.surface, lie, image, depth, triangles, is_lit, changed, layer)
}

/// What a selection selects of a picture. `size`: of that, in pixels.
pub fn mask_on(
    scene: &Scene<'_>,
    textures: &Surface,
    object: &Placed,
    size: [u32; 2],
    selection: &Selection,
) -> PictureMask {
    let lie = &object.lie;
    if let Some(mask) = selection.mask_on(lie).filter(|mask| mask.size() == size) {
        return mask.clone();
    }
    if let Some(slot) = lie.slot {
        let triangles = |_: &Lie, _| vec![2 * slot, 2 * slot + 1];
        return selected_on(textures, lie, size, selection, 1.0, triangles, |_, _, _, _| true);
    }
    let (depth, extent) = (PlacedBox::of(object).depth(), PlacedBox::of(object).extent);
    let triangles = |lie: &Lie, radius| scene.triangles(lie.centre, radius);
    selected_on(scene.surface, lie, size, selection, depth, triangles, is_lit(scene, lie, extent, depth))
}

/// Whether what is thrown from so far away gets to a place with this height over the middle.
fn is_lit(scene: &Scene<'_>, lie: &Lie, extent: Vec2, depth: f32) -> impl Fn(&Lie, Vec3, f32, Vec3) -> bool + Sync {
    // with room for the sake of the digits, and for where the rays start
    let radius = (extent * lie.size / 2.0).extend(depth).length() + 0.01;
    let beams = |side: Lie| (side.facing, scene.model.beams(side.facing, side.centre, radius, scene.display));
    let sides: Vec<_> = lie.sides().into_iter().map(beams).collect();
    move |lie, place, height, normal| {
        let (_, beams) = sides.iter().find(|(facing, _)| *facing == lie.facing).expect("one of its sides");
        let towards = |origin| beams.pick(origin);
        scene.is_reached_from((place, normal), lie.facing, depth - height, depth + height, towards)
    }
}

/// The layer with the text or picture that a tool changes: the active one, or else the topmost that is chosen with it.
/// Several that are chosen together are changed with any of the tools. Paint comes first for the transform tool.
pub fn leading(document: &Document, kind: Kind) -> Option<usize> {
    let (layers, chosen) = (document.layers(), document.chosen());
    let is_paint = |&&layer: &&usize| layers[layer].object().is_none() && !layers[layer].is_empty();
    let content = |layer: usize| layers[layer].object().map(|object| &object.content);
    let leading =
        [document.active()].into_iter().chain(chosen.iter().rev().copied()).find(|&l| content(l).is_some())?;
    let is_led = match (kind, content(leading)?) {
        (Kind::Transform, _) => !chosen.iter().any(|layer| is_paint(&layer)),
        (Kind::Text, Content::Text(_)) | (Kind::Picture, Content::Picture(_)) => true,
        (Kind::Text | Kind::Picture, _) => chosen.len() > 1,
        _ => false,
    };
    is_led.then_some(leading)
}

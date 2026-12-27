//! Texts and pictures on a layer of their own: the box around them, and from what they are to the pixels of the layer.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use glam::{Vec2, Vec3};
use paint_core::{Content, Document, Image, Lie, Picture, Placed, Rendered, Surface, Text, render};

use crate::bvh::Ray;
use crate::canvas::{Kind, Target};
use crate::lettering::Fonts;
use crate::selecting::Sight;
use crate::strokes::Scene;
use crate::transforming::{Handles, Held};
use crate::vehicle::Vehicle;

/// Metres; the height of a capital letter or of a whole picture.
pub const SIZES: std::ops::RangeInclusive<f32> = 0.005..=10.0;
/// It reaches this far before and behind the plane of its box, in metres or as a share of its diagonal, whichever is more.
const DEPTH: (f32, f32) = (0.05, 0.25);
/// Metres. What lies this close over a place is not in the way.
const NOT_HIDING: f32 = 0.002;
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
    /// The next click places another one, even if the chosen layer has one.
    pub another: bool,
    pub fonts: Fonts,
}

impl Default for PlacingSettings {
    fn default() -> Self {
        let text = "Text".into();
        Self {
            text: Text { text, font: "Arial".into(), bold: true, italic: false, colour: [255; 3] },
            text_size: 0.15,
            picture: None,
            picture_size: 0.4,
            both_sides: false,
            another: false,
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

/// The box around something placed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedBox {
    pub lie: Lie,
    /// As in [`Placed`].
    extent: Vec2,
}

impl PlacedBox {
    pub fn of(object: &Placed) -> Self {
        Self { lie: object.lie, extent: object.extent }
    }

    /// The same on another target, as large as before. It still has to be moved there.
    pub fn on(&self, vehicle: &Vehicle, target: Target) -> Result<Self> {
        if self.target() == target {
            return Ok(*self);
        }
        let density = |slot: Option<usize>| match slot {
            None => Ok(1.0),
            Some(slot) => vehicle.slots[slot].density.context("No part of the model uses this texture"),
        };
        let slot = if let Target::Texture(slot) = target { Some(slot) } else { None };
        let size = self.lie.size / density(self.lie.slot)? * density(slot)?;
        let facing = if slot.is_some() { Vec3::Z } else { self.lie.facing };
        Ok(Self { lie: Lie { slot, size, facing, ..self.lie }, ..*self })
    }

    pub fn handles(&self, sight: &Sight<'_>) -> Option<Handles> {
        let axes = self.lie.axes();
        let half = self.extent * self.lie.size / 2.0;
        let corner = |x: f32, y: f32| self.lie.centre + axes * Vec3::new(x * half.x, y * half.y, 0.0);
        Handles::new(sight, [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)])
    }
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
        let mut lie = Lie { facing, ..self.lie };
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

    fn scaled(&self, factor: f32) -> Self {
        let size = self.lie.size * factor;
        let size = if self.lie.slot.is_some() { size.max(1.0) } else { size.clamp(*SIZES.start(), *SIZES.end()) };
        Self { lie: Lie { size, ..self.lie }, ..*self }
    }
}

/// Makes the pixels of what is placed, and keeps the image it had last.
#[derive(Default)]
pub struct Placer {
    last: Option<(Content, f32, Option<Arc<Image>>)>,
}

impl Placer {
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
            None => scene.vehicle.slots.iter().filter_map(|slot| slot.density).fold(0.0, f32::max),
        };
        // in steps, so that not every change of the size needs another image
        let unit = (object.lie.size * densest * PIXELS_PER_TEXEL).clamp(16.0, 4096.0);
        let unit = 2.0_f32.powf((unit.log2() * 2.0).ceil() / 2.0);
        let is_last = |(content, size, _): &(Content, f32, Option<Arc<Image>>)| {
            *content == object.content && (*size == unit || matches!(content, Content::Picture(_)))
        };
        let image = match &self.last {
            Some(last) if is_last(last) => last.2.clone(),
            _ => {
                let image = fonts.image(&object.content, unit)?.map(Arc::new);
                self.last = Some((object.content.clone(), unit, image.clone()));
                image
            }
        };
        let Some(image) = image else {
            return Ok(Rendered { tiles: Vec::new(), is_shared: false });
        };
        object.extent = image.extent();
        if let Some(slot) = object.lie.slot {
            return Ok(render(textures, &object.lie, &image, 1.0, |_, _| vec![2 * slot, 2 * slot + 1], |_, _, _| true));
        }
        let depth = DEPTH.0.max(object.extent.length() * object.lie.size * DEPTH.1);
        let is_lit = |lie: &Lie, place: Vec3, height: f32| {
            let ray = Ray { origin: place + lie.facing * NOT_HIDING, direction: lie.facing };
            let hit = scene.vehicle.pick(ray, scene.display);
            hit.is_none_or(|hit| hit.distance > depth - height)
        };
        let triangles = |lie: &Lie, radius| scene.triangles(lie.centre, radius);
        Ok(render(scene.surface, &object.lie, &image, depth, triangles, is_lit))
    }
}

/// The text or picture of the chosen layer, if a tool changes it.
pub fn edited<'a>(document: &'a Document, kind: Kind, settings: &PlacingSettings) -> Option<&'a Arc<Placed>> {
    let object = document.layers()[document.active()].object()?;
    let is_edited = match (kind, &object.content) {
        (Kind::Transform, _) => true,
        (Kind::Text, Content::Text(_)) | (Kind::Picture, Content::Picture(_)) => !settings.another,
        _ => false,
    };
    is_edited.then_some(object)
}

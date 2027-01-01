//! The select tool: from an outline or a click on a view to a selection, and the marks that show it.

use std::sync::Arc;

use anyhow::{Result, ensure};
use glam::{Mat4, Vec2, Vec3};
use paint_core::{Combine, Document, Outline, Reach, Selection, Surface};
use rayon::prelude::*;

use crate::bvh::Ray;
use crate::gpu::{Gpu, Material};
use crate::model::{Model, Worn};
use crate::strokes::Scene;

/// Over what is selected, while the select tool is in hand: sRGB and alpha. The edge is always marked.
const TINT: [f32; 4] = [0.25, 0.6, 1.0, 0.22];
/// Metres. What lies this close in front of a place does not hide it.
const NOT_HIDING: f32 = 0.002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Rectangle,
    Lasso,
    Island,
    Triangle,
    Colour,
}

impl Shape {
    /// Whether it is drawn on the view, and not chosen with a click.
    pub fn is_drawn(self) -> bool {
        matches!(self, Self::Rectangle | Self::Lasso)
    }
}

pub struct SelectSettings {
    pub shape: Shape,
    pub combine: Combine,
    /// How different a colour may be from the one that is clicked, 0 to 1.
    pub tolerance: f32,
    /// Similar colours on the whole model count, not only what hangs together with the place that is clicked.
    pub everywhere: bool,
}

impl Default for SelectSettings {
    fn default() -> Self {
        Self { shape: Shape::Rectangle, combine: Combine::Replace, tolerance: 0.1, everywhere: false }
    }
}

/// How a view shows its target.
pub struct Sight<'a> {
    /// From places on the target to the view, as the graphics card has it.
    pub projection: Mat4,
    /// Half of the view's size, in points.
    pub half: Vec2,
    /// Where the viewer is; `None` for a texture.
    pub eye: Option<Vec3>,
    /// In front of the model, maybe.
    pub worn: Option<&'a Worn>,
    /// Turns only go in steps.
    pub snap: bool,
    /// Alt: what is resized keeps its middle.
    pub is_centred: bool,
    /// Nothing catches where it is straight.
    pub is_free: bool,
}

impl Sight<'_> {
    /// Where a place is seen, in points right and down from the view's middle; `None` when it is behind the viewer.
    pub fn at(&self, place: Vec3) -> Option<Vec2> {
        let clip = self.projection * place.extend(1.0);
        (clip.w > 0.0).then(|| Vec2::new(clip.x, -clip.y) / clip.w * self.half)
    }

    /// Whether nothing of the model or on it hides a place on one of the surface's triangles.
    fn shows(&self, scene: &Scene<'_>, triangle: usize, place: Vec3) -> bool {
        let Some(eye) = self.eye else { return true };
        let ray = Ray { origin: eye, direction: place - eye };
        let near = 1.0 - NOT_HIDING / ray.direction.length();
        if self.worn.is_some_and(|worn| worn.covers(ray, near)) {
            return false;
        }
        let Some(hit) = scene.model.pick(ray, scene.display) else { return true };
        let normal = scene.surface.normal(triangle);
        // the back of a sheet is seen where it has no other side of its own
        let is_side_seen = normal.dot(ray.direction) < 0.0 || scene.model.mesh.normal(hit.triangle).dot(normal) > 0.0;
        hit.distance >= near && is_side_seen
    }
}

/// What an outline encloses. `points`: on the view, as from [`Sight::at`]. `slot`: the texture that the view shows, or `None`
/// for the model.
pub fn outlined(
    scene: &Scene<'_>,
    textures: &Surface,
    sight: &Sight<'_>,
    slot: Option<usize>,
    points: &[Vec2],
) -> Option<Selection> {
    let outline = Outline::new(points)?;
    let seen_at = |place| sight.at(place);
    match slot {
        Some(slot) => Selection::outlined(textures, &[2 * slot, 2 * slot + 1], &outline, seen_at, |_, _| true),
        None => {
            let shown: Vec<_> =
                (0..scene.mesh_numbers.len()).into_par_iter().filter(|&number| scene.shows(number)).collect();
            let is_seen = |triangle, place| sight.shows(scene, triangle, place);
            Selection::outlined(scene.surface, &shown, &outline, seen_at, is_seen)
        }
    }
}

/// What a click selects. `triangles`: those of the surface at the place, `texel`: the slot and the pixel there.
pub fn clicked(
    scene: &Scene<'_>,
    document: &Document,
    settings: &SelectSettings,
    triangles: &[usize],
    texel: (usize, [u32; 2]),
) -> Result<Option<Selection>> {
    let (surface, shown) = (scene.surface, |number| scene.shows(number));
    if settings.shape == Shape::Colour && settings.everywhere {
        return Ok(Selection::similar_everywhere(document, surface, texel, settings.tolerance, shown));
    }
    let reach = if settings.shape == Shape::Colour { Reach::Similar(settings.tolerance) } else { Reach::Island };
    let selection = Selection::around(document, surface, triangles, texel.1, shown, reach);
    ensure!(selection.is_some(), "This part is smaller than a pixel of its texture; select its island instead");
    Ok(selection)
}

/// Shows a selection in the views.
pub struct SelectionMarks {
    pub selection: Arc<Selection>,
    /// One per slot, only with the edge and also tinted; `None` where nothing is selected.
    slots: Vec<Option<[Material; 2]>>,
}

impl SelectionMarks {
    pub fn new(gpu: &Gpu, model: &Model, selection: &Arc<Selection>) -> Self {
        let slot = |slot| {
            selection.is_on(slot).then(|| {
                let mask = gpu.mask(&selection.levels(slot));
                let [r, g, b, _] = TINT;
                [[r, g, b, 0.0], TINT].map(|colour| gpu.material(Some(&mask), colour, 0.0))
            })
        };
        Self { selection: selection.clone(), slots: (0..model.slots.len()).map(slot).collect() }
    }

    /// `tinted`: not only the edge.
    pub fn material(&self, slot: usize, tinted: bool) -> Option<&Material> {
        self.slots[slot].as_ref().map(|materials| &materials[usize::from(tinted)])
    }
}

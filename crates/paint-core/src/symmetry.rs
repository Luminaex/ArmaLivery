//! Painting both sides of the model at once. The mirror is the plane x = 0, the middle of every model.

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::surface::Surface;

/// A place or direction on the other side.
pub fn mirrored(place: Vec3) -> Vec3 {
    Vec3::new(-place.x, place.y, place.z)
}

/// Where a dab on a slot's texture is on the model.
#[derive(Debug, Clone, Copy)]
pub struct Lifted {
    /// The dab's centre, in the plane of the nearest triangle: beside the surface when the dab only touches it.
    pub centre: Vec3,
    /// The nearest point of the surface.
    pub nearest: Vec3,
    pub normal: Vec3,
    /// What one texel to the right and one down are on the surface.
    pub steps: [Vec3; 2],
    /// Side of a texel on the surface.
    pub texel: f32,
}

impl Surface {
    /// The UV island that a triangle belongs to; the number means nothing else.
    pub fn island(&self, triangle: usize) -> usize {
        self.triangles[triangle].island
    }

    /// The parts of the model under a dab on a slot's texture, once for each UV island within `reach` texels.
    pub fn lift(&self, slot: usize, centre: Vec2, reach: f32, shown: impl Fn(usize) -> bool + Sync) -> Vec<Lifted> {
        let size = Vec2::new(self.sizes[slot][0] as f32, self.sizes[slot][1] as f32);
        let near = self.triangles.par_iter().enumerate().filter(|(_, triangle)| triangle.slot == slot);
        let near = near.filter_map(|(number, triangle)| {
            let steps = triangle.steps?;
            let (min, max) = triangle.bounds();
            let (min, max) = (Vec2::from(min) - reach, Vec2::from(max) + reach);
            // the triangle may lie on a repeat of the texture
            let (first, last) = (((min - centre) / size).ceil(), ((max - centre) / size).floor());
            let repeats = (first.y as i32..=last.y as i32)
                .flat_map(|y| (first.x as i32..=last.x as i32).map(move |x| Vec2::new(x as f32, y as f32)));
            let places = repeats.map(|repeat| centre + repeat * size).map(|at| (triangle.nearest(at), at));
            let ((distance, nearest), at) = places.min_by(|a, b| a.0.0.total_cmp(&b.0.0))?;
            let from_corner = at - triangle.at[0];
            let centre = triangle.corners[0] + steps[0] * from_corner.x + steps[1] * from_corner.y;
            // inside, `nearest` is a point of the triangle's side
            let nearest = if distance == 0.0 { centre } else { nearest };
            let lifted = Lifted { centre, nearest, normal: triangle.normal, steps, texel: triangle.texel };
            (distance < reach && shown(number)).then_some((triangle.island, distance, number, lifted))
        });
        let mut near: Vec<_> = near.collect();
        near.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
        near.dedup_by_key(|(island, ..)| *island);
        near.into_iter().map(|(.., lifted)| lifted).collect()
    }
}

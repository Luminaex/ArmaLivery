//! Finds the texels that several parts of the model show, such as both sleeves of a uniform: paint on one is on all.

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::surface::{Prepared, Surface};

/// Metres. Parts that are closer show the paint in the same place, as the two sides of a sheet do.
const APART: f32 = 0.02;
/// Texels. A texel's middle on the edge between two triangles is not under both.
const INSIDE: f32 = 0.02;
/// Rows that are searched at a time.
const BAND: usize = 64;

impl Surface {
    /// Whether each texel of a slot's texture is on more than one part, row by row. `step`: only every so many texels in
    /// both directions are looked at; it divides both sides of the texture.
    pub fn shared(&self, slot: usize, step: u32) -> Vec<bool> {
        let [width, height] = self.sizes[slot].map(|side| (side / step) as usize);
        let triangles: Vec<&Prepared> = self.triangles.iter().filter(|triangle| triangle.slot == slot).collect();
        let mut out = vec![false; width * height];
        out.par_chunks_mut(width * BAND).enumerate().for_each(|(band, shared)| {
            let rows = shared.len() / width;
            let mut first = vec![Vec3::NAN; shared.len()];
            for triangle in &triangles {
                let Some([right, down]) = triangle.steps else { continue };
                let (min, max) = triangle.bounds();
                let samples = |axis: usize| {
                    let sample = |texel: f32| (texel / step as f32 - 0.5).ceil() as usize;
                    sample(min[axis])..sample(max[axis])
                };
                let edges = triangle.edges();
                let first_row = band * BAND;
                for y in samples(1).filter(|y| (first_row..first_row + rows).contains(&(y % height))) {
                    for x in samples(0) {
                        let at = (Vec2::new(x as f32, y as f32) + 0.5) * step as f32;
                        if edges.iter().any(|[per_x, per_y, constant]| per_x * at.x + per_y * at.y + constant < INSIDE)
                        {
                            continue;
                        }
                        let from_corner = at - triangle.at[0];
                        let position = triangle.corners[0] + right * from_corner.x + down * from_corner.y;
                        let index = (y % height - first_row) * width + x % width;
                        if first[index].is_nan() {
                            first[index] = position;
                        } else if first[index].distance(position) > APART {
                            shared[index] = true;
                        }
                    }
                }
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Triangle;

    /// A square of a quarter of a 64 x 32 texture's sides; `at`: its left end on the model.
    fn square([left, top]: [f32; 2], at: f32) -> [Triangle; 2] {
        let corner = |x: f32, y: f32| (Vec2::new(left + x / 4.0, top + y / 4.0), Vec3::new(at + x, y, 0.0));
        let [a, b, c, d] = [corner(0.0, 0.0), corner(1.0, 0.0), corner(1.0, 1.0), corner(0.0, 1.0)];
        [[a, b, c], [a, c, d]].map(|corners| Triangle {
            slot: 0,
            uvs: corners.map(|(uv, _)| uv),
            corners: corners.map(|(_, position)| position),
        })
    }

    #[test]
    fn only_what_several_places_show_is_shared() {
        // two sleeves half over each other on the texture, one of them a repeat away, and the lining of the first
        let squares = [square([0.0, 0.0], 0.0), square([1.125, -1.0], 5.0), square([0.0, 0.0], 0.01)];
        let surface = Surface::new(&[[64, 32]], squares.into_iter().flatten().collect());
        for step in [1, 2] {
            let width = 64 / step as usize;
            let shared = surface.shared(0, step);
            assert_eq!(shared.len(), width * width / 2);
            for (index, is_shared) in shared.into_iter().enumerate() {
                let [x, y] = [index % width, index / width].map(|sample| sample * step as usize);
                assert_eq!(is_shared, (8..16).contains(&x) && y < 8, "{x}, {y}");
            }
        }
    }
}

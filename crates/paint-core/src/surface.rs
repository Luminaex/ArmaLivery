//! The model's paintable triangles, ready to find the texels a brush touches in every slot.

use std::collections::HashMap;

use glam::{Vec2, Vec3};
use rayon::prelude::*;

/// How far paint runs past the edge of a UV island, in texels, so that filtering finds paint there and not the background.
pub(crate) const GUTTER: f32 = 4.0;
/// Triangles with a smaller area than this, in texels, have no direction on the texture to speak of.
const FLAT_AREA: f32 = 1e-4;
/// Texels; edges that two triangles share must not leave a gap between them.
const EDGE_SLACK: f32 = 0.01;
/// Corners that are this close on the texture are the same one, as parts of a texel.
const SAME_CORNER: f32 = 1.0 / 8.0;
/// Rows that are searched for gutter texels at a time.
const BAND: i32 = 64;

#[derive(Clone, Copy)]
pub struct Triangle {
    pub slot: usize,
    /// (0, 0) is the texture's top left corner, (1, 1) the bottom right one; the texture repeats beyond.
    pub uvs: [Vec2; 3],
    pub corners: [Vec3; 3],
}

#[derive(Clone)]
pub struct Surface {
    pub(crate) triangles: Vec<Prepared>,
    pub(crate) gutter: Vec<GutterTexel>,
    /// Texels per slot, as in the document.
    pub(crate) sizes: Vec<[u32; 2]>,
}

impl Surface {
    /// Side of a texel of a slot on the surface, on average over what the model shows of it.
    pub(crate) fn mean_texel(&self, slot: usize) -> f32 {
        let own = self.triangles.iter().filter(|triangle| triangle.slot == slot);
        let (sum, whole) = own.fold((0.0, 0.0), |(sum, whole), triangle| {
            let [a, b, c] = triangle.at;
            let area = (b - a).perp_dot(c - a).abs();
            (sum + triangle.texel * area, whole + area)
        });
        if whole > 0.0 { sum / whole } else { 1.0 }
    }
}

/// A triangle in texels.
#[derive(Clone)]
pub(crate) struct Prepared {
    pub slot: usize,
    /// Moved by whole repeats, so that they start within the first one.
    pub at: [Vec2; 3],
    /// How far it was moved for that.
    pub moved_by: Vec2,
    pub corners: [Vec3; 3],
    pub normal: Vec3,
    /// What one texel to the right and one down are on the surface; `None` when the triangle has no area on the texture.
    pub steps: Option<[Vec3; 2]>,
    /// Side of a texel on the surface.
    pub texel: f32,
    /// The UV island it belongs to: the triangles that hang together on the texture.
    pub island: usize,
    /// Its part of [`Surface::gutter`].
    pub gutter: std::ops::Range<usize>,
}

/// A texel that no triangle covers, but that is close to one.
#[derive(Clone)]
pub(crate) struct GutterTexel {
    pub x: u16,
    pub y: u16,
    /// The nearest point of the triangle it belongs to: which side it is on, and how far along.
    pub side: u8,
    pub along: f32,
}

impl Surface {
    /// `sizes`: width and height of each slot's texture.
    pub fn new(sizes: &[[u32; 2]], triangles: Vec<Triangle>) -> Self {
        let islands = islands(&triangles, sizes);
        let prepared =
            triangles.iter().zip(islands).map(|(t, island)| Prepared { island, ..prepare(t, sizes[t.slot]) });
        let mut out = Self { triangles: prepared.collect(), gutter: Vec::new(), sizes: sizes.to_vec() };
        out.find_gutter();
        out
    }

    /// The textures themselves, for painting on them directly: a square per slot, in texels, facing +z.
    /// Triangles `2 * slot` and `2 * slot + 1` are the slot's.
    pub fn flat(sizes: &[[u32; 2]]) -> Self {
        let halves = sizes.iter().enumerate().flat_map(|(slot, &[width, height])| {
            let size = Vec2::new(width as f32, height as f32);
            [[Vec2::ZERO, Vec2::X, Vec2::ONE], [Vec2::ZERO, Vec2::ONE, Vec2::Y]].map(|uvs| Triangle {
                slot,
                uvs,
                corners: uvs.map(|uv| (uv * size).extend(0.0)),
            })
        });
        let mut out = Self {
            triangles: halves.map(|t| prepare(&t, sizes[t.slot])).collect(),
            gutter: Vec::new(),
            sizes: sizes.to_vec(),
        };
        // +y runs down here, which turns the triangles over
        out.triangles.iter_mut().for_each(|triangle| triangle.normal = Vec3::Z);
        out
    }

    /// Makes the texels of a [`Self::flat`] one this many times as wide as they are high.
    pub fn stretch(&mut self, stretch: f32) {
        for triangle in &mut self.triangles {
            triangle.put(triangle.corners.map(|corner| corner * Vec3::new(stretch, 1.0, 1.0)));
            triangle.normal = Vec3::Z;
        }
    }

    /// Moves the triangles. Their places on the texture stay as they are.
    pub fn pose(&mut self, corners: impl Fn(usize) -> [Vec3; 3] + Sync) {
        self.triangles.par_iter_mut().enumerate().for_each(|(number, triangle)| triangle.put(corners(number)));
    }

    pub fn normal(&self, triangle: usize) -> Vec3 {
        self.triangles[triangle].normal
    }

    /// The bounds of the UV island at a place on a slot's texture, in texels: of the one there or, in a hole of it such as a
    /// window, the nearest one. All texels that it touches are within them. `None` where the nearest one does not reach round
    /// the place. Triangles count where [`crate`]'s users see them: with their middle on the texture itself. What has no area
    /// there is no panel.
    pub fn island_bounds(&self, slot: usize, place: Vec2, shown: impl Fn(usize) -> bool + Sync) -> Option<[Vec2; 2]> {
        /// Texels. An edge this little past a texel does not touch the next one.
        const LITTLE: f32 = 0.05;
        let size = Vec2::new(self.sizes[slot][0] as f32, self.sizes[slot][1] as f32);
        let in_slot = || self.triangles.par_iter().enumerate().filter(|(_, triangle)| triangle.slot == slot);
        let repeat = |triangle: &Prepared| (triangle.at.iter().sum::<Vec2>() / 3.0 / size).floor() * size;
        let near = in_slot().filter(|(number, triangle)| triangle.steps.is_some() && shown(*number));
        let near = near.map(|(number, triangle)| (triangle.nearest(place + repeat(triangle)).0, number));
        let (_, nearest) = near.min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))?;
        let nearest = &self.triangles[nearest];
        let to_view = nearest.moved_by + repeat(nearest);
        let island = in_slot().filter(|(_, triangle)| triangle.island == nearest.island);
        let corners = island.flat_map_iter(|(_, triangle)| triangle.at.map(|at| at + triangle.moved_by - to_view));
        let nothing = || [Vec2::INFINITY, Vec2::NEG_INFINITY];
        let bounds = corners.fold(nothing, |[min, max], at| [min.min(at), max.max(at)]);
        let [min, max] = bounds.reduce(nothing, |a, b| [a[0].min(b[0]), a[1].max(b[1])]);
        let min = (min + LITTLE).floor();
        let max = (max - LITTLE).ceil().max(min + 1.0);
        (place.cmpge(min).all() && place.cmple(max).all()).then_some([min, max])
    }

    /// Every texel near a triangle but under none belongs to the nearest one, or to all of them when several are equally
    /// near (parts that share their place on the texture).
    fn find_gutter(&mut self) {
        /// Texels; two copies of one triangle differ by rounding only.
        const SAME: f32 = 0.01;
        /// Part of a triangle's rows, in one band of its slot's texture.
        struct Piece {
            slot: usize,
            band: i32,
            triangle: usize,
            from: i32,
            to: i32,
        }
        let mut pieces = Vec::new();
        for (triangle, prepared) in self.triangles.iter().enumerate() {
            let height = self.sizes[prepared.slot][1] as i32;
            let (from, to) = reach(prepared.at.map(|at| at.y));
            let mut y = from;
            while y < to {
                let row = y.rem_euclid(height);
                let next = (y - row % BAND + BAND).min(y - row + height).min(to);
                pieces.push(Piece { slot: prepared.slot, band: row / BAND, triangle, from: y, to: next });
                y = next;
            }
        }
        pieces.par_sort_unstable_by_key(|piece| (piece.slot, piece.band, piece.triangle));
        let bands: Vec<&[Piece]> = pieces.chunk_by(|a, b| (a.slot, a.band) == (b.slot, b.band)).collect();
        let found = bands.par_iter().flat_map_iter(|band| {
            let [width, height] = self.sizes[band[0].slot].map(|side| side as i32);
            let first_row = band[0].band * BAND;
            let mut nearest = vec![GUTTER; (width * BAND) as usize]; // 0 where a triangle covers the texel
            let texels = |piece: &Piece| {
                let triangle = &self.triangles[piece.triangle];
                (piece.from..piece.to).flat_map(|y| {
                    let (left, right) = triangle.reach_in_row(y);
                    (left..right).map(move |x| (x, y))
                })
            };
            let nearest_point = |piece: &Piece, (x, y): (i32, i32)| {
                self.triangles[piece.triangle].nearest_on_side(Vec2::new(x as f32 + 0.5, y as f32 + 0.5))
            };
            let index =
                |(x, y): (i32, i32)| ((y.rem_euclid(height) - first_row) * width + x.rem_euclid(width)) as usize;
            for piece in *band {
                for texel in texels(piece) {
                    let nearest = &mut nearest[index(texel)];
                    *nearest = nearest.min(nearest_point(piece, texel).0);
                }
            }
            let mut out = Vec::new();
            for piece in *band {
                for texel in texels(piece) {
                    let nearest = nearest[index(texel)];
                    if nearest == 0.0 || nearest == GUTTER {
                        continue;
                    }
                    let (distance, side, along) = nearest_point(piece, texel);
                    if distance <= nearest + SAME {
                        let (x, y) = (texel.0.rem_euclid(width) as u16, texel.1.rem_euclid(height) as u16);
                        out.push((piece.triangle, GutterTexel { x, y, side: side as u8, along }));
                    }
                }
            }
            out
        });
        let mut found: Vec<_> = found.collect();
        found.par_sort_by_key(|(triangle, _)| *triangle);
        let mut start = 0;
        for part in found.chunk_by(|a, b| a.0 == b.0) {
            self.triangles[part[0].0].gutter = start..start + part.len();
            start += part.len();
        }
        self.gutter = found.into_iter().map(|(_, texel)| texel).collect();
    }
}

/// The number of the island that each triangle belongs to. Triangles hang together where they share an edge.
fn islands(triangles: &[Triangle], sizes: &[[u32; 2]]) -> Vec<usize> {
    fn root(parents: &mut [usize], mut triangle: usize) -> usize {
        while parents[triangle] != triangle {
            parents[triangle] = parents[parents[triangle]];
            triangle = parents[triangle];
        }
        triangle
    }
    let mut parents: Vec<usize> = (0..triangles.len()).collect();
    let mut edges = HashMap::new();
    for (number, triangle) in triangles.iter().enumerate() {
        let [width, height] = sizes[triangle.slot];
        let size = Vec2::new(width as f32, height as f32);
        let corners = triangle.uvs.map(|uv| (uv * size / SAME_CORNER).round().as_ivec2().to_array());
        for (from, to) in [(0, 1), (1, 2), (2, 0)] {
            let edge = (corners[from].min(corners[to]), corners[from].max(corners[to]));
            if edge.0 == edge.1 {
                continue;
            }
            let other = *edges.entry((triangle.slot, edge)).or_insert(number);
            let (a, b) = (root(&mut parents, number), root(&mut parents, other));
            parents[a.max(b)] = a.min(b);
        }
    }
    (0..triangles.len()).map(|triangle| root(&mut parents, triangle)).collect()
}

/// The part of a row of texels, at the height `row`, that lies within all of a triangle's edges.
pub(crate) fn row_span(edges: &[[f32; 3]; 3], row: f32) -> (f32, f32) {
    let (mut from, mut to) = (f32::NEG_INFINITY, f32::INFINITY);
    for [per_x, per_y, constant] in edges {
        let rest = per_y * row + constant + EDGE_SLACK;
        if *per_x > 0.0 {
            from = from.max(-rest / per_x);
        } else if *per_x < 0.0 {
            to = to.min(-rest / per_x);
        } else if rest < 0.0 {
            to = f32::NEG_INFINITY;
        }
    }
    (from, to)
}

/// The texels whose middles may be within the gutter's width of these coordinates.
fn reach(at: [f32; 3]) -> (i32, i32) {
    let (min, max) = (at[0].min(at[1]).min(at[2]), at[0].max(at[1]).max(at[2]));
    ((min - GUTTER).floor() as i32, (max + GUTTER).ceil() as i32)
}

fn prepare(triangle: &Triangle, size: [u32; 2]) -> Prepared {
    let size = Vec2::new(size[0] as f32, size[1] as f32);
    let first = triangle.uvs[0].min(triangle.uvs[1]).min(triangle.uvs[2]).floor();
    let at = triangle.uvs.map(|uv| (uv - first) * size);
    let mut out = Prepared {
        slot: triangle.slot,
        at,
        moved_by: first * size,
        corners: triangle.corners,
        normal: Vec3::ZERO,
        steps: None,
        texel: 0.0,
        island: 0,
        gutter: 0..0,
    };
    out.put(triangle.corners);
    out
}

impl Prepared {
    /// Gives it another place on the surface.
    fn put(&mut self, corners: [Vec3; 3]) {
        let [a, b, c] = corners;
        let (ab, ac) = (b - a, c - a);
        let doubled_area = ab.cross(ac);
        let (ab_at, ac_at) = (self.at[1] - self.at[0], self.at[2] - self.at[0]);
        let turn = ab_at.perp_dot(ac_at);
        let has_area = turn.abs() > FLAT_AREA;
        let longest = ab.length().max(ac.length()).max((c - b).length());
        self.corners = corners;
        self.normal = doubled_area.normalize_or_zero();
        self.steps = has_area.then(|| [(ab * ac_at.y - ac * ab_at.y) / turn, (ac * ab_at.x - ab * ac_at.x) / turn]);
        // a small spot of texture stretched over a large part is no reason to call the part a single texel
        self.texel = if has_area { (doubled_area.length() / turn.abs()).sqrt().min(longest) } else { longest };
    }

    pub fn bounds(&self) -> ([f32; 2], [f32; 2]) {
        let [a, b, c] = self.at;
        (a.min(b).min(c).to_array(), a.max(b).max(c).to_array())
    }

    /// Factors of x and y and a constant for each edge: the distance to it in texels, positive inside.
    pub fn edges(&self) -> [[f32; 3]; 3] {
        let [a, b, c] = self.at;
        let turn = (b - a).perp_dot(c - a).signum();
        [(a, b), (b, c), (c, a)].map(|(from, to)| {
            let along = (to - from).normalize_or_zero() * turn;
            [-along.y, along.x, along.y * from.x - along.x * from.y]
        })
    }

    /// As [`reach`], for the texels of one row. Long slanting triangles are much wider than any of their rows.
    fn reach_in_row(&self, y: i32) -> (i32, i32) {
        let (top, bottom) = (y as f32 - GUTTER, y as f32 + 1.0 + GUTTER);
        let (mut left, mut right) = (f32::INFINITY, f32::NEG_INFINITY);
        for (from, to) in [(self.at[0], self.at[1]), (self.at[1], self.at[2]), (self.at[2], self.at[0])] {
            if from.y.max(to.y) < top || from.y.min(to.y) > bottom {
                continue;
            }
            // the ends of the part of this side that lies between top and bottom
            for limit in [top, bottom] {
                let y = limit.clamp(from.y.min(to.y), from.y.max(to.y));
                let along = if from.y == to.y { [0.0, 1.0] } else { [(y - from.y) / (to.y - from.y); 2] };
                for x in along.map(|along| from.x + (to.x - from.x) * along) {
                    (left, right) = (left.min(x), right.max(x));
                }
            }
        }
        if left > right { (0, 0) } else { ((left - GUTTER).floor() as i32, (right + GUTTER).ceil() as i32) }
    }

    /// How far a point of the texture is from the triangle, in texels (0 inside), and its nearest point on the surface.
    pub fn nearest(&self, point: Vec2) -> (f32, Vec3) {
        let (distance, side, along) = self.nearest_on_side(point);
        (distance, self.on_side(side, along))
    }

    /// A point on the surface, from the start of one of the sides (0) to its end (1).
    pub fn on_side(&self, side: usize, along: f32) -> Vec3 {
        self.corners[side].lerp(self.corners[(side + 1) % 3], along)
    }

    /// As [`Self::nearest`], with the point as [`Self::on_side`] takes it.
    fn nearest_on_side(&self, point: Vec2) -> (f32, usize, f32) {
        let mut sides = [0.0; 3];
        let mut best = (f32::INFINITY, 0, 0.0);
        for (i, side) in sides.iter_mut().enumerate() {
            let (edge, to_point) = (self.at[(i + 1) % 3] - self.at[i], point - self.at[i]);
            *side = edge.perp_dot(to_point);
            let along = (to_point.dot(edge) / edge.length_squared().max(f32::MIN_POSITIVE)).clamp(0.0, 1.0);
            let distance = (to_point - edge * along).length_squared();
            if distance < best.0 {
                best = (distance, i, along);
            }
        }
        let inside = sides.iter().all(|&side| side >= 0.0) || sides.iter().all(|&side| side <= 0.0);
        let distance = if inside && self.steps.is_some() { 0.0 } else { best.0.sqrt() };
        (distance, best.1, best.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle(uvs: [[f32; 2]; 3]) -> Triangle {
        let uvs = uvs.map(Vec2::from);
        Triangle { slot: 0, uvs, corners: uvs.map(|uv| uv.extend(0.0)) }
    }

    fn gutter_of(surface: &Surface, triangle: usize) -> Vec<[u16; 2]> {
        surface.gutter[surface.triangles[triangle].gutter.clone()].iter().map(|texel| [texel.x, texel.y]).collect()
    }

    #[test]
    fn the_gutter_surrounds_an_island_and_belongs_to_the_nearest_triangle() {
        // two squares of 32 x 32 texels with 4 texels between them, on 128 x 128
        let square = |left: f32| {
            let [l, r, t, b] = [left, left + 32.0, 32.0, 64.0].map(|texel| texel / 128.0);
            [triangle([[l, t], [r, t], [r, b]]), triangle([[l, t], [r, b], [l, b]])]
        };
        let surface = Surface::new(&[[128, 128]], square(32.0).into_iter().chain(square(68.0)).collect());
        // the right edge of the left square is an edge of its first triangle
        let left = gutter_of(&surface, 0);
        assert!(left.contains(&[64, 40]) && left.contains(&[65, 40]) && !left.contains(&[66, 40]));
        assert!(!left.contains(&[63, 40]), "covered by the island itself");
        let right = gutter_of(&surface, 3);
        assert!(right.contains(&[66, 40]) && right.contains(&[67, 40]) && !right.contains(&[65, 40]));
        // nothing is claimed twice, except where two edges of one island meet
        assert!(surface.gutter.len() < 2 * (4 * 32 * 4 + 4 * 16));
    }

    #[test]
    fn islands_hang_together_by_edges() {
        let square = |left: f32, top: f32| {
            let [l, r, t, b] = [left, left + 0.25, top, top + 0.25];
            [triangle([[l, t], [r, t], [r, b]]), triangle([[l, t], [r, b], [l, b]])]
        };
        // two that touch along a side, one that only shares a corner with them, one apart, and a copy of the first
        let squares = [square(0.0, 0.0), square(0.25, 0.0), square(0.5, 0.25), square(0.0, 0.75), square(0.0, 0.0)];
        let surface = Surface::new(&[[128, 128]], squares.into_iter().flatten().collect());
        let islands: Vec<_> = surface.triangles.iter().map(|triangle| triangle.island).collect();
        assert_eq!(islands, [0, 0, 0, 0, 4, 4, 6, 6, 0, 0]);
    }

    #[test]
    fn the_bounds_of_an_island_hold_every_texel_it_touches() {
        // a frame around a hole, from texel 16.5 to 80.5 and from 16 to 80, partly drawn a repeat further on; and a square
        let quad = |corners: [[f32; 2]; 4]| {
            let [a, b, c, d] = corners.map(|corner| corner.map(|texel| texel / 128.0));
            [triangle([a, b, c]), triangle([a, c, d])]
        };
        let (out, hole) = ([16.5, 16.0, 80.5, 80.0], [40.0, 40.0, 60.0, 60.0]);
        let ring = |[l, t, r, b]: [f32; 4]| [[l, t], [r, t], [r, b], [l, b]];
        let (outer, inner) = (ring(out), ring(hole));
        let sides = (0..4).flat_map(|i| {
            let next = (i + 1) % 4;
            quad([outer[i], outer[next], inner[next], inner[i]])
        });
        let further = |triangle: Triangle| Triangle { uvs: triangle.uvs.map(|uv| uv + Vec2::X), ..triangle };
        let square = quad(ring([100.0, 16.0, 110.0, 26.0]));
        let surface = Surface::new(&[[128, 128]], sides.map(further).chain(square).collect());
        let bounds = |x: f32, y: f32| surface.island_bounds(0, Vec2::new(x, y), |_| true);
        let frame = Some([Vec2::new(16.0, 16.0), Vec2::new(81.0, 80.0)]);
        assert_eq!([bounds(20.0, 50.0), bounds(50.0, 50.0)], [frame, frame], "on it and in its hole");
        assert_eq!(bounds(105.0, 20.0), Some([Vec2::new(100.0, 16.0), Vec2::new(110.0, 26.0)]));
        assert_eq!([bounds(90.0, 50.0), bounds(5.0, 5.0)], [None, None], "beside them");
        assert_eq!(surface.island_bounds(0, Vec2::new(105.0, 20.0), |number| number < 8), None, "hidden");
    }

    #[test]
    fn the_bounds_of_an_island_are_never_empty() {
        let square = [
            triangle([[0.25, 0.25], [0.75, 0.25], [0.75, 0.75]]),
            triangle([[0.25, 0.25], [0.75, 0.75], [0.25, 0.75]]),
        ];
        let (spot, line) = (triangle([[0.5, 0.5]; 3]), triangle([[0.5, 0.25], [0.5, 0.75], [0.5, 0.5]]));
        let all = [spot, line].into_iter().chain(square).collect();
        let surface = Surface::new(&[[128, 128]], all);
        let bounds = |surface: &Surface, shown: fn(usize) -> bool| surface.island_bounds(0, Vec2::splat(64.0), shown);
        assert_eq!(bounds(&surface, |_| true), Some([Vec2::splat(32.0), Vec2::splat(96.0)]), "the panel around them");
        assert_eq!(bounds(&surface, |number| number < 2), None);
        // so thin that it is in no texel by more than a little
        let thin = triangle([[0.5, 0.25], [0.5003, 0.25], [0.5, 0.75]]);
        let thin = bounds(&Surface::new(&[[128, 128]], vec![thin]), |_| true);
        assert_eq!(thin, Some([Vec2::new(64.0, 32.0), Vec2::new(65.0, 96.0)]));
    }

    #[test]
    fn parts_on_the_same_spot_share_the_gutter_and_it_wraps() {
        let at_edge = [[0.0, 0.25], [0.25, 0.25], [0.0, 0.5]];
        let surface =
            Surface::new(&[[64, 64]], vec![triangle(at_edge), triangle(at_edge.map(|[u, v]| [u + 3.0, v - 1.0]))]);
        let first = gutter_of(&surface, 0);
        assert_eq!(first, gutter_of(&surface, 1));
        assert!(first.contains(&[63, 20]), "the texel left of the first column is in the last one");
    }

    #[test]
    fn a_triangle_without_an_area_on_the_texture_still_owns_the_texels_around_it() {
        let surface = Surface::new(&[[64, 64]], vec![triangle([[0.5, 0.5]; 3])]);
        assert!(surface.triangles[0].steps.is_none());
        assert!(gutter_of(&surface, 0).contains(&[32, 32]));
    }
}

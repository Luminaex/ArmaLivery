//! A bounding volume hierarchy over a mesh's triangles, for picking and for finding what a brush reaches.

use glam::Vec3;

const LEAF_SIZE: usize = 8;
/// Some parts are two sheets back to back in the same place. Of two hits this close (as a share of the distance), the one
/// that faces the viewer counts.
const BACK_FACE_HANDICAP: f32 = 1.0001;

pub struct Bvh {
    nodes: Vec<Node>,
    /// Triangle numbers, in leaf order.
    order: Vec<u32>,
    corners: Vec<[Vec3; 3]>,
}

struct Node {
    min: Vec3,
    max: Vec3,
    content: Content,
}

enum Content {
    Leaf { start: usize, end: usize },
    Split { left: usize, right: usize },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub triangle: usize,
    /// In lengths of the ray's direction.
    pub distance: f32,
    /// Weights of the triangle's corners at the point that was hit.
    pub weights: [f32; 3],
}

/// The point of the triangles that is nearest to some point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Nearest {
    pub triangle: usize,
    pub point: Vec3,
    pub distance: f32,
    /// As in [`Hit`].
    pub weights: [f32; 3],
}

impl Bvh {
    pub fn new(corners: Vec<[Vec3; 3]>) -> Self {
        let mut out = Self { nodes: Vec::new(), order: (0..corners.len() as u32).collect(), corners };
        out.build(0, out.order.len());
        out
    }

    fn build(&mut self, start: usize, end: usize) -> usize {
        let middle_of = |corners: &[Vec3; 3]| (corners[0] + corners[1] + corners[2]) / 3.0;
        let grow = |(min, max): (Vec3, Vec3), p: Vec3| (min.min(p), max.max(p));
        let nothing = (Vec3::MAX, Vec3::MIN);
        let triangles = self.order[start..end].iter().map(|&t| &self.corners[t as usize]);
        let (min, max) = triangles.clone().flatten().copied().fold(nothing, grow);
        let (middle_min, middle_max) = triangles.map(middle_of).fold(nothing, grow);

        let index = self.nodes.len();
        self.nodes.push(Node { min, max, content: Content::Leaf { start, end } });
        if end - start > LEAF_SIZE {
            let axis = (middle_max - middle_min).max_position();
            let corners = &self.corners;
            let half = (end - start) / 2;
            self.order[start..end].select_nth_unstable_by(half, |&a, &b| {
                let along = |t: u32| middle_of(&corners[t as usize])[axis];
                along(a).total_cmp(&along(b))
            });
            let left = self.build(start, start + half);
            let right = self.build(start + half, end);
            self.nodes[index].content = Content::Split { left, right };
        }
        index
    }

    /// The nearest triangle on the ray, from either side, among those that `accept` lets through.
    pub fn pick(&self, ray: Ray, accept: impl Fn(usize) -> bool) -> Option<Hit> {
        // finite, as 0 times infinity is not a number: a ray along the side of a box would miss it
        let inverse = ray.direction.recip().clamp(Vec3::MIN, Vec3::MAX);
        let mut best: Option<Hit> = None;
        let mut nearest = f32::INFINITY;
        let mut stack = vec![0];
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index];
            if !enters(node, ray.origin, inverse, nearest) {
                continue;
            }
            match node.content {
                Content::Split { left, right } => stack.extend([left, right]),
                Content::Leaf { start, end } => {
                    for &triangle in &self.order[start..end] {
                        let triangle = triangle as usize;
                        let Some((distance, weights)) = intersect(ray, self.corners[triangle]) else { continue };
                        let [a, b, c] = self.corners[triangle];
                        let is_back = (b - a).cross(c - a).dot(ray.direction) > 0.0;
                        let rank = if is_back { distance * BACK_FACE_HANDICAP } else { distance };
                        if rank < nearest && accept(triangle) {
                            nearest = rank;
                            best = Some(Hit { triangle, distance, weights });
                        }
                    }
                }
            }
        }
        best
    }

    /// The triangles that come within `radius` of a point, among those that `accept` lets through.
    pub fn within(&self, centre: Vec3, radius: f32, accept: impl Fn(usize) -> bool) -> Vec<usize> {
        let limit = radius * radius;
        let mut found = Vec::new();
        let mut stack = vec![0];
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index];
            if centre.clamp(node.min, node.max).distance_squared(centre) > limit {
                continue;
            }
            match node.content {
                Content::Split { left, right } => stack.extend([left, right]),
                Content::Leaf { start, end } => {
                    let triangles = self.order[start..end].iter().map(|&triangle| triangle as usize);
                    found.extend(triangles.filter(|&triangle| {
                        distance_squared(centre, self.corners[triangle]) <= limit && accept(triangle)
                    }));
                }
            }
        }
        found
    }

    /// The nearest point within `limit`, on the triangles that `accept` lets through. `guess`: a triangle that may be
    /// close, which saves time and changes nothing else.
    pub fn nearest(&self, to: Vec3, limit: f32, guess: usize, accept: impl Fn(usize) -> bool) -> Option<Nearest> {
        let mut best: Option<Nearest> = None;
        let mut nearest = limit * limit;
        let mut look_at = |triangle: usize, nearest: &mut f32| {
            let (point, weights) = nearest_point(to, self.corners[triangle]);
            let distance_squared = point.distance_squared(to);
            // of several at the same distance the one with the lowest number, whichever is looked at first
            let is_better = distance_squared < *nearest
                || distance_squared == *nearest && best.is_none_or(|best| triangle < best.triangle);
            if is_better && accept(triangle) {
                *nearest = distance_squared;
                best = Some(Nearest { triangle, point, distance: distance_squared.sqrt(), weights });
            }
        };
        look_at(guess, &mut nearest);
        let mut stack = vec![0];
        while let Some(index) = stack.pop() {
            let distance = |index: usize| {
                let node = &self.nodes[index];
                to.clamp(node.min, node.max).distance_squared(to)
            };
            if distance(index) > nearest {
                continue;
            }
            match self.nodes[index].content {
                // the nearer one is looked at first
                Content::Split { left, right } if distance(left) < distance(right) => stack.extend([right, left]),
                Content::Split { left, right } => stack.extend([left, right]),
                Content::Leaf { start, end } => {
                    self.order[start..end].iter().for_each(|&triangle| look_at(triangle as usize, &mut nearest));
                }
            }
        }
        best
    }
}

/// The point of a triangle that is nearest to `p`, and the corners' weights there. After Ericson, Real-Time Collision
/// Detection, 5.1.5. Not a number for some triangles without an area.
fn nearest_point(p: Vec3, [a, b, c]: [Vec3; 3]) -> (Vec3, [f32; 3]) {
    let (ab, ac) = (b - a, c - a);
    let (d1, d2) = (ab.dot(p - a), ac.dot(p - a));
    let (d3, d4) = (ab.dot(p - b), ac.dot(p - b));
    let (d5, d6) = (ab.dot(p - c), ac.dot(p - c));
    let (va, vb, vc) = (d3 * d6 - d5 * d4, d5 * d2 - d1 * d6, d1 * d4 - d3 * d2);
    let (wb, wc) = if d1 <= 0.0 && d2 <= 0.0 {
        (0.0, 0.0)
    } else if d3 >= 0.0 && d4 <= d3 {
        (1.0, 0.0)
    } else if d6 >= 0.0 && d5 <= d6 {
        (0.0, 1.0)
    } else if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        (d1 / (d1 - d3), 0.0)
    } else if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        (0.0, d2 / (d2 - d6))
    } else if va <= 0.0 && d4 >= d3 && d5 >= d6 {
        let along = (d4 - d3) / (d4 - d3 + d5 - d6);
        (1.0 - along, along)
    } else {
        (vb / (va + vb + vc), vc / (va + vb + vc))
    };
    (a + ab * wb + ac * wc, [1.0 - wb - wc, wb, wc])
}

/// From a point to the nearest point of a triangle.
fn distance_squared(point: Vec3, [a, b, c]: [Vec3; 3]) -> f32 {
    let normal = (b - a).cross(c - a);
    let above_side = |from: Vec3, to: Vec3| (to - from).cross(point - from).dot(normal) >= 0.0;
    if above_side(a, b) && above_side(b, c) && above_side(c, a) {
        return (point - a).dot(normal).powi(2) / normal.length_squared();
    }
    let to_side = |from: Vec3, to: Vec3| {
        let side = to - from;
        let along = ((point - from).dot(side) / side.length_squared()).clamp(0.0, 1.0);
        (from + side * along).distance_squared(point)
    };
    to_side(a, b).min(to_side(b, c)).min(to_side(c, a))
}

/// Whether the ray meets the node's box before `limit`.
fn enters(node: &Node, origin: Vec3, inverse: Vec3, limit: f32) -> bool {
    let (a, b) = ((node.min - origin) * inverse, (node.max - origin) * inverse);
    let near = a.min(b).max_element().max(0.0);
    let far = a.max(b).min_element().min(limit);
    near <= far
}

/// Möller-Trumbore: distance and corner weights.
fn intersect(ray: Ray, [a, b, c]: [Vec3; 3]) -> Option<(f32, [f32; 3])> {
    let (ab, ac) = (b - a, c - a);
    let p = ray.direction.cross(ac);
    let determinant = ab.dot(p);
    if determinant.abs() < 1e-12 {
        return None;
    }
    let s = ray.origin - a;
    let q = s.cross(ab);
    let (wb, wc) = (s.dot(p) / determinant, ray.direction.dot(q) / determinant);
    let distance = ac.dot(q) / determinant;
    let inside = wb >= 0.0 && wc >= 0.0 && wb + wc <= 1.0 && distance > 1e-6;
    inside.then_some((distance, [1.0 - wb - wc, wb, wc]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wavy sheet of 2 x 40 x 40 triangles.
    fn sheet() -> Vec<[Vec3; 3]> {
        let p = |x: i32, y: i32| Vec3::new(x as f32, y as f32, ((x * 7 + y * 3) % 5) as f32);
        let cells = (0..40).flat_map(|x| (0..40).map(move |y| (x, y)));
        cells
            .flat_map(|(x, y)| [[p(x, y), p(x + 1, y), p(x, y + 1)], [p(x + 1, y), p(x + 1, y + 1), p(x, y + 1)]])
            .collect()
    }

    #[test]
    fn finds_the_same_triangle_as_trying_them_all() {
        let corners = sheet();
        let bvh = Bvh::new(corners.clone());
        for i in 0..200 {
            let i = i as f32;
            let ray = Ray {
                origin: Vec3::new(i * 0.2, 60.0 - i * 0.3, 30.0),
                direction: Vec3::new((i * 0.7).sin(), (i * 1.3).cos(), -2.0),
            };
            let tried =
                corners.iter().filter_map(|&c| intersect(ray, c)).map(|(distance, _)| distance).min_by(f32::total_cmp);
            assert_eq!(bvh.pick(ray, |_| true).map(|hit| hit.distance), tried);
        }
    }

    #[test]
    fn finds_the_same_triangles_within_a_radius_as_trying_them_all() {
        let corners = sheet();
        let bvh = Bvh::new(corners.clone());
        // the nearest of many points spread over the triangle, which is never nearer than the true distance
        let by_points = |centre: Vec3, [a, b, c]: [Vec3; 3]| {
            let steps = (0..=40).flat_map(|i| (0..=40 - i).map(move |j| (i as f32 / 40.0, j as f32 / 40.0)));
            steps.map(|(u, v)| (a + (b - a) * u + (c - a) * v).distance(centre)).fold(f32::INFINITY, f32::min)
        };
        for i in 0..20 {
            let i = i as f32;
            let (centre, radius) = (Vec3::new(i * 2.1, 40.0 - i * 1.7, i * 0.4), 0.5 + i * 0.2);
            let found = bvh.within(centre, radius, |_| true);
            for (triangle, &corners) in corners.iter().enumerate() {
                let distance = by_points(centre, corners);
                // the points are at most 0.13 apart
                assert!(distance > radius || found.contains(&triangle), "{triangle} is within {radius}: {distance}");
                assert!(
                    distance < radius + 0.1 || !found.contains(&triangle),
                    "{triangle} is beyond {radius}: {distance}"
                );
            }
        }
        assert!(bvh.within(Vec3::new(20.0, 20.0, 2.0), 5.0, |triangle| triangle == 1).is_empty());
    }

    #[test]
    fn finds_the_same_nearest_point_as_trying_them_all_whatever_the_guess() {
        let corners = sheet();
        let bvh = Bvh::new(corners.clone());
        for i in 0..200 {
            let f = i as f32;
            let to = Vec3::new(f * 0.23 - 2.0, 43.0 - f * 0.24, (f * 0.9).sin() * 6.0 + 2.0);
            let tried = corners.iter().map(|&c| distance_squared(to, c)).fold(f32::INFINITY, f32::min).sqrt();
            let found = bvh.nearest(to, 20.0, 0, |_| true).unwrap();
            assert!((found.distance - tried).abs() < 1e-3, "{to}: {} and {tried}", found.distance);
            let [a, b, c] = corners[found.triangle];
            let [wa, wb, wc] = found.weights;
            assert!((a * wa + b * wb + c * wc).distance(found.point) < 1e-4);
            assert_eq!(bvh.nearest(to, 20.0, i * 13, |_| true), Some(found));
            assert_eq!(bvh.nearest(to, found.distance * 0.99, 7, |_| true), None);
            assert_ne!(bvh.nearest(to, 20.0, 0, |t| t != found.triangle).unwrap().triangle, found.triangle);
        }
    }

    #[test]
    fn of_two_sheets_back_to_back_the_one_facing_the_viewer_is_found() {
        let front = [Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, -1.0, 0.0), Vec3::new(0.0, 1.0, 0.0)];
        let back = [front[1], front[0], front[2]];
        for (corners, facing) in [(vec![front, back], 0), (vec![back, front], 1)] {
            let bvh = Bvh::new(corners);
            let ray = |z: f32| Ray { origin: Vec3::new(0.0, 0.0, z), direction: Vec3::new(0.01, 0.02, -z) };
            assert_eq!(bvh.pick(ray(7.0), |_| true).unwrap().triangle, facing);
            assert_eq!(bvh.pick(ray(-7.0), |_| true).unwrap().triangle, 1 - facing);
        }
    }

    #[test]
    fn a_ray_along_the_side_of_a_box_still_enters_it() {
        // both triangles start at x = 0, and the ray runs along x = 0
        let at = |z: f32| [Vec3::new(0.0, -1.0, z), Vec3::new(1.0, 0.0, z), Vec3::new(0.0, 1.0, z)];
        let ray = Ray { origin: Vec3::new(0.0, 0.0, 10.0), direction: Vec3::NEG_Z };
        assert_eq!(Bvh::new(vec![at(0.0), at(5.0)]).pick(ray, |_| true).map(|hit| hit.triangle), Some(1));
    }

    #[test]
    fn skips_triangles_that_are_not_accepted() {
        let at = |z: f32| [Vec3::new(-1.0, -1.0, z), Vec3::new(1.0, -1.0, z), Vec3::new(0.0, 1.0, z)];
        let bvh = Bvh::new(vec![at(0.0), at(5.0)]);
        let ray = Ray { origin: Vec3::new(0.0, 0.0, 10.0), direction: Vec3::NEG_Z };
        assert_eq!(bvh.pick(ray, |_| true).map(|hit| (hit.triangle, hit.distance)), Some((1, 5.0)));
        let behind = bvh.pick(ray, |triangle| triangle != 1).unwrap();
        assert_eq!((behind.triangle, behind.weights), (0, [0.25, 0.25, 0.5]));
    }
}

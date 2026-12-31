//! A bounding volume hierarchy over a mesh's triangles, for picking and for finding what a brush reaches.

use glam::{Vec2, Vec3};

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
        self.pick_within(ray, f32::INFINITY, accept)
    }

    /// As [`Self::pick`], but of what is further away than `limit` it may miss some.
    pub fn pick_within(&self, ray: Ray, limit: f32, accept: impl Fn(usize) -> bool) -> Option<Hit> {
        let mut best = None;
        let limit = limit * 1.001; // the handicap is less
        self.follow(ray, limit, |rank, hit, nearest| {
            if rank < nearest && accept(hit.triangle) {
                best = Some(hit);
                return rank;
            }
            nearest
        });
        best
    }

    /// Whether a triangle that `accept` lets through is on the ray, no further away than `limit`.
    pub fn is_blocked(&self, ray: Ray, limit: f32, accept: impl Fn(usize) -> bool) -> bool {
        const ENOUGH: f32 = -1.0;
        let mut is_blocked = false;
        self.follow(ray, limit, |_, hit, limit| {
            is_blocked |= hit.distance <= limit && accept(hit.triangle);
            if is_blocked { ENOUGH } else { limit }
        });
        is_blocked
    }

    /// Goes through the triangles on a ray up to `limit`, the nearer ones first by and large. `look`: gets what decides
    /// between hits, the hit, and the limit, and says how far to go from then on.
    fn follow(&self, ray: Ray, mut limit: f32, mut look: impl FnMut(f32, Hit, f32) -> f32) {
        // finite, as 0 times infinity is not a number: a ray along the side of a box would miss it
        let inverse = ray.direction.recip().clamp(Vec3::MIN, Vec3::MAX);
        // each split leaves one behind, and halves what is under it
        let (mut stack, mut waiting) = ([0; 64], 1);
        while waiting > 0 {
            waiting -= 1;
            let node = &self.nodes[stack[waiting]];
            if enters(node, ray.origin, inverse, limit).is_none() {
                continue;
            }
            match node.content {
                Content::Split { left, right } => {
                    let entry = |index: usize| enters(&self.nodes[index], ray.origin, inverse, limit);
                    let (left, right) = ((entry(left), left), (entry(right), right));
                    let (far, near) = if left.0 > right.0 { (left, right) } else { (right, left) };
                    for (_, index) in [far, near].into_iter().filter(|(entry, _)| entry.is_some()) {
                        stack[waiting] = index;
                        waiting += 1;
                    }
                }
                Content::Leaf { start, end } => {
                    for &triangle in &self.order[start..end] {
                        let triangle = triangle as usize;
                        if let Some((rank, hit)) = ranked(ray, triangle, self.corners[triangle]) {
                            limit = look(rank, hit, limit);
                        }
                    }
                }
            }
        }
    }

    /// For many rays that all go in this direction and start within `radius` of a point, among the triangles that `accept`
    /// lets through.
    pub fn beams(&self, direction: Vec3, centre: Vec3, radius: f32, accept: impl Fn(usize) -> bool) -> Beams<'_> {
        /// Metres; for the sake of the digits.
        const SLACK: f32 = 1e-4;
        // what a ray meets at the same height as the farthest start
        let near = self.within(centre, radius * std::f32::consts::SQRT_2, accept).into_iter();
        let top = |triangle: usize| self.corners[triangle].map(|corner| (corner - centre).dot(direction));
        let top = |triangle: usize| top(triangle).into_iter().fold(f32::NEG_INFINITY, f32::max) + SLACK;
        let mut near: Vec<_> = near.map(|triangle| (top(triangle), triangle as u32)).collect();
        near.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let count = (2.0 * (near.len() as f32).sqrt()).clamp(16.0, 256.0) as usize;
        let (right, down) = direction.any_orthonormal_pair();
        let mut out =
            Beams { bvh: self, direction, centre, across: [right, down], radius, count, starts: vec![], order: vec![] };
        let cells_of = |triangle: u32| {
            let corners = self.corners[triangle as usize].map(|corner| out.flat(corner));
            let (min, max) = (corners[0].min(corners[1]).min(corners[2]), corners[0].max(corners[1]).max(corners[2]));
            let is_near = max.cmpge(Vec2::splat(-radius)).all() && min.cmple(Vec2::splat(radius)).all();
            let ([left, top], [right, bottom]) = (out.cell(min - SLACK), out.cell(max + SLACK));
            let rows = if is_near { top..bottom + 1 } else { 0..0 };
            rows.flat_map(move |row| (left..=right).map(move |column| row * count + column))
        };
        // how many each cell has, then where its own end, and as they are put in where they start
        let mut starts = vec![0u32; count * count + 1];
        near.iter().flat_map(|&(_, triangle)| cells_of(triangle)).for_each(|cell| starts[cell] += 1);
        let mut sum = 0;
        for start in &mut starts {
            sum += *start;
            *start = sum;
        }
        let mut order = vec![(0.0, 0); sum as usize];
        for &(top, triangle) in &near {
            for cell in cells_of(triangle) {
                starts[cell] -= 1;
                order[starts[cell] as usize] = (top, triangle);
            }
        }
        (out.starts, out.order) = (starts, order);
        out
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

/// The triangles in the way of rays that all go in one direction, sorted into the cells of a square across it. Each ray only
/// looks at those of its own cell, which is many times as fast as [`Bvh::pick`] and finds the same.
pub struct Beams<'a> {
    bvh: &'a Bvh,
    direction: Vec3,
    centre: Vec3,
    across: [Vec3; 2],
    /// Half of the square's side.
    radius: f32,
    /// Cells along a side.
    count: usize,
    /// Per cell where its part of `order` begins; one more for the end.
    starts: Vec<u32>,
    /// Triangles, and how high they reach in the direction of the rays: the highest of each cell first.
    order: Vec<(f32, u32)>,
}

impl Beams<'_> {
    fn flat(&self, place: Vec3) -> Vec2 {
        let way = place - self.centre;
        Vec2::new(way.dot(self.across[0]), way.dot(self.across[1]))
    }

    fn cell(&self, at: Vec2) -> [usize; 2] {
        let cells = (at / self.radius + 1.0) / 2.0 * self.count as f32;
        [cells.x, cells.y].map(|cell| (cell.max(0.0) as usize).min(self.count - 1))
    }

    /// The nearest triangle in the way from a place, which is within the radius.
    pub fn pick(&self, origin: Vec3) -> Option<Hit> {
        let ray = Ray { origin, direction: self.direction };
        let [column, row] = self.cell(self.flat(origin));
        let cell = row * self.count + column;
        let triangles = &self.order[self.starts[cell] as usize..self.starts[cell + 1] as usize];
        let height = (origin - self.centre).dot(self.direction);
        let hits = triangles.iter().take_while(|(top, _)| *top >= height).map(|&(_, triangle)| triangle as usize);
        let hits = hits.filter_map(|triangle| ranked(ray, triangle, self.bvh.corners[triangle]));
        hits.min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, hit)| hit)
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

/// Where the ray comes into the node's box, if that is before `limit`.
fn enters(node: &Node, origin: Vec3, inverse: Vec3, limit: f32) -> Option<f32> {
    let (a, b) = ((node.min - origin) * inverse, (node.max - origin) * inverse);
    let near = a.min(b).max_element().max(0.0);
    let far = a.max(b).min_element().min(limit);
    (near <= far).then_some(near)
}

/// Where the ray meets a triangle, and the distance that decides between several.
fn ranked(ray: Ray, triangle: usize, corners: [Vec3; 3]) -> Option<(f32, Hit)> {
    let (distance, weights) = intersect(ray, corners)?;
    let [a, b, c] = corners;
    let is_back = (b - a).cross(c - a).dot(ray.direction) > 0.0;
    let rank = if is_back { distance * BACK_FACE_HANDICAP } else { distance };
    Some((rank, Hit { triangle, distance, weights }))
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
    fn beams_meet_what_single_rays_meet() {
        let bvh = Bvh::new(sheet());
        let (direction, centre) = (Vec3::new(0.3, -0.2, -1.0).normalize(), Vec3::new(20.0, 18.0, 3.0));
        let is_wanted = |triangle: usize| triangle % 7 != 0;
        let beams = bvh.beams(direction, centre, 9.0, is_wanted);
        let mut met = 0;
        for i in 0..2000 {
            let part = |factor: f32| (i as f32 * factor).fract() * 10.0 - 5.0;
            let origin = centre + Vec3::new(part(0.618), part(0.414), part(0.732));
            let hit = beams.pick(origin);
            // further than the radius nothing is certain
            let near = |hit: &Hit| (origin + direction * hit.distance).distance(centre) < 9.0;
            let single = bvh.pick(Ray { origin, direction }, is_wanted);
            let is_blocked = |limit| bvh.is_blocked(Ray { origin, direction }, limit, is_wanted);
            assert!(single.is_none_or(|hit| is_blocked(hit.distance) && !is_blocked(hit.distance * 0.99)));
            assert_eq!(single.is_some(), is_blocked(f32::INFINITY));
            assert_eq!(hit.filter(near), single.filter(near), "from {origin}");
            met += usize::from(hit.is_some());
        }
        assert!((200..1900).contains(&met), "{met}");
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

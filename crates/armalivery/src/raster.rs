//! Masks and maps of a whole texture, and what is done to them to find the lines and plates in it.

use std::collections::VecDeque;

use rayon::prelude::*;

/// A value for each texel, rows from the top.
#[derive(Clone)]
pub struct Plane<T> {
    pub width: usize,
    pub height: usize,
    pub at: Vec<T>,
}

pub type Map = Plane<f32>;
pub type Mask = Plane<bool>;

/// Part of a plane: its first column and row, and those after the last ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub left: usize,
    pub top: usize,
    pub right: usize,
    pub bottom: usize,
}

impl Bounds {
    pub fn longest(self) -> usize {
        (self.right - self.left).max(self.bottom - self.top)
    }
}

/// The parts of a mask that hang together.
pub struct Parts {
    /// For each texel the number of its part and one, or 0.
    pub of: Plane<u32>,
    pub bounds: Vec<Bounds>,
}

impl<T: Copy + Send + Sync> Plane<T> {
    pub fn new([width, height]: [usize; 2], value: T) -> Self {
        Self { width, height, at: vec![value; width * height] }
    }

    pub fn of([width, height]: [usize; 2], value: impl Fn(usize) -> T + Sync + Send) -> Self {
        Self { width, height, at: (0..width * height).into_par_iter().map(value).collect() }
    }

    pub fn size(&self) -> [usize; 2] {
        [self.width, self.height]
    }

    /// Another plane, from each of the values and its number.
    pub fn map<U: Send>(&self, change: impl Fn(usize, T) -> U + Sync + Send) -> Plane<U> {
        let at = self.at.par_iter().enumerate().map(|(number, &value)| change(number, value)).collect();
        Plane { width: self.width, height: self.height, at }
    }

    pub fn part(&self, bounds: Bounds) -> Self {
        let rows = (bounds.top..bounds.bottom).map(|y| y * self.width);
        let at = rows.flat_map(|row| self.at[row + bounds.left..row + bounds.right].iter().copied()).collect();
        Self { width: bounds.right - bounds.left, height: bounds.bottom - bounds.top, at }
    }

    /// The value nearest to a place; texels have whole numbers.
    pub fn near(&self, [x, y]: [f32; 2]) -> T {
        let clamped = |value: f32, side: usize| (value.round().max(0.0) as usize).min(side - 1);
        self.at[clamped(y, self.height) * self.width + clamped(x, self.width)]
    }
}

/// What a map is weighted with in one direction: how strong it, its slope or the change of that is.
#[derive(Clone, Copy)]
pub enum Order {
    Value,
    Slope,
    Curve,
}

fn bell(sigma: f32, order: Order) -> Vec<f32> {
    let reach = (4.0 * sigma + 0.5) as i32;
    let squared = sigma * sigma;
    let weight = |x: i32| (-0.5 * (x * x) as f32 / squared).exp();
    let sum: f32 = (-reach..=reach).map(weight).sum();
    let weights = (-reach..=reach).map(|x| {
        let along = x as f32;
        weight(x) / sum
            * match order {
                Order::Value => 1.0,
                Order::Slope => along / squared,
                Order::Curve => (along * along / squared - 1.0) / squared,
            }
    });
    weights.collect()
}

/// A place along a side that may lie beyond it, where the plane is mirrored.
fn mirrored(place: isize, side: usize) -> usize {
    let side = side as isize;
    let within = place.rem_euclid(2 * side);
    (if within < side { within } else { 2 * side - 1 - within }) as usize
}

impl Map {
    /// `across` and `down`: weights for an odd number of texels around each.
    fn weighted(&self, across: &[f32], down: &[f32]) -> Self {
        let mut rows = Self::new(self.size(), 0.0);
        let reach = (across.len() / 2) as isize;
        rows.at.par_chunks_mut(self.width).zip(self.at.par_chunks(self.width)).for_each(|(out, row)| {
            for (x, out) in out.iter_mut().enumerate() {
                let first = x as isize - reach;
                *out = if first >= 0 && first as usize + across.len() <= row.len() {
                    row[first as usize..].iter().zip(across).map(|(value, weight)| value * weight).sum()
                } else {
                    let values = across.iter().enumerate();
                    values.map(|(i, weight)| row[mirrored(first + i as isize, row.len())] * weight).sum()
                };
            }
        });
        let mut out = Self::new(self.size(), 0.0);
        let reach = (down.len() / 2) as isize;
        out.at.par_chunks_mut(self.width).enumerate().for_each(|(y, out)| {
            for (i, weight) in down.iter().enumerate() {
                let from = mirrored(y as isize - reach + i as isize, self.height) * self.width;
                let row = &rows.at[from..from + self.width];
                out.iter_mut().zip(row).for_each(|(out, value)| *out += value * weight);
            }
        });
        out
    }

    pub fn blurred(&self, sigma: f32) -> Self {
        self.bent(sigma, [Order::Value, Order::Value])
    }

    /// Blurred, and how it changes across and down.
    pub fn bent(&self, sigma: f32, [across, down]: [Order; 2]) -> Self {
        self.weighted(&bell(sigma, across), &bell(sigma, down))
    }

    /// The sum of the values in a square around each texel.
    pub fn sums(&self, side: usize) -> Self {
        let weights = vec![1.0; side];
        self.weighted(&weights, &weights)
    }

    /// The middle one of the nine values around each texel.
    pub fn medians(&self) -> Self {
        Self::of(self.size(), |number| {
            let (x, y) = ((number % self.width) as isize, (number / self.width) as isize);
            let mut near = [0.0; 9];
            for (i, near) in near.iter_mut().enumerate() {
                let (dx, dy) = (i as isize % 3 - 1, i as isize / 3 - 1);
                *near = self.at[mirrored(y + dy, self.height) * self.width + mirrored(x + dx, self.width)];
            }
            near.sort_unstable_by(f32::total_cmp);
            near[4]
        })
    }

    /// The value at a place between texels.
    pub fn between(&self, x: f32, y: f32) -> f32 {
        let (x, y) = (x.clamp(0.0, self.width as f32 - 1.0), y.clamp(0.0, self.height as f32 - 1.0));
        let (left, top) = (x as usize, y as usize);
        let (right, bottom) = ((left + 1).min(self.width - 1), (top + 1).min(self.height - 1));
        let (along, down) = (x - left as f32, y - top as f32);
        let row = |y: usize| self.at[y * self.width + left] * (1.0 - along) + self.at[y * self.width + right] * along;
        row(top) * (1.0 - down) + row(bottom) * down
    }
}

/// The value that this share of them is below, or 0 if there is none.
pub fn percentile(mut values: Vec<f32>, share: f32) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let place = (share * (values.len() - 1) as f32).round() as usize;
    *values.select_nth_unstable_by(place, f32::total_cmp).1
}

impl Mask {
    pub fn count(&self) -> usize {
        self.at.par_iter().filter(|&&is| is).count()
    }

    /// The numbers of the texels that are in it.
    pub fn texels(&self) -> impl Iterator<Item = usize> {
        self.at.iter().enumerate().filter_map(|(number, &is)| is.then_some(number))
    }

    /// 1 where it is, and 0 elsewhere.
    pub fn as_map(&self) -> Map {
        self.map(|_, is| f32::from(u8::from(is)))
    }

    /// The steps to the nearest texel that has `value`, across and down.
    fn steps_to(&self, value: bool) -> Vec<u32> {
        const FAR: u32 = u32::MAX / 2;
        let (width, count) = (self.width, self.at.len());
        let mut steps: Vec<u32> = self.at.iter().map(|&is| if is == value { 0 } else { FAR }).collect();
        for number in 0..count {
            let left = if number % width > 0 { steps[number - 1] + 1 } else { FAR };
            let above = if number >= width { steps[number - width] + 1 } else { FAR };
            steps[number] = steps[number].min(left).min(above);
        }
        for number in (0..count).rev() {
            let right = if number % width + 1 < width { steps[number + 1] + 1 } else { FAR };
            let below = if number + width < count { steps[number + width] + 1 } else { FAR };
            steps[number] = steps[number].min(right).min(below);
        }
        steps
    }

    /// With everything that is at most so many steps away from it.
    pub fn grown(&self, by: u32) -> Self {
        let steps = self.steps_to(true);
        self.map(|number, _| steps[number] <= by)
    }

    /// Without everything that is at most so many steps away from what is outside, such as the edge of the texture.
    pub fn shrunk(&self, by: u32) -> Self {
        let steps = self.steps_to(false);
        let (width, height) = (self.width, self.height);
        self.map(|number, _| {
            let (x, y) = (number % width, number / width);
            let edge = x.min(y).min(width - 1 - x).min(height - 1 - y) as u32 + 1;
            steps[number].min(edge) > by
        })
    }

    /// How far each texel is from the nearest one in the mask. Infinite if there is none.
    pub fn distances(&self) -> Map {
        let (width, height) = (self.width, self.height);
        // the squares of the distances down and up first, then the lowest of the parabolas on each row
        let mut squares = vec![f32::INFINITY; self.at.len()];
        for x in 0..width {
            for rows in [Box::new(0..height) as Box<dyn Iterator<Item = usize>>, Box::new((0..height).rev())] {
                let mut steps = f32::INFINITY;
                for y in rows {
                    steps = if self.at[y * width + x] { 0.0 } else { steps + 1.0 };
                    let square = &mut squares[y * width + x];
                    *square = square.min(steps * steps);
                }
            }
        }
        let mut out = Map::new(self.size(), 0.0);
        out.at.par_chunks_mut(width).zip(squares.par_chunks(width)).for_each(|(out, row)| {
            // where each parabola begins to be the lowest one
            let mut lowest: Vec<(usize, f32)> = Vec::new();
            for (x, &square) in row.iter().enumerate().filter(|(_, square)| square.is_finite()) {
                let mut from = f32::NEG_INFINITY;
                while let Some(&(other, began)) = lowest.last() {
                    let (here, there) = (x as f32, other as f32);
                    from = (square + here * here - row[other] - there * there) / (2.0 * (here - there));
                    if from > began {
                        break;
                    }
                    lowest.pop();
                    from = f32::NEG_INFINITY;
                }
                lowest.push((x, from));
            }
            let mut current = 0;
            for (x, out) in out.iter_mut().enumerate() {
                while lowest.get(current + 1).is_some_and(|&(_, from)| from <= x as f32) {
                    current += 1;
                }
                *out = lowest
                    .get(current)
                    .map_or(f32::INFINITY, |&(at, _)| (row[at] + (x as f32 - at as f32).powi(2)).sqrt());
            }
        });
        out
    }

    /// `with_corners`: texels that only touch at a corner hang together too.
    pub fn parts(&self, with_corners: bool) -> Parts {
        let mut of = Plane::new(self.size(), 0_u32);
        let mut bounds = Vec::new();
        let mut waiting = VecDeque::new();
        for first in 0..self.at.len() {
            if !self.at[first] || of.at[first] != 0 {
                continue;
            }
            let number = bounds.len() as u32 + 1;
            let (x, y) = (first % self.width, first / self.width);
            let mut own = Bounds { left: x, top: y, right: x + 1, bottom: y + 1 };
            of.at[first] = number;
            waiting.push_back(first);
            while let Some(texel) = waiting.pop_front() {
                let (x, y) = (texel % self.width, texel / self.width);
                own = Bounds {
                    left: own.left.min(x),
                    top: own.top.min(y),
                    right: own.right.max(x + 1),
                    bottom: own.bottom.max(y + 1),
                };
                for near_y in y.saturating_sub(1)..(y + 2).min(self.height) {
                    for near_x in x.saturating_sub(1)..(x + 2).min(self.width) {
                        let near = near_y * self.width + near_x;
                        let is_beside = with_corners || near_x == x || near_y == y;
                        if is_beside && self.at[near] && of.at[near] == 0 {
                            of.at[near] = number;
                            waiting.push_back(near);
                        }
                    }
                }
            }
            bounds.push(own);
        }
        Parts { of, bounds }
    }

    /// With the holes in it, which are what cannot be reached from the edge of the mask.
    pub fn filled(&self) -> Self {
        let outside = self.map(|_, is| !is).parts(false);
        let mut is_open = vec![false; outside.bounds.len() + 1];
        for (number, &part) in outside.of.at.iter().enumerate() {
            let (x, y) = (number % self.width, number / self.width);
            is_open[part as usize] |= x == 0 || y == 0 || x + 1 == self.width || y + 1 == self.height;
        }
        self.map(|number, is| is || !is_open[outside.of.at[number] as usize])
    }
}

impl Parts {
    /// A part within its bounds.
    pub fn mask(&self, part: usize) -> Mask {
        self.of.part(self.bounds[part]).map(|_, of| of == part as u32 + 1)
    }

    /// How many texels each has.
    pub fn sizes(&self) -> Vec<usize> {
        let mut sizes = vec![0; self.bounds.len()];
        self.of.at.iter().filter(|&&of| of > 0).for_each(|&of| sizes[of as usize - 1] += 1);
        sizes
    }
}

/// Shapes that are drawn with smooth edges: which sixteenths of each texel they cover.
pub struct Drawing {
    parts: Plane<u16>,
}

impl Drawing {
    const SIDE: usize = 4;

    pub fn new(size: [usize; 2]) -> Self {
        Self { parts: Plane::new(size, 0) }
    }

    /// `min`, `max`: what the shape lies between.
    fn add(&mut self, min: [f32; 2], max: [f32; 2], covers: impl Fn(f32, f32) -> bool) {
        let limit = |value: f32, side: usize| (value.max(0.0) as usize).min(side);
        let (left, right) = (limit(min[0].round(), self.parts.width), limit(max[0].round() + 1.0, self.parts.width));
        let (top, bottom) = (limit(min[1].round(), self.parts.height), limit(max[1].round() + 1.0, self.parts.height));
        let place = |texel: usize, part: usize| texel as f32 - 0.5 + (part as f32 + 0.5) / Self::SIDE as f32;
        for y in top..bottom {
            for x in left..right {
                for part in 0..Self::SIDE * Self::SIDE {
                    if covers(place(x, part % Self::SIDE), place(y, part / Self::SIDE)) {
                        self.parts.at[y * self.parts.width + x] |= 1 << part;
                    }
                }
            }
        }
    }

    pub fn line(&mut self, [x0, y0]: [f32; 2], [x1, y1]: [f32; 2], width: f32) {
        let (length, half) = ((x1 - x0).hypot(y1 - y0).max(f32::MIN_POSITIVE), width / 2.0);
        let (across, down) = ((x1 - x0) / length, (y1 - y0) / length);
        // in pieces, as a long slanting line is in few of the texels around it
        let pieces = (length / 16.0).ceil().max(1.0) as usize;
        for piece in 0..pieces {
            let ends = [piece, piece + 1].map(|end| end as f32 / pieces as f32 * length);
            let places = ends.map(|along| [x0 + across * along, y0 + down * along]);
            let min = [0, 1].map(|axis| places[0][axis].min(places[1][axis]) - half);
            let max = [0, 1].map(|axis| places[0][axis].max(places[1][axis]) + half);
            self.add(min, max, |x, y| {
                let (dx, dy) = (x - x0, y - y0);
                (0.0..=length).contains(&(dx * across + dy * down)) && (dx * down - dy * across).abs() <= half
            });
        }
    }

    pub fn dot(&mut self, [x, y]: [f32; 2], radius: f32) {
        let covers = |at_x: f32, at_y: f32| (at_x - x).powi(2) + (at_y - y).powi(2) <= radius * radius;
        self.add([x - radius, y - radius], [x + radius, y + radius], covers);
    }

    /// How much of each texel is covered, 0 to 1.
    pub fn shares(&self) -> Map {
        self.parts.map(|_, parts| parts.count_ones() as f32 / 16.0)
    }
}

/// The smallest shape without dents around some texels, filled. `bounds`: of the plane that it is for.
pub fn hull(points: &[[i64; 2]], [width, height]: [usize; 2]) -> Mask {
    let mut points = points.to_vec();
    points.sort_unstable();
    points.dedup();
    let turn = |a: [i64; 2], b: [i64; 2], c: [i64; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let half = |points: &mut dyn Iterator<Item = &[i64; 2]>| {
        let mut corners: Vec<[i64; 2]> = Vec::new();
        for &point in points {
            while corners.len() > 1 && turn(corners[corners.len() - 2], corners[corners.len() - 1], point) <= 0 {
                corners.pop();
            }
            corners.push(point);
        }
        corners.pop();
        corners
    };
    let mut corners = half(&mut points.iter());
    corners.extend(half(&mut points.iter().rev()));
    Mask::of([width, height], |number| {
        let point = [(number % width) as i64, (number / width) as i64];
        corners.len() > 2 && (0..corners.len()).all(|i| turn(corners[i], corners[(i + 1) % corners.len()], point) >= 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(rows: &[&str]) -> Mask {
        let at = rows.iter().flat_map(|row| row.bytes()).map(|byte| byte == b'#').collect();
        Mask { width: rows[0].len(), height: rows.len(), at }
    }

    fn rows(mask: &Mask) -> Vec<String> {
        mask.at.chunks(mask.width).map(|row| row.iter().map(|&is| if is { '#' } else { '.' }).collect()).collect()
    }

    #[test]
    fn masks_grow_shrink_and_are_filled() {
        let one = mask(&[".....", ".....", "..#..", ".....", "....."]);
        assert_eq!(rows(&one.grown(1)), [".....", "..#..", ".###.", "..#..", "....."]);
        assert_eq!(rows(&one.grown(2).shrunk(1)), rows(&one.grown(1)));
        assert_eq!(rows(&mask(&["###", "###", "###"]).shrunk(1)), ["...", ".#.", "..."], "the edge is outside");
        let ring = mask(&["####.", "#..#.", "#..#.", "####.", "....#"]);
        assert_eq!(rows(&ring.filled()), ["####.", "####.", "####.", "####.", "....#"]);
        assert_eq!((ring.parts(true).bounds.len(), ring.parts(false).bounds.len()), (1, 2));
        let small = ring.parts(false);
        assert_eq!((small.sizes(), small.mask(1).at), (vec![12, 1], vec![true]));
    }

    #[test]
    fn distances_are_as_the_crow_flies() {
        let some = mask(&["#......", ".......", ".......", "......#"]);
        let distances = some.distances();
        for (number, distance) in distances.at.iter().enumerate() {
            let (x, y) = ((number % 7) as f32, (number / 7) as f32);
            let wanted = x.hypot(y).min((x - 6.0).hypot(y - 3.0));
            assert!((distance - wanted).abs() < 1e-4, "{x} {y}: {distance}, not {wanted}");
        }
        assert!(mask(&["..."]).distances().at.iter().all(|distance| distance.is_infinite()));
    }

    #[test]
    fn slopes_and_curves_are_those_of_the_map() {
        let size = [40, 30];
        let map = Map::of(size, |number| {
            let (x, y) = ((number % 40) as f32, (number / 40) as f32);
            3.0 * x + 0.5 * y * y
        });
        let at = 15 * 40 + 20;
        let near = |map: Map, wanted: f32| assert!((map.at[at] - wanted).abs() < 0.05, "{} {wanted}", map.at[at]);
        near(map.bent(1.0, [Order::Slope, Order::Value]), 3.0);
        near(map.bent(1.0, [Order::Value, Order::Slope]), 15.0);
        near(map.bent(1.0, [Order::Value, Order::Curve]), 1.0);
        near(Map::new(size, 2.0).sums(3), 18.0);
        assert_eq!(percentile(vec![3.0, 1.0, 2.0], 0.5), 2.0);
    }

    #[test]
    fn what_is_drawn_has_its_width() {
        let mut drawing = Drawing::new([64, 64]);
        drawing.line([10.0, 10.0], [50.0, 40.0], 2.0);
        let area: f32 = drawing.shares().at.iter().sum();
        assert!((area - 100.0).abs() < 4.0, "{area}");
        let mut drawing = Drawing::new([64, 64]);
        drawing.dot([20.3, 20.0], 3.0);
        let area: f32 = drawing.shares().at.iter().sum();
        assert!((area - 28.3).abs() < 1.5, "{area}");
        let hull = hull(&[[1, 1], [5, 1], [3, 2], [1, 5], [5, 5]], [8, 8]);
        assert_eq!(hull.count(), 25);
    }
}

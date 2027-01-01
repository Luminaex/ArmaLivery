//! What is moved, scaled or turned catches where it is straight: at the borders of the texture, at the edges and the middle of
//! the UV panel it lies on, at other texts and pictures, at their sizes, and at certain angles. The nearest counts, and only
//! when it is a few points away; a border goes before anything else. Holding Ctrl turns it off.
//!
//! Places only catch in the UV view, where they are on one plane. A panel counts as the upright rectangle around it, so the
//! edges of what is turned by anything but quarter turns have nothing to meet; its middle still has. What is larger than the
//! panel under its middle covers others too and does not lie on that one, so it is not caught by it.

use std::f32::consts::{FRAC_PI_2, PI};

use glam::{Mat2, Vec2, Vec3};
use paint_core::{WALL, upright};

use crate::canvas::Target;
use crate::placing::PlacedBox;
use crate::selecting::Sight;
use crate::strokes::Scene;
use crate::transforming::Held;

/// Points. It catches from this far away, however large the view shows it.
const REACH: f32 = 6.0;
/// With Shift it turns by multiples of this, and without it catches there.
const TURN_STEP: f32 = PI / 12.0;
/// It never catches angles further away than this, or there would be little left between them.
const TURN_REACH: f32 = PI / 90.0;
/// Of a side's length: what leans by less is not turned.
const STRAIGHT: f32 = 1e-3;
/// As a share of a length: what differs by less is the same.
const SAME: f32 = 1e-4;
/// Texels. Edges this close to each other have met.
const MET: f32 = 0.02;
/// Points. A guide is this much longer than what it goes along, at both ends.
const LONGER: f32 = 14.0;
/// How well the places under an item must agree on what is level there: 1 is wholly.
const AGREED: f32 = 0.98;

/// Shows what something was caught by.
#[derive(Debug, Clone, PartialEq)]
pub struct Guide {
    /// On the target.
    pub line: [Vec3; 2],
    pub label: Option<String>,
}

pub struct Snapping<'a> {
    pub scene: &'a Scene<'a>,
    pub sight: &'a Sight<'a>,
    /// The texts and pictures on the same target that do not move with it.
    pub others: &'a [PlacedBox],
}

/// A line that something can meet, across the direction `axis`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Mark {
    axis: usize,
    at: f32,
    /// Whether the start, the middle and the end of something can meet it.
    meets: [bool; 3],
    /// From where to where it goes.
    span: [f32; 2],
}

/// The upright rectangle around something flat on a texture.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    min: Vec2,
    max: Vec2,
    /// Its edges are those of the thing itself.
    is_straight: bool,
}

impl Bounds {
    fn of(corners: [Vec3; 4]) -> Self {
        let corners = corners.map(Vec3::truncate);
        let side = corners[1] - corners[0];
        Self {
            min: corners.into_iter().fold(Vec2::INFINITY, Vec2::min),
            max: corners.into_iter().fold(Vec2::NEG_INFINITY, Vec2::max),
            is_straight: side.abs().min_element() <= STRAIGHT * side.length(),
        }
    }

    /// Start, middle and end.
    fn along(&self, axis: usize) -> [f32; 3] {
        [self.min[axis], (self.min[axis] + self.max[axis]) / 2.0, self.max[axis]]
    }

    fn size(&self, axis: usize) -> f32 {
        self.max[axis] - self.min[axis]
    }

    /// `is_panel`: only the inside of its edges is met, and not the outside.
    fn marks(&self, is_panel: bool) -> impl Iterator<Item = Mark> {
        let edges = if is_panel { [[true, false, false], [false, false, true]] } else { [[true, false, true]; 2] };
        let meets = [edges[0], [false, true, false], edges[1]];
        let all = (0..2).flat_map(move |axis| (0..3).map(move |place| (axis, place)));
        let marks = all.map(move |(axis, place)| Mark {
            axis,
            at: self.along(axis)[place],
            meets: meets[place],
            span: [self.min[1 - axis], self.max[1 - axis]],
        });
        marks.filter(|mark| self.is_straight || mark.meets[1])
    }

    /// Whether something of this size has room in it, give or take `slack`.
    fn has_room(&self, item: &Bounds, slack: f32) -> bool {
        [0, 1].into_iter().all(|axis| item.size(axis) <= self.size(axis) + slack)
    }

    /// How far each place that can meet a mark is from it.
    fn ways(&self, mark: &Mark) -> impl Iterator<Item = f32> {
        let places = self.along(mark.axis).into_iter().zip(mark.meets).enumerate();
        let at = mark.at;
        places
            .filter(|(place, (_, meets))| *meets && (self.is_straight || *place == 1))
            .map(move |(_, (now, _))| at - now)
    }

    /// The way to the nearest marks, for each direction to one. `reach`: how far they may be, in texels.
    fn way(&self, marks: &[Mark], reach: f32) -> [Option<f32>; 2] {
        [0, 1].map(|axis| {
            let ways = marks.iter().filter(|mark| mark.axis == axis).flat_map(|mark| self.ways(mark));
            ways.filter(|way| way.abs() <= reach).min_by(|a, b| a.abs().total_cmp(&b.abs()))
        })
    }

    /// As [`Self::way`], to one of the borders if there is one within reach.
    fn way_first(&self, borders: &[Mark], marks: &[Mark], reach: f32) -> [Option<f32>; 2] {
        let (to_border, to_mark) = (self.way(borders, reach), self.way(marks, reach));
        [0, 1].map(|axis| to_border[axis].or(to_mark[axis]))
    }

    /// How many times as large it is when its edges meet the marks, about `middle`.
    fn factors(&self, marks: &[Mark], middle: Vec2) -> Vec<f32> {
        let edges = marks.iter().flat_map(|mark| {
            let ends = [(self.min, mark.meets[0]), (self.max, mark.meets[2])].into_iter().filter(|(_, meets)| *meets);
            ends.map(|(end, _)| (end[mark.axis] - middle[mark.axis], mark.at - middle[mark.axis]))
        });
        let edges = edges.filter(|(now, wanted)| self.is_straight && now * wanted > 0.0);
        edges.map(|(now, wanted)| wanted / now).collect()
    }
}

/// A move to where two gaps between items in a row or a column are the same.
#[derive(Debug, Clone, Copy)]
struct Gap {
    way: f32,
    /// The gap between two others that is repeated, or `None` when it lies in the middle between two.
    beside: Option<[f32; 2]>,
    /// The edges of the neighbours that face the item.
    before: Option<f32>,
    after: Option<f32>,
}

impl Gap {
    /// The two gaps, once `item` has been moved there.
    fn spans(&self, item: &Bounds, axis: usize) -> impl Iterator<Item = [f32; 2]> {
        let before = self.before.map(|end| [end, item.min[axis]]);
        let after = self.after.map(|start| [item.max[axis], start]);
        [before, after, self.beside].into_iter().flatten()
    }
}

/// The nearest move along `axis` that makes the gaps beside `item` as those of its neighbours: in the middle between two, or
/// after two or before two with the gap that they have. Only what lies level with it counts.
fn equal_gap(item: &Bounds, others: &[Bounds], axis: usize) -> Option<Gap> {
    let across = 1 - axis;
    let level = |a: &Bounds, b: &Bounds| a.min[across] < b.max[across] && b.min[across] < a.max[across];
    let middle = |b: &Bounds| b.min[axis] + b.max[axis];
    let before = |of: &Bounds| {
        let found = others.iter().filter(|o| level(o, of) && middle(o) < middle(of) && o.max[axis] < of.max[axis]);
        found.max_by(|a, b| a.max[axis].total_cmp(&b.max[axis]))
    };
    let after = |of: &Bounds| {
        let found = others.iter().filter(|o| level(o, of) && middle(o) > middle(of) && o.min[axis] > of.min[axis]);
        found.min_by(|a, b| a.min[axis].total_cmp(&b.min[axis]))
    };
    let (left, right, size) = (before(item), after(item), item.size(axis));
    let mut found = Vec::new();
    if let (Some(left), Some(right)) = (left, right)
        && right.min[axis] - left.max[axis] > size
    {
        let min = (left.max[axis] + right.min[axis] - size) / 2.0;
        let way = min - item.min[axis];
        found.push(Gap { way, beside: None, before: Some(left.max[axis]), after: Some(right.min[axis]) });
    }
    if let Some((left, further)) = left.and_then(|left| Some((left, before(left)?))) {
        let gap = [further.max[axis], left.min[axis]];
        if gap[1] > gap[0] {
            let way = left.max[axis] + (gap[1] - gap[0]) - item.min[axis];
            found.push(Gap { way, beside: Some(gap), before: Some(left.max[axis]), after: None });
        }
    }
    if let Some((right, further)) = right.and_then(|right| Some((right, after(right)?))) {
        let gap = [right.max[axis], further.min[axis]];
        if gap[1] > gap[0] {
            let way = right.min[axis] - (gap[1] - gap[0]) - item.max[axis];
            found.push(Gap { way, beside: Some(gap), before: None, after: Some(right.min[axis]) });
        }
    }
    found.into_iter().min_by(|a, b| a.way.abs().total_cmp(&b.way.abs()))
}

/// Which way is straight on the vehicle: clockwise from the right on the texture or, on the model, from what is right there.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Level {
    angle: f32,
    /// On what is level itself, such as a roof, there is only the direction of the vehicle.
    is_wall: bool,
}

/// The one angle that several agree on, all of them up to quarter turns; `None` when they do not.
fn agreed(angles: &[f32]) -> Option<f32> {
    let sum: Vec2 = angles.iter().map(|angle| Vec2::from_angle(angle * 4.0)).sum();
    (!angles.is_empty() && sum.length() >= AGREED * angles.len() as f32).then(|| sum.to_angle() / 4.0)
}

/// The angle to use instead of `turn`, and whether it is the level one. `levels`: a turn that is level; quarter turns from
/// there are too.
fn caught_turn(turn: f32, level: Option<f32>, reach: f32) -> Option<(f32, bool)> {
    let step = ((turn / TURN_STEP).round() * TURN_STEP, false);
    let level = level.map(|level| (level + ((turn - level) / FRAC_PI_2).round() * FRAC_PI_2, true));
    // the same angle is called level
    let is_level_nearer = level.filter(|level| (level.0 - turn).abs() <= (step.0 - turn).abs() + SAME);
    Some(is_level_nearer.unwrap_or(step)).filter(|(caught, _)| (caught - turn).abs() <= reach)
}

/// The one of the factors in `found` that is nearest to `factor`. `corner`: how far the corners are from the middle. They move
/// with the pointer, and no more than `reach`, however little an edge does.
fn caught_factor(found: Vec<f32>, factor: f32, corner: f32, reach: f32) -> Option<f32> {
    let away = |found: &f32| (found - factor).abs() * corner;
    found.into_iter().filter(|found| away(found) <= reach).min_by(|a, b| away(a).total_cmp(&away(b)))
}

fn sides(corners: [Vec3; 4]) -> [[Vec3; 2]; 2] {
    [[corners[0], corners[1]], [corners[1], corners[2]]]
}

fn length([from, to]: [Vec3; 2]) -> f32 {
    from.distance(to)
}

impl Snapping<'_> {
    /// Points on the view for a length on the target, where something is.
    fn scale(&self, corners: [Vec3; 4]) -> Option<f32> {
        let seen = |[from, to]: [Vec3; 2]| Some(self.sight.at(from)?.distance(self.sight.at(to)?) / from.distance(to));
        let [across, down] = sides(corners).map(seen);
        Some(across?.max(down?)).filter(|scale| scale.is_finite() && *scale > 0.0)
    }

    /// The borders of the texture, met from the inside.
    fn borders(&self, slot: usize) -> Vec<Mark> {
        let [width, height] = self.scene.model.slots[slot].size;
        let texture = Bounds { min: Vec2::ZERO, max: Vec2::new(width as f32, height as f32), is_straight: true };
        texture.marks(true).filter(|mark| !mark.meets[1]).collect()
    }

    /// The panel that something lies on. `reach`: in texels.
    fn panel(&self, slot: usize, item: &Bounds, reach: f32) -> Option<Bounds> {
        let middle = (item.min + item.max) / 2.0;
        let [min, max] = self.scene.surface.island_bounds(slot, middle, |number| self.scene.shows(number))?;
        Some(Bounds { min, max, is_straight: true }).filter(|panel| panel.has_room(item, reach))
    }

    fn marks(&self, panel: Option<Bounds>) -> Vec<Mark> {
        let others = self.others.iter().map(|other| Bounds::of(other.corners()));
        panel
            .iter()
            .flat_map(|panel| panel.marks(true))
            .chain(others.flat_map(|other| other.marks(false).collect::<Vec<_>>()))
            .collect()
    }

    /// Along the marks that something has met.
    fn met(&self, item: &Bounds, marks: &[Mark], scale: f32) -> Vec<Guide> {
        let marks = marks.iter().filter(|mark| item.ways(mark).any(|way| way.abs() < MET));
        marks.map(|mark| along(mark, item, scale)).collect()
    }

    pub fn moved<P: Held>(&self, held: P) -> (P, Vec<Guide>) {
        let corners = held.corners();
        let (Target::Texture(slot), false, Some(scale)) = (held.target(), self.sight.is_free, self.scale(corners))
        else {
            return (held, Vec::new());
        };
        let mut item = Bounds::of(corners);
        let reach = REACH / scale;
        let (borders, mut marks) = (self.borders(slot), self.marks(self.panel(slot, &item, reach)));
        let mut ways = item.way_first(&borders, &marks, reach);
        // where an edge or a middle is as near, that counts
        let others: Vec<_> = self.others.iter().map(|other| Bounds::of(other.corners())).collect();
        let gaps = [0, 1].map(|axis| {
            let gap = equal_gap(&item, &others, axis).filter(|gap| gap.way.abs() <= reach);
            gap.filter(|gap| ways[axis].is_none_or(|way| gap.way.abs() < way.abs() - MET))
        });
        for axis in 0..2 {
            ways[axis] = gaps[axis].map(|gap| gap.way).or(ways[axis]);
        }
        let way = Vec2::from(ways.map(|way| way.unwrap_or(0.0)));
        (item.min, item.max) = (item.min + way, item.max + way);
        marks.extend(borders);
        marks.retain(|mark| ways[mark.axis].is_some());
        let mut guides = self.met(&item, &marks, scale);
        for (axis, gap) in gaps.into_iter().enumerate().filter_map(|(axis, gap)| Some((axis, gap?))) {
            // across both gaps that are the same now, through the middle of the item
            let across = (item.min[1 - axis] + item.max[1 - axis]) / 2.0;
            for [from, to] in gap.spans(&item, axis) {
                let line = [from, to].map(|at| {
                    let mut place = Vec3::ZERO;
                    (place[axis], place[1 - axis]) = (at, across);
                    place
                });
                guides.push(Guide { line, label: None });
            }
        }
        (held.shifted(way.extend(0.0)), guides)
    }

    /// About `anchor`, which stays. It also catches where it is as wide or as high as the panel or as another item: then it
    /// only has to be moved to fill the one or to match the other. `held`: which of width and height the handle changes.
    /// `is_linked`: both change by the same.
    pub fn scaled<P: Held>(
        &self,
        start: &P,
        factor: Vec2,
        anchor: Vec2,
        held: [bool; 2],
        is_linked: bool,
    ) -> (P, Vec<Guide>) {
        let corners = start.corners();
        let settle = |held: P| if anchor == Vec2::ZERO { held } else { held.settled(self.scene) };
        let free = settle(start.resized(factor, anchor));
        let Some(scale) = self.scale(corners).filter(|_| !self.sight.is_free) else { return (free, Vec::new()) };
        let (item, own) = (Bounds::of(corners), sides(corners));
        let slot = if let Target::Texture(slot) = start.target() { Some(slot) } else { None };
        let (reach, now) = (REACH / scale, Bounds::of(free.corners()));
        let panel = slot.filter(|_| item.is_straight).and_then(|slot| self.panel(slot, &now, reach));
        let borders = slot.map_or_else(Vec::new, |slot| self.borders(slot));
        let mut marks = if slot.is_some() { self.marks(panel) } else { Vec::new() };
        let across = corners[0].lerp(corners[1], (anchor.x + 1.0) / 2.0);
        let down = corners[3].lerp(corners[2], (anchor.x + 1.0) / 2.0);
        let pivot = across.lerp(down, (anchor.y + 1.0) / 2.0);
        let others: Vec<_> = self.others.iter().map(|other| sides(other.corners())).collect();

        // the factor that is caught, of a side of the box (0 wide, 1 high) or, when both change by the same, of all
        let caught = |side: Option<usize>, factor: f32, away: f32| {
            // the direction on the texture that the side goes in
            let axis = side.map(|side| {
                let way = own[side][1] - own[side][0];
                usize::from(way.y.abs() > way.x.abs())
            });
            let on_axis =
                |marks: &[Mark]| marks.iter().filter(|m| axis.is_none_or(|a| m.axis == a)).copied().collect::<Vec<_>>();
            let mut found = item.factors(&on_axis(&marks), pivot.truncate());
            let axes = axis.map_or(vec![0, 1], |axis| vec![axis]);
            found.extend(panel.iter().flat_map(|panel| axes.iter().map(|&a| panel.size(a) / item.size(a))));
            let numbers = side.map_or(vec![0, 1], |side| vec![side]);
            found.extend(others.iter().flat_map(|other| numbers.iter().map(|&n| length(other[n]) / length(own[n]))));
            let nearest = |found| caught_factor(found, factor, away, reach);
            nearest(item.factors(&on_axis(&borders), pivot.truncate())).or_else(|| nearest(found))
        };
        let factor = if is_linked {
            let away = corners.iter().map(|corner| corner.distance(pivot)).fold(0.0, f32::max);
            caught(None, factor.x, away).map(Vec2::splat)
        } else {
            let mut to = factor;
            let mut is_caught = false;
            for side in (0..2).filter(|&side| held[side]) {
                let away = length(own[side]) * if anchor[side] == 0.0 { 0.5 } else { 1.0 };
                if let Some(found) = caught(Some(side), factor[side], away) {
                    (to[side], is_caught) = (found, true);
                }
            }
            is_caught.then_some(to)
        };
        let Some(factor) = factor else { return (free, Vec::new()) };

        let resized = settle(start.resized(factor, anchor));
        let (item, own) = (Bounds::of(resized.corners()), sides(resized.corners()));
        marks.extend(borders);
        let mut guides = self.met(&item, &marks, scale);
        if let Some(panel) = panel {
            let is_filled = |axis: &usize| (item.size(*axis) - panel.size(*axis)).abs() < MET;
            let filled = [0, 1].into_iter().filter(is_filled);
            let edges =
                filled.flat_map(|axis| panel.marks(true).filter(move |mark| mark.axis == axis && !mark.meets[1]));
            guides.extend(edges.map(|mark| along(&mark, &item, scale)));
        }
        for (other, side) in others.iter().flat_map(|other| [(other, 0), (other, 1)]) {
            if (length(own[side]) / length(other[side]) - 1.0).abs() < SAME {
                guides.extend([own[side], other[side]].map(|line| Guide { line, label: None }));
            }
        }
        (resized, guides)
    }

    /// `radius`: how far the pointer is from the middle, in points.
    pub fn turned<P: Held>(&self, start: &P, turn: f32, radius: f32) -> (P, Vec<Guide>) {
        let level = self.level(start).filter(|_| !self.sight.snap);
        let reach = match (self.sight.snap, self.sight.is_free) {
            (true, _) => f32::INFINITY,
            (_, true) => return (start.turned(turn), Vec::new()),
            _ => (REACH / radius.max(1.0)).min(TURN_REACH),
        };
        let level_turn = level.map(|level| start.turn() + level.angle - angle_of(start));
        let Some((turn, is_level)) = caught_turn(turn, level_turn, reach) else {
            return (start.turned(turn), Vec::new());
        };
        let held = start.turned(turn);
        let label = match level.filter(|_| is_level) {
            Some(Level { is_wall: true, .. }) => "Level".to_owned(),
            Some(_) => "Straight".to_owned(),
            None => format!("{:.0}°", turn.to_degrees().rem_euclid(360.0)),
        };
        let corners = held.corners();
        let (middle, half) = ((corners[0] + corners[2]) / 2.0, (corners[1] - corners[0]) * 0.75);
        (held, vec![Guide { line: [middle - half, middle + half], label: Some(label) }])
    }

    /// `None` where the places under it do not agree, as on a dome, or most of them are on no part.
    fn level(&self, held: &impl Held) -> Option<Level> {
        let Target::Texture(slot) = held.target() else {
            return Some(Level { angle: 0.0, is_wall: held.middle().1.y.abs() < WALL });
        };
        let corners = held.corners();
        let middle = (corners[0] + corners[2]) / 2.0;
        let places = [middle].into_iter().chain(corners.map(|corner| middle.midpoint(corner)));
        let (mut angles, mut walls, mut found) = (Vec::new(), 0, 0);
        for place in places {
            let lifted = self.scene.surface.lift(slot, place.truncate(), 1.0, |number| self.scene.shows(number));
            found += usize::from(!lifted.is_empty());
            for lifted in lifted {
                let [across, down] = lifted.steps;
                // the way on the texture that is right on the model
                let right = upright(lifted.normal)[0];
                let (aa, dd, ad) = (across.length_squared(), down.length_squared(), across.dot(down));
                let on_texture = Mat2::from_cols_array(&[aa, ad, ad, dd]).inverse();
                angles.push((on_texture * Vec2::new(right.dot(across), right.dot(down))).to_angle());
                walls += usize::from(lifted.normal.y.abs() < WALL);
            }
        }
        let angle = agreed(&angles).filter(|_| found >= 3)?;
        Some(Level { angle, is_wall: walls * 2 >= angles.len() })
    }
}

/// How far the upper side of something is turned, as [`Level`] has it.
fn angle_of(held: &impl Held) -> f32 {
    let corners = held.corners();
    let side = corners[1] - corners[0];
    let [right, down] = match held.target() {
        Target::Texture(_) => [Vec3::X, Vec3::Y],
        Target::Model => upright(held.middle().1),
    };
    side.dot(down).atan2(side.dot(right))
}

/// Along a mark and past the item that has met it.
fn along(mark: &Mark, item: &Bounds, scale: f32) -> Guide {
    let across = 1 - mark.axis;
    let ends =
        [mark.span[0].min(item.min[across]) - LONGER / scale, mark.span[1].max(item.max[across]) + LONGER / scale];
    let line = ends.map(|end| {
        let mut at = Vec3::ZERO;
        (at[mark.axis], at[across]) = (mark.at, end);
        at
    });
    Guide { line, label: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REACH: f32 = 4.0;

    fn bounds(min: [f32; 2], max: [f32; 2]) -> Bounds {
        Bounds { min: min.into(), max: max.into(), is_straight: true }
    }

    /// Of a panel of 200 x 100 texels.
    fn panel() -> Vec<Mark> {
        bounds([100.0, 100.0], [300.0, 200.0]).marks(true).collect()
    }

    #[test]
    fn what_is_moved_meets_the_nearest_edge_or_middle_of_its_panel() {
        let way = |item: Bounds| item.way(&panel(), REACH);
        assert_eq!(way(bounds([103.0, 115.0], [150.0, 155.0])), [Some(-3.0), None]);
        assert_eq!(way(bounds([210.0, 157.0], [302.0, 197.0])), [Some(-2.0), Some(3.0)]);
        assert_eq!(way(bounds([105.0, 110.0], [285.0, 180.0])), [None; 2], "too far away");
        assert_eq!(way(bounds([172.0, 110.0], [232.0, 170.0])), [Some(-2.0), None], "the middle");
        assert_eq!(way(bounds([302.0, 110.0], [340.0, 170.0])), [None; 2], "not from outside");
        // of a turned one only the middle counts
        let turned = Bounds { is_straight: false, ..bounds([101.0, 121.0], [181.0, 181.0]) };
        assert_eq!(way(turned), [None, Some(-1.0)]);
    }

    #[test]
    fn what_is_moved_keeps_the_gaps_of_its_neighbours() {
        let others = [bounds([0.0, 0.0], [10.0, 10.0]), bounds([30.0, 0.0], [40.0, 10.0])];
        let way = |item: Bounds| equal_gap(&item, &others, 0).map(|gap| gap.way);
        assert_eq!(way(bounds([61.0, 2.0], [71.0, 12.0])), Some(-1.0), "as far after the two as they are apart");
        assert_eq!(way(bounds([16.0, 2.0], [26.0, 12.0])), Some(-1.0), "in the middle between them");
        assert_eq!(way(bounds([61.0, 50.0], [71.0, 60.0])), None, "not level with them");
    }

    #[test]
    fn a_border_of_the_texture_goes_before_a_nearer_edge() {
        let edges = |bounds: Bounds| bounds.marks(true).filter(|mark| !mark.meets[1]).collect::<Vec<_>>();
        let (borders, panel) = (edges(bounds([0.0; 2], [512.0; 2])), edges(bounds([3.0, 9.0], [500.0, 300.0])));
        let way = |min: [f32; 2]| bounds(min, [200.0, 200.0]).way_first(&borders, &panel, REACH);
        assert_eq!(way([2.5, 8.0]), [Some(-2.5), Some(1.0)], "the panel where no border is near");
        assert_eq!(way([-3.0, 4.5]), [Some(3.0), None], "from outside too");
    }

    #[test]
    fn only_what_has_room_in_a_panel_lies_on_it() {
        let panel = bounds([35.0, 923.0], [2043.0, 1544.0]);
        let has_room = |min, max| panel.has_room(&bounds(min, max), REACH);
        assert!(has_room([100.0, 950.0], [400.0, 1200.0]) && has_room([33.0, 921.0], [2043.0, 1544.0]));
        assert!(!has_room([35.0, 170.0], [1960.0, 1770.0]), "covers the panels around it");
    }

    #[test]
    fn what_is_moved_meets_other_items_from_both_sides() {
        let other = bounds([100.0, 100.0], [140.0, 120.0]);
        let way = |item: Bounds, other: Bounds| item.way(&other.marks(false).collect::<Vec<_>>(), REACH);
        assert_eq!(way(bounds([142.0, 103.0], [190.0, 153.0]), other), [Some(-2.0), Some(-3.0)], "beside it");
        assert_eq!(way(bounds([105.0, 300.0], [137.0, 310.0]), other), [Some(-1.0), None], "under its middle");
        let turned = Bounds { is_straight: false, ..other };
        assert_eq!(way(bounds([142.0, 300.0], [190.0, 310.0]), turned), [None; 2]);
        assert_eq!(way(bounds([108.0, 300.0], [134.0, 310.0]), turned), [Some(-1.0), None]);
    }

    #[test]
    fn the_edges_of_what_is_scaled_meet_those_of_its_panel() {
        // 40 x 20 texels, its middle 50 from the left and 40 from the top edge
        let (item, middle) = (bounds([130.0, 130.0], [170.0, 150.0]), Vec2::new(150.0, 140.0));
        let mut found = item.factors(&panel(), middle);
        found.sort_by(f32::total_cmp);
        assert_eq!(found, [2.5, 4.0, 6.0, 7.5], "left, top, bottom and right");
        assert!(Bounds { is_straight: false, ..item }.factors(&panel(), middle).is_empty());
    }

    #[test]
    fn a_size_is_caught_by_how_far_the_corner_is_from_it() {
        // 200 x 16 texels: its height hardly changes while the pointer goes a long way
        let caught = |factor: f32| caught_factor(vec![1.0, 1.625], factor, 100.0, REACH);
        assert_eq!([caught(0.97), caught(1.03), caught(1.6)], [Some(1.0), Some(1.0), Some(1.625)]);
        assert_eq!([caught(0.9), caught(1.3), caught(2.0)], [None; 3]);
    }

    #[test]
    fn angles_are_caught_at_steps_and_where_it_is_level() {
        let caught = |degrees: f32, level: Option<f32>| {
            let caught = caught_turn(degrees.to_radians(), level.map(f32::to_radians), TURN_REACH);
            caught.map(|(turn, is_level)| (turn.to_degrees().round(), is_level))
        };
        assert_eq!(
            [caught(1.5, None), caught(43.5, None), caught(-91.0, None)].map(|c| c.unwrap().0),
            [0.0, 45.0, -90.0]
        );
        assert_eq!([caught(3.0, None), caught(52.0, None)], [None; 2], "between them it turns freely");
        assert_eq!([caught(8.0, Some(7.0)), caught(96.0, Some(7.0))], [Some((7.0, true)), Some((97.0, true))]);
        assert_eq!([caught(1.0, Some(0.0)), caught(15.0, Some(0.0))], [Some((0.0, true)), Some((15.0, false))]);
        assert_eq!(caught_turn(0.2, None, f32::INFINITY).unwrap().0, TURN_STEP, "with Shift from anywhere");
    }

    #[test]
    fn what_is_level_is_known_where_the_places_agree() {
        let agreed = |degrees: &[f32]| {
            let angles: Vec<_> = degrees.iter().map(|angle| angle.to_radians()).collect();
            agreed(&angles).map(|angle| angle.to_degrees().round())
        };
        // upside down on the other side of the model it is as level
        assert_eq!(agreed(&[10.0, 11.0, -170.0, 101.0, 9.0]), Some(10.0));
        assert_eq!([agreed(&[0.0, 20.0, 40.0]), agreed(&[])], [None; 2]);
    }
}

//! What a layer adds to its paint: an outline and a shadow under it, and a change of its colours.
//!
//! Outline and shadow are measured on the surface of the model, in metres, not on the textures. So they go on across UV
//! seams and from slot to slot, whatever the layout. What is close but faces another way does not get any.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Weak};

use glam::{IVec3, Vec3};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::blend::over;
use crate::surface::Surface;
use crate::texels::{Ball, by_tile, visit, visit_covered};
use crate::tiles::{Pixel, TILE, TILE_PIXELS, Tile, Tiles, on_slots, tiles_across};
use crate::tip::upright;

/// Paint that is less opaque than this has no outline, so that the soft edge of a brush does not get one of its own.
const SOLID: u8 = 128;
/// Two places belong to the same surface when their directions have at least this much in common (cosine of the angle).
const SAME_SIDE: f32 = -0.25;
/// Metres. A place this close to the edge of the paint is beside it even if it is higher or lower.
const CLOSE: f32 = 0.003;
/// A shadow fades like a bell curve that is cut off here, in standard deviations, and this much of it is left then.
const CUT_OFF: f32 = 2.5;
const LEFT_BY_CUT: f32 = 0.956;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    pub outline: Option<OutlineEffect>,
    pub shadow: Option<ShadowEffect>,
    /// Degrees round the colour circle.
    pub hue: f32,
    /// From -1 (grey) to 1.
    pub saturation: f32,
    /// From -1 (black) to 1 (white).
    pub brightness: f32,
}

/// Around the paint, outside of it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OutlineEffect {
    pub colour: [u8; 3],
    /// Metres.
    pub width: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ShadowEffect {
    pub colour: [u8; 3],
    pub opacity: f32,
    /// Where it falls as one looks at the surface: radians clockwise from the right.
    pub direction: f32,
    /// Metres.
    pub distance: f32,
    /// How wide its edge is, in metres.
    pub softness: f32,
}

impl Default for OutlineEffect {
    fn default() -> Self {
        Self { colour: [255; 3], width: 0.01 }
    }
}

impl Default for ShadowEffect {
    fn default() -> Self {
        Self { colour: [0; 3], opacity: 0.6, direction: std::f32::consts::FRAC_PI_4, distance: 0.02, softness: 0.015 }
    }
}

/// Outline and shadow of a layer, worked out for the paint and the settings it had then.
#[derive(Clone)]
pub(crate) struct Under {
    /// What it was measured on: another variant of the model may have other parts next to the paint.
    surface: Weak<Surface>,
    paint: Vec<Tiles>,
    settings: (Option<OutlineEffect>, Option<ShadowEffect>),
    pub tiles: Vec<Tiles>,
}

/// A place on the surface.
#[derive(Clone, Copy)]
struct Point {
    at: Vec3,
    normal: Vec3,
    /// For the edge of the paint: how far outside of the place it is, in metres. For a shadow: how much paint there is, as
    /// an area.
    amount: f32,
}

/// Points, sorted so that the ones near a place are found quickly.
struct Cloud {
    points: Vec<Point>,
    nodes: Vec<Node>,
}

struct Node {
    min: Vec3,
    max: Vec3,
    /// The points of a leaf, or the numbers of two nodes.
    start: usize,
    end: usize,
    is_leaf: bool,
}

impl Effects {
    pub(crate) fn has_under(&self) -> bool {
        self.outline.is_some() || self.shadow.is_some()
    }

    pub(crate) fn has_colours(&self) -> bool {
        (self.hue, self.saturation, self.brightness) != (0.0, 0.0, 0.0)
    }

    pub fn is_none(&self) -> bool {
        !self.has_under() && !self.has_colours()
    }

    /// Changes a colour of the paint: first its hue and saturation, then its brightness.
    pub(crate) fn recoloured(&self, [r, g, b, alpha]: Pixel) -> Pixel {
        let colour = Vec3::new(r.into(), g.into(), b.into()) / 255.0;
        let (low, high) = (colour.min_element(), colour.max_element());
        let (lightness, chroma) = ((low + high) / 2.0, high - low);
        let mut out = colour;
        if chroma > 0.0 {
            let sextant = if high == colour.x {
                (colour.y - colour.z) / chroma
            } else if high == colour.y {
                (colour.z - colour.x) / chroma + 2.0
            } else {
                (colour.x - colour.y) / chroma + 4.0
            };
            let sextant = (sextant + self.hue / 60.0).rem_euclid(6.0);
            // no colour is further from grey than its lightness allows
            let most = 1.0 - (2.0 * lightness - 1.0).abs();
            let chroma = (chroma * (1.0 + self.saturation)).min(most);
            let ramp = |shift: f32| {
                let place = (sextant + shift).rem_euclid(6.0);
                (2.0 - (place - 3.0).abs()).clamp(0.0, 1.0)
            };
            // red is strongest around 0, green around 2 and blue around 4
            out = Vec3::new(ramp(3.0), ramp(1.0), ramp(5.0)) * chroma + lightness - chroma / 2.0;
        }
        out = if self.brightness > 0.0 {
            out + (Vec3::ONE - out) * self.brightness
        } else {
            out * (1.0 + self.brightness)
        };
        let [r, g, b] = (out * 255.0).to_array().map(|value| (value + 0.5) as u8);
        [r, g, b, alpha]
    }
}

impl Under {
    pub fn new(surface: &Arc<Surface>, paint: &[Tiles], effects: &Effects) -> Self {
        let mut found: Shape = BTreeMap::new();
        if let Some(outline) = effects.outline {
            found = coverage_of_outline(surface, paint, outline.width);
        }
        let mut tiles: Vec<Tiles> = surface.sizes.iter().map(|&size| Tiles::new(size)).collect();
        let shadow = effects.shadow.map(|shadow| (shadow, coverage_of_shadow(surface, paint, &found, &shadow)));
        if let Some((shadow, coverage)) = shadow {
            for ((slot, tile), amounts) in coverage {
                let [r, g, b] = shadow.colour;
                let pixel = |amount: u8| [r, g, b, (f32::from(amount) * shadow.opacity + 0.5) as u8];
                tiles[slot].replace(tile, Some(Arc::new(amounts.into_iter().map(pixel).collect())));
            }
        }
        if let Some(outline) = effects.outline {
            let [r, g, b] = outline.colour;
            for ((slot, tile), amounts) in found {
                let mut pixels = tiles[slot].get(tile).map_or_else(|| vec![[0; 4]; TILE_PIXELS], |tile| tile.to_vec());
                for (pixel, amount) in pixels.iter_mut().zip(amounts) {
                    *pixel = over(*pixel, [r, g, b, 255], f32::from(amount) / 255.0);
                }
                tiles[slot].replace(tile, Some(Arc::new(pixels)));
            }
        }
        let settings = (effects.outline, effects.shadow);
        Self { surface: Arc::downgrade(surface), paint: paint.to_vec(), settings, tiles }
    }

    pub fn on_slots(&self, new: &[([u32; 2], Option<usize>)]) -> Self {
        let on_slots = |tiles| on_slots(tiles, new);
        Self { paint: on_slots(&self.paint), tiles: on_slots(&self.tiles), ..self.clone() }
    }

    pub fn is_for(&self, surface: &Arc<Surface>, paint: &[Tiles], effects: &Effects) -> bool {
        self.settings == (effects.outline, effects.shadow)
            && self.surface.as_ptr() == Arc::as_ptr(surface)
            && self.paint.iter().zip(paint).all(|(a, b)| a.different(b).next().is_none())
    }
}

/// How much of something each texel has, by slot and tile.
type Shape = BTreeMap<(usize, usize), Vec<u8>>;

/// The opacity of a texel; the texture repeats beyond its sides.
fn opacity(paint: &Tiles, size: [u32; 2], x: i32, y: i32) -> u8 {
    let (x, y) = (x.rem_euclid(size[0] as i32) as u32, y.rem_euclid(size[1] as i32) as u32);
    let tile = paint.get((y / TILE * tiles_across(size[0]) + x / TILE) as usize);
    tile.map_or(0, |pixels| pixels[(y % TILE * TILE + x % TILE) as usize][3])
}

fn corner(size: [u32; 2], tile: usize) -> [i32; 2] {
    let across = tiles_across(size[0]) as usize;
    [(tile % across) as i32 * TILE as i32, (tile / across) as i32 * TILE as i32]
}

fn everything(surface: &Surface) -> Vec<usize> {
    (0..surface.triangles.len()).collect()
}

fn coverage_of_outline(surface: &Surface, paint: &[Tiles], width: f32) -> Shape {
    // solid texels next to one that is not
    let is_edge = |(slot, tile): (usize, usize), pixels: &Tile, index: usize| {
        let (x, y) = ((index % TILE as usize) as i32, (index / TILE as usize) as i32);
        [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|(right, down)| {
            let (x, y) = (x + right, y + down);
            let is_here = (0..TILE as i32).contains(&x) && (0..TILE as i32).contains(&y);
            let size = surface.sizes[slot];
            let opacity = if is_here && size.iter().all(|&side| side >= TILE) {
                pixels[(y * TILE as i32 + x) as usize][3]
            } else {
                let [left, top] = corner(size, tile);
                opacity(&paint[slot], size, left + x, top + y)
            };
            opacity < SOLID
        })
    };
    let all = everything(surface);
    let edges = by_tile(
        surface,
        &all,
        Ball::EVERYTHING,
        |(slot, tile)| paint[slot].get(tile).is_some(),
        |pieces| {
            let at = pieces[0].tile;
            let pixels = paint[at.0].get(at.1)?;
            let mut out = Vec::new();
            for piece in pieces {
                let triangle = &surface.triangles[piece.triangle];
                visit(surface, piece, Ball::EVERYTHING, |index, _, place| {
                    let opacity = pixels[index][3];
                    if opacity >= SOLID && is_edge(at, pixels, index) {
                        // a texel that is half covered has the edge in its middle, a full one at its side
                        let amount = (f32::from(opacity) / 255.0 - 0.5) * triangle.texel;
                        out.push(Point { at: place, normal: triangle.normal, amount });
                    }
                });
            }
            Some(out)
        },
    );
    let edges = Cloud::new(edges.into_iter().flat_map(|(_, points)| points).collect());
    let largest = edges.points.iter().map(|point| point.amount).fold(0.0, f32::max);
    let near = triangles_near(surface, &edges, width + largest);
    let covered = by_tile(
        surface,
        &near,
        Ball::EVERYTHING,
        |_| true,
        |pieces| {
            let at = pieces[0].tile;
            let pixels = paint[at.0].get(at.1);
            let (mut out, mut is_any) = (vec![0; TILE_PIXELS], false);
            for piece in pieces {
                let triangle = &surface.triangles[piece.triangle];
                // smooth over one texel
                let limit = width + largest + triangle.texel / 2.0;
                visit(surface, piece, Ball::EVERYTHING, |index, _, place| {
                    let is_inside = |pixels: &Tile| {
                        let opacity = pixels[index][3];
                        opacity == 255 || opacity >= SOLID && !is_edge(at, pixels, index)
                    };
                    if out[index] == 255 || pixels.is_some_and(is_inside) {
                        return;
                    }
                    let Some((distance, edge)) =
                        edges.nearest(place, limit, |point| is_beside(place, triangle.normal, point))
                    else {
                        return;
                    };
                    let from_edge = distance - edge.amount;
                    let amount = ((width - from_edge) / triangle.texel + 0.5).clamp(0.0, 1.0);
                    let amount = (amount * 255.0 + 0.5) as u8;
                    if amount > out[index] {
                        (out[index], is_any) = (amount, true);
                    }
                });
            }
            is_any.then_some(out)
        },
    );
    covered.into_iter().collect()
}

/// Whether a place can be reached from an edge along the surface: on the same side, round a bend or straight on, but not
/// through to another layer below.
fn is_beside(place: Vec3, normal: Vec3, edge: &Point) -> bool {
    let way = place - edge.at;
    let height = way.dot(normal).abs().min(way.dot(edge.normal).abs());
    normal.dot(edge.normal) > SAME_SIDE && (way.length_squared() < CLOSE * CLOSE || height < way.length() * 0.75)
}

/// `outline`: counts as paint too, so that the shadow is not hidden by it.
fn coverage_of_shadow(surface: &Surface, paint: &[Tiles], outline: &Shape, shadow: &ShadowEffect) -> Shape {
    let opacities = |(slot, tile): (usize, usize), index: usize| {
        let of_paint = paint[slot].get(tile).map_or(0, |pixels| pixels[index][3]);
        of_paint.max(outline.get(&(slot, tile)).map_or(0, |amounts| amounts[index]))
    };
    let is_wanted = |at: (usize, usize)| paint[at.0].get(at.1).is_some() || outline.contains_key(&at);
    let all = everything(surface);
    // the texels must be close enough together for the curve to be smooth
    let mut texels: Vec<f32> = all
        .iter()
        .map(|&number| &surface.triangles[number])
        .filter(|triangle| {
            triangle.steps.is_some() && (0..paint[triangle.slot].count()).any(|tile| is_wanted((triangle.slot, tile)))
        })
        .map(|triangle| triangle.texel)
        .collect();
    if texels.is_empty() {
        return Shape::new();
    }
    let usual = texels.len() * 3 / 4;
    let texel = *texels.select_nth_unstable_by(usual, f32::total_cmp).1;
    let spread = (shadow.softness / 2.0).max(texel * 0.75);

    // texels close to each other are taken together
    type Cells = HashMap<(IVec3, usize), Point>;
    let cell = spread / 2.0;
    let add = |cells: &mut Cells, key, new: Point| {
        let sum = cells.entry(key).or_insert(Point { at: Vec3::ZERO, normal: Vec3::ZERO, amount: 0.0 });
        sum.at += new.at * new.amount;
        sum.normal += new.normal * new.amount;
        sum.amount += new.amount;
    };
    let parts = by_tile(surface, &all, Ball::EVERYTHING, is_wanted, |pieces| {
        let mut cells = Cells::new();
        for piece in pieces {
            let triangle = &surface.triangles[piece.triangle];
            let side = triangle.normal.abs().max_position();
            let side = side * 2 + usize::from(triangle.normal[side] > 0.0);
            let area = triangle.texel.min(spread * 1.3).powi(2);
            visit_covered(surface, piece, Ball::EVERYTHING, |index, _, at| {
                let opacity = opacities(piece.tile, index);
                if opacity > 0 {
                    let amount = f32::from(opacity) / 255.0 * area;
                    add(
                        &mut cells,
                        ((at / cell).floor().as_ivec3(), side),
                        Point { at, normal: triangle.normal, amount },
                    );
                }
            });
        }
        Some(cells)
    });
    let mut cells = BTreeMap::new();
    for ((at, side), sum) in parts.into_iter().flat_map(|(_, cells)| cells) {
        let all =
            cells.entry((at.to_array(), side)).or_insert(Point { at: Vec3::ZERO, normal: Vec3::ZERO, amount: 0.0 });
        all.at += sum.at;
        all.normal += sum.normal;
        all.amount += sum.amount;
    }
    let middle = |sum: Point| Point { at: sum.at / sum.amount, normal: sum.normal.normalize_or_zero(), ..sum };
    let paint = Cloud::new(cells.into_values().map(middle).collect());

    let reach = spread * CUT_OFF;
    let near = triangles_near(surface, &paint, shadow.distance + reach);
    let (sin, cos) = shadow.direction.sin_cos();
    let whole = std::f32::consts::TAU * spread * spread * LEFT_BY_CUT;
    let covered = by_tile(
        surface,
        &near,
        Ball::EVERYTHING,
        |_| true,
        |pieces| {
            let (mut out, mut is_any) = (vec![0; TILE_PIXELS], false);
            for piece in pieces {
                let normal = surface.normal(piece.triangle);
                if normal == Vec3::ZERO {
                    continue;
                }
                let [right, down] = upright(normal);
                let way = (right * cos + down * sin) * shadow.distance;
                let is_same_side = |point: &Point| point.normal.dot(normal) > SAME_SIDE;
                visit(surface, piece, Ball::EVERYTHING, |index, _, place| {
                    // what throws its shadow here is beside the surface where that bends, so back onto it
                    let from = place - way;
                    let Some((_, nearest)) = paint.nearest(from, shadow.distance + reach, is_same_side) else { return };
                    let from = from - nearest.normal * (from - nearest.at).dot(nearest.normal);
                    let mut sum = 0.0;
                    paint.within(from, reach, |point, distance_squared| {
                        if is_same_side(point) {
                            sum += point.amount * (-distance_squared / (2.0 * spread * spread)).exp();
                        }
                    });
                    let amount = ((sum / whole).min(1.0) * 255.0 + 0.5) as u8;
                    if amount > out[index] {
                        (out[index], is_any) = (amount, true);
                    }
                });
            }
            is_any.then_some(out)
        },
    );
    covered.into_iter().collect()
}

fn triangles_near(surface: &Surface, cloud: &Cloud, reach: f32) -> Vec<usize> {
    let is_near = |number: &usize| {
        let [a, b, c] = surface.triangles[*number].corners;
        cloud.touches(a.min(b).min(c) - reach, a.max(b).max(c) + reach)
    };
    (0..surface.triangles.len()).into_par_iter().filter(is_near).collect()
}

impl Cloud {
    const LEAF: usize = 8;

    fn new(points: Vec<Point>) -> Self {
        let mut out = Self { points, nodes: Vec::new() };
        if !out.points.is_empty() {
            out.build(0, out.points.len());
        }
        out
    }

    fn build(&mut self, start: usize, end: usize) -> usize {
        let points = &mut self.points[start..end];
        let grow = |(min, max): (Vec3, Vec3), point: &Point| (min.min(point.at), max.max(point.at));
        let (min, max) = points.iter().fold((Vec3::MAX, Vec3::MIN), grow);
        let number = self.nodes.len();
        self.nodes.push(Node { min, max, start, end, is_leaf: true });
        if end - start > Self::LEAF {
            let (axis, half) = ((max - min).max_position(), (end - start) / 2);
            points.select_nth_unstable_by(half, |a, b| a.at[axis].total_cmp(&b.at[axis]));
            let (left, right) = (self.build(start, start + half), self.build(start + half, end));
            self.nodes[number] = Node { min, max, start: left, end: right, is_leaf: false };
        }
        number
    }

    /// Whether there may be a point in a box.
    fn touches(&self, min: Vec3, max: Vec3) -> bool {
        let mut stack: Vec<usize> = (0..self.nodes.len().min(1)).collect();
        while let Some(number) = stack.pop() {
            let node = &self.nodes[number];
            if node.min.cmpgt(max).any() || node.max.cmplt(min).any() {
                continue;
            }
            if node.is_leaf {
                return true;
            }
            stack.extend([node.start, node.end]);
        }
        false
    }

    /// The nearest point within `limit` that is `wanted`, and how far it is.
    fn nearest(&self, to: Vec3, limit: f32, wanted: impl Fn(&Point) -> bool) -> Option<(f32, &Point)> {
        let (mut best, mut nearest) = (None, limit * limit);
        let mut stack = Stack::new(self);
        while let Some(number) = stack.pop() {
            let node = &self.nodes[number];
            if node.distance_squared(to) > nearest {
                continue;
            }
            if node.is_leaf {
                for point in &self.points[node.start..node.end] {
                    let distance = point.at.distance_squared(to);
                    if distance <= nearest && wanted(point) {
                        (best, nearest) = (Some(point), distance);
                    }
                }
            } else {
                let is_left_nearer =
                    self.nodes[node.start].distance_squared(to) < self.nodes[node.end].distance_squared(to);
                let [first, second] = if is_left_nearer { [node.start, node.end] } else { [node.end, node.start] };
                stack.push(second);
                stack.push(first);
            }
        }
        best.map(|point| (nearest.sqrt(), point))
    }

    /// Calls `found` with every point within `radius` and its squared distance.
    fn within(&self, of: Vec3, radius: f32, mut found: impl FnMut(&Point, f32)) {
        let limit = radius * radius;
        let mut stack = Stack::new(self);
        while let Some(number) = stack.pop() {
            let node = &self.nodes[number];
            if node.distance_squared(of) > limit {
                continue;
            }
            if node.is_leaf {
                for point in &self.points[node.start..node.end] {
                    let distance = point.at.distance_squared(of);
                    if distance <= limit {
                        found(point, distance);
                    }
                }
            } else {
                stack.push(node.start);
                stack.push(node.end);
            }
        }
    }
}

/// The nodes still to be looked at. Halving never goes as deep as this, and there is nothing to allocate for each texel.
struct Stack {
    nodes: [usize; 64],
    count: usize,
}

impl Stack {
    fn new(cloud: &Cloud) -> Self {
        Self { nodes: [0; 64], count: usize::from(!cloud.nodes.is_empty()) }
    }

    fn push(&mut self, node: usize) {
        self.nodes[self.count] = node;
        self.count += 1;
    }

    fn pop(&mut self) -> Option<usize> {
        self.count = self.count.checked_sub(1)?;
        Some(self.nodes[self.count])
    }
}

impl Node {
    fn distance_squared(&self, to: Vec3) -> f32 {
        to.clamp(self.min, self.max).distance_squared(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::placed::tests::{a_box, object, on_the_right, texel_at, with_an_object};
    use crate::{Brush, Dab, Document, Ink, Lie, Stroke, Tip};

    const GREY: Pixel = [100, 100, 100, 255];
    const WHITE: Pixel = [255, 255, 255, 255];

    /// The colour of the box at a height and a distance to the rear.
    fn at(document: &Document, side: f32, y: f32, z: f32) -> Pixel {
        let (slot, texel) = texel_at(&a_box(), Vec3::new(side, y, z), Vec3::X * side.signum());
        document.colour_at(slot, texel)
    }

    fn with_effects(effects: Effects) -> Document {
        let mut document = with_an_object(Lie { both_sides: true, ..on_the_right() });
        document.change_layer(1, |layer| layer.effects = effects);
        document.commit();
        document
    }

    #[test]
    fn an_outline_runs_round_the_paint_on_every_slot_and_side() {
        let outline = OutlineEffect { colour: [255; 3], width: 0.12 };
        let document = with_effects(Effects { outline: Some(outline), ..Default::default() });
        // the picture ends 0.25 m above and below the middle and 0.5 m to the front and the rear
        for side in [1.0, -1.0] {
            let around = [(0.85, 0.3), (0.85, -0.3), (0.15, 0.02), (0.15, -0.02), (0.5, 0.6), (0.5, -0.6)];
            assert_eq!(around.map(|(y, z)| at(&document, side, y, z)), [WHITE; 6], "side {side}");
            let beyond = [(0.9, 0.3), (0.9, -0.3), (0.5, 0.65), (0.5, -0.65), (0.86, 0.61)];
            assert_eq!(beyond.map(|(y, z)| at(&document, side, y, z)), [GREY; 5], "side {side}");
            assert_ne!(at(&document, side, 0.5, 0.2), WHITE, "not on the paint itself");
        }
        // the wall inside faces the same way, 0.1 m further in
        assert!(document.flatten(2).iter().all(|pixel| *pixel == GREY));
    }

    #[test]
    fn a_shadow_falls_the_same_way_on_every_slot_and_side() {
        let shadow = ShadowEffect {
            colour: [0; 3],
            opacity: 1.0,
            direction: std::f32::consts::FRAC_PI_2,
            distance: 0.1,
            softness: 0.04,
        };
        let document = with_effects(Effects { shadow: Some(shadow), ..Default::default() });
        for (side, z) in [(1.0, 0.3), (1.0, 0.01), (1.0, -0.01), (1.0, -0.3), (-1.0, 0.3), (-1.0, -0.3)] {
            assert!(at(&document, side, 0.2, z)[0] < 5, "{:?} below", at(&document, side, 0.2, z));
            assert_eq!(at(&document, side, 0.8, z), GREY, "above");
            assert_eq!(at(&document, side, 0.08, z), GREY, "too far down");
            let half = at(&document, side, 0.15, z)[0];
            assert!((30..=70).contains(&half), "{half} at its edge");
        }
        // to the right of the reader, which is the front on one side and the rear on the other
        let shadow = ShadowEffect { direction: 0.0, ..shadow };
        let document = with_effects(Effects { shadow: Some(shadow), ..Default::default() });
        let ends = [(1.0, -0.55), (1.0, 0.55), (-1.0, -0.55), (-1.0, 0.55)];
        assert_eq!(ends.map(|(side, z)| at(&document, side, 0.5, z)[0] < 20), [true, false, false, true]);
    }

    #[test]
    fn colours_change_and_come_back() {
        let changed = |hue, saturation, brightness, pixel| {
            Effects { hue, saturation, brightness, ..Default::default() }.recoloured(pixel)
        };
        for pixel in [[200, 30, 30, 9], [12, 200, 199, 255], [7, 7, 7, 1], [255, 255, 0, 0], [80, 20, 90, 3]] {
            assert_eq!(changed(0.0, 0.0, 0.0, pixel), pixel);
            assert_eq!(changed(360.0, 0.0, 0.0, pixel), pixel);
        }
        assert_eq!(changed(120.0, 0.0, 0.0, [200, 30, 30, 255]), [30, 200, 30, 255]);
        assert_eq!(changed(-120.0, 0.0, 0.0, [200, 30, 30, 255]), [30, 30, 200, 255]);
        assert_eq!(changed(0.0, -1.0, 0.0, [200, 100, 0, 255]), [100, 100, 100, 255]);
        assert_eq!(changed(0.0, 1.0, 0.0, [150, 100, 100, 255]), [175, 75, 75, 255]);
        assert_eq!(changed(0.0, 0.0, 1.0, [200, 100, 0, 7]), [255, 255, 255, 7]);
        assert_eq!(changed(0.0, 0.0, -0.5, [200, 100, 0, 7]), [100, 50, 0, 7]);
        assert_eq!(changed(90.0, 1.0, 0.0, [90, 90, 90, 255]), [90, 90, 90, 255], "grey has no hue");
    }

    /// Paint, effects and texts: whatever is done, undo brings the picture back.
    #[test]
    fn effects_follow_the_paint_and_can_be_undone() {
        let look = |document: &Document| (0..3).map(|slot| document.flatten(slot)).collect::<Vec<_>>();
        let mut document = with_an_object(on_the_right());
        let mut looks = vec![look(&document)];
        let outline = Some(OutlineEffect { colour: [255; 3], width: 0.05 });
        type Action<'a> = &'a dyn Fn(&mut Document);
        let move_up = |document: &mut Document| {
            let (object, rendered) = object(Lie { centre: Vec3::new(1.0, 0.6, 0.0), ..on_the_right() });
            document.change_object(1, object, rendered);
        };
        let paint = |document: &mut Document| {
            let mut stroke = Stroke::new(1, Brush { tip: Tip::Round { hardness: 1.0 }, opacity: 1.0 });
            let (centre, axes) = (Vec3::new(1.0, 0.1, 0.0), [Vec3::NEG_Z, Vec3::NEG_Y]);
            let dab = Dab { centre, normal: Vec3::X, axes, radius: 0.05, opacity: 1.0, triangles: (0..8).collect() };
            stroke.add(document, &a_box(), &[dab], Ink::Colour([0, 0, 0]));
            stroke.finish(document);
        };
        let actions: [Action<'_>; 7] = [
            &|document| document.change_layer(1, |layer| layer.effects.outline = outline),
            &move_up,
            &|document| document.change_layer(1, |layer| layer.effects.hue = 90.0),
            &Document::turn_into_paint,
            &paint,
            &Document::duplicate_layer,
            &|document| document.merge_down().unwrap(),
        ];
        for action in actions {
            action(&mut document);
            document.commit();
            looks.push(look(&document));
        }
        // the outline is there where it moved to, and round the new paint after the stroke
        document.undo();
        document.undo();
        assert_eq!([at(&document, 1.0, 0.88, 0.2), at(&document, 1.0, 0.17, 0.0)], [WHITE; 2]);
        document.redo();
        document.redo();
        assert!(looks[3] == looks[4] && looks[2] != looks[1] && looks[5] != looks[4]);
        for expected in looks.iter().rev().skip(1) {
            document.undo();
            assert!(look(&document) == *expected);
        }
        for expected in &looks[1..] {
            document.redo();
            assert!(look(&document) == *expected);
        }
    }

    #[test]
    fn a_text_with_effects_is_merged_as_it_looks() {
        let effects = Effects { outline: Some(OutlineEffect::default()), hue: 40.0, ..Default::default() };
        let mut document = with_effects(effects);
        let before: Vec<_> = (0..3).map(|slot| document.flatten(slot)).collect();
        document.merge_down().unwrap();
        let [layer] = document.layers() else { panic!("not one layer") };
        assert!(layer.object().is_none() && layer.effects.is_none());
        for (slot, before) in before.iter().enumerate() {
            let after = document.flatten(slot);
            let off = before.as_flattened().iter().zip(after.as_flattened()).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(off <= Some(1), "off by {off:?}");
        }
    }

    /// `cargo test --release -p paint-core -- --ignored --nocapture`
    #[test]
    #[ignore = "measures speed"]
    fn speed_of_effects() {
        use std::time::Instant;
        // a wall of 4 m x 4 m with 1024 texels a metre
        let size = [4096, 4096];
        let corners = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]].map(glam::Vec2::from);
        let triangle = |[a, b, c]: [usize; 3]| {
            let uvs = [corners[a], corners[b], corners[c]];
            crate::Triangle { slot: 0, uvs, corners: uvs.map(|uv| Vec3::new(0.0, 4.0 - uv.y * 4.0, -uv.x * 4.0)) }
        };
        let surface = Surface::new(&[size], [[0, 1, 2], [0, 2, 3]].map(triangle).into());
        for (what, step) in [("a line of text", 16), ("the whole texture", 1)] {
            let mut paint = Tiles::new(size);
            for tile in (0..256).step_by(step) {
                // a pattern of squares of 16 texels
                let pixel = |i: usize| [200, 0, 0, if (i % 256 / 16 + i / 256 / 16) % 2 == 0 { 255 } else { 0 }];
                paint.replace(tile, Some(Arc::new((0..TILE_PIXELS).map(pixel).collect())));
            }
            for (name, effects) in [
                ("outline", Effects { outline: Some(OutlineEffect::default()), ..Default::default() }),
                ("shadow", Effects { shadow: Some(ShadowEffect::default()), ..Default::default() }),
            ] {
                let start = Instant::now();
                Under::new(&Arc::new(surface.clone()), std::slice::from_ref(&paint), &effects);
                println!("{name} of {what}: {:.1?}", start.elapsed());
            }
        }
    }
}

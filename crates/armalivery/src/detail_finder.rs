//! Finds the fine details of a vehicle in the game's own textures, and draws them again as clean lines and dots: in `_co` are the
//! dark lines between panels, in `_nohq` grooves, ridges and bolts. Nothing of the textures' dirt and wear comes along.
//!
//! All measures are in texels and were found by trying on the Ghost Hawk, whose textures have 2048 x 2048 texels, about 230 to
//! a metre.

use std::collections::HashMap;
use std::f32::consts::PI;

use glam::{Vec2, vec2};
use paint_core::Pixel;
use rayon::prelude::*;

use crate::raster::{Bounds, Drawing, Map, Mask, Order, Parts, hull, percentile};

/// Bottom first: in this order they lie on each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Hardware,
    PanelLines,
    Rivets,
    Seams,
    Vents,
    Plates,
    Edges,
}

/// What a slot's details are found in. All of one size.
pub struct Source<'a> {
    /// The game's colours.
    pub colours: &'a [Pixel],
    /// The game's map of the way the surface faces, as it is in the file.
    pub bumps: &'a [Pixel],
    /// Where the lines may be.
    pub body: Mask,
    /// Where the game's own texture is still to be seen.
    pub bare: Mask,
    /// Wheels and blades, which get nothing.
    pub spins: Mask,
}

pub struct Details {
    size: [usize; 2],
    /// Colour and share of what lies on each other, bottom first.
    tones: Vec<(Kind, Tone, Map)>,
}

/// What a part of a detail is drawn with.
enum Tone {
    Dark,
    Light,
    /// A grey for each texel.
    Greys(Map),
}

const DARK: [f32; 3] = [16.0, 14.0, 14.0];
const LIGHT: [f32; 3] = [255.0; 3];

/// How clear a dark line in the colours has to be.
const COLOUR_RIDGE: f32 = 0.15;
/// The shortest line that is looked for in the colours: letters and scratches are shorter.
const COLOUR_LINE: f32 = 14.0;
/// The shortest panel line that is drawn.
const PANEL_LINE: f32 = 40.0;
/// How sharp a groove is that counts as the deepest there is. What is wanted of others is a part of it.
const DEEPEST: f32 = 0.9;
/// How deep a groove or high a ridge is that belongs to a seam or a plate.
const STRONG: f32 = 0.25;
/// What a groove has to have for a panel line.
const FAINT: f32 = 0.08;
const LARGEST_PLATE: usize = 160;
const RIVET_STEP: f32 = 8.0;
/// From a line to its rivets.
const RIVET_INSET: f32 = 4.0;
const RIVET_RADIUS: f32 = 0.98;
const BOLT_INSET: f32 = 3.5;
const LINE_WIDTH: f32 = 1.0;
/// The light beside a line: its width, how far it is away, and how strong it is.
const LIP_WIDTH: f32 = 0.75;
const LIP_AWAY: f32 = 1.0;
const LIP_SHARE: f32 = 0.5;
/// The light on a rivet or a bolt: where it is, its radius, and how strong it is.
const FLECK: Vec2 = vec2(-0.55, -0.55);
const FLECK_RADIUS: f32 = 0.63;
const FLECK_SHARE: f32 = 0.55;
/// The gaps in a line that are closed, and how far its parts may lie beside each other.
const GAP: f32 = 12.0;
const BESIDE: f32 = 1.5;
const SHORTEST_PART: usize = 4;
/// How much of a line with closed gaps there has to be something to see.
const SEEN: f32 = 0.7;
/// Two lines that are so close are the same one, found twice.
const SAME_LINE: f32 = 7.0;
/// What a mesh is known by: small marks, how clear they are, how many lie in a square with this side, and the smallest mesh.
const MARK: f32 = 0.1;
const MARKS_SIDE: usize = 15;
const MARKS: f32 = 16.0;
const SMALLEST_VENT: usize = 800;
const MARK_STEP: u32 = 3;
const VENT_SHARE: f32 = 0.35;
/// How much of a piece of the texture has to be on wheels or blades for the rest of it to be left out too.
const SPINNING_SHARE: f32 = 0.5;

impl Details {
    pub fn find(size: [u32; 2], source: Source<'_>) -> Self {
        let size = size.map(|side| side as usize);
        let Source { colours, bumps, body, bare, spins } = source;
        let off = with_their_pieces(spins, &body);
        let keep = off.map(|_, off| !off);
        let light = Map::of(size, |number| lightness(colours[number]) + 1e-4);
        let clip = body.grown(2).as_map().blurred(0.5);
        let (inner, inner2) = (body.shrunk(3), body.shrunk(2));
        let Relief { grooves, ridges, clear } = Relief::of(size, bumps);

        let vent = vents(&clear, &body);
        let near_vent = vent.grown(2);
        let strong = grooves.map(|n, groove| (groove > STRONG || ridges.at[n] > STRONG) && !near_vent.at[n]);
        let Sorted { seams, plates: plate, shapes } = Sorted::of(&strong);

        // in the colours, without what the relief has as well
        let flat = light.blurred(3.0);
        let contrast = light.map(|n, light| light.ln() - (flat.at[n] + 1e-4).ln());
        let bends = Bends::of(&contrast);
        let dark = bends.most.map(|n, most| (most.max(0.0) - 0.7 * bends.least.at[n].abs()).max(0.0));
        let middle = bends.middle_of(&dark);
        let lines_at = dark.map(|n, dark| middle.at[n] && dark > COLOUR_RIDGE);
        let seen = dark.map(|_, dark| dark > COLOUR_RIDGE / 2.0);
        let found = segments(&lines_at, &bends.angle, COLOUR_LINE, 0.6, Some((&inner2, &seen)));
        let near_relief = strong.map(|n, strong| strong || vent.at[n]).grown(2);

        // the grooves that are too faint for a seam
        let bends = Bends::of(&grooves.map(|_, groove| -groove));
        let middle = bends.middle_of(&grooves);
        let lines_at = grooves.map(|n, groove| middle.at[n] && groove > FAINT && !near_relief.at[n]);
        let seen = grooves.map(|_, groove| groove > FAINT / 2.0);
        let allowed = inner2.map(|n, inner| inner && !near_relief.at[n]);
        let mut panels = segments(&lines_at, &bends.angle, 10.0, 0.6, Some((&allowed, &seen)));
        let is_panel_line = |line: &Line| line.share_in(&inner2) > 0.8 && line.length() >= PANEL_LINE;
        panels.retain(is_panel_line);
        let near_these = drawn(size, panels.iter().copied(), 3.0).map(|_, share| share > 0.05);
        let is_new = |line: &Line| line.share_in(&near_relief) < 0.5 && line.share_in(&near_these) < 0.5;
        panels.splice(0..0, found.into_iter().filter(|line| is_panel_line(line) && is_new(line)));
        let panels = without_doubles(panels);
        let lines = drawn(size, panels.iter().copied(), LINE_WIDTH).map(|n, share| share * clip.at[n]);
        let lips = drawn(size, panels.iter().map(Line::lip), LIP_WIDTH);
        let lips = lips.map(|n, share| share * clip.at[n] * (1.0 - lines.at[n]));

        let lines_at = grooves.map(|n, groove| middle.at[n] && seams.at[n] && groove > STRONG);
        let along_seams = segments(&lines_at, &bends.angle, 16.0, 0.8, None);
        let (seams, plates) = (seams.grown(1), plate.grown(1));
        let relief = |mask: &Mask| {
            let part = |map: &Map, gain: f32| {
                map.map(|n, height| if mask.at[n] { (height * gain).min(1.0) * clip.at[n] } else { 0.0 })
            };
            (part(&grooves, 1.8), part(&ridges, 1.4))
        };
        let (seam_dark, seam_light) = relief(&seams);
        let (plate_dark, plate_light) = relief(&plates);
        let bolts: Vec<_> = shapes.iter().flat_map(|(bounds, shape)| bolts(*bounds, shape)).collect();

        // what the game's texture still shows, where it is lit enough to be something
        let brightest = percentile(light.at.clone(), 0.995);
        let beside_body = body.grown(1);
        let hardware = bare.map(|n, bare| bare && !beside_body.at[n] && light.at[n] / brightest > 0.08);
        let hardware = hardware.shrunk(2).grown(2).map(|n, is| is && bare.at[n]);

        let occupied = strong.map(|n, strong| strong || lines.at[n] > 0.15 || near_vent.at[n]);
        let occupied = plates.grown(3).map(|n, plate| plate || occupied.at[n]);
        let beside_hardware = body.grown(2).map(|n, near| near && hardware.at[n]);
        let mut rivets: Vec<(Vec2, f32)> = Vec::new();
        for line in panels.iter().chain(&along_seams) {
            rivets.extend(line.rivets(&inner).into_iter().map(|at| (at, RIVET_STEP * 0.6)));
        }
        let from_hardware = beside_hardware.distances();
        let ring = body.map(|n, body| body && (from_hardware.at[n] - RIVET_INSET).abs() < 0.5);
        rivets.extend(ring.texels().map(|n| (vec2((n % size[0]) as f32, (n / size[0]) as f32), RIVET_STEP * 0.95)));
        let from_occupied = occupied.distances();
        rivets.retain(|(at, _)| inner.near(at.to_array()) && from_occupied.near(at.to_array()) >= 2.5);
        let rivets = spread(&rivets);
        let dotted = |places: &[Vec2], away: Vec2, radius: f32, share: f32| {
            let mut drawing = Drawing::new(size);
            places.iter().for_each(|&at| drawing.dot((at + away).to_array(), radius));
            drawing.shares().map(|n, covered| covered * clip.at[n] * share)
        };

        // a mesh of fine holes flickers in the game: an even dark with an edge stands for it
        let even = vent.as_map().blurred(0.7);
        let below = vent.map(|n, is| !is && n >= size[0] && vent.at[n - size[0]]).as_map().blurred(0.5);
        let vent_dark = even
            .map(|n, even| (VENT_SHARE * even).max(0.85 * (even * (1.0 - even) * 4.0).clamp(0.0, 1.0)) * clip.at[n]);
        let vent_light = below.map(|n, below| below.clamp(0.0, 1.0) * LIP_SHARE * (1.0 - even.at[n]) * clip.at[n]);

        let taken = seams.map(|n, seam| seam || plates.at[n]);
        let taken = vent.grown(1).map(|n, vent| vent || taken.at[n]);
        let edges =
            ridges.map(|n, ridge| if taken.at[n] { 0.0 } else { ((ridge - 0.04) * 2.5).clamp(0.0, 1.0) * clip.at[n] });

        let soft = hardware.as_map().blurred(0.6);
        let hardware_share = soft.map(|n, share| if hardware.at[n] { share.min(1.0) } else { 0.0 });
        // the middle ones first, or the grain of the texture would be lifted too
        let calm = light.medians();
        let around = calm.blurred(6.0);
        let greys = calm.map(|n, calm| {
            let contrast = ((calm.ln() - (around.at[n] + 1e-4).ln()) * 0.6).clamp(-1.0, 1.0);
            (0.5 + 0.45 * (ridges.at[n] - grooves.at[n]) + 0.25 * contrast).clamp(0.0, 1.0) * 255.0
        });

        let faint = |map: Map, share: f32| map.map(|_, value| value * share);
        let mut tones = vec![
            (Kind::Hardware, Tone::Greys(greys), hardware_share),
            (Kind::PanelLines, Tone::Light, faint(lips, LIP_SHARE)),
            (Kind::PanelLines, Tone::Dark, lines),
            (Kind::Rivets, Tone::Dark, dotted(&rivets, Vec2::ZERO, RIVET_RADIUS, 0.9)),
            (Kind::Rivets, Tone::Light, dotted(&rivets, FLECK, FLECK_RADIUS, FLECK_SHARE)),
            (Kind::Seams, Tone::Dark, seam_dark),
            (Kind::Seams, Tone::Light, faint(seam_light, LIP_SHARE)),
            (Kind::Vents, Tone::Dark, vent_dark),
            (Kind::Vents, Tone::Light, vent_light),
            (Kind::Plates, Tone::Dark, plate_dark),
            (Kind::Plates, Tone::Light, faint(plate_light, LIP_SHARE)),
            (Kind::Plates, Tone::Dark, dotted(&bolts, Vec2::ZERO, RIVET_RADIUS * 1.13, 0.9)),
            (Kind::Plates, Tone::Light, dotted(&bolts, FLECK, FLECK_RADIUS, FLECK_SHARE)),
            (Kind::Edges, Tone::Light, edges),
        ];
        for (.., share) in &mut tones {
            share.at.par_iter_mut().zip(&keep.at).filter(|(_, keep)| !**keep).for_each(|(share, _)| *share = 0.0);
        }
        Self { size, tones }
    }

    /// The pixels of one kind, or none at all if there is nothing of it.
    pub fn image(&self, kind: Kind) -> Vec<Pixel> {
        let tones: Vec<_> = self.tones.iter().filter(|(of, ..)| *of == kind).collect();
        let pixel = |number: usize| {
            let (mut colour, mut whole) = ([0.0_f32; 3], 0.0_f32);
            for (_, tone, shares) in &tones {
                let share = shares.at[number];
                let own = match tone {
                    Tone::Dark => DARK,
                    Tone::Light => LIGHT,
                    Tone::Greys(greys) => [greys.at[number]; 3],
                };
                let rest = whole * (1.0 - share);
                whole = share + rest;
                if whole > 0.0 {
                    colour = [0, 1, 2].map(|i| (own[i] * share + colour[i] * rest) / whole);
                }
            }
            let [r, g, b] = colour.map(|channel| channel.round() as u8);
            [r, g, b, (whole * 255.0).round() as u8]
        };
        let pixels: Vec<Pixel> = (0..self.size[0] * self.size[1]).into_par_iter().map(pixel).collect();
        if pixels.par_iter().any(|pixel| pixel[3] > 0) { pixels } else { Vec::new() }
    }
}

/// Linear light, 0 to 1.
fn lightness([r, g, b, _]: Pixel) -> f32 {
    let linear = |channel: u8| {
        let channel = f32::from(channel) / 255.0;
        if channel <= 0.04045 { channel / 12.92 } else { ((channel + 0.055) / 1.055).powf(2.4) }
    };
    linear(r) * 0.299 + linear(g) * 0.587 + linear(b) * 0.114
}

/// The whole pieces of the body that are mostly in the mask, and the rest of the mask.
fn with_their_pieces(mask: Mask, body: &Mask) -> Mask {
    let mask = mask.grown(3);
    let pieces = body.parts(false);
    let mut inside = vec![0_usize; pieces.bounds.len()];
    mask.texels().map(|n| pieces.of.at[n]).filter(|&of| of > 0).for_each(|of| inside[of as usize - 1] += 1);
    let is_whole: Vec<bool> =
        inside.iter().zip(pieces.sizes()).map(|(&inside, all)| inside as f32 > SPINNING_SHARE * all as f32).collect();
    let whole = pieces.of.map(|_, of| of > 0 && is_whole[of as usize - 1]).grown(2);
    mask.map(|n, is| is || whole.at[n])
}

/// The way up and down in the map of the way the surface faces.
struct Relief {
    /// 0 to 1.
    grooves: Map,
    ridges: Map,
    /// As both, without limits: grooves above 0, ridges below.
    clear: Map,
}

impl Relief {
    fn of(size: [usize; 2], bumps: &[Pixel]) -> Self {
        let slope = |pixel: Pixel| {
            let (x, y) = (1.0 - f32::from(pixel[3]) / 127.5, f32::from(pixel[1]) / 127.5 - 1.0);
            let z = (1.0 - x * x - y * y).clamp(0.0, 1.0).sqrt().max(0.2);
            [-x / z, -y / z]
        };
        let across = Map::of(size, |number| slope(bumps[number])[0]).bent(0.8, [Order::Slope, Order::Value]);
        let down = Map::of(size, |number| slope(bumps[number])[1]).bent(0.8, [Order::Value, Order::Slope]);
        let clear = across.map(|n, across| (across + down.at[n]) / DEEPEST);
        let limited = |sign: f32| clear.map(|_, bend| (bend * sign).clamp(0.0, 1.0));
        Self { grooves: limited(1.0), ridges: limited(-1.0), clear }
    }
}

/// How a map is bent at each texel.
struct Bends {
    /// Across a dark line, and along it.
    most: Map,
    least: Map,
    /// The direction across a dark line.
    angle: Map,
}

impl Bends {
    fn of(map: &Map) -> Self {
        let [xx, yy, xy] = [[Order::Curve, Order::Value], [Order::Value, Order::Curve], [Order::Slope, Order::Slope]]
            .map(|orders| map.bent(1.0, orders));
        let half = |n: usize| (((xx.at[n] - yy.at[n]) / 2.0).powi(2) + xy.at[n].powi(2)).sqrt();
        let most = xx.map(|n, xx| (xx + yy.at[n]) / 2.0 + half(n));
        let least = xx.map(|n, xx| (xx + yy.at[n]) / 2.0 - half(n));
        let angle = xx.map(|n, xx| 0.5 * (2.0 * xy.at[n]).atan2(xx - yy.at[n]));
        Self { most, least, angle }
    }

    /// Where `strength` is highest across the lines: the middle of each.
    fn middle_of(&self, strength: &Map) -> Mask {
        strength.map(|n, own| {
            let (x, y) = ((n % strength.width) as f32, (n / strength.width) as f32);
            let (down, across) = self.angle.at[n].sin_cos();
            own > 0.0 && own >= strength.between(x + across, y + down) && own >= strength.between(x - across, y - down)
        })
    }
}

/// Places where there are many small marks close together, each as one shape.
fn vents(clear: &Map, body: &Mask) -> Mask {
    let size = body.size();
    let mut counts = Map::new(size, 0.0);
    let mut marks = Mask::new(size, false);
    for sign in [1.0, -1.0] {
        let parts = clear.map(|_, bend| bend * sign > MARK).parts(false);
        let sizes = parts.sizes();
        for (n, &of) in parts.of.at.iter().enumerate() {
            marks.at[n] |= of > 0 && sizes[of as usize - 1] <= 30;
        }
        for (bounds, _) in parts.bounds.iter().zip(&sizes).filter(|(_, size)| **size <= 10) {
            let middle = [(bounds.left + bounds.right) / 2, (bounds.top + bounds.bottom) / 2];
            counts.at[middle[1] * size[0] + middle[0]] += 1.0;
        }
    }
    let inner = body.shrunk(1);
    let dense = counts.sums(MARKS_SIDE).map(|n, count| count > MARKS - 0.5 && inner.at[n]);
    let parts = dense.parts(false);
    let mut out = Mask::new(size, false);
    for (part, count) in parts.sizes().into_iter().enumerate().filter(|(_, count)| *count >= SMALLEST_VENT) {
        debug_assert!(count > 0);
        // a mesh is thinner at its ends: it goes on as far as one mark follows the other
        let reach = 4 * MARKS_SIDE;
        let own = parts.bounds[part];
        let around = Bounds {
            left: own.left.saturating_sub(reach),
            top: own.top.saturating_sub(reach),
            right: (own.right + reach).min(size[0]),
            bottom: (own.bottom + reach).min(size[1]),
        };
        let marks = marks.part(around);
        let start = parts.of.part(around).map(|_, of| of == part as u32 + 1).grown(MARKS_SIDE as u32 / 2);
        let mut reached = start.map(|n, near| near && marks.at[n]);
        loop {
            let more = reached.grown(MARK_STEP).map(|n, near| near && marks.at[n]);
            let is_all = more.count() == reached.count();
            reached = more;
            if is_all {
                break;
            }
        }
        let points: Vec<_> =
            reached.texels().map(|n| [(n % reached.width) as i64, (n / reached.width) as i64]).collect();
        let shape = hull(&points, reached.size());
        for n in shape.texels() {
            out.at[(around.top + n / shape.width) * size[0] + around.left + n % shape.width] = true;
        }
    }
    out.grown(1).map(|n, is| is && body.at[n])
}

/// What the strong parts of the relief are.
struct Sorted {
    /// Open lines.
    seams: Mask,
    /// Closed ones of a small shape.
    plates: Mask,
    /// Those shapes with what is in them.
    shapes: Vec<(Bounds, Mask)>,
}

impl Sorted {
    fn of(strong: &Mask) -> Self {
        /// Across.
        const DOT: usize = 6;
        let parts: Parts = strong.grown(1).parts(true);
        let (mut is_seam, mut is_plate) = (vec![false; parts.bounds.len()], vec![false; parts.bounds.len()]);
        let mut shapes = Vec::new();
        for (part, &bounds) in parts.bounds.iter().enumerate() {
            if bounds.longest() <= DOT {
                continue; // a bolt of the game's, which the edges show
            }
            let own = parts.mask(part);
            let filled = (bounds.longest() <= LARGEST_PLATE).then(|| own.filled());
            match filled.filter(|filled| filled.count() as f32 >= 1.6 * own.count() as f32) {
                Some(filled) => {
                    is_plate[part] = true;
                    shapes.push((bounds, filled));
                }
                None => is_seam[part] = true,
            }
        }
        let all = |is: &[bool]| parts.of.map(|_, of| of > 0 && is[of as usize - 1]);
        Self { seams: all(&is_seam), plates: all(&is_plate), shapes }
    }
}

#[derive(Debug, Clone, Copy)]
struct Line {
    from: Vec2,
    to: Vec2,
}

impl Line {
    fn length(&self) -> f32 {
        self.from.distance(self.to)
    }

    fn direction(&self) -> Vec2 {
        (self.to - self.from) / self.length()
    }

    /// Places on it, a texel from each other.
    fn places(&self) -> impl Iterator<Item = Vec2> {
        let count = (self.length() as usize + 1).max(2);
        let (from, to) = (self.from, self.to);
        (0..count).map(move |i| from.lerp(to, i as f32 / (count - 1) as f32))
    }

    fn share_in(&self, mask: &Mask) -> f32 {
        share_in(mask, self.places())
    }

    /// Where the light falls beside it: always on the same side, below.
    fn lip(&self) -> Self {
        let direction = self.direction();
        let mut away = vec2(-direction.y, direction.x);
        if away.y < 0.0 || (away.y == 0.0 && away.x < 0.0) {
            away = -away;
        }
        Self { from: self.from + away * LIP_AWAY, to: self.to + away * LIP_AWAY }
    }

    /// A row on the side of it where more of them have room.
    fn rivets(&self, inner: &Mask) -> Vec<Vec2> {
        let length = self.length();
        if length < 3.0 * RIVET_STEP {
            return Vec::new();
        }
        let (direction, count) = (self.direction(), ((length - 1.25 * RIVET_STEP) / RIVET_STEP).ceil() as usize);
        let away = vec2(-direction.y, direction.x) * RIVET_INSET;
        let along = |i: usize| self.from + direction * (RIVET_STEP * (0.75 + i as f32));
        let sides = [away, -away].map(|away| {
            let places: Vec<_> = (0..count).map(|i| along(i) + away).collect();
            (share_in(inner, places.iter().copied()), places)
        });
        let [one, other] = sides;
        let (share, places) = if other.0 > one.0 { other } else { one };
        if share >= 0.6 { places } else { Vec::new() }
    }
}

fn share_in(mask: &Mask, places: impl Iterator<Item = Vec2>) -> f32 {
    let (inside, all) =
        places.fold((0, 0), |(inside, all), at| (inside + usize::from(mask.near(at.to_array())), all + 1));
    inside as f32 / (all as f32).max(1.0)
}

/// The straight line that lies closest to some texels.
struct Fit {
    middle: Vec2,
    direction: Vec2,
    /// From the middle, along it.
    ends: [f32; 2],
    /// How far the texels are from it, on average.
    off: f32,
}

impl Fit {
    fn of(points: &[Vec2]) -> Self {
        let middle = points.iter().sum::<Vec2>() / points.len() as f32;
        let (mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0);
        for point in points {
            let away = *point - middle;
            (xx, yy, xy) = (xx + away.x * away.x, yy + away.y * away.y, xy + away.x * away.y);
        }
        let direction = Vec2::from_angle(0.5 * (2.0 * xy).atan2(xx - yy));
        let along = points.iter().map(|point| (*point - middle).dot(direction));
        let ends = along.fold([f32::INFINITY, f32::NEG_INFINITY], |[a, b], at| [a.min(at), b.max(at)]);
        let off: f32 = points.iter().map(|point| (*point - middle).perp_dot(direction).powi(2)).sum();
        Self { middle, direction, ends, off: (off / points.len() as f32).sqrt() }
    }

    fn end(&self, end: usize) -> Vec2 {
        self.middle + self.direction * self.ends[end]
    }

    fn length(&self) -> f32 {
        self.ends[1] - self.ends[0]
    }

    /// Whether the other one goes on where this one ends, after a gap in which everything is `allowed`.
    fn goes_on_as(&self, other: &Self, allowed: &Mask) -> bool {
        if self.direction.dot(other.direction).abs() < 8.0_f32.to_radians().cos() {
            return false;
        }
        let (long, short) = if self.length() < other.length() { (other, self) } else { (self, other) };
        let ends = [0, 1].map(|end| short.end(end) - long.middle);
        if ends.iter().any(|end| end.perp_dot(long.direction).abs() > BESIDE) {
            return false;
        }
        let along = ends.map(|end| end.dot(long.direction));
        let (first, last) = (along[0].min(along[1]), along[0].max(along[1]));
        let gap = if first >= long.ends[1] {
            [long.ends[1], first]
        } else if last <= long.ends[0] {
            [last, long.ends[0]]
        } else {
            return false; // beside it, and no gap
        };
        let [from, to] = gap.map(|along| long.middle + long.direction * along);
        gap[1] - gap[0] <= GAP && Line { from, to }.share_in(allowed) == 1.0
    }
}

/// What is close to a place, without looking at everything.
struct Near {
    cell: f32,
    cells: HashMap<[i32; 2], Vec<usize>>,
}

impl Near {
    fn new(cell: f32) -> Self {
        Self { cell, cells: HashMap::new() }
    }

    fn cell(&self, at: Vec2) -> [i32; 2] {
        (at / self.cell).floor().as_ivec2().to_array()
    }

    fn add(&mut self, at: Vec2, number: usize) {
        self.cells.entry(self.cell(at)).or_default().push(number);
    }

    /// Everything within a cell's side of it, and some more.
    fn around(&self, at: Vec2) -> impl Iterator<Item = usize> {
        let [x, y] = self.cell(at);
        let cells = (-1..=1).flat_map(move |dy| (-1..=1).map(move |dx| [x + dx, y + dy]));
        cells.filter_map(|cell| self.cells.get(&cell)).flatten().copied()
    }
}

/// The texels of parts that are one line with gaps, and whether it has any.
fn joined(parts: Vec<Vec<Vec2>>, allowed: &Mask) -> Vec<(Vec<Vec2>, bool)> {
    fn root(parents: &mut [usize], mut part: usize) -> usize {
        while parents[part] != part {
            parents[part] = parents[parents[part]];
            part = parents[part];
        }
        part
    }
    let fits: Vec<_> = parts.iter().map(|points| Fit::of(points)).collect();
    let mut parents: Vec<usize> = (0..parts.len()).collect();
    let mut near = Near::new(GAP + 1.0);
    for (number, fit) in fits.iter().enumerate() {
        for end in [0, 1].map(|end| fit.end(end)) {
            for other in near.around(end).collect::<Vec<_>>() {
                let (a, b) = (root(&mut parents, number), root(&mut parents, other));
                let is_close = [0, 1].iter().any(|&other_end| fits[other].end(other_end).distance(end) <= GAP + 1.0);
                if a != b && is_close && fit.goes_on_as(&fits[other], allowed) {
                    parents[a.max(b)] = a.min(b);
                }
            }
        }
        [0, 1].iter().for_each(|&end| near.add(fit.end(end), number));
    }
    let mut groups: Vec<(Vec<Vec2>, bool)> = vec![(Vec::new(), false); parts.len()];
    for (number, points) in parts.into_iter().enumerate() {
        let group = &mut groups[root(&mut parents, number)];
        group.1 |= !group.0.is_empty();
        group.0.extend(points);
    }
    groups.retain(|(points, _)| !points.is_empty());
    groups
}

/// The straight lines in a mask of lines a texel wide. `angle`: the direction across them. `off`: how far from straight they may be.
/// `gaps`: where a gap may be closed, and where there is something to see of a line.
fn segments(mask: &Mask, angle: &Map, shortest: f32, off: f32, gaps: Option<(&Mask, &Mask)>) -> Vec<Line> {
    /// Each direction on its own, so that corners fall apart.
    const DIRECTIONS: usize = 12;
    let seen = gaps.map(|(_, seen)| seen.grown(1));
    let in_direction = |direction: usize| {
        let middle = direction as f32 * PI / DIRECTIONS as f32;
        let is_along = mask.map(|n, is| {
            let along = (angle.at[n] + PI / 2.0).rem_euclid(PI);
            is && ((along - middle + PI / 2.0).rem_euclid(PI) - PI / 2.0).abs() < PI / 16.0
        });
        let parts = is_along.parts(true);
        let mut points = vec![Vec::new(); parts.bounds.len()];
        for n in is_along.texels() {
            let at = vec2((n % mask.width) as f32, (n / mask.width) as f32);
            points[parts.of.at[n] as usize - 1].push(at);
        }
        let least = if gaps.is_some() { SHORTEST_PART } else { shortest as usize };
        points.retain(|points| points.len() >= least);
        let lines = match gaps {
            Some((allowed, _)) => joined(points, allowed),
            None => points.into_iter().map(|points| (points, false)).collect(),
        };
        let line = |(points, has_gaps): (Vec<Vec2>, bool)| {
            let fit = Fit::of(&points);
            if fit.off > off || fit.length() < shortest {
                return None;
            }
            let line = Line { from: fit.end(0), to: fit.end(1) };
            let is_whole = match &seen {
                Some(seen) if has_gaps => line.share_in(seen) >= SEEN,
                _ => points.len() as f32 >= 0.7 * fit.length(),
            };
            is_whole.then_some(line)
        };
        lines.into_iter().filter_map(line).collect::<Vec<_>>()
    };
    (0..DIRECTIONS).into_par_iter().flat_map_iter(in_direction).collect()
}

/// Without lines that lie beside a longer one for most of their length. The longest come first.
fn without_doubles(mut lines: Vec<Line>) -> Vec<Line> {
    lines.sort_by(|a, b| b.length().total_cmp(&a.length()));
    let mut out: Vec<Line> = Vec::new();
    for line in lines {
        let is_double = out.iter().any(|long| {
            let direction = long.direction();
            let ends = [line.from, line.to].map(|end| end - long.from);
            let is_parallel = line.direction().dot(direction).abs() >= 8.0_f32.to_radians().cos();
            let [a, b] = ends.map(|end| end.dot(direction));
            is_parallel
                && ends.iter().all(|end| end.perp_dot(direction).abs() <= SAME_LINE)
                && a.max(b).min(long.length()) - a.min(b).max(0.0) > 0.5 * line.length()
        });
        if !is_double {
            out.push(line);
        }
    }
    out
}

fn drawn(size: [usize; 2], lines: impl Iterator<Item = Line>, width: f32) -> Map {
    let mut drawing = Drawing::new(size);
    lines.for_each(|line| drawing.line(line.from.to_array(), line.to.to_array(), width));
    drawing.shares()
}

/// Evenly along the edge of a plate, a little inside it.
fn bolts(bounds: Bounds, shape: &Mask) -> Vec<Vec2> {
    // what is beyond its bounds is no part of it
    let size = [shape.width + 2, shape.height + 2];
    let outside = Mask::of(size, |n| {
        let (x, y) = (n % size[0], n / size[0]);
        let is_within = x > 0 && y > 0 && x <= shape.width && y <= shape.height;
        !(is_within && shape.at[(y - 1) * shape.width + x - 1])
    });
    let ring = outside.distances().map(|_, distance| distance > BOLT_INSET - 0.5 && distance <= BOLT_INSET + 0.5);
    let mut places: Vec<_> = ring.texels().map(|n| vec2((n % size[0]) as f32, (n / size[0]) as f32)).collect();
    if places.len() < 24 {
        return Vec::new();
    }
    let middle = places.iter().sum::<Vec2>() / places.len() as f32;
    places.sort_by(|a, b| (*a - middle).to_angle().total_cmp(&(*b - middle).to_angle()));
    let mut along = vec![0.0];
    for pair in places.windows(2) {
        along.push(along[along.len() - 1] + pair[0].distance(pair[1]));
    }
    let whole = along[along.len() - 1];
    let count = (whole / (RIVET_STEP * 1.5)).round().max(4.0) as usize;
    let corner = vec2(bounds.left as f32, bounds.top as f32) - Vec2::ONE;
    let place = |bolt: usize| {
        let wanted = bolt as f32 * whole / count as f32;
        corner + places[along.partition_point(|&along| along < wanted).min(places.len() - 1)]
    };
    (0..count).map(place).collect()
}

/// Those that are far enough from all that were taken before them. Each says how far that is.
fn spread(places: &[(Vec2, f32)]) -> Vec<Vec2> {
    let mut near = Near::new(RIVET_STEP);
    let mut out: Vec<Vec2> = Vec::new();
    for &(at, away) in places {
        if near.around(at).all(|other| out[other].distance(at) > away) {
            near.add(at, out.len());
            out.push(at);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [u32; 2] = [256, 256];

    /// A bright texture with a dark line with a gap, a groove round a square, and a bolt.
    fn found(body: impl Fn(usize, usize) -> bool + Sync) -> Details {
        let size = SIZE.map(|side| side as usize);
        let at = |n: usize| (n % size[0], n / size[0]);
        let is_line = |n: usize| matches!(at(n), (40..=119 | 126..=200, 40));
        let colours = (0..size[0] * size[1]).map(|n| if is_line(n) { [90, 90, 90, 255] } else { [150, 150, 150, 255] });
        // the heights, from which the slopes follow
        let height = |x: usize, y: usize| -> f32 {
            let is_edge = |v: usize| (120..=121).contains(&v) || (160..=161).contains(&v);
            let is_within = (120..=161).contains(&x) && (120..=161).contains(&y);
            let is_bolt = (x, y) == (60, 200);
            if is_bolt {
                0.3
            } else if is_within && (is_edge(x) || is_edge(y)) {
                -1.0
            } else {
                0.0
            }
        };
        let bumps = (0..size[0] * size[1]).map(|n| {
            let (x, y) = at(n);
            let near = |x: usize, y: usize| height(x.min(size[0] - 1), y.min(size[1] - 1));
            let slope = [near(x + 1, y) - near(x.saturating_sub(1), y), near(x, y + 1) - near(x, y.saturating_sub(1))]
                .map(|slope| slope / 2.0);
            let length = (1.0 + slope[0] * slope[0] + slope[1] * slope[1]).sqrt();
            let [nx, ny] = slope.map(|slope| -slope / length);
            [255, ((ny + 1.0) * 127.5) as u8, 255, ((1.0 - nx) * 127.5) as u8]
        });
        let (colours, bumps): (Vec<_>, Vec<_>) = (colours.collect(), bumps.collect());
        let body = Mask::of(size, |n| body(at(n).0, at(n).1));
        let bare = body.map(|_, is| !is);
        let source = Source { colours: &colours, bumps: &bumps, body, bare, spins: Mask::new(size, false) };
        Details::find(SIZE, source)
    }

    fn alpha(image: &[Pixel], x: usize, y: usize) -> u8 {
        if image.is_empty() { 0 } else { image[y * SIZE[0] as usize + x][3] }
    }

    #[test]
    fn lines_rivets_and_plates_are_found_and_drawn_again() {
        let details = found(|_, _| true);
        let [lines, rivets, plates] = [Kind::PanelLines, Kind::Rivets, Kind::Plates].map(|kind| details.image(kind));
        assert!(alpha(&lines, 80, 40) > 200 && alpha(&lines, 123, 40) > 200, "the gap is closed");
        assert!(alpha(&lines, 80, 45) == 0 && alpha(&lines, 20, 40) == 0);
        let [r, _, _, light] = lines[41 * SIZE[0] as usize + 80];
        assert!(r > 200 && light > 60, "there is light below it");
        let in_row = |y: usize| (0..256).filter(|&x| alpha(&rivets, x, y) > 100).count();
        assert!(in_row(36).max(in_row(44)) >= 15, "{} {}", in_row(36), in_row(44));
        let bolt = alpha(&details.image(Kind::Edges), 60, 200);
        assert!(bolt > 40, "the game's own bolt: {bolt}");
        assert!(alpha(&plates, 120, 140) > 100 && alpha(&plates, 140, 140) == 0);
        assert!((122..135).any(|x| alpha(&plates, x, 140) > 100), "it has bolts inside its edge");
        assert!(details.image(Kind::Vents).is_empty() && details.image(Kind::Hardware).is_empty());
    }

    #[test]
    fn nothing_is_drawn_outside_the_body_but_the_accents() {
        let details = found(|x, _| x < 112);
        let lines = details.image(Kind::PanelLines);
        assert!(alpha(&lines, 60, 40) > 200 && alpha(&lines, 117, 40) == 0);
        let hardware = details.image(Kind::Hardware);
        assert!(alpha(&hardware, 180, 100) > 200 && alpha(&hardware, 50, 100) == 0);
        assert!(alpha(&details.image(Kind::Plates), 120, 140) == 0);
    }

    #[test]
    fn a_smooth_surface_has_no_details() {
        let size = SIZE.map(|side| side as usize);
        let grain = |n: usize| (n * 7919 % 5) as u8;
        let colours: Vec<_> = (0..size[0] * size[1]).map(|n| [150 + grain(n), 150, 150, 255]).collect();
        let bumps: Vec<_> = (0..size[0] * size[1]).map(|n| [255, 127 + grain(n) / 4, 255, 128]).collect();
        let (body, off) = (Mask::new(size, true), Mask::new(size, false));
        let source = Source { colours: &colours, bumps: &bumps, body, bare: off.clone(), spins: off };
        let details = Details::find(SIZE, source);
        for kind in [Kind::PanelLines, Kind::Rivets, Kind::Seams, Kind::Vents, Kind::Plates, Kind::Edges] {
            assert!(details.image(kind).iter().all(|pixel| pixel[3] < 30), "{kind:?}");
        }
    }
}

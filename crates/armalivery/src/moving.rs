//! The parts of a vehicle that the game moves: doors, hatches, ramps, landing gear and the like. Each can be shown closed
//! or open, or left out, so that what it covers can be seen and painted.
//!
//! The model names its animations after what they move, and those that belong together have one source. A source is one
//! part here: a door with its handle, or both leaves of a tailgate.

use std::collections::{BTreeMap, HashSet};

use a3_formats::odol::{Animation, Effect};
use glam::{Affine3A, Quat, Vec3};
use paint_ui::mesh::Mesh as Shape;

use crate::catalogue::hides;
use crate::mesh::{Mesh, PartState, PartUse};

#[derive(Debug, Clone)]
pub struct MovingPart {
    pub name: String,
    pub kind: PartKind,
    /// How it is shown at first: as on a freshly spawned vehicle.
    pub start: PartState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    Door,
    Hatch,
    Ramp,
    Gear,
    Canopy,
    WeaponsBay,
    Wings,
    Launcher,
    Bench,
    Drawer,
    Lid,
    Side,
    /// A part that is there or not, such as a light bar. It holds the state in which it is there.
    Extra(PartState),
}

/// How a model's bones move with its parts.
#[derive(Default)]
pub struct Rig {
    pub parts: Vec<MovingPart>,
    parents: Vec<Option<usize>>,
    /// Per bone, in the order in which they apply.
    moves: Vec<Vec<BoneMove>>,
    /// Per bone, with those of the bones it hangs off.
    uses: Vec<Vec<PartUse>>,
    /// Places of the vertices as in the file, with all that moves at rest, and their bones; empty when nothing moves.
    rest: Vec<Vec3>,
    bones: Vec<Option<usize>>,
}

struct BoneMove {
    part: usize,
    /// While the part is closed, and while it is open.
    to: [Affine3A; 2],
}

/// A piece of a source's name, and what it moves. The first that fits counts.
const SOURCES: [(&str, PartKind); 12] = [
    ("hatch", PartKind::Hatch),
    ("ramp", PartKind::Ramp),
    ("door", PartKind::Door),
    ("bay.", PartKind::WeaponsBay),
    (CABIN, PartKind::Canopy),
    ("bench", PartKind::Bench),
    ("drawer", PartKind::Drawer),
    ("fold_side", PartKind::Side),
    ("fold_source", PartKind::Lid),
    ("maxholstervalue", PartKind::Launcher),
    ("maxholdstervalue", PartKind::Launcher), // as the game spells it
    ("hide_lid", PartKind::Lid),
];
/// The whole name of a source. On the ground "gear" is the one in the gearbox.
const GEAR: &str = "gear";
const TERMINAL: &str = "terminal_source";
/// The game's value for canopies and aeroplane doors is 0 while they are open. They are shown closed at first all the same.
const CABIN: &str = "cabin";
/// The source "user" stands for something else on each model.
const USER: (&str, &str) = ("user", "wing_fold");

const ROLES: [&str; 3] = ["driver", "commander", "gunner"];

impl PartKind {
    fn of(animation: &Animation, is_aircraft: bool) -> Option<Self> {
        let (source, name) = (animation.source.to_lowercase(), animation.name.to_lowercase());
        match source.as_str() {
            GEAR => return is_aircraft.then_some(Self::Gear),
            TERMINAL => return Some(Self::Lid),
            _ if source == USER.0 => return name.starts_with(USER.1).then_some(Self::Wings),
            _ => {}
        }
        let kind = SOURCES.iter().find(|(word, _)| source.contains(word)).map(|&(_, kind)| kind);
        // small aeroplanes open their doors with the canopy's source
        if kind == Some(Self::Canopy) && name.contains("door") { Some(Self::Door) } else { kind }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Door => "door",
            Self::Hatch => "hatch",
            Self::Ramp => "ramp",
            Self::Gear => "landing gear",
            Self::Canopy => "canopy",
            Self::WeaponsBay => "weapons bay",
            Self::Wings => "wings",
            Self::Launcher => "missile launcher",
            Self::Bench => "bench",
            Self::Drawer => "drawer",
            Self::Lid => "lid",
            Self::Side => "side",
            Self::Extra(_) => "extra",
        }
    }

    /// The words for closed and open.
    pub fn states(self) -> [&'static str; 2] {
        match self {
            Self::Gear => ["Down", "Up"],
            Self::Bench | Self::Side => ["Down", "Up"],
            Self::Wings => ["Spread", "Folded"],
            Self::Launcher => ["Stowed", "Raised"],
            _ => ["Closed", "Open"],
        }
    }
}

impl Rig {
    /// `centre`: where the origin of the animations' axes lies. `start`: the value of a source or animation on a freshly
    /// spawned vehicle. `extras`: the names of the sources of parts that are there or not, by source in lower case.
    pub fn new(
        animations: &[Animation],
        parents: Vec<Option<usize>>,
        centre: Vec3,
        is_aircraft: bool,
        start: impl Fn(&Animation) -> f32,
        extras: &BTreeMap<String, String>,
    ) -> Self {
        let mut found: Vec<(String, PartKind, Vec<&Animation>)> = Vec::new();
        for animation in animations {
            let Some(kind) = PartKind::of(animation, is_aircraft) else { continue };
            if extra_of(animation, extras).is_some() {
                continue;
            }
            let source = animation.source.to_lowercase();
            match found.iter_mut().find(|(other, ..)| *other == source) {
                Some((_, _, all)) => all.push(animation),
                None => found.push((source, kind, vec![animation])),
            }
        }
        let bones_moved = |all: &[&Animation]| -> HashSet<usize> {
            all.iter().filter(|animation| moves_anything(animation)).map(|animation| animation.bone).collect()
        };
        // some have a second source that does the same at once
        let mut moved = HashSet::new();
        found.retain(|(_, _, all)| {
            let bones = bones_moved(all);
            let is_new = !bones.is_subset(&moved);
            moved.extend(bones);
            is_new
        });

        // after the moving parts, by their names
        let mut others: BTreeMap<(&str, String), Vec<&Animation>> = BTreeMap::new();
        for animation in animations {
            if let Some((source, name)) = extra_of(animation, extras) {
                others.entry((name, source)).or_default().push(animation);
            }
        }
        // which of the two states it is there in is found out below
        let extra = PartKind::Extra(PartState::Open);
        let mut names: Vec<&str> = vec![""; found.len()];
        for ((name, source), all) in others {
            names.push(name);
            found.push((source, extra, all));
        }

        let count = parents.len();
        let mut moves: Vec<Vec<BoneMove>> = (0..count).map(|_| Vec::new()).collect();
        let mut own_uses: Vec<Vec<PartUse>> = vec![Vec::new(); count];
        let mut parts = Vec::new();
        for (part, (source, kind, all)) in found.iter().enumerate() {
            let limits = all.iter().flat_map(|animation| [animation.min_value, animation.max_value]);
            let far = limits.fold(0.0, f32::max);
            let is_reversed = source.contains(CABIN);
            let values = match kind {
                // the two phases that a script gives such a source
                PartKind::Extra(_) => [0.0, 1.0],
                _ if is_reversed => [far, 0.0],
                _ => [0.0, far],
            };
            for animation in all {
                let uses = &mut own_uses[animation.bone];
                let hidden = values.map(|value| hides(animation, value));
                match uses.iter_mut().find(|known| known.part == part) {
                    Some(known) => known.hidden = [known.hidden[0] || hidden[0], known.hidden[1] || hidden[1]],
                    None if hidden.contains(&true) || moves_anything(animation) => uses.push(PartUse { part, hidden }),
                    None => {}
                }
                if moves_anything(animation) {
                    let to = values.map(|value| transform(animation, value, centre));
                    moves[animation.bone].push(BoneMove { part, to });
                }
            }
            let is_extra = matches!(kind, PartKind::Extra(_));
            let far = if is_extra { 1.0 } else { far };
            let is_open = !is_reversed && all.iter().any(|animation| start(animation) >= 0.5 * far);
            let start = if is_open { PartState::Open } else { PartState::Closed };
            let (name, kind) = if is_extra {
                let hides_at = |state: usize| all.iter().any(|animation| hides(animation, values[state]));
                // where one thing takes the place of another, it is as a script's phase 1
                let is_there = if hides_at(1) && !hides_at(0) { PartState::Closed } else { PartState::Open };
                (thing(names[part]), PartKind::Extra(is_there))
            } else {
                let role = ROLES.iter().find(|role| source.contains(*role));
                (role.map(|role| format!("{role}'s {}", kind.label())).unwrap_or_default(), *kind)
            };
            parts.push(MovingPart { name, kind, start });
        }
        let uses = (0..count).map(|bone| {
            let mut out: Vec<PartUse> = Vec::new();
            for own in chain(&parents, bone).flat_map(|bone| &own_uses[bone]) {
                match out.iter_mut().find(|known| known.part == own.part) {
                    Some(known) => known.hidden = [known.hidden[0] || own.hidden[0], known.hidden[1] || own.hidden[1]],
                    None => out.push(*own),
                }
            }
            out.sort_by_key(|used| used.part);
            out
        });
        Self { uses: uses.collect(), parts, parents, moves, rest: Vec::new(), bones: Vec::new() }
    }

    /// The parts that a bone belongs to: a hatch in a ramp belongs to both.
    pub fn uses(&self, bone: usize) -> &[PartUse] {
        self.uses.get(bone).map_or(&[], Vec::as_slice)
    }

    /// Whether the animation is one of a part's, which then sees to it.
    pub fn has(animation: &Animation, is_aircraft: bool, extras: &BTreeMap<String, String>) -> bool {
        PartKind::of(animation, is_aircraft).is_some() || extra_of(animation, extras).is_some()
    }

    /// How each of the extras is at first; they are the last of the parts.
    pub fn extra_starts(&self) -> Vec<PartState> {
        let extras = self.parts.iter().filter(|part| matches!(part.kind, PartKind::Extra(_)));
        extras.map(|part| part.start).collect()
    }

    pub fn start(&self) -> Vec<PartState> {
        self.parts.iter().map(|part| part.start).collect()
    }

    /// Takes note of a mesh at rest. `bones`: per vertex.
    pub fn hang(&mut self, mesh: &Shape, bones: Vec<Option<usize>>) {
        (self.rest, self.bones) = (mesh.positions.clone(), bones);
    }

    /// Moves the moving parts of the mesh.
    pub fn pose(&self, mesh: &mut Shape, states: &[PartState]) {
        let places = self.places(states);
        for (vertex, bone) in self.bones.iter().enumerate() {
            if let Some(bone) = bone {
                mesh.positions[vertex] = places[*bone].transform_point3(self.rest[vertex]);
            }
        }
        mesh.normals = mesh.smooth_normals();
        (mesh.min, mesh.max) = mesh.bounds();
    }

    /// Where each bone goes.
    fn places(&self, states: &[PartState]) -> Vec<Affine3A> {
        let own = |bone: usize| {
            let moves = self.moves[bone].iter().map(|step| step.to[usize::from(states[step.part] == PartState::Open)]);
            moves.fold(Affine3A::IDENTITY, |before, step| step * before)
        };
        // a bone's own moves are described on the closed model, so what it hangs off moves it afterwards
        let all: Vec<_> = (0..self.moves.len()).map(own).collect();
        let whole = |bone| chain(&self.parents, bone).fold(Affine3A::IDENTITY, |inner, bone| all[bone] * inner);
        (0..all.len()).map(whole).collect()
    }

    /// Leaves out parts that nothing on the model belongs to, and names the others by where they are.
    pub fn finish(mesh: &mut Mesh) {
        let mut places: BTreeMap<usize, (Vec3, Vec3)> = BTreeMap::new();
        for group in &mesh.groups {
            for used in &group.parts {
                let place = places.entry(used.part).or_insert((Vec3::MAX, Vec3::MIN));
                for corner in group.triangles.clone().flat_map(|triangle| mesh.corners(triangle)) {
                    *place = (place.0.min(corner), place.1.max(corner));
                }
            }
        }
        let numbers: BTreeMap<usize, usize> = places.keys().enumerate().map(|(new, &old)| (old, new)).collect();
        let renumber = |uses: &mut Vec<PartUse>| {
            uses.retain_mut(|used| numbers.get(&used.part).map(|&new| used.part = new).is_some());
        };
        mesh.groups.iter_mut().for_each(|group| renumber(&mut group.parts));
        let size = mesh.max - mesh.min;
        let middle = (mesh.max + mesh.min) / 2.0;
        let rig = &mut mesh.rig;
        rig.uses.iter_mut().for_each(renumber);
        for moves in &mut rig.moves {
            moves.retain_mut(|step| numbers.get(&step.part).map(|&new| step.part = new).is_some());
        }
        let mut number = 0;
        rig.parts.retain(|_| {
            number += 1;
            places.contains_key(&(number - 1))
        });
        let places: Vec<(Vec3, Vec3)> = places.into_values().collect();
        name(&mut rig.parts, &places, middle, size);
    }
}

/// The extra that an animation shows or hides, and its name. The config names it by the animation or by the source, as
/// for the value it starts at.
fn extra_of<'a>(animation: &Animation, extras: &'a BTreeMap<String, String>) -> Option<(String, &'a str)> {
    let Effect::Hide { .. } = animation.effect else { return None };
    let found = |key: &str| extras.get_key_value(&key.to_lowercase());
    found(&animation.name).or(found(&animation.source)).map(|(key, name)| (key.clone(), name.as_str()))
}

/// The game words many of its extras as what to do to be rid of them; a tickbox says what is there.
fn thing(name: &str) -> String {
    let thing = name.strip_prefix("Hide ").unwrap_or(name);
    let mut letters = thing.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// `places`: the box around each part. `middle` and `size`: those of the model.
fn name(parts: &mut [MovingPart], places: &[(Vec3, Vec3)], middle: Vec3, size: Vec3) {
    /// How far a part's middle is from the model's, as a share of the part's width, for it to be on one side.
    const ASIDE: f32 = 0.25;
    /// As a share of the model's length, rotors included.
    const AT_THE_END: f32 = 0.15;
    const APART: f32 = 0.03;
    let boxes = places;
    let places: Vec<Vec3> = boxes.iter().map(|(min, max)| (min + max) / 2.0).collect();
    let side = |number: usize| {
        let width = boxes[number].1.x - boxes[number].0.x;
        match places[number].x {
            x if x < -ASIDE * width => "left ",
            x if x > ASIDE * width => "right ",
            _ => "",
        }
    };
    let end = |place: Vec3| match (place.z - middle.z) / size.z {
        z if z > AT_THE_END => "rear ",
        z if z < -AT_THE_END => "front ",
        _ => "",
    };
    let mut alike: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
    for (number, part) in parts.iter().enumerate().filter(|(_, part)| part.name.is_empty()) {
        alike.entry((part.kind.label(), side(number))).or_default().push(number);
    }
    for ((label, side), mut numbers) in alike {
        numbers.sort_by(|&a, &b| places[a].z.total_cmp(&places[b].z));
        let is_apart = numbers.windows(2).all(|pair| places[pair[1]].z - places[pair[0]].z > APART * size.z);
        let count = numbers.len();
        for (i, &number) in numbers.iter().enumerate() {
            let along = match (count, i) {
                (1, _) if side.is_empty() && parts[number].kind == PartKind::Door => end(places[number]),
                (1, _) => "",
                (2 | 3, 0) if is_apart => "front ",
                (3, 1) if is_apart => "middle ",
                (2 | 3, _) if is_apart => "rear ",
                _ => "",
            };
            let count = if count > 1 && along.is_empty() { format!(" {}", i + 1) } else { String::new() };
            // doors on both sides may open together
            let is_pair = label == "door" && side.is_empty() && along.is_empty() && count.is_empty();
            let s = if is_pair { "s" } else { "" };
            parts[number].name = format!("{side}{along}{label}{s}{count}");
        }
    }
    for part in parts {
        let mut letters = part.name.chars();
        part.name = letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default();
    }
}

/// A bone and what it hangs off, from the inside out.
fn chain(parents: &[Option<usize>], bone: usize) -> impl Iterator<Item = usize> {
    std::iter::successors(Some(bone), |&bone| parents[bone]).take(parents.len())
}

/// Some only have an axis without a length.
fn moves_anything(animation: &Animation) -> bool {
    match &animation.effect {
        Effect::Turn { axis, angles, .. } => Vec3::from(*axis) != Vec3::ZERO && *angles != [0.0; 2],
        Effect::Slide { axis, offsets } => Vec3::from(*axis).length() * offsets[0].abs().max(offsets[1].abs()) > 1e-4,
        Effect::Hide { .. } => false,
    }
}

/// What an animation does at a value of its source, in the mesh's axes.
fn transform(animation: &Animation, value: f32, centre: Vec3) -> Affine3A {
    let share = animation.share(value).clamp(0.0, 1.0);
    let between = |[from, to]: [f32; 2]| from + (to - from) * share;
    // x changes sign on the way from the file, for places and axes; that also turns the game's left-handed angles into
    // right-handed ones
    let mirror = Vec3::new(-1.0, 1.0, 1.0);
    match &animation.effect {
        Effect::Turn { centre: from_centre, axis, angles } => {
            let place = (Vec3::from(*from_centre) + centre) * mirror;
            let axis = (Vec3::from(*axis) * mirror).normalize();
            let turn = Quat::from_axis_angle(axis, -between(*angles));
            Affine3A::from_translation(place) * Affine3A::from_quat(turn) * Affine3A::from_translation(-place)
        }
        Effect::Slide { axis, offsets } => Affine3A::from_translation(Vec3::from(*axis) * mirror * between(*offsets)),
        Effect::Hide { .. } => Affine3A::IDENTITY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn animation(name: &str, source: &str, bone: usize, effect: Effect) -> Animation {
        Animation { name: name.into(), source: source.into(), min_value: 0.0, max_value: 1.0, bone, effect }
    }

    fn turn(angle: f32) -> Effect {
        Effect::Turn { centre: [1.0, 0.0, 0.0], axis: [0.0, 1.0, 0.0], angles: [0.0, angle] }
    }

    /// Bones: 0 body, 1 left door hinged at its front, 2 its handle, 3 a hatch cover that goes away as it opens.
    fn rig() -> Rig {
        let slide = Effect::Slide { axis: [0.0, 0.0, 2.0], offsets: [0.0, 0.5] };
        let animations = [
            animation("door_rot", "Door_L", 1, turn(std::f32::consts::FRAC_PI_2)),
            animation("handle", "door_l", 2, slide),
            animation("cover", "hatchDriver", 3, Effect::Hide { hide_value: 1.0, unhide_value: -1.0 }),
            animation("hatch", "hatchdriver", 3, turn(1.0)),
            animation("door_again", "door_l_instant", 1, turn(1.5)),
            animation("lever", "gear", 0, turn(1.0)),
            animation("damaged", "damage", 1, turn(1.0)),
        ];
        Rig::new(
            &animations,
            vec![None, Some(0), Some(1), Some(0)],
            Vec3::ZERO,
            false,
            |a| {
                if a.name == "hatch" { 1.0 } else { 0.0 }
            },
            &BTreeMap::new(),
        )
    }

    #[test]
    fn an_extra_is_a_part_that_is_there_or_not() {
        let hide = |bone, source: &str| Animation {
            name: source.into(),
            source: "proxy".into(),
            bone,
            min_value: 0.0,
            max_value: 1.0,
            effect: Effect::Hide { hide_value: 0.5, unhide_value: 0.0 },
        };
        let animations = [hide(0, "LightBar"), hide(1, "unnamed")];
        let extras = BTreeMap::from([("lightbar".to_owned(), "Hide light bar".to_owned())]);
        let rig = Rig::new(&animations, vec![None; 2], Vec3::ZERO, false, |_| 0.0, &extras);
        assert_eq!(rig.parts.len(), 1);
        let part = &rig.parts[0];
        // its phase 1 hides it, so it is there at first, which counts as closed
        assert_eq!((part.name.as_str(), part.start), ("Light bar", PartState::Closed));
        assert_eq!(part.kind, PartKind::Extra(PartState::Closed));
        assert_eq!(rig.uses(0), [PartUse { part: 0, hidden: [false, true] }]);
        assert!(rig.uses(1).is_empty());
    }

    #[test]
    fn a_source_is_one_part_and_what_only_looks_like_one_is_none() {
        let rig = rig();
        let kinds: Vec<_> = rig.parts.iter().map(|part| part.kind).collect();
        assert_eq!(kinds, [PartKind::Door, PartKind::Hatch]);
        assert_eq!(rig.start(), [PartState::Closed, PartState::Open]);
        assert!(rig.uses(0).is_empty());
        assert_eq!(rig.uses(2), [PartUse { part: 0, hidden: [false; 2] }], "the handle goes with its door");
        assert_eq!(rig.uses(3), [PartUse { part: 1, hidden: [false, true] }]);
    }

    #[test]
    fn a_door_swings_outwards_and_takes_its_handle_along() {
        let rig = rig();
        let closed = rig.places(&[PartState::Closed; 2]);
        assert!(closed.iter().all(|bone| bone.abs_diff_eq(Affine3A::IDENTITY, 1e-6)));
        let open = rig.places(&[PartState::Open, PartState::Closed]);
        // the file has +x on the left, the mesh on the right: this is the left side
        let end = open[1].transform_point3(Vec3::new(-1.0, 0.0, 1.0));
        assert!(end.abs_diff_eq(Vec3::new(-2.0, 0.0, 0.0), 1e-5), "{end}");
        let handle = open[2].transform_point3(Vec3::new(-1.0, 0.0, 0.0));
        assert!(handle.abs_diff_eq(Vec3::new(-2.0, 0.0, 0.0), 1e-5), "{handle}");
        assert!(open[3].abs_diff_eq(Affine3A::IDENTITY, 1e-6));
    }

    #[test]
    fn parts_are_named_by_where_they_are() {
        let part = |kind| MovingPart { name: String::new(), kind, start: PartState::Closed };
        let mut parts = vec![part(PartKind::Door); 5];
        parts.push(MovingPart { name: "driver's hatch".into(), ..part(PartKind::Hatch) });
        parts.push(part(PartKind::Canopy));
        let at = |x: f32, z: f32, width: f32| {
            let half = Vec3::new(width / 2.0, 0.5, 0.5);
            (Vec3::new(x, 1.0, z) - half, Vec3::new(x, 1.0, z) + half)
        };
        let places = [
            at(1.0, -1.0, 0.2),
            at(-1.0, 1.0, 0.2),
            at(-1.0, -1.0, 0.2),
            at(0.0, 3.0, 2.0),
            at(1.1, 0.5, 0.2),
            at(0.0, 0.0, 1.0),
            at(0.0, -2.0, 1.0),
        ];
        name(&mut parts, &places, Vec3::Y, Vec3::new(2.2, 2.0, 6.0));
        let names: Vec<_> = parts.iter().map(|part| part.name.as_str()).collect();
        let doors = ["Right front door", "Left rear door", "Left front door", "Rear door", "Right rear door"];
        assert_eq!(names, [&doors[..], &["Driver's hatch", "Canopy"]].concat());
    }
}

//! Names for the pieces of a uniform or backpack, so that one knows what a place on the texture is. The body parts and how
//! they follow from the skeleton are those of the Python Texture Designer.

use std::collections::HashMap;

use glam::Vec3;

use crate::catalogue::Subject;
use crate::mesh::Mesh;

/// A piece of the skeleton's bone name, and the part of the body it moves. The first that fits counts.
const BODY: [(&str, &str); 13] = [
    ("hand", "glove"),
    ("forearm", "forearm"),
    ("shoulder", "shoulder"),
    ("arm", "upper arm"),
    ("foot", "boot"),
    ("toe", "boot"),
    ("upleg", "thigh"),
    ("leg", "lower leg"),
    ("pelvis", "hips"),
    ("spine3", "chest"),
    ("spine", "waist"),
    ("neck", "collar"),
    ("head", "head"),
];
/// How much of a piece has to face one way for its name to say so: 0 when it goes all around, 1 when it is flat.
const ONE_WAY: f32 = 0.45;
/// How much of a piece has to be on one side of the body for its name to say so. Some trousers are one piece.
const ONE_SIDE: f32 = 0.8;

/// What each triangle belongs to. A piece hangs together on the model and on the texture.
#[derive(Default)]
pub struct Parts {
    names: Vec<String>,
    /// Per triangle of the mesh; empty for vehicles, whose pieces have no names.
    of_triangle: Vec<usize>,
}

impl Parts {
    /// `bones`: the name of the bone that holds each vertex, in lower case; it may be shorter than the vertices.
    pub fn new(mesh: &Mesh, bones: &[Option<&str>], subject: Subject) -> Self {
        if subject == Subject::Vehicle {
            return Self::default();
        }
        let of_triangle = pieces(mesh);
        #[derive(Clone, Default)]
        struct Piece<'a> {
            facing: Vec3,
            area: f32,
            area_by_bone: HashMap<&'a str, f32>,
        }
        let mut found = vec![Piece::default(); of_triangle.iter().max().map_or(0, |last| last + 1)];
        for (triangle, &piece) in of_triangle.iter().enumerate() {
            let [a, b, c] = mesh.corners(triangle);
            let normal = (b - a).cross(c - a);
            found[piece].facing += normal;
            found[piece].area += normal.length();
            for bone in mesh.triangles[triangle].iter().filter_map(|&v| *bones.get(v as usize)?) {
                *found[piece].area_by_bone.entry(bone).or_default() += normal.length();
            }
        }
        let name = |piece: Piece| {
            let facing = piece.facing / piece.area;
            if subject == Subject::Backpack {
                // the wearer looks to -z, so that side of the bag lies against the back
                return direction(facing, ["wearer's side", "outer side"]).unwrap_or("several sides").to_owned();
            }
            let part = body_part(&piece.area_by_bone);
            match direction(facing, ["front", "back"]) {
                Some(towards @ ("left" | "right")) if part.starts_with(towards) => format!("{part}, outer side"),
                Some("left" | "right") if part.starts_with("left") || part.starts_with("right") => {
                    format!("{part}, inner side")
                }
                Some(towards) => format!("{part}, {towards}"),
                None => part,
            }
        };
        Self { names: found.into_iter().map(name).collect(), of_triangle }
    }

    /// `None` on vehicles.
    pub fn name(&self, triangle: usize) -> Option<&str> {
        self.of_triangle.get(triangle).map(|&piece| self.names[piece].as_str())
    }
}

/// The part that most of the area belongs to.
fn body_part(area_by_bone: &HashMap<&str, f32>) -> String {
    let main = area_by_bone.iter().max_by(|a, b| a.1.total_cmp(b.1)).map_or("", |(bone, _)| bone);
    let part = BODY.iter().find(|(word, _)| main.contains(word)).map_or("body", |&(_, part)| part);
    let area = |side: &str| area_by_bone.iter().filter(|(bone, _)| bone.starts_with(side)).map(|(_, area)| area).sum();
    let (left, right): (f32, f32) = (area("left"), area("right"));
    match main {
        _ if main.starts_with("left") && left > ONE_SIDE * (left + right) => format!("left {part}"),
        _ if main.starts_with("right") && right > ONE_SIDE * (left + right) => format!("right {part}"),
        _ => part.to_owned(),
    }
}

/// `along`: the words for the wearer's front and back. `None` when the piece goes all around.
fn direction(facing: Vec3, along: [&'static str; 2]) -> Option<&'static str> {
    let axis = facing.abs().max_position();
    let (negative, positive) = [("left", "right"), ("underside", "top"), (along[0], along[1])][axis];
    (facing[axis].abs() > ONE_WAY).then_some(if facing[axis] > 0.0 { positive } else { negative })
}

/// The number of the piece that each triangle belongs to. Pieces hang together where vertices share both their place on
/// the model and that on the texture: the model splits vertices at hard edges too, which do not part a piece.
fn pieces(mesh: &Mesh) -> Vec<usize> {
    fn root(parents: &mut [usize], mut at: usize) -> usize {
        while parents[at] != at {
            parents[at] = parents[parents[at]];
            at = parents[at];
        }
        at
    }
    const PER_METRE: f32 = 1e4;
    const PER_TEXTURE: f32 = 1e5;
    let mut welded = HashMap::new();
    let mut parents: Vec<usize> = (0..mesh.positions.len()).collect();
    for (vertex, (position, uv)) in mesh.positions.iter().zip(&mesh.uvs).enumerate() {
        let place = ((position * PER_METRE).round().as_ivec3(), (uv * PER_TEXTURE).round().as_ivec2());
        parents[vertex] = *welded.entry(place).or_insert(vertex);
    }
    for triangle in &mesh.triangles {
        let [a, b, c] = triangle.map(|v| root(&mut parents, v as usize));
        parents[b] = a;
        let c = root(&mut parents, c);
        parents[c] = a;
    }
    let mut numbers = HashMap::new();
    let numbered = mesh.triangles.iter().map(|triangle| {
        let next = numbers.len();
        *numbers.entry(root(&mut parents, triangle[0] as usize)).or_insert(next)
    });
    numbered.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::tests::sample;

    #[test]
    fn pieces_are_named_by_what_moves_them_and_where_they_face() {
        let mesh = sample();
        let bones: Vec<_> = [[Some("leftforearm"); 4], [Some("spine3"); 4], [None; 4]].concat();
        let uniform = Parts::new(&mesh, &bones, Subject::Uniform);
        let names: Vec<_> = (0..6).map(|triangle| uniform.name(triangle).unwrap()).collect();
        assert_eq!(
            names,
            ["left forearm, back", "left forearm, back", "chest, back", "chest, back", "body, back", "body, back"]
        );
        assert_eq!(Parts::new(&mesh, &bones, Subject::Backpack).name(0), Some("outer side"));
        assert_eq!(Parts::new(&mesh, &bones, Subject::Vehicle).name(0), None);
    }

    #[test]
    fn body_parts_come_from_bones() {
        let of = |bones: &[(&'static str, f32)]| body_part(&bones.iter().copied().collect());
        let bones = ["righthandthumb1", "leftarmroll", "rightupleg", "rightleg", "spine1", "pelvis", ""];
        let parts = bones.map(|bone| of(&[(bone, 1.0)]));
        assert_eq!(parts, ["right glove", "left upper arm", "right thigh", "right lower leg", "waist", "hips", "body"]);
        assert_eq!(of(&[("leftupleg", 1.0), ("rightupleg", 0.9)]), "thigh");
        assert_eq!(direction(Vec3::splat(0.4), ["front", "back"]), None);
        assert_eq!(direction(Vec3::new(0.0, -1.0, 0.0), ["front", "back"]), Some("underside"));
    }
}

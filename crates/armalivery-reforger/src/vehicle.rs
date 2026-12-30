//! An opened vehicle: from the game's files to a model that can be shown and painted.

use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;

use anyhow::{Result, ensure};
use enfusion_formats::pak::GameFiles;
use glam::{IVec3, Vec2, Vec3};
use paint_core::{Origin, Slot, mips};
use paint_ui::gpu::Gpu;
use paint_ui::mesh::{self, Group, Hidden, Mesh, PartState, PartUse};
use paint_ui::model::{Look as Drawn, Model, SlotLayout};
use rayon::prelude::*;

use crate::catalogue::{Entry, short};
use crate::material::{Kind, Look, look};
use crate::object::{self, Part};

/// Side of the canvas for a material that is one plain colour.
const PLAIN_SIDE: u32 = 1024;
/// The first two parts of every vehicle: all that is seen from outside, and all that is not. Its doors and the like follow.
pub const OUTSIDE: usize = 0;
pub const INSIDE: usize = 1;

pub struct Vehicle {
    pub name: String,
    /// The prefab.
    pub path: String,
    /// The parts that can be hidden.
    pub parts: Vec<String>,
    /// What cannot be shown, in words.
    pub problems: Vec<String>,
    model: Model,
}

impl Deref for Vehicle {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.model
    }
}

/// A material with all triangles that show it.
struct Sheet {
    material: String,
    /// The same for the other colours of the vehicle, whose materials are laid out alike.
    layout: String,
    look: Look,
    faces: Vec<Face>,
}

struct Face {
    part: usize,
    corners: [Vec3; 3],
    uvs: [Vec2; 3],
    /// As long as twice its area.
    normal: Vec3,
}

impl Vehicle {
    /// Also returns the slots' textures as the game has them. The slots on the graphics card are still empty.
    /// `known`: the materials that a project has already, whose slots come first.
    pub fn open(files: &GameFiles, gpu: &Gpu, entry: &Entry, known: &[String]) -> Result<(Self, Vec<Slot>)> {
        let found = object::load(files, &entry.path)?;
        let mut parts = vec!["Outside".to_owned(), "Inside".to_owned()];
        for part in &found {
            let name = part.slot.replace('_', " ");
            if !name.is_empty() && !parts.contains(&name) {
                parts.push(name);
            }
        }
        let (mut sheets, problems) = sheets(files, &found, &parts);
        ensure!(!sheets.is_empty(), "nothing of it can be shown:\n{}", problems.join("\n"));
        let place = |sheet: &Sheet| {
            let known = known.iter().position(|key| *key == sheet.material).unwrap_or(known.len());
            (!sheet.look.is_paintable(), known, is_inside(&sheet.material))
        };
        sheets.sort_by_key(place);

        let (mesh, sheet_of) = mesh(&sheets, &entry.path);
        let (mut slots, mut layouts, mut pictures) = (Vec::new(), Vec::new(), Vec::new());
        for (number, Sheet { material, layout, look, .. }) in sheets.into_iter().enumerate() {
            let is_paintable = look.is_paintable();
            let (size, pixels) = (look.image.size, look.image.pixels);
            if !is_paintable {
                let levels = mips::chain(pixels, size);
                let levels: Vec<_> = levels.iter().map(|(pixels, size)| (pixels.as_flattened(), *size)).collect();
                pictures.push(gpu.texture(&levels));
                continue;
            }
            let is_plain = size == [1, 1];
            let wanted = if is_plain { [PLAIN_SIDE; 2] } else { size };
            let origin = mesh.slots[number].origin.clone();
            let mut slot = Slot::new(short(&material).to_owned(), wanted, mips::resized(pixels, size, wanted))?;
            slot.layout = layout;
            slots.push(slot.of(origin, Some(number)));
            layouts.push(SlotLayout::new(gpu, &mesh, number, wanted, !is_plain));
        }
        let drawn = |sheet: usize| {
            let see_through = sheet >= layouts.len();
            let texture = if see_through { &pictures[sheet - layouts.len()] } else { &layouts[sheet].texture };
            Drawn { material: gpu.material(Some(texture), [1.0; 4], 0.0), see_through }
        };
        let drawn = sheet_of.into_iter().map(drawn).collect();
        let model = Model::new(gpu, mesh, layouts, drawn, Vec::new());
        Ok((Self { name: entry.name.clone(), path: entry.path.clone(), parts, problems, model }, slots))
    }

    /// As [`Entry::short`].
    pub fn short(&self) -> &str {
        short(&self.path)
    }

    /// Everything is shown at first.
    pub fn start(&self) -> Vec<PartState> {
        vec![PartState::Closed; self.parts.len()]
    }
}

/// Whether a material is only seen from inside. The game's materials say so in their names, in several ways.
pub fn is_inside(material: &str) -> bool {
    let name = short(material).to_lowercase();
    name.split('_').any(|word| {
        word == "int"
            || ["interior", "interier", "dashboard", "dial", "gauge", "seat"]
                .iter()
                .any(|start| word.starts_with(start))
    })
}

/// The parts by their materials, and what is wrong with the materials that cannot be shown.
fn sheets(files: &GameFiles, found: &[Part], parts: &[String]) -> (Vec<Sheet>, Vec<String>) {
    let mut by_material: Vec<(&str, Vec<&Part>)> = Vec::new();
    for part in found {
        match by_material.iter_mut().find(|(material, _)| material.eq_ignore_ascii_case(&part.material)) {
            Some((_, parts)) => parts.push(part),
            None => by_material.push((&part.material, vec![part])),
        }
    }
    let looks: Vec<_> = by_material.par_iter().map(|(material, _)| look(files, material)).collect();
    let (mut sheets, mut problems) = (Vec::new(), Vec::new());
    for ((material, found), look) in by_material.into_iter().zip(looks) {
        match look {
            Ok(None) => {}
            Ok(Some(look)) => {
                let mut faces: Vec<_> = found.iter().flat_map(|part| faces(part, &look, parts)).collect();
                faces.sort_by_key(|face| face.part);
                sheets.push(Sheet { material: material.to_owned(), layout: layout(&found, &look), look, faces });
            }
            Err(error) => problems.push(format!("{error:#}")),
        }
    }
    sheets.retain(|sheet| !sheet.faces.is_empty());
    (sheets, problems)
}

/// What a material takes the place of on most of its surface, and how it is laid on there.
fn layout(found: &[&Part], look: &Look) -> String {
    let mut triangles = BTreeMap::new();
    found.iter().for_each(|part| *triangles.entry(part.source.as_str()).or_insert(0) += part.triangles.len());
    let (source, _) = triangles.into_iter().max_by_key(|(_, count)| *count).expect("a material is on some part");
    format!("{source}, UV set {} by {} from {}", look.uv_set, look.scale, look.offset)
}

/// Those without a surface are left out: nothing can be seen of them, and they face nowhere.
fn faces(part: &Part, look: &Look, parts: &[String]) -> Vec<Face> {
    let name = part.slot.replace('_', " ");
    let number = parts.iter().position(|part| *part == name).unwrap_or(OUTSIDE);
    // a model with one set has it in the place of both
    let uvs = &part.uv_sets[look.uv_set.min(part.uv_sets.len() - 1)];
    let face = |triangle: &[u16; 3]| {
        let [a, b, c] = triangle.map(|corner| part.positions[usize::from(corner)]);
        let normal = (b - a).cross(c - a);
        normal.try_normalize()?;
        let uvs = triangle.map(|corner| uvs[usize::from(corner)] * look.scale + look.offset);
        Some(Face { part: number, corners: [a, b, c], uvs, normal })
    };
    part.triangles.iter().filter_map(face).collect()
}

/// Also returns the number of each group's sheet. The slots are the first sheets, those that can be painted.
fn mesh(sheets: &[Sheet], prefab: &str) -> (Mesh, Vec<usize>) {
    let mut mesh = Mesh {
        positions: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        triangles: Vec::new(),
        groups: Vec::new(),
        slots: Vec::new(),
        min: Vec3::ZERO,
        max: Vec3::ZERO,
    };
    let mut sheet_of = Vec::new();
    for (number, sheet) in sheets.iter().enumerate() {
        let is_paintable = sheet.look.is_paintable();
        if is_paintable {
            mesh.slots.push(mesh::Slot {
                origin: Origin { key: sheet.material.clone(), class: prefab.to_owned(), number },
                number: Some(number),
                selection: short(&sheet.material).to_owned(),
                texture: sheet.material.clone(),
                empty_in_game: false,
                triangles: sheet.faces.len(),
                unpaintable: None,
            });
        }
        let side = if is_inside(&sheet.material) { INSIDE } else { OUTSIDE };
        let normals = smooth_normals(&sheet.faces);
        let mut known = HashMap::new();
        let faces = sheet.faces.iter().zip(normals).collect::<Vec<_>>();
        for faces in faces.chunk_by(|(a, _), (b, _)| a.part == b.part) {
            let start = mesh.triangles.len();
            for (face, normals) in faces {
                mesh.triangles.push(std::array::from_fn(|corner| {
                    let vertex = (face.corners[corner], normals[corner], face.uvs[corner]);
                    let (position, normal, uv) = vertex;
                    let bits = (position.to_array(), normal.to_array(), uv.to_array());
                    let bits = (bits.0.map(f32::to_bits), bits.1.map(f32::to_bits), bits.2.map(f32::to_bits));
                    *known.entry(bits).or_insert_with(|| {
                        mesh.positions.push(position);
                        mesh.normals.push(normal);
                        mesh.uvs.push(uv);
                        mesh.positions.len() as u32 - 1
                    })
                }));
            }
            let part = faces[0].0.part;
            let parts = [side].into_iter().chain((part != OUTSIDE).then_some(part));
            mesh.groups.push(Group {
                triangles: start..mesh.triangles.len(),
                slot: is_paintable.then_some(number),
                kind: if sheet.look.kind == Kind::Glass { mesh::Kind::Glass } else { mesh::Kind::Textured },
                texture: String::new(),
                material: sheet.material.clone(),
                hidden: Hidden::No,
                parts: parts.map(|part| PartUse { part, hidden: [false; 2] }).collect(),
            });
            sheet_of.push(number);
        }
    }
    (mesh.min, mesh.max) = mesh.bounds();
    (mesh, sheet_of)
}

/// For each corner. Edges stay sharp where faces meet at more than 40 degrees.
fn smooth_normals(faces: &[Face]) -> Vec<[Vec3; 3]> {
    const SHARP: f32 = 0.766;
    let key = |place: Vec3| -> IVec3 { (place * 10_000.0).round().as_ivec3() };
    // large faces count more
    let mut around: HashMap<_, Vec<Vec3>> = HashMap::new();
    for face in faces {
        face.corners.iter().for_each(|&corner| around.entry(key(corner)).or_default().push(face.normal));
    }
    let normals = |face: &Face| {
        let own = face.normal.normalize();
        face.corners.map(|corner| {
            let near = around[&key(corner)].iter().filter(|other| other.normalize().dot(own) > SHARP);
            near.sum::<Vec3>().normalize_or(own)
        })
    };
    faces.par_iter().map(normals).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material::Image;

    /// A strip of squares, each as [its part, turned up or not].
    fn sheet(squares: &[(usize, bool)]) -> Sheet {
        let part = |(number, &(part, is_up)): (usize, &(usize, bool))| {
            let at =
                |x: f32, y: f32| Vec3::new(number as f32 + x, if is_up { 0.0 } else { y }, if is_up { y } else { 0.0 });
            let corners = [at(0.0, 0.0), at(1.0, 0.0), at(1.0, 1.0), at(0.0, 1.0)];
            [[0, 1, 2], [0, 2, 3]].map(|triangle: [usize; 3]| {
                let [a, b, c] = triangle.map(|corner| corners[corner]);
                Face { part, corners: [a, b, c], uvs: [a, b, c].map(|p| p.truncate()), normal: (b - a).cross(c - a) }
            })
        };
        let image = Image { size: [1; 2], pixels: vec![[255; 4]], roughness: vec![255] };
        let look = Look { kind: Kind::Plain, image, uv_set: 0, scale: Vec2::ONE, offset: Vec2::ZERO };
        Sheet {
            material: "a/Body_int.emat".into(),
            layout: String::new(),
            look,
            faces: squares.iter().enumerate().flat_map(part).collect(),
        }
    }

    #[test]
    fn the_names_of_materials_say_what_is_inside() {
        for inside in ["UAZ469_Body_int", "S105_Interior_02", "UH_1H_Interior01", "Ural_4320_Dashboard", "UH1H_Dials"] {
            assert!(is_inside(&format!("Assets/{inside}.emat")), "{inside}");
        }
        for outside in ["UAZ469_Body", "Ural_4320_Glass02", "HMMWV_Body_Paint", "Assets_int/UAZ469_Wheel"] {
            assert!(!is_inside(&format!("{outside}.emat")), "{outside}");
        }
    }

    #[test]
    fn every_part_of_a_material_is_a_group_that_can_be_hidden() {
        let (mesh, sheet_of) = mesh(&[sheet(&[(OUTSIDE, false), (OUTSIDE, false), (2, false)])], "a.et");
        let parts = |group: usize| mesh.groups[group].parts.iter().map(|used| used.part).collect::<Vec<_>>();
        assert_eq!((parts(0), parts(1), sheet_of), (vec![INSIDE], vec![INSIDE, 2], vec![0, 0]));
        assert_eq!((mesh.groups[0].triangles.clone(), mesh.groups[1].triangles.clone()), (0..4, 4..6));
        assert_eq!(mesh.positions.len(), 8, "neighbours share their corners");
    }

    #[test]
    fn edges_are_sharp_and_flat_places_smooth() {
        let normals = smooth_normals(&sheet(&[(OUTSIDE, false), (OUTSIDE, true)]).faces);
        assert!(normals.iter().flatten().all(|normal| normal.abs().max_element() > 0.999));
    }
}

//! Turns a class's model into triangles ready to draw and pick.
//!
//! Axes: the model file has +x left, +y up, +z rear (left-handed). Views use +x right, +y up, +z rear (right-handed), so
//! only x changes sign and nothing is mirrored on screen. UVs run from the top left of the texture.

use std::collections::HashMap;

use a3_formats::odol::{self, Lod};
use anyhow::{Context, Result, bail};
use glam::{Vec2, Vec3};
use paint_core::Origin;

use crate::catalogue::{Catalogue, Category, Object, Subject, hidden_bones, is_image};
use crate::moving::{PartState, PartUse, Rig};
use crate::parts::Parts;

pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<Vec2>,
    pub triangles: Vec<[u32; 3]>,
    /// Consecutive runs of `triangles`.
    pub groups: Vec<Group>,
    pub slots: Vec<Slot>,
    /// Whether the model has plates for a squad's logo that are not one of the class's own slots.
    pub has_logo_plates: bool,
    /// Box of the triangles shown at first.
    pub min: Vec3,
    pub max: Vec3,
    pub parts: Parts,
    pub rig: Rig,
    /// As in the file, with all that moves at rest.
    rest: Vec<Vec3>,
    /// Per vertex; empty when nothing moves.
    bones: Vec<Option<usize>>,
}

/// Triangles that are drawn and switched on or off together.
pub struct Group {
    pub triangles: std::ops::Range<usize>,
    pub slot: Option<usize>,
    pub kind: Kind,
    /// Game path or procedural colour; empty when the group has none.
    pub texture: String,
    pub material: String,
    pub hidden: Hidden,
    /// The moving parts it belongs to.
    pub parts: Vec<PartUse>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Textured,
    Glass,
}

/// Why a group is not shown at first, or ever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hidden {
    No,
    /// Hidden on a freshly spawned vehicle, or by an empty slot texture.
    InGame,
    /// Never shown: blur discs, muzzle flashes, the squad logo plate and faces without a texture.
    Helper,
}

/// One of the class's `hiddenSelections`, or the plates for the squad's logo.
#[derive(Clone)]
pub struct Slot {
    pub origin: Origin,
    /// Its number in the class; `None` when only another variant of the model has it, whose slot this is then.
    pub number: Option<usize>,
    pub selection: String,
    pub texture: String,
    /// The class gives this slot an empty texture, which hides it in game.
    pub empty_in_game: bool,
    /// Those that can be painted.
    pub triangles: usize,
    /// Why nothing can be painted here, if so.
    pub unpaintable: Option<&'static str>,
}

/// The selection of the plates that show the squad's logo. The class does not name it among its slots, so it has no number,
/// but `setObjectTexture` takes its name.
pub const SQUAD_LOGO: &str = "clan";
/// The selection for the patch on a soldier's shoulder.
pub const INSIGNIA: &str = "insignia";
const IS_INSIGNIA: &str = "the unit's insignia patch, which is not part of the uniform's texture: scripts set it with BIS_fnc_setUnitInsignia";
const NO_GEOMETRY: &str = "the class names this slot, but no part of the model uses it";
const TAKEN: &str = "another slot sets the texture of its part of the model";

const BLUR_WORDS: [&str; 1] = ["blur"];
const FLASH_WORDS: [&str; 2] = ["zasleh", "muzzle"];
const NO_SQUAD_LOGO: &str = "bis_klan";
const ALPHA_HELPER: &str = "default_alpha";
const GLASS: &str = "glass";

impl Mesh {
    /// `with_logo`: whether the plates for the squad's logo are a slot, should the model have any.
    pub fn build(catalogue: &Catalogue, object: &Object, with_logo: bool) -> Result<Self> {
        let data = catalogue.files.read(&object.model)?;
        let config = catalogue.class(&object.config);
        let read = || -> a3_formats::Result<_> {
            let model = odol::Model::parse(&data)?;
            let lod = model.read_lod(0)?;
            Ok((model, lod))
        };
        let (model, lod) = read().with_context(|| format!("could not read {}", object.model))?;

        let bone_index: HashMap<String, usize> =
            model.bones.iter().enumerate().map(|(i, bone)| (bone.name.to_lowercase(), i)).collect();
        let parents: Vec<_> = model.bones.iter().map(|b| bone_index.get(&b.parent.to_lowercase()).copied()).collect();
        let is_aircraft = matches!(object.category, Category::Helicopter | Category::Plane);
        let start = config.start_value();
        // the moving parts see to their own
        let others = model.animations.iter().filter(|animation| !Rig::has(animation, is_aircraft));
        let hidden_bones = hidden_bones(others, &parents, &start);
        let hidden_vertices: Vec<bool> =
            lod.main_bones.iter().map(|bone| bone.is_some_and(|bone| hidden_bones.contains(&bone))).collect();

        let (mut selections, mut textures) = (config.hidden_selections(), config.hidden_selection_textures());
        let subject = object.category.subject();
        let has_logo_plates = subject == Subject::Vehicle && has_logo_plates(&lod, &selections);
        if has_logo_plates && with_logo {
            textures.truncate(selections.len()); // some classes have more textures than slots
            selections.push(SQUAD_LOGO.into());
        }
        let rig = match subject {
            Subject::Vehicle => Rig::new(&model.animations, parents, model.centre.into(), is_aircraft, &start),
            Subject::Uniform | Subject::Backpack => Rig::default(),
        };
        let mut mesh =
            Self::from_lod(&lod, model.centre.into(), &hidden_vertices, &rig, subject, &selections, &textures)
                .with_context(|| format!("could not use {}", object.model))?;
        mesh.has_logo_plates = has_logo_plates;
        // the squad logo, which is not one of the class's own, keeps its name for a key
        let keys = catalogue.slot_keys(object).into_iter().map(Some).chain([None]);
        for (slot, key) in mesh.slots.iter_mut().zip(keys) {
            slot.origin.class = object.class.clone();
            slot.origin.key = key.unwrap_or_else(|| SQUAD_LOGO.into());
        }
        let bone_names: Vec<_> = model.bones.iter().map(|bone| bone.name.to_lowercase()).collect();
        let bones: Vec<_> = lod.main_bones.iter().map(|bone| bone.map(|bone| bone_names[bone].as_str())).collect();
        mesh.parts = Parts::new(&mesh, &bones, subject);
        mesh.rig = rig;
        Rig::finish(&mut mesh);
        if !mesh.rig.parts.is_empty() {
            mesh.bones = lod.main_bones;
            mesh.pose(&mesh.rig.start());
        }
        Ok(mesh)
    }

    /// Moves the moving parts.
    pub fn pose(&mut self, states: &[PartState]) {
        let bones = self.rig.pose(states);
        for (vertex, bone) in self.bones.iter().enumerate() {
            if let Some(bone) = bone {
                self.positions[vertex] = bones[*bone].transform_point3(self.rest[vertex]);
            }
        }
        self.normals = self.smooth_normals();
        (self.min, self.max) = self.bounds();
    }

    /// `centre`: where the LOD's origin lies. The parts are not named yet.
    fn from_lod(
        lod: &Lod,
        centre: Vec3,
        hidden_vertices: &[bool],
        rig: &Rig,
        subject: Subject,
        selections: &[String],
        textures: &[String],
    ) -> Result<Self> {
        let sections = SectionRoles::new(lod, selections, textures);
        let slots = (0..selections.len()).map(|slot| {
            let model_texture = || {
                let mut own =
                    (0..lod.sections.len()).filter(|&s| sections.slot[s] == Some(slot)).map(|s| texture_of(lod, s));
                own.find(|texture| !texture.is_empty()).unwrap_or_default()
            };
            let configured = textures.get(slot).filter(|texture| !texture.is_empty()).cloned();
            Slot {
                origin: Origin { key: selections[slot].clone(), class: String::new(), number: slot },
                number: Some(slot),
                selection: selections[slot].clone(),
                // what the plates have in the model stands for no logo
                texture: configured
                    .unwrap_or_else(|| if selections[slot] == SQUAD_LOGO { String::new() } else { model_texture() }),
                empty_in_game: textures.get(slot).is_some_and(String::is_empty),
                triangles: 0,
                unpaintable: (subject == Subject::Uniform && selections[slot] == INSIGNIA).then_some(IS_INSIGNIA),
            }
        });
        let positions = lod.positions.iter().map(|&position| Vec3::from(position) + centre);
        let positions: Vec<_> = positions.map(|p| Vec3::new(-p.x, p.y, p.z)).collect();
        let mut mesh = Self {
            rest: positions.clone(),
            positions,
            normals: Vec::new(),
            uvs: lod.uvs.iter().map(|&uv| uv.into()).collect(),
            triangles: Vec::new(),
            groups: Vec::new(),
            slots: slots.collect(),
            has_logo_plates: false,
            min: Vec3::ZERO,
            max: Vec3::ZERO,
            parts: Parts::default(),
            rig: Rig::default(),
            bones: Vec::new(),
        };
        let uses_of = |v: u32| lod.main_bones.get(v as usize).copied().flatten().map_or(&[][..], |bone| rig.uses(bone));

        for (index, section) in lod.sections.iter().enumerate() {
            let own_texture = texture_of(lod, index);
            let material = section.material.to_lowercase();
            let named = sections.slot[index];
            let slot = named.filter(|&slot| mesh.slots[slot].unpaintable.is_none());
            // the patch is see-through until a script puts an image on it
            let is_empty_patch = slot.is_none() && named.is_some_and(|slot| !is_image(&mesh.slots[slot].texture));
            let is_logo = named.is_some_and(|slot| mesh.slots[slot].selection == SQUAD_LOGO);
            let helper = sections.helper[index]
                || !is_logo && own_texture.contains(NO_SQUAD_LOGO)
                || BLUR_WORDS.iter().any(|word| own_texture.contains(word) || material.contains(word))
                || named.is_none()
                    && (own_texture.is_empty() || material.is_empty() || material.contains(ALPHA_HELPER));
            let is_glass = named.is_none() && (material.contains(GLASS) || own_texture.contains(GLASS));
            // by whether they are hidden at first and the parts they belong to
            let mut found: Vec<((bool, &[PartUse]), Vec<_>)> = Vec::new();
            for face in &lod.faces[section.faces.clone()] {
                // x changed sign, which turned the faces inside out: swap two corners to turn them back
                let fan = (2..face.len()).map(|i| [face[0], face[i], face[i - 1]]);
                for triangle in fan.filter(|&t| mesh.doubled_area(t).length_squared() > 1e-24) {
                    // vehicles have faces of that size, and no proxies in sections that are drawn
                    if subject != Subject::Vehicle && is_proxy(triangle.map(|v| mesh.positions[v as usize])) {
                        continue;
                    }
                    let is_hidden = triangle.iter().any(|&v| hidden_vertices.get(v as usize) == Some(&true));
                    let uses = triangle.map(uses_of).into_iter().max_by_key(|uses| uses.len()).unwrap_or_default();
                    match found.iter_mut().find(|(like, _)| *like == (is_hidden, uses)) {
                        Some((_, triangles)) => triangles.push(triangle),
                        None => found.push(((is_hidden, uses), vec![triangle])),
                    }
                }
            }
            for ((hidden_at_spawn, uses), triangles) in found {
                if let Some(slot) = slot {
                    mesh.slots[slot].triangles += triangles.len();
                }
                let start = mesh.triangles.len();
                mesh.triangles.extend(triangles);
                mesh.groups.push(Group {
                    triangles: start..mesh.triangles.len(),
                    slot,
                    kind: if is_glass { Kind::Glass } else { Kind::Textured },
                    texture: named.map_or(&own_texture, |slot| &mesh.slots[slot].texture).clone(),
                    material: material.clone(),
                    hidden: if helper {
                        Hidden::Helper
                    } else if hidden_at_spawn
                        || is_empty_patch
                        || slot.is_some_and(|slot| mesh.slots[slot].empty_in_game)
                    {
                        Hidden::InGame
                    } else {
                        Hidden::No
                    },
                    parts: uses.to_vec(),
                });
            }
        }
        if mesh.triangles.is_empty() {
            bail!("the model has no triangles in its most detailed LOD");
        }
        for (index, slot) in mesh.slots.iter_mut().enumerate().filter(|(_, slot)| slot.triangles == 0) {
            slot.unpaintable.get_or_insert(if sections.is_taken[index] { TAKEN } else { NO_GEOMETRY });
        }
        mesh.normals = mesh.smooth_normals();
        (mesh.min, mesh.max) = mesh.bounds();
        Ok(mesh)
    }

    pub fn corners(&self, triangle: usize) -> [Vec3; 3] {
        self.triangles[triangle].map(|v| self.positions[v as usize])
    }

    pub fn corner_uvs(&self, triangle: usize) -> [Vec2; 3] {
        self.triangles[triangle].map(|v| self.uvs[v as usize])
    }

    pub fn normal(&self, triangle: usize) -> Vec3 {
        self.doubled_area(self.triangles[triangle]).normalize()
    }

    pub fn group_of(&self, triangle: usize) -> &Group {
        &self.groups[self.groups.partition_point(|group| group.triangles.end <= triangle)]
    }

    /// Normal of a triangle, as long as twice its area.
    fn doubled_area(&self, triangle: [u32; 3]) -> Vec3 {
        let [a, b, c] = triangle.map(|v| self.positions[v as usize]);
        (b - a).cross(c - a)
    }

    /// The model splits its vertices at hard edges, so averaging per vertex keeps those edges.
    fn smooth_normals(&self) -> Vec<Vec3> {
        let mut normals = vec![Vec3::ZERO; self.positions.len()];
        for &triangle in &self.triangles {
            let normal = self.doubled_area(triangle);
            for v in triangle {
                normals[v as usize] += normal;
            }
        }
        // a surface drawn from both sides on the same vertices cancels out: either side will do, as the view turns normals
        for &triangle in &self.triangles {
            for v in triangle.map(|v| v as usize) {
                if normals[v].try_normalize().is_none() {
                    normals[v] = self.doubled_area(triangle);
                }
            }
        }
        normals.into_iter().map(Vec3::normalize_or_zero).collect()
    }

    fn bounds(&self) -> (Vec3, Vec3) {
        let any_shown = self.groups.iter().any(|group| group.hidden == Hidden::No);
        let groups = self.groups.iter().filter(|group| !any_shown || group.hidden == Hidden::No);
        let corners = groups.flat_map(|group| group.triangles.clone()).flat_map(|t| self.corners(t));
        corners.fold((Vec3::MAX, Vec3::MIN), |(min, max), p| (min.min(p), max.max(p)))
    }
}

/// Whether some faces have the selection for the squad's logo, and none of the class's slots has all of them.
fn has_logo_plates(lod: &Lod, slots: &[String]) -> bool {
    let sections_of = |wanted: &str| -> Vec<usize> {
        let found = lod.selections.iter().filter(|selection| selection.name.eq_ignore_ascii_case(wanted));
        found.flat_map(|selection| selection.sections.clone()).collect()
    };
    let taken: Vec<_> = slots.iter().flat_map(|slot| sections_of(slot)).collect();
    sections_of(SQUAD_LOGO).iter().any(|section| !taken.contains(section) && !lod.sections[*section].faces.is_empty())
}

/// Whether a face only marks where the game attaches something, such as the head, a weapon or a backpack. The game never
/// draws these. They are always right-angled, with legs of 1 m and 2 m.
fn is_proxy([a, b, c]: [Vec3; 3]) -> bool {
    const SLACK: f32 = 0.02;
    let mut sides = [a.distance(b), b.distance(c), c.distance(a)];
    sides.sort_by(f32::total_cmp);
    sides.iter().zip([1.0, 2.0, 5.0_f32.sqrt()]).all(|(side, expected)| (side - expected).abs() < SLACK)
}

fn texture_of(lod: &Lod, section: usize) -> String {
    lod.sections[section].texture.map(|t| crate::game_files::normalise(&lod.textures[t])).unwrap_or_default()
}

/// What the model's named selections make of each section.
struct SectionRoles {
    slot: Vec<Option<usize>>,
    /// Per slot: whether all of its sections belong to others.
    is_taken: Vec<bool>,
    helper: Vec<bool>,
}

impl SectionRoles {
    /// Some slots are a part of one before them, such as the medals on a coat. The later one counts there: it hides the
    /// medals when its texture is empty. But when the class gives it no texture, it changes nothing.
    fn new(lod: &Lod, slots: &[String], textures: &[String]) -> Self {
        let mut out = Self {
            slot: vec![None; lod.sections.len()],
            is_taken: vec![false; slots.len()],
            helper: vec![false; lod.sections.len()],
        };
        let names: Vec<String> = lod.selections.iter().map(|s| s.name.to_lowercase()).collect();
        for (slot, wanted) in slots.iter().enumerate() {
            let Some(found) = names.iter().rposition(|name| name == wanted) else { continue };
            for &section in &lod.selections[found].sections {
                if out.slot[section].is_none() || slot < textures.len() {
                    out.slot[section] = Some(slot);
                }
            }
        }
        for (slot, wanted) in slots.iter().enumerate() {
            let has_sections =
                lod.selections.iter().any(|s| s.name.to_lowercase() == *wanted && !s.sections.is_empty());
            out.is_taken[slot] = has_sections && !out.slot.contains(&Some(slot));
        }
        for (name, selection) in names.iter().zip(&lod.selections) {
            if BLUR_WORDS.iter().chain(&FLASH_WORDS).any(|word| name.contains(word)) {
                for &section in &selection.sections {
                    out.helper[section] = true;
                }
            }
        }
        out
    }
}

#[cfg(test)]
pub mod tests {
    use a3_formats::odol::{Section, Selection};

    use super::*;

    /// Two unit squares side by side, facing the rear (+z): the left one in slot 0, the right one plain, plus a blur disc.
    pub fn sample() -> Mesh {
        let square = |x: f32| [[x, 0.0, 0.0], [x - 1.0, 0.0, 0.0], [x - 1.0, 1.0, 0.0], [x, 1.0, 0.0]];
        let uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
        let section = |face: usize, texture| Section { faces: face..face + 1, texture, material: "body.rvmat".into() };
        let lod = Lod {
            proxies: vec![],
            textures: vec!["\\a3\\body_co.paa".into(), "a3\\blur_ca.paa".into()],
            faces: vec![vec![0, 3, 2, 1], vec![4, 7, 6, 5], vec![8, 11, 10, 9]],
            sections: vec![section(0, Some(0)), section(1, Some(0)), section(2, Some(1))],
            selections: vec![Selection { name: "Camo1".into(), sections: vec![0] }],
            uvs: [uvs, uvs, uvs].concat(),
            positions: [square(1.0), square(0.0), square(50.0)].concat(),
            main_bones: vec![],
        };
        let hidden = [vec![false; 12]].concat();
        let slots = ["camo1".into(), "camo2".into()];
        let textures = ["a3\\skin_co.paa".into(), String::new()];
        Mesh::from_lod(&lod, Vec3::ZERO, &hidden, &Rig::default(), Subject::Vehicle, &slots, &textures).unwrap()
    }

    /// A cloth triangle, the shoulder patch and a proxy.
    fn soldier(subject: Subject) -> Mesh {
        let section = |face: usize, texture| Section { faces: face..face + 1, texture, material: "cloth.rvmat".into() };
        let selection = |name: &str, section| Selection { name: name.into(), sections: vec![section] };
        let small = [[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]];
        let lod = Lod {
            proxies: vec![],
            textures: vec!["a3\\cloth_co.paa".into(), "#(argb,8,8,3)color(0,0,0,0)".into()],
            faces: vec![vec![0, 1, 2], vec![3, 4, 5], vec![6, 7, 8]],
            sections: vec![section(0, Some(0)), section(1, Some(1)), section(2, Some(0))],
            selections: vec![selection("camo", 0), selection("insignia", 1)],
            uvs: vec![[0.0, 0.0]; 9],
            positions: [small, small, [[0.0, 0.0, 5.0], [1.0, 0.0, 5.0], [0.0, 2.0, 5.0]]].concat(),
            main_bones: vec![],
        };
        let slots = ["camo", "insignia", "camo2"].map(String::from);
        Mesh::from_lod(&lod, Vec3::Y, &[], &Rig::default(), subject, &slots, &[]).unwrap()
    }

    #[test]
    fn proxies_are_left_out_and_slots_say_why_they_cannot_be_painted() {
        let mesh = soldier(Subject::Uniform);
        let groups: Vec<_> = mesh.groups.iter().map(|g| (g.slot, g.hidden)).collect();
        assert_eq!(groups, [(Some(0), Hidden::No), (None, Hidden::InGame)]);
        let reasons: Vec<_> = mesh.slots.iter().map(|slot| slot.unpaintable).collect();
        assert_eq!(reasons, [None, Some(IS_INSIGNIA), Some(NO_GEOMETRY)]);
        assert_eq!(mesh.min, Vec3::new(-0.1, 1.0, 0.0), "in the space the model was made in");
        assert_eq!(soldier(Subject::Vehicle).triangles.len(), 3);
    }

    #[test]
    fn sections_become_groups_with_their_slot_texture() {
        let mesh = sample();
        assert_eq!(mesh.triangles.len(), 6);
        let groups: Vec<_> = mesh.groups.iter().map(|g| (g.slot, g.texture.as_str(), g.hidden)).collect();
        assert_eq!(
            groups,
            [
                (Some(0), "a3\\skin_co.paa", Hidden::No),
                (None, "a3\\body_co.paa", Hidden::No),
                (None, "a3\\blur_ca.paa", Hidden::Helper)
            ]
        );
        assert_eq!((mesh.slots[0].triangles, mesh.slots[1].triangles), (2, 0));
        assert!(mesh.slots[1].empty_in_game);
        assert_eq!(mesh.group_of(3).texture, "a3\\body_co.paa");
    }

    #[test]
    fn logo_plates_are_a_slot_when_wanted() {
        let section = |face: usize, texture| Section { faces: face..face + 1, texture, material: "body.rvmat".into() };
        let selection = |name: &str, sections| Selection { name: name.into(), sections };
        let mut lod = Lod {
            proxies: vec![],
            textures: vec!["a3\\data_f\\bis_klan.paa".into()],
            faces: vec![vec![0, 1, 2]; 2],
            sections: vec![section(0, None), section(1, Some(0))],
            selections: vec![selection("camo1", vec![0]), selection("Clan", vec![1])],
            uvs: vec![[0.0, 0.0]; 3],
            positions: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]],
            main_bones: vec![],
        };
        let groups = |lod: &Lod, slots: &[&str]| {
            let slots: Vec<_> = slots.iter().map(|&slot| String::from(slot)).collect();
            let textures = ["a3\\skin_co.paa".into()];
            let mesh =
                Mesh::from_lod(lod, Vec3::ZERO, &[], &Rig::default(), Subject::Vehicle, &slots, &textures).unwrap();
            mesh.groups.iter().map(|g| (g.slot, g.hidden)).collect::<Vec<_>>()
        };
        assert_eq!(groups(&lod, &["camo1"]), [(Some(0), Hidden::No), (None, Hidden::Helper)]);
        assert_eq!(groups(&lod, &["camo1", SQUAD_LOGO]), [(Some(0), Hidden::No), (Some(1), Hidden::No)]);
        assert!(has_logo_plates(&lod, &["camo1".into()]));
        assert!(!has_logo_plates(&lod, &["camo1".into(), "clan".into()]), "the class has it as a slot of its own");
        lod.sections[1].faces = 1..1;
        assert!(!has_logo_plates(&lod, &["camo1".into()]));
        lod.selections.pop();
        assert!(!has_logo_plates(&lod, &["camo1".into()]));
    }

    #[test]
    fn of_two_slots_for_one_part_the_later_one_with_a_texture_counts() {
        let section = |face: usize| Section { faces: face..face + 1, texture: None, material: "cloth.rvmat".into() };
        let selection = |name: &str, sections| Selection { name: name.into(), sections };
        let lod = Lod {
            proxies: vec![],
            textures: vec![],
            faces: vec![vec![0, 1, 2]; 3],
            sections: vec![section(0), section(1), section(2)],
            selections: vec![
                selection("coat", vec![0, 1, 2]),
                selection("medals", vec![1]),
                selection("flag", vec![2]),
            ],
            uvs: vec![[0.0, 0.0]; 3],
            positions: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]],
            main_bones: vec![],
        };
        let slots = ["coat", "medals", "flag"].map(String::from);
        let textures = ["a3\\coat_co.paa".into(), String::new()];
        let mesh = Mesh::from_lod(&lod, Vec3::ZERO, &[], &Rig::default(), Subject::Uniform, &slots, &textures).unwrap();
        let groups: Vec<_> = mesh.groups.iter().map(|g| (g.slot, g.hidden)).collect();
        assert_eq!(groups, [(Some(0), Hidden::No), (Some(1), Hidden::InGame), (Some(0), Hidden::No)]);
        assert_eq!(mesh.slots[2].unpaintable, Some(TAKEN));
    }

    #[test]
    fn a_surface_with_two_sides_on_the_same_vertices_has_normals() {
        let mut mesh = sample();
        mesh.triangles = vec![[0, 1, 2], [0, 2, 1]];
        assert!(mesh.smooth_normals()[..3].iter().all(|normal| normal.is_normalized()));
    }

    #[test]
    fn left_stays_left_and_faces_point_outwards() {
        let mesh = sample();
        // the file has +x on the left; the view has +x on the right. The far-away blur disc does not count.
        assert_eq!((mesh.min, mesh.max), (Vec3::new(-1.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0)));
        assert_eq!(mesh.normals[0], Vec3::Z);
    }
}

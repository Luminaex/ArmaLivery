//! Puts a vehicle together from its prefab: the model itself and what hangs in its slots.
//!
//! Models have z forward, which makes them left-handed. Here z is to the rear, as everywhere in the program.

use anyhow::{Context, Result, ensure};
use enfusion_formats::pak::GameFiles;
use enfusion_formats::text::{Block, with_parents};
use enfusion_formats::xob::Model;
use glam::{EulerRot, Mat4, Quat, Vec2, Vec3};

/// Slots within slots; a chain of prefabs that is deeper than this holds itself.
pub const MAX_DEPTH: usize = 8;
/// What is in slots but not part of the vehicle: cargo that is shown only when there is some, and the shadow under it.
const NOT_THE_VEHICLE: [&str; 2] = ["SupplyStorage", "ShadowAO"];

/// Triangles with one material.
pub struct Part {
    /// The `.emat`.
    pub material: String,
    /// The one that the model has in its place. Models of all colours have the same.
    pub source: String,
    /// The vehicle's own slot that it hangs in, with whatever hangs on it in turn; empty for the body itself.
    pub slot: String,
    pub positions: Vec<Vec3>,
    /// One or two sets.
    pub uv_sets: Vec<Vec<Vec2>>,
    /// Counter-clockwise as seen from outside.
    pub triangles: Vec<[u16; 3]>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Slot {
    pub name: String,
    /// The game's kind of slot.
    pub kind: String,
    /// The node of the model that it hangs on.
    pivot: String,
    offset: Vec3,
    /// Degrees about x, y and z.
    angles: Vec3,
    pub prefab: String,
}

impl Slot {
    /// Whether something that belongs to the vehicle hangs in it.
    pub fn is_filled(&self) -> bool {
        !self.prefab.is_empty() && !NOT_THE_VEHICLE.iter().any(|name| self.name.starts_with(name))
    }
}

/// `path`: of a prefab (`.et`) or of a single model (`.xob`).
pub fn load(files: &GameFiles, path: &str) -> Result<Vec<Part>> {
    let mut parts = Vec::new();
    if path.to_lowercase().ends_with(".xob") {
        add_model(files, path, &[], Mat4::IDENTITY, "", &mut parts)?;
    } else {
        add_prefab(files, path, Mat4::IDENTITY, "", 0, &mut parts)?;
    }
    ensure!(!parts.is_empty(), "{path} has no model");
    Ok(parts)
}

/// `outermost`: as [`Part::slot`].
fn add_prefab(
    files: &GameFiles,
    path: &str,
    place: Mat4,
    outermost: &str,
    depth: usize,
    out: &mut Vec<Part>,
) -> Result<()> {
    ensure!(depth < MAX_DEPTH, "{path} is in itself");
    let chain = with_parents(files, path)?;
    let meshes: Vec<_> = components(&chain, "MeshObject").collect();
    let model = match meshes.iter().find_map(|mesh| mesh.resource("Object")) {
        Some(model) => Some(add_model(files, model, &assigned_materials(&meshes), place, outermost, out)?),
        None => None,
    };
    for slot in slots(&chain).with_context(|| format!("could not read the slots of {path}"))? {
        if !slot.is_filled() {
            continue;
        }
        let pivot = match (&model, slot.pivot.as_str()) {
            (_, "") => Mat4::IDENTITY,
            (Some(model), name) => {
                model.node(name).with_context(|| format!("the model of {path} has no node {name}"))?.place
            }
            (None, name) => anyhow::bail!("{path} has a slot on {name}, but no model"),
        };
        let turn = slot.angles * std::f32::consts::PI / 180.0;
        let turn = Quat::from_euler(EulerRot::YXZ, turn.y, turn.x, turn.z);
        let place = place * pivot * Mat4::from_rotation_translation(turn, slot.offset);
        let outermost = if outermost.is_empty() { &slot.name } else { outermost };
        add_prefab(files, &slot.prefab, place, outermost, depth + 1, out)?;
    }
    Ok(())
}

/// The components of this kind in a prefab and those it continues, itself first.
pub fn components<'a>(chain: &'a [Block], kind: &'a str) -> impl Iterator<Item = &'a Block> {
    let all = chain.iter().filter_map(|prefab| prefab.block("components")).flat_map(|components| &components.blocks);
    all.filter(move |component| component.kind == kind)
}

/// Which material a prefab puts in the place of each of the model's own.
pub fn assigned_materials(meshes: &[&Block]) -> Vec<(String, String)> {
    let blocks = meshes.iter().filter_map(|mesh| mesh.block("Materials")).flat_map(|materials| &materials.blocks);
    let pair = |block: &Block| {
        Some((block.value("SourceMaterial")?.to_owned(), block.resource("AssignedMaterial")?.to_owned()))
    };
    blocks.filter_map(pair).collect()
}

/// A prefab changes single lines of the slots that it takes over, so the oldest comes first.
pub fn slots(chain: &[Block]) -> Result<Vec<Slot>> {
    let mut out: Vec<Slot> = Vec::new();
    let mut managers: Vec<_> = components(chain, "SlotManagerComponent").collect();
    managers.reverse();
    for block in managers.iter().filter_map(|manager| manager.block("Slots")).flat_map(|slots| &slots.blocks) {
        let known = out.iter().position(|slot| slot.name == block.name);
        let number = known.unwrap_or_else(|| {
            out.push(Slot { name: block.name.clone(), ..Slot::default() });
            out.len() - 1
        });
        let slot = &mut out[number];
        slot.kind = block.kind.clone();
        if block.values_of("PivotID").is_some() {
            slot.pivot = block.value("PivotID").unwrap_or_default().to_owned();
        }
        if block.values_of("Prefab").is_some() {
            slot.prefab = block.resource("Prefab").unwrap_or_default().to_owned();
        }
        slot.offset = block.numbers("Offset")?.map_or(slot.offset, Vec3::from_array);
        slot.angles = block.numbers("Angles")?.map_or(slot.angles, Vec3::from_array);
    }
    Ok(out)
}

fn add_model(
    files: &GameFiles,
    path: &str,
    assigned: &[(String, String)],
    place: Mat4,
    slot: &str,
    out: &mut Vec<Part>,
) -> Result<Model> {
    let data = files.read(path)?;
    let read = || {
        let model = Model::read(&data)?;
        let meshes = model.meshes(&data)?;
        anyhow::Ok((model, meshes))
    };
    let (model, meshes) = read().with_context(|| format!("could not read {path}"))?;
    let to_ours = Mat4::from_scale(Vec3::new(1.0, 1.0, -1.0)) * place;
    for mesh in meshes {
        let own = &model.materials[mesh.material];
        let other = assigned.iter().find(|(name, _)| name.eq_ignore_ascii_case(&own.name));
        let source = files.database().path_of(&own.resource);
        out.push(Part {
            material: other.map_or(source, |(_, path)| path).to_owned(),
            source: source.to_owned(),
            slot: slot.to_owned(),
            positions: mesh.positions.iter().map(|&position| to_ours.transform_point3(position)).collect(),
            uv_sets: mesh.uv_sets,
            // the file has them clockwise
            triangles: mesh.triangles.into_iter().map(|[a, b, c]| [a, c, b]).collect(),
        });
    }
    Ok(model)
}

#[cfg(test)]
mod tests {
    use enfusion_formats::text::parse;

    use super::*;

    fn prefab(slots: &str) -> Block {
        parse(&format!("V {{\ncomponents {{\nSlotManagerComponent \"{{1}}\" {{\nSlots {{\n{slots}\n}}\n}}\n}}\n}}"))
            .unwrap()
    }

    #[test]
    fn a_prefab_changes_lines_of_the_slots_it_takes_over() {
        let base =
            prefab("S Door {\nPivotID \"hinge\"\nOffset 1 2 3\nPrefab \"{1}a.et\"\n}\nS Roof {\nPrefab \"{1}b.et\"\n}");
        let child = prefab("S Roof {\nPrefab \"\"\n}\nS Door {\nPrefab \"{1}c.et\"\n}");
        let found = slots(&[child, base]).unwrap();
        let door = Slot {
            name: "Door".into(),
            kind: "S".into(),
            pivot: "hinge".into(),
            offset: Vec3::new(1.0, 2.0, 3.0),
            prefab: "c.et".into(),
            ..Slot::default()
        };
        assert_eq!(found, [door, Slot { name: "Roof".into(), kind: "S".into(), ..Slot::default() }]);
    }
}

//! Models (`.xob`): the tree of nodes and the triangles of each level of detail.
//!
//! x is to the model's right, y up and z forward, in metres.

use anyhow::{Context, Result, ensure};
use glam::{Mat4, Quat, Vec2, Vec3};

use crate::chunks::{form, unpack_lz4};
use crate::reader::Reader;

/// Marks the vertex format, in the last of its four bytes.
const SKINNED: u8 = 0x10;
const COLOURED: u8 = 0x20;
const TWO_UV_SETS: u8 = 0x80;

pub struct Model {
    pub materials: Vec<Material>,
    pub nodes: Vec<Node>,
    levels: Vec<Level>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Material {
    /// What prefabs know it by when they put another one in its place.
    pub name: String,
    /// The `.emat`, by number and path as in [`crate::database::Resource::name`].
    pub resource: String,
}

pub struct Node {
    pub name: String,
    /// In the model.
    pub place: Mat4,
}

struct Level {
    /// Where its data is in the file.
    offset: usize,
    packed: usize,
    size: usize,
    parts: Vec<Head>,
}

struct Head {
    flags: u8,
    min: Vec3,
    max: Vec3,
    triangles: usize,
    vertices: usize,
    /// Vertices once those with several normals are split.
    split: usize,
    skins: usize,
    material: usize,
    /// Lowest and highest u, then v, that the numbers of each UV set stand for.
    uv_ranges: Vec<[f32; 4]>,
}

/// Triangles with one material.
pub struct Mesh {
    /// Its number in [`Model::materials`].
    pub material: usize,
    pub positions: Vec<Vec3>,
    /// One or two sets, with a place for each vertex. (0, 0) is the texture's top left corner.
    pub uv_sets: Vec<Vec<Vec2>>,
    pub triangles: Vec<[u16; 3]>,
}

impl Model {
    /// Reads what the model consists of. [`Self::meshes`] unpacks the triangles.
    pub fn read(data: &[u8]) -> Result<Self> {
        let chunks = form(data, b"XOB9")?;
        let (_, head) = chunks.iter().find(|(tag, _)| tag == b"HEAD").context("the model has no HEAD")?;
        let mut reader = Reader::new(head, 44);
        let (material_count, node_count) = (reader.u16()?, reader.u16()?);
        let level_count = reader.u8()?;
        let names = Reader::new(head, 56).u32()? as usize;
        let mut reader = Reader::new(head, 60);
        let names = reader.bytes(names)?;
        let names: Vec<&str> = names.split(|&byte| byte == 0).map(std::str::from_utf8).collect::<Result<_, _>>()?;
        let name = |number: usize| names.get(number).map(|&name| name.to_owned()).context("a name is missing");

        let mut materials = Vec::new();
        for _ in 0..material_count {
            let (name, resource) = (name(reader.u16()?.into())?, name(reader.u16()?.into())?);
            materials.push(Material { name, resource });
        }
        let nodes = read_nodes(&mut reader, node_count.into(), name)?;
        if node_count == 0 {
            // a record of its own is here, of 24 or 36 bytes
            let rest = &head[reader.pos()..];
            let start = rest.windows(4).take(128).position(|bytes| bytes == b"LZO4");
            reader.bytes(start.context("the model has no levels of detail")?)?;
        }
        let levels = (0..level_count).map(|_| read_level(&mut reader)).collect::<Result<Vec<_>>>()?;
        let is_known = |part: &Head| part.material < materials.len();
        ensure!(levels.iter().flat_map(|level| &level.parts).all(is_known), "a part has an unknown material");
        Ok(Self { materials, nodes, levels })
    }

    pub fn node(&self, name: &str) -> Option<&Node> {
        self.nodes.iter().find(|node| node.name.eq_ignore_ascii_case(name))
    }

    /// The model in its finest level of detail. `data`: the same file again.
    pub fn meshes(&self, data: &[u8]) -> Result<Vec<Mesh>> {
        let level = self.levels.first().context("the model has no triangles")?;
        let packed = Reader::new(data, level.offset).bytes(level.packed)?;
        let unpacked = unpack_lz4(packed, level.size)?;
        let mut reader = Reader::new(&unpacked, 0);
        let meshes = level.parts.iter().map(|part| read_mesh(&mut reader, part)).collect::<Result<_>>()?;
        ensure!(reader.is_at_end(), "the triangles go on after their end");
        Ok(meshes)
    }
}

fn read_nodes(reader: &mut Reader<'_>, count: usize, name: impl Fn(usize) -> Result<String>) -> Result<Vec<Node>> {
    let mut nodes = Vec::new();
    let mut links = Vec::new();
    for _ in 0..count {
        let name = name(reader.u32()? as usize)?;
        let [x, y, z] = reader.f32s()?;
        let rotation = Quat::from_array(reader.f32s()?);
        links.push((reader.i16()?, reader.i16()?));
        nodes.push(Node { name, place: Mat4::from_rotation_translation(rotation, Vec3::new(x, y, z)) });
    }
    // from the root on; each node names its next sibling and its first child
    let mut waiting = vec![(0, Mat4::IDENTITY)];
    let mut placed = vec![false; count];
    while let Some((number, parent)) = waiting.pop() {
        let Ok(number) = usize::try_from(number) else { continue };
        let Some(is_placed) = placed.get_mut(number) else {
            ensure!(count == 0, "a node refers to one that is missing");
            continue;
        };
        ensure!(!*is_placed, "the nodes go round in circles");
        *is_placed = true;
        nodes[number].place = parent * nodes[number].place;
        let (sibling, child) = links[number];
        waiting.extend([(sibling, parent), (child, nodes[number].place)]);
    }
    Ok(nodes)
}

fn read_level(reader: &mut Reader<'_>) -> Result<Level> {
    ensure!(reader.bytes(4)? == b"LZO4", "a level of detail does not start where it should");
    let part_count = reader.u32()?;
    reader.bytes(8)?; // zero and the distance
    let box_count = reader.u32()? as usize;
    let [offset, packed, size] = [reader.u32()?, reader.u32()?, reader.u32()?].map(|number| number as usize);
    let mut parts = Vec::new();
    for _ in 0..part_count {
        let flags = reader.bytes(4)?[3];
        let [min, max] = [Vec3::from(reader.f32s()?), Vec3::from(reader.f32s()?)];
        reader.bytes(16)?;
        let [triangles, vertices, split, skins] = [reader.u16()?, reader.u16()?, reader.u16()?, reader.u16()?];
        reader.bytes(4)?;
        let material = reader.u16()?;
        let (uv_set_count, bone_count) = (reader.u8()?, reader.u8()?);
        reader.bytes(4)?;
        let mut uv_ranges = Vec::new();
        for _ in 0..uv_set_count {
            let [u_min, u_max, v_min, v_max, _] = reader.f32s()?;
            uv_ranges.push([u_min, u_max, v_min, v_max]);
        }
        reader.bytes(bone_count.into())?;
        // the sets that vertices have; a range may be there for one that they lack
        uv_ranges.truncate(if flags & TWO_UV_SETS == 0 { 1 } else { 2 });
        parts.push(Head {
            flags,
            min,
            max,
            triangles: triangles.into(),
            vertices: vertices.into(),
            split: split.into(),
            skins: skins.into(),
            material: material.into(),
            uv_ranges,
        });
    }
    reader.bytes(28 * box_count)?;
    Ok(Level { offset, packed, size, parts })
}

fn read_mesh(reader: &mut Reader<'_>, head: &Head) -> Result<Mesh> {
    let has = |flag: u8| usize::from(head.flags & flag != 0);
    let mut triangles = Vec::with_capacity(head.triangles);
    for _ in 0..head.triangles {
        triangles.push([reader.u16()?, reader.u16()?, reader.u16()?]);
    }
    let is_known = |&corner: &u16| usize::from(corner) < head.vertices;
    ensure!(triangles.as_flattened().iter().all(is_known), "a triangle has an unknown corner");
    reader.bytes(6 * head.triangles)?; // the same triangles again, between split vertices

    let mut positions = Vec::with_capacity(head.vertices);
    for _ in 0..head.vertices {
        positions.push(Vec3::from(reader.f32s()?));
        reader.bytes(4 * has(SKINNED))?;
    }
    // this is what shows that the format was understood
    let slack = 1e-3 + 1e-4 * (head.max - head.min).max_element();
    let is_inside = |p: &Vec3| p.cmpge(head.min - slack).all() && p.cmple(head.max + slack).all();
    ensure!(positions.iter().all(is_inside), "vertices lie outside the part's bounds");

    reader.bytes(4 * head.vertices * (1 + has(COLOURED)))?; // normals and colours
    ensure!(head.uv_ranges.len() == 1 + has(TWO_UV_SETS), "a part has no range for its UVs");
    let mut uv_sets = vec![Vec::with_capacity(head.vertices); head.uv_ranges.len()];
    for _ in 0..head.vertices {
        for (set, [u_min, u_max, v_min, v_max]) in uv_sets.iter_mut().zip(&head.uv_ranges) {
            let [u, v] = [reader.i16()?, reader.i16()?].map(|number| (f32::from(number) / 32767.0 + 1.0) / 2.0);
            set.push(Vec2::new(u_min + (u_max - u_min) * u, v_min + (v_max - v_min) * v));
        }
    }
    reader.bytes(head.split * (12 + 8 * has(TWO_UV_SETS)) + 16 * head.skins)?;
    Ok(Mesh { material: head.material, positions, uv_sets, triangles })
}

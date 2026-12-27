//! An opened vehicle, uniform or backpack: its mesh, everything on the graphics card for drawing it, and which parts are shown.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;

use a3_formats::paa::Image;
use anyhow::Result;
use glam::{Vec2, Vec3};
use paint_core::{Slot, mips};
use rayon::prelude::*;

use crate::bvh::{Bvh, Hit, Nearest, Ray};
use crate::canvas::Canvas;
use crate::catalogue::{Catalogue, Category};
use crate::gpu::{self, Gpu, LineVertex, Lines, Material, Pass, SurfaceVertex, Surfaces};
use crate::mesh::{Group, Hidden, Kind, Mesh};
use crate::moving::PartState;
use crate::selecting::SelectionMarks;
use crate::textures::{self, Texture, Use};

/// Side of the canvas for a slot that has a plain colour or no image at all.
const PLAIN_SLOT_SIZE: u32 = 2048;
const ALPHA_CUTOFF: f32 = 0.5;
/// For surfaces whose texture is missing (the problem list says why).
const NO_TEXTURE: [f32; 4] = [0.54, 0.56, 0.59, 1.0];
const GLASS: [f32; 3] = [0.18, 0.23, 0.27];
const WIRE: [u8; 4] = [90, 210, 255, 110];
const UV_WIRE: [u8; 4] = [90, 210, 255, 60];
const GRID: [u8; 4] = [255, 255, 255, 28];
const WORN: [f32; 4] = [0.5, 0.5, 0.5, 1.0];
/// Over the texels that several parts share.
const SHARED: [u8; 4] = [255, 0, 220, 120];
/// The longer side of the picture that marks them.
const SHARED_SIZE: u32 = 2048;

/// What is open: a vehicle, or the soldier who wears a uniform, or a backpack.
pub struct Vehicle {
    pub class: String,
    pub category: Category,
    pub name: String,
    pub model: String,
    pub mesh: Mesh,
    pub slots: Vec<SlotLayout>,
    /// What is missing, in words.
    pub problems: Vec<String>,
    bvh: Bvh,
    surfaces: Surfaces,
    /// One per group of the mesh.
    looks: Vec<Look>,
    glass_tinted: Material,
    glass_dark: Material,
    wire: Lines,
    /// One per group of the mesh.
    wire_parts: Vec<Range<u32>>,
    /// The parts as the mesh has them now.
    posed: Vec<PartState>,
    grid: Lines,
    grid_part: Range<u32>,
    /// The square from (0, 0) to (1, 1), for the UV view.
    uv_square: Surfaces,
}

/// Marks the texels that several parts share.
pub struct SharedTexels {
    /// One per slot; `None` when it has none.
    materials: Vec<Option<Material>>,
}

/// A backpack on the soldier whose uniform is open, to see what it covers. It cannot be painted.
pub struct Worn {
    surfaces: Surfaces,
    triangles: usize,
    material: Material,
    bvh: Bvh,
    corners: Vec<[Vec3; 3]>,
}

struct Look {
    material: Material,
    see_through: bool,
}

/// A slot's texture and its place in the UV view.
pub struct SlotLayout {
    pub size: [u32; 2],
    /// Whether the game has an image for it; otherwise it starts as one colour.
    pub has_image: bool,
    /// Texels per metre on the model, on average; `None` when no part of the model uses the slot.
    pub density: Option<f32>,
    /// What the views show: the caller keeps it up to date with what is painted.
    pub texture: gpu::Texture,
    /// The slot's triangles, moved into the 0 to 1 square by whole steps.
    pub triangles: Vec<(usize, [Vec2; 3])>,
    material: Material,
    /// `None` when the slot has no triangles.
    wire: Option<(Lines, u32)>,
}

/// What the 3D view shows.
#[derive(Clone)]
pub struct Display {
    pub lit: bool,
    pub wireframe: bool,
    pub grid: bool,
    pub hidden_parts: bool,
    pub helpers: bool,
    pub glass: Glass,
    /// Whether to mark the texels that several parts share.
    pub shared: bool,
    pub switched_off_slots: HashSet<usize>,
    /// How each of the open vehicle's moving parts is shown.
    pub parts: Vec<PartState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glass {
    Tinted,
    Dark,
    Hidden,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            lit: true,
            wireframe: false,
            grid: true,
            hidden_parts: false,
            helpers: false,
            glass: Glass::Tinted,
            shared: false,
            switched_off_slots: HashSet::new(),
            parts: Vec::new(),
        }
    }
}

impl Display {
    pub fn shows(&self, group: &Group) -> bool {
        let wanted = match group.hidden {
            Hidden::No => true,
            Hidden::InGame => self.hidden_parts,
            Hidden::Helper => self.helpers,
        };
        let is_part_shown = group.parts.iter().all(|used| match self.parts[used.part] {
            PartState::Closed => !used.hidden[0],
            PartState::Open => !used.hidden[1],
            PartState::Hidden => false,
        });
        wanted
            && is_part_shown
            && (group.kind != Kind::Glass || self.glass != Glass::Hidden)
            && group.slot.is_none_or(|slot| !self.switched_off_slots.contains(&slot))
    }
}

impl Vehicle {
    /// Also returns the slots' textures as the game has them. The slots on the graphics card are still empty.
    pub fn open(catalogue: &Catalogue, gpu: &Gpu, class: &str) -> Result<(Self, Vec<Slot>)> {
        let object = catalogue.object(class)?;
        let mesh = Mesh::build(catalogue, object)?;

        let is_context =
            |group: &&Group| group.slot.is_none() && group.kind == Kind::Textured && !group.texture.is_empty();
        let paths: BTreeSet<&str> = mesh.groups.iter().filter(is_context).map(|group| group.texture.as_str()).collect();
        let loaded =
            paths.into_par_iter().map(|path| Ok((path, textures::load(&catalogue.files, path, Use::Context)?)));
        let mut problems = Vec::new();
        let mut looks = BTreeMap::new();
        for (path, texture) in loaded.collect::<Result<Vec<_>>>()? {
            let look = match texture {
                Texture::Image(images) => ContextLook::Image(gpu.texture(&images)),
                Texture::Colour(colour) => ContextLook::Colour(colour),
                Texture::Missing(problem) => {
                    problems.push(problem);
                    ContextLook::Colour(NO_TEXTURE)
                }
            };
            looks.insert(path, look);
        }
        let mut slots = Vec::new();
        let mut layouts = Vec::new();
        let loaded = mesh.slots.par_iter().map(|slot| match slot.texture.as_str() {
            "" => Ok(Texture::Colour(NO_TEXTURE)), // the slot list says so
            path => textures::load(&catalogue.files, path, Use::Slot),
        });
        for (index, texture) in loaded.collect::<Result<Vec<_>>>()?.into_iter().enumerate() {
            let has_image = matches!(texture, Texture::Image(_));
            let image = match texture {
                Texture::Image(mut images) => images.swap_remove(0),
                Texture::Colour(colour) => plain_image(colour),
                Texture::Missing(problem) => {
                    problems.push(problem);
                    plain_image(NO_TEXTURE)
                }
            };
            let size = [image.width, image.height];
            slots.push(Slot::new(mesh.slots[index].selection.clone(), size, image.rgba.as_chunks::<4>().0.to_vec())?);
            layouts.push(slot_layout(gpu, &mesh, index, size, has_image));
        }

        let (wire, wire_parts) = wireframe(&mesh);
        let grid = grid(&mesh);
        let square = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y].map(|uv| SurfaceVertex {
            position: uv.extend(0.0),
            normal: Vec3::Z,
            uv,
        });
        let glass = |alpha| gpu.material(None, [GLASS[0], GLASS[1], GLASS[2], alpha], 0.0);
        let vehicle = Self {
            class: object.class.clone(),
            category: object.category,
            name: object.name.clone(),
            model: object.model.clone(),
            problems,
            bvh: bvh(&mesh),
            surfaces: gpu.surfaces(&surface_vertices(&mesh), &mesh.triangles),
            looks: mesh.groups.iter().map(|group| group_look(gpu, group, &looks, &layouts, &slots)).collect(),
            slots: layouts,
            glass_tinted: glass(0.45),
            glass_dark: glass(1.0),
            wire: gpu.lines(&wire),
            wire_parts,
            posed: mesh.rig.start(),
            grid_part: 0..grid.len() as u32,
            grid: gpu.lines(&grid),
            uv_square: gpu.surfaces(&square, &[[0, 1, 2], [0, 2, 3]]),
            mesh,
        };
        Ok((vehicle, slots))
    }

    /// Moves the parts to where `display` has them. Says whether that changed anything.
    pub fn pose(&mut self, gpu: &Gpu, display: &Display) -> bool {
        // a hidden part may stay where it is
        let moved = self.posed.iter_mut().zip(&display.parts).fold(false, |moved, (now, &wanted)| {
            moved | (wanted != PartState::Hidden && std::mem::replace(now, wanted) != wanted)
        });
        if moved {
            self.mesh.pose(&self.posed);
            self.bvh = bvh(&self.mesh);
            self.surfaces = gpu.surfaces(&surface_vertices(&self.mesh), &self.mesh.triangles);
            self.wire = gpu.lines(&wireframe(&self.mesh).0);
        }
        moved
    }

    /// The corners of everything that is shown.
    pub fn shown_points(&self, display: &Display) -> Vec<Vec3> {
        let shown = self.mesh.groups.iter().filter(|group| display.shows(group));
        shown.flat_map(|group| group.triangles.clone()).flat_map(|triangle| self.mesh.corners(triangle)).collect()
    }

    /// The nearest shown triangle on the ray.
    pub fn pick(&self, ray: Ray, display: &Display) -> Option<Hit> {
        self.bvh.pick(ray, |triangle| display.shows(self.mesh.group_of(triangle)))
    }

    /// The shown triangles that can be painted and come within `radius` of a point.
    pub fn paintable_within(&self, centre: Vec3, radius: f32, display: &Display) -> Vec<usize> {
        self.bvh.within(centre, radius, |triangle| {
            let group = self.mesh.group_of(triangle);
            group.slot.is_some() && display.shows(group)
        })
    }

    /// The nearest point within `limit` on the shown triangles that face the same way as `normal`, more or less.
    /// `guess`: as in [`Bvh::nearest`].
    pub fn nearest(&self, to: Vec3, normal: Vec3, limit: f32, guess: usize, display: &Display) -> Option<Nearest> {
        self.bvh.nearest(to, limit, guess, |triangle| {
            self.mesh.normal(triangle).dot(normal) > 0.0 && display.shows(self.mesh.group_of(triangle))
        })
    }

    /// The shown triangles that lie on a place of a slot's texture.
    pub fn shown_at(&self, slot: usize, uv: Vec2, display: &Display) -> Vec<usize> {
        let under = self.slots[slot].triangles.iter().filter(|(_, corners)| contains(*corners, uv));
        under.map(|&(triangle, _)| triangle).filter(|&t| display.shows(self.mesh.group_of(t))).collect()
    }

    /// `selected`: the marks of the selection, and whether to tint what is inside.
    pub fn draw(
        &self,
        pass: &mut Pass<'_>,
        display: &Display,
        shared: Option<&SharedTexels>,
        selected: Option<(&SelectionMarks, bool)>,
    ) {
        let shown = || (0..self.mesh.groups.len()).filter(|&g| display.shows(&self.mesh.groups[g]));
        let parts = |see_through: bool| {
            shown().filter_map(move |g| {
                let group = &self.mesh.groups[g];
                let (material, is_see_through) = match (group.kind, display.glass) {
                    (Kind::Textured, _) => (&self.looks[g].material, self.looks[g].see_through),
                    (Kind::Glass, Glass::Dark) => (&self.glass_dark, false),
                    (Kind::Glass, _) => (&self.glass_tinted, true),
                };
                (is_see_through == see_through).then(|| (group.triangles.clone(), material))
            })
        };
        pass.solid(&self.surfaces, parts(false));
        if display.grid {
            pass.lines(&self.grid, self.grid_part.clone());
        }
        if display.wireframe {
            shown().for_each(|g| pass.lines(&self.wire, self.wire_parts[g].clone()));
        }
        pass.blended(&self.surfaces, parts(true));
        if let Some(shared) = shared {
            let marked = shown().filter_map(|g| {
                let group = &self.mesh.groups[g];
                Some((group.triangles.clone(), shared.materials[group.slot?].as_ref()?))
            });
            pass.blended(&self.surfaces, marked);
        }
        if let Some((selected, tinted)) = selected {
            let marked = shown().filter_map(|g| {
                let group = &self.mesh.groups[g];
                Some((group.triangles.clone(), selected.material(group.slot?, tinted)?))
            });
            pass.masks(&self.surfaces, marked);
        }
    }

    /// As [`Self::draw`], one slot's texture.
    pub fn draw_uv(
        &self,
        pass: &mut Pass<'_>,
        slot: usize,
        wireframe: bool,
        shared: Option<&SharedTexels>,
        selected: Option<(&SelectionMarks, bool)>,
    ) {
        let layout = &self.slots[slot];
        pass.blended(&self.uv_square, [(0..2, &layout.material)]);
        if let Some(material) = shared.and_then(|shared| shared.materials[slot].as_ref()) {
            pass.blended(&self.uv_square, [(0..2, material)]);
        }
        if let Some((lines, count)) = layout.wire.as_ref().filter(|_| wireframe) {
            pass.lines(lines, 0..*count);
        }
        if let Some(material) = selected.and_then(|(selected, tinted)| selected.material(slot, tinted)) {
            pass.masks(&self.uv_square, [(0..2, material)]);
        }
    }
}

impl SharedTexels {
    pub fn find(gpu: &Gpu, vehicle: &Vehicle, canvas: &Canvas) -> Self {
        let material = |(slot, layout): (usize, &SlotLayout)| {
            let step = (layout.size[0].max(layout.size[1]) / SHARED_SIZE).max(1);
            let shared = canvas.shared_texels(slot, step);
            if !shared.contains(&true) {
                return None;
            }
            let [r, g, b, alpha] = SHARED;
            let pixels = shared.into_iter().map(|is_shared| [r, g, b, if is_shared { alpha } else { 0 }]).collect();
            let images: Vec<_> = mips::chain(pixels, layout.size.map(|side| side / step))
                .into_iter()
                .map(|(pixels, [width, height])| Image { width, height, rgba: pixels.into_flattened() })
                .collect();
            Some(gpu.material(Some(&gpu.texture(&images)), [1.0; 4], 0.0))
        };
        Self { materials: vehicle.slots.iter().enumerate().map(material).collect() }
    }
}

impl Worn {
    pub fn load(catalogue: &Catalogue, gpu: &Gpu, class: &str) -> Result<Self> {
        let mesh = Mesh::build(catalogue, catalogue.object(class)?)?;
        let shown = mesh.groups.iter().filter(|group| group.hidden == Hidden::No);
        let numbers: Vec<_> = shown.flat_map(|group| group.triangles.clone()).collect();
        let triangles: Vec<_> = numbers.iter().map(|&triangle| mesh.triangles[triangle]).collect();
        let corners: Vec<_> = numbers.into_iter().map(|triangle| mesh.corners(triangle)).collect();
        Ok(Self {
            surfaces: gpu.surfaces(&surface_vertices(&mesh), &triangles),
            triangles: triangles.len(),
            material: gpu.material(None, WORN, 0.0),
            bvh: Bvh::new(corners.clone()),
            corners,
        })
    }

    pub fn draw(&self, pass: &mut Pass<'_>) {
        pass.solid(&self.surfaces, [(0..self.triangles, &self.material)]);
    }

    /// The corners of its triangles.
    pub fn points(&self) -> impl Iterator<Item = Vec3> {
        self.corners.iter().flatten().copied()
    }

    /// Whether it is in front of what a ray hits at `distance`.
    pub fn covers(&self, ray: Ray, distance: f32) -> bool {
        self.bvh.pick(ray, |_| true).is_some_and(|hit| hit.distance < distance)
    }
}

fn bvh(mesh: &Mesh) -> Bvh {
    Bvh::new((0..mesh.triangles.len()).map(|t| mesh.corners(t)).collect())
}

fn surface_vertices(mesh: &Mesh) -> Vec<SurfaceVertex> {
    let vertex = |v| SurfaceVertex { position: mesh.positions[v], normal: mesh.normals[v], uv: mesh.uvs[v] };
    (0..mesh.positions.len()).map(vertex).collect()
}

/// A texture that cannot be painted.
enum ContextLook {
    Image(gpu::Texture),
    Colour([f32; 4]),
}

fn plain_image(colour: [f32; 4]) -> Image {
    let pixel = colour.map(|channel| (channel * 255.0).round() as u8);
    let rgba = pixel.repeat((PLAIN_SLOT_SIZE * PLAIN_SLOT_SIZE) as usize);
    Image { width: PLAIN_SLOT_SIZE, height: PLAIN_SLOT_SIZE, rgba }
}

fn group_look(
    gpu: &Gpu,
    group: &Group,
    looks: &BTreeMap<&str, ContextLook>,
    layouts: &[SlotLayout],
    slots: &[Slot],
) -> Look {
    let textured = |texture, transparent: bool| {
        // painted glass blends; nets, grilles and decals are cut out
        let see_through = transparent && group.material.contains("glass");
        let cutoff = if transparent && !see_through { ALPHA_CUTOFF } else { 0.0 };
        Look { material: gpu.material(Some(texture), [1.0; 4], cutoff), see_through }
    };
    match (group.slot, looks.get(group.texture.as_str())) {
        // a transparent plain colour blends, as it does elsewhere
        (Some(slot), _) if !layouts[slot].has_image => Look {
            material: gpu.material(Some(&layouts[slot].texture), [1.0; 4], 0.0),
            see_through: slots[slot].is_transparent(),
        },
        (Some(slot), _) => textured(&layouts[slot].texture, textures::has_transparency(&group.texture)),
        (None, Some(ContextLook::Image(texture))) => textured(texture, textures::has_transparency(&group.texture)),
        (None, Some(ContextLook::Colour(colour))) => {
            Look { material: gpu.material(None, *colour, 0.0), see_through: colour[3] < 1.0 }
        }
        (None, None) => Look { material: gpu.material(None, NO_TEXTURE, 0.0), see_through: false },
    }
}

fn slot_layout(gpu: &Gpu, mesh: &Mesh, slot: usize, size: [u32; 2], has_image: bool) -> SlotLayout {
    let groups = mesh.groups.iter().filter(|group| group.slot == Some(slot));
    let triangles: Vec<_> =
        groups.flat_map(|group| group.triangles.clone()).map(|t| (t, uvs_in_square(mesh, t))).collect();
    let lines: Vec<_> = triangles
        .iter()
        .flat_map(|(_, [a, b, c])| [a, b, b, c, c, a])
        .map(|uv| LineVertex { position: uv.extend(0.0), colour: UV_WIRE })
        .collect();
    let (mut texels, mut metres) = (0.0, 0.0);
    for &(triangle, [a, b, c]) in &triangles {
        texels += (b - a).perp_dot(c - a).abs() * size[0] as f32 * size[1] as f32;
        let [a, b, c] = mesh.corners(triangle);
        metres += (b - a).cross(c - a).length();
    }
    let density = (texels > 0.0 && metres > 0.0).then(|| (texels / metres).sqrt());
    let texture = gpu.empty_texture(size);
    let material = gpu.material(Some(&texture), [1.0; 4], 0.0);
    let wire = (!lines.is_empty()).then(|| (gpu.lines(&lines), lines.len() as u32));
    SlotLayout { size, has_image, density, texture, triangles, material, wire }
}

/// UVs may lie outside 0 to 1, where the texture repeats: moves a triangle by whole steps so that its middle is inside.
pub fn uvs_in_square(mesh: &Mesh, triangle: usize) -> [Vec2; 3] {
    let uvs = mesh.corner_uvs(triangle);
    let step = ((uvs[0] + uvs[1] + uvs[2]) / 3.0).floor();
    uvs.map(|uv| uv - step)
}

fn contains([a, b, c]: [Vec2; 3], p: Vec2) -> bool {
    let sides = [(b - a).perp_dot(p - a), (c - b).perp_dot(p - b), (a - c).perp_dot(p - c)];
    sides.iter().all(|&side| side >= 0.0) || sides.iter().all(|&side| side <= 0.0)
}

/// Every edge once per group, as pairs of vertices, and where each group's edges are.
fn wireframe(mesh: &Mesh) -> (Vec<LineVertex>, Vec<Range<u32>>) {
    let mut lines = Vec::new();
    let mut parts = Vec::new();
    for group in &mesh.groups {
        let start = lines.len() as u32;
        let mut seen = HashSet::new();
        for &[a, b, c] in &mesh.triangles[group.triangles.clone()] {
            for (from, to) in [(a, b), (b, c), (c, a)] {
                if seen.insert((from.min(to), from.max(to))) {
                    lines.extend([from, to].map(|v| LineVertex { position: mesh.positions[v as usize], colour: WIRE }));
                }
            }
        }
        parts.push(start..lines.len() as u32);
    }
    (lines, parts)
}

/// One-metre squares on the ground under the model.
fn grid(mesh: &Mesh) -> Vec<LineVertex> {
    let middle = ((mesh.min + mesh.max) / 2.0).round();
    let size = mesh.max - mesh.min;
    let half = (size.x.max(size.z) * 0.8).ceil().clamp(2.0, 200.0);
    let at = |x: f32, z: f32| LineVertex { position: Vec3::new(middle.x + x, mesh.min.y, middle.z + z), colour: GRID };
    let steps = (0..=(half * 2.0) as u32).map(|i| i as f32 - half);
    steps.flat_map(|i| [at(i, -half), at(i, half), at(-half, i), at(half, i)]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_is_inside_whichever_way_the_triangle_turns() {
        let [a, b, c] = [Vec2::ZERO, Vec2::X, Vec2::Y];
        let (inside, outside) = (Vec2::splat(0.25), Vec2::splat(0.75));
        for corners in [[a, b, c], [a, c, b]] {
            assert!(contains(corners, inside) && !contains(corners, outside));
        }
    }
}

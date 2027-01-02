//! An opened model: its mesh, everything on the graphics card for drawing it, and which of its parts are shown.

use std::collections::{BTreeSet, HashSet};
use std::ops::{Deref, Range};

use anyhow::{Context, Result, ensure};
use glam::{Vec2, Vec3};
use paint_core::{Triangle, mips};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bvh::{Beams, Bvh, Hit, Nearest, Ray};
use crate::camera::Camera;
use crate::canvas::Canvas;
use crate::gpu::{self, Gpu, LineVertex, Lines, Material, Pass, Solid, SurfaceVertex, Surfaces};
use crate::mesh::{Group, Hidden, Kind, Mesh, PartState};
use crate::selecting::SelectionMarks;
use crate::shine::Shine;

const GLASS: [f32; 3] = [0.18, 0.23, 0.27];
const WIRE: [u8; 4] = [90, 210, 255, 110];
const UV_WIRE: [u8; 4] = [90, 210, 255, 60];
/// On a dark background and on a bright one.
const GRID: [[u8; 4]; 2] = [[255, 255, 255, 28], [0, 0, 0, 60]];
const WORN: [f32; 4] = [0.5, 0.5, 0.5, 1.0];
/// Over the texels that several parts share.
const SHARED: [u8; 4] = [255, 0, 220, 120];
/// The longer side of the picture that marks them.
const SHARED_SIZE: u32 = 2048;

pub struct Model {
    pub mesh: Mesh,
    pub slots: Vec<SlotLayout>,
    /// Parts of other variants that have slots which this one does not have.
    pub elsewhere: Vec<Triangle>,
    /// What the slots are made of, if the program knows; otherwise they are shown plain.
    pub shine: Option<Shine>,
    bvh: Bvh,
    surfaces: Surfaces,
    /// One per group of the mesh.
    looks: Vec<Look>,
    glass_tinted: Material,
    glass_dark: Material,
    wire: Lines,
    /// One per group of the mesh.
    wire_parts: Vec<Range<u32>>,
    /// As `GRID`.
    grid: [Lines; 2],
    grid_part: Range<u32>,
    /// The square from (0, 0) to (1, 1), for the UV view.
    uv_square: Surfaces,
}

/// What a program has opened: a model and whatever else there is to know about it.
pub trait Opened: Deref<Target = Model> + Send + Sync + 'static {}

impl<T: Deref<Target = Model> + Send + Sync + 'static> Opened for T {}

/// Marks the texels that several parts share.
pub struct SharedTexels {
    /// One per slot; `None` when it has none.
    materials: Vec<Option<Material>>,
}

/// Something on the model, to see what it covers. It cannot be painted.
pub struct Worn {
    surfaces: Surfaces,
    triangles: usize,
    material: Material,
    bvh: Bvh,
    corners: Vec<[Vec3; 3]>,
}

/// How a group is drawn.
pub struct Look {
    pub material: Material,
    pub see_through: bool,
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
    /// Whether the slots shine as what they are made of, if that is known. Only when `lit`.
    pub materials: bool,
    /// Where the light comes from when they do.
    pub sun: Sun,
    pub wireframe: bool,
    pub grid: bool,
    /// Whether that is dark, which the view decides by what is behind it.
    pub dark_grid: bool,
    pub hidden_parts: bool,
    pub glass: Glass,
    /// Whether to mark the texels that several parts share.
    pub shared: bool,
    pub switched_off_slots: HashSet<usize>,
    /// How each of the open vehicle's moving parts is shown.
    pub parts: Vec<PartState>,
    /// How the last of the parts, those that are there or not, are at first.
    pub extra_starts: Vec<PartState>,
    /// The open vehicle's model.
    pub model: String,
}

/// In degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sun {
    /// About the up axis: 0 is the rear of the model, and 90 its right.
    pub turn: f32,
    /// Over the horizon.
    pub height: f32,
}

impl Sun {
    /// Towards it.
    fn direction(self) -> Vec3 {
        let (turn, height) = (self.turn.to_radians(), self.height.to_radians());
        Vec3::new(turn.sin() * height.cos(), height.sin(), turn.cos() * height.cos())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glass {
    Tinted,
    Dark,
    Hidden,
}

/// What of a model is shown, as it is kept with a text or a picture that was placed on it.
#[derive(Serialize, Deserialize)]
struct Shown {
    model: String,
    parts: Vec<PartState>,
    /// The extras that are not as they are at first, by their place among the extras. Kept apart from `parts`, so that
    /// what was placed before there were extras still counts as shown the same way.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extras: Vec<(usize, PartState)>,
    hidden_parts: bool,
    glass: bool,
    switched_off_slots: BTreeSet<usize>,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            lit: true,
            materials: true,
            sun: Sun { turn: 110.0, height: 40.0 },
            wireframe: false,
            grid: true,
            dark_grid: false,
            hidden_parts: false,
            glass: Glass::Tinted,
            shared: false,
            switched_off_slots: HashSet::new(),
            parts: Vec::new(),
            extra_starts: Vec::new(),
            model: String::new(),
        }
    }
}

impl Display {
    pub fn shown(&self) -> Value {
        let (moving, extras) = self.parts.split_at(self.parts.len() - self.extra_starts.len());
        let changed = extras.iter().zip(&self.extra_starts).enumerate().filter(|(_, (now, start))| now != start);
        let shown = Shown {
            model: self.model.clone(),
            parts: moving.to_vec(),
            extras: changed.map(|(number, (&now, _))| (number, now)).collect(),
            hidden_parts: self.hidden_parts,
            glass: self.glass != Glass::Hidden,
            switched_off_slots: self.switched_off_slots.iter().copied().collect(),
        };
        serde_json::to_value(shown).expect("names and numbers can be written")
    }

    /// Goes back to what [`Self::shown`] was.
    pub fn show_again(&mut self, shown: &Value) -> Result<()> {
        let shown = Shown::deserialize(shown).context("what was shown then is not known any more")?;
        ensure!(shown.model == self.model, "that was on another model");
        let mut extras = self.extra_starts.clone();
        ensure!(shown.parts.len() + extras.len() == self.parts.len(), "the model has other moving parts now");
        for (number, state) in shown.extras {
            *extras.get_mut(number).context("the model has other extras now")? = state;
        }
        (self.parts, self.hidden_parts) = ([shown.parts, extras].concat(), shown.hidden_parts);
        self.switched_off_slots = shown.switched_off_slots.into_iter().collect();
        self.glass = match self.glass {
            _ if !shown.glass => Glass::Hidden,
            Glass::Hidden => Glass::Tinted,
            glass => glass,
        };
        Ok(())
    }

    pub fn shows(&self, group: &Group) -> bool {
        let wanted = match group.hidden {
            Hidden::No => true,
            Hidden::InGame => self.hidden_parts,
            Hidden::Helper => false,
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

impl Model {
    /// `looks`: one per group of the mesh; those of glass are not used.
    pub fn new(gpu: &Gpu, mesh: Mesh, slots: Vec<SlotLayout>, looks: Vec<Look>, elsewhere: Vec<Triangle>) -> Self {
        let (wire, wire_parts) = wireframe(&mesh);
        let grid = GRID.map(|colour| grid(&mesh, colour));
        let square = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y].map(|uv| SurfaceVertex {
            position: uv.extend(0.0),
            normal: Vec3::Z,
            uv,
        });
        let glass = |alpha| gpu.material(None, [GLASS[0], GLASS[1], GLASS[2], alpha], 0.0);
        Self {
            bvh: bvh(&mesh),
            surfaces: gpu.surfaces(&surface_vertices(&mesh), &mesh.triangles),
            looks,
            slots,
            elsewhere,
            shine: None,
            glass_tinted: glass(0.45),
            glass_dark: glass(1.0),
            wire: gpu.lines(&wire),
            wire_parts,
            grid_part: 0..grid[0].len() as u32,
            grid: grid.map(|lines| gpu.lines(&lines)),
            uv_square: gpu.surfaces(&square, &[[0, 1, 2], [0, 2, 3]]),
            mesh,
        }
    }

    /// To be called when the mesh's places and normals have changed.
    pub fn moved(&mut self, gpu: &Gpu) {
        self.bvh = bvh(&self.mesh);
        self.surfaces = gpu.surfaces(&surface_vertices(&self.mesh), &self.mesh.triangles);
        self.wire = gpu.lines(&wireframe(&self.mesh).0);
    }

    /// Whether the slots shine as what they are made of.
    pub fn shows_materials(&self, display: &Display) -> bool {
        display.lit && display.materials && self.shine.is_some()
    }

    /// Towards the light. The plain look has it over the viewer's shoulder, while the sun stays where it is.
    pub fn light(&self, display: &Display, camera: &Camera) -> Vec3 {
        if self.shows_materials(display) { display.sun.direction() } else { camera.light_direction() }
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

    /// As [`Self::pick`]; what is further away than `limit` need not be found.
    pub fn pick_within(&self, ray: Ray, limit: f32, display: &Display) -> Option<Hit> {
        self.bvh.pick_within(ray, limit, |triangle| display.shows(self.mesh.group_of(triangle)))
    }

    /// Whether something that is shown is on the ray, no further away than `limit`.
    pub fn is_blocked(&self, ray: Ray, limit: f32, display: &Display) -> bool {
        self.bvh.is_blocked(ray, limit, |triangle| display.shows(self.mesh.group_of(triangle)))
    }

    /// As [`Self::pick`], for many rays in one direction that start within `radius` of a point.
    pub fn beams(&self, direction: Vec3, centre: Vec3, radius: f32, display: &Display) -> Beams<'_> {
        self.bvh.beams(direction, centre, radius, |triangle| display.shows(self.mesh.group_of(triangle)))
    }

    /// The shown triangles that can be painted and come within `radius` of a point.
    pub fn paintable_within(&self, centre: Vec3, radius: f32, display: &Display) -> Vec<usize> {
        self.bvh.within(centre, radius, |triangle| {
            let group = self.mesh.group_of(triangle);
            group.slot.is_some() && display.shows(group)
        })
    }

    /// The nearest point within `limit` on the shown triangles that face the same way as `normal`, more or less.
    /// `guess`: as in [`Bvh::nearest`]. `is_wanted`: gets the numbers of triangles.
    pub fn nearest(
        &self,
        to: Vec3,
        normal: Vec3,
        limit: f32,
        guess: usize,
        display: &Display,
        is_wanted: impl Fn(usize) -> bool,
    ) -> Option<Nearest> {
        self.bvh.nearest(to, limit, guess, |triangle| {
            self.mesh.normal(triangle).dot(normal) > 0.0
                && display.shows(self.mesh.group_of(triangle))
                && is_wanted(triangle)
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
        // its material and whether it is see-through
        let look = |g: usize| match (self.mesh.groups[g].kind, display.glass) {
            (Kind::Textured, _) => (&self.looks[g].material, self.looks[g].see_through),
            (Kind::Glass, Glass::Dark) => (&self.glass_dark, false),
            (Kind::Glass, _) => (&self.glass_tinted, true),
        };
        let shine = self.shine.as_ref().filter(|_| self.shows_materials(display));
        let solid = shown().filter_map(|g| {
            let group = &self.mesh.groups[g];
            let (material, is_see_through) = look(g);
            let shiny = || shine?.of(group.slot.filter(|_| group.kind == Kind::Textured)?);
            let solid = || shiny().map_or(Solid::Plain(material), Solid::Shiny);
            (!is_see_through).then(|| (group.triangles.clone(), solid()))
        });
        pass.solid(&self.surfaces, solid);
        if display.grid {
            pass.lines(&self.grid[usize::from(display.dark_grid)], self.grid_part.clone());
        }
        if display.wireframe {
            shown().for_each(|g| pass.lines(&self.wire, self.wire_parts[g].clone()));
        }
        let see_through = shown().map(|g| (g, look(g))).filter(|(_, (_, is_see_through))| *is_see_through);
        let see_through = see_through.map(|(g, (material, _))| (self.mesh.groups[g].triangles.clone(), material));
        pass.blended(&self.surfaces, see_through);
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
    pub fn find(gpu: &Gpu, model: &Model, canvas: &Canvas) -> Self {
        let material = |(slot, layout): (usize, &SlotLayout)| {
            let step = (layout.size[0].max(layout.size[1]) / SHARED_SIZE).max(1);
            let shared = canvas.shared_texels(slot, step);
            if !shared.contains(&true) {
                return None;
            }
            let [r, g, b, alpha] = SHARED;
            let pixels = shared.into_iter().map(|is_shared| [r, g, b, if is_shared { alpha } else { 0 }]).collect();
            let levels = mips::chain(pixels, layout.size.map(|side| side / step));
            let levels: Vec<_> = levels.iter().map(|(pixels, size)| (pixels.as_flattened(), *size)).collect();
            Some(gpu.material(Some(&gpu.texture(&levels)), [1.0; 4], 0.0))
        };
        Self { materials: model.slots.iter().enumerate().map(material).collect() }
    }
}

impl Worn {
    pub fn new(gpu: &Gpu, mesh: &Mesh) -> Self {
        let shown = mesh.groups.iter().filter(|group| group.hidden == Hidden::No);
        let numbers: Vec<_> = shown.flat_map(|group| group.triangles.clone()).collect();
        let triangles: Vec<_> = numbers.iter().map(|&triangle| mesh.triangles[triangle]).collect();
        let corners: Vec<_> = numbers.into_iter().map(|triangle| mesh.corners(triangle)).collect();
        Self {
            surfaces: gpu.surfaces(&surface_vertices(mesh), &triangles),
            triangles: triangles.len(),
            material: gpu.material(None, WORN, 0.0),
            bvh: Bvh::new(corners.clone()),
            corners,
        }
    }

    pub fn draw(&self, pass: &mut Pass<'_>) {
        pass.solid(&self.surfaces, [(0..self.triangles, Solid::Plain(&self.material))]);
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

impl SlotLayout {
    /// Its texture on the graphics card is still empty.
    pub fn new(gpu: &Gpu, mesh: &Mesh, slot: usize, size: [u32; 2], has_image: bool) -> Self {
        let groups = mesh.groups.iter().filter(|group| group.slot == Some(slot));
        let triangles: Vec<_> =
            groups.flat_map(|group| group.triangles.clone()).map(|t| (t, mesh.uvs_in_square(t))).collect();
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
        // nobody sees one that only another variant has
        let texture = gpu.empty_texture(if mesh.slots[slot].number.is_some() { size } else { [1; 2] });
        let material = gpu.material(Some(&texture), [1.0; 4], 0.0);
        let wire = (!lines.is_empty()).then(|| (gpu.lines(&lines), lines.len() as u32));
        Self { size, has_image, density, texture, triangles, material, wire }
    }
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
fn grid(mesh: &Mesh, colour: [u8; 4]) -> Vec<LineVertex> {
    let middle = ((mesh.min + mesh.max) / 2.0).round();
    let size = mesh.max - mesh.min;
    let half = (size.x.max(size.z) * 0.8).ceil().clamp(2.0, 200.0);
    let at = |x: f32, z: f32| LineVertex { position: Vec3::new(middle.x + x, mesh.min.y, middle.z + z), colour };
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

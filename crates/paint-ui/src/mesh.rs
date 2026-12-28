//! The triangles of a model, ready to draw and pick.
//!
//! Axes: +x right, +y up, +z rear (right-handed). UVs run from the top left of the texture.

use std::ops::Range;

use glam::{Vec2, Vec3};
use paint_core::Origin;
use serde::{Deserialize, Serialize};

pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<Vec2>,
    pub triangles: Vec<[u32; 3]>,
    /// Consecutive runs of `triangles`.
    pub groups: Vec<Group>,
    pub slots: Vec<Slot>,
    /// Box of the triangles shown at first.
    pub min: Vec3,
    pub max: Vec3,
}

/// Triangles that are drawn and switched on or off together.
pub struct Group {
    pub triangles: Range<usize>,
    pub slot: Option<usize>,
    pub kind: Kind,
    /// The game's name for it, or a colour; empty when the group has none.
    pub texture: String,
    pub material: String,
    pub hidden: Hidden,
    /// The parts it belongs to that can be opened or hidden.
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
    /// The game does not show it at first, or an empty slot texture hides it.
    InGame,
    /// Never shown: what is on the model for other reasons than to be seen.
    Helper,
}

/// A texture that can be painted.
#[derive(Clone)]
pub struct Slot {
    pub origin: Origin,
    /// Its number in what is open; `None` when only another variant of the model has it, whose slot this is then.
    pub number: Option<usize>,
    pub selection: String,
    pub texture: String,
    /// It has an empty texture in the game, which hides it.
    pub empty_in_game: bool,
    /// Those that can be painted.
    pub triangles: usize,
    /// Why nothing can be painted here, if so.
    pub unpaintable: Option<&'static str>,
}

/// How a part that moves is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartState {
    Closed,
    Open,
    /// Neither seen nor painted, nor in the way.
    Hidden,
}

/// What a moving part does to a triangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartUse {
    pub part: usize,
    /// Whether the game hides the triangle while the part is closed, and while it is open.
    pub hidden: [bool; 2],
}

impl Mesh {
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
    pub fn doubled_area(&self, triangle: [u32; 3]) -> Vec3 {
        let [a, b, c] = triangle.map(|v| self.positions[v as usize]);
        (b - a).cross(c - a)
    }

    /// For models that split their vertices at hard edges, so that averaging per vertex keeps those edges.
    pub fn smooth_normals(&self) -> Vec<Vec3> {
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

    /// The box for `min` and `max`.
    pub fn bounds(&self) -> (Vec3, Vec3) {
        let any_shown = self.groups.iter().any(|group| group.hidden == Hidden::No);
        let groups = self.groups.iter().filter(|group| !any_shown || group.hidden == Hidden::No);
        let corners = groups.flat_map(|group| group.triangles.clone()).flat_map(|t| self.corners(t));
        corners.fold((Vec3::MAX, Vec3::MIN), |(min, max), p| (min.min(p), max.max(p)))
    }

    /// UVs may lie outside 0 to 1, where the texture repeats: moves a triangle by whole steps so that its middle is inside.
    pub fn uvs_in_square(&self, triangle: usize) -> [Vec2; 3] {
        let uvs = self.corner_uvs(triangle);
        let step = ((uvs[0] + uvs[1] + uvs[2]) / 3.0).floor();
        uvs.map(|uv| uv - step)
    }
}

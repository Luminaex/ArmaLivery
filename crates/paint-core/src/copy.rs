//! The clone tool's way from a texel that is painted to the one it takes its colour from.

use std::sync::OnceLock;

use glam::{Mat3, Quat, Vec2, Vec3};

use crate::document::Document;
use crate::tiles::{Pixel, TILE, tile_count, tiles_across};
use crate::tip::upright;

/// Surfaces that lean less than this (sine of the angle) count as walls: what is upright stays so on the way from one to
/// the other.
const WALL: f32 = 0.75;

/// The document as one saw it at some time. Later changes do not count.
pub struct Snapshot {
    document: Document,
    /// Per slot and tile, once they are wanted.
    tiles: Vec<Vec<OnceLock<Vec<Pixel>>>>,
}

/// Moves and turns the model so that one place comes to lie on another one, facing the same way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alignment {
    from: Vec3,
    to: Vec3,
    turn: Quat,
}

impl Snapshot {
    /// Cheap: the pixels are shared.
    pub fn new(document: &Document) -> Self {
        let empty = |slot: &crate::Slot| (0..tile_count(slot.size())).map(|_| OnceLock::new()).collect();
        Self { document: document.clone(), tiles: document.slots().iter().map(empty).collect() }
    }

    /// The colour at a texel; the texture repeats beyond its sides.
    fn pixel(&self, slot: usize, x: i32, y: i32) -> Pixel {
        let [width, height] = self.document.slots()[slot].size();
        let (x, y) = (x.rem_euclid(width as i32) as u32, y.rem_euclid(height as i32) as u32);
        let tile = (y / TILE * tiles_across(width) + x / TILE) as usize;
        let pixels = self.tiles[slot][tile].get_or_init(|| self.document.flatten_tile(slot, tile).1);
        pixels[(y % TILE * width.min(TILE) + x % TILE) as usize]
    }

    /// The colour at a place on a slot's texture, in texels, mixed from the four around it.
    pub fn colour(&self, slot: usize, at: Vec2) -> Pixel {
        let first = (at - 0.5).floor();
        let share = at - 0.5 - first;
        let (x, y) = (first.x as i32, first.y as i32);
        let around = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(right, down)| self.pixel(slot, x + right, y + down));
        [0, 1, 2, 3].map(|c| {
            let [a, b, c, d] = around.map(|pixel| f32::from(pixel[c]));
            let (above, below) = (a + (b - a) * share.x, c + (d - c) * share.x);
            (above + (below - above) * share.y + 0.5) as u8
        })
    }
}

impl Alignment {
    /// Places with the directions they face.
    pub fn new((from, from_normal): (Vec3, Vec3), (to, to_normal): (Vec3, Vec3)) -> Self {
        let turn = if from_normal.y.abs() < WALL && to_normal.y.abs() < WALL {
            let frame = |normal| {
                let [right, down] = upright(normal);
                Mat3::from_cols(right, down, normal)
            };
            Quat::from_mat3(&(frame(to_normal) * frame(from_normal).transpose()))
        } else {
            Quat::from_rotation_arc(from_normal, to_normal)
        };
        Self { from, to, turn: turn.normalize() }
    }

    /// The place that the other one comes to lie on.
    pub fn target(&self) -> Vec3 {
        self.to
    }

    pub fn place(&self, place: Vec3) -> Vec3 {
        self.to + self.turn * (place - self.from)
    }

    /// How directions change.
    pub fn turn(&self) -> Mat3 {
        Mat3::from_quat(self.turn)
    }

    pub fn direction(&self, direction: Vec3) -> Vec3 {
        self.turn * direction
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Slot;

    #[test]
    fn colours_are_those_from_before_and_mixed_between_texels() {
        let pixel = |i: u32| [(i % 512) as u8, (i / 512) as u8, (i % 512 / 256) as u8, 255];
        let slot = Slot::new("camo".into(), [512, 64], (0..512 * 64).map(pixel).collect()).unwrap();
        let mut document = Document::new(vec![slot]);
        let snapshot = Snapshot::new(&document);
        document.replace_tile(0, 0, 1, Some(vec![[9; 4]; crate::tiles::TILE_PIXELS].into()));
        assert_eq!(snapshot.colour(0, Vec2::new(300.5, 20.5)), [44, 20, 1, 255]);
        assert_eq!(snapshot.colour(0, Vec2::new(101.0, 21.0)), [101, 21, 0, 255]);
        assert_eq!(snapshot.colour(0, Vec2::new(-1.5, 65.5)), [254, 1, 1, 255], "it repeats");
    }

    #[test]
    fn a_copy_on_the_other_side_is_upright_and_not_mirrored() {
        let (left, right) = ((Vec3::new(-1.0, 1.0, 2.0), Vec3::NEG_X), (Vec3::new(1.0, 1.0, -3.0), Vec3::X));
        let alignment = Alignment::new(right, left);
        let near = |a: Vec3, b: Vec3| a.distance(b) < 1e-5;
        assert!(near(alignment.place(right.0), left.0));
        assert!(near(alignment.direction(Vec3::Y), Vec3::Y));
        // to the right of the reader: the front on the right side, the rear on the left one
        assert!(near(alignment.direction(Vec3::NEG_Z), Vec3::Z));

        // over the edge of a roof the short way
        let roof = Alignment::new((Vec3::ZERO, Vec3::Y), (Vec3::ZERO, Vec3::X));
        assert!(near(roof.direction(Vec3::Y), Vec3::X) && near(roof.direction(Vec3::Z), Vec3::Z));
        // and all is where it was when nothing has to turn
        assert!(near(Alignment::new(left, left).place(Vec3::ONE), Vec3::ONE));
    }
}

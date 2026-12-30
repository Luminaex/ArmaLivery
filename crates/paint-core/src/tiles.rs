//! Sparse square tiles over one slot's texture.

use std::sync::Arc;

/// Side of a tile in pixels.
pub const TILE: u32 = 256;
pub const TILE_PIXELS: usize = (TILE * TILE) as usize;

/// 8-bit straight-alpha RGBA.
pub type Pixel = [u8; 4];

/// `TILE` x `TILE` pixels, also where the texture is smaller than that. Shared until it is changed.
pub type Tile = Arc<Vec<Pixel>>;

/// One layer's pixels on one slot. A tile that is missing is fully transparent.
#[derive(Clone)]
pub struct Tiles {
    width: u32,
    tiles: Vec<Option<Tile>>,
}

/// The same tiles for other slots. `new`: for each of them its size, and which of the old ones it is, if any.
pub fn on_slots(tiles: &[Tiles], new: &[([u32; 2], Option<usize>)]) -> Vec<Tiles> {
    new.iter().map(|&(size, old)| old.map_or_else(|| Tiles::new(size), |old| tiles[old].clone())).collect()
}

/// The part of a texture that a tile covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Tiles {
    pub fn new(size: [u32; 2]) -> Self {
        Self { width: size[0], tiles: vec![None; tile_count(size)] }
    }

    /// Of the texture, in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn count(&self) -> usize {
        self.tiles.len()
    }

    pub fn get(&self, tile: usize) -> Option<&Tile> {
        self.tiles[tile].as_ref()
    }

    /// Returns what was there before.
    pub fn replace(&mut self, tile: usize, content: Option<Tile>) -> Option<Tile> {
        std::mem::replace(&mut self.tiles[tile], content)
    }

    /// The numbers of the tiles that are not one and the same in both.
    pub fn different<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = usize> {
        let same = |a: &Option<Tile>, b: &Option<Tile>| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.tiles.iter().zip(&other.tiles).enumerate().filter(move |(_, (a, b))| !same(a, b)).map(|(number, _)| number)
    }

    /// The tiles that exist, with their numbers.
    pub fn existing(&self) -> impl Iterator<Item = (usize, &Tile)> {
        self.tiles.iter().enumerate().filter_map(|(index, tile)| Some((index, tile.as_ref()?)))
    }
}

pub fn tiles_across(width: u32) -> u32 {
    width.div_ceil(TILE)
}

pub fn tile_count(size: [u32; 2]) -> usize {
    (tiles_across(size[0]) * tiles_across(size[1])) as usize
}

pub fn area_of(size: [u32; 2], tile: usize) -> Area {
    let across = tiles_across(size[0]);
    let (x, y) = (tile as u32 % across * TILE, tile as u32 / across * TILE);
    Area { x, y, width: TILE.min(size[0] - x), height: TILE.min(size[1] - y) }
}

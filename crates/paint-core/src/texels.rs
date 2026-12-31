//! Finds the texels that triangles have on their slots' textures, tile by tile.

use glam::Vec3;
use rayon::prelude::*;

use crate::surface::{GUTTER, Surface, row_span};
use crate::tiles::{TILE, tiles_across};

/// Only what lies within it is looked at.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ball {
    pub centre: Vec3,
    pub radius: f32,
}

impl Ball {
    pub const EVERYTHING: Self = Self { centre: Vec3::ZERO, radius: f32::INFINITY };
}

/// Rows of a tile that are looked at together when several threads share it.
const BAND: u32 = 32;
/// Pixels in those.
pub(crate) const BAND_PIXELS: usize = (BAND * TILE) as usize;

/// One triangle within one tile.
#[derive(Clone)]
pub(crate) struct Piece {
    /// Slot and tile.
    pub tile: (usize, usize),
    /// Where the tile lies in the triangle's coordinates, which may run past the texture's edge.
    corner: [i32; 2],
    pub triangle: usize,
    /// Of the tile, those that are looked at.
    rows: (i32, i32),
}

impl Piece {
    /// Rows of the tile outside of which it has no texels.
    fn reached_rows(&self, surface: &Surface) -> (i32, i32) {
        let triangle = &surface.triangles[self.triangle];
        let ([_, top], [_, bottom]) = triangle.bounds();
        let (first, last) = ((top - GUTTER).floor() as i32, (bottom + GUTTER).ceil() as i32);
        // where the texture repeats, the gutter is on its other side
        let is_plain = first >= 0 && last <= surface.sizes[triangle.slot][1] as i32;
        if is_plain { (first - self.corner[1], last - self.corner[1]) } else { self.rows }
    }
}

/// The tiles in which the triangle may have texels within the ball.
pub(crate) fn pieces(surface: &Surface, ball: Ball, number: usize) -> Vec<Piece> {
    let triangle = &surface.triangles[number];
    let ([mut left, mut top], [mut right, mut bottom]) = triangle.bounds();
    if let Some([across, down]) = triangle.steps.filter(|_| ball.radius.is_finite()) {
        // the ball cuts the triangle's plane in a circle, which is an ellipse on the texture
        let to_centre = ball.centre - triangle.corners[0];
        let (aa, dd, ad) = (across.length_squared(), down.length_squared(), across.dot(down));
        let determinant = aa * dd - ad * ad;
        if determinant > aa * dd * 1e-4 {
            let (a, d) = (to_centre.dot(across), to_centre.dot(down));
            let x = triangle.at[0].x + (a * dd - d * ad) / determinant;
            let y = triangle.at[0].y + (d * aa - a * ad) / determinant;
            let half_width = ball.radius * (dd / determinant).sqrt();
            let half_height = ball.radius * (aa / determinant).sqrt();
            (left, right) = (left.max(x - half_width - 1.0), right.min(x + half_width + 1.0));
            (top, bottom) = (top.max(y - half_height - 1.0), bottom.min(y + half_height + 1.0));
        }
    }
    if left > right || top > bottom {
        return Vec::new();
    }
    let size = surface.sizes[triangle.slot];
    // where the texture is smaller than a tile it repeats sooner
    let step = size.map(|side| side.min(TILE) as i32);
    let count = [0, 1].map(|axis| (size[axis] as i32) / step[axis]);
    let cells = |from: f32, to: f32, axis: usize| {
        ((from - GUTTER).floor() as i32).div_euclid(step[axis])
            ..=((to + GUTTER).ceil() as i32 - 1).div_euclid(step[axis])
    };
    let mut out = Vec::new();
    for row in cells(top, bottom, 1) {
        for column in cells(left, right, 0) {
            let tile = row.rem_euclid(count[1]) as u32 * tiles_across(size[0]) + column.rem_euclid(count[0]) as u32;
            out.push(Piece {
                tile: (triangle.slot, tile as usize),
                corner: [column * step[0], row * step[1]],
                triangle: number,
                rows: (0, TILE as i32),
            });
        }
    }
    out
}

/// Calls `texel` for each texel of the piece within the ball, those of the gutter included: with the pixel's number in
/// its tile, its squared distance from the ball's centre and the way to it from there.
pub(crate) fn visit(surface: &Surface, piece: &Piece, ball: Ball, mut texel: impl FnMut(usize, f32, Vec3)) {
    visit_covered(surface, piece, ball, &mut texel);
    let triangle = &surface.triangles[piece.triangle];
    let size = surface.sizes[triangle.slot].map(|side| side.min(TILE) as i32);
    let reach_squared = ball.radius * ball.radius;
    let texture = surface.sizes[triangle.slot].map(|side| side as i32);
    let corner = [0, 1].map(|axis| piece.corner[axis].rem_euclid(texture[axis]));
    for gutter in &surface.gutter[triangle.gutter.clone()] {
        let (x, y) = (i32::from(gutter.x) - corner[0], i32::from(gutter.y) - corner[1]);
        if (0..size[0]).contains(&x) && (piece.rows.0..piece.rows.1.min(size[1])).contains(&y) {
            let from_centre = triangle.on_side(gutter.side.into(), gutter.along) - ball.centre;
            if from_centre.length_squared() <= reach_squared {
                texel(y as usize * TILE as usize + x as usize, from_centre.length_squared(), from_centre);
            }
        }
    }
}

/// As [`visit`], without the gutter: only texels whose middle the triangle covers.
pub(crate) fn visit_covered(surface: &Surface, piece: &Piece, ball: Ball, mut texel: impl FnMut(usize, f32, Vec3)) {
    let triangle = &surface.triangles[piece.triangle];
    let size = surface.sizes[triangle.slot].map(|side| side.min(TILE) as i32);
    let reach_squared = ball.radius * ball.radius;
    if let Some([across, down]) = triangle.steps {
        let ([_, top], [_, bottom]) = triangle.bounds();
        let first = ((top - 1.0).floor() as i32 - piece.corner[1]).max(piece.rows.0);
        let last = ((bottom + 1.0).ceil() as i32 - piece.corner[1]).min(size[1]).min(piece.rows.1);
        let edges = triangle.edges();
        for y in first..last {
            let row = (y + piece.corner[1]) as f32 + 0.5;
            let (from, to) = row_span(&edges, row);
            // distance along the row from its nearest point to the centre, whose own distance is `offset`
            let start = triangle.corners[0] - ball.centre + down * (row - triangle.at[0].y);
            let per_texel = across.length_squared();
            let middle = -start.dot(across) / per_texel;
            let nearest_point = start + across * middle;
            let offset = nearest_point.length_squared();
            let rest = reach_squared - offset;
            if rest < 0.0 {
                continue;
            }
            let half = (rest / per_texel).sqrt();
            let middle = middle + triangle.at[0].x;
            let left = piece.corner[0] as f32 + 0.5;
            let from = (from.max(middle - half) - left).ceil().max(0.0) as i32;
            let to = ((to.min(middle + half) - left).floor() as i32).min(size[0] - 1);
            let start = y as usize * TILE as usize;
            let nearest = middle - left;
            for x in from..=to {
                let along = x as f32 - nearest;
                texel(start + x as usize, along * along * per_texel + offset, nearest_point + across * along);
            }
        }
    }
}

/// What `work` makes of the parts of a tile's pieces in some of its rows, for all rows in turn. It gets the number of
/// the first pixel there too. For work that takes long: most
/// of what is looked at can lie in a single tile, which one thread would do while the others wait.
pub(crate) fn by_band<T: Send>(
    surface: &Surface,
    pieces: &[&Piece],
    work: impl Fn(usize, &[Piece]) -> T + Sync,
) -> Vec<T> {
    let reached: Vec<_> = pieces.iter().map(|piece| piece.reached_rows(surface)).collect();
    let bands = (0..TILE / BAND).into_par_iter().map(|band| {
        let rows = ((band * BAND) as i32, ((band + 1) * BAND) as i32);
        let within = pieces.iter().zip(&reached).filter(|(_, reached)| reached.0 < rows.1 && reached.1 > rows.0);
        let within: Vec<_> = within.map(|(&piece, _)| Piece { rows, ..piece.clone() }).collect();
        work((band * BAND * TILE) as usize, &within)
    });
    bands.collect()
}

/// What `work` makes of each tile's pieces, for the tiles that `wanted` (slot and tile) lets through. The pieces are in
/// the order of the triangles' numbers.
pub(crate) fn by_tile<T: Send>(
    surface: &Surface,
    triangles: &[usize],
    ball: Ball,
    wanted: impl Fn((usize, usize)) -> bool + Sync,
    work: impl Fn(&[Piece]) -> Option<T> + Sync,
) -> Vec<((usize, usize), T)> {
    let pieces = triangles.par_iter().flat_map_iter(|&triangle| pieces(surface, ball, triangle));
    let mut pieces: Vec<Piece> = pieces.filter(|piece| wanted(piece.tile)).collect();
    pieces.par_sort_unstable_by_key(|piece| (piece.tile, piece.triangle, piece.corner));
    let tiles: Vec<&[Piece]> = pieces.chunk_by(|a, b| a.tile == b.tile).collect();
    tiles.into_par_iter().filter_map(|pieces| Some((pieces[0].tile, work(pieces)?))).collect()
}

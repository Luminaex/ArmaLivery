//! The painting engine: a layered document over several texture slots, strokes on a surface, undo and project files.
//! No UI, no GPU, no knowledge of the game.

mod blend;
mod copy;
mod cutout;
mod document;
mod dynamics;
mod effects;
mod fill;
mod finish;
mod grain;
pub mod mips;
mod pattern;
mod placed;
mod preview;
pub mod project;
mod random;
mod selection;
mod shared;
mod sheet;
mod stroke;
mod surface;
mod symmetry;
mod texels;
mod tiles;
mod tip;

pub use blend::Blend;
pub use copy::{Alignment, Snapshot};
pub use cutout::{Cutout, Fit, Moving, Spots, Squares, Texel, spots};
pub use document::{Document, LEVEL, Layer, Made, Origin, Slot};
pub use dynamics::{Dynamics, Variation};
pub use effects::{Effects, OutlineEffect, ShadowEffect};
pub use fill::{Fill, Reach, fill, fill_slots};
pub use finish::Finish;
pub use grain::{Grain, GrainTile};
pub use pattern::{Pattern, PatternKind};
pub use placed::{
    Beam, Content, Image, Lie, Picture, Placed, Rendered, STEEP, TURNED_AWAY, Text, TextAlign, Typesetting, render,
    render_again, selected_on,
};
pub use preview::{Layered, NO_DETAIL, Patch, Preview};
pub use selection::{Combine, Outline, Selection};
pub use sheet::{MovedPart, PictureMask, PicturePart, Sheet};
pub use stroke::{Brush, Dab, Ink, Source, Spacing, Stroke};
pub use surface::{Surface, Triangle};
pub use symmetry::{Lifted, mirrored};
pub use tiles::{Pixel, TILE};
pub use tip::{BuiltIn, Tip, TipImage, WALL, upright};

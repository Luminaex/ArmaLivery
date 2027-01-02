//! Painting on a model in a window: the graphics, the 3D and UV views, the tools with their settings, layers, brushes and
//! palettes. Nothing here knows a game or its files: a program makes a [`mesh::Mesh`] and a [`model::Model`] of what it
//! opened, and shows it with an [`editor::Editor`].

pub mod autosave;
pub mod brushes;
pub mod bvh;
pub mod camera;
pub mod canvas;
pub mod community;
pub mod controls;
pub mod decals;
pub mod editor;
pub mod gpu;
pub mod job;
pub mod kept;
pub mod layers;
pub mod lettering;
pub mod local_files;
pub mod menus;
pub mod mesh;
pub mod model;
pub mod open;
pub mod palettes;
pub mod picture_files;
pub mod picturing;
pub mod placing;
pub mod remembered;
pub mod samples;
pub mod selecting;
pub mod shine;
pub mod shortcuts;
pub mod snapping;
pub mod strokes;
#[cfg(feature = "testing")]
pub mod testing;
pub mod theme;
pub mod tool_options;
pub mod transforming;
pub mod views;
pub mod whole_file;
pub mod widgets;

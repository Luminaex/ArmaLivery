//! Readers for the Arma 3 files ArmaLivery needs. No UI, no GPU, no knowledge of where the game is installed.
//!
//! Every reader takes bytes (or a stream) and returns an [`Error`] that says what was wrong and where. The caller adds
//! the file name.

pub mod config;
mod error;
pub mod mlod;
pub mod odol;
pub mod paa;
pub mod pbo;
mod reader;
pub mod stringtable;

pub use error::{Error, Result};

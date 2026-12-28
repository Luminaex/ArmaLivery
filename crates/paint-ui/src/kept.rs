//! Small files that the program keeps for the user, such as the settings.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::local_files;

/// What such a file can hold.
pub trait Keep: Default + Serialize + DeserializeOwned {
    /// What messages call it, in the plural.
    const WHAT: &str;

    /// Whether everything in it can be used.
    fn is_usable(&self) -> bool;
}

/// Something and the file it is kept in.
pub struct Kept<T> {
    path: PathBuf,
    pub now: T,
    /// Why the file could not be read. It is not written over then: that would lose what is in it.
    pub problem: Option<String>,
}

impl<T: Keep> Kept<T> {
    /// With what is usual, if the file cannot be read.
    pub fn load(path: PathBuf) -> Self {
        match read(&path) {
            Ok(now) => Self { path, now, problem: None },
            Err(error) => Self { path, now: T::default(), problem: Some(format!("{error:#}")) },
        }
    }

    pub fn save(&self) -> Result<()> {
        if let Some(problem) = &self.problem {
            bail!("{} are not kept: {problem}", T::WHAT);
        }
        let text = serde_json::to_vec_pretty(&self.now)?;
        local_files::write(&self.path, &text).with_context(|| format!("{} are not kept", T::WHAT))
    }
}

fn read<T: Keep>(path: &Path) -> Result<T> {
    if !path.exists() {
        return Ok(T::default());
    }
    let damaged = || format!("{} in {} are damaged; delete the file to start afresh", T::WHAT, path.display());
    let text = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    let kept: T = serde_json::from_slice(&text).with_context(damaged)?;
    if !kept.is_usable() {
        bail!("{} (a number is out of its range)", damaged());
    }
    Ok(kept)
}

//! The files ArmaPaint keeps for itself, in `%LOCALAPPDATA%\ArmaPaint`.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::whole_file;

#[derive(Default, Serialize, Deserialize)]
pub struct Settings {
    /// The Arma 3 folder the user picked. `None`: ask Steam.
    pub arma_folder: Option<PathBuf>,
}

impl Settings {
    /// Default settings when none were saved yet.
    pub fn load() -> Result<Self> {
        let path = file("settings.json")?;
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
        serde_json::from_slice(&text)
            .with_context(|| format!("{} is damaged; delete it to start afresh", path.display()))
    }

    pub fn save(&self) -> Result<()> {
        write("settings.json", &serde_json::to_vec_pretty(self)?)
    }
}

pub fn file(name: &str) -> Result<PathBuf> {
    let root = std::env::var_os("LOCALAPPDATA").context("Windows did not say where LOCALAPPDATA is")?;
    Ok(PathBuf::from(root).join("ArmaPaint").join(name))
}

pub fn write(name: &str, bytes: &[u8]) -> Result<()> {
    let path = file(name)?;
    let folder = path.parent().context("the data folder has no parent")?;
    fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
    whole_file::write(&path, |file| Ok(file.write_all(bytes)?))
}

//! The files ArmaLivery keeps for itself, in `%LOCALAPPDATA%\ArmaLivery`.

use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::former_name;
use crate::live::{self, Profile};
use crate::update::Releases;

pub const FOLDER: &str = "ArmaLivery";

/// Where the program reads and writes. Tests have places of their own.
#[derive(Clone)]
pub struct Places {
    /// The folder for all of the program's own files.
    pub data: PathBuf,
    /// The file with what is in the game's archives.
    pub index: PathBuf,
    /// The program itself, which an update replaces.
    pub program: PathBuf,
    /// Where newer versions come from.
    pub releases: Releases,
    /// The documents folder, where Arma 3 keeps its profiles. `None`: ask Windows.
    pub documents: Option<PathBuf>,
}

impl Places {
    pub fn of_user() -> Result<Self> {
        let root = std::env::var_os("LOCALAPPDATA").context("Windows did not say where LOCALAPPDATA is")?;
        let root = PathBuf::from(root);
        former_name::move_data(&root)?;
        let data = root.join(FOLDER);
        let program = std::env::current_exe().context("Windows did not say where the program is")?;
        Ok(Self { index: data.join("pbo_index.json"), data, program, releases: Releases::on_github(), documents: None })
    }

    pub fn profiles(&self) -> Result<Vec<Profile>> {
        live::profiles(&self.documents.clone().map_or_else(live::documents, Ok)?)
    }

    pub fn settings(&self) -> PathBuf {
        self.data.join("settings.json")
    }

    /// The file with recent projects, colours and models, and favourites.
    pub fn remembered(&self) -> PathBuf {
        self.data.join("remembered.json")
    }

    /// The file with where the panels are.
    pub fn panels(&self) -> PathBuf {
        self.data.join("panels.json")
    }

    /// The folder for problem reports.
    pub fn reports(&self) -> PathBuf {
        self.data.join("reports")
    }

    pub fn autosaves(&self) -> PathBuf {
        self.data.join("autosave")
    }

    /// The folder for tips and presets.
    pub fn brushes(&self) -> PathBuf {
        self.data.join("brushes")
    }

    pub fn palettes(&self) -> PathBuf {
        self.data.join("palettes")
    }

    pub fn decals(&self) -> PathBuf {
        self.data.join("decals")
    }

    /// The folder for what is to be sent to the community folder on GitHub.
    pub fn shared(&self) -> PathBuf {
        self.data.join("share")
    }
}

//! The files ArmaLivery keeps for itself, in `%LOCALAPPDATA%\ArmaLivery`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::former_name;
use crate::live::{self, Profile};
use crate::update::Releases;
use crate::whole_file;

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

/// Writes a file, and the folder it is in where that is missing.
pub fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let folder = path.parent().context("the file is in no folder")?;
    fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
    whole_file::write(path, |file| Ok(file.write_all(bytes)?))
}

/// Shows a folder in Windows' Explorer.
pub fn show_folder(folder: &Path) -> Result<()> {
    let started = Command::new("explorer").arg(folder).spawn();
    started.map(drop).with_context(|| format!("could not show {}", folder.display()))
}

/// The files in a folder with this ending, by name; none if there is no such folder.
pub fn files(folder: &Path, ending: &str) -> Result<Vec<PathBuf>> {
    if !folder.exists() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).with_context(|| format!("could not read {}", folder.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|other| other.eq_ignore_ascii_case(ending)) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

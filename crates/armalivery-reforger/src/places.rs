//! The files the program keeps for itself, in `%LOCALAPPDATA%\ArmaLiveryReforger`, and where exports go.

use std::path::PathBuf;

use anyhow::{Context, Result};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// Where the program reads and writes. Tests have places of their own.
#[derive(Clone)]
pub struct Places {
    data: PathBuf,
    /// The folder with the projects of Arma Reforger Tools, which an export goes to unless the user says otherwise.
    pub addons: PathBuf,
}

impl Places {
    pub fn of_user() -> Result<Self> {
        let root = std::env::var_os("LOCALAPPDATA").context("Windows did not say where LOCALAPPDATA is")?;
        let documents: String = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders")
            .and_then(|key| key.get_value("Personal"))
            .context("Windows did not say where the documents folder is")?;
        let addons = PathBuf::from(documents).join(r"My Games\ArmaReforgerWorkbench\addons");
        Ok(Self { data: PathBuf::from(root).join("ArmaLiveryReforger"), addons })
    }

    /// Everything in one folder.
    #[cfg(test)]
    pub fn of_test(folder: &std::path::Path) -> Self {
        Self { data: folder.join("data"), addons: folder.join("addons") }
    }

    /// The file with recent projects, colours and vehicles, and favourites.
    pub fn remembered(&self) -> PathBuf {
        self.data.join("remembered.json")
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

    /// The folder for the mod that is tried in the game. It is emptied before each try.
    pub fn trying(&self) -> PathBuf {
        self.data.join("try")
    }

    /// The game's settings and saves for trying. With the user's own, their mods from the Workshop would be on as well.
    pub fn game_profile(&self) -> PathBuf {
        self.data.join("game")
    }

    /// The folder for what goes to the Workshop. It is emptied before each update.
    pub fn publishing(&self) -> PathBuf {
        self.data.join("publish")
    }

    /// The folder for what is to be sent to the community folder on GitHub.
    pub fn shared(&self) -> PathBuf {
        self.data.join("share")
    }
}

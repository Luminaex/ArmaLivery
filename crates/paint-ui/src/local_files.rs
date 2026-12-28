//! Files that a program keeps for itself.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::whole_file;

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

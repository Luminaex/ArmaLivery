//! Finds Arma Reforger and its tools through Steam: registry, then `libraryfolders.vdf`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

pub fn find_game() -> Result<PathBuf> {
    find("1874880", "Arma Reforger")?.context("no Steam library has Arma Reforger installed")
}

pub fn find_tools() -> Result<PathBuf> {
    let missing = "Arma Reforger Tools is not installed. It is free on Steam, among the tools of your library";
    find("1874910", "Arma Reforger Tools")?.context(missing)
}

/// `name`: also its folder's in the library.
fn find(app: &str, name: &str) -> Result<Option<PathBuf>> {
    let steam: String = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Valve\Steam")
        .and_then(|key| key.get_value("SteamPath"))
        .context("Steam was not found in the registry")?;
    let list = Path::new(&steam).join("steamapps").join("libraryfolders.vdf");
    let text = fs::read_to_string(&list).with_context(|| format!("could not read {}", list.display()))?;
    Ok(library_with_app(&text, app).map(|library| library.join("steamapps").join("common").join(name)))
}

/// The `path` of the library whose `apps` list holds `app`.
fn library_with_app(vdf: &str, app: &str) -> Option<PathBuf> {
    let mut library = None;
    for line in vdf.lines() {
        // a line holds "key" or "key" "value"
        let mut quoted = line.split('"').skip(1).step_by(2);
        match (quoted.next(), quoted.next()) {
            (Some("path"), Some(path)) => library = Some(PathBuf::from(path.replace(r"\\", r"\"))),
            (Some(key), Some(_)) if key == app => return library,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_library_that_lists_the_app() {
        let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"		"C:\\Program Files (x86)\\Steam"
        "apps"
        {
            "228980"		"467190237"
        }
    }
    "1"
    {
        "path"		"F:\\Games\\Steam"
        "apps"
        {
            "1874880"		"54096834712"
        }
    }
}"#;
        assert_eq!(library_with_app(vdf, "1874880"), Some(PathBuf::from(r"F:\Games\Steam")));
        assert_eq!(library_with_app(vdf, "1"), None);
    }
}

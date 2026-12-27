//! Finds the Arma 3 folder through Steam: registry, then `libraryfolders.vdf`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

const ARMA_3_APP_ID: &str = "107410";

pub fn find_arma() -> Result<PathBuf> {
    let steam: String = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Valve\Steam")
        .and_then(|key| key.get_value("SteamPath"))
        .context("Steam was not found in the registry")?;
    let list = Path::new(&steam).join("steamapps").join("libraryfolders.vdf");
    let text = fs::read_to_string(&list).with_context(|| format!("could not read {}", list.display()))?;
    let library = library_with_app(&text, ARMA_3_APP_ID)
        .with_context(|| format!("no Steam library in {} has Arma 3 installed", list.display()))?;
    let folder = library.join("steamapps").join("common").join("Arma 3");
    check_arma_folder(&folder)?;
    Ok(folder)
}

pub fn check_arma_folder(folder: &Path) -> Result<()> {
    if !folder.join("Addons").is_dir() {
        bail!("{} is not an Arma 3 folder: there is no Addons folder in it", folder.display());
    }
    Ok(())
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
            "107410"		"54096834712"
        }
    }
}"#;
        assert_eq!(library_with_app(vdf, "107410"), Some(PathBuf::from(r"F:\Games\Steam")));
        assert_eq!(library_with_app(vdf, "1"), None);
    }
}

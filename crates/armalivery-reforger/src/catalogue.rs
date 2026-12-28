//! The vehicles of the installed game.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Result, ensure};
use enfusion_formats::pak::GameFiles;
use enfusion_formats::text::{Block, string_table, with_parents};
use rayon::prelude::*;

use crate::object::components;

/// The names of things in a language are in a file of its own, which has the language in its name.
const TEXTS: [&str; 2] = ["Language/localization.", ".conf"];
const ENGLISH: &str = "en_us";
const KINDS: [&str; 2] = ["Wheeled", "Helicopters"];
/// The same vehicles again, with other prices in one game mode.
const SAME_AGAIN: &str = "Conflict_Variants";

/// The component of what the Game Master can place. A vehicle's parts, some of which lie beside it, have none.
pub const EDITABLE: &str = "SCR_EditableVehicleComponent";

pub struct Catalogue {
    pub files: GameFiles,
    /// By name.
    pub vehicles: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entry {
    /// As the game has it, in English. Several colours of a vehicle can share one.
    pub name: String,
    /// The prefab.
    pub path: String,
}

impl Entry {
    /// The prefab's name, which tells apart what has the same name.
    pub fn short(&self) -> &str {
        short(&self.path)
    }
}

/// The name of a file without its folder and ending.
pub fn short(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(name, _)| name)
}

impl Catalogue {
    /// Reads the game in this folder.
    pub fn load(game: &Path) -> Result<Self> {
        let files = GameFiles::open(game)?;
        let texts = texts(&files, ENGLISH)?;
        let paths: Vec<_> = files.paths().into_iter().filter(|path| is_vehicle(path)).map(str::to_owned).collect();
        let entry = |path: String| {
            let chain = with_parents(&files, &path)?;
            let is_whole = components(&chain, EDITABLE).next().is_some();
            Ok(is_whole.then(|| Entry { name: name(&chain, &texts, &path), path }))
        };
        let mut vehicles: Vec<_> =
            paths.into_par_iter().filter_map(|path| entry(path).transpose()).collect::<Result<_>>()?;
        ensure!(!vehicles.is_empty(), "the game has no vehicles in Prefabs/Vehicles");
        vehicles.sort();
        Ok(Self { files, vehicles })
    }

    pub fn find(&self, path: &str) -> Option<&Entry> {
        self.vehicles.iter().find(|entry| entry.path.eq_ignore_ascii_case(path))
    }
}

/// Whether a file is where the vehicles to choose are: not what others continue, nor one that turns into any of its colours.
pub fn is_vehicle(path: &str) -> bool {
    let ["Prefabs", "Vehicles", kind, folder, file] = path.split('/').collect::<Vec<_>>()[..] else { return false };
    let Some(name) = file.strip_suffix(".et") else { return false };
    let name = name.to_lowercase();
    KINDS.contains(&kind) && folder != SAME_AGAIN && !name.ends_with("_base") && !name.ends_with("_randomized")
}

/// The game's languages, as `en_us`.
pub fn languages(files: &GameFiles) -> Vec<String> {
    let [before, after] = TEXTS;
    let paths = files.paths().into_iter();
    paths.filter_map(|path| path.strip_prefix(before)?.strip_suffix(after)).map(str::to_owned).collect()
}

/// The game's texts in a language.
pub fn texts(files: &GameFiles, language: &str) -> Result<HashMap<String, String>> {
    string_table(&files.read_text(&TEXTS.join(language))?)
}

/// The name in the game's menus. Without one there it is the prefab's. `chain`: the prefab and those it continues.
pub fn name(chain: &[Block], texts: &HashMap<String, String>, path: &str) -> String {
    let key = chain.iter().find_map(|prefab| {
        let components = prefab.block("components")?;
        components.block(EDITABLE)?.block("m_UIInfo")?.value("Name").map(str::to_owned)
    });
    let text = key.and_then(|key| texts.get(key.trim_start_matches('#')));
    text.map_or_else(|| short(path).replace('_', " "), String::clone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_vehicles_can_be_chosen() {
        let folder = "Prefabs/Vehicles/Wheeled/UAZ469";
        assert!(is_vehicle(&format!("{folder}/UAZ469_FIA.et")));
        for other in ["UAZ469_base.et", "UAZ469_CIV_Randomized.et", "Access.conf", "VehParts/UAZ469_door.et"] {
            assert!(!is_vehicle(&format!("{folder}/{other}")), "{other}");
        }
        assert!(!is_vehicle("Prefabs/Vehicles/Core/Lights/VehicleLight.et"));
        assert!(!is_vehicle("Prefabs/Vehicles/Wheeled/Conflict_Variants/BTR70_Conflict.et"));
    }
}

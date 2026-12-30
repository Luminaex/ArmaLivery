//! What makes an exported mod the same mod every time: a random number that the project file keeps, beside the painting.
//! All numbers by which the game knows the mod's files follow from it, so a new export replaces the old one everywhere.

use std::collections::BTreeMap;
use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::io::{Cursor, Read, Seek, Write};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::export::PROJECT_FILE;

/// In the project file, which is a zip.
const FILE: &str = "mod.json";
/// More would only fill the memory.
const MOST_BYTES: u64 = 1 << 16;
/// The folder is named after it, and Windows' paths are short.
const LONGEST_ID: usize = 40;
const TAKEN: [&str; 3] = ["core", "ArmaReforger", "RallyDLC"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    seed: u64,
    /// The mod's name. Another name makes another mod, so that a copy of a project can become one of its own.
    pub name: String,
    /// The last version on the Workshop of each mod that this was under one of its names, by the mod's number.
    #[serde(default)]
    published: BTreeMap<String, Version>,
}

/// As the Workshop counts: `1.0.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version([u32; 3]);

impl Version {
    pub const FIRST: Self = Self([1, 0, 0]);

    pub fn next(self) -> Self {
        let [major, minor, patch] = self.0;
        Self([major, minor, patch.saturating_add(1)])
    }
}

impl std::str::FromStr for Version {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let numbers: Option<Vec<u32>> = text.trim().split('.').map(|number| number.parse().ok()).collect();
        let version = numbers.and_then(|numbers| Some(Self(numbers.try_into().ok()?)));
        match version {
            Some(version) if version.to_string() == text.trim() => Ok(version),
            _ => bail!("a version is three numbers, such as 1.0.2"),
        }
    }
}

impl TryFrom<String> for Version {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<Version> for String {
    fn from(version: Version) -> Self {
        version.to_string()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

impl Identity {
    pub fn new(name: String) -> Self {
        // the standard library's only source of random numbers
        Self { seed: RandomState::new().hash_one(std::time::SystemTime::now()), name, published: BTreeMap::new() }
    }

    /// What a project file has; nothing if it was never exported.
    pub fn read(project: impl Read + Seek) -> Result<Option<Self>> {
        let mut zip = ZipArchive::new(project)?;
        let file = match zip.by_name(FILE) {
            Ok(file) => file,
            Err(ZipError::FileNotFound) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut text = Vec::new();
        file.take(MOST_BYTES).read_to_end(&mut text)?;
        serde_json::from_slice(&text).map(Some).with_context(|| format!("{FILE} in the project is damaged"))
    }

    /// Puts it into a project that is complete otherwise.
    pub fn add_to(&self, project: &mut Cursor<Vec<u8>>) -> Result<()> {
        let mut zip = ZipWriter::new_append(project)?;
        zip.start_file(FILE, SimpleFileOptions::default())?;
        zip.write_all(&serde_json::to_vec_pretty(self)?)?;
        zip.finish()?;
        Ok(())
    }

    /// The mod's short name, for its folder and files: `UAZ-469 of the north` is `UAZ469OfTheNorth`.
    pub fn id(&self) -> Result<String> {
        let words = self.name.split(|c: char| !c.is_ascii_alphanumeric());
        let mut id: String = words
            .flat_map(|word| word.chars().take(1).map(|c| c.to_ascii_uppercase()).chain(word.chars().skip(1)))
            .collect();
        ensure!(id.starts_with(|c: char| c.is_ascii_alphabetic()), "the name has to begin with a letter from A to Z");
        ensure!(
            !self.name.contains(['"', '\\']) && !self.name.contains(char::is_control),
            "the name has a letter that the game cannot read"
        );
        id.truncate(LONGEST_ID);
        ensure!(!TAKEN.iter().any(|taken| taken.eq_ignore_ascii_case(&id)), "the game has an addon of that name");
        Ok(id)
    }

    /// The mod's version on the Workshop, as far as this program was told or put it there.
    pub fn published(&self) -> Option<Version> {
        self.published.get(&self.guid(PROJECT_FILE).ok()?).copied()
    }

    pub fn set_published(&mut self, version: Option<Version>) -> Result<()> {
        let guid = self.guid(PROJECT_FILE)?;
        match version {
            Some(version) => self.published.insert(guid, version),
            None => self.published.remove(&guid),
        };
        Ok(())
    }

    /// Makes it the mod that a project's file has by now, under its own name and with the newer version of the two.
    pub fn go_on_from(&mut self, newest: Self) {
        let version = self.published();
        *self = Self { name: std::mem::take(&mut self.name), ..newest };
        if version > self.published() {
            self.set_published(version).expect("a mod with a version has a name that can be used");
        }
    }

    /// The number for something in the mod: 16 digits, the same each time for the same `what`.
    pub fn guid(&self, what: &str) -> Result<String> {
        let seed = self.seed.to_le_bytes();
        let id = self.id()?.to_lowercase();
        // FNV-1a, then the last step of SplitMix64, as the first alone changes little at the end of a text.
        // It must never change: published mods would be other ones.
        let hash = seed.iter().chain(id.as_bytes()).chain(&[0]).chain(what.as_bytes());
        let hash = hash.fold(0xCBF2_9CE4_8422_2325_u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3)
        });
        let hash = (hash ^ (hash >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let hash = (hash ^ (hash >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Ok(format!("{:016X}", hash ^ (hash >> 31)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> Identity {
        Identity { seed: 0x0123_4567_89AB_CDEF, name: name.into(), published: BTreeMap::new() }
    }

    #[test]
    fn numbers_never_change_and_are_others_for_another_mod() {
        let guid = |identity: &Identity, what| identity.guid(what).unwrap();
        let uaz = named("UAZ-469 livery");
        assert_eq!(guid(&uaz, "addon.gproj"), "699F4FA2A6DDBE4B");
        let all =
            [guid(&uaz, "a"), guid(&uaz, "b"), guid(&named("Other"), "a"), guid(&Identity { seed: 1, ..uaz }, "a")];
        assert!((0..4).all(|i| !all[..i].contains(&all[i]) && all[i].len() == 16), "{all:?}");
        assert_ne!(Identity::new(String::new()), Identity::new(String::new()));
    }

    #[test]
    fn a_name_makes_a_folder() {
        assert_eq!(named("UAZ-469 of the north").id().unwrap(), "UAZ469OfTheNorth");
        assert_eq!(named(&"long ".repeat(20)).id().unwrap().len(), LONGEST_ID);
        for bad in ["", "469", "Ё", "Arma Reforger", "a \"b\"", "a\nb"] {
            assert!(named(bad).id().is_err(), "{bad}");
        }
    }

    #[test]
    fn versions_are_three_numbers_that_go_up() {
        let version = |text: &str| text.parse::<Version>();
        assert_eq!(version(" 1.0.9 ").unwrap().next().to_string(), "1.0.10");
        assert!(version("1.0.10").unwrap() > version("1.0.9").unwrap());
        for bad in ["", "1", "1.0", "1.0.0.0", "1.0.x", "1.01.0", "+1.0.0", "-1.0.0", "1..0"] {
            assert!(version(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn each_mod_has_its_own_version_on_the_workshop() {
        let mut identity = named("One");
        assert_eq!(identity.published(), None);
        identity.set_published(Some(Version::FIRST)).unwrap();
        identity.name = "Two".into();
        assert_eq!(identity.published(), None, "another name is another mod");
        identity.name = "One".into();
        let text = serde_json::to_string(&identity).unwrap();
        assert!(text.contains("\"1.0.0\""), "{text}");
        assert_eq!(serde_json::from_str::<Identity>(&text).unwrap().published(), Some(Version::FIRST));
        identity.set_published(None).unwrap();
        assert_eq!(identity, named("One"));
        let before: Identity = serde_json::from_str(r#"{"seed": 1, "name": "One"}"#).unwrap();
        assert_eq!(before.published(), None, "projects from before there was publishing");
    }

    #[test]
    fn a_copy_goes_on_as_the_mod_that_was_published_since() {
        let version = |text: &str| Some(text.parse().unwrap());
        let mut file = named("One");
        file.set_published(version("1.0.2")).unwrap();
        for (seed, own, both) in [(file.seed, "1.0.1", "1.0.2"), (1, "1.0.1", "1.0.2"), (1, "1.0.3", "1.0.3")] {
            let mut copy = Identity { seed, ..named("One") };
            copy.set_published(version(own)).unwrap();
            copy.go_on_from(file.clone());
            assert_eq!((copy.seed, copy.published()), (file.seed, version(both)));
        }
        let mut renamed = Identity { seed: 1, ..named("Two") };
        renamed.go_on_from(file.clone());
        assert_eq!((renamed.name.as_str(), renamed.seed, renamed.published()), ("Two", file.seed, None));
    }

    #[test]
    fn a_project_keeps_it() {
        let mut project = Cursor::new(Vec::new());
        let mut zip = ZipWriter::new(&mut project);
        zip.start_file("project.json", SimpleFileOptions::default()).unwrap();
        zip.write_all(b"{}").unwrap();
        zip.finish().unwrap();
        assert_eq!(Identity::read(Cursor::new(project.get_ref())).unwrap(), None);
        let identity = Identity::new("Côte d'Azur".into());
        identity.add_to(&mut project).unwrap();
        assert_eq!(Identity::read(Cursor::new(project.get_ref())).unwrap(), Some(identity));
        let mut text = String::new();
        ZipArchive::new(&mut project).unwrap().by_name("project.json").unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "{}", "the rest is as it was");
    }
}

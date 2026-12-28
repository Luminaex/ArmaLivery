//! What the game knows its files by: a number for each (`resourceDatabase.rdb`), which other files name with its path.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::reader::Reader;
use crate::text::parse;

const VERSION: u32 = 7;
/// Marks what has a file with settings (`.meta`) beside it.
const HAS_META: u8 = 2;
const FOLDER: u8 = 1;

/// The files of all addons.
pub struct Database {
    /// By path in lower case.
    files: HashMap<String, Known>,
    /// Where the file with each number is now.
    paths: HashMap<u64, String>,
}

struct Known {
    guid: u64,
    path: String,
    addon: usize,
}

/// A file as others name it, and where it is from.
#[derive(Debug, Clone, PartialEq)]
pub struct Resource {
    /// `{1234567890ABCDEF}Assets/Thing.xob`
    pub name: String,
    /// The number of its addon in the order in which they were read: 0 is `core`, 1 the game, and the rest are extras.
    pub addon: usize,
}

impl Database {
    pub(crate) fn read(addons: &[PathBuf]) -> Result<Self> {
        let mut database = Self { files: HashMap::new(), paths: HashMap::new() };
        for (addon, folder) in addons.iter().enumerate() {
            let path = folder.join("resourceDatabase.rdb");
            let data = fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
            for (path, guid) in list(&data).with_context(|| format!("could not read {}", path.display()))? {
                database.add(path, guid, addon);
            }
        }
        Ok(database)
    }

    fn add(&mut self, path: String, guid: u64, addon: usize) {
        self.paths.insert(guid, path.clone());
        // an addon that changes another's file has it under the same number
        self.files.entry(path.to_lowercase()).or_insert(Known { guid, path, addon });
    }

    /// Adds a file by the name in its settings (`.meta`), which is as others name it.
    pub(crate) fn add_named(&mut self, name: &str, addon: usize) -> Result<()> {
        let (guid, path) = split(name).with_context(|| format!("{name} is not a number with a path"))?;
        self.add(path.to_owned(), guid, addon);
        Ok(())
    }

    /// The path of what is named as in [`Resource::name`]. The number counts, as in the game: a file that was renamed is still
    /// named by its old path in others. What has no number that is known is where its path says.
    pub fn path_of<'a>(&'a self, name: &'a str) -> &'a str {
        match split(name) {
            Some((guid, path)) => self.paths.get(&guid).map_or(path, String::as_str),
            None => name,
        }
    }

    pub fn find(&self, path: &str) -> Result<Resource> {
        let known = self.files.get(&path.to_lowercase());
        let Known { guid, path, addon } = known.with_context(|| format!("the game's database has no file {path}"))?;
        Ok(Resource { name: format!("{{{guid:016X}}}{path}"), addon: *addon })
    }
}

/// Number and path of `{1234567890ABCDEF}Assets/Thing.xob`.
fn split(name: &str) -> Option<(u64, &str)> {
    let (guid, path) = name.strip_prefix('{')?.split_once('}')?;
    Some((u64::from_str_radix(guid, 16).ok()?, path)).filter(|(_, path)| !path.is_empty())
}

/// The number of an addon, from its project file.
pub(crate) fn addon_guid(folder: &Path) -> Result<String> {
    let read = || {
        let files = fs::read_dir(folder)?.map(|file| Ok(file?.path())).collect::<Result<Vec<_>>>()?;
        let project = files.iter().find(|path| path.extension().is_some_and(|ending| ending == "gproj"));
        let project = project.context("it has no .gproj file")?;
        let guid = parse(&fs::read_to_string(project)?)?.value("GUID").map(str::to_owned);
        guid.with_context(|| format!("{} has no GUID", project.display()))
    };
    read().with_context(|| format!("could not read the addon {}", folder.display()))
}

/// Path and number of all files that have one.
fn list(data: &[u8]) -> Result<Vec<(String, u64)>> {
    let mut reader = Reader::new(data, 0);
    let is_form = reader.bytes(4)? == b"FORM";
    reader.u32_big_endian()?;
    ensure!(is_form && reader.bytes(4)? == b"RDBC", "this is not a database of files");
    let version = reader.u32()?;
    ensure!(version == VERSION, "its format is {version}, not {VERSION}");
    reader.bytes(8)?; // the file's size, and nothing
    for _ in 0..reader.u32()? {
        text(&mut reader)?; // names of marks
    }
    let mut out = Vec::new();
    for _ in 0..reader.u32()? {
        let path = text(&mut reader)?;
        let kind = reader.u8()?;
        reader.bytes(5)?; // the marks
        let guid = reader.u64()?;
        if kind & HAS_META != 0 {
            reader.bytes(8)?; // when the settings were changed, and their size
        }
        if kind & FOLDER == 0 && guid != 0 {
            out.push((path, guid));
        }
    }
    ensure!(reader.is_at_end(), "it goes on after its end");
    Ok(out)
}

fn text(reader: &mut Reader) -> Result<String> {
    let length = reader.u32()? as usize;
    let bytes = reader.bytes(length)?.strip_suffix(&[0]).context("a text has no end")?;
    Ok(std::str::from_utf8(bytes)?.to_owned())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn text(text: &str) -> Vec<u8> {
        [&(text.len() as u32 + 1).to_le_bytes()[..], text.as_bytes(), &[0]].concat()
    }

    pub(crate) fn database(files: &[(&str, u8, u64)]) -> Vec<u8> {
        let mut body = [&VERSION.to_le_bytes()[..], &[0; 8], &1u32.to_le_bytes(), &text("mark")].concat();
        body.extend((files.len() as u32).to_le_bytes());
        for (path, kind, guid) in files {
            body.extend([&text(path)[..], &[*kind, 0, 1, 0, 0, 0], &guid.to_le_bytes()].concat());
            if kind & HAS_META != 0 {
                body.extend([9; 8]);
            }
        }
        [b"FORM\0\0\0\0RDBC", &body[..]].concat()
    }

    #[test]
    fn finds_files_by_path_with_the_addon_that_has_them_first() {
        let root = std::env::temp_dir().join(format!("enfusion-formats-database-{}", std::process::id()));
        let addons = ["data", "extra"].map(|name| root.join(name));
        let files = [("", 5, 0), ("addon.gproj", 4, 0), ("Prefabs", 5, 7), ("Prefabs/Car.et", 6, 0x259E_E7B7)];
        let extra = [("prefabs/car.et", 6, 0x259E_E7B7), ("Prefabs/Rally.et", 6, 3)];
        for (addon, files) in addons.iter().zip([&files[..], &extra]) {
            fs::create_dir_all(addon).unwrap();
            fs::write(addon.join("resourceDatabase.rdb"), database(files)).unwrap();
        }
        fs::write(addons[1].join("a.gproj"), "GameProject {\n ID \"a\"\n GUID \"00000000000000AB\"\n}").unwrap();
        let found = Database::read(&addons).unwrap();
        let car = Resource { name: "{00000000259EE7B7}Prefabs/Car.et".into(), addon: 0 };
        assert_eq!((found.find("prefabs/CAR.et").unwrap(), found.find("Prefabs/Rally.et").unwrap().addon), (car, 1));
        assert!(found.find("Prefabs").is_err() && found.find("addon.gproj").is_err());
        assert_eq!(addon_guid(&addons[1]).unwrap(), "00000000000000AB");
        assert!(addon_guid(&addons[0]).is_err());
        // renamed since others named it
        assert_eq!(found.path_of("{00000000259EE7B7}Prefabs/Old name.et"), "prefabs/car.et");
        assert_eq!(found.path_of("{00000000000000FF}Prefabs/Unknown.et"), "Prefabs/Unknown.et");
        assert_eq!(
            (found.path_of("Prefabs/Car.et"), found.path_of("{0000000000000003}")),
            ("Prefabs/Car.et", "{0000000000000003}")
        );
        fs::remove_dir_all(root).unwrap();
        let data = database(&files);
        assert!(list(&data[..data.len() - 1]).is_err() && list(&[&data[..], &[0]].concat()).is_err());
    }
}

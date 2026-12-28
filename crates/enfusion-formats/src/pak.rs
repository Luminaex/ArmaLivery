//! The game's archives (`.pak`), and the one tree of files that they make together.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};

use crate::database::{self, Database};
use crate::reader::Reader;
use crate::text::parse;

/// Every file of the game. Paths have forward slashes, and upper and lower case are the same.
pub struct GameFiles {
    /// By path in lower case.
    entries: HashMap<String, Entry>,
    addons: Vec<PathBuf>,
    database: Database,
}

#[derive(Debug, Clone)]
struct Entry {
    /// As the archive spells it.
    path: String,
    archive: Arc<PathBuf>,
    offset: u64,
    stored: usize,
    size: usize,
    is_packed: bool,
}

impl GameFiles {
    /// Reads the lists of all archives in the game's folder. Later addons replace files of earlier ones: `core` is the
    /// first, `data` the second.
    pub fn open(game: &Path) -> Result<Self> {
        let folder = game.join("addons");
        let mut addons = paths_in(&folder)?;
        addons.retain(|path| path.is_dir());
        addons.sort_by_key(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            let rank = ["core", "data"].iter().position(|first| *first == name).unwrap_or(2);
            (rank, name)
        });
        let mut entries = HashMap::new();
        for addon in &addons {
            let mut archives = paths_in(addon)?;
            archives.retain(|path| path.extension().is_some_and(|extension| extension == "pak"));
            archives.sort();
            for archive in archives {
                let found = list(&archive).with_context(|| format!("could not read {}", archive.display()))?;
                entries.extend(found.into_iter().map(|entry| (entry.path.to_lowercase(), entry)));
            }
        }
        ensure!(!entries.is_empty(), "there are no .pak archives in {}", folder.display());
        let database = Database::read(&addons)?;
        Ok(Self { entries, addons, database })
    }

    /// Adds the files of a mod that is not packed, over those of the game.
    pub fn add_folder(&mut self, folder: &Path) -> Result<()> {
        self.addons.push(folder.to_owned());
        let mut folders = vec![(folder.to_owned(), String::new())];
        while let Some((folder, before)) = folders.pop() {
            for file in paths_in(&folder)? {
                let path = format!("{before}{}", file.file_name().unwrap_or_default().to_string_lossy());
                if file.is_dir() {
                    folders.push((file, format!("{path}/")));
                    continue;
                }
                if path.ends_with(".meta") {
                    let settings =
                        parse(&fs::read_to_string(&file)?).with_context(|| format!("could not read {path}"))?;
                    let name = settings.value("Name").with_context(|| format!("{path} has no name"))?;
                    self.database.add_named(name, self.addons.len() - 1)?;
                }
                let size = fs::metadata(&file)?.len() as usize;
                let entry = Entry { path, archive: Arc::new(file), offset: 0, stored: size, size, is_packed: false };
                self.entries.insert(entry.path.to_lowercase(), entry);
            }
        }
        Ok(())
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let entry = self.entries.get(&path.to_lowercase()).with_context(|| format!("the game has no file {path}"))?;
        entry.read().with_context(|| format!("could not read {path} in {}", entry.archive.display()))
    }

    pub fn read_text(&self, path: &str) -> Result<String> {
        String::from_utf8(self.read(path)?).with_context(|| format!("{path} is not text"))
    }

    /// What the game knows its files by.
    pub fn database(&self) -> &Database {
        &self.database
    }

    /// The number that other addons know an addon by. `addon`: as in [`database::Resource`].
    pub fn addon_guid(&self, addon: usize) -> Result<String> {
        database::addon_guid(&self.addons[addon])
    }

    /// All paths, sorted.
    pub fn paths(&self) -> Vec<&str> {
        let mut paths: Vec<_> = self.entries.values().map(|entry| entry.path.as_str()).collect();
        paths.sort_unstable();
        paths
    }
}

impl Entry {
    fn read(&self) -> Result<Vec<u8>> {
        let mut file = File::open(&*self.archive)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut stored = vec![0; self.stored];
        file.read_exact(&mut stored)?;
        let data = if self.is_packed {
            let mut data = Vec::with_capacity(self.size);
            flate2::read::ZlibDecoder::new(&stored[..]).read_to_end(&mut data)?;
            data
        } else {
            stored
        };
        ensure!(data.len() == self.size, "it unpacks to {} bytes, {} were expected", data.len(), self.size);
        Ok(data)
    }
}

fn paths_in(folder: &Path) -> Result<Vec<PathBuf>> {
    let entries = fs::read_dir(folder).with_context(|| format!("could not open the folder {}", folder.display()))?;
    Ok(entries.map(|entry| entry.map(|entry| entry.path())).collect::<Result<_, _>>()?)
}

/// The files in one archive. Its content is almost 2 GB, so only the chunk with the list is read.
fn list(archive: &Path) -> Result<Vec<Entry>> {
    let mut file = File::open(archive)?;
    let size = file.metadata()?.len();
    let mut head = [0; 12];
    file.read_exact(&mut head)?;
    ensure!(head.starts_with(b"FORM") && head.ends_with(b"PAC1"), "this is not a PAC1 archive");
    let mut at = head.len() as u64;
    while at < size {
        let mut head = [0; 8];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut head)?;
        let length = Reader::new(&head, 4).u32_big_endian()?;
        at += head.len() as u64 + u64::from(length);
        ensure!(at <= size, "a chunk runs past the end");
        if head.starts_with(b"FILE") {
            let mut tree = vec![0; length as usize];
            file.read_exact(&mut tree)?;
            return parse_tree(&tree, &Arc::new(archive.to_path_buf()), size);
        }
    }
    bail!("there is no list of files in it")
}

fn parse_tree(tree: &[u8], archive: &Arc<PathBuf>, size: u64) -> Result<Vec<Entry>> {
    let mut reader = Reader::new(tree, 0);
    let mut out = Vec::new();
    // the folders that are open, each with the number of things still to come in it
    let mut open: Vec<(String, u32)> = Vec::new();
    loop {
        let kind = reader.u8()?;
        let length = reader.u8()?;
        let name = std::str::from_utf8(reader.bytes(length as usize)?)?;
        let parent = open.last().map_or("", |(path, _)| path);
        let path = if parent.is_empty() { name.to_owned() } else { format!("{parent}/{name}") };
        match kind {
            0 => open.push((path, reader.u32()?)),
            1 => {
                let (offset, stored, unpacked) = (reader.u32()?.into(), reader.u32()?, reader.u32()?);
                reader.bytes(6)?; // zeros
                let is_packed = match reader.u8()? {
                    0 => false,
                    1 => true,
                    other => bail!("{path} is packed in the unknown way {other}"),
                };
                reader.bytes(5)?; // the zlib level and the time
                ensure!(offset + u64::from(stored) <= size, "{path} runs past the end of the archive");
                let (stored, size) = (stored as usize, unpacked as usize);
                out.push(Entry { path, archive: archive.clone(), offset, stored, size, is_packed });
            }
            other => bail!("the list of files has an entry of the unknown kind {other}"),
        }
        while open.pop_if(|(_, left)| *left == 0).is_some() {}
        match open.last_mut() {
            Some((_, left)) => *left -= 1,
            None => break,
        }
    }
    ensure!(reader.is_at_end(), "the list of files goes on after its end");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::database::tests::database;

    fn folder(name: &str, children: u32) -> Vec<u8> {
        [&[0, name.len() as u8], name.as_bytes(), &children.to_le_bytes()].concat()
    }

    fn file(name: &str, offset: u32, stored: u32, size: u32, method: u8) -> Vec<u8> {
        let numbers = [offset, stored, size].map(u32::to_le_bytes).concat();
        [&[1, name.len() as u8], name.as_bytes(), &numbers, &[0; 6], &[method, 6], &[0; 4]].concat()
    }

    fn chunk(tag: &[u8], content: &[u8]) -> Vec<u8> {
        [tag, &(content.len() as u32).to_be_bytes(), content].concat()
    }

    #[test]
    fn reads_stored_and_packed_files_and_later_addons_win() {
        let game = std::env::temp_dir().join(format!("enfusion-formats-pak-{}", std::process::id()));
        let mut packer = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
        packer.write_all(&[7; 1000]).unwrap();
        let packed = packer.finish().unwrap();
        // the data chunk's content starts at 20
        let archive = |plain: &[u8]| {
            let tree = [
                folder("", 2),
                folder("Empty", 0),
                folder("A", 2),
                file("Plain.txt", 20, plain.len() as u32, plain.len() as u32, 0),
                folder("B", 1),
                file("packed", 20 + plain.len() as u32, packed.len() as u32, 1000, 1),
            ];
            let body = [chunk(b"DATA", &[plain, &packed].concat()), chunk(b"FILE", &tree.concat())].concat();
            [b"FORM\0\0\0\0PAC1", &body[..]].concat()
        };
        for (addon, content) in [("data", "data"), ("core", "core"), ("alpha", "alpha")] {
            fs::create_dir_all(game.join("addons").join(addon)).unwrap();
            fs::write(game.join("addons").join(addon).join("data.pak"), archive(content.as_bytes())).unwrap();
            fs::write(game.join("addons").join(addon).join("resourceDatabase.rdb"), database(&[])).unwrap();
        }
        let mut files = GameFiles::open(&game).unwrap();
        fs::remove_dir_all(game.join("addons").join("core")).unwrap();
        assert_eq!(files.paths(), ["A/B/packed", "A/Plain.txt"]);
        assert_eq!(files.read_text("a/plain.TXT").unwrap(), "alpha");
        assert_eq!(files.read("A/B/packed").unwrap(), [7; 1000]);
        assert!(files.read("A/missing").is_err());
        let addon = game.join("mod");
        fs::create_dir_all(addon.join("a")).unwrap();
        fs::write(addon.join("a").join("plain.txt"), "mine").unwrap();
        fs::write(
            addon.join("a").join("plain.txt.meta"),
            "MetaFileClass {\n Name \"{00000000000000AB}A/Plain.txt\"\n}",
        )
        .unwrap();
        files.add_folder(&addon).unwrap();
        assert_eq!((files.read_text("A/Plain.txt").unwrap().as_str(), files.paths().len()), ("mine", 3));
        assert_eq!(files.database().path_of("{00000000000000AB}A/Before.txt"), "A/Plain.txt");
        fs::remove_dir_all(game).unwrap();
    }
}

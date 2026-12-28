//! Every file in the official PBOs, by game path (lower case, backslashes, no leading backslash).

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use a3_formats::pbo;
use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::local_files;

/// The base game and Bohemia's own DLC, in load order. Creator DLC (`.ebo`) is encrypted; Argo is another game.
const OFFICIAL_FOLDERS: [&str; 12] =
    ["", "Expansion", "Heli", "Jets", "Tank", "Orange", "Enoch", "Contact", "Kart", "Mark", "AoW", "Tacops"];

pub struct GameFiles {
    /// With their sizes when the index was made.
    pbos: Vec<(PathBuf, u64)>,
    files: HashMap<String, Location>,
    /// Game paths of every `config.bin`, in load order.
    pub configs: Vec<String>,
    pub stringtables: Vec<String>,
}

#[derive(Clone, Copy)]
struct Location {
    pbo: usize,
    offset: u64,
    size: u32,
    compressed: bool,
}

/// The header of one PBO, kept between runs for as long as the PBO does not change.
#[derive(Serialize, Deserialize)]
struct IndexedPbo {
    path: PathBuf,
    size: u64,
    modified: u64,
    prefix: String,
    /// Name, offset, size, compressed.
    entries: Vec<(String, u64, u32, bool)>,
}

impl GameFiles {
    /// `index`: the file with what was found the last time.
    pub fn index(arma: &Path, index: &Path) -> Result<Self> {
        // an index written by another version, or none, only means that every header is read again
        let known: Vec<IndexedPbo> =
            fs::read(index).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        let mut known: HashMap<PathBuf, IndexedPbo> = known.into_iter().map(|pbo| (pbo.path.clone(), pbo)).collect();

        let found = list_pbos(arma)?;
        let mut changed = known.len() != found.len();
        let mut slots = Vec::new();
        for (path, size, modified) in found {
            let same = known.remove(&path).filter(|k| k.size == size && k.modified == modified);
            changed |= same.is_none();
            slots.push((path, size, modified, same));
        }
        let pbos = slots
            .into_par_iter()
            .map(|(path, size, modified, same)| match same {
                Some(pbo) => Ok(pbo),
                None => read_pbo(path, size, modified),
            })
            .collect::<Result<Vec<_>>>()?;
        if changed {
            local_files::write(index, &serde_json::to_vec(&pbos)?)?;
        }
        Ok(Self::from_index(pbos))
    }

    fn from_index(index: Vec<IndexedPbo>) -> Self {
        let mut out = Self { pbos: Vec::new(), files: HashMap::new(), configs: Vec::new(), stringtables: Vec::new() };
        for (pbo, indexed) in index.into_iter().enumerate() {
            let is_language = file_name(&indexed.path).starts_with("language_");
            for (name, offset, size, compressed) in indexed.entries {
                let path = if indexed.prefix.is_empty() { name } else { format!("{}\\{name}", indexed.prefix) };
                if path.ends_with("config.bin") {
                    out.configs.push(path.clone());
                }
                if is_language && path.ends_with("stringtable.xml") {
                    out.stringtables.push(path.clone());
                }
                out.files.insert(path, Location { pbo, offset, size, compressed });
            }
            out.pbos.push((indexed.path, indexed.size));
        }
        out
    }

    /// As if the game had none.
    #[cfg(test)]
    pub fn none() -> Self {
        Self::from_index(Vec::new())
    }

    /// The path as this index knows it, for a config value that may leave out the extension.
    pub fn find(&self, path: &str, extension: &str) -> Option<String> {
        let path = normalise(path);
        if self.files.contains_key(&path) {
            return Some(path);
        }
        Some(path + extension).filter(|path| self.files.contains_key(path))
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        self.read_start(path, usize::MAX)
    }

    /// The first `limit` bytes of a file.
    pub fn read_start(&self, path: &str, limit: usize) -> Result<Vec<u8>> {
        let location =
            self.files.get(&normalise(path)).with_context(|| format!("{path} is not in the game's files"))?;
        let (pbo, size) = &self.pbos[location.pbo];
        if location.compressed {
            bail!("{path} is stored compressed in {}, which is not supported", pbo.display());
        }
        let wanted = limit.min(location.size as usize);
        let read = || -> Result<_> {
            let mut file = File::open(pbo)?;
            let is_same = file.metadata()?.len() == *size;
            ensure!(is_same, "the game was updated in the meantime; start ArmaLivery again");
            // before the buffer is made: a damaged header can ask for gigabytes
            ensure!(location.offset + wanted as u64 <= file.metadata()?.len(), "the archive is cut short");
            let mut bytes = vec![0; wanted];
            file.seek(SeekFrom::Start(location.offset))?;
            file.read_exact(&mut bytes)?;
            Ok(bytes)
        };
        read().with_context(|| format!("could not read {path} from {}", pbo.display()))
    }
}

pub fn normalise(path: &str) -> String {
    path.trim().trim_matches('\\').to_lowercase().replace('/', "\\")
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Path, size and modification time of every official PBO, in load order.
fn list_pbos(arma: &Path) -> Result<Vec<(PathBuf, u64, u64)>> {
    let mut out = Vec::new();
    for dlc in OFFICIAL_FOLDERS {
        let folder = arma.join(dlc).join("Addons");
        if !folder.is_dir() {
            continue; // a DLC that is not installed
        }
        let mut pbos = Vec::new();
        for item in fs::read_dir(&folder).with_context(|| format!("could not list {}", folder.display()))? {
            let item = item?;
            let path = item.path();
            if !file_name(&path).ends_with(".pbo") {
                continue;
            }
            let meta = item.metadata().with_context(|| format!("could not look at {}", path.display()))?;
            let modified = meta.modified()?.duration_since(UNIX_EPOCH)?.as_secs();
            pbos.push((path, meta.len(), modified));
        }
        pbos.sort_by_key(|(path, ..)| file_name(path));
        out.extend(pbos);
    }
    Ok(out)
}

fn read_pbo(path: PathBuf, size: u64, modified: u64) -> Result<IndexedPbo> {
    let context = || format!("could not read {}", path.display());
    let file = File::open(&path).with_context(context)?;
    let header = pbo::read_header(&mut BufReader::with_capacity(1 << 16, file)).with_context(context)?;
    let prefix = header.prefix.unwrap_or_else(|| file_name(&path).trim_end_matches(".pbo").to_owned());
    let entries = header.entries.into_iter().map(|e| (e.name.to_lowercase(), e.offset, e.size, e.compressed)).collect();
    Ok(IndexedPbo { prefix: normalise(&prefix), path, size, modified, entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_files_by_game_path_and_reads_them() {
        let folder = std::env::temp_dir().join(format!("armalivery_test_{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.pbo");
        fs::write(&path, b"....hello").unwrap();
        let files = GameFiles::from_index(vec![IndexedPbo {
            path,
            size: 9,
            modified: 0,
            prefix: r"a3\thing_f".into(),
            entries: vec![
                ("body.p3d".into(), 4, 5, false),
                ("config.bin".into(), 0, 4, false),
                ("z.txt".into(), 0, 4, true),
                ("cut.txt".into(), 4, u32::MAX, false),
            ],
        }]);
        assert_eq!(files.configs, [r"a3\thing_f\config.bin"]);
        assert_eq!(files.find(r"\A3\Thing_F\Body", ".p3d").as_deref(), Some(r"a3\thing_f\body.p3d"));
        assert_eq!(files.find(r"\A3\Thing_F\other", ".p3d"), None);
        assert_eq!(files.read(r"\A3\Thing_F\Body.p3d").unwrap(), b"hello");
        assert_eq!(files.read_start(r"a3\thing_f\body.p3d", 2).unwrap(), b"he");
        assert!(files.read(r"a3\thing_f\z.txt").unwrap_err().to_string().contains("compressed"));
        assert!(format!("{:#}", files.read(r"a3\thing_f\cut.txt").unwrap_err()).contains("cut short"));
        assert!(files.read("nothing").is_err());
        fs::write(folder.join("a.pbo"), b"....hello, after an update").unwrap();
        assert!(format!("{:#}", files.read(r"a3\thing_f\body.p3d").unwrap_err()).contains("updated"));
        fs::remove_dir_all(&folder).unwrap();
    }
}

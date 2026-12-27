//! Writing files so that a crash or a full disk never leaves half of one, nor harms the one that was there.

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The file that takes the content until it is complete. A crash can leave it behind.
pub fn part_of(path: &Path) -> PathBuf {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    part.into()
}

/// `fill` writes the content to a file beside `path`, which takes its place once it is complete and on disk.
pub fn write(path: &Path, fill: impl FnOnce(&mut BufWriter<File>) -> Result<()>) -> Result<()> {
    let part = part_of(path);
    let write_part = || -> Result<()> {
        let mut file = BufWriter::new(File::create(&part)?);
        fill(&mut file)?;
        file.into_inner()?.sync_all()?;
        fs::rename(&part, path)?;
        Ok(())
    };
    let written = write_part();
    if written.is_err() {
        let _ = fs::remove_file(&part); // it may not even exist; what went wrong before is what matters
    }
    written.with_context(|| format!("could not write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use anyhow::bail;

    use super::*;

    #[test]
    fn a_failed_write_leaves_the_old_file_alone() {
        let folder = std::env::temp_dir().join(format!("armalivery_whole_file_{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.txt");
        write(&path, |file| Ok(file.write_all(b"old")?)).unwrap();
        let failed = write(&path, |file| {
            file.write_all(b"half of the new")?;
            bail!("the disk is full")
        });
        assert!(format!("{:#}", failed.unwrap_err()).contains("the disk is full"));
        assert_eq!(fs::read(&path).unwrap(), b"old");
        write(&path, |file| Ok(file.write_all(b"new")?)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        fs::remove_dir_all(&folder).unwrap();
    }
}

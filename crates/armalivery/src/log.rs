//! A small file with what was done and what went wrong since the program was started, for problem reports.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use paint_core::Document;

use crate::app::Panels;
use crate::canvas::{Kind, Tool};

pub const FILE: &str = "log.txt";
/// That of the time before.
pub const BEFORE: &str = "log_before.txt";
/// Bytes. Beyond that the older half goes.
const LARGEST: u64 = 128 << 10;
/// Starts the line that a crash leaves.
const CRASH: &str = "CRASH ";

pub struct Log {
    /// `None` when there is none, which was reported at the start.
    file: Option<File>,
    start: Instant,
}

impl Log {
    /// Begins a new one; the last one is kept beside it. Also returns whether that ended with a crash.
    pub fn start(folder: &Path) -> (Self, Result<bool>) {
        let start = Instant::now();
        match open(folder) {
            Ok((file, has_crashed)) => (Self { file: Some(file), start }, Ok(has_crashed)),
            Err(error) => (Self { file: None, start }, Err(error.context("there is no log for problem reports"))),
        }
    }

    pub fn write(&self, text: &str) {
        let Some(file) = &self.file else { return };
        let seconds = self.start.elapsed().as_secs();
        let time = format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
        // painting goes on without a log: a full disk is what autosave complains about
        let _ = add(file, &format!("{time}  {}\n", text.replace('\n', "\n         ")));
    }
}

fn open(folder: &Path) -> Result<(File, bool)> {
    fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
    let (path, before) = (folder.join(FILE), folder.join(BEFORE));
    let mut has_crashed = false;
    if path.exists() {
        let text = fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
        has_crashed = String::from_utf8_lossy(&text).lines().any(|line| line.starts_with(CRASH));
        fs::rename(&path, &before).with_context(|| format!("could not move {}", path.display()))?;
    }
    let file = OpenOptions::new().read(true).write(true).create_new(true).open(&path);
    Ok((file.with_context(|| format!("could not create {}", path.display()))?, has_crashed))
}

fn add(mut file: &File, line: &str) -> std::io::Result<()> {
    if file.metadata()?.len() > LARGEST {
        let mut text = Vec::new();
        file.rewind()?;
        file.read_to_end(&mut text)?;
        let half = &text[text.len() / 2..];
        let from = half.iter().position(|byte| *byte == b'\n').map_or(0, |end| end + 1);
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(b"(what was here before is left out)\n")?;
        file.write_all(&half[from..])?;
    }
    file.seek(SeekFrom::End(0))?; // a crash may have written there too
    file.write_all(line.as_bytes())
}

/// What was in the log's last lines.
pub struct Seen {
    error: Option<String>,
    tool: Kind,
    document: Option<(String, u64)>,
}

impl Default for Seen {
    fn default() -> Self {
        Self { error: None, tool: Tool::default().kind, document: None }
    }
}

impl Seen {
    /// Another document is shown from now on, which is no change to one.
    pub fn forget_document(&mut self) {
        self.document = None;
    }
}

impl Panels {
    /// Writes down what is new since the last frame. Names of layers are the user's own business.
    pub fn keep_log(&mut self) {
        let error = self.error.clone().or_else(|| self.autosave_problem().cloned());
        let Self { log, seen, tool, open, .. } = self;
        if seen.error != error {
            seen.error = error;
            if let Some(error) = &seen.error {
                log.write(&format!("ERROR {error}"));
            }
        }
        if seen.tool != tool.kind {
            seen.tool = tool.kind;
            log.write(&format!("Tool: {:?}", tool.kind));
        }
        let document = open.as_ref().map(|open| (&open.vehicle.class, &open.canvas.document));
        let is_same = |(class, document): &(&String, &Document)| {
            seen.document.as_ref().is_some_and(|(seen, version)| seen == *class && *version == document.version())
        };
        if let Some((class, document)) = document.filter(|now| !is_same(now)) {
            let (version, layers) = (document.version(), document.layers());
            if seen.document.as_ref().is_some_and(|(seen, _)| seen == class) {
                log.write(&format!("Change {version}, on layer {} of {}", document.active() + 1, layers.len()));
            }
            seen.document = Some((class.clone(), version));
        }
    }
}

/// For the panic hook, which has no [`Log`].
pub fn write_crash(folder: &Path, text: &str) -> std::io::Result<()> {
    let mut file = OpenOptions::new().append(true).create(true).open(folder.join(FILE))?;
    writeln!(file, "{CRASH}{text}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_stays_small_and_the_last_one_is_kept() {
        let folder = std::env::temp_dir().join(format!("armalivery_log_{}", std::process::id()));
        let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
        let (log, has_crashed) = Log::start(&folder);
        assert!(!has_crashed.unwrap());
        log.write("one\ntwo");
        assert_eq!(read(FILE), "0:00:00  one\n         two\n");
        for number in 0..12_000 {
            log.write(&format!("something that happens often, number {number}"));
        }
        let text = read(FILE);
        assert!(text.len() as u64 <= LARGEST + 100 && text.ends_with("number 11999\n"));
        assert!(text.starts_with("(what was here before is left out)\n0:"));

        write_crash(&folder, "the brush broke").unwrap();
        log.write("after it"); // from another thread
        let text = read(FILE);
        assert!(text.contains("\nCRASH the brush broke\n") && text.ends_with("  after it\n"));
        let (log, has_crashed) = Log::start(&folder);
        assert!(has_crashed.unwrap() && read(BEFORE).contains("the brush broke") && read(FILE).is_empty());
        drop(log);
        assert!(!Log::start(&folder).1.unwrap(), "it is only told once");
        fs::remove_dir_all(&folder).unwrap();
    }
}

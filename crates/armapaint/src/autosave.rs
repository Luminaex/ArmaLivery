//! Keeps painting that is not saved safe from a crash: a copy in a folder of ArmaPaint's own, never in the user's file.
//!
//! An autosave is a project file with a small file beside it that says what it is a copy of. That file stays locked as
//! long as the document is open, so another ArmaPaint can tell an autosave in use from one that was left behind.

use std::fs::{self, File, TryLockError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow};
use eframe::egui;
use paint_core::{Document, project};
use serde::{Deserialize, Serialize};

use crate::tasks::{Job, PROJECT_ENDING};
use crate::whole_file;

/// Between the end of one autosave and the start of the next.
const PAUSE: Duration = Duration::from_secs(20);
/// The pause is at least this many times as long as the last autosave took, so that huge projects do not keep the disk
/// busy all the time.
const REST: u32 = 5;
const ABOUT_ENDING: &str = "json";

/// What an autosave is a copy of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct About {
    pub class: String,
    /// The vehicle's name as people know it.
    pub name: String,
    /// The user's own file, if there is one.
    pub project: Option<PathBuf>,
}

/// The autosave of one open document.
pub struct Autosave {
    folder: PathBuf,
    /// `None` while there is nothing to keep.
    files: Option<Files>,
    writing: Option<Writing>,
    /// The version of the document that the file holds.
    written: Option<u64>,
    not_before: Instant,
    /// Why the last attempt failed.
    pub problem: Option<String>,
}

struct Files {
    /// Locked.
    about: File,
    about_path: PathBuf,
}

struct Writing {
    job: Job<()>,
    version: u64,
    since: Instant,
}

/// An autosave whose ArmaPaint is gone.
#[derive(Debug, Clone, PartialEq)]
pub struct Orphan {
    about_path: PathBuf,
    pub about: About,
    pub written: SystemTime,
}

impl Autosave {
    pub fn new(folder: &Path) -> Self {
        Self {
            folder: folder.to_owned(),
            files: None,
            writing: None,
            written: None,
            not_before: Instant::now(),
            problem: None,
        }
    }

    /// Goes on with an autosave that was left behind; it holds what the document is now.
    pub fn adopt(orphan: &Orphan, document: &Document) -> Result<Self> {
        let folder = orphan.about_path.parent().context("the autosave is in no folder")?;
        let files = Files { about: lock(&orphan.about_path)?, about_path: orphan.about_path.clone() };
        Ok(Self { files: Some(files), written: Some(document.version()), ..Self::new(folder) })
    }

    /// To be called often. Writes on another thread when there is something new and the last time is long enough ago, and
    /// deletes the files once the document is saved.
    pub fn keep(&mut self, ctx: &egui::Context, document: &Document, about: impl FnOnce() -> About) {
        if let Some(writing) = &self.writing {
            let Some(result) = writing.job.finished() else { return }; // it asks for a repaint when it is done
            self.written = result.is_ok().then_some(writing.version);
            self.problem = result.err().map(|error| format!("{error:#}"));
            self.not_before = Instant::now() + PAUSE.max(writing.since.elapsed() * REST);
            self.writing = None;
        }
        if !document.has_unsaved_changes() {
            self.written = None;
            self.problem = self.files.take().and_then(|files| files.delete().err()).map(|error| format!("{error:#}"));
            return;
        }
        if !document.is_settled() || self.written == Some(document.version()) {
            return;
        }
        let wait = self.not_before.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        let about = about();
        let files = match self.files.take().map_or_else(|| Files::create(&self.folder, &about), Ok) {
            Ok(files) => self.files.insert(files),
            Err(error) => {
                self.problem = Some(format!("{error:#}"));
                self.not_before = Instant::now() + PAUSE;
                ctx.request_repaint_after(PAUSE);
                return;
            }
        };
        let (path, copy) = (project_beside(&files.about_path), document.clone());
        let work = move || whole_file::write(&path, |file| project::save(&copy, &about.class, file));
        let version = document.version();
        self.writing = Some(Writing { job: Job::start(ctx, work), version, since: Instant::now() });
    }

    /// For when the user has decided that the document can go, or has saved it. Waits for an autosave that is being
    /// written: it would come back otherwise.
    pub fn discard(self) -> Result<()> {
        if let Some(writing) = self.writing {
            let _ = writing.job.wait(); // whether it worked no longer matters
        }
        self.files.map_or(Ok(()), Files::delete)
    }
}

impl Files {
    fn create(folder: &Path, about: &About) -> Result<Self> {
        fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_millis();
        let name = format!("{}_{now}_{}.{ABOUT_ENDING}", about.class, std::process::id());
        let about_path = folder.join(name);
        whole_file::write(&about_path, |file| Ok(file.write_all(&serde_json::to_vec_pretty(about)?)?))?;
        Ok(Self { about: lock(&about_path)?, about_path })
    }

    fn delete(self) -> Result<()> {
        drop(self.about);
        delete(&self.about_path)
    }
}

impl Orphan {
    /// Every autosave in the folder that no running ArmaPaint uses, newest first, and what could not be read.
    pub fn find(folder: &Path) -> Result<(Vec<Self>, Vec<anyhow::Error>)> {
        if !folder.exists() {
            return Ok((Vec::new(), Vec::new()));
        }
        let (mut found, mut problems) = (Vec::new(), Vec::new());
        for file in fs::read_dir(folder).with_context(|| format!("could not read {}", folder.display()))? {
            let path = file?.path();
            // without a project the crash came before anything was written
            if path.extension().is_some_and(|ending| ending == ABOUT_ENDING) && project_beside(&path).exists() {
                match Self::read(&path).with_context(|| format!("could not read {}", path.display())) {
                    Ok(orphan) => found.extend(orphan),
                    Err(error) => problems.push(error),
                }
            }
        }
        found.sort_by_key(|orphan| std::cmp::Reverse(orphan.written));
        Ok((found, problems))
    }

    /// `None`: it is in use.
    fn read(about_path: &Path) -> Result<Option<Self>> {
        let mut file = File::open(about_path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        let mut text = Vec::new();
        file.read_to_end(&mut text)?;
        let written = fs::metadata(project_beside(about_path))?.modified()?;
        Ok(Some(Self { about_path: about_path.to_owned(), about: serde_json::from_slice(&text)?, written }))
    }

    pub fn project(&self) -> PathBuf {
        project_beside(&self.about_path)
    }

    /// The user's own file was saved after this.
    pub fn is_older_than_project(&self) -> bool {
        let saved = self.about.project.as_ref().and_then(|path| fs::metadata(path).ok()?.modified().ok());
        saved.is_some_and(|saved| saved > self.written)
    }

    pub fn delete(&self) -> Result<()> {
        drop(lock(&self.about_path)?);
        delete(&self.about_path)
    }
}

fn project_beside(about_path: &Path) -> PathBuf {
    about_path.with_extension(PROJECT_ENDING)
}

fn lock(about_path: &Path) -> Result<File> {
    let file = File::open(about_path).with_context(|| format!("could not open {}", about_path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(anyhow!("another ArmaPaint has opened this autosave")),
        Err(TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("could not lock {}", about_path.display()))
        }
    }
}

/// The project goes first: what is left when this fails half way is not offered again.
fn delete(about_path: &Path) -> Result<()> {
    let project = project_beside(about_path);
    for path in [whole_file::part_of(&project), project, about_path.to_owned()] {
        if path.exists() {
            fs::remove_file(&path).with_context(|| format!("could not delete {}", path.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use paint_core::project::Project;
    use paint_core::{Fill, Reach, Slot, Surface, fill};

    use super::*;

    const SIZE: [u32; 2] = [256, 256];

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("armapaint_autosave_{name}_{}", std::process::id()));
            assert!(!folder.exists());
            Self(folder)
        }

        fn orphans(&self) -> Vec<Orphan> {
            let (found, problems) = Orphan::find(&self.0).unwrap();
            assert!(problems.is_empty(), "{problems:?}");
            found
        }

        fn files(&self) -> usize {
            fs::read_dir(&self.0).unwrap().count()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0); // a test may have failed before it was made
        }
    }

    fn slots() -> Vec<Slot> {
        vec![Slot::new("camo1".into(), SIZE, vec![[90; 4]; 256 * 256]).unwrap()]
    }

    fn paint(document: &mut Document, red: u8) {
        let colour = Fill { colour: [red, 0, 0], opacity: 1.0, reach: Reach::Island };
        assert!(fill(document, &Surface::flat(&[SIZE]), &[0], [9, 9], |_| true, colour));
    }

    fn about() -> About {
        About { class: "C_Test_F".into(), name: "Test".into(), project: Some("C:/liveries/mine.armapaint".into()) }
    }

    /// Lets an autosave that has begun finish, as the window does with every frame.
    fn keep(autosave: &mut Autosave, document: &Document) {
        let ctx = egui::Context::default();
        autosave.keep(&ctx, document, about);
        while autosave.writing.is_some() {
            std::thread::sleep(Duration::from_millis(1));
            autosave.keep(&ctx, document, about);
        }
        assert_eq!(autosave.problem, None);
    }

    fn look(orphan: &Orphan) -> Vec<paint_core::Pixel> {
        Project::open(File::open(orphan.project()).unwrap()).unwrap().into_document(slots()).unwrap().flatten(0)
    }

    #[test]
    fn a_crash_leaves_an_autosave_that_can_be_adopted() {
        let folder = Folder::new("crash");
        let mut document = Document::new(slots());
        let mut autosave = Autosave::new(&folder.0);
        keep(&mut autosave, &document);
        assert!(!folder.0.exists(), "nothing to keep yet");
        paint(&mut document, 1);
        keep(&mut autosave, &document);
        assert!(folder.orphans().is_empty(), "it is in use");

        drop(autosave); // what the end of a process does to the lock
        let [orphan] = &folder.orphans()[..] else { panic!("not one autosave") };
        assert_eq!((orphan.about.clone(), orphan.is_older_than_project()), (about(), false));
        assert!(look(orphan) == document.flatten(0));

        let mut document = Document::new(slots());
        document.mark_unsaved();
        let mut autosave = Autosave::adopt(orphan, &document).unwrap();
        assert!(folder.orphans().is_empty() && Autosave::adopt(orphan, &document).is_err() && orphan.delete().is_err());
        paint(&mut document, 2);
        keep(&mut autosave, &document);
        assert_eq!(folder.files(), 2, "the same files go on being used");
        drop(autosave);
        let [orphan] = &folder.orphans()[..] else { panic!("not one autosave") };
        assert_eq!(look(orphan)[0], [2, 0, 0, 255]);
        orphan.delete().unwrap();
        assert_eq!(folder.files(), 0);
    }

    #[test]
    fn saving_takes_the_autosave_away_and_so_does_giving_up() {
        let folder = Folder::new("saved");
        let mut document = Document::new(slots());
        let mut autosave = Autosave::new(&folder.0);
        paint(&mut document, 1);
        keep(&mut autosave, &document);
        assert_eq!(folder.files(), 2);
        document.mark_saved(document.version());
        keep(&mut autosave, &document);
        assert_eq!(folder.files(), 0);

        // given up while it is being written
        paint(&mut document, 2);
        autosave.not_before = Instant::now();
        autosave.keep(&egui::Context::default(), &document, about);
        assert!(autosave.writing.is_some());
        autosave.discard().unwrap();
        assert_eq!(folder.files(), 0);
    }

    #[test]
    fn autosaves_keep_their_distance_and_wait_for_the_end_of_an_action() {
        let folder = Folder::new("pause");
        let ctx = egui::Context::default();
        let mut document = Document::new(slots());
        let mut autosave = Autosave::new(&folder.0);
        document.change_layer(0, |layer| layer.opacity = 0.5);
        autosave.keep(&ctx, &document, about);
        assert!(autosave.writing.is_none(), "still being dragged");
        document.commit();
        keep(&mut autosave, &document);
        assert_eq!(autosave.written, Some(document.version()));
        paint(&mut document, 1);
        autosave.keep(&ctx, &document, about);
        assert!(autosave.writing.is_none() && autosave.not_before > Instant::now());
        autosave.not_before = Instant::now();
        keep(&mut autosave, &document);
        assert_eq!(autosave.written, Some(document.version()));
    }

    #[test]
    fn a_failed_autosave_says_so_and_tries_again() {
        let folder = Folder::new("failed");
        fs::write(&folder.0, "in the way").unwrap();
        let mut document = Document::new(slots());
        paint(&mut document, 1);
        let mut autosave = Autosave::new(&folder.0);
        autosave.keep(&egui::Context::default(), &document, about);
        assert!(autosave.problem.is_some() && autosave.not_before > Instant::now());
        fs::remove_file(&folder.0).unwrap();
        autosave.not_before = Instant::now();
        keep(&mut autosave, &document);
        assert_eq!(folder.files(), 2);
    }

    #[test]
    fn a_damaged_autosave_does_not_hide_the_others() {
        let folder = Folder::new("damaged");
        let mut document = Document::new(slots());
        paint(&mut document, 1);
        let mut autosave = Autosave::new(&folder.0);
        keep(&mut autosave, &document);
        drop(autosave);
        fs::write(folder.0.join("broken.json"), "{").unwrap();
        fs::write(folder.0.join("broken.armapaint"), "").unwrap();
        let (found, problems) = Orphan::find(&folder.0).unwrap();
        assert_eq!((found.len(), problems.len()), (1, 1));
        assert!(format!("{:#}", problems[0]).contains("broken.json"));
    }
}

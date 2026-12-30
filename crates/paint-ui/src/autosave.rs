//! Keeps painting that is not saved safe from a crash: a copy in a folder of the program's own, never in the user's file.
//!
//! An autosave is a project file with a small file beside it that says what it is a copy of. That file stays locked as
//! long as the document is open, so a second window can tell an autosave in use from one that was left behind.

use std::fs::{self, File, TryLockError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow};
use eframe::egui::{self, Id, Modal};
use paint_core::Document;
use paint_core::project::{self, Format};
use serde::{Deserialize, Serialize};

use crate::job::Job;
use crate::whole_file;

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
    format: Format,
    folder: PathBuf,
    /// `None` while there is nothing to keep.
    files: Option<Files>,
    writing: Option<Writing>,
    /// The version of the document that the file holds.
    written: Option<u64>,
    /// When the last attempt ended, and how long the disk is to be left alone after it at least.
    ended: Option<(Instant, Duration)>,
    /// Why the last attempt failed.
    pub problem: Option<String>,
}

struct Files {
    project: PathBuf,
    /// Locked.
    about: File,
    about_path: PathBuf,
}

struct Writing {
    job: Job<()>,
    version: u64,
    since: Instant,
}

/// An autosave whose program is gone.
#[derive(Debug, Clone, PartialEq)]
pub struct Orphan {
    format: Format,
    about_path: PathBuf,
    pub about: About,
    pub written: SystemTime,
}

impl Autosave {
    pub fn new(format: Format, folder: &Path) -> Self {
        Self {
            format,
            folder: folder.to_owned(),
            files: None,
            writing: None,
            written: None,
            ended: None,
            problem: None,
        }
    }

    /// Goes on with an autosave that was left behind; it holds what the document is now.
    pub fn adopt(orphan: &Orphan, document: &Document) -> Result<Self> {
        let folder = orphan.about_path.parent().context("the autosave is in no folder")?;
        let files = Files {
            about: lock(&orphan.about_path, orphan.format)?,
            about_path: orphan.about_path.clone(),
            project: orphan.project(),
        };
        Ok(Self { files: Some(files), written: Some(document.version()), ..Self::new(orphan.format, folder) })
    }

    /// To be called often. Writes on another thread when there is something new and the last time is `pause` ago, and
    /// deletes the files once the document is saved.
    pub fn keep(&mut self, ctx: &egui::Context, document: &Document, pause: Duration, about: impl FnOnce() -> About) {
        if let Some(writing) = &self.writing {
            let Some(result) = writing.job.finished() else { return }; // it asks for a repaint when it is done
            self.written = result.is_ok().then_some(writing.version);
            self.problem = result.err().map(|error| format!("{error:#}"));
            self.ended = Some((Instant::now(), writing.since.elapsed() * REST));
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
        let wait = self.ended.map_or(Duration::ZERO, |(at, rest)| pause.max(rest).saturating_sub(at.elapsed()));
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        let about = about();
        let files = match self.files.take().map_or_else(|| Files::create(self.format, &self.folder, &about), Ok) {
            Ok(files) => self.files.insert(files),
            Err(error) => {
                self.problem = Some(format!("{error:#}"));
                self.ended = Some((Instant::now(), Duration::ZERO));
                ctx.request_repaint_after(pause);
                return;
            }
        };
        let (path, copy, format) = (files.project.clone(), document.clone(), self.format);
        let work = move || whole_file::write(&path, |file| project::save(format, &copy, &about.class, file));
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
    fn create(format: Format, folder: &Path, about: &About) -> Result<Self> {
        fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_millis();
        // it can be a path, which would make the name too long
        const LONGEST: usize = 60;
        let class = about.class.replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', "-");
        let class = &class[class.len().saturating_sub(LONGEST)..];
        // several documents can begin at the same moment
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("{class}_{now}_{}_{count}.{ABOUT_ENDING}", std::process::id());
        let about_path = folder.join(name);
        whole_file::write(&about_path, |file| Ok(file.write_all(&serde_json::to_vec_pretty(about)?)?))?;
        Ok(Self { about: lock(&about_path, format)?, project: about_path.with_extension(format.ending), about_path })
    }

    fn delete(self) -> Result<()> {
        drop(self.about);
        delete(&self.about_path, &self.project)
    }
}

impl Orphan {
    /// Every autosave in the folder that no running program uses, newest first, and what could not be read.
    pub fn find(format: Format, folder: &Path) -> Result<(Vec<Self>, Vec<anyhow::Error>)> {
        if !folder.exists() {
            return Ok((Vec::new(), Vec::new()));
        }
        let (mut found, mut problems) = (Vec::new(), Vec::new());
        for file in fs::read_dir(folder).with_context(|| format!("could not read {}", folder.display()))? {
            let path = file?.path();
            // without a project the crash came before anything was written
            if path.extension().is_some_and(|ending| ending == ABOUT_ENDING)
                && path.with_extension(format.ending).exists()
            {
                match Self::read(format, &path).with_context(|| format!("could not read {}", path.display())) {
                    Ok(orphan) => found.extend(orphan),
                    Err(error) => problems.push(error),
                }
            }
        }
        found.sort_by_key(|orphan| std::cmp::Reverse(orphan.written));
        Ok((found, problems))
    }

    /// `None`: it is in use.
    fn read(format: Format, about_path: &Path) -> Result<Option<Self>> {
        let mut file = File::open(about_path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        let mut text = Vec::new();
        file.read_to_end(&mut text)?;
        let written = fs::metadata(about_path.with_extension(format.ending))?.modified()?;
        Ok(Some(Self { format, about_path: about_path.to_owned(), about: serde_json::from_slice(&text)?, written }))
    }

    pub fn project(&self) -> PathBuf {
        self.about_path.with_extension(self.format.ending)
    }

    /// The user's own file was saved after this.
    pub fn is_older_than_project(&self) -> bool {
        let saved = self.about.project.as_ref().and_then(|path| fs::metadata(path).ok()?.modified().ok());
        saved.is_some_and(|saved| saved > self.written)
    }

    pub fn delete(&self) -> Result<()> {
        drop(lock(&self.about_path, self.format)?);
        delete(&self.about_path, &self.project())
    }
}

fn lock(about_path: &Path, format: Format) -> Result<File> {
    let file = File::open(about_path).with_context(|| format!("could not open {}", about_path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(anyhow!("another {} has opened this autosave", format.program)),
        Err(TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("could not lock {}", about_path.display()))
        }
    }
}

/// The project goes first: what is left when this fails half way is not offered again.
fn delete(about_path: &Path, project: &Path) -> Result<()> {
    for path in [whole_file::part_of(project), project.to_owned(), about_path.to_owned()] {
        if path.exists() {
            fs::remove_file(&path).with_context(|| format!("could not delete {}", path.display()))?;
        }
    }
    Ok(())
}

/// The window that offers what a crash left behind.
pub struct Recovery {
    pub orphans: Vec<Orphan>,
    /// The number of the one that a click has asked to delete.
    deleting: Option<usize>,
}

pub enum RecoveryAnswer {
    Recover(Orphan),
    /// Whatever is left is offered again the next time.
    Later,
    Report,
    /// One could not be deleted.
    Failed(anyhow::Error),
}

impl Recovery {
    pub fn new(orphans: Vec<Orphan>) -> Self {
        Self { orphans, deleting: None }
    }

    /// `None`: it stays open. `report`: what the button for a problem report says about it, if there is one.
    pub fn show(&mut self, ctx: &egui::Context, program: &str, report: Option<&str>) -> Option<RecoveryAnswer> {
        let (mut recover, mut delete, mut later, mut wants_report) = (None, None, false, false);
        let shown = Modal::new(Id::unique("recovery")).show(ctx, |ui| {
            ui.set_max_width(640.0);
            ui.heading("Recover unsaved painting?");
            ui.label(format!("{program} did not close properly last time. It had saved a copy of:"));
            for (index, orphan) in self.orphans.iter().enumerate() {
                ui.separator();
                let About { class, name, project } = &orphan.about;
                ui.strong(format!("{name} ({class}), {}", ago(orphan.written)));
                ui.small(match project {
                    Some(path) => path.display().to_string(),
                    None => "never saved as a project".into(),
                });
                if orphan.is_older_than_project() {
                    ui.small("The project was saved after this copy, so it probably holds the same or more.");
                }
                ui.horizontal(|ui| {
                    if ui.button("Recover").clicked() {
                        recover = Some(index);
                    }
                    if self.deleting == Some(index) {
                        if ui.button("Delete for good").clicked() {
                            delete = Some(index);
                        }
                    } else if ui.button("Delete...").clicked() {
                        self.deleting = Some(index);
                    }
                });
            }
            ui.separator();
            ui.label(format!("Whatever you leave here is offered again the next time {program} starts."));
            ui.horizontal(|ui| {
                later = ui.button("Later").clicked();
                if let Some(hint) = report {
                    wants_report = ui.button("Report a problem...").on_hover_text(hint).clicked();
                }
            });
        });
        if wants_report {
            return Some(RecoveryAnswer::Report);
        }
        if let Some(index) = recover {
            return Some(RecoveryAnswer::Recover(self.orphans.swap_remove(index)));
        }
        if let Some(index) = delete {
            self.deleting = None;
            if let Err(error) = self.orphans.remove(index).delete() {
                return Some(RecoveryAnswer::Failed(error));
            }
        }
        (later || shown.should_close() || self.orphans.is_empty()).then_some(RecoveryAnswer::Later)
    }
}

/// A clock that was set back since then counts as no time at all.
fn ago(time: SystemTime) -> String {
    let minutes = time.elapsed().unwrap_or_default().as_secs() / 60;
    let count = |number: u64, unit| format!("{number} {unit}{} ago", if number == 1 { "" } else { "s" });
    match minutes {
        0 => "less than a minute ago".into(),
        1..60 => count(minutes, "minute"),
        60..1440 => count(minutes / 60, "hour"),
        _ => count(minutes / 1440, "day"),
    }
}

#[cfg(test)]
mod tests {
    use paint_core::project::Project;
    use paint_core::{Fill, Reach, Slot, Surface, fill};

    use super::*;

    const PAUSE: Duration = Duration::from_secs(20);

    const FORMAT: Format = Format { program: "Test", former: None, ending: "test" };
    const SIZE: [u32; 2] = [256, 256];

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("paint_ui_autosave_{name}_{}", std::process::id()));
            assert!(!folder.exists());
            Self(folder)
        }

        fn orphans(&self) -> Vec<Orphan> {
            let (found, problems) = Orphan::find(FORMAT, &self.0).unwrap();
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
        About { class: "Folder/Test.x".into(), name: "Test".into(), project: Some("C:/liveries/mine.test".into()) }
    }

    /// Lets an autosave that has begun finish, as the window does with every frame.
    fn keep(autosave: &mut Autosave, document: &Document) {
        let ctx = egui::Context::default();
        autosave.keep(&ctx, document, PAUSE, about);
        while autosave.writing.is_some() {
            std::thread::sleep(Duration::from_millis(1));
            autosave.keep(&ctx, document, PAUSE, about);
        }
        assert_eq!(autosave.problem, None);
    }

    fn look(orphan: &Orphan) -> Vec<paint_core::Pixel> {
        Project::open(FORMAT, File::open(orphan.project()).unwrap()).unwrap().into_document(slots()).unwrap().flatten(0)
    }

    #[test]
    fn several_open_documents_have_an_autosave_each() {
        let folder = Folder::new("several");
        let mut documents = [1, 2, 3].map(|red| {
            let mut document = Document::new(slots());
            paint(&mut document, red);
            (document, Autosave::new(FORMAT, &folder.0))
        });
        let ctx = egui::Context::default();
        documents.iter_mut().for_each(|(document, autosave)| autosave.keep(&ctx, document, PAUSE, about));
        documents.iter_mut().for_each(|(document, autosave)| keep(autosave, document));
        assert_eq!(folder.files(), 6);
        let looks = documents.map(|(document, _)| document.flatten(0));
        let orphans = folder.orphans();
        assert!(looks.iter().all(|wanted| orphans.iter().any(|orphan| look(orphan) == *wanted)));
    }

    #[test]
    fn a_crash_leaves_an_autosave_that_can_be_adopted() {
        let folder = Folder::new("crash");
        let mut document = Document::new(slots());
        let mut autosave = Autosave::new(FORMAT, &folder.0);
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
        let mut autosave = Autosave::new(FORMAT, &folder.0);
        paint(&mut document, 1);
        keep(&mut autosave, &document);
        assert_eq!(folder.files(), 2);
        document.mark_saved(document.version());
        keep(&mut autosave, &document);
        assert_eq!(folder.files(), 0);

        // given up while it is being written
        paint(&mut document, 2);
        autosave.ended = None;
        autosave.keep(&egui::Context::default(), &document, PAUSE, about);
        assert!(autosave.writing.is_some());
        autosave.discard().unwrap();
        assert_eq!(folder.files(), 0);
    }

    #[test]
    fn autosaves_keep_their_distance_and_wait_for_the_end_of_an_action() {
        let folder = Folder::new("pause");
        let ctx = egui::Context::default();
        let mut document = Document::new(slots());
        let mut autosave = Autosave::new(FORMAT, &folder.0);
        document.change_layer(0, |layer| layer.opacity = 0.5);
        autosave.keep(&ctx, &document, PAUSE, about);
        assert!(autosave.writing.is_none(), "still being dragged");
        document.commit();
        keep(&mut autosave, &document);
        assert_eq!(autosave.written, Some(document.version()));
        paint(&mut document, 1);
        autosave.keep(&ctx, &document, PAUSE, about);
        assert!(autosave.writing.is_none() && autosave.ended.is_some());
        autosave.ended = None;
        keep(&mut autosave, &document);
        assert_eq!(autosave.written, Some(document.version()));
    }

    #[test]
    fn a_failed_autosave_says_so_and_tries_again() {
        let folder = Folder::new("failed");
        fs::write(&folder.0, "in the way").unwrap();
        let mut document = Document::new(slots());
        paint(&mut document, 1);
        let mut autosave = Autosave::new(FORMAT, &folder.0);
        autosave.keep(&egui::Context::default(), &document, PAUSE, about);
        assert!(autosave.problem.is_some() && autosave.ended.is_some());
        fs::remove_file(&folder.0).unwrap();
        autosave.ended = None;
        keep(&mut autosave, &document);
        assert_eq!(folder.files(), 2);
    }

    #[test]
    fn a_damaged_autosave_does_not_hide_the_others() {
        let folder = Folder::new("damaged");
        let mut document = Document::new(slots());
        paint(&mut document, 1);
        let mut autosave = Autosave::new(FORMAT, &folder.0);
        keep(&mut autosave, &document);
        drop(autosave);
        fs::write(folder.0.join("broken.json"), "{").unwrap();
        fs::write(folder.0.join("broken.test"), "").unwrap();
        let (found, problems) = Orphan::find(FORMAT, &folder.0).unwrap();
        assert_eq!((found.len(), problems.len()), (1, 1));
        assert!(format!("{:#}", problems[0]).contains("broken.json"));
    }

    #[test]
    fn times_are_told_in_words() {
        let told = |seconds| ago(SystemTime::now() - Duration::from_secs(seconds));
        assert_eq!([told(5), told(61), told(7300)], ["less than a minute ago", "1 minute ago", "2 hours ago"]);
        assert_eq!(told(3 * 86_400 + 5), "3 days ago");
    }
}

//! Opening, saving and exporting: work on another thread behind a waiting window, and the questions that come before
//! anything that would lose painting.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::SystemTime;

use anyhow::{Context, Result};
use eframe::egui::{self, Id, Modal};
use paint_core::Document;
use paint_core::project::{self, Project};

use crate::app::{OpenVehicle, Panels};
use crate::autosave::{About, Autosave, Orphan};
use crate::catalogue::{Catalogue, Subject};
use crate::export::Export;
use crate::gpu::Gpu;
use crate::turntable::Turntable;
use crate::vehicle::Vehicle;
use crate::whole_file;

pub const PROJECT_ENDING: &str = "armapaint";

/// Work on another thread. The window is repainted when it is done.
pub struct Job<T>(Receiver<Result<T>>);

impl<T: Send + 'static> Job<T> {
    pub fn start(ctx: &egui::Context, work: impl FnOnce() -> Result<T> + Send + 'static) -> Self {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // the receiver is gone when the window was closed: then nobody wants the result
            let _ = sender.send(work());
            ctx.request_repaint();
        });
        Self(receiver)
    }

    /// The result, once.
    pub fn finished(&self) -> Option<Result<T>> {
        match self.0.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!("the work stopped unexpectedly (a bug)"))),
        }
    }

    /// Blocks until it is done.
    pub fn wait(self) -> Result<T> {
        self.0.recv().context("the work stopped unexpectedly (a bug)")?
    }
}

/// Work that everything else waits for, so that nothing can be painted that it would miss or throw away.
pub struct Busy {
    what: String,
    job: Job<Done>,
    /// What the user wanted when this was only the step before it.
    then: Option<Next>,
    /// How much is done, for work that can tell.
    percent: Option<Arc<AtomicU32>>,
}

enum Done {
    Opened(Box<OpenVehicle>),
    Saved { path: PathBuf, version: u64 },
    Exported(Export),
    MadeGif,
}

/// What gives up the open document.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    OpenClass(String),
    OpenProject(PathBuf),
    Recover(Orphan),
    PickArmaFolder,
    Quit,
}

pub enum Dialog {
    /// The document has changes that are not saved.
    Unsaved(Next),
    /// Some of the files exist already.
    Overwrite(Export, Vec<String>),
    Exported(Export),
    /// Autosaves that a crash left behind. The number is the one that a click has asked to delete.
    Recover(Vec<Orphan>, Option<usize>),
}

fn open(catalogue: &Catalogue, gpu: &Arc<Gpu>, autosaves: &Path, wanted: &Next) -> Result<OpenVehicle> {
    let read = |path: &Path| -> Result<_> {
        let project = Project::open(BufReader::new(File::open(path)?))?;
        let (vehicle, slots) = Vehicle::open(catalogue, gpu, project.class())?;
        Ok((vehicle, project.into_document(slots)?))
    };
    match wanted {
        Next::OpenClass(class) => {
            let (vehicle, slots) = Vehicle::open(catalogue, gpu, class)?;
            Ok(OpenVehicle::new(gpu, vehicle, Document::new(slots), Autosave::new(autosaves)))
        }
        Next::OpenProject(path) => {
            let (vehicle, document) = read(path)?;
            let mut opened = OpenVehicle::new(gpu, vehicle, document, Autosave::new(autosaves));
            opened.project = Some(path.clone());
            Ok(opened)
        }
        Next::Recover(orphan) => {
            let (vehicle, mut document) = read(&orphan.project())?;
            document.mark_unsaved();
            let autosave = Autosave::adopt(orphan, &document)?;
            let mut opened = OpenVehicle::new(gpu, vehicle, document, autosave);
            opened.recovered_from = orphan.about.project.clone();
            Ok(opened)
        }
        Next::PickArmaFolder | Next::Quit => unreachable!("these open nothing"),
    }
}

impl Panels {
    /// Does what the user asked for, after asking about unsaved changes.
    pub fn request(&mut self, ctx: &egui::Context, next: Next) {
        self.error = None;
        if self.has_unsaved_changes() {
            self.dialog = Some(Dialog::Unsaved(next));
        } else {
            self.perform(ctx, next);
        }
    }

    /// Changes include a stroke that is still being painted.
    fn has_unsaved_changes(&mut self) -> bool {
        self.open.as_mut().is_some_and(|open| {
            open.canvas.settle();
            open.canvas.document.has_unsaved_changes()
        })
    }

    fn perform(&mut self, ctx: &egui::Context, next: Next) {
        let what = match &next {
            Next::OpenClass(class) => class.clone(),
            Next::OpenProject(path) => path.display().to_string(),
            Next::Recover(orphan) => format!("the autosave of {}", orphan.about.name),
            Next::PickArmaFolder => {
                self.pick_arma_folder = true;
                return;
            }
            Next::Quit => {
                self.may_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
        };
        let (catalogue, gpu, autosaves) = (self.catalogue.clone(), self.gpu.clone(), self.autosaves.clone());
        self.start(ctx, format!("Opening {what}"), None, move || {
            Ok(Done::Opened(Box::new(open(&catalogue, &gpu, &autosaves, &next)?)))
        });
    }

    /// Asks about autosaves that a crash left behind.
    pub fn offer_recovery(&mut self) {
        match Orphan::find(&self.autosaves) {
            Ok((orphans, problems)) => {
                self.error = problems.first().map(|problem| format!("{problem:#}"));
                self.dialog = (!orphans.is_empty()).then_some(Dialog::Recover(orphans, None));
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    /// Lets go of the open document, once it is saved or the user does not want it.
    pub fn give_up_document(&mut self) {
        if let Some(open) = self.open.take()
            && let Err(error) = open.autosave.discard()
        {
            self.error = Some(format!("{error:#}"));
        }
    }

    /// Called as the program ends. Unsaved changes that nobody was asked about keep their autosave.
    pub fn leave(&mut self) {
        if self.may_close || !self.has_unsaved_changes() {
            self.give_up_document();
        }
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        what: String,
        then: Option<Next>,
        work: impl FnOnce() -> Result<Done> + Send + 'static,
    ) {
        self.error = None;
        self.busy = Some(Busy { what, job: Job::start(ctx, work), then, percent: None });
    }

    pub fn is_blocked(&self) -> bool {
        self.busy.is_some() || self.dialog.is_some()
    }

    /// Called when the window is about to close; keeps it open while there is something to lose.
    pub fn closing(&mut self, ctx: &egui::Context) {
        if self.may_close {
            return;
        }
        if let Some(busy) = &mut self.busy {
            busy.then = Some(Next::Quit);
        } else if self.has_unsaved_changes() {
            self.dialog = Some(Dialog::Unsaved(Next::Quit));
        } else {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        // the question must be seen
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    pub fn finish_work(&mut self, ctx: &egui::Context) {
        let Some(result) = self.busy.as_ref().and_then(|busy| busy.job.finished()) else { return };
        let Some(Busy { what, then, .. }) = self.busy.take() else { return };
        match result {
            Ok(Done::Opened(opened)) => {
                self.display.switched_off_slots.clear();
                self.display.parts = opened.vehicle.mesh.rig.start();
                self.give_up_document();
                let subject = opened.vehicle.category.subject();
                if subject == Subject::Backpack {
                    self.backpack.choose(&opened.vehicle.class);
                }
                self.subject = subject;
                self.open = Some(*opened);
            }
            Ok(Done::Saved { path, version }) => {
                if let Some(open) = &mut self.open {
                    open.canvas.document.mark_saved(version);
                    open.project = Some(path);
                    open.recovered_from = None;
                }
            }
            Ok(Done::Exported(export)) => self.dialog = Some(Dialog::Exported(export)),
            Ok(Done::MadeGif) => {}
            // what was to follow does not: after a failed save the changes are still only here
            Err(error) => {
                self.error = Some(format!("{what} failed: {error:#}"));
                return;
            }
        }
        if let Some(next) = then {
            self.request(ctx, next);
        }
    }

    pub fn choose_project(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new().add_filter("ArmaPaint project", &[PROJECT_ENDING]).pick_file();
        if let Some(path) = picked {
            self.request(ctx, Next::OpenProject(path));
        }
    }

    /// `anew`: ask for the file even when the project has one. `then`: what to go on with once it is saved.
    pub fn save(&mut self, ctx: &egui::Context, anew: bool, then: Option<Next>) {
        let Some(open) = &self.open else { return };
        let path = match open.project.clone().filter(|_| !anew) {
            Some(path) => Some(path),
            None => {
                let dialog = rfd::FileDialog::new().add_filter("ArmaPaint project", &[PROJECT_ENDING]);
                // what comes from an autosave does not go over the user's file unless the user says so here
                let before = open.recovered_from.as_ref().and_then(|path| Some((path.parent()?, path.file_name()?)));
                let dialog = match before {
                    Some((folder, name)) => dialog.set_directory(folder).set_file_name(name.to_string_lossy()),
                    None => dialog.set_file_name(format!("{}.{PROJECT_ENDING}", open.vehicle.class)),
                };
                dialog.save_file()
            }
        };
        if let Some(path) = path {
            self.save_to(ctx, path, then);
        }
    }

    pub fn save_to(&mut self, ctx: &egui::Context, path: PathBuf, then: Option<Next>) {
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        let (document, class) = (open.canvas.document.clone(), open.vehicle.class.clone());
        self.start(ctx, format!("Saving {}", path.display()), then, move || {
            whole_file::write(&path, |file| project::save(&document, &class, file))?;
            Ok(Done::Saved { path, version: document.version() })
        });
    }

    pub fn choose_export(&mut self, ctx: &egui::Context) {
        if let Some(folder) = rfd::FileDialog::new().set_title("Export the painted textures to...").pick_folder() {
            self.export_to(ctx, &folder);
        }
    }

    pub fn export_to(&mut self, ctx: &egui::Context, folder: &Path) {
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        let export = Export::plan(folder.to_owned(), &open.vehicle.class, open.vehicle.category, &open.canvas.document);
        let existing = export.existing();
        if export.is_empty() {
            self.error = Some("No layer that is shown has any paint, so there is nothing to export".into());
        } else if existing.is_empty() {
            self.export(ctx, export);
        } else {
            self.dialog = Some(Dialog::Overwrite(export, existing));
        }
    }

    fn export(&mut self, ctx: &egui::Context, export: Export) {
        let Some(open) = &self.open else { return };
        let document = open.canvas.document.clone();
        self.start(ctx, format!("Exporting to {}", export.folder.display()), None, move || {
            export.run(&document).with_context(|| format!("{} is not complete", export.folder.display()))?;
            Ok(Done::Exported(export))
        });
    }

    pub fn choose_gif(&mut self, ctx: &egui::Context) {
        let Some(open) = &self.open else { return };
        let dialog = rfd::FileDialog::new().add_filter("GIF", &["gif"]);
        if let Some(path) = dialog.set_file_name(format!("{}.gif", open.vehicle.class)).save_file() {
            self.gif_to(ctx, path);
        }
    }

    pub fn gif_to(&mut self, ctx: &egui::Context, path: PathBuf) {
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        open.canvas.upload(&self.gpu, &open.vehicle);
        let turntable = Turntable {
            gpu: self.gpu.clone(),
            vehicle: open.vehicle.clone(),
            worn: self.backpack.worn(&open.vehicle).cloned(),
            display: self.display.clone(),
            camera: open.model_view.camera,
        };
        let percent = Arc::new(AtomicU32::new(0));
        let done = percent.clone();
        self.start(ctx, format!("Making {}", path.display()), None, move || {
            turntable.save(&path, &done)?;
            Ok(Done::MadeGif)
        });
        if let Some(busy) = &mut self.busy {
            busy.percent = Some(percent);
        }
    }

    /// The waiting window, or a dialog and what follows from its answer.
    pub fn show_dialogs(&mut self, ctx: &egui::Context) {
        if let Some(busy) = &self.busy {
            Modal::new(Id::unique("busy")).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner(); // also keeps the window looking for the result, should the work panic
                    ui.label(format!("{}...", busy.what));
                });
                if let Some(percent) = &busy.percent {
                    ui.add(egui::ProgressBar::new(percent.load(Ordering::Relaxed) as f32 / 100.0).show_percentage());
                }
            });
            return;
        }
        let Some(dialog) = self.dialog.take() else { return };
        let dialog = match dialog {
            Dialog::Recover(orphans, deleting) => return self.show_recovery(ctx, orphans, deleting),
            dialog => dialog,
        };
        let mut answer = None;
        let shown = Modal::new(Id::unique("dialog")).show(ctx, |ui| {
            ui.set_max_width(640.0);
            match &dialog {
                Dialog::Unsaved(_) => {
                    let name = self.open.as_ref().map(|open| open.vehicle.name.as_str()).unwrap_or_default();
                    ui.heading("Save your painting?");
                    ui.label(format!("The changes to {name} are not saved."));
                }
                Dialog::Overwrite(export, existing) => {
                    ui.heading("Replace these files?");
                    ui.label(format!("They are in {} already:", export.folder.display()));
                    existing.iter().for_each(|file| drop(ui.monospace(file)));
                }
                Dialog::Exported(export) => {
                    ui.heading("Exported");
                    ui.label(format!("To {}:", export.folder.display()));
                    export.files().iter().for_each(|file| drop(ui.monospace(file)));
                    ui.add_space(8.0);
                    ui.label(export.instructions());
                    ui.add(egui::Label::new(egui::RichText::new(export.snippet()).monospace()).extend());
                }
                Dialog::Recover(..) => unreachable!("it has a window of its own"),
            }
            ui.add_space(8.0);
            let labels: &[&str] = match &dialog {
                Dialog::Unsaved(_) => &["Save", "Don't save", "Cancel"],
                Dialog::Overwrite(..) => &["Replace", "Cancel"],
                Dialog::Exported(_) => &["Copy the code", "Close"],
                Dialog::Recover(..) => unreachable!("it has a window of its own"),
            };
            ui.horizontal(|ui| answer = labels.iter().copied().find(|label| ui.button(*label).clicked()));
        });
        if answer.is_none() && shown.should_close() {
            return;
        }
        match (dialog, answer) {
            (Dialog::Unsaved(next), Some("Save")) => self.save(ctx, false, Some(next)),
            (Dialog::Unsaved(next), Some("Don't save")) => self.perform(ctx, next),
            (Dialog::Overwrite(export, _), Some("Replace")) => self.export(ctx, export),
            (Dialog::Exported(export), Some("Copy the code")) => {
                ctx.copy_text(export.snippet());
                self.dialog = Some(Dialog::Exported(export));
            }
            (dialog, None) => self.dialog = Some(dialog),
            (_, Some(_)) => {}
        }
    }

    fn show_recovery(&mut self, ctx: &egui::Context, mut orphans: Vec<Orphan>, mut deleting: Option<usize>) {
        let (mut recover, mut delete, mut later) = (None, None, false);
        let shown = Modal::new(Id::unique("recovery")).show(ctx, |ui| {
            ui.set_max_width(640.0);
            ui.heading("Recover unsaved painting?");
            ui.label("ArmaPaint did not close properly last time. It had saved a copy of:");
            for (index, orphan) in orphans.iter().enumerate() {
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
                    if deleting == Some(index) {
                        if ui.button("Delete for good").clicked() {
                            delete = Some(index);
                        }
                    } else if ui.button("Delete...").clicked() {
                        deleting = Some(index);
                    }
                });
            }
            ui.separator();
            ui.label("Whatever you leave here is offered again the next time ArmaPaint starts.");
            later = ui.button("Later").clicked();
        });
        if let Some(index) = recover {
            self.request(ctx, Next::Recover(orphans.swap_remove(index)));
            return;
        }
        if let Some(index) = delete {
            self.error = orphans.remove(index).delete().err().map(|error| format!("{error:#}"));
            deleting = None;
        }
        if !(later || shown.should_close() || orphans.is_empty()) {
            self.dialog = Some(Dialog::Recover(orphans, deleting));
        }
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
    use std::time::Duration;

    use super::*;

    #[test]
    fn times_are_told_in_words() {
        let told = |seconds| ago(SystemTime::now() - Duration::from_secs(seconds));
        assert_eq!([told(5), told(61), told(7300)], ["less than a minute ago", "1 minute ago", "2 hours ago"]);
        assert_eq!(told(3 * 86_400 + 5), "3 days ago");
    }
}

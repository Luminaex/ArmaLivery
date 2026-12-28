//! Opening and saving: work on another thread behind a waiting window, and the questions that come before anything that
//! would lose painting.

use std::fs::File;
use std::io::{BufReader, Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use eframe::egui::{self, Id, Modal};
use paint_core::Document;
use paint_core::project::{self, Format, Project};
use paint_ui::autosave::{Autosave, Orphan, Recovery, RecoveryAnswer};
use paint_ui::community::{Share, Sharing};
use paint_ui::gpu::Gpu;
use paint_ui::job::Job;
use paint_ui::open::Open;
use paint_ui::tool_options::read_picture;
use paint_ui::whole_file;

use crate::app::Workspace;
use crate::catalogue::Catalogue;
use crate::export::{self, Exported, Subject};
use crate::export_window::{self, ExportAnswer, ExportWindow, Target};
use crate::identity::{Identity, Version};
use crate::programs::{self, Programs, Progress};
use crate::publish_window::{self, PublishAnswer, PublishWindow};
use crate::vehicle::Vehicle;

pub const PROJECT: Format = Format { program: "ArmaLivery Reforger", former: None, ending: "reforgerlivery" };

/// Work that everything else waits for, so that nothing can be painted that it would miss or throw away.
pub struct Busy {
    what: String,
    job: Job<Done>,
    /// Of work with several steps, which the user can stop.
    progress: Option<Progress>,
    /// What the user wanted when this was only the step before it.
    then: Option<Next>,
}

pub enum Done {
    /// With the mod that its project was exported as before.
    Opened(Box<Open<Vehicle>>, Option<Identity>),
    Saved {
        path: PathBuf,
        version: u64,
        identity: Identity,
    },
    Exported(Exported),
    /// The game is starting.
    Tried,
    /// Workbench is starting with the mod.
    OpenedInWorkbench,
    Published(Version),
}

/// What comes after the open document is saved, most of which gives it up.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    /// The vehicle's prefab.
    OpenVehicle(String),
    OpenProject(PathBuf),
    Recover(Orphan),
    /// The folder in which the mod gets one of its own.
    Export(PathBuf),
    /// The same, then opens it in Workbench.
    OpenInWorkbench(PathBuf),
    /// The same, then puts it on the Workshop as a new version, with what changed.
    Publish(PathBuf, Version, String),
    Quit,
}

pub enum Dialog {
    /// The document has changes that are not saved.
    Unsaved(Next),
    /// Autosaves that a crash left behind.
    Recover(Recovery),
    /// What was written to be shared.
    Share(Sharing),
    /// The chosen layer is the only one.
    DeleteLastLayer,
    Export(ExportWindow),
    Exported(Exported),
    /// How to find the vehicle in the game that is starting.
    Tried,
    Publish(PublishWindow),
    /// This version is on the Workshop now.
    Published(Version),
}

fn open(
    catalogue: &Catalogue,
    gpu: &Arc<Gpu>,
    autosaves: &Path,
    wanted: &Next,
) -> Result<(Open<Vehicle>, Option<Identity>)> {
    let vehicle = |path: &str, known: &[String]| {
        let entry = catalogue.find(path).with_context(|| format!("the game has no vehicle {path}"))?;
        Vehicle::open(&catalogue.files, gpu, entry, known)
    };
    let read = |path: &Path| -> Result<_> {
        let project = Project::open(PROJECT, BufReader::new(File::open(path)?))?;
        let known: Vec<_> = project.known_slots().into_iter().map(|(origin, _)| origin.key).collect();
        let (vehicle, slots) = vehicle(project.class(), &known)?;
        Ok((vehicle, project.into_document(slots)?))
    };
    match wanted {
        Next::OpenVehicle(path) => {
            let (vehicle, slots) = vehicle(path, &[])?;
            Ok((Open::new(gpu, vehicle, Document::new(slots), 0, Autosave::new(PROJECT, autosaves)), None))
        }
        Next::OpenProject(path) => {
            let (vehicle, document) = read(path)?;
            let mut opened = Open::new(gpu, vehicle, document, 0, Autosave::new(PROJECT, autosaves));
            opened.project = Some(path.clone());
            Ok((opened, identity_in(path)?))
        }
        Next::Recover(orphan) => {
            let (vehicle, mut document) = read(&orphan.project())?;
            document.mark_unsaved();
            let autosave = Autosave::adopt(orphan, &document)?;
            let mut opened = Open::new(gpu, vehicle, document, 0, autosave);
            opened.recovered_from = orphan.about.project.clone();
            // an autosave has only the painting
            let project = opened.recovered_from.as_ref().filter(|path| path.exists());
            let identity = project.map(|path| identity_in(path)).transpose()?.flatten();
            Ok((opened, identity))
        }
        Next::Export(_) | Next::OpenInWorkbench(_) | Next::Publish(..) | Next::Quit => {
            unreachable!("this opens nothing")
        }
    }
}

fn identity_in(project: &Path) -> Result<Option<Identity>> {
    Identity::read(BufReader::new(File::open(project)?))
        .with_context(|| format!("could not read {}", project.display()))
}

impl Workspace {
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
            Next::OpenVehicle(path) => path.clone(),
            Next::OpenProject(path) => path.display().to_string(),
            Next::Recover(orphan) => format!("the autosave of {}", orphan.about.name),
            Next::Export(addons) => return self.export(ctx, addons.clone()),
            Next::OpenInWorkbench(addons) => return self.open_in_workbench(ctx, addons.clone()),
            Next::Publish(addons, version, notes) => {
                return self.publish(ctx, addons.clone(), *version, notes.clone());
            }
            Next::Quit => {
                self.may_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
        };
        let (catalogue, gpu, autosaves) = (self.catalogue.clone(), self.gpu.clone(), self.places.autosaves());
        self.start(ctx, format!("Opening {what}"), None, move || {
            let (opened, identity) = open(&catalogue, &gpu, &autosaves, &next)?;
            Ok(Done::Opened(Box::new(opened), identity))
        });
    }

    /// Asks about autosaves that a crash left behind.
    pub fn offer_recovery(&mut self) {
        match Orphan::find(PROJECT, &self.places.autosaves()) {
            Ok((orphans, problems)) => {
                self.error = problems.first().map(|problem| format!("{problem:#}"));
                if !orphans.is_empty() {
                    self.dialog = Some(Dialog::Recover(Recovery::new(orphans)));
                }
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    /// Lets go of the open document, once it is saved or the user does not want it.
    fn give_up_document(&mut self) {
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
        self.busy = Some(Busy { what, job: Job::start(ctx, work), progress: None, then });
    }

    /// Starts work with several steps, which the waiting window shows and can stop.
    fn start_steps(
        &mut self,
        ctx: &egui::Context,
        what: String,
        work: impl FnOnce(&Progress) -> Result<Done> + Send + 'static,
    ) {
        let progress = Progress::default();
        let shown = progress.clone();
        self.start(ctx, what, None, move || work(&progress));
        if let Some(busy) = &mut self.busy {
            busy.progress = Some(shown);
        }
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
            Ok(Done::Opened(opened, identity)) => {
                self.display.switched_off_slots.clear();
                self.display.parts = opened.vehicle.start();
                self.display.model = opened.vehicle.path.clone();
                self.give_up_document();
                if let Some(path) = &opened.project {
                    self.remember_project(path);
                }
                self.identity =
                    identity.clone().unwrap_or_else(|| Identity::new(format!("{} livery", opened.vehicle.name)));
                // what a recovered document has of it is in the file that it does not go over by itself
                self.saved_identity = identity.filter(|_| opened.project.is_some());
                self.open = Some(*opened);
            }
            Ok(Done::Exported(exported)) => self.dialog = Some(Dialog::Exported(exported)),
            Ok(Done::Tried) => self.dialog = Some(Dialog::Tried),
            Ok(Done::OpenedInWorkbench) => self.offer_to_publish(),
            Ok(Done::Published(version)) => {
                self.change_notes.clear();
                self.dialog = Some(Dialog::Published(version));
                self.note_published(ctx, Some(version));
            }
            Ok(Done::Saved { path, version, identity }) => {
                self.remember_project(&path);
                self.saved_identity = Some(identity);
                if let Some(open) = &mut self.open {
                    open.canvas.document.mark_saved(version);
                    open.project = Some(path);
                    open.recovered_from = None;
                }
            }
            // what was to follow does not: after a failed save the changes are still only here
            Err(error) => {
                self.error = Some(format!("{what} failed: {error:#}"));
                self.recent_projects.retain(|path| path.exists()); // it may have been one that is gone
                return;
            }
        }
        if let Some(next) = then {
            self.request(ctx, next);
        }
    }

    pub fn choose_project(&mut self, ctx: &egui::Context) {
        let dialog = rfd::FileDialog::new().add_filter("ArmaLivery Reforger project", &[PROJECT.ending]);
        if let Some(path) = dialog.pick_file() {
            self.request(ctx, Next::OpenProject(path));
        }
    }

    /// `anew`: ask for the file even when the project has one. `then`: what to go on with once it is saved.
    pub fn save(&mut self, ctx: &egui::Context, anew: bool, then: Option<Next>) {
        let Some(open) = &self.open else { return };
        let path = match open.project.clone().filter(|_| !anew) {
            Some(path) => Some(path),
            None => {
                let dialog = rfd::FileDialog::new().add_filter("ArmaLivery Reforger project", &[PROJECT.ending]);
                // what comes from an autosave does not go over the user's file unless the user says so here
                let before = open.recovered_from.as_ref().and_then(|path| Some((path.parent()?, path.file_name()?)));
                let dialog = match before {
                    Some((folder, name)) => dialog.set_directory(folder).set_file_name(name.to_string_lossy()),
                    None => dialog.set_file_name(format!("{}.{}", open.vehicle.short(), PROJECT.ending)),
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
        let (document, prefab) = (open.canvas.document.clone(), open.vehicle.path.clone());
        let identity = self.identity.clone();
        self.start(ctx, format!("Saving {}", path.display()), then, move || {
            let mut file = Cursor::new(Vec::new());
            project::save(PROJECT, &document, &prefab, &mut file)?;
            identity.add_to(&mut file)?;
            whole_file::write(&path, |to| Ok(to.write_all(file.get_ref())?))?;
            Ok(Done::Saved { path, version: document.version(), identity })
        });
    }

    /// Writes the mod of what is painted now into a folder with mods.
    pub fn exporting(&mut self) -> Option<impl FnOnce(&Path) -> Result<Exported> + Send + 'static> {
        let open = self.open.as_mut()?;
        open.canvas.settle();
        let (document, catalogue, identity) =
            (open.canvas.document.clone(), self.catalogue.clone(), self.identity.clone());
        let mesh = &open.vehicle.mesh;
        let subject = Subject { prefab: open.vehicle.path.clone(), width: mesh.max.x - mesh.min.x };
        Some(move |addons: &Path| export::run(&catalogue.files, &subject, &document, &identity, addons))
    }

    /// The project has to know by then which mod it is.
    fn export(&mut self, ctx: &egui::Context, addons: PathBuf) {
        let Some(export) = self.exporting() else { return };
        let what = format!("Exporting {}", self.identity.name);
        self.start(ctx, what, None, move || Ok(Done::Exported(export(&addons)?)));
    }

    /// Saves the project first where its file does not say yet which mod it is.
    pub fn export_to(&mut self, ctx: &egui::Context, addons: PathBuf) {
        self.know_mod_then(ctx, Next::Export(addons));
    }

    fn know_mod_then(&mut self, ctx: &egui::Context, next: Next) {
        if self.saved_identity.as_ref() == Some(&self.identity) {
            self.perform(ctx, next);
        } else {
            self.save(ctx, false, Some(next));
        }
    }

    /// Starts the game with the mod, written to a folder of its own: neither the project nor an export changes.
    pub fn try_in_game(&mut self, ctx: &egui::Context) {
        if !self.is_painted() {
            return;
        }
        let Some(export) = self.exporting() else { return };
        let (folder, profile) = (self.places.trying(), self.places.game_profile());
        self.start_steps(ctx, format!("Trying {}", self.identity.name), move |progress| {
            let programs = Programs::find()?;
            let packed = pack_for_trying(&programs, export, &folder, progress)?;
            progress.go_on("Starting the game")?;
            programs.play(&packed.id, &folder.join("packed"), &profile, progress)?;
            Ok(Done::Tried)
        });
    }

    fn open_in_workbench(&mut self, ctx: &egui::Context, addons: PathBuf) {
        let Some(export) = self.exporting() else { return };
        self.start(ctx, format!("Opening {} in Workbench", self.identity.name), None, move || {
            let programs = Programs::find()?;
            programs::check_workbench_is_closed()?;
            programs.open(&export(&addons)?)?;
            Ok(Done::OpenedInWorkbench)
        });
    }

    fn publish(&mut self, ctx: &egui::Context, addons: PathBuf, version: Version, notes: String) {
        let Some(export) = self.exporting() else { return };
        let folder = self.places.publishing();
        let what = format!("Publishing {} {version}", self.identity.name);
        self.start_steps(ctx, what, move |progress| {
            let programs = Programs::find()?;
            programs::check_workbench_is_closed()?;
            progress.go_on("Writing the mod")?;
            let exported = export(&addons)?;
            progress.go_on("Sending it to the Workshop with Workbench")?;
            let published = programs.publish(&exported, version, &notes, &folder, progress);
            published.context("look in the Workshop whether the version is there before trying again")?;
            Ok(Done::Published(version))
        });
    }

    /// Keeps in the project's file which version is on the Workshop.
    fn note_published(&mut self, ctx: &egui::Context, version: Option<Version>) {
        match self.identity.set_published(version) {
            Ok(()) => self.save(ctx, false, None),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    pub fn offer_to_publish(&mut self) {
        if self.is_painted() {
            let target = Target::new(self.identity.clone(), self.places.addons.clone());
            self.dialog = Some(Dialog::Publish(PublishWindow::new(target, self.change_notes.clone())));
        }
    }

    /// Whether there is something to make a mod of. Says so if not.
    fn is_painted(&mut self) -> bool {
        let Some(open) = &mut self.open else { return false };
        open.canvas.settle();
        let document = &open.canvas.document;
        let is_painted = (0..document.slots().len()).any(|slot| document.is_painted(slot));
        self.error = (!is_painted).then(|| "Nothing is painted yet, so there is nothing to make a mod of".into());
        is_painted
    }

    /// Opens the window with what there is to choose.
    pub fn offer_export(&mut self) {
        if self.is_painted() {
            let target = Target::new(self.identity.clone(), self.places.addons.clone());
            self.dialog = Some(Dialog::Export(ExportWindow::new(target, self.saved_identity.clone())));
        }
    }

    /// Takes over what was chosen in a window.
    fn choose(&mut self, target: Target) -> PathBuf {
        self.identity = target.identity;
        self.places.addons.clone_from(&target.addons); // for the next time
        target.addons
    }

    fn answer_publishing(&mut self, ctx: &egui::Context, window: PublishWindow, answer: PublishAnswer) {
        self.change_notes = window.notes;
        let addons = self.choose(window.target);
        match answer {
            PublishAnswer::OpenInWorkbench => self.know_mod_then(ctx, Next::OpenInWorkbench(addons)),
            PublishAnswer::Note(version) => {
                self.note_published(ctx, version);
                self.offer_to_publish();
            }
            // what goes to the Workshop is always in the project's file too
            PublishAnswer::Update(version) => {
                let next = Next::Publish(addons, version, self.change_notes.clone());
                self.save(ctx, false, Some(next));
            }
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
                if let Some(progress) = &busy.progress {
                    ui.label(progress.step());
                    ui.add_space(8.0);
                    if ui.button("Stop").clicked() {
                        progress.stop();
                    }
                }
            });
            return;
        }
        match self.dialog.take() {
            Some(Dialog::Unsaved(next)) => {
                let name = self.open.as_ref().map(|open| open.vehicle.name.as_str()).unwrap_or_default();
                let text = format!("The changes to {name} are not saved.");
                match ask(ctx, "Save your painting?", &text, &["Save", "Don't save", "Cancel"]) {
                    Some("Save") => self.save(ctx, false, Some(next)),
                    Some("Don't save") => self.perform(ctx, next),
                    Some(_) => {}
                    None => self.dialog = Some(Dialog::Unsaved(next)),
                }
            }
            Some(Dialog::DeleteLastLayer) => {
                let text =
                    "Everything painted on it goes, and a new, empty layer takes its place. Undo brings it back.";
                match ask(ctx, "Delete the only layer?", text, &["Delete", "Cancel"]) {
                    Some("Delete") => self.editor().step(Document::delete_layer),
                    Some(_) => {}
                    None => self.dialog = Some(Dialog::DeleteLastLayer),
                }
            }
            Some(Dialog::Export(mut window)) => match window.show(ctx) {
                Some(ExportAnswer::Export) => {
                    let addons = self.choose(window.target);
                    self.export_to(ctx, addons);
                }
                Some(ExportAnswer::Cancel) => {}
                None => self.dialog = Some(Dialog::Export(window)),
            },
            Some(Dialog::Exported(exported)) => {
                if export_window::show_result(ctx, &exported, &mut self.error) {
                    self.dialog = Some(Dialog::Exported(exported));
                }
            }
            Some(Dialog::Tried) => {
                if publish_window::show_how_to_try(ctx, &self.identity.name) {
                    self.dialog = Some(Dialog::Tried);
                }
            }
            Some(Dialog::Publish(mut window)) => match window.show(ctx) {
                Some(Some(answer)) => self.answer_publishing(ctx, window, answer),
                Some(None) => self.change_notes = window.notes,
                None => self.dialog = Some(Dialog::Publish(window)),
            },
            Some(Dialog::Published(version)) => {
                let text = format!("Version {version} is on the Workshop. Players get it with their next update.");
                if ask(ctx, "Published", &text, &["Close"]).is_none() {
                    self.dialog = Some(Dialog::Published(version));
                }
            }
            Some(Dialog::Share(mut sharing)) => {
                if sharing.show(ctx, &mut self.error) {
                    self.dialog = Some(Dialog::Share(sharing));
                }
            }
            Some(Dialog::Recover(mut recovery)) => match recovery.show(ctx, PROJECT.program, None) {
                Some(RecoveryAnswer::Recover(orphan)) => self.request(ctx, Next::Recover(orphan)),
                Some(RecoveryAnswer::Failed(error)) => {
                    self.error = Some(format!("{error:#}"));
                    if !recovery.orphans.is_empty() {
                        self.dialog = Some(Dialog::Recover(recovery));
                    }
                }
                Some(RecoveryAnswer::Later) => {}
                Some(RecoveryAnswer::Report) => unreachable!("it was not offered"),
                None => self.dialog = Some(Dialog::Recover(recovery)),
            },
            None => {}
        }
    }

    /// Opens a project that was dropped onto the window, or takes a picture in hand.
    pub fn take_dropped(&mut self, ctx: &egui::Context) {
        let dropped: Vec<_> = ctx.input(|input| input.raw.dropped_files.iter().map(|f| f.path().to_owned()).collect());
        let path = match dropped.as_slice() {
            [] => return,
            [path] => path,
            _ => return self.error = Some("Drop one file at a time: a project or a PNG".into()),
        };
        let is_a = |ending: &str| path.extension().is_some_and(|other| other.eq_ignore_ascii_case(ending));
        if is_a(PROJECT.ending) {
            self.request(ctx, Next::OpenProject(path.clone()));
        } else if !is_a("png") {
            self.error = Some(format!("{} is neither a project nor a PNG", path.display()));
        } else if self.open.is_none() {
            self.error = Some("Open what you want to paint first, then drop the picture onto it".into());
        } else {
            match read_picture(path) {
                Ok(picture) => self.editor().take_picture(picture),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
    }

    /// Writes it and says how it gets to GitHub.
    pub fn offer_to_share(&mut self, share: &Share) {
        match Sharing::begin(share, &self.places.shared()) {
            Ok(sharing) => self.dialog = Some(Dialog::Share(sharing)),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }
}

/// Writes and packs the mod for one try, in place of the last one.
pub fn pack_for_trying(
    programs: &Programs,
    export: impl FnOnce(&Path) -> Result<Exported>,
    folder: &Path,
    progress: &Progress,
) -> Result<Exported> {
    programs::check_workbench_is_closed()?;
    programs::check_game_is_closed()?;
    progress.go_on("Writing the mod")?;
    programs::remove(folder)?;
    let exported = export(&folder.join("addons"))?;
    progress.go_on("Packing it with Workbench")?;
    programs.pack(&exported, &folder.join("packed"), &folder.join("log"), progress)?;
    Ok(exported)
}

/// A question with its answers as buttons. Closing it otherwise is the last answer; `None`: there is none yet.
fn ask<'a>(ctx: &egui::Context, title: &str, text: &str, answers: &[&'a str]) -> Option<&'a str> {
    let mut answer = None;
    let shown = Modal::new(Id::unique("dialog")).show(ctx, |ui| {
        ui.set_max_width(640.0);
        ui.heading(title);
        ui.label(text);
        ui.add_space(8.0);
        ui.horizontal(|ui| answer = answers.iter().copied().find(|label| ui.button(*label).clicked()));
    });
    answer.or_else(|| shown.should_close().then(|| answers.last().copied()).flatten())
}

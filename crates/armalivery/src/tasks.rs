//! Opening, saving and exporting: work on another thread behind a waiting window, and the questions that come before
//! anything that would lose painting.

use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::SystemTime;

use anyhow::{Context, Result};
use eframe::egui::{self, Id, Modal};
use paint_core::project::{self, Project};
use paint_core::{Document, Picture};
use serde_json::Value;

use crate::app::{OpenVehicle, Panels};
use crate::autosave::{About, Autosave, Orphan};
use crate::canvas::Kind;
use crate::catalogue::{Catalogue, Object, Subject};
use crate::community::Share;
use crate::export::{Code, Export, Variant};
use crate::family;
use crate::former_name::FORMER_ENDING;
use crate::gpu::Gpu;
use crate::lettering::read_png;
use crate::live::{self, Profile};
use crate::local_data;
use crate::mesh::{Mesh, SQUAD_LOGO, Slot};
use crate::report::Report;
use crate::turntable::Turntable;
use crate::update::{self, Release};
use crate::vehicle::{Base, Vehicle};
use crate::whole_file;

pub const PROJECT_ENDING: &str = "armalivery";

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

pub enum Done {
    Opened(Box<OpenVehicle>),
    /// The same painting on another variant, or with the squad logo or without it. What is to be shown of it, as it was kept
    /// with a text or a picture.
    Refitted(Box<(Vehicle, Document, Option<Value>)>),
    Saved {
        path: PathBuf,
        version: u64,
    },
    Exported(Export),
    Sent,
    MadeGif(PathBuf),
    Updated,
}

/// What gives up the open document.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    OpenClass(String),
    OpenProject(PathBuf),
    Recover(Orphan),
    PickArmaFolder,
    /// Puts it in the place of this version, and starts it.
    Update(Release),
    Quit,
}

pub enum Dialog {
    /// The document has changes that are not saved.
    Unsaved(Next),
    /// Some of the files exist already.
    Overwrite(Export, Vec<String>),
    Exported(Export),
    /// Which profile the live test goes to.
    Profile(Vec<Profile>),
    /// Autosaves that a crash left behind. The number is the one that a click has asked to delete.
    Recover(Vec<Orphan>, Option<usize>),
    /// What was written to be shared.
    Share(Sharing),
    /// The chosen layer is the only one.
    DeleteLastLayer,
    MadeGif(PathBuf),
    /// A newer version, before anything is done about it.
    Update(Release),
    /// The program closed by itself the last time.
    Crashed,
    /// Whether the question about autosaves comes after it, as it was asked from there.
    Report(Box<Report>, bool),
}

pub struct Sharing {
    what: String,
    /// It holds the folder `community`.
    folder: PathBuf,
    /// The user has said that it is their own work.
    is_own: bool,
}

fn open(catalogue: &Catalogue, gpu: &Arc<Gpu>, autosaves: &Path, wanted: &Next) -> Result<OpenVehicle> {
    let read = |path: &Path| -> Result<_> {
        let project = Project::open(BufReader::new(File::open(path)?))?;
        let logo = project.slot_size(SQUAD_LOGO).map(|[side, _]| side);
        let (vehicle, slots) = Vehicle::open(catalogue, gpu, project.class(), logo, &project.known_slots())?;
        let mut document = project.into_document(slots)?;
        document.note_model(&vehicle.model);
        Ok((vehicle, document))
    };
    match wanted {
        Next::OpenClass(class) => {
            let (vehicle, slots) = Vehicle::open(catalogue, gpu, class, None, &[])?;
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
        Next::PickArmaFolder | Next::Update(_) | Next::Quit => unreachable!("these open nothing"),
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
            Next::Update(release) => return self.install_update(ctx, release.clone()),
            Next::Quit => {
                self.may_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
        };
        let (catalogue, gpu, autosaves) = (self.catalogue.clone(), self.gpu.clone(), self.places.autosaves());
        self.start(ctx, format!("Opening {what}"), None, move || {
            Ok(Done::Opened(Box::new(open(&catalogue, &gpu, &autosaves, &next)?)))
        });
    }

    /// Asks about autosaves that a crash left behind, or only offers to report it.
    pub fn offer_recovery(&mut self) {
        match Orphan::find(&self.places.autosaves()) {
            Ok((orphans, problems)) => {
                self.error = problems.first().map(|problem| format!("{problem:#}"));
                self.dialog = if !orphans.is_empty() {
                    Some(Dialog::Recover(orphans, None))
                } else {
                    std::mem::take(&mut self.has_crashed).then_some(Dialog::Crashed)
                };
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

    pub fn start(
        &mut self,
        ctx: &egui::Context,
        what: String,
        then: Option<Next>,
        work: impl FnOnce() -> Result<Done> + Send + 'static,
    ) {
        self.error = None;
        self.notice = None;
        self.log.write(&what);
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
                self.display.model = opened.vehicle.model.clone();
                self.give_up_document();
                let subject = opened.vehicle.category.subject();
                if subject == Subject::Backpack {
                    self.backpack.choose(&opened.vehicle.class);
                }
                self.subject = subject;
                self.unfolded = self.catalogue.object(&opened.vehicle.class).ok().map(|object| object.family);
                self.log.write(&format!("Opened {}: {}", opened.vehicle.class, opened.describe_slots()));
                if let Some(path) = &opened.project {
                    self.remember_project(path);
                }
                self.open = Some(*opened);
            }
            Ok(Done::Refitted(refitted)) => {
                let (vehicle, document, view) = *refitted;
                let is_another = self.open.as_ref().is_some_and(|open| open.vehicle.class != vehicle.class);
                if let Some(open) = &mut self.open {
                    if is_another {
                        self.display.parts = vehicle.mesh.rig.start();
                        self.display.model = vehicle.model.clone();
                        if vehicle.category.subject() == Subject::Backpack {
                            self.backpack.choose(&vehicle.class);
                        }
                    }
                    let before = open.vehicle.clone();
                    open.refit(&self.gpu, vehicle, document);
                    // the same ones, whatever their numbers are now
                    let is_off = |slot: &Slot| {
                        let was = before.mesh.slots.iter().position(|old| old.origin.key == slot.origin.key);
                        was.is_some_and(|was| self.display.switched_off_slots.contains(&was))
                    };
                    let slots = open.vehicle.mesh.slots.iter().enumerate();
                    let off = slots.filter(|(_, slot)| is_off(slot)).map(|(number, _)| number).collect();
                    self.display.switched_off_slots = off;
                    if let Some(view) = view {
                        self.error = self.display.show_again(&view).err().map(|error| format!("{error:#}"));
                    }
                }
                if is_another {
                    self.note_left_behind();
                }
            }
            Ok(Done::Saved { path, version }) => {
                self.remember_project(&path);
                if let Some(open) = &mut self.open {
                    open.canvas.document.mark_saved(version);
                    open.project = Some(path);
                    open.recovered_from = None;
                }
            }
            Ok(Done::Exported(export)) => self.dialog = Some(Dialog::Exported(export)),
            Ok(Done::Sent) => {
                self.notice = Some(format!(
                    "Sent. In Arma 3's editor open {} (map: Virtual Reality) and play it. If it is playing already, just \
                     switch to it.",
                    live::NAME
                ));
            }
            Ok(Done::Updated) => return self.finish_update(ctx),
            Ok(Done::MadeGif(path)) => self.dialog = Some(Dialog::MadeGif(path)),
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

    /// Gives the open vehicle a canvas for the squad's logo, with sides of this many pixels, or takes it away.
    pub fn set_logo(&mut self, ctx: &egui::Context, side: Option<u32>) {
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        let (mut document, class) = (open.canvas.document.clone(), open.vehicle.class.clone());
        let (catalogue, gpu) = (self.catalogue.clone(), self.gpu.clone());
        let what = if side.is_some() { "Adding the squad logo" } else { "Taking off the squad logo" };
        self.start(ctx, what.into(), None, move || {
            let mut known = family::known_slots(&document);
            known.retain(|(origin, _)| origin.key != SQUAD_LOGO);
            let (vehicle, slots) = Vehicle::open(&catalogue, &gpu, &class, side, &known)?;
            document.set_slots(slots);
            Ok(Done::Refitted(Box::new((vehicle, document, None))))
        });
    }

    pub fn choose_project(&mut self, ctx: &egui::Context) {
        let picked =
            rfd::FileDialog::new().add_filter("ArmaLivery project", &[PROJECT_ENDING, FORMER_ENDING]).pick_file();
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
                let dialog = rfd::FileDialog::new().add_filter("ArmaLivery project", &[PROJECT_ENDING]);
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
        let (document, catalogue) = (&open.canvas.document, &self.catalogue);
        let known: Vec<_> = document.slots().iter().map(|slot| slot.origin.key.as_str()).collect();
        let variant = |object: &Object| Variant {
            class: object.class.clone(),
            name: object.name.clone(),
            places: catalogue.layouts.places(object.category, &catalogue.slot_keys(object), &known),
            bases: catalogue.slot_bases(object),
        };
        let object = match self.catalogue.object(&open.vehicle.class) {
            Ok(object) => object,
            Err(error) => return self.error = Some(format!("{error:#}")),
        };
        let mut variants: Vec<_> = catalogue.variants(object).map(variant).collect();
        let is_open = |variant: &Variant| variant.class == object.class;
        let number = variants.iter().position(is_open).unwrap_or_else(|| {
            variants.push(variant(object)); // it is not listed
            variants.len() - 1
        });
        let family = &catalogue.families[object.family];
        let colour = &family.colours[object.colour].name;
        let colour = (family.colour_count() > 1 && !colour.is_empty()).then(|| colour.clone());
        let export = Export::plan(folder.to_owned(), object.category, document, &variants, number, colour);
        let existing = export.existing();
        if export.is_elsewhere() {
            self.error = Some(
                "The paint is only on textures that this colour does not have. Choose the colour that you painted"
                    .into(),
            );
        } else if export.is_empty() {
            self.error = Some("No layer that is shown has any paint, so there is nothing to export".into());
        } else if existing.is_empty() {
            self.export(ctx, export);
        } else {
            self.dialog = Some(Dialog::Overwrite(export, existing));
        }
    }

    fn export(&mut self, ctx: &egui::Context, export: Export) {
        let Some(open) = &self.open else { return };
        let (document, catalogue) = (open.canvas.document.clone(), self.catalogue.clone());
        self.start(ctx, format!("Exporting to {}", export.folder.display()), None, move || {
            let base = |class: &str, number: usize, size| -> Result<_> {
                let mesh = Mesh::build(&catalogue, catalogue.object(class)?, false)?;
                let base = Base::load(&catalogue, &mesh.slots[number].texture, Some(size))?;
                Ok(base.image.rgba.as_chunks::<4>().0.to_vec())
            };
            export.run(&document, base).with_context(|| format!("{} is not complete", export.folder.display()))?;
            Ok(Done::Exported(export))
        });
    }

    /// Asks for the profile when there are several and none of them is in the settings.
    pub fn send_to_game(&mut self, ctx: &egui::Context) {
        self.error = None;
        match self.places.profiles() {
            Ok(profiles) => {
                let wanted = self.settings.now.profile.as_ref();
                let chosen = profiles.iter().find(|profile| Some(&profile.folder) == wanted);
                match (chosen, profiles.as_slice()) {
                    (Some(profile), _) | (None, [profile]) => self.send_to(ctx, profile.folder.clone()),
                    _ => self.dialog = Some(Dialog::Profile(profiles)),
                }
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn send_to(&mut self, ctx: &egui::Context, profile: PathBuf) {
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        let (document, vehicle) = (open.canvas.document.clone(), open.vehicle.clone());
        self.start(ctx, "Sending it to the game".into(), None, move || {
            live::send(&profile, &vehicle.class, vehicle.category, vehicle.mesh.has_logo_plates, &document)?;
            Ok(Done::Sent)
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
            background: self.settings.now.look.background,
        };
        let percent = Arc::new(AtomicU32::new(0));
        let done = percent.clone();
        self.start(ctx, format!("Making {}", path.display()), None, move || {
            turntable.save(&path, &done)?;
            Ok(Done::MadeGif(path))
        });
        self.show_percent(percent);
    }

    /// Of the work that was just started.
    pub fn show_percent(&mut self, percent: Arc<AtomicU32>) {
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
        let mut dialog = match dialog {
            Dialog::Recover(orphans, deleting) => return self.show_recovery(ctx, orphans, deleting),
            Dialog::Profile(profiles) => return self.show_profiles(ctx, profiles),
            Dialog::Share(sharing) => return self.show_sharing(ctx, sharing),
            Dialog::Report(mut report, from_recovery) => {
                if report.show(ctx) {
                    self.dialog = Some(Dialog::Report(report, from_recovery));
                } else if from_recovery {
                    self.offer_recovery();
                }
                return;
            }
            dialog => dialog,
        };
        let mut answer = None;
        let shown = Modal::new(Id::unique("dialog")).show(ctx, |ui| {
            ui.set_max_width(640.0);
            match &mut dialog {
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
                    egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                        export.files().iter().for_each(|file| drop(ui.monospace(file)));
                    });
                    ui.add_space(8.0);
                    if export.codes.len() > 1 {
                        ui.horizontal(|ui| {
                            ui.label("Code for");
                            let title = |code: &Code| format!("{} ({})", code.name, code.class);
                            let shown = title(&export.codes[export.chosen]);
                            egui::ComboBox::from_id_salt("variant").width(320.0).selected_text(shown).show_ui(
                                ui,
                                |ui| {
                                    for (number, code) in export.codes.iter().enumerate() {
                                        ui.selectable_value(&mut export.chosen, number, title(code));
                                    }
                                },
                            );
                        });
                        ui.weak("The text file has it for all of them.");
                    }
                    ui.label(export.instructions());
                    ui.add(egui::Label::new(egui::RichText::new(export.snippet()).monospace()).extend());
                    for note in export.notes() {
                        ui.add_space(8.0);
                        ui.label(note);
                    }
                }
                Dialog::DeleteLastLayer => {
                    ui.heading("Delete the only layer?");
                    ui.label(
                        "Everything painted on it goes, and a new, empty layer takes its place. Undo brings it back.",
                    );
                }
                Dialog::MadeGif(path) => {
                    ui.heading("GIF saved");
                    ui.label(path.display().to_string());
                }
                Dialog::Update(release) => update::describe(ui, release),
                Dialog::Crashed => {
                    ui.heading("ArmaLivery closed by itself last time");
                    ui.label("If you report it, it can be mended. A report is put together for you to look at first.");
                }
                Dialog::Recover(..) | Dialog::Profile(_) | Dialog::Share(_) | Dialog::Report(..) => {
                    unreachable!("they have windows of their own")
                }
            }
            ui.add_space(8.0);
            let labels: &[&str] = match &dialog {
                Dialog::Unsaved(_) => &["Save", "Don't save", "Cancel"],
                Dialog::Overwrite(..) => &["Replace", "Cancel"],
                Dialog::Exported(_) => &["Copy the code", "Open folder", "Close"],
                Dialog::DeleteLastLayer => &["Delete", "Cancel"],
                Dialog::MadeGif(_) => &["Open folder", "Close"],
                Dialog::Update(_) => &["Update", "Not now"],
                Dialog::Crashed => &["Report a problem...", "Not now"],
                Dialog::Recover(..) | Dialog::Profile(_) | Dialog::Share(_) | Dialog::Report(..) => {
                    unreachable!("they have windows of their own")
                }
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
            (Dialog::DeleteLastLayer, Some("Delete")) => self.step(Document::delete_layer),
            (Dialog::Exported(export), Some("Copy the code")) => {
                ctx.copy_text(export.snippet());
                self.dialog = Some(Dialog::Exported(export));
            }
            (Dialog::Exported(export), Some("Open folder")) => {
                self.show_folder(&export.folder);
                self.dialog = Some(Dialog::Exported(export));
            }
            (Dialog::MadeGif(path), Some("Open folder")) => {
                self.show_folder(path.parent().unwrap_or(&path));
                self.dialog = Some(Dialog::MadeGif(path));
            }
            (Dialog::Update(release), Some("Update")) => self.request(ctx, Next::Update(release)),
            (Dialog::Crashed, Some("Report a problem...")) => self.report_problem(false),
            (dialog, None) => self.dialog = Some(dialog),
            (_, Some(_)) => {}
        }
    }

    fn show_folder(&mut self, folder: &Path) {
        self.error = local_data::show_folder(folder).err().map(|error| format!("{error:#}"));
    }

    /// Puts a report together and shows it.
    pub fn report_problem(&mut self, from_recovery: bool) {
        let class = self.open.as_ref().map(|open| open.vehicle.class.as_str());
        match Report::gather(&self.places, &self.gpu, class) {
            Ok(report) => self.dialog = Some(Dialog::Report(Box::new(report), from_recovery)),
            Err(error) => self.error = Some(format!("There is no report: {error:#}")),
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
        self.log.write(&format!("Dropped {}", path.display()));
        let is_a = |ending: &&str| path.extension().is_some_and(|other| other.eq_ignore_ascii_case(ending));
        if [PROJECT_ENDING, FORMER_ENDING].iter().any(is_a) {
            self.request(ctx, Next::OpenProject(path.clone()));
        } else if !is_a(&"png") {
            self.error = Some(format!("{} is neither a project nor a PNG", path.display()));
        } else if self.open.is_none() {
            self.error = Some("Open what you want to paint first, then drop the picture onto it".into());
        } else {
            match read_picture(path) {
                Ok(picture) => self.take_picture(picture),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
    }

    /// The next click puts it on the model.
    fn take_picture(&mut self, picture: Picture) {
        self.error = None;
        self.tool.kind = Kind::Picture;
        self.tool.placing.picture = Some(picture);
        // the one on the chosen layer stays what it is
        self.tool.placing.another = self.open.as_ref().is_some_and(|open| {
            let document = &open.canvas.document;
            document.layers()[document.active()].object().is_some()
        });
    }

    fn show_profiles(&mut self, ctx: &egui::Context, profiles: Vec<Profile>) {
        let (mut chosen, mut cancel) = (None, false);
        let shown = Modal::new(Id::unique("profiles")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading("Which Arma 3 profile do you play with?");
            ui.label("The test mission goes into its missions. The settings can change it later.");
            ui.add_space(8.0);
            for profile in &profiles {
                if ui.button(&profile.name).on_hover_text(profile.folder.display().to_string()).clicked() {
                    chosen = Some(profile.folder.clone());
                }
            }
            ui.add_space(8.0);
            cancel = ui.button("Cancel").clicked();
        });
        if let Some(folder) = chosen {
            self.settings.now.profile = Some(folder.clone());
            match self.settings.save() {
                Ok(()) => self.send_to(ctx, folder),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        } else if !(cancel || shown.should_close()) {
            self.dialog = Some(Dialog::Profile(profiles));
        }
    }

    /// Writes it and says how it gets to GitHub.
    pub fn offer_to_share(&mut self, share: &Share) {
        match share.write(&self.places.shared()) {
            Ok(folder) => {
                self.dialog = Some(Dialog::Share(Sharing { what: share.what.clone(), folder, is_own: false }));
            }
            Err(error) => self.error = Some(format!("{} could not be shared: {error:#}", share.what)),
        }
    }

    fn show_sharing(&mut self, ctx: &egui::Context, mut sharing: Sharing) {
        let mut close = false;
        let shown = Modal::new(Id::unique("sharing")).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.heading(format!("Share \"{}\"", sharing.what));
            ui.label(
                "Anybody can offer brushes, palettes and decals for the next version of ArmaLivery. Nothing from Arma or \
                 another game, no real logos, crests or insignia, and no fonts, please.",
            );
            ui.add_space(6.0);
            ui.checkbox(
                &mut sharing.is_own,
                "I made it myself, and anybody may use it for anything without naming me (CC0 1.0)",
            );
            ui.add_space(6.0);
            ui.add_enabled_ui(sharing.is_own, |ui| {
                ui.horizontal(|ui| {
                    ui.label("1.");
                    if ui.button("Open GitHub").on_hover_text(Share::page()).clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(Share::page()));
                    }
                    ui.label("and choose Create fork, or your own copy if you have one. You need an account there.");
                });
                ui.label("2. In your copy choose Add file, then Upload files.");
                ui.horizontal(|ui| {
                    ui.label("3.");
                    if ui.button("Open folder").on_hover_text(sharing.folder.display().to_string()).clicked() {
                        self.show_folder(&sharing.folder);
                    }
                    ui.label("and drag \"community\" from it onto that page. Then choose Commit changes.");
                });
                ui.label("4. Choose Contribute, then Open pull request.");
            });
            ui.add_space(8.0);
            close = ui.button("Close").clicked();
        });
        if !(close || shown.should_close()) {
            self.dialog = Some(Dialog::Share(sharing));
        }
    }

    fn show_recovery(&mut self, ctx: &egui::Context, mut orphans: Vec<Orphan>, mut deleting: Option<usize>) {
        let (mut recover, mut delete, mut later, mut report) = (None, None, false, false);
        let shown = Modal::new(Id::unique("recovery")).show(ctx, |ui| {
            ui.set_max_width(640.0);
            ui.heading("Recover unsaved painting?");
            ui.label("ArmaLivery did not close properly last time. It had saved a copy of:");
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
            ui.label("Whatever you leave here is offered again the next time ArmaLivery starts.");
            ui.horizontal(|ui| {
                later = ui.button("Later").clicked();
                if self.has_crashed {
                    let hint = "Puts together what helps to mend it. This question comes again after that";
                    report = ui.button("Report a problem...").on_hover_text(hint).clicked();
                }
            });
        });
        if report {
            self.has_crashed = false;
            return self.report_problem(true);
        }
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

pub fn read_picture(path: &Path) -> Result<Picture> {
    let file = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    read_png(&file).with_context(|| format!("could not use {}", path.display()))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(Picture { name, file: Arc::new(file) })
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

//! Opening, saving and exporting: work on another thread behind a waiting window, and the questions that come before
//! anything that would lose painting.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context, Result};
use eframe::egui::{self, Id, Modal};
use paint_core::Document;
use paint_core::project::{self, Format, Project};
use paint_ui::picture_files::{FORMATS, is_picture};
use paint_ui::tool_options::read_picture;
use serde_json::Value;

use crate::app::{OpenVehicle, Panels, describe_slots, first_used, refit};
use crate::appearance::Setup as PanelSetup;
use crate::autosave::{Autosave, Orphan, Recovery, RecoveryAnswer};
use crate::catalogue::{Catalogue, Object, Subject};
use crate::community::{Share, Sharing};
use crate::details::Found;
use crate::export::{self, Code, Export, SkinFolder, Variant};
use crate::family;
use crate::former_name::FORMER_ENDING;
use crate::gif_window::GifPreview;
use crate::gpu::Gpu;
use crate::guided::Step;
use crate::job::Job;
use crate::live::{self, Profile, World};
use crate::local_files;
use crate::materials::{self, Materials};
use crate::mesh::{Mesh, SQUAD_LOGO, Slot};
use crate::own_model::{self, Answer, Purpose, Setup};
use crate::report::Report;
use crate::tabs;
use crate::update::{self, Release};
use crate::vehicle::{Base, Vehicle};
use crate::whole_file;

pub const PROJECT_ENDING: &str = "armalivery";
pub const PROJECT: Format = Format { program: "ArmaLivery", former: Some("ArmaPaint"), ending: PROJECT_ENDING };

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
    /// As `Opened`, from an autosave that was left behind. There may be more of them.
    Recovered(Box<OpenVehicle>),
    /// A model of the user's own was read, and its textures are to be chosen.
    Asks(Box<Setup>),
    /// The same painting on another variant, or with the squad logo or without it. What is to be shown of it, as it was kept
    /// with a text or a picture.
    Refitted(Box<(Vehicle, Document, Option<Value>)>),
    Saved {
        path: PathBuf,
        version: u64,
    },
    /// It is known which materials an export has.
    Planned(Export),
    Exported(Export),
    Sent(Sent),
    MadeGif(PathBuf),
    FoundDetails(Found),
    Updated,
}

/// What the user wants to be done, as far as something else can come before it.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    OpenClass(String),
    /// One of the user's own.
    OpenModel(PathBuf),
    OpenProject(PathBuf),
    Recover(Orphan),
    /// By its number in the strip.
    CloseTab(usize),
    /// Saves everything that this would lose, one after the other, and then does it.
    AfterSaving(Box<Next>),
    PickArmaFolder,
    /// Puts it in the place of this version, and starts it.
    Update(Release),
    Quit,
}

/// What there is to say once everything is sent to the game.
pub struct Sent {
    count: usize,
    /// The titles of those that the game does not have.
    left_out: Vec<String>,
    /// Which slots did not get all that the finishes on them do, and why.
    problems: Vec<String>,
    world: World,
    /// The mission had the script of an older version.
    was_older: bool,
}

impl Next {
    /// Opening this file; `None` if it is neither a project nor a model.
    pub fn of_file(path: &Path) -> Option<Self> {
        let is_a = |ending: &&str| path.extension().is_some_and(|other| other.eq_ignore_ascii_case(ending));
        if [PROJECT_ENDING, FORMER_ENDING].iter().any(is_a) {
            Some(Self::OpenProject(path.to_owned()))
        } else {
            is_a(&own_model::ENDING).then(|| Self::OpenModel(path.to_owned()))
        }
    }
}

pub enum Dialog {
    /// It would lose changes that are not saved.
    Unsaved(Next),
    /// Some of the files exist already.
    Overwrite(Export, Vec<String>),
    Exported(Export),
    /// Where an export to this folder is to be in a mission, as it is typed.
    SkinFolder(PathBuf, String),
    /// The textures of a model of the user's own.
    OwnModel(Box<Setup>),
    /// Which profile the live test goes to.
    Profile(Vec<Profile>),
    /// Autosaves that a crash left behind.
    Recover(Recovery),
    /// What was written to be shared.
    Share(Sharing),
    /// The chosen layer is the only one.
    DeleteLastLayer,
    /// How a GIF is to look.
    Gif(Box<GifPreview>),
    MadeGif(PathBuf),
    /// A newer version, before anything is done about it.
    Update(Release),
    /// The program closed by itself the last time.
    Crashed,
    /// Whether the question about autosaves comes after it, as it was asked from there.
    Report(Box<Report>, bool),
}

/// `setup`: the textures of a model of the user's own, once they are chosen.
fn open(
    catalogue: &Catalogue,
    gpu: &Arc<Gpu>,
    autosaves: &Path,
    wanted: &Next,
    setup: Option<Box<Setup>>,
) -> Result<Done> {
    let files = &catalogue.files;
    let opened = |vehicle: Vehicle, document, autosave| {
        let slot = first_used(&vehicle);
        OpenVehicle::new(gpu, vehicle, document, slot, autosave)
    };
    let done = |opened| Ok(Done::Opened(Box::new(opened)));
    let path = match wanted {
        Next::OpenClass(class) => {
            let (vehicle, slots) = Vehicle::open(catalogue, gpu, class, None, &[])?;
            return done(opened(vehicle, Document::new(slots), Autosave::new(PROJECT, autosaves)));
        }
        Next::OpenModel(path) => {
            let Some(setup) = setup else {
                return Ok(Done::Asks(Box::new(Setup::look(files, path, &[], Purpose::New)?)));
            };
            let (vehicle, slots) = setup.open(files, gpu)?;
            return done(opened(vehicle, Document::new(slots), Autosave::new(PROJECT, autosaves)));
        }
        Next::OpenProject(path) => path.clone(),
        Next::Recover(orphan) => orphan.project(),
        Next::CloseTab(_) | Next::AfterSaving(_) | Next::PickArmaFolder | Next::Update(_) | Next::Quit => {
            unreachable!("these open nothing")
        }
    };
    let project = Project::open(PROJECT, BufReader::new(File::open(&path)?))?;
    let (vehicle, slots) = if own_model::is_path(project.class()) {
        let setup = match setup {
            Some(setup) => setup,
            None => Box::new(Setup::of_project(files, Path::new(project.class()), project.known_slots(), wanted)?),
        };
        if !setup.is_ready() {
            return Ok(Done::Asks(setup));
        }
        setup.open(files, gpu)?
    } else {
        let logo = project.slot_size(SQUAD_LOGO).map(|[side, _]| side);
        Vehicle::open(catalogue, gpu, project.class(), logo, &project.known_slots())?
    };
    let mut document = project.into_document(slots)?;
    materials::check_notes(&document)?;
    document.note_model(&vehicle.model);
    if let Next::Recover(orphan) = wanted {
        document.mark_unsaved();
        let autosave = Autosave::adopt(orphan, &document)?;
        let mut opened = opened(vehicle, document, autosave);
        opened.recovered_from = orphan.about.project.clone();
        return Ok(Done::Recovered(Box::new(opened)));
    }
    let mut opened = opened(vehicle, document, Autosave::new(PROJECT, autosaves));
    opened.project = Some(path);
    done(opened)
}

impl Panels {
    /// Does what the user asked for, after asking about unsaved changes that would be lost.
    pub fn request(&mut self, ctx: &egui::Context, next: Next) {
        self.error = None;
        let unsaved = self.unsaved_before(&next);
        if unsaved.is_empty() {
            self.perform(ctx, next);
        } else {
            if !unsaved.contains(&self.place) {
                self.show_tab(unsaved[0]); // so that one sees what the question is about
            }
            self.dialog = Some(Dialog::Unsaved(next));
        }
    }

    /// The tabs whose changes something would lose. Changes include a stroke that is still being painted.
    fn unsaved_before(&mut self, next: &Next) -> Vec<usize> {
        self.tabs_mut().for_each(|open| open.canvas.settle());
        let is_lost = |number: usize| match next {
            Next::CloseTab(closed) => number == *closed,
            Next::PickArmaFolder | Next::Update(_) | Next::Quit => true,
            _ => false,
        };
        let unsaved = |(number, open): (usize, &OpenVehicle)| {
            (is_lost(number) && open.canvas.document.has_unsaved_changes()).then_some(number)
        };
        self.tabs().filter_map(unsaved).collect()
    }

    /// Saves the first tab that something would lose and comes back for the next one, until it can be done.
    fn save_before(&mut self, ctx: &egui::Context, next: Next) {
        match self.unsaved_before(&next).first() {
            Some(&number) => {
                self.show_tab(number);
                self.save(ctx, false, Some(Next::AfterSaving(Box::new(next))));
            }
            None => self.perform(ctx, next),
        }
    }

    fn perform(&mut self, ctx: &egui::Context, next: Next) {
        self.perform_with(ctx, next, None);
    }

    fn perform_with(&mut self, ctx: &egui::Context, next: Next, setup: Option<Box<Setup>>) {
        if let Next::OpenProject(path) = &next
            && let Some(number) = self.tab_of(path)
        {
            return self.show_tab(number);
        }
        let what = match &next {
            Next::OpenClass(class) => class.clone(),
            Next::OpenProject(path) | Next::OpenModel(path) => path.display().to_string(),
            Next::Recover(orphan) => format!("the autosave of {}", orphan.about.name),
            Next::CloseTab(number) => return self.close_tab(*number),
            Next::AfterSaving(next) => return self.save_before(ctx, (**next).clone()),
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
        self.start(ctx, format!("Opening {what}"), None, move || open(&catalogue, &gpu, &autosaves, &next, setup));
    }

    pub fn choose_model(&mut self, ctx: &egui::Context) {
        if let Some(path) = own_model::pick() {
            self.request(ctx, Next::OpenModel(path));
        }
    }

    /// Reads the user's own model again and offers its textures, for those that are to be changed.
    pub fn change_model(&mut self, ctx: &egui::Context) {
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        let (catalogue, path) = (self.catalogue.clone(), PathBuf::from(&open.vehicle.model));
        let document = open.canvas.document.clone();
        self.start(ctx, format!("Reading {}", path.display()), None, move || {
            Ok(Done::Asks(Box::new(Setup::of_document(&catalogue.files, &path, &document)?)))
        });
    }

    /// Goes on once the textures of a model are chosen.
    fn use_setup(&mut self, ctx: &egui::Context, setup: Box<Setup>) {
        match setup.purpose.clone() {
            Purpose::New => {
                let next = Next::OpenModel(setup.path().to_owned());
                self.perform_with(ctx, next, Some(setup));
            }
            Purpose::Open(next) => self.perform_with(ctx, next, Some(setup)),
            Purpose::Change => {
                let Some(open) = &self.open else { return };
                let (mut document, catalogue, gpu) =
                    (open.canvas.document.clone(), self.catalogue.clone(), self.gpu.clone());
                self.start(ctx, "Changing the textures".into(), None, move || {
                    let (vehicle, slots) = setup.open(&catalogue.files, &gpu)?;
                    document.set_slots(slots);
                    Ok(Done::Refitted(Box::new((vehicle, document, None))))
                });
            }
        }
    }

    /// Asks about autosaves that a crash left behind, or only offers to report it.
    pub fn offer_recovery(&mut self) {
        self.offer_orphans();
        if self.dialog.is_none() && std::mem::take(&mut self.has_crashed) {
            self.dialog = Some(Dialog::Crashed);
        }
    }

    /// Asks about autosaves that a crash left behind, as long as there are any.
    fn offer_orphans(&mut self) {
        match Orphan::find(PROJECT, &self.places.autosaves()) {
            Ok((orphans, problems)) => {
                self.error = problems.first().map(|problem| format!("{problem:#}"));
                self.dialog = (!orphans.is_empty()).then(|| Dialog::Recover(Recovery::new(orphans)));
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    /// Lets go of everything that is open, once it is saved or the user does not want it.
    pub fn close_all(&mut self) {
        while self.open.is_some() || !self.behind.is_empty() {
            self.close_tab(self.place);
        }
    }

    /// Called as the program ends. Unsaved changes that nobody was asked about keep their autosave.
    pub fn leave(&mut self) {
        let kept = if self.may_close { Vec::new() } else { self.unsaved_before(&Next::Quit) };
        let all: Vec<_> = self.tabs().map(|(number, _)| number).collect();
        for number in all.into_iter().rev().filter(|number| !kept.contains(number)) {
            self.close_tab(number);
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
        self.busy.is_some() || self.dialog.is_some() || self.welcome.is_some()
    }

    /// Called when the window is about to close; keeps it open while there is something to lose.
    pub fn closing(&mut self, ctx: &egui::Context) {
        if self.may_close {
            return;
        }
        if let Some(busy) = &mut self.busy {
            busy.then = Some(Next::Quit);
        } else if !self.unsaved_before(&Next::Quit).is_empty() {
            self.request(ctx, Next::Quit);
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
            Ok(Done::Opened(opened)) => self.show_opened(*opened),
            Ok(Done::Recovered(opened)) => {
                self.show_opened(*opened);
                self.offer_orphans();
            }
            Ok(Done::Asks(setup)) => self.dialog = Some(Dialog::OwnModel(setup)),
            Ok(Done::Refitted(refitted)) => {
                let (vehicle, document, view) = *refitted;
                let is_another = self.open.as_ref().is_some_and(|open| open.vehicle.class != vehicle.class);
                if let Some(open) = &mut self.open {
                    if is_another {
                        self.display.parts = vehicle.rig.start();
                        self.display.extra_starts = vehicle.rig.extra_starts();
                        self.display.model = vehicle.model.clone();
                        if vehicle.category.subject() == Subject::Backpack {
                            self.backpack.choose(&vehicle.class);
                        }
                    }
                    let before = open.vehicle.clone();
                    refit(open, &self.gpu, vehicle, document);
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
            Ok(Done::Planned(export)) => {
                self.offer_export(ctx, export);
                if let Some(busy) = &mut self.busy {
                    busy.then = then;
                }
                return;
            }
            Ok(Done::Exported(export)) => self.dialog = Some(Dialog::Exported(export)),
            Ok(Done::Sent(Sent { count, left_out, problems, world, was_older })) => {
                let what = if count == 1 { "Sent".to_owned() } else { format!("Sent {count} tabs") };
                let left_out = match left_out.as_slice() {
                    [] => String::new(),
                    names => format!(" Not sent, as only what is in the game can be: {}.", names.join(", ")),
                };
                let problems = match problems.as_slice() {
                    [] => String::new(),
                    slots => format!(" Not everything is possible there: {}.", slots.join("; ")),
                };
                let running = if was_older {
                    "If it is playing already, stop it and play it again: this version of ArmaLivery has changed the mission."
                } else {
                    "If it is playing already, just switch to it; a mission on another map that is playing does not show this."
                };
                self.notice = Some(format!(
                    "{what}. In Arma 3's editor open {} on the map {} and play it. {running}{left_out}{problems}",
                    live::NAME,
                    world.in_editor()
                ));
            }
            Ok(Done::Updated) => return self.finish_update(ctx),
            Ok(Done::FoundDetails(found)) => self.put_details(found),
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

    fn show_opened(&mut self, mut opened: OpenVehicle) {
        let subject = opened.vehicle.category.subject();
        if subject == Subject::Backpack {
            self.backpack.choose(&opened.vehicle.class);
        }
        self.subject = subject;
        self.unfolded = self.catalogue.object(&opened.vehicle.class).ok().map(|object| object.family);
        self.log.write(&format!("Opened {}: {}", opened.vehicle.class, describe_slots(&opened)));
        let project = opened.project.clone();
        opened.is_remembered |= opened.vehicle.is_own(); // the list of what was painted has the game's classes only
        self.add_tab(opened);
        if self.setup() == PanelSetup::Guided && self.guide.step == Step::Choose {
            self.go_to_step(Step::Base);
        }
        if let Some(path) = project {
            self.remember_project(&path);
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
                    None => dialog.set_file_name(format!("{}.{PROJECT_ENDING}", open.vehicle.file_name())),
                };
                dialog.save_file()
            }
        };
        if let Some(path) = path {
            self.save_to(ctx, path, then);
        }
    }

    pub fn save_to(&mut self, ctx: &egui::Context, path: PathBuf, then: Option<Next>) {
        if self.tab_of(&path).is_some_and(|number| number != self.place) {
            let problem = format!("{} is open in another tab. Save this one as another file", path.display());
            return self.error = Some(problem);
        }
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        let (document, class) = (open.canvas.document.clone(), open.vehicle.class.clone());
        self.start(ctx, format!("Saving {}", path.display()), then, move || {
            whole_file::write(&path, |file| project::save(PROJECT, &document, &class, file))?;
            Ok(Done::Saved { path, version: document.version() })
        });
    }

    pub fn choose_export(&mut self, ctx: &egui::Context) {
        if self.open.is_none() {
            return;
        }
        if let Some(folder) = rfd::FileDialog::new().set_title("Export to any folder").pick_folder() {
            self.ask_for_skin_folder(ctx, folder);
        }
    }

    /// Exports, once it is known where the files will be in the mission. Those of a model of the user's own have no code.
    pub fn ask_for_skin_folder(&mut self, ctx: &egui::Context, folder: PathBuf) {
        let is_own = self.open.as_ref().is_some_and(|open| open.vehicle.is_own());
        if is_own || export::is_in_mission(&folder) {
            self.export_to(ctx, &folder);
        } else {
            self.dialog = Some(Dialog::SkinFolder(folder, self.settings.now.skin_folder.as_str().to_owned()));
        }
    }

    fn show_skin_folder(&mut self, ctx: &egui::Context, folder: PathBuf, mut text: String) {
        let (mut wanted, mut cancel) = (None, false);
        let shown = Modal::new(Id::unique("skin folder")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Where will it be in the mission?");
            ui.label("The folder that you will copy the files to, as seen from mission.sqm. The code and the materials have it in them.");
            ui.add_space(6.0);
            let field = ui.add(egui::TextEdit::singleline(&mut text).desired_width(f32::INFINITY));
            let parsed = SkinFolder::parse(&text);
            match &parsed {
                Ok(_) => ui.weak("With several skins for one vehicle, give each a folder of its own."),
                Err(error) => ui.colored_label(ui.visuals().warn_fg_color, error.to_string()),
            };
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let export = ui.add_enabled(parsed.is_ok(), egui::Button::new("Export").selected(parsed.is_ok()));
                let is_entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if export.clicked() || is_entered {
                    wanted = parsed.ok();
                }
                cancel = ui.button("Cancel").clicked();
            });
        });
        if let Some(wanted) = wanted {
            self.settings.now.skin_folder = wanted;
            if let Err(error) = self.settings.save() {
                self.error = Some(format!("{error:#}"));
            }
            self.export_to(ctx, &folder);
        } else if !(cancel || shown.should_close()) {
            self.dialog = Some(Dialog::SkinFolder(folder, text));
        }
    }

    pub fn export_to(&mut self, ctx: &egui::Context, folder: &Path) {
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        if open.vehicle.is_own() {
            return self.export_own_to(ctx, folder);
        }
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
        let export = export.meant_for(&self.settings.now.skin_folder);
        if !export.needs_materials {
            return self.offer_export(ctx, export);
        }
        let (document, catalogue) = (document.clone(), self.catalogue.clone());
        self.start(ctx, "Preparing the export".into(), None, move || {
            let own = |class: &str| {
                let mesh = Mesh::build(&catalogue, catalogue.object(class)?, false)?;
                Ok(Materials::read(&catalogue.files, &mesh))
            };
            Ok(Done::Planned(export.with_materials(&document, &variants, number, own)?))
        });
    }

    fn export_own_to(&mut self, ctx: &egui::Context, folder: &Path) {
        let Some(open) = &self.open else { return };
        let document = &open.canvas.document;
        let export = Export::of_own(folder.to_owned(), document, own_model::export_names(&open.vehicle, document));
        if let Some(file) = own_model::painted_on(document, folder, &export.files()) {
            self.error = Some(format!(
                "{} lies under your paint, and an export there would write over it. Choose another folder",
                file.display()
            ));
        } else if export.is_elsewhere() {
            self.error = Some("The paint is only on textures that the model does not have any more".into());
        } else {
            self.offer_export(ctx, export);
        }
    }

    /// Asks before it writes over anything.
    fn offer_export(&mut self, ctx: &egui::Context, export: Export) {
        let existing = export.existing();
        if export.is_elsewhere() {
            self.error = Some(
                "The paint is only on textures that this colour does not have. Choose the colour that you painted"
                    .into(),
            );
        } else if export.is_empty() && !export.problems.is_empty() {
            self.error = Some(format!("There is nothing to export. {}", export.problems.join("; ")));
        } else if export.is_empty() && export.has_finishes {
            self.error = Some("Only finishes are painted, and nothing in the game can show those here".into());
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

    /// Whether anything that is open is in the game.
    pub fn can_send(&self) -> bool {
        self.tabs().any(|(_, open)| !open.vehicle.is_own())
    }

    /// Everything that is open. Asks for the profile when there are several and none of them is in the settings.
    pub fn send_to_game(&mut self, ctx: &egui::Context) {
        self.error = None;
        if !self.can_send() {
            self.error = Some(live::NOT_OWN.into());
            return;
        }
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
        self.tabs_mut().for_each(|open| open.canvas.settle());
        let (own, sent): (Vec<_>, Vec<_>) = self.tabs().map(|(_, open)| open).partition(|open| open.vehicle.is_own());
        let left_out = own.into_iter().map(tabs::title).collect();
        let items: Vec<_> = sent.into_iter().map(live::Item::of).collect();
        let world = self.world;
        self.start(ctx, format!("Sending it to the game, on {}", world.in_editor()), None, move || {
            let was_older = live::send(&profile, world, &items)?;
            let problem = |item: &live::Item| {
                item.materials.problems.iter().map(|problem| format!("{}, {problem}", item.name)).collect::<Vec<_>>()
            };
            let problems = items.iter().flat_map(problem).collect();
            Ok(Done::Sent(Sent { count: items.len(), left_out, problems, world, was_older }))
        });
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
        let Some(dialog) = self.dialog.take() else { return self.show_welcome(ctx) };
        let mut dialog = match dialog {
            Dialog::Recover(recovery) => return self.show_recovery(ctx, recovery),
            Dialog::Profile(profiles) => return self.show_profiles(ctx, profiles),
            Dialog::Share(sharing) => return self.show_sharing(ctx, sharing),
            Dialog::OwnModel(setup) => return self.show_setup(ctx, setup),
            Dialog::Gif(preview) => return self.show_gif_choice(ctx, preview),
            Dialog::SkinFolder(folder, text) => return self.show_skin_folder(ctx, folder, text),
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
        let unsaved: Vec<_> = match &dialog {
            Dialog::Unsaved(next) => {
                let numbers = self.unsaved_before(next);
                self.tabs().filter(|(number, _)| numbers.contains(number)).map(|(_, open)| tabs::title(open)).collect()
            }
            _ => Vec::new(),
        };
        let mut answer = None;
        let shown = Modal::new(Id::unique("dialog")).show(ctx, |ui| {
            ui.set_max_width(640.0);
            match &mut dialog {
                Dialog::Unsaved(_) => {
                    ui.heading("Save your painting?");
                    match unsaved.as_slice() {
                        [name] => drop(ui.label(format!("The changes to {name} are not saved."))),
                        names => {
                            ui.label("There are changes that are not saved in:");
                            names.iter().for_each(|name| drop(ui.strong(name)));
                        }
                    }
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
                    if !export.codes.is_empty() {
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
                        egui::ScrollArea::vertical().id_salt("code").max_height(280.0).show(ui, |ui| {
                            ui.add(egui::Label::new(egui::RichText::new(export.snippet()).monospace()).extend());
                        });
                    }
                    for note in export.notes() {
                        ui.add_space(8.0);
                        ui.label(note);
                    }
                    if export.has_materials() {
                        ui.add_space(8.0);
                        ui.hyperlink_to("Full guide: materials in a mission", export::GUIDE)
                            .on_hover_text(export::GUIDE);
                    }
                }
                Dialog::DeleteLastLayer => {
                    let layers = self.open.as_ref().map_or(1, |open| open.canvas.document.layers().len());
                    let (which, them) = if layers == 1 { ("the only layer", "it") } else { ("every layer", "them") };
                    ui.heading(format!("Delete {which}?"));
                    ui.label(format!(
                        "Everything painted on {them} goes, and a new, empty layer is left. Undo brings {them} back."
                    ));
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
                Dialog::Recover(..)
                | Dialog::Profile(_)
                | Dialog::Share(_)
                | Dialog::OwnModel(_)
                | Dialog::Gif(_)
                | Dialog::SkinFolder(..)
                | Dialog::Report(..) => {
                    unreachable!("they have windows of their own")
                }
            }
            ui.add_space(8.0);
            let labels: &[&str] = match &dialog {
                Dialog::Unsaved(_) if unsaved.len() > 1 => &["Save all", "Don't save", "Cancel"],
                Dialog::Unsaved(_) => &["Save", "Don't save", "Cancel"],
                Dialog::Overwrite(..) => &["Replace", "Cancel"],
                Dialog::Exported(export) if export.codes.is_empty() => &["Open folder", "Close"],
                Dialog::Exported(_) => &["Copy the code", "Open folder", "Close"],
                Dialog::DeleteLastLayer => &["Delete", "Cancel"],
                Dialog::MadeGif(_) => &["Open folder", "Close"],
                Dialog::Update(_) => &["Update", "Not now"],
                Dialog::Crashed => &["Report a problem...", "Not now"],
                Dialog::Recover(..)
                | Dialog::Profile(_)
                | Dialog::Share(_)
                | Dialog::OwnModel(_)
                | Dialog::Gif(_)
                | Dialog::SkinFolder(..)
                | Dialog::Report(..) => {
                    unreachable!("they have windows of their own")
                }
            };
            ui.horizontal(|ui| answer = labels.iter().copied().find(|label| ui.button(*label).clicked()));
        });
        if answer.is_none() && shown.should_close() {
            return;
        }
        match (dialog, answer) {
            (Dialog::Unsaved(next), Some("Save" | "Save all")) => self.save_before(ctx, next),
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
        self.error = local_files::show_folder(folder).err().map(|error| format!("{error:#}"));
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
            _ => return self.error = Some("Drop one file at a time: a project, a model or a picture".into()),
        };
        self.log.write(&format!("Dropped {}", path.display()));
        if let Some(next) = Next::of_file(path) {
            self.request(ctx, next);
        } else if !is_picture(path) {
            let text = "is neither a project, a model nor a picture that can be read. Pictures can be";
            self.error = Some(format!("{} {text} {FORMATS}, but not videos", path.display()));
        } else if self.open.is_none() {
            self.error = Some("Open what you want to paint first, then drop the picture onto it".into());
        } else {
            match read_picture(path) {
                Ok(picture) => self.editor().take_picture(picture),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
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
        match Sharing::begin(share, &self.places.shared()) {
            Ok(sharing) => self.dialog = Some(Dialog::Share(sharing)),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn show_setup(&mut self, ctx: &egui::Context, mut setup: Box<Setup>) {
        match setup.show(ctx, &self.catalogue.files) {
            Some(Answer::Open) => self.use_setup(ctx, setup),
            Some(Answer::Cancel) => {}
            None => self.dialog = Some(Dialog::OwnModel(setup)),
        }
    }

    fn show_sharing(&mut self, ctx: &egui::Context, mut sharing: Sharing) {
        if sharing.show(ctx, &mut self.error) {
            self.dialog = Some(Dialog::Share(sharing));
        }
    }

    fn show_recovery(&mut self, ctx: &egui::Context, mut recovery: Recovery) {
        let report = "Puts together what helps to mend it. This question comes again after that";
        match recovery.show(ctx, PROJECT.program, self.has_crashed.then_some(report)) {
            Some(RecoveryAnswer::Report) => {
                self.has_crashed = false;
                self.report_problem(true);
            }
            Some(RecoveryAnswer::Recover(orphan)) => self.request(ctx, Next::Recover(orphan)),
            Some(RecoveryAnswer::Later) => {}
            Some(RecoveryAnswer::Failed(error)) => {
                self.error = Some(format!("{error:#}"));
                if !recovery.orphans.is_empty() {
                    self.dialog = Some(Dialog::Recover(recovery));
                }
            }
            None => self.dialog = Some(Dialog::Recover(recovery)),
        }
    }
}

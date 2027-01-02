//! The window: starting up, the toolbar and the panels.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use eframe::egui::{self, Event};
use egui_dock::{DockArea, DockState, Style, TabViewer};
use egui_phosphor::regular as icon;
use paint_core::Document;
use paint_ui::menus::Menus;
use paint_ui::remembered::Remembered;
use serde::{Deserialize, Serialize};

use crate::appearance::{Setup, Welcome};
use crate::autosave::About;
use crate::brushes::Brushes;
use crate::canvas::{Canvas, Kind, Tool, UNUSED};
use crate::catalogue::{Catalogue, Category, Object, Subject};
use crate::decals::Decals;
use crate::editor::{Editor, Scenery, Wish, staying_open};
use crate::family::Family;
use crate::game_files::GameFiles;
use crate::gpu::Gpu;
use crate::guided::{self, Guide};
use crate::job::Job;
use crate::kept::Kept;
use crate::live::{self, World};
use crate::local_data::Places;
use crate::log::{Log, Seen};
use crate::materials;
use crate::mesh::{PartState, SQUAD_LOGO, Slot};
use crate::model::{Display, Worn};
use crate::moving::PartKind;
use crate::open::Open;
use crate::palettes::Palettes;
use crate::panels_file::Arrangements;
use crate::report::Report;
use crate::settings::{SendTo, Settings, SettingsWindow};
use crate::shortcuts::{Action, Shortcut};
use crate::steam;
use crate::tabs::{self, Behind};
use crate::tasks::{Busy, Dialog, Next};
use crate::theme;
use crate::update::{self, Updates};
use crate::vehicle::{self, LOGO_SIZES, Vehicle};
use crate::views::Hover;
use crate::widgets::{
    Clicked, delete_button, list_button, list_row, paint_arrow, row_height, row_text, search_field, shortened, switch,
};

pub struct App {
    gpu: Arc<Gpu>,
    stage: Stage,
    /// Class to open once the game is read.
    open_first: Option<String>,
    places: Places,
    log: Rc<Log>,
    /// Whether the last session ended with a crash, or why there is no log; until that was told.
    log_start: Option<Result<bool>>,
    /// While the game cannot be read; otherwise it is a dialog.
    report: Option<Report>,
}

enum Stage {
    Reading(Job<Start>),
    Failed(String),
    Ready(Box<Workspace>),
}

/// What is read before anything can be done.
struct Start {
    catalogue: Catalogue,
    remembered: Kept<Remembered>,
    recent_projects: Vec<PathBuf>,
}

struct Workspace {
    dock: DockState<Tab>,
    /// Whose panels these are.
    setup: Setup,
    /// They were drawn, so that it is known where they are.
    is_dock_shown: bool,
    arrangements: Kept<Arrangements>,
    panels: Panels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Tab {
    Model,
    Uv,
    Layers,
    Slots,
    Material,
    Details,
    /// Only in the setup Painter.
    Brush,
}

pub struct Panels {
    pub gpu: Arc<Gpu>,
    pub catalogue: Arc<Catalogue>,
    pub search: String,
    /// What the list offers.
    pub subject: Subject,
    category: Option<Category>,
    /// The family in the list whose variants are shown.
    pub unfolded: Option<usize>,
    /// The start screen offers the list.
    pub choosing: bool,
    /// The tab in front; `None` for the start screen.
    pub open: Option<OpenVehicle>,
    /// How it is shown.
    pub display: Display,
    /// The other tabs, from the left, without the one in front, whose place among them is `place`.
    pub behind: Vec<Behind>,
    /// Where Send to game goes.
    pub world: World,
    pub place: usize,
    pub backpack: Backpack,
    pub tool: Tool,
    pub brushes: Brushes,
    pub palettes: Palettes,
    pub decals: Decals,
    pub error: Option<String>,
    /// What to do in the game now, until the next click.
    pub notice: Option<String>,
    pub places: Places,
    pub settings: Kept<Settings>,
    pub remembered: Kept<Remembered>,
    /// Those that the start screen offers.
    pub recent_projects: Vec<PathBuf>,
    pub log: Rc<Log>,
    pub seen: Seen,
    /// The last session ended with a crash, and nobody was asked about that yet.
    pub has_crashed: bool,
    pub settings_window: SettingsWindow,
    pub busy: Option<Busy>,
    pub dialog: Option<Dialog>,
    /// The user wants to choose another Arma 3 folder, and nothing stands in the way.
    pub pick_arma_folder: bool,
    /// The window may close without another question.
    pub may_close: bool,
    pub updates: Updates,
    /// The program was replaced by a newer one, which is started when this one ends.
    pub restart: bool,
    title: String,
    /// When a slider or a field last changed the document, until that is made a step to undo.
    pub unfinished: Option<f64>,
    wish: Option<Wish>,
    /// The window with the chosen layer's effects is open.
    pub effects_open: bool,
    pub guide: Guide,
    /// The window that asks for a style and a setup, until it is answered.
    pub welcome: Option<Welcome>,
    /// The panel Material is about the whole slot, and not about the chosen layers.
    pub whole_slot: bool,
    /// The panels are to go back to where they were at first.
    pub reset_panels: bool,
    /// The other one of the 3D and the UV view is to be seen.
    switch_view: bool,
}

/// The backpack that a soldier can wear while the uniform is painted: the one that was open last.
pub struct Backpack {
    class: String,
    pub shown: bool,
    loaded: Option<Arc<Worn>>,
}

impl Default for Backpack {
    fn default() -> Self {
        Self { class: "B_AssaultPack_blk".into(), shown: false, loaded: None }
    }
}

impl Backpack {
    pub fn choose(&mut self, class: &str) {
        *self = Self { class: class.into(), shown: self.shown, loaded: None };
    }

    pub fn worn(&self, vehicle: &Vehicle) -> Option<&Arc<Worn>> {
        self.loaded.as_ref().filter(|_| self.shown && vehicle.category.subject() == Subject::Uniform)
    }
}

pub type OpenVehicle = Open<Vehicle>;

impl App {
    pub fn new(ctx: &egui::Context, gpu: Gpu, open_first: Option<String>, places: Places) -> Self {
        theme::apply(ctx);
        // the window says so later when they are damaged
        theme::use_style(ctx, Kept::<Settings>::load(places.settings()).now.look.style);
        ctx.add_plugin(Menus::default());
        ctx.options_mut(|options| options.zoom_with_keyboard = false); // the settings have the size
        let (log, log_start) = Log::start(&places.data);
        log.write(&format!("ArmaLivery {}. {}", env!("CARGO_PKG_VERSION"), gpu.describe()));
        if let Err(error) = update::tidy(&places.program) {
            log.write(&format!("ERROR An update was not cleared up: {error:#}")); // it is tried again at the next start
        }
        Self {
            gpu: Arc::new(gpu),
            stage: Stage::Reading(read_game(ctx, &places)),
            open_first,
            places,
            log: Rc::new(log),
            log_start: Some(log_start),
            report: None,
        }
    }

    /// What goes on whether the window is seen or not.
    pub fn work_in_background(&mut self, ctx: &egui::Context) {
        let Stage::Ready(workspace) = &mut self.stage else { return };
        let pause = workspace.panels.settings.now.look.autosave();
        for open in workspace.panels.tabs_mut() {
            let (vehicle, project) = (&open.vehicle, open.project.as_ref().or(open.recovered_from.as_ref()));
            open.autosave.keep(ctx, &open.canvas.document, pause, || About {
                class: vehicle.class.clone(),
                name: vehicle.name.clone(),
                project: project.cloned(),
            });
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        if let Stage::Reading(job) = &self.stage
            && let Some(result) = job.finished()
        {
            self.stage = match result {
                Ok(start) => {
                    self.log.write(&format!("The game was read: {} classes", start.catalogue.objects.len()));
                    let (brushes, mut problems) = Brushes::load(ui.ctx(), self.places.brushes());
                    let (palettes, others) = Palettes::load(self.places.palettes());
                    problems.extend(others);
                    let arrangements = Kept::<Arrangements>::load(self.places.panels());
                    let mut panels =
                        Panels::new(self.gpu.clone(), start, self.places.clone(), brushes, palettes, self.log.clone());
                    match self.log_start.take() {
                        Some(Ok(has_crashed)) => panels.has_crashed = has_crashed,
                        Some(Err(error)) => problems.push(error),
                        None => {}
                    }
                    // a file, as when one is dropped on the program or opened with it, or else a class
                    if let Some(first) = self.open_first.take() {
                        match Next::of_file(Path::new(&first)) {
                            // what is kept of it must not depend on where the program was started from
                            Some(_) => match std::path::absolute(&first) {
                                Ok(path) => panels.request(ui.ctx(), Next::of_file(&path).expect("the same ending")),
                                Err(error) => panels.error = Some(format!("{first}: {error}")),
                            },
                            None => panels.request(ui.ctx(), Next::OpenClass(first)),
                        }
                    }
                    if panels.settings.now.updates.check {
                        panels.check_for_updates(ui.ctx(), false);
                    }
                    panels.offer_recovery();
                    if panels.error.is_none() {
                        let kept = [&panels.settings.problem, &panels.remembered.problem, &arrangements.problem];
                        let kept = kept.into_iter().flatten().cloned();
                        let first = problems.first().map(|problem| format!("{problem:#}"));
                        let told: Vec<_> = kept.chain(first).collect();
                        panels.error = (!told.is_empty()).then(|| told.join(". "));
                    }
                    let setup = panels.setup();
                    let dock = arrangements.now.of(setup);
                    Stage::Ready(Box::new(Workspace { dock, setup, is_dock_shown: false, arrangements, panels }))
                }
                Err(error) => {
                    self.log.write(&format!("ERROR The game could not be read: {error:#}"));
                    Stage::Failed(format!("{error:#}"))
                }
            };
        }
        let mut pick_folder = false;
        match &mut self.stage {
            Stage::Reading(_) => {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() / 3.0);
                    ui.spinner(); // also keeps the window looking for the result, should the work panic
                    ui.label("Reading the game's files...");
                });
            }
            Stage::Failed(error) => {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() / 3.0);
                    ui.heading("Arma 3 could not be read");
                    ui.label(error.as_str());
                    ui.add_space(12.0);
                    pick_folder = ui.button("Choose the Arma 3 folder...").clicked();
                    ui.add_space(12.0);
                    if ui.button("Report a problem...").clicked() {
                        match Report::gather(&self.places, &self.gpu, None) {
                            Ok(report) => self.report = Some(report),
                            Err(problem) => *error = format!("{error}\nThere is no report: {problem:#}"),
                        }
                    }
                });
                self.report.take_if(|report| !report.show(ui.ctx()));
            }
            Stage::Ready(workspace) => pick_folder = workspace.show(ui),
        }
        if pick_folder && let Some(folder) = rfd::FileDialog::new().set_title("Choose the Arma 3 folder").pick_folder()
        {
            match (use_folder(self.places.settings(), folder), &mut self.stage) {
                (Ok(()), stage) => {
                    if let Stage::Ready(workspace) = stage {
                        workspace.keep_panels();
                        workspace.panels.close_all(); // the question about their changes came first
                    }
                    *stage = Stage::Reading(read_game(ui.ctx(), &self.places));
                }
                // a wrong pick must not close what is open
                (Err(error), Stage::Ready(workspace)) => workspace.panels.error = Some(format!("{error:#}")),
                (Err(error), stage) => *stage = Stage::Failed(format!("{error:#}")),
            }
        }
    }

    #[cfg(test)]
    pub fn panels(&mut self) -> Option<&mut Panels> {
        match &mut self.stage {
            Stage::Failed(error) => panic!("{error}"),
            Stage::Reading(_) => None,
            Stage::Ready(workspace) => Some(&mut workspace.panels),
        }
    }

    #[cfg(test)]
    pub fn opened(&self) -> Option<&OpenVehicle> {
        match &self.stage {
            Stage::Ready(workspace) => workspace.panels.open.as_ref(),
            Stage::Reading(_) | Stage::Failed(_) => None,
        }
    }
}

impl eframe::App for App {
    /// Also called while the window is minimised, when it can be closed from the taskbar.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.work_in_background(ctx);
        if let Stage::Ready(workspace) = &mut self.stage
            && ctx.input(|input| input.viewport().close_requested())
        {
            workspace.panels.closing(ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self) {
        if let Stage::Ready(workspace) = &mut self.stage {
            workspace.keep_panels();
            workspace.panels.leave();
            // after that, as the new one looks for autosaves that nobody holds
            if workspace.panels.restart
                && let Err(error) = update::restart(&self.places.program)
            {
                let dialog = rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("ArmaLivery");
                dialog.set_description(format!("{error:#}")).show();
            }
        }
    }
}

fn read_game(ctx: &egui::Context, places: &Places) -> Job<Start> {
    let (settings, index, remembered) = (places.settings(), places.index.clone(), places.remembered());
    Job::start(ctx, move || {
        // the window says so when they are damaged
        let folder = match Kept::<Settings>::load(settings).now.arma_folder {
            Some(folder) => folder,
            None => steam::find_arma()?,
        };
        steam::check_arma_folder(&folder)?;
        let catalogue = Catalogue::load(GameFiles::index(&folder, &index)?)?;
        // not in the window's thread: a drive that is away can take long to answer
        let remembered = Kept::<Remembered>::load(remembered);
        Ok(Start { catalogue, recent_projects: remembered.now.projects_there(), remembered })
    })
}

fn use_folder(settings: PathBuf, folder: PathBuf) -> Result<()> {
    steam::check_arma_folder(&folder)?;
    let mut settings = Kept::<Settings>::load(settings);
    settings.now.arma_folder = Some(folder);
    settings.save()
}

/// Width of the strip with the tools.
const TOOLS: f32 = 72.0;
/// The same with icons only.
const SLIM_TOOLS: f32 = 46.0;
/// The size of the list of models as a menu.
const LIST: egui::Vec2 = egui::vec2(380.0, 560.0);
/// Said of a click with the fill tool beside everything on a texture.
const UNUSED_SPACE: &str =
    "Unused space: nothing that is shown has this place. Click a part of the texture, or press Fill whole slot.";
const OWN_MODEL: &str = "For mod makers: paint a .p3d that you made or have permission to use";
/// Letters of the model's name in the bar.
const LONGEST_NAME: usize = 26;

impl Workspace {
    /// Returns whether the user wants to pick another Arma 3 folder.
    fn show(&mut self, ui: &mut egui::Ui) -> bool {
        let panels = &mut self.panels;
        panels.finish_work(ui.ctx());
        panels.finish_update_check();
        panels.load_extras(ui.ctx());
        if ui.input(|input| input.pointer.any_pressed()) {
            panels.notice = None;
        }
        if !panels.is_blocked() {
            panels.take_dropped(ui.ctx());
            panels.shortcuts(ui);
        }
        if panels.open.is_none() {
            if !panels.behind.is_empty() {
                show_tabs(ui, panels);
            }
            if panels.setup() == Setup::Guided && panels.choosing {
                show_steps(ui, panels);
            }
            egui::Panel::bottom("readout").show(ui, |ui| panels.readout(ui));
            egui::CentralPanel::default().show(ui, |ui| panels.start_screen(ui));
            panels.show_settings(ui.ctx());
            panels.look_after_menus(ui.ctx());
            panels.show_dialogs(ui.ctx());
            panels.finish_frame(ui.ctx());
            return std::mem::take(&mut panels.pick_arma_folder);
        }
        egui::Panel::top("toolbar").show(ui, |ui| panels.toolbar(ui));
        show_tabs(ui, panels);
        let setup = panels.setup();
        match setup {
            Setup::Standard => drop(egui::Panel::top("options").show(ui, |ui| panels.tool_options(ui))),
            Setup::Painter => {}
            Setup::Guided => show_steps(ui, panels),
        }
        egui::Panel::bottom("readout").show(ui, |ui| panels.readout(ui));
        match setup {
            Setup::Standard => tool_strip(ui, TOOLS, |ui| panels.editor().tools(ui)),
            Setup::Painter => tool_strip(ui, SLIM_TOOLS, |ui| panels.editor().slim_tools(ui)),
            Setup::Guided => {
                let frame = egui::Frame::side_top_panel(ui.style()).inner_margin(0);
                let side = egui::Panel::left("guide").resizable(false).exact_size(guided::WIDTH).frame(frame);
                side.show(ui, |ui| panels.guide(ui));
                let frame = egui::Frame::side_top_panel(ui.style()).inner_margin(8);
                let side = egui::Panel::right("guided layers").resizable(false).exact_size(guided::LAYERS).frame(frame);
                side.show(ui, |ui| {
                    ui.strong("Layers");
                    ui.separator();
                    panels.layers(ui);
                });
            }
        }
        if panels.tool.kind != Kind::Transform {
            panels.editor().end_transform(Canvas::apply_transform); // another tool was chosen
        }
        if setup == Setup::Guided {
            let frame = egui::Frame::central_panel(ui.style()).inner_margin(6);
            egui::CentralPanel::no_frame().frame(frame).show(ui, |ui| panels.model(ui));
        } else {
            self.show_dock(ui, setup);
        }
        let panels = &mut self.panels;
        panels.editor().effects(ui.ctx());
        panels.editor().finish_change(ui.ctx());
        panels.show_settings(ui.ctx());
        panels.look_after_menus(ui.ctx());
        panels.show_dialogs(ui.ctx());
        if let Some(open) = &mut panels.open {
            if open.is_selection_outdated() {
                ui.ctx().request_repaint(); // it changed in this frame, and is marked in the next one
            }
            // before egui draws this frame, so that paint is seen at once
            open.canvas.upload(&panels.gpu, &open.vehicle);
            open.vehicle.show_materials(&panels.gpu, &open.canvas.document);
        }
        panels.finish_frame(ui.ctx());
        std::mem::take(&mut panels.pick_arma_folder)
    }
}

impl Workspace {
    /// The panels that can be moved.
    fn show_dock(&mut self, ui: &mut egui::Ui, setup: Setup) {
        if self.setup != setup {
            self.keep_panels();
            (self.dock, self.setup) = (self.arrangements.now.of(setup), setup);
            self.is_dock_shown = false;
        }
        if std::mem::take(&mut self.panels.reset_panels) {
            self.arrangements.now.set(setup, None);
            self.dock = self.arrangements.now.of(setup);
        }
        if std::mem::take(&mut self.panels.switch_view) {
            self.switch_view();
        }
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let mut style = Style::from_egui(ui.style());
            style.tab.tab_body.inner_margin = 6.into();
            DockArea::new(&mut self.dock)
                .style(style)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .show_inside(ui, &mut self.panels);
        });
        self.is_dock_shown = true;
    }

    /// Brings the UV view to the front where the 3D view is, and the other way round.
    fn switch_view(&mut self) {
        let is_in_front = |tab| {
            let path = self.dock.find_tab(&tab)?;
            Some(self.dock.leaf(path.node_path()).ok()?.active == path.tab)
        };
        let hidden = if is_in_front(Tab::Model) == Some(false) { Tab::Model } else { Tab::Uv };
        if let Some(path) = self.dock.find_tab(&hidden) {
            // it was just found
            self.dock.set_active_tab(path).expect("a tab that is there");
        }
    }

    /// Notes where the panels are now. The program goes on without that, as it is only about their places.
    fn keep_panels(&mut self) {
        if !self.is_dock_shown {
            return;
        }
        self.arrangements.now.set(self.setup, Some(self.dock.clone()));
        if let Err(error) = self.arrangements.save() {
            self.panels.log.write(&format!("ERROR {error:#}"));
        }
    }
}

fn tool_strip(ui: &mut egui::Ui, width: f32, show: impl FnOnce(&mut egui::Ui)) {
    let frame = egui::Frame::side_top_panel(ui.style()).inner_margin(4);
    egui::Panel::left("tools").resizable(false).exact_size(width).frame(frame).show(ui, show);
}

fn show_steps(ui: &mut egui::Ui, panels: &mut Panels) {
    egui::Panel::top("steps").exact_size(guided::BAR).show(ui, |ui| panels.steps_bar(ui));
}

fn show_tabs(ui: &mut egui::Ui, panels: &mut Panels) {
    let strip = egui::Panel::top("project tabs").exact_size(tabs::HEIGHT).frame(egui::Frame::NONE);
    strip.show(ui, |ui| panels.tab_strip(ui));
}

impl TabViewer for Panels {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::unique(*tab)
    }

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        match tab {
            Tab::Model => "3D",
            Tab::Uv => "UV",
            Tab::Layers => "Layers",
            Tab::Slots => "Slots",
            Tab::Material => "Material",
            Tab::Details => "Details",
            Tab::Brush => "Colour and brush",
        }
        .into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::Model => self.model(ui),
            Tab::Uv => self.uv(ui),
            Tab::Layers => self.layers(ui),
            Tab::Slots => self.slots(ui),
            Tab::Material => self.material(ui),
            Tab::Details => self.details(ui),
            Tab::Brush => self.brush(ui),
        }
    }

    fn is_closeable(&self, _tab: &Tab) -> bool {
        false
    }

    fn scroll_bars(&self, _tab: &Tab) -> [bool; 2] {
        [false, false]
    }
}

impl Panels {
    fn new(gpu: Arc<Gpu>, start: Start, places: Places, brushes: Brushes, palettes: Palettes, log: Rc<Log>) -> Self {
        let Start { catalogue, remembered, recent_projects } = start;
        // nothing was painted or set up so far
        let is_new = !places.settings().exists() && !places.remembered().exists();
        let settings = Kept::<Settings>::load(places.settings());
        let mut panels = Self {
            gpu,
            catalogue: Arc::new(catalogue),
            search: String::new(),
            subject: Subject::Vehicle,
            category: None,
            unfolded: None,
            choosing: false,
            open: None,
            display: Display::default(),
            world: settings.now.send_to.world,
            behind: Vec::new(),
            place: 0,
            backpack: Backpack::default(),
            tool: Tool::default(),
            brushes,
            palettes,
            decals: Decals::new(places.decals()),
            error: None,
            notice: None,
            settings,
            remembered,
            recent_projects,
            log,
            seen: Seen::default(),
            has_crashed: false,
            settings_window: SettingsWindow::default(),
            places,
            busy: None,
            dialog: None,
            pick_arma_folder: false,
            may_close: false,
            updates: Updates::default(),
            restart: false,
            title: String::new(),
            unfinished: None,
            wish: None,
            effects_open: false,
            guide: Guide::default(),
            welcome: None,
            whole_slot: false,
            reset_panels: false,
            switch_view: false,
        };
        panels.welcome(is_new);
        panels
    }

    /// What is noted once everything of a frame has happened.
    fn finish_frame(&mut self, ctx: &egui::Context) {
        self.remember_painting();
        self.keep_log();
        self.update_title(ctx);
        if !self.is_blocked() && ctx.input(|input| !input.raw.hovered_files.is_empty()) {
            let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop"));
            let (painter, rect) = (ctx.layer_painter(layer), ctx.content_rect());
            painter.rect_filled(rect, 0.0, egui::Color32::from_black_alpha(170));
            let text = "Drop a project or a model of your own to open it, or a picture to put it on the model";
            let font = egui::FontId::proportional(22.0);
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, text, font, egui::Color32::WHITE);
        }
    }

    /// What went wrong in the menus of palettes and decals, and what is to be shared from any menu.
    fn look_after_menus(&mut self, ctx: &egui::Context) {
        if let Some(problem) = self.palettes.problem.take().or_else(|| self.decals.problem.take()) {
            self.error = Some(format!("{problem:#}"));
        }
        let share = self.brushes.share.take().or_else(|| self.palettes.share.take());
        if let Some(share) = share.or_else(|| self.decals.share.take()) {
            egui::Popup::close_all(ctx);
            self.offer_to_share(&share);
        }
    }

    /// What the views show only on demand.
    fn load_extras(&mut self, ctx: &egui::Context) {
        let Some(open) = &mut self.open else { return };
        // the pictures of the last frame may still hold the vehicle
        match Arc::get_mut(&mut open.vehicle) {
            Some(vehicle) => {
                if vehicle.pose(&self.gpu, &self.display) {
                    open.canvas.pose(vehicle, &self.display);
                    open.shared = None;
                    open.hover = None;
                }
            }
            None => ctx.request_repaint(),
        }
        if self.display.shared {
            open.find_shared(&self.gpu);
        }
        open.show_selection(&self.gpu);
        let backpack = &mut self.backpack;
        let is_wanted = backpack.shown && open.vehicle.category.subject() == Subject::Uniform;
        if is_wanted && backpack.loaded.is_none() {
            match vehicle::worn(&self.catalogue, &self.gpu, &backpack.class) {
                Ok(worn) => backpack.loaded = Some(Arc::new(worn)),
                Err(error) => {
                    backpack.shown = false;
                    self.error = Some(format!("The backpack cannot be worn: {error:#}"));
                }
            }
        }
    }

    fn shortcuts(&mut self, ui: &egui::Ui) {
        // the numbers of the layers must stay what they are while one is dragged
        let is_dragging = egui::DragAndDrop::has_any_payload(ui.ctx());
        if ui.text_edit_focused() || self.settings_window.takes_keys() || is_dragging {
            return;
        }
        for event in ui.input(|input| input.events.clone()) {
            let Some(action) = Shortcut::of(&event).and_then(|key| self.settings.now.shortcuts.action(key)) else {
                continue;
            };
            // these would take what is in the middle of a drag as it is, or put it back
            let is_painting = self.open.as_ref().is_some_and(|open| open.canvas.is_painting());
            if is_painting
                && matches!(
                    action,
                    Action::Open
                        | Action::Save
                        | Action::SaveAs
                        | Action::Export
                        | Action::ExportGif
                        | Action::SendToGame
                        | Action::NewTab
                        | Action::CloseTab
                        | Action::NextTab
                        | Action::PreviousTab
                        | Action::Apply
                )
            {
                continue;
            }
            let is_repeated = matches!(event, Event::Key { repeat: true, .. });
            if !is_repeated
                || matches!(action, Action::SmallerBrush | Action::LargerBrush | Action::Undo | Action::Redo)
            {
                self.act(ui.ctx(), action);
            }
            if self.is_blocked() {
                return; // what follows was meant for after the answer
            }
        }
    }

    /// What the shared panels work on.
    pub fn editor(&mut self) -> Editor<'_, Vehicle> {
        Editor {
            program: "ArmaLivery",
            open: self.open.as_mut(),
            display: &mut self.display,
            tool: &mut self.tool,
            brushes: &mut self.brushes,
            palettes: &mut self.palettes,
            decals: &mut self.decals,
            shortcuts: &self.settings.now.shortcuts,
            recent: &self.remembered.now.colours,
            error: &mut self.error,
            unfinished: &mut self.unfinished,
            effects_open: &mut self.effects_open,
            wish: &mut self.wish,
        }
    }

    pub fn step(&mut self, step: impl FnOnce(&mut Document)) {
        self.editor().step(step);
    }

    /// Does what the shared panels leave to the program.
    pub fn grant_wish(&mut self, ctx: &egui::Context) {
        match self.wish.take() {
            Some(Wish::DeleteLastLayer) => self.dialog = Some(Dialog::DeleteLastLayer),
            Some(Wish::ShowModel(model, view)) => match self.variant_with(&model) {
                Some(class) => self.switch_variant(ctx, &class, Some(view)),
                None => self.error = Some("The variant that it was placed on is not in the list".into()),
            },
            None => {}
        }
    }

    fn act(&mut self, ctx: &egui::Context, action: Action) {
        if !matches!(action, Action::SmallerBrush | Action::LargerBrush) {
            self.log.write(&format!("Key for {action:?}"));
        }
        match action {
            Action::Open => self.choose_project(ctx),
            Action::Settings => self.settings_window.is_open = true,
            Action::CloseTab => self.request(ctx, Next::CloseTab(self.place)),
            Action::NextTab => self.step_tab(1),
            Action::PreviousTab => self.step_tab(-1),
            _ if self.open.is_none() => {}
            Action::Undo => self.undo(Document::undo),
            Action::Redo => self.undo(Document::redo),
            Action::Save => self.save(ctx, false, None),
            Action::SaveAs => self.save(ctx, true, None),
            Action::Export => self.choose_export(ctx),
            Action::SendToGame => self.send_to_game(ctx),
            Action::ExportGif => self.choose_gif(),
            Action::NewTab => self.new_tab(),
            Action::SwitchView => self.switch_view = true,
            _ => {
                self.editor().act(ctx, action);
                self.grant_wish(ctx);
            }
        }
    }

    /// The row with the settings of the tool in hand.
    fn tool_options(&mut self, ui: &mut egui::Ui) {
        self.editor().tool_options_with(ui, |editor, ui| editor.fill_slot_button(ui));
        self.grant_wish(ui.ctx());
    }

    /// The same as a panel.
    fn brush(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            self.editor().tool_panel(ui, |editor, ui| editor.fill_slot_button(ui));
        });
        self.grant_wish(ui.ctx());
    }

    fn layers(&mut self, ui: &mut egui::Ui) {
        self.editor().layers(ui);
        self.grant_wish(ui.ctx());
    }

    /// The row over the 3D view: from where and what it shows.
    fn view_options(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            self.editor().view_buttons(ui);
            let hidden = "Parts the game hides on a freshly spawned vehicle, such as weapons and optional equipment";
            self.editor().show_button(ui, Some(hidden));
            self.editor().materials_button(ui, "Send to game shows the real look.");
            let Some(open) = &self.open else { return };
            if !open.vehicle.rig.parts.is_empty() {
                let parts = &mut self.display.parts;
                let (button, _) = staying_open("Parts").ui(ui, |ui| parts_menu(ui, &open.vehicle, parts));
                button.on_hover_text("Open doors and hatches, or take off light bars, bumpers and the like");
            }
            let is_uniform = open.vehicle.category.subject() == Subject::Uniform;
            self.editor().shared_button(ui, "both sleeves");
            if is_uniform {
                switch(ui, &mut self.backpack.shown, "Backpack").on_hover_text(format!(
                    "Wear {} in grey, to see what it covers. Open another backpack to wear that one.",
                    self.backpack.class
                ));
            }
        });
    }

    fn model(&mut self, ui: &mut egui::Ui) {
        self.view_options(ui);
        self.with_scenery(|editor, scenery| editor.model(ui, scenery));
    }

    fn uv(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &self.open else { return };
        let title = slot_title(&open.vehicle, open.slot);
        self.with_scenery(|editor, scenery| editor.uv(ui, &title, scenery));
        // nothing went wrong: most textures have places that the model does not use
        if self.error.take_if(|error| error == UNUSED).is_some() {
            self.notice = Some(UNUSED_SPACE.into());
        }
    }

    fn with_scenery(&mut self, show: impl FnOnce(&mut Editor<'_, Vehicle>, &Scenery<'_>)) {
        let worn = self.open.as_ref().and_then(|open| self.backpack.worn(&open.vehicle)).cloned();
        let settings = self.settings.now.clone();
        let background = settings.look.background();
        let scenery = Scenery { mouse: &settings.mouse, background, worn: worn.as_ref() };
        show(&mut self.editor(), &scenery);
    }

    /// A tooltip that ends with the key for it.
    pub fn hint(&self, text: &str, action: Action) -> String {
        self.settings.now.shortcuts.hint(text, action)
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            self.file_menu(ui);
            ui.separator();
            let document = self.open.as_ref().map(|open| &open.canvas.document);
            let (can_undo, can_redo) = document.map_or((false, false), |d| (d.can_undo(), d.can_redo()));
            if ui
                .add_enabled(can_undo, egui::Button::new(icon::ARROW_U_UP_LEFT))
                .on_hover_text(self.hint("Undo the last change", Action::Undo))
                .clicked()
            {
                self.undo(Document::undo);
            }
            if ui
                .add_enabled(can_redo, egui::Button::new(icon::ARROW_U_UP_RIGHT))
                .on_hover_text(self.hint("Redo: do it again", Action::Redo))
                .clicked()
            {
                self.undo(Document::redo);
            }
            ui.separator();
            let name = self.open.as_ref().map_or("Choose a model", |open| &open.vehicle.name);
            // what comes after it must stay in the window
            let short = shortened(name, LONGEST_NAME);
            let button = list_button(ui, &short, LIST.x, |ui| {
                ui.set_height(LIST.y.min(ui.ctx().content_rect().height() - 100.0));
                self.object_list(ui);
            });
            button.on_hover_text("Paint another vehicle, uniform or backpack, in a tab of its own");
            self.variants_button(ui);
            self.colours_button(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let hint = "Show everything that is open in the running game: in a test mission that ArmaLivery makes";
                let label = (icon::PAPER_PLANE_TILT, "Send to game");
                let button = ui.add_enabled(self.can_send(), egui::Button::new(label).selected(true));
                let button = button.on_disabled_hover_text(live::NOT_OWN);
                if button.on_hover_text(self.hint(hint, Action::SendToGame)).clicked() {
                    self.send_to_game(ui.ctx());
                }
                self.map_button(ui);
                ui.separator();
                let hint = "Write the files for a mission or a server, to use or to send";
                let hint = self.hint(hint, Action::Export);
                if ui.button((icon::EXPORT, "Export...")).on_hover_text(hint).clicked() {
                    self.choose_export(ui.ctx());
                }
                self.update_button(ui);
            });
        });
    }

    /// The menu with the maps to send to.
    fn map_button(&mut self, ui: &mut egui::Ui) {
        if !self.can_send() {
            return;
        }
        let mut remember = self.settings.now.send_to.remember;
        let label = format!("{} {}", self.world.name(), icon::CARET_DOWN);
        let (button, _) = staying_open(&label).ui(ui, |ui| {
            for world in World::ALL {
                ui.radio_value(&mut self.world, world, world.in_editor()).on_hover_text(world.hint());
            }
            ui.separator();
            ui.checkbox(&mut remember, "Remember the last one").on_hover_text(
                "ArmaLivery starts with the map that was used last. Otherwise it starts with Virtual Reality",
            );
        });
        button.on_hover_text("The map that Send to game uses. Each has a test mission of its own");
        let send_to = SendTo { remember, world: if remember { self.world } else { World::default() } };
        if send_to != self.settings.now.send_to {
            self.settings.now.send_to = send_to;
            self.error = self.settings.save().err().map(|error| format!("{error:#}"));
        }
    }

    /// What is done with the whole project, and what is rarely wanted.
    fn file_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("File", |ui| {
            let mut chosen = None;
            for (label, action, hint) in [
                ("New tab", Action::NewTab, "Open something else as well"),
                ("Open...", Action::Open, "Open a project, in a tab of its own"),
                ("Save", Action::Save, "Save the project"),
                ("Save as...", Action::SaveAs, "Save it as another file"),
                (
                    "Export...",
                    Action::Export,
                    "Write the painted textures, the materials and the code for a mission, to use or to send",
                ),
                ("Export GIF...", Action::ExportGif, "Save a looping picture of it turning round once"),
                ("Close tab", Action::CloseTab, "It asks first if something is not saved"),
                ("Settings", Action::Settings, "Keys, the Arma 3 folder and profile, the mouse, the look, autosave"),
            ] {
                if action == Action::Settings {
                    ui.separator();
                }
                let key = self.settings.now.shortcuts.of(action).map_or(String::new(), |key| key.to_string());
                if ui.add(egui::Button::new(label).shortcut_text(key)).on_hover_text(hint).clicked() {
                    chosen = Some(action);
                }
            }
            let model = ui.button("Open your own model...").on_hover_text(OWN_MODEL).clicked();
            self.report_button(ui);
            if model {
                self.choose_model(ui.ctx());
            }
            match chosen {
                Some(Action::Open) => self.choose_project(ui.ctx()),
                Some(Action::Save) => self.save(ui.ctx(), false, None),
                Some(Action::SaveAs) => self.save(ui.ctx(), true, None),
                Some(Action::Export) => self.choose_export(ui.ctx()),
                Some(Action::ExportGif) => self.choose_gif(),
                Some(Action::NewTab) => self.new_tab(),
                Some(Action::CloseTab) => self.request(ui.ctx(), Next::CloseTab(self.place)),
                Some(Action::Settings) => self.settings_window.is_open = true,
                _ => {}
            }
        });
    }

    /// Next to the name of what is open: the others that are painted together with it.
    fn variants_button(&mut self, ui: &mut egui::Ui) {
        let catalogue = self.catalogue.clone();
        let Some(object) = self.open.as_ref().and_then(|open| catalogue.object(&open.vehicle.class).ok()) else {
            return;
        };
        let variants: Vec<_> = catalogue.variants(object).collect();
        if variants.iter().all(|variant| variant.class == object.class) {
            return;
        }
        let button = list_button(ui, &format!("{} variants", variants.len()), LIST.x, |ui| {
            ui.weak("They share paint where they share a texture. What only one of them has is kept for it.");
            let height = row_height(ui);
            egui::ScrollArea::vertical().max_height(LIST.y).show(ui, |ui| {
                for variant in variants {
                    let row = object_row(ui, variant, None, variant.class == object.class, None, height);
                    if row.is_some() {
                        self.choose(ui.ctx(), variant);
                        ui.close();
                    }
                }
            });
        });
        button.on_hover_text("Go on with this painting on another variant");
    }

    /// After the variants: the colours that the game has for what is open.
    fn colours_button(&mut self, ui: &mut egui::Ui) {
        let catalogue = self.catalogue.clone();
        let Some(object) = self.open.as_ref().and_then(|open| catalogue.object(&open.vehicle.class).ok()) else {
            return;
        };
        let family = &catalogue.families[object.family];
        let current = &family.colours[object.colour].name;
        if family.colour_count() < 2 {
            return;
        }
        let label = if current.is_empty() { "Colour".into() } else { format!("Colour: {}", shortened(current, 14)) };
        let button = list_button(ui, &label, LIST.x, |ui| {
            ui.weak("What you painted stays. The game's textures under it change to the colour you choose.");
            let height = row_height(ui);
            egui::ScrollArea::vertical().max_height(LIST.y).show(ui, |ui| {
                for (number, colour) in family.colours.iter().enumerate() {
                    let is_current = number == object.colour;
                    let shown = if is_current { Some(object) } else { catalogue.in_colour(object, number) };
                    let Some(shown) = shown else { continue };
                    let row = object_row(ui, shown, Some(&colour.name), is_current, None, height);
                    if row.is_some() && !is_current {
                        self.choose(ui.ctx(), shown);
                        ui.close();
                    }
                }
            });
        });
        button.on_hover_text(format!("{current}: go on with this painting on another of the game's colours"));
    }

    /// Goes on with it as another variant or colour of what is open, or opens it in a tab of its own.
    fn choose(&mut self, ctx: &egui::Context, object: &Object) {
        if self.is_variant(&object.class) {
            self.switch_variant(ctx, &object.class, None);
        } else {
            self.request(ctx, Next::OpenClass(object.class.clone()));
        }
    }

    fn report_button(&mut self, ui: &mut egui::Ui) {
        let hint = "Puts what helps to find a bug into one file for GitHub. You see what is in it first";
        if ui.button("Report a problem...").on_hover_text(hint).clicked() {
            self.report_problem(false);
        }
    }

    /// Why one of the tabs has no autosave.
    pub fn autosave_problem(&self) -> Option<&String> {
        self.tabs().find_map(|(_, open)| open.autosave.problem.as_ref())
    }

    /// Says what is open and whether it has unsaved changes.
    fn update_title(&mut self, ctx: &egui::Context) {
        let title = match &self.open {
            Some(open) => {
                let mark = if open.canvas.document.has_unsaved_changes() { "*" } else { "" };
                let file = open.project.as_ref().and_then(|path| path.file_name());
                let file = file.map(|name| format!("{} - ", name.to_string_lossy())).unwrap_or_default();
                format!("{mark}{file}{} ({}) - ArmaLivery", open.vehicle.name, open.vehicle.class)
            }
            None => "ArmaLivery".into(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// The bottom line: an error, or what the pointer is on.
    fn readout(&self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if let Some(problem) = self.autosave_problem() {
                ui.colored_label(ui.visuals().error_fg_color, format!("Autosave does not work: {problem}"));
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            } else if let Some(notice) = &self.notice {
                ui.add(egui::Label::new(egui::RichText::new(notice).strong()).truncate());
            } else if let Some(note) = self.open.as_ref().and_then(|open| open.canvas.placing_note(&self.tool)) {
                ui.colored_label(ui.visuals().warn_fg_color, note);
            } else if self.open.as_ref().is_some_and(|open| open.canvas.is_object_shared(&self.tool)) {
                let text = "Both sides use the same place on the texture here, so it is mirrored on the other side, in \
                            the game as well. Shared, over the 3D view, shows where that is.";
                ui.colored_label(ui.visuals().warn_fg_color, text);
            } else if let Some(text) = self.open.as_ref().and_then(|open| describe_hover(open, &self.display)) {
                ui.add(egui::Label::new(text).truncate());
            } else {
                let hint = format!(
                    "Left: paint. Alt+left: take the colour. Alt+right drag: brush size. {}. Wheel: zoom to the pointer. Right click: show the slot.",
                    self.settings.now.mouse.buttons.describe()
                );
                ui.add(egui::Label::new(egui::RichText::new(if self.open.is_some() { hint.as_str() } else { "" }).weak()).truncate());
            }
        });
    }

    pub fn object_list(&mut self, ui: &mut egui::Ui) {
        search_field(ui, &mut self.search, "Search name, class or faction");
        ui.horizontal(|ui| {
            for (subject, label) in Subject::ALL {
                if ui.selectable_value(&mut self.subject, subject, label).changed() {
                    self.category = None;
                }
            }
        });
        // not a menu: that would close the one the list is in
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.category, None, "All");
            for &category in self.subject.categories() {
                ui.selectable_value(&mut self.category, Some(category), category.label());
            }
        });
        let catalogue = self.catalogue.clone();
        let offered = catalogue.objects.iter().filter(|object| {
            object.category.subject() == self.subject
                && self.category.is_none_or(|category| object.category == category)
        });
        let search = self.search.trim().to_lowercase();
        // variants are in one family, except where only some of them are what was searched for
        let mut families: BTreeMap<usize, Vec<&Object>> = BTreeMap::new();
        for object in offered.clone().filter(|object| is_wanted(object, &search)) {
            families.entry(object.family).or_default().push(object);
        }
        let mut found = Vec::new();
        for (number, objects) in families {
            let family = &catalogue.families[number];
            let is_whole = objects.len() > 1 && objects.len() == family.members.len();
            if is_whole {
                found.push(Row::Family(number, family));
            }
            if !is_whole || self.unfolded == Some(number) {
                found.extend(objects.into_iter().map(if is_whole { Row::Variant } else { Row::Object }));
            }
        }
        let count = found.iter().filter(|row| !matches!(row, Row::Variant(_))).count();
        ui.weak(format!("{count} found"));

        let mut rows = Vec::new();
        // a search is for one of all
        if search.is_empty() {
            let Remembered { favourites, painted, .. } = &self.remembered.now;
            for (title, classes) in [("Favourites", favourites), ("Painted last", painted)] {
                let objects: Vec<_> =
                    classes.iter().filter_map(|class| offered.clone().find(|object| object.class == *class)).collect();
                if !objects.is_empty() {
                    rows.push(Row::Title(title));
                    rows.extend(objects.into_iter().map(Row::Object));
                }
            }
            if !rows.is_empty() {
                rows.push(Row::Title("All"));
            }
        }
        rows.extend(found);

        let current = self.open.as_ref().map(|open| open.vehicle.class.clone());
        let row_height = row_height(ui);
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, row_height, rows.len(), |ui, shown| {
            for row in &rows[shown] {
                let (object, indent) = match row {
                    Row::Object(object) => (object, 0.0),
                    Row::Variant(object) => (object, INDENT),
                    Row::Family(number, family) => {
                        let is_open = self.unfolded == Some(*number);
                        if family_row(ui, family, is_open, row_height) {
                            self.unfolded = (!is_open).then_some(*number);
                        }
                        continue;
                    }
                    Row::Title(title) => {
                        let size = egui::vec2(ui.available_width(), row_height);
                        let layout = egui::Layout::left_to_right(egui::Align::Max);
                        ui.allocate_ui_with_layout(size, layout, |ui| {
                            ui.set_min_height(row_height);
                            ui.strong(*title);
                        });
                        continue;
                    }
                };
                let is_current = current.as_deref() == Some(&object.class);
                let is_favourite = self.remembered.now.is_favourite(&object.class);
                let clicked = ui.horizontal(|ui| {
                    ui.add_space(indent);
                    object_row(ui, object, None, is_current, Some(is_favourite), row_height)
                });
                match clicked.inner {
                    Some(Clicked::Row) => {
                        self.choose(ui.ctx(), object);
                        ui.close();
                    }
                    Some(Clicked::Star) => self.toggle_favourite(&object.class),
                    None => {}
                }
            }
        });
    }

    /// What there is while nothing is open.
    fn start_screen(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            if self.choosing {
                ui.set_max_width(LIST.x * 1.4);
                ui.horizontal(|ui| {
                    if ui.button("Back").clicked() {
                        self.choosing = false;
                        self.guide.is_tutorial = false;
                    }
                    ui.label("What do you want to paint?");
                });
                ui.add_space(4.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| self.object_list(ui));
                return;
            }
            ui.add_space(ui.available_height() / 8.0);
            ui.heading("ArmaLivery");
            ui.weak("Paint the vehicles, uniforms and backpacks of Arma 3");
            ui.small(concat!("Version ", env!("CARGO_PKG_VERSION")));
            ui.add_space(20.0);
            let button = |ui: &mut egui::Ui, label| ui.add(egui::Button::new(label).min_size([220.0, 36.0].into()));
            if button(ui, "New").on_hover_text("Choose what to paint").clicked() {
                self.choosing = true;
            }
            let hint = self.hint("Go on with a saved one", Action::Open);
            if button(ui, "Open project...").on_hover_text(hint).clicked() {
                self.choose_project(ui.ctx());
            }
            if button(ui, "Open your own model...").on_hover_text(OWN_MODEL).clicked() {
                self.choose_model(ui.ctx());
            }
            let hint = "Paint a first livery in five steps. Your own setup comes back when you leave it";
            if button(ui, "Guided tutorial").on_hover_text(hint).clicked() {
                self.start_tutorial();
            }
            ui.add_space(20.0);
            let hint = self.hint("Keys, the Arma 3 folder, the mouse and more", Action::Settings);
            if ui.button("Settings").on_hover_text(hint).clicked() {
                self.settings_window.is_open = true;
            }
            self.report_button(ui);
            if self.updates.found.is_some() {
                ui.add_space(12.0);
                self.update_button(ui);
            }
            if self.recent_projects.is_empty() {
                return;
            }
            ui.add_space(20.0);
            ui.strong("Recent projects");
            let mut wanted = None;
            egui::ScrollArea::vertical().show(ui, |ui| {
                for path in &self.recent_projects {
                    let name = path.file_stem().unwrap_or_default().to_string_lossy();
                    let button = egui::Button::new(name).frame_when_inactive(false).truncate();
                    if ui.add(button).on_hover_text(path.display().to_string()).clicked() {
                        wanted = Some(path.clone());
                    }
                }
            });
            if let Some(path) = wanted {
                self.request(ui.ctx(), Next::OpenProject(path));
            }
        });
    }

    fn slots(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &mut self.open else { return };
        let vehicle = open.vehicle.clone();
        let (mut wanted_logo, mut wants_setup) = (None, false);
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0; // many slots and their sizes
            ui.strong(&vehicle.name);
            if !vehicle.is_own() {
                ui.weak(&vehicle.class);
            }
            ui.weak(format!("{} ({} triangles)", vehicle.model, vehicle.mesh.triangles.len()));
            if vehicle.is_own() {
                let hint = "Choose what is painted and what lies under it. This also reads the model again, after you changed it";
                wants_setup = ui.button("Model and textures...").on_hover_text(hint).clicked();
            }
            ui.separator();
            for (index, slot) in vehicle.mesh.slots.iter().enumerate().filter(|(_, slot)| slot.number.is_some()) {
                ui.horizontal_wrapped(|ui| {
                    let off = &mut self.display.switched_off_slots;
                    let mut shown = !off.contains(&index);
                    if ui.checkbox(&mut shown, "").on_hover_text("Show this slot on the model").changed() {
                        if shown {
                            off.remove(&index)
                        } else {
                            off.insert(index)
                        };
                    }
                    if ui.selectable_label(open.slot == index, slot_title(&vehicle, index)).clicked() {
                        open.select_slot(index);
                    }
                    if slot.selection == SQUAD_LOGO
                        && vehicle.has_logo_plates
                        && delete_button(ui, "Takes the squad logo off, with everything painted on it. Undo cannot help")
                    {
                        wanted_logo = Some(None);
                    }
                });
                if let Some(reason) = slot.unpaintable {
                    ui.small(format!("Cannot be painted: {reason}")).on_hover_text(&slot.texture);
                    continue;
                }
                let [width, height] = vehicle.slots[index].size;
                let plain = if vehicle.slots[index].has_image || slot.selection == SQUAD_LOGO { "" } else { ", no image" };
                let painted = if open.canvas.document.is_painted(index) { "painted, " } else { "" };
                let note = if slot.empty_in_game { ", hidden in game (empty texture)" } else { "" };
                let material = materials::chosen(&open.canvas.document, &slot.origin.key).words();
                ui.small(format!("{painted}{width} x {height}{plain}, {} triangles{note}{material}", slot.triangles))
                    .on_hover_text(&slot.texture);
            }
            if vehicle.has_logo_plates && vehicle.mesh.slots.iter().all(|slot| slot.selection != SQUAD_LOGO) {
                ui.separator();
                ui.label("Squad logo: off").on_hover_text(
                    "The plates that show the logo of a player's squad in game. All of them show the same square picture",
                );
                ui.horizontal(|ui| {
                    for side in LOGO_SIZES {
                        let button = ui.button(format!("Add {side} x {side}"));
                        if button.on_hover_text("An empty, transparent texture to paint on").clicked() {
                            wanted_logo = Some(Some(side));
                        }
                    }
                });
            }
            let is_elsewhere = |slot: &usize| {
                vehicle.mesh.slots[*slot].number.is_none() && open.canvas.document.is_painted(*slot)
            };
            let mut elsewhere = (0..vehicle.mesh.slots.len()).filter(is_elsewhere).peekable();
            if elsewhere.peek().is_some() {
                ui.separator();
                let is_own = vehicle.is_own();
                ui.label(if is_own { "Painted, but not on the model any more:" } else { "Painted on other variants:" });
                for slot in elsewhere {
                    let title = slot_title(&vehicle, slot);
                    let class = &vehicle.mesh.slots[slot].origin.class;
                    ui.small(if is_own { title } else { format!("{class}, {title}") });
                }
            }
            if !vehicle.problems.is_empty() {
                ui.separator();
                ui.colored_label(ui.visuals().warn_fg_color, "Not everything could be shown:");
                for problem in &vehicle.problems {
                    ui.small(problem);
                }
            }
        });
        if let Some(side) = wanted_logo {
            self.set_logo(ui.ctx(), side);
        }
        if wants_setup {
            self.change_model(ui.ctx());
        }
    }
}

/// Goes on with another variant, or with the same one with the squad logo, which is then chosen, or without it.
pub fn refit(open: &mut OpenVehicle, gpu: &Arc<Gpu>, vehicle: Vehicle, document: Document) {
    let place = |vehicle: &Vehicle, key: &str| {
        vehicle.mesh.slots.iter().position(|slot| slot.number.is_some() && slot.origin.key == key)
    };
    let is_logo_new = vehicle.class == open.vehicle.class && place(&open.vehicle, SQUAD_LOGO).is_none();
    let logo = place(&vehicle, SQUAD_LOGO).filter(|_| is_logo_new);
    let same = place(&vehicle, &open.vehicle.mesh.slots[open.slot].origin.key);
    if logo.is_some() || same.is_none() {
        open.uv_view.fit();
    }
    open.slot = logo.or(same).unwrap_or_else(|| first_used(&vehicle));
    open.replace(gpu, vehicle, document);
}

/// The sizes of the textures, for the log.
pub fn describe_slots(open: &OpenVehicle) -> String {
    let sizes = open.vehicle.slots.iter().map(|slot| slot.size.map(|side| side.to_string()).join(" x "));
    format!("slots {}", sizes.collect::<Vec<_>>().join(", "))
}

fn describe_hover(open: &OpenVehicle, display: &Display) -> Option<String> {
    let hover = open.hover.as_ref()?;
    let group = open.vehicle.mesh.group_of(*hover.triangles.first()?);
    let place = match group.slot {
        Some(slot) => slot_title(&open.vehicle, slot),
        None => {
            let why = if open.vehicle.is_own() { "Not chosen to be painted" } else { "Not retexturable" };
            format!("{why}: {}", if group.texture.is_empty() { "no texture" } else { &group.texture })
        }
    };
    let pixel = group.slot.and_then(|slot| open.hovered_pixel(slot)).map(|[x, y]| format!("   pixel {x}, {y}"));
    let parts = describe_parts(open, hover, group.slot, display).map(|parts| format!("   {parts}")).unwrap_or_default();
    Some(format!("{place}{parts}{}   {}", pixel.unwrap_or_default(), group.material))
}

/// The part of the body or bag under the pointer, and the others that show the same place on the texture.
fn describe_parts(open: &OpenVehicle, hover: &Hover, slot: Option<usize>, display: &Display) -> Option<String> {
    let parts = &open.vehicle.parts;
    let name = parts.name(*hover.triangles.first()?)?;
    let sharing = slot.map(|slot| open.vehicle.shown_at(slot, hover.uv, display)).unwrap_or_default();
    let others: BTreeSet<_> = sharing.into_iter().filter_map(|t| parts.name(t)).filter(|&o| o != name).collect();
    let others: Vec<_> = others.into_iter().collect();
    Some(if others.is_empty() { name.to_owned() } else { format!("{name} (same paint: {})", others.join("; ")) })
}

/// A row for each moving part. What is painted stays the same however they are shown.
fn parts_menu(ui: &mut egui::Ui, vehicle: &Vehicle, states: &mut [PartState]) {
    const ALL: [PartState; 3] = [PartState::Closed, PartState::Open, PartState::Hidden];
    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
        egui::Grid::new("moving parts").num_columns(4).show(ui, |ui| {
            let moving = vehicle.rig.parts.iter().zip(&mut *states);
            for (part, state) in moving.filter(|(part, _)| !matches!(part.kind, PartKind::Extra(_))) {
                ui.label(&part.name);
                let [closed, open] = part.kind.states();
                for (value, label) in ALL.into_iter().zip([closed, open, "Hidden"]) {
                    ui.selectable_value(state, value, label);
                }
                ui.end_row();
            }
        });
        let mut is_first = true;
        for (part, state) in vehicle.rig.parts.iter().zip(&mut *states) {
            let PartKind::Extra(there) = part.kind else { continue };
            if std::mem::take(&mut is_first) {
                ui.separator();
                ui.strong("Extras").on_hover_text("Light bars, bumpers and the like. Untick one to take it off");
            }
            let mut is_there = *state == there;
            if ui.checkbox(&mut is_there, &part.name).changed() {
                let other = if there == PartState::Open { PartState::Closed } else { PartState::Open };
                *state = if is_there { there } else { other };
            }
        }
    });
    ui.separator();
    if ui.button("Reset").on_hover_text("As they were when the vehicle was opened").clicked() {
        states.copy_from_slice(&vehicle.rig.start());
    }
}

/// `search`: words in lower case, or the exact name of a class that is not listed.
fn is_wanted(object: &Object, search: &str) -> bool {
    if !object.is_listed {
        return object.class.eq_ignore_ascii_case(search);
    }
    let text = format!("{} {} {}", object.name, object.class, object.faction).to_lowercase();
    search.split_whitespace().all(|word| text.contains(word))
}

/// The slot to begin with.
pub fn first_used(vehicle: &Vehicle) -> usize {
    let is_used = |slot: &Slot| slot.number.is_some() && slot.triangles > 0 && !slot.empty_in_game;
    let slots = &vehicle.mesh.slots;
    slots.iter().position(is_used).or(slots.iter().position(|slot| slot.number.is_some())).unwrap_or(0)
}

pub fn slot_title(vehicle: &Vehicle, slot: usize) -> String {
    let Some(info) = vehicle.mesh.slots.get(slot) else { return String::new() };
    if info.selection == SQUAD_LOGO {
        return "Squad logo".into();
    }
    let file = info.texture.rsplit('\\').next().unwrap_or_default();
    let number = info.number.unwrap_or(info.origin.number);
    format!("{number}: {}   {}", info.selection, if file.is_empty() { "no texture" } else { file })
}

/// A line in the list of models.
enum Row<'a> {
    Title(&'static str),
    Object(&'a Object),
    /// With its number.
    Family(usize, &'a Family),
    /// Under its family.
    Variant(&'a Object),
}

/// How far variants are moved to the right.
const INDENT: f32 = 18.0;

/// Returns whether it was clicked, which shows or hides the variants.
fn family_row(ui: &mut egui::Ui, family: &Family, is_open: bool, height: f32) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::click());
    let style = ui.style().interact(&response);
    if response.hovered() {
        ui.painter().rect_filled(rect, style.corner_radius, style.weak_bg_fill);
    }
    let colour = style.text_color();
    paint_arrow(ui.painter(), egui::pos2(rect.right() - height / 2.0, rect.center().y), is_open, colour);
    let colours = family.colour_count();
    let colours = if colours > 1 { format!(", {colours} colours") } else { String::new() };
    let details = format!("{} variants{colours}   {}", family.members.len(), family.factions);
    row_text(ui, rect, &family.name, &details, colour, ui.visuals().weak_text_color());
    response.on_hover_text("Painted together: what one has in common with another is painted on both").clicked()
}

/// Name on the first line, class and faction on the second, and the star that makes it a favourite. `colour`: goes in the
/// place of the name. `is_favourite`: `None` for no star.
fn object_row(
    ui: &mut egui::Ui,
    object: &Object,
    colour: Option<&str>,
    is_current: bool,
    is_favourite: Option<bool>,
    height: f32,
) -> Option<Clicked> {
    let name = if object.name.is_empty() { &object.class } else { &object.name };
    let details = format!("{}   {}", object.class, object.faction);
    let (name, details) = match colour {
        Some(colour) => (colour, format!("{name}   {details}")),
        None => (name.as_str(), details),
    };
    list_row(ui, name, &details, object.category.label(), is_current, is_favourite, height)
}

//! The window: starting up, the toolbar and the panels.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use eframe::egui::{self, Event};
use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use egui_phosphor::regular as icon;
use paint_core::{Combine, Content, Document, Lie, Picture, Placed, Text};

use crate::autosave::{About, Autosave};
use crate::brushes::Brushes;
use crate::camera::View;
use crate::canvas::{Canvas, Kind, Tool};
use crate::catalogue::{Catalogue, Category, Object, Subject};
use crate::decals::Decals;
use crate::family::Family;
use crate::game_files::GameFiles;
use crate::gpu::Gpu;
use crate::kept::Kept;
use crate::lettering::Fonts;
use crate::local_data::Places;
use crate::log::{Log, Seen};
use crate::mesh::{SQUAD_LOGO, Slot};
use crate::moving::PartState;
use crate::palettes::{Colour, Palettes};
use crate::placing::SIZES;
use crate::remembered::Remembered;
use crate::report::Report;
use crate::selecting::{SelectionMarks, Shape};
use crate::settings::{BRUSH_DRAG, Settings, SettingsWindow};
use crate::shortcuts::{Action, Shortcut};
use crate::steam;
use crate::tasks::{Busy, Dialog, Job, Next, read_picture};
use crate::theme;
use crate::transforming::{Placement, SCALES};
use crate::update::{self, Updates};
use crate::vehicle::{Display, Glass, LOGO_SIZES, SharedTexels, Vehicle, Worn};
use crate::views::{Hover, ModelView, UvView, Work};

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
    panels: Panels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    Model,
    Uv,
    Layers,
    Slots,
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
    choosing: bool,
    pub open: Option<OpenVehicle>,
    pub display: Display,
    pub backpack: Backpack,
    pub tool: Tool,
    pub brushes: Brushes,
    pub palettes: Palettes,
    pub decals: Decals,
    /// A menu was open as this frame began.
    menu_open: bool,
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
    unfinished: Option<f64>,
    /// The window with the chosen layer's effects is open.
    pub effects_open: bool,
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

pub struct OpenVehicle {
    pub vehicle: Arc<Vehicle>,
    pub canvas: Canvas,
    /// Found when they are first wanted.
    shared: Option<Arc<SharedTexels>>,
    /// Shows the document's selection.
    selected: Option<Arc<SelectionMarks>>,
    /// The file it was opened from or saved to.
    pub project: Option<PathBuf>,
    /// The project that it is a recovered copy of, until it is saved.
    pub recovered_from: Option<PathBuf>,
    pub autosave: Autosave,
    /// Its class is in the list of what was painted.
    pub is_remembered: bool,
    /// The layer that is being given another name, and that name.
    pub renaming: Option<(usize, String)>,
    pub slot: usize,
    pub model_view: ModelView,
    uv_view: UvView,
    /// Highlighted in the view the pointer is not in.
    pub hover: Option<Hover>,
}

impl App {
    pub fn new(ctx: &egui::Context, gpu: Gpu, open_first: Option<String>, places: Places) -> Self {
        theme::apply(ctx);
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
        if let Stage::Ready(workspace) = &mut self.stage
            && let Some(open) = &mut workspace.panels.open
        {
            let pause = workspace.panels.settings.now.look.autosave();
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
                    let mut panels =
                        Panels::new(self.gpu.clone(), start, self.places.clone(), brushes, palettes, self.log.clone());
                    match self.log_start.take() {
                        Some(Ok(has_crashed)) => panels.has_crashed = has_crashed,
                        Some(Err(error)) => problems.push(error),
                        None => {}
                    }
                    if let Some(class) = self.open_first.take() {
                        panels.request(ui.ctx(), Next::OpenClass(class));
                    }
                    if panels.settings.now.updates.check {
                        panels.check_for_updates(ui.ctx(), false);
                    }
                    panels.offer_recovery();
                    if panels.error.is_none() {
                        let kept =
                            [&panels.settings.problem, &panels.remembered.problem].into_iter().flatten().cloned();
                        let first = problems.first().map(|problem| format!("{problem:#}"));
                        let told: Vec<_> = kept.chain(first).collect();
                        panels.error = (!told.is_empty()).then(|| told.join(". "));
                    }
                    Stage::Ready(Box::new(Workspace { dock: default_layout(), panels }))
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
                        workspace.panels.give_up_document(); // the question about its changes came first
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

fn default_layout() -> DockState<Tab> {
    let mut dock = DockState::new(vec![Tab::Model]);
    let tree = dock.main_surface_mut();
    let [_, right] = tree.split_right(NodeIndex::root(), 0.62, vec![Tab::Uv]);
    tree.split_below(right, 0.62, vec![Tab::Layers, Tab::Slots]);
    dock
}

/// Width of the strip with the tools.
const TOOLS: f32 = 72.0;
/// The height of one tool: its icon over its name.
const TOOL: f32 = 46.0;
/// The size of the list of models as a menu.
const LIST: egui::Vec2 = egui::vec2(380.0, 560.0);
/// Letters of the model's name in the bar.
const LONGEST_NAME: usize = 26;

impl Workspace {
    /// Returns whether the user wants to pick another Arma 3 folder.
    fn show(&mut self, ui: &mut egui::Ui) -> bool {
        let panels = &mut self.panels;
        panels.menu_open = egui::Popup::is_any_open(ui.ctx());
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
            egui::Panel::bottom("readout").show(ui, |ui| panels.readout(ui));
            egui::CentralPanel::default().show(ui, |ui| panels.start_screen(ui));
            panels.show_settings(ui.ctx());
            panels.look_after_menus();
            panels.show_dialogs(ui.ctx());
            panels.finish_frame(ui.ctx());
            return std::mem::take(&mut panels.pick_arma_folder);
        }
        egui::Panel::top("toolbar").show(ui, |ui| panels.toolbar(ui));
        egui::Panel::top("options").show(ui, |ui| panels.tool_options(ui));
        let strip = egui::Frame::side_top_panel(ui.style()).inner_margin(4);
        egui::Panel::left("tools").resizable(false).exact_size(TOOLS).frame(strip).show(ui, |ui| panels.tools(ui));
        if panels.tool.kind != Kind::Transform {
            panels.end_transform(Canvas::apply_transform); // another tool was chosen
        }
        egui::Panel::bottom("readout").show(ui, |ui| panels.readout(ui));
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let mut style = Style::from_egui(ui.style());
            style.tab.tab_body.inner_margin = 6.into();
            DockArea::new(&mut self.dock)
                .style(style)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .show_inside(ui, panels);
        });
        panels.effects(ui.ctx());
        panels.finish_change(ui.ctx());
        panels.show_settings(ui.ctx());
        panels.look_after_menus();
        panels.show_dialogs(ui.ctx());
        if let Some(open) = &mut panels.open {
            if open.is_selection_outdated() {
                ui.ctx().request_repaint(); // it changed in this frame, and is marked in the next one
            }
            // before egui draws this frame, so that paint is seen at once
            open.canvas.upload(&panels.gpu, &open.vehicle);
        }
        panels.finish_frame(ui.ctx());
        std::mem::take(&mut panels.pick_arma_folder)
    }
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
        }
        .into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::Model => self.model(ui),
            Tab::Uv => self.uv(ui),
            Tab::Layers => self.layers(ui),
            Tab::Slots => self.slots(ui),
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
        Self {
            gpu,
            catalogue: Arc::new(catalogue),
            search: String::new(),
            subject: Subject::Vehicle,
            category: None,
            unfolded: None,
            choosing: false,
            open: None,
            display: Display::default(),
            backpack: Backpack::default(),
            tool: Tool::default(),
            brushes,
            palettes,
            decals: Decals::new(places.decals()),
            menu_open: false,
            error: None,
            notice: None,
            settings: Kept::load(places.settings()),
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
            effects_open: false,
        }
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
            let text = "Drop a project to open it, or a PNG to put it on the model";
            let font = egui::FontId::proportional(22.0);
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, text, font, egui::Color32::WHITE);
        }
    }

    /// What went wrong in the menus of palettes and decals, and what is to be shared from any menu.
    fn look_after_menus(&mut self) {
        if let Some(problem) = self.palettes.problem.take().or_else(|| self.decals.problem.take()) {
            self.error = Some(format!("{problem:#}"));
        }
        let share = self.brushes.share.take().or_else(|| self.palettes.share.take());
        if let Some(share) = share.or_else(|| self.decals.share.take()) {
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
        if self.display.shared && open.shared.is_none() {
            open.shared = Some(Arc::new(SharedTexels::find(&self.gpu, &open.vehicle, &open.canvas)));
        }
        open.show_selection(&self.gpu);
        let backpack = &mut self.backpack;
        let is_wanted = backpack.shown && open.vehicle.category.subject() == Subject::Uniform;
        if is_wanted && backpack.loaded.is_none() {
            match Worn::load(&self.catalogue, &self.gpu, &backpack.class) {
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

    fn act(&mut self, ctx: &egui::Context, action: Action) {
        if !matches!(action, Action::SmallerBrush | Action::LargerBrush) {
            self.log.write(&format!("Key for {action:?}"));
        }
        match action {
            Action::Open => return self.choose_project(ctx),
            Action::Settings => {
                self.settings_window.is_open = true;
                return;
            }
            _ => {}
        }
        let Some(open) = &mut self.open else { return };
        let look_from = |open: &mut OpenVehicle, view| {
            open.model_view.camera.look_from(view);
            open.frame();
        };
        match action {
            Action::Open | Action::Settings => {} // above
            Action::Brush => self.tool.kind = Kind::Brush,
            Action::Eraser => self.tool.kind = Kind::Eraser,
            Action::Clone => self.tool.kind = Kind::Clone,
            Action::Fill => self.tool.kind = Kind::Fill,
            Action::Eyedropper => self.tool.kind = Kind::Eyedropper,
            Action::Select => self.tool.kind = Kind::Select,
            Action::Transform => self.tool.kind = Kind::Transform,
            Action::Text => self.tool.kind = Kind::Text,
            Action::Picture => self.tool.kind = Kind::Picture,
            Action::SmallerBrush => self.tool.resize(1.0 / 1.15),
            Action::LargerBrush => self.tool.resize(1.15),
            Action::Mirror => self.tool.mirror = !self.tool.mirror,
            Action::ClearSelection => self.step(|document| document.select(None)),
            Action::InvertSelection => self.invert_selection(),
            Action::CopyPaint => self.copy(ctx),
            Action::PastePaint => self.paste(),
            Action::Apply => self.end_transform(Canvas::apply_transform),
            Action::Cancel => self.end_transform(Canvas::cancel_transform),
            Action::Undo => self.undo(Document::undo),
            Action::Redo => self.undo(Document::redo),
            Action::NewLayer => self.step(Document::add_layer),
            Action::DuplicateLayer => self.step(Document::duplicate_layer),
            Action::MergeDown => self.merge_down(),
            Action::DeleteLayer => self.delete_layer(),
            Action::Save => self.save(ctx, false, None),
            Action::SaveAs => self.save(ctx, true, None),
            Action::Export => self.choose_export(ctx),
            Action::SendToGame => self.send_to_game(ctx),
            Action::ExportGif => self.choose_gif(ctx),
            Action::Frame => open.frame(),
            Action::FitTexture => open.uv_view.fit(),
            Action::Shared => self.display.shared = !self.display.shared,
            Action::ViewFrontCorner => look_from(open, View::FrontCorner),
            Action::ViewRearCorner => look_from(open, View::RearCorner),
            Action::ViewFront => look_from(open, View::Front),
            Action::ViewRear => look_from(open, View::Rear),
            Action::ViewLeft => look_from(open, View::Left),
            Action::ViewRight => look_from(open, View::Right),
            Action::ViewTop => look_from(open, View::Top),
            Action::ViewBottom => look_from(open, View::Bottom),
        }
    }

    /// A tooltip that ends with the key for it.
    fn hint(&self, text: &str, action: Action) -> String {
        self.settings.now.shortcuts.hint(text, action)
    }

    /// Undo, redo or a change to the layers or the selection, but not in the middle of a stroke. Paint that is being
    /// transformed is put down first.
    pub fn step(&mut self, step: impl FnOnce(&mut Document)) {
        if let Some(open) = self.open.as_mut().filter(|open| !open.canvas.is_painting()) {
            open.canvas.apply_transform();
            let document = &mut open.canvas.document;
            // before the layer gets another number, or goes
            if let Some((number, name)) = open.renaming.take().filter(|(_, name)| !name.trim().is_empty()) {
                document.change_layer(number, |layer| layer.name = name.trim().to_owned());
                document.commit();
            }
            step(document);
        }
    }

    /// As [`Self::step`], for sliders and fields that change the document many times: all of it becomes one step.
    pub fn change_live(&mut self, ctx: &egui::Context, change: impl FnOnce(&mut Document)) {
        self.step(change);
        self.unfinished = Some(ctx.input(|input| input.time));
    }

    /// Makes what sliders and fields changed a step to undo: when the button is released, or in a pause of typing.
    fn finish_change(&mut self, ctx: &egui::Context) {
        /// Seconds.
        const PAUSE: f64 = 0.8;
        let Some(changed) = self.unfinished else { return };
        let (now, is_held) = ctx.input(|input| (input.time, input.pointer.any_down()));
        if ctx.egui_wants_keyboard_input() && now - changed < PAUSE {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(PAUSE));
        } else if !is_held {
            self.unfinished = None;
            self.step(Document::commit);
        }
    }

    fn end_transform(&mut self, end: impl FnOnce(&mut Canvas)) {
        if let Some(open) = self.open.as_mut().filter(|open| open.canvas.is_transforming()) {
            end(&mut open.canvas);
        }
    }

    fn invert_selection(&mut self) {
        self.step(|document| {
            if let Some(selection) = document.selection().cloned() {
                document.select(selection.inverted());
            }
        });
    }

    fn copy(&mut self, ctx: &egui::Context) {
        let Some(open) = self.open.as_mut().filter(|open| !open.canvas.is_painting()) else { return };
        self.error = open.canvas.copy().err().map(|error| format!("{error:#}"));
        if self.error.is_none() {
            // Ctrl+V only arrives when there is something on the clipboard
            ctx.copy_text("Paint copied in ArmaLivery".into());
        }
    }

    /// The new layer is most likely to be moved next.
    fn paste(&mut self) {
        if let Some(open) = self.open.as_mut().filter(|open| open.canvas.has_copy() && !open.canvas.is_painting()) {
            open.canvas.paste();
            self.tool.kind = Kind::Transform;
        }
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
            let button = list_button(ui, &short, |ui| {
                ui.set_height(LIST.y.min(ui.ctx().content_rect().height() - 100.0));
                self.object_list(ui);
            });
            button.on_hover_text("Paint another vehicle, uniform or backpack");
            self.variants_button(ui);
            self.colours_button(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let hint = "Show it in the running game: in a test mission that ArmaLivery makes";
                let label = (icon::PAPER_PLANE_TILT, "Send to game");
                let button = egui::Button::new(label).selected(true);
                if ui.add(button).on_hover_text(self.hint(hint, Action::SendToGame)).clicked() {
                    self.send_to_game(ui.ctx());
                }
                self.update_button(ui);
            });
        });
    }

    /// What is done with the whole project, and what is rarely wanted.
    fn file_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("File", |ui| {
            let mut chosen = None;
            for (label, action, hint) in [
                ("Open...", Action::Open, "Open a project"),
                ("Save", Action::Save, "Save the project"),
                ("Save as...", Action::SaveAs, "Save it as another file"),
                ("Export...", Action::Export, "Write the painted textures as .paa and .png"),
                ("Export GIF...", Action::ExportGif, "Save a looping picture of it turning round once"),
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
            self.report_button(ui);
            match chosen {
                Some(Action::Open) => self.choose_project(ui.ctx()),
                Some(Action::Save) => self.save(ui.ctx(), false, None),
                Some(Action::SaveAs) => self.save(ui.ctx(), true, None),
                Some(Action::Export) => self.choose_export(ui.ctx()),
                Some(Action::ExportGif) => self.choose_gif(ui.ctx()),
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
        let button = list_button(ui, &format!("{} variants", variants.len()), |ui| {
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
        let button = list_button(ui, &label, |ui| {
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

    /// Goes on with it as another variant or colour of what is open, or opens it.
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

    /// The strip on the left.
    fn tools(&mut self, ui: &mut egui::Ui) {
        // the window can be too low for all of them when everything is large
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (kind, picture, label, hint) in [
                (Kind::Brush, icon::PAINT_BRUSH, "Brush", "Paint on the chosen layer"),
                (Kind::Eraser, icon::ERASER, "Eraser", "Take the chosen layer's paint away"),
                (
                    Kind::Clone,
                    icon::STAMP,
                    "Clone",
                    "Copy from one place of the model to another; Alt+click chooses the first",
                ),
                (Kind::Fill, icon::PAINT_BUCKET, "Fill", "Fill a part of the texture with a click"),
                (
                    Kind::Eyedropper,
                    icon::EYEDROPPER,
                    "Eyedropper",
                    "Take a colour from the model. Alt+click does it with another tool",
                ),
                (
                    Kind::Select,
                    icon::SELECTION,
                    "Select",
                    "Choose where the other tools may paint, and what is transformed or copied",
                ),
                (
                    Kind::Transform,
                    icon::ARROWS_OUT_CARDINAL,
                    "Transform",
                    "Move, turn, scale or flip the selected paint of the chosen layer",
                ),
                (Kind::Text, icon::TEXT_T, "Text", "Put a text on the model, or change the one on the chosen layer"),
                (
                    Kind::Picture,
                    icon::IMAGE,
                    "Picture",
                    "Put a PNG on the model, or change the one on the chosen layer",
                ),
            ] {
                let hint = self.hint(hint, Action::of_tool(kind));
                if tool_button(ui, self.tool.kind == kind, picture, label).on_hover_text(hint).clicked() {
                    self.tool.kind = kind;
                }
            }
        });
    }

    /// The row with the settings of the tool in hand.
    fn tool_options(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().slider_width = 64.0;
            let tool = &mut self.tool;
            if matches!(tool.kind, Kind::Brush | Kind::Fill | Kind::Eyedropper) {
                ui.label("Colour");
                self.palettes.button(ui, &self.remembered.now.colours, &mut tool.colour);
                ui.separator();
            }
            match tool.kind {
                Kind::Brush | Kind::Eraser | Kind::Clone => {
                    if let Err(error) = self.brushes.menu(ui, tool) {
                        self.error = Some(format!("{error:#}"));
                    }
                    let brush = &mut tool.brush;
                    let mut centimetres = brush.size * 100.0;
                    let range = Tool::SIZES.start() * 100.0..=Tool::SIZES.end() * 100.0;
                    let slider = egui::Slider::new(&mut centimetres, range).logarithmic(true).suffix(" cm");
                    ui.label("Size");
                    let shortcuts = &self.settings.now.shortcuts;
                    let hint = shortcuts.hint("Diameter on the model. Smaller", Action::SmallerBrush);
                    let hint = shortcuts.hint(&format!("{hint}, larger"), Action::LargerBrush);
                    let hint = format!("{hint}. {BRUSH_DRAG}");
                    if ui.add(slider).on_hover_text(hint).changed() {
                        brush.size = centimetres / 100.0;
                    }
                    if tool.tip_image.is_none() {
                        let hardness = "How much of the brush is painted in full before it fades";
                        percent_slider(ui, "Hardness", &mut brush.hardness, 0.0, hardness);
                    }
                    let opacity = "The most that one stroke covers, however often it crosses itself";
                    percent_slider(ui, "Opacity", &mut brush.opacity, 1.0, opacity);
                    ui.label("Smoothing");
                    ui.add(egui::Slider::new(&mut tool.smoothing, 0.0..=100.0).fixed_decimals(0)).on_hover_text(
                        "The brush follows the pointer on a rope of this length on the screen, which steadies the line",
                    );
                    let hint = "Paint the same on the other side of the model, left and right";
                    ui.toggle_value(&mut tool.mirror, "Mirror").on_hover_text(shortcuts.hint(hint, Action::Mirror));
                    let has_source = self.open.as_ref().is_none_or(|open| open.canvas.has_clone_source());
                    if tool.kind == Kind::Clone && !has_source {
                        ui.weak("Alt+click the place to copy from");
                    }
                }
                Kind::Fill => {
                    let opacity = "How much the fill covers what is under it";
                    percent_slider(ui, "Opacity", &mut tool.fill_opacity, 1.0, opacity);
                    ui.separator();
                    ui.selectable_value(&mut tool.fill_similar, false, "Whole island")
                        .on_hover_text("Everything that hangs together on the texture with the place you click");
                    ui.selectable_value(&mut tool.fill_similar, true, "Similar colour").on_hover_text(
                        "From where you click as far as the colour stays much the same, within the island",
                    );
                    ui.add_enabled_ui(tool.fill_similar, |ui| {
                        let hint = "How different a colour may be from the one you click; all layers count";
                        percent_slider(ui, "Tolerance", &mut tool.tolerance, 0.0, hint);
                    });
                }
                Kind::Eyedropper => drop(ui.weak("Click or drag over the model or its texture")),
                Kind::Select => self.select_options(ui),
                Kind::Transform | Kind::Text | Kind::Picture => {
                    let object = self.open.as_ref().and_then(|open| open.canvas.edited(&self.tool)).cloned();
                    if self.tool.kind == Kind::Transform && object.is_none() {
                        self.transform_options(ui);
                    } else {
                        self.object_options(ui, object.as_deref());
                    }
                }
            }
            let has_selection = self.open.as_ref().is_some_and(|open| open.canvas.document.selection().is_some());
            if has_selection && matches!(self.tool.kind, Kind::Brush | Kind::Eraser | Kind::Clone | Kind::Fill) {
                ui.separator();
                self.clear_selection_button(ui);
            }
        });
    }

    fn clear_selection_button(&mut self, ui: &mut egui::Ui) {
        let hint = "Only what is selected is painted now; this selects nothing, so that everything can be";
        if ui.button("Clear selection").on_hover_text(self.hint(hint, Action::ClearSelection)).clicked() {
            self.step(|document| document.select(None));
        }
    }

    fn select_options(&mut self, ui: &mut egui::Ui) {
        let select = &mut self.tool.select;
        for (shape, label, hint) in [
            (Shape::Rectangle, "Rectangle", "Drag over what you see of the model, or over the texture"),
            (Shape::Lasso, "Lasso", "Draw around it"),
            (Shape::Island, "Island", "Click: everything that hangs together on the texture with that place"),
            (Shape::Colour, "Colour", "Click: what has much the same colour, all layers together"),
        ] {
            ui.selectable_value(&mut select.shape, shape, label).on_hover_text(hint);
        }
        ui.separator();
        for (combine, label, hint) in [
            (Combine::Replace, "New", "Selects this and nothing else"),
            (Combine::Add, "Add", "Selects this too (or hold Shift)"),
            (Combine::Subtract, "Subtract", "Takes this out of the selection (or hold Alt)"),
        ] {
            ui.selectable_value(&mut select.combine, combine, label).on_hover_text(hint);
        }
        if select.shape == Shape::Colour {
            ui.separator();
            let hint = "How different a colour may be from the one you click";
            percent_slider(ui, "Tolerance", &mut select.tolerance, 0.0, hint);
            ui.toggle_value(&mut select.everywhere, "Everywhere").on_hover_text(
                "On the whole model, in every slot; off, only as far as the colour hangs together with where you click",
            );
        }
        ui.separator();
        let canvas = self.open.as_ref().map(|open| &open.canvas);
        let has_selection = canvas.is_some_and(|canvas| canvas.document.selection().is_some());
        let has_copy = canvas.is_some_and(Canvas::has_copy);
        ui.add_enabled_ui(has_selection, |ui| {
            let hint = self.hint("Select everything else", Action::InvertSelection);
            if ui.button("Invert").on_hover_text(hint).clicked() {
                self.invert_selection();
            }
            self.clear_selection_button(ui);
            let hint = self.hint("The selected paint of the chosen layer", Action::CopyPaint);
            if ui.button("Copy").on_hover_text(hint).clicked() {
                self.copy(ui.ctx());
            }
        });
        let paste = ui.add_enabled(has_copy, egui::Button::new("Paste"));
        let hint = self.hint("On a new layer, where it was, ready to be moved", Action::PastePaint);
        if paste.on_hover_text(hint).clicked() {
            self.paste();
        }
    }

    fn transform_options(&mut self, ui: &mut egui::Ui) {
        let Some(canvas) = self.open.as_ref().map(|open| &open.canvas) else { return };
        if !canvas.has_transformable_paint() {
            ui.weak("There is no paint on the chosen layer within the selection");
            return;
        }
        let now = canvas.placement();
        let (mut turn, mut scale, mut flips) =
            now.map_or((0.0, 1.0, [false; 2]), |now| (now.turn, now.scale, now.flips));
        let mut is_changed = false;
        for (on_texture, label, hint) in [
            (false, "On the model", "Along the surface, from one texture to another, in the size it has there"),
            (true, "On the texture", "Flat in the UV view, by whole pixels"),
        ] {
            let button = ui.selectable_value(&mut self.tool.transform_on_texture, on_texture, label);
            is_changed |= button.on_hover_text(hint).changed() && now.is_some();
        }
        ui.separator();
        is_changed |= turn_field(ui, &mut turn);
        ui.label("Scale");
        let mut percent = scale * 100.0;
        let range = SCALES.start() * 100.0..=SCALES.end() * 100.0;
        let field = egui::DragValue::new(&mut percent).range(range).max_decimals(1).suffix("%");
        if ui.add(field).on_hover_text("The corners of the box scale it too").changed() {
            (scale, is_changed) = (percent / 100.0, true);
        }
        is_changed |= flip_buttons(ui, &mut flips);
        ui.separator();
        ui.add_enabled_ui(now.is_some(), |ui| {
            let hint = self.hint("Leave it there. Choosing another tool does the same", Action::Apply);
            if ui.button("Apply").on_hover_text(hint).clicked() {
                self.end_transform(Canvas::apply_transform);
            }
            if ui.button("Cancel").on_hover_text(self.hint("Put it back where it was", Action::Cancel)).clicked() {
                self.end_transform(Canvas::cancel_transform);
            }
        });
        if now.is_none() {
            ui.weak("Drag the box, or click where it should go");
        }
        if let Some(open) = self.open.as_mut().filter(|_| is_changed) {
            let (slot, canvas) = (open.slot, &mut open.canvas);
            let change = |placement: &mut Placement| {
                (placement.turn, placement.scale, placement.flips) = (turn, scale, flips);
            };
            let result = canvas.change_transform(&open.vehicle, &self.display, &self.tool, slot, change);
            self.error = result.err().map(|error| format!("{error:#}"));
        }
    }

    /// For the text or picture on the chosen layer, or for the next one if there is none to change.
    fn object_options(&mut self, ui: &mut egui::Ui, object: Option<&Placed>) {
        let open = self.open.as_ref();
        if open.is_some_and(|open| open.canvas.is_shown_otherwise(&self.tool, &self.display)) {
            return self.other_view_options(ui, object);
        }
        let settings = &mut self.tool.placing;
        let is_text = object.map_or(self.tool.kind == Kind::Text, |object| matches!(object.content, Content::Text(_)));
        // what is shown, and changed below
        let mut content = object.map(|object| object.content.clone());
        let mut lie = object.map(|object| object.lie);
        let mut is_changed = false;
        if is_text {
            let text = match &mut content {
                Some(Content::Text(text)) => text,
                _ => &mut settings.text,
            };
            is_changed |= text_fields(ui, text, &mut settings.fonts, &mut self.palettes, &self.remembered.now.colours);
            settings.text = text.clone(); // the next one is like it
        } else {
            let current = match &content {
                Some(Content::Picture(picture)) => Some(picture),
                _ => settings.picture.as_ref(),
            };
            let mut chosen = self.decals.menu(ui, current);
            let label = current.map_or("Choose a PNG...".to_owned(), |picture| format!("{}...", picture.name));
            let button = ui.add(egui::Button::new(label).truncate());
            if button.on_hover_text("Choose the picture: a PNG, which may be see-through").clicked() {
                match choose_picture() {
                    Ok(picture) => chosen = picture,
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
            if let Some(picture) = chosen {
                settings.picture = Some(picture.clone());
                if let Some(content) = &mut content {
                    (*content, is_changed) = (Content::Picture(picture), true);
                }
            }
        }
        ui.separator();
        ui.label(if is_text { "Letters" } else { "Height" });
        let hint = "The height of a capital letter, or of the whole picture. The corners of the box scale it too";
        match &mut lie {
            Some(Lie { slot: Some(_), size, .. }) => {
                let field = egui::DragValue::new(size).range(1.0..=8192.0).max_decimals(1).suffix(" px");
                is_changed |= ui.add(field).on_hover_text(hint).changed();
            }
            lie => {
                let next = if is_text { &mut settings.text_size } else { &mut settings.picture_size };
                let size = lie.as_mut().map_or(next, |lie| &mut lie.size);
                let mut centimetres = *size * 100.0;
                let range = SIZES.start() * 100.0..=SIZES.end() * 100.0;
                let field = egui::DragValue::new(&mut centimetres).range(range).max_decimals(1).suffix(" cm");
                if ui.add(field.speed(0.2)).on_hover_text(hint).changed() {
                    (*size, is_changed) = (centimetres / 100.0, true);
                }
            }
        }
        if let Some(lie) = &mut lie {
            is_changed |= turn_field(ui, &mut lie.turn);
            is_changed |= flip_buttons(ui, &mut lie.flips);
        }
        if lie.is_none_or(|lie| lie.slot.is_none()) {
            let both_sides = lie.as_mut().map_or(&mut settings.both_sides, |lie| &mut lie.both_sides);
            let button = ui.toggle_value(both_sides, "Both sides");
            is_changed |= button.on_hover_text("On the left and the right of the model, readable on both").changed();
        }
        ui.separator();
        if self.tool.kind != Kind::Transform && (object.is_some() || settings.another) {
            let hint = "The next click puts another one on the model, on a layer of its own";
            ui.toggle_value(&mut settings.another, "Another").on_hover_text(hint);
        }
        let mut turn_into_paint = false;
        if object.is_some() {
            let hint = "Makes it ordinary paint: it can be painted on then, but no longer changed as a text or picture";
            turn_into_paint = ui.button("To paint").on_hover_text(hint).clicked();
        } else {
            ui.weak("Click where it should go");
        }

        if let Some((content, lie)) = content.zip(lie).filter(|_| is_changed) {
            self.change_object(ui.ctx(), |object| (object.content, object.lie) = (content, lie));
        }
        if turn_into_paint {
            self.step(Document::turn_into_paint);
        }
    }

    fn change_object(&mut self, ctx: &egui::Context, change: impl FnOnce(&mut Placed)) {
        let Some(open) = self.open.as_mut() else { return };
        let result = open.canvas.change_object(&open.vehicle, &self.display, &mut self.tool, change);
        self.error = result.err().map(|error| format!("{error:#}"));
        self.unfinished = Some(ctx.input(|input| input.time));
    }

    /// Instead of the options of a text or picture that was placed while other parts of the model were shown.
    fn other_view_options(&mut self, ui: &mut egui::Ui, object: Option<&Placed>) {
        let model = object.and_then(|object| object.view["model"].as_str());
        let is_elsewhere = model.is_some_and(|model| model != self.display.model);
        if is_elsewhere {
            ui.weak("This was placed on another variant of the model.");
        } else {
            ui.weak("Other parts of the model are shown than when this was placed.");
        }
        let hint = "Opens, closes, shows and hides parts and slots as they were then, on the variant that was open";
        if ui.button("Show them as they were").on_hover_text(hint).clicked()
            && let Some(object) = object
        {
            if !is_elsewhere {
                self.error = self.display.show_again(&object.view).err().map(|error| format!("{error:#}"));
            } else if let Some(class) = model.and_then(|model| self.variant_with(model)) {
                self.switch_variant(ui.ctx(), &class, Some(object.view.clone()));
            } else {
                self.error = Some("The variant that it was placed on is not in the list".into());
            }
        }
        let hint = "Lays it on what is shown now. What it had on parts that are hidden or elsewhere now is gone";
        if ui.button("Use what is shown now").on_hover_text(hint).clicked()
            && let Some(open) = &mut self.open
        {
            let result = open.canvas.use_view(&open.vehicle, &self.display, &mut self.tool);
            self.error = result.err().map(|error| format!("{error:#}"));
            self.step(Document::commit);
        }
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
            if let Some(problem) = self.open.as_ref().and_then(|open| open.autosave.problem.as_ref()) {
                ui.colored_label(ui.visuals().error_fg_color, format!("Autosave does not work: {problem}"));
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            } else if let Some(notice) = &self.notice {
                ui.add(egui::Label::new(egui::RichText::new(notice).strong()).truncate());
            } else if self.open.as_ref().is_some_and(|open| open.canvas.is_object_shared(&self.tool)) {
                let text = "Both sides use the same place on the texture here, so it is mirrored on the other side, in \
                            the game as well. Shared, over the 3D view, shows where that is.";
                ui.colored_label(ui.visuals().warn_fg_color, text);
            } else if let Some(text) = self.open.as_ref().and_then(|open| open.describe_hover(&self.display)) {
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

    fn object_list(&mut self, ui: &mut egui::Ui) {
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

    /// The row over the 3D view: from where and what it shows.
    fn view_options(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &mut self.open else { return };
        let stays_open =
            || egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let (display, shortcuts) = (&mut self.display, &self.settings.now.shortcuts);
        ui.horizontal_wrapped(|ui| {
            let hint = shortcuts.hint("Show the whole model", Action::Frame);
            let frame = ui.button("Frame").on_hover_text(hint).clicked();
            let mut look = None;
            ui.menu_button("View", |ui| {
                look = View::ALL.into_iter().find(|&(view, label)| {
                    let key = shortcuts.of(Action::of_view(view)).map_or(String::new(), |key| key.to_string());
                    ui.add(egui::Button::new(label).shortcut_text(key)).clicked()
                });
            });
            if let Some((view, _)) = look {
                open.model_view.camera.look_from(view);
            }
            if frame || look.is_some() {
                open.frame();
            }
            let button = egui::containers::menu::MenuButton::new("Show").config(stays_open());
            let (button, _) = button.ui(ui, |ui| show_menu(ui, display));
            button.on_hover_text("Lighting, wireframe, grid, glass, and parts that are not seen at first");
            if !open.vehicle.mesh.rig.parts.is_empty() {
                let button = egui::containers::menu::MenuButton::new("Parts").config(stays_open());
                let (button, _) = button.ui(ui, |ui| parts_menu(ui, &open.vehicle, &mut display.parts));
                button.on_hover_text("Open or hide doors, hatches and the like, to reach what they cover");
            }
            let hint = "Marks where several parts, such as both sleeves, use the same place on the texture: paint on one \
                        of them is on all";
            ui.toggle_value(&mut display.shared, "Shared").on_hover_text(shortcuts.hint(hint, Action::Shared));
            if open.vehicle.category.subject() == Subject::Uniform {
                ui.toggle_value(&mut self.backpack.shown, "Backpack").on_hover_text(format!(
                    "Wear {} in grey, to see what it covers. Open another backpack to wear that one.",
                    self.backpack.class
                ));
            }
        });
    }

    fn model(&mut self, ui: &mut egui::Ui) {
        self.view_options(ui);
        let Some(open) = &mut self.open else { return };
        let work = Work {
            vehicle: &open.vehicle,
            canvas: &mut open.canvas,
            tool: &mut self.tool,
            display: &self.display,
            hover: open.hover.as_ref(),
            shared: open.shared.as_ref().filter(|_| self.display.shared),
            selected: open.selected.as_ref(),
            worn: self.backpack.worn(&open.vehicle),
            error: &mut self.error,
            menu_open: self.menu_open,
            settings: &self.settings.now,
        };
        let (hover, response) = open.model_view.show(ui, work);
        if response.secondary_clicked()
            && let Some(slot) = hover.as_ref().and_then(|hover| open.vehicle.mesh.group_of(hover.triangles[0]).slot)
        {
            open.select_slot(slot);
        }
        if response.contains_pointer() {
            open.set_hover(ui.ctx(), hover);
        }
    }

    fn uv(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &mut self.open else { return };
        ui.horizontal(|ui| {
            ui.toggle_value(&mut open.uv_view.wireframe, "Wireframe");
            let hint = self.settings.now.shortcuts.hint("Show the whole texture", Action::FitTexture);
            if ui.button("Fit").on_hover_text(hint).clicked() {
                open.uv_view.fit();
            }
            ui.weak(slot_title(&open.vehicle, open.slot));
        });
        let work = Work {
            vehicle: &open.vehicle,
            canvas: &mut open.canvas,
            tool: &mut self.tool,
            display: &self.display,
            hover: open.hover.as_ref(),
            shared: open.shared.as_ref().filter(|_| self.display.shared),
            selected: open.selected.as_ref(),
            worn: self.backpack.worn(&open.vehicle),
            error: &mut self.error,
            menu_open: self.menu_open,
            settings: &self.settings.now,
        };
        let hover = open.uv_view.show(ui, work, open.slot);
        if ui.ui_contains_pointer() {
            open.set_hover(ui.ctx(), hover);
        }
    }

    fn slots(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &mut self.open else { return };
        let vehicle = open.vehicle.clone();
        let mut wanted_logo = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0; // many slots and their sizes
            ui.strong(&vehicle.name);
            ui.weak(&vehicle.class);
            ui.weak(format!("{} ({} triangles)", vehicle.model, vehicle.mesh.triangles.len()));
            ui.separator();
            for (index, slot) in vehicle.mesh.slots.iter().enumerate().filter(|(_, slot)| slot.number.is_some()) {
                ui.horizontal(|ui| {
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
                        && vehicle.mesh.has_logo_plates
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
                ui.small(format!("{painted}{width} x {height}{plain}, {} triangles{note}", slot.triangles))
                    .on_hover_text(&slot.texture);
            }
            if vehicle.mesh.has_logo_plates && vehicle.mesh.slots.iter().all(|slot| slot.selection != SQUAD_LOGO) {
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
                ui.label("Painted on other variants:");
                for slot in elsewhere {
                    let class = &vehicle.mesh.slots[slot].origin.class;
                    ui.small(format!("{class}, {}", slot_title(&vehicle, slot)));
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
    }
}

impl OpenVehicle {
    pub fn new(gpu: &Arc<Gpu>, vehicle: Vehicle, document: Document, autosave: Autosave) -> Self {
        let mut canvas = Canvas::new(&vehicle, document);
        canvas.upload(gpu, &vehicle);
        gpu.flush();
        Self {
            slot: first_used(&vehicle),
            model_view: ModelView::new(gpu, &vehicle),
            uv_view: UvView::new(gpu),
            hover: None,
            canvas,
            shared: None,
            selected: None,
            project: None,
            recovered_from: None,
            autosave,
            is_remembered: false,
            renaming: None,
            vehicle: Arc::new(vehicle),
        }
    }

    /// Goes on with another variant, or with the same one with the squad logo, which is then chosen, or without it.
    pub fn refit(&mut self, gpu: &Arc<Gpu>, vehicle: Vehicle, document: Document) {
        let place = |vehicle: &Vehicle, key: &str| {
            vehicle.mesh.slots.iter().position(|slot| slot.number.is_some() && slot.origin.key == key)
        };
        let is_logo_new = vehicle.class == self.vehicle.class && place(&self.vehicle, SQUAD_LOGO).is_none();
        let logo = place(&vehicle, SQUAD_LOGO).filter(|_| is_logo_new);
        let same = place(&vehicle, &self.vehicle.mesh.slots[self.slot].origin.key);
        let slot = logo.or(same).unwrap_or_else(|| first_used(&vehicle));
        if logo.is_some() || same.is_none() {
            self.uv_view.fit();
        }
        self.slot = slot;
        self.canvas = Canvas::new(&vehicle, document);
        self.canvas.upload(gpu, &vehicle);
        gpu.flush();
        (self.shared, self.selected, self.hover) = (None, None, None);
        self.vehicle = Arc::new(vehicle);
    }

    fn is_selection_outdated(&self) -> bool {
        match (self.canvas.document.selection(), &self.selected) {
            (Some(selection), Some(marks)) => !Arc::ptr_eq(selection, &marks.selection),
            (None, None) => false,
            _ => true,
        }
    }

    /// Keeps the marks in the views up to date.
    fn show_selection(&mut self, gpu: &Gpu) {
        if self.is_selection_outdated() {
            let selection = self.canvas.document.selection();
            self.selected = selection.map(|selection| Arc::new(SelectionMarks::new(gpu, &self.vehicle, selection)));
        }
    }

    fn frame(&mut self) {
        self.model_view.camera.frame(self.vehicle.mesh.min, self.vehicle.mesh.max);
    }

    pub fn select_slot(&mut self, slot: usize) {
        if self.slot != slot {
            self.slot = slot;
            self.uv_view.fit();
        }
    }

    fn set_hover(&mut self, ctx: &egui::Context, hover: Option<Hover>) {
        if self.hover != hover {
            self.hover = hover;
            ctx.request_repaint(); // the other view may have been drawn already
        }
    }

    /// The sizes of the textures, for the log.
    pub fn describe_slots(&self) -> String {
        let sizes = self.vehicle.slots.iter().map(|slot| slot.size.map(|side| side.to_string()).join(" x "));
        format!("slots {}", sizes.collect::<Vec<_>>().join(", "))
    }

    fn describe_hover(&self, display: &Display) -> Option<String> {
        let hover = self.hover.as_ref()?;
        let group = self.vehicle.mesh.group_of(*hover.triangles.first()?);
        let place = match group.slot {
            Some(slot) => slot_title(&self.vehicle, slot),
            None => {
                format!("Not retexturable: {}", if group.texture.is_empty() { "no texture" } else { &group.texture })
            }
        };
        let pixel = group.slot.map(|slot| self.vehicle.slots[slot].size).map(|[width, height]| {
            let at = hover.uv.fract_gl() * glam::Vec2::new(width as f32, height as f32);
            format!("   pixel {}, {}", at.x as u32, at.y as u32)
        });
        let parts =
            self.describe_parts(hover, group.slot, display).map(|parts| format!("   {parts}")).unwrap_or_default();
        Some(format!("{place}{parts}{}   {}", pixel.unwrap_or_default(), group.material))
    }

    /// The part of the body or bag under the pointer, and the others that show the same place on the texture.
    fn describe_parts(&self, hover: &Hover, slot: Option<usize>, display: &Display) -> Option<String> {
        let parts = &self.vehicle.mesh.parts;
        let name = parts.name(*hover.triangles.first()?)?;
        let sharing = slot.map(|slot| self.vehicle.shown_at(slot, hover.uv, display)).unwrap_or_default();
        let others: BTreeSet<_> = sharing.into_iter().filter_map(|t| parts.name(t)).filter(|&o| o != name).collect();
        let others: Vec<_> = others.into_iter().collect();
        Some(if others.is_empty() { name.to_owned() } else { format!("{name} (same paint: {})", others.join("; ")) })
    }
}

/// A tool in the strip: its icon over its name.
fn tool_button(ui: &mut egui::Ui, is_chosen: bool, picture: &str, label: &str) -> egui::Response {
    let size = egui::vec2(ui.available_width(), TOOL);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, is_chosen, label));
    let style = ui.style().interact_selectable(&response, is_chosen);
    if is_chosen || response.hovered() {
        ui.painter().rect_filled(rect, style.corner_radius, style.weak_bg_fill);
    }
    let (painter, colour) = (ui.painter(), style.text_color());
    let line = |height: f32, text: &str, size: f32| {
        let at = egui::pos2(rect.center().x, rect.top() + height);
        painter.text(at, egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(size), colour);
    };
    line(17.0, picture, 22.0);
    line(36.0, label, 11.0);
    response
}

/// A field to search with, which has the keys as soon as it appears.
pub fn search_field(ui: &mut egui::Ui, search: &mut String, hint: &str) -> egui::Response {
    let id = ui.scope_id().with("search");
    let pass = ui.ctx().cumulative_pass_nr();
    let before: Option<u64> = ui.data(|data| data.get_temp(id));
    ui.data_mut(|data| data.insert_temp(id, pass));
    let hint = format!("{}  {hint}", icon::MAGNIFYING_GLASS);
    let field = egui::TextEdit::singleline(search).hint_text(hint).desired_width(f32::INFINITY);
    let response = ui.add(field.margin(egui::vec2(8.0, 6.0)));
    if before.is_none_or(|before| before + 1 < pass) {
        response.request_focus();
    }
    response
}

/// How the model is shown.
fn show_menu(ui: &mut egui::Ui, display: &mut Display) {
    ui.checkbox(&mut display.lit, "Lit").on_hover_text("Simple shading; off shows the plain texture colours");
    ui.checkbox(&mut display.wireframe, "Wireframe");
    ui.checkbox(&mut display.grid, "Grid").on_hover_text("One-metre squares");
    ui.checkbox(&mut display.hidden_parts, "Hidden parts")
        .on_hover_text("Parts the game hides on a freshly spawned vehicle, such as weapons and optional equipment");
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Glass");
        for (glass, label) in [(Glass::Tinted, "Tinted"), (Glass::Dark, "Dark"), (Glass::Hidden, "Hidden")] {
            ui.selectable_value(&mut display.glass, glass, label);
        }
    });
}

/// The words, the font and the colour. Returns whether something was changed.
fn text_fields(
    ui: &mut egui::Ui,
    text: &mut Text,
    fonts: &mut Fonts,
    palettes: &mut Palettes,
    recent: &[Colour],
) -> bool {
    let rows = (text.text.matches('\n').count() + 1).min(4);
    let field = egui::TextEdit::multiline(&mut text.text).desired_rows(rows).desired_width(140.0).hint_text("Text");
    let mut is_changed = ui.add(field).on_hover_text("What it says. Enter starts another line").changed();
    let search = ui.scope_id().with("font search");
    let combo = egui::ComboBox::from_id_salt("font").width(110.0).height(400.0).selected_text(&text.font).truncate();
    let combo = combo.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    combo.show_ui(ui, |ui| {
        let mut wanted: String = ui.data(|data| data.get_temp(search)).unwrap_or_default();
        ui.add(egui::TextEdit::singleline(&mut wanted).hint_text("Search"));
        let words = wanted.to_lowercase();
        for family in fonts.families().iter().filter(|family| family.to_lowercase().contains(&words)) {
            if ui.selectable_label(*family == text.font, family).clicked() {
                (text.font, is_changed) = (family.clone(), true);
                ui.close();
            }
        }
        ui.data_mut(|data| data.insert_temp(search, wanted));
    });
    let styles = fonts.styles(&text.font);
    for (has, value, label, hint) in
        [(styles.bold, &mut text.bold, "B", "Bold"), (styles.italic, &mut text.italic, "I", "Italic")]
    {
        let button = ui.add_enabled(has, egui::Button::selectable(*value && has, label));
        if button.on_hover_text(hint).on_disabled_hover_text("This font has no such letters").clicked() {
            (*value, is_changed) = (!*value, true);
        }
    }
    is_changed | palettes.button(ui, recent, &mut text.colour)
}

/// `None` when the user changed their mind.
fn choose_picture() -> Result<Option<Picture>> {
    rfd::FileDialog::new().add_filter("PNG", &["png"]).pick_file().map(|path| read_picture(&path)).transpose()
}

/// A row for each moving part. What is painted stays the same however they are shown.
fn parts_menu(ui: &mut egui::Ui, vehicle: &Vehicle, states: &mut [PartState]) {
    const ALL: [PartState; 3] = [PartState::Closed, PartState::Open, PartState::Hidden];
    egui::ScrollArea::vertical().max_height(500.0).show(ui, |ui| {
        egui::Grid::new("moving parts").num_columns(4).show(ui, |ui| {
            for (part, state) in vehicle.mesh.rig.parts.iter().zip(&mut *states) {
                ui.label(&part.name);
                let [closed, open] = part.kind.states();
                for (value, label) in ALL.into_iter().zip([closed, open, "Hidden"]) {
                    ui.selectable_value(state, value, label);
                }
                ui.end_row();
            }
        });
    });
    ui.separator();
    if ui.button("Reset").on_hover_text("As they were when the vehicle was opened").clicked() {
        states.copy_from_slice(&vehicle.mesh.rig.start());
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

fn turn_field(ui: &mut egui::Ui, turn: &mut f32) -> bool {
    ui.label("Turn");
    let mut degrees = turn.to_degrees();
    let field = egui::DragValue::new(&mut degrees).range(-180.0..=180.0).max_decimals(1).suffix("°");
    let hint = "Clockwise. The round handle turns it too, with Shift in steps of 15°";
    let is_changed = ui.add(field).on_hover_text(hint).changed();
    if is_changed {
        *turn = degrees.to_radians();
    }
    is_changed
}

fn flip_buttons(ui: &mut egui::Ui, flips: &mut [bool; 2]) -> bool {
    let mut is_changed = false;
    for (side, label, hint) in [(0, "Flip across", "Left and right"), (1, "Flip down", "Top and bottom")] {
        if ui.button(label).on_hover_text(hint).clicked() {
            flips[side] = !flips[side];
            is_changed = true;
        }
    }
    is_changed
}

/// A small button that must be clicked twice, as what it deletes does not come back.
pub fn delete_button(ui: &mut egui::Ui, hint: &str) -> bool {
    let id = ui.next_auto_id().with("delete");
    let is_asking = ui.data(|data| data.get_temp(id)).unwrap_or(false);
    let label = if is_asking { "Delete for good?" } else { "x" };
    let button = ui.small_button(label).on_hover_text(hint);
    let is_clicked = button.clicked(); // not within `data_mut`: both lock the context
    if is_clicked || button.clicked_elsewhere() {
        ui.data_mut(|data| data.insert_temp(id, is_clicked && !is_asking));
    }
    is_asking && is_clicked
}

/// A slider for a share from 0 to 1, shown as a percentage.
pub fn percent_slider(ui: &mut egui::Ui, label: &str, value: &mut f32, lowest: f32, hint: &str) -> egui::Response {
    ui.label(label);
    let mut percent = *value * 100.0;
    let slider = egui::Slider::new(&mut percent, lowest..=100.0).fixed_decimals(0).suffix("%");
    let response = ui.add(slider).on_hover_text(hint);
    if response.changed() {
        *value = percent / 100.0;
    }
    response
}

/// The slot to begin with.
fn first_used(vehicle: &Vehicle) -> usize {
    let is_used = |slot: &Slot| slot.number.is_some() && slot.triangles > 0 && !slot.empty_in_game;
    let slots = &vehicle.mesh.slots;
    slots.iter().position(is_used).or(slots.iter().position(|slot| slot.number.is_some())).unwrap_or(0)
}

fn slot_title(vehicle: &Vehicle, slot: usize) -> String {
    let Some(info) = vehicle.mesh.slots.get(slot) else { return String::new() };
    if info.selection == SQUAD_LOGO {
        return "Squad logo".into();
    }
    let file = info.texture.rsplit('\\').next().unwrap_or_default();
    let number = info.number.unwrap_or(info.origin.number);
    format!("{number}: {}   {}", info.selection, if file.is_empty() { "no texture" } else { file })
}

fn shortened(name: &str, most: usize) -> String {
    if name.chars().count() <= most {
        name.to_owned()
    } else {
        format!("{}...", name.chars().take(most - 3).collect::<String>())
    }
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

fn row_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body) + ui.text_style_height(&egui::TextStyle::Small) + 10.0
}

/// A button with the sign of a list, which the font does not have.
fn list_button(ui: &mut egui::Ui, label: &str, content: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let menu = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let button = egui::containers::menu::MenuButton::new(format!("{label}     ")).config(menu);
    let (button, _) = button.ui(ui, |ui| {
        ui.set_width(LIST.x);
        content(ui);
    });
    let colour = ui.visuals().text_color();
    paint_arrow(ui.painter(), button.rect.right_center() - egui::vec2(12.0, 0.0), true, colour);
    button
}

/// Points down, or to the right.
fn paint_arrow(painter: &egui::Painter, at: egui::Pos2, is_down: bool, colour: egui::Color32) {
    let corners = [[-4.0, -2.0], [4.0, -2.0], [0.0, 3.0]];
    let corners = corners.map(|[x, y]| at + if is_down { egui::vec2(x, y) } else { egui::vec2(y, -x) });
    painter.add(egui::Shape::convex_polygon(corners.into(), colour, egui::Stroke::NONE));
}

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

fn row_text(ui: &egui::Ui, rect: egui::Rect, name: &str, details: &str, colour: egui::Color32, weak: egui::Color32) {
    let painter = ui.painter_at(rect.with_max_x(rect.right() - rect.height()));
    let line = |at, text: &str, font: egui::TextStyle, colour| {
        painter.text(at, egui::Align2::LEFT_TOP, text, font.resolve(ui.style()), colour).left_bottom()
    };
    let below = line(rect.min + egui::vec2(8.0, 4.0), name, egui::TextStyle::Body, colour);
    line(below, details, egui::TextStyle::Small, weak);
}

enum Clicked {
    Row,
    Star,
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
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::click());
    let style = ui.style().interact_selectable(&response, is_current);
    if is_current || response.hovered() {
        ui.painter().rect_filled(rect, style.corner_radius, style.weak_bg_fill);
    }
    let name = if object.name.is_empty() { &object.class } else { &object.name };
    let details = format!("{}   {}", object.class, object.faction);
    let (name, details) = match colour {
        Some(colour) => (colour, format!("{name}   {details}")),
        None => (name.as_str(), details),
    };
    let details_colour = if is_current { style.text_color() } else { ui.visuals().weak_text_color() };
    row_text(ui, rect, name, &details, style.text_color(), details_colour);
    if let Some(is_favourite) = is_favourite {
        let (_, star) = rect.split_left_right_at_x(rect.right() - height);
        let star = ui.interact(star, response.id.with("star"), egui::Sense::click());
        if is_favourite || response.hovered() || star.hovered() {
            let colour = if star.hovered() { ui.visuals().strong_text_color() } else { style.text_color() };
            paint_star(ui.painter(), star.rect.center(), is_favourite, colour);
        }
        let hint = if is_favourite { "No longer a favourite" } else { "Keep it at the top, as a favourite" };
        if star.on_hover_text(hint).clicked() {
            return Some(Clicked::Star);
        }
    }
    response.on_hover_text(object.category.label()).clicked().then_some(Clicked::Row)
}

fn paint_star(painter: &egui::Painter, centre: egui::Pos2, is_filled: bool, colour: egui::Color32) {
    let point = |number: usize| {
        let length = if number.is_multiple_of(2) { 7.0 } else { 3.0 };
        centre + length * egui::Vec2::angled(std::f32::consts::TAU * (number as f32 / 10.0 - 0.25))
    };
    let outline: Vec<_> = (0..10).map(point).collect();
    if is_filled {
        // a star is not convex, but the kites from its middle to its tips are
        let mut fill = egui::Mesh::default();
        fill.colored_vertex(centre, colour);
        outline.iter().for_each(|corner| fill.colored_vertex(*corner, colour));
        (0..10).for_each(|number| fill.add_triangle(0, number + 1, (number + 1) % 10 + 1));
        painter.add(fill);
    }
    painter.add(egui::Shape::closed_line(outline, egui::Stroke::new(1.0, colour)));
}

//! The window: starting up, the toolbar and the panels.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Event};
use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use egui_phosphor::regular as icon;
use paint_core::Document;
use paint_ui::autosave::About;
use paint_ui::brushes::Brushes;
use paint_ui::canvas::{Canvas, Kind, Tool};
use paint_ui::controls::Mouse;
use paint_ui::decals::Decals;
use paint_ui::editor::{Editor, Scenery, Wish, staying_open};
use paint_ui::gpu::Gpu;
use paint_ui::job::Job;
use paint_ui::kept::Kept;
use paint_ui::menus::Menus;
use paint_ui::mesh::PartState;
use paint_ui::model::Display;
use paint_ui::open::Open;
use paint_ui::palettes::Palettes;
use paint_ui::remembered::Remembered;
use paint_ui::shortcuts::{Action, Shortcut, Shortcuts};
use paint_ui::theme;
use paint_ui::widgets::{Clicked, list_button, list_row, row_height, search_field, shortened};

use crate::catalogue::{Catalogue, Entry};
use crate::places::Places;
use crate::steam;
use crate::tabs::{self, Behind, ExportedAs, is_unsaved};
use crate::tasks::{Busy, Dialog, Next, PROJECT};
use crate::vehicle::{INSIDE, OUTSIDE, Vehicle, is_inside};

/// Width of the strip with the tools.
const TOOLS: f32 = 72.0;
/// The size of the list of vehicles as a menu.
const LIST: egui::Vec2 = egui::vec2(380.0, 560.0);
/// Letters of the vehicle's name in the bar.
const LONGEST_NAME: usize = 32;
/// Between two autosaves, at least.
const AUTOSAVE: Duration = Duration::from_secs(20);
/// Behind the model.
pub const BACKGROUND: [u8; 3] = [27, 30, 34];

pub struct App {
    gpu: Arc<Gpu>,
    stage: Stage,
    /// The prefab to open once the game is read.
    open_first: Option<String>,
    places: Places,
}

enum Stage {
    Reading(Job<Start>),
    Failed(String),
    Ready(Box<(DockState<Tab>, Workspace)>),
}

struct Start {
    catalogue: Catalogue,
    remembered: Kept<Remembered>,
    recent_projects: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    Model,
    Uv,
    Layers,
    Slots,
}

/// Everything there is once the game is read.
pub struct Workspace {
    pub gpu: Arc<Gpu>,
    pub catalogue: Arc<Catalogue>,
    pub search: String,
    /// The start screen offers the list.
    pub choosing: bool,
    /// The tab in front; `None` for the start screen.
    pub open: Option<Open<Vehicle>>,
    /// How it is shown.
    pub display: Display,
    pub exported_as: ExportedAs,
    /// The other tabs, from the left, without the one in front, whose place among them is `place`.
    pub behind: Vec<Behind>,
    pub place: usize,
    pub tool: Tool,
    pub brushes: Brushes,
    pub palettes: Palettes,
    pub decals: Decals,
    pub shortcuts: Shortcuts,
    mouse: Mouse,
    pub error: Option<String>,
    pub places: Places,
    pub remembered: Kept<Remembered>,
    /// Those that the start screen offers.
    pub recent_projects: Vec<PathBuf>,
    pub busy: Option<Busy>,
    pub dialog: Option<Dialog>,
    /// The window may close without another question.
    pub may_close: bool,
    title: String,
    pub unfinished: Option<f64>,
    effects_open: bool,
    wish: Option<Wish>,
}

impl App {
    pub fn new(ctx: &egui::Context, gpu: Gpu, open_first: Option<String>, places: Places) -> Self {
        theme::apply(ctx);
        ctx.add_plugin(Menus::default());
        let remembered = places.remembered();
        let read = move || {
            let catalogue = Catalogue::load(&steam::find_game()?)?;
            // not in the window's thread: a drive that is away can take long to answer
            let remembered = Kept::<Remembered>::load(remembered);
            Ok(Start { catalogue, recent_projects: remembered.now.projects_there(), remembered })
        };
        Self { gpu: Arc::new(gpu), stage: Stage::Reading(Job::start(ctx, read)), open_first, places }
    }

    /// What goes on whether the window is seen or not.
    pub fn work_in_background(&mut self, ctx: &egui::Context) {
        let Stage::Ready(ready) = &mut self.stage else { return };
        for open in ready.1.tabs_mut() {
            let (vehicle, project) = (&open.vehicle, open.project.as_ref().or(open.recovered_from.as_ref()));
            open.autosave.keep(ctx, &open.canvas.document, AUTOSAVE, || About {
                class: vehicle.path.clone(),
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
                Ok(start) => Stage::Ready(Box::new((default_layout(), self.begin(ui.ctx(), start)))),
                Err(error) => Stage::Failed(format!("{error:#}")),
            };
        }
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
                    ui.heading("Arma Reforger could not be read");
                    ui.label(error.as_str());
                });
            }
            Stage::Ready(ready) => ready.1.show(ui, &mut ready.0),
        }
    }

    fn begin(&mut self, ctx: &egui::Context, start: Start) -> Workspace {
        let (brushes, mut problems) = Brushes::load(ctx, self.places.brushes());
        let (palettes, others) = Palettes::load(self.places.palettes());
        problems.extend(others);
        let mut workspace = Workspace::new(self.gpu.clone(), start, self.places.clone(), brushes, palettes);
        if let Some(prefab) = self.open_first.take() {
            workspace.request(ctx, Next::OpenVehicle(prefab));
        }
        workspace.offer_recovery();
        if workspace.error.is_none() {
            let first = problems.first().map(|problem| format!("{problem:#}"));
            let told: Vec<_> = workspace.remembered.problem.iter().cloned().chain(first).collect();
            workspace.error = (!told.is_empty()).then(|| told.join(". "));
        }
        workspace
    }

    #[cfg(test)]
    pub fn workspace(&mut self) -> Option<&mut Workspace> {
        match &mut self.stage {
            Stage::Failed(error) => panic!("{error}"),
            Stage::Reading(_) => None,
            Stage::Ready(ready) => Some(&mut ready.1),
        }
    }
}

impl eframe::App for App {
    /// Also called while the window is minimised, when it can be closed from the taskbar.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.work_in_background(ctx);
        if let Stage::Ready(ready) = &mut self.stage
            && ctx.input(|input| input.viewport().close_requested())
        {
            ready.1.closing(ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self) {
        if let Stage::Ready(ready) = &mut self.stage {
            ready.1.leave();
        }
    }
}

fn default_layout() -> DockState<Tab> {
    let mut dock = DockState::new(vec![Tab::Model]);
    let tree = dock.main_surface_mut();
    let [_, right] = tree.split_right(NodeIndex::root(), 0.62, vec![Tab::Uv]);
    tree.split_below(right, 0.62, vec![Tab::Layers, Tab::Slots]);
    dock
}

impl TabViewer for Workspace {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::unique(*tab)
    }

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        match tab {
            Tab::Model => "3D",
            Tab::Uv => "UV",
            Tab::Layers => "Layers",
            Tab::Slots => "Textures",
        }
        .into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::Model => {
                self.view_options(ui);
                self.with_scenery(|editor, scenery| editor.model(ui, scenery));
            }
            Tab::Uv => {
                let title = self.open.as_ref().map(|open| slot_title(&open.vehicle, open.slot)).unwrap_or_default();
                self.with_scenery(|editor, scenery| editor.uv(ui, &title, scenery));
            }
            Tab::Layers => {
                self.editor().layers(ui);
                self.grant_wish();
            }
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

impl Workspace {
    fn new(gpu: Arc<Gpu>, start: Start, places: Places, brushes: Brushes, palettes: Palettes) -> Self {
        let Start { catalogue, remembered, recent_projects } = start;
        Self {
            gpu,
            catalogue: Arc::new(catalogue),
            search: String::new(),
            choosing: false,
            open: None,
            display: Display::default(),
            exported_as: ExportedAs::new(String::new()),
            behind: Vec::new(),
            place: 0,
            tool: Tool::default(),
            brushes,
            palettes,
            decals: Decals::new(places.decals()),
            shortcuts: Shortcuts::default(),
            mouse: Mouse::default(),
            error: None,
            places,
            remembered,
            recent_projects,
            busy: None,
            dialog: None,
            may_close: false,
            title: String::new(),
            unfinished: None,
            effects_open: false,
            wish: None,
        }
    }

    fn show(&mut self, ui: &mut egui::Ui, dock: &mut DockState<Tab>) {
        self.finish_work(ui.ctx());
        if let Some(open) = &mut self.open {
            if self.display.shared {
                open.find_shared(&self.gpu);
            }
            open.show_selection(&self.gpu);
        }
        if !self.is_blocked() {
            self.take_dropped(ui.ctx());
            self.keys(ui);
        }
        if self.open.is_some() {
            self.painting(ui, dock);
        } else {
            if !self.behind.is_empty() {
                self.show_tabs(ui);
            }
            egui::Panel::bottom("readout").show(ui, |ui| self.readout(ui));
            egui::CentralPanel::default().show(ui, |ui| self.start_screen(ui));
        }
        self.look_after_menus(ui.ctx());
        self.show_dialogs(ui.ctx());
        if let Some(open) = &mut self.open {
            if open.is_selection_outdated() {
                ui.ctx().request_repaint(); // it changed in this frame, and is marked in the next one
            }
            // before egui draws this frame, so that paint is seen at once
            open.canvas.upload(&self.gpu, &open.vehicle);
        }
        self.remember_painting();
        self.update_title(ui.ctx());
    }

    fn show_tabs(&mut self, ui: &mut egui::Ui) {
        let strip = egui::Panel::top("project tabs").exact_size(tabs::HEIGHT).frame(egui::Frame::NONE);
        strip.show(ui, |ui| self.tab_strip(ui));
    }

    /// The panels round an open vehicle.
    fn painting(&mut self, ui: &mut egui::Ui, dock: &mut DockState<Tab>) {
        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        self.show_tabs(ui);
        egui::Panel::top("options").show(ui, |ui| self.editor().tool_options(ui));
        self.grant_wish();
        let strip = egui::Frame::side_top_panel(ui.style()).inner_margin(4);
        let strip = egui::Panel::left("tools").resizable(false).exact_size(TOOLS).frame(strip);
        strip.show(ui, |ui| self.editor().tools(ui));
        if self.tool.kind != Kind::Transform {
            self.editor().end_transform(Canvas::apply_transform); // another tool was chosen
        }
        egui::Panel::bottom("readout").show(ui, |ui| self.readout(ui));
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let mut style = Style::from_egui(ui.style());
            style.tab.tab_body.inner_margin = 6.into();
            DockArea::new(dock)
                .style(style)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .show_inside(ui, self);
        });
        self.editor().effects(ui.ctx());
        self.editor().finish_change(ui.ctx());
    }

    /// What the shared panels work on.
    pub fn editor(&mut self) -> Editor<'_, Vehicle> {
        Editor {
            program: PROJECT.program,
            open: self.open.as_mut(),
            display: &mut self.display,
            tool: &mut self.tool,
            brushes: &mut self.brushes,
            palettes: &mut self.palettes,
            decals: &mut self.decals,
            shortcuts: &self.shortcuts,
            recent: &self.remembered.now.colours,
            error: &mut self.error,
            unfinished: &mut self.unfinished,
            effects_open: &mut self.effects_open,
            wish: &mut self.wish,
        }
    }

    fn with_scenery(&mut self, show: impl FnOnce(&mut Editor<'_, Vehicle>, &Scenery<'_>)) {
        let mouse = self.mouse.clone();
        let scenery = Scenery { mouse: &mouse, background: BACKGROUND, worn: None };
        show(&mut self.editor(), &scenery);
    }

    /// Does what the shared panels leave to the program.
    fn grant_wish(&mut self) {
        match self.wish.take() {
            Some(Wish::DeleteLastLayer) => self.dialog = Some(Dialog::DeleteLastLayer),
            Some(Wish::ShowModel(model, _)) => self.error = Some(format!("It was placed on {model}, not on this one")),
            None => {}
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

    fn keys(&mut self, ui: &egui::Ui) {
        // the numbers of the layers must stay what they are while one is dragged
        if ui.text_edit_focused() || egui::DragAndDrop::has_any_payload(ui.ctx()) {
            return;
        }
        for event in ui.input(|input| input.events.clone()) {
            let Some(action) = Shortcut::of(&event).and_then(|key| self.shortcuts.action(key)) else { continue };
            // these would take what is in the middle of a drag as it is
            let is_painting = self.open.as_ref().is_some_and(|open| open.canvas.is_painting());
            if is_painting
                && matches!(
                    action,
                    Action::Open
                        | Action::Save
                        | Action::SaveAs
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

    fn act(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Open => self.choose_project(ctx),
            Action::CloseTab => self.request(ctx, Next::CloseTab(self.place)),
            Action::NextTab => self.step_tab(1),
            Action::PreviousTab => self.step_tab(-1),
            _ if self.open.is_none() => {}
            Action::Save => self.save(ctx, false, None),
            Action::SaveAs => self.save(ctx, true, None),
            Action::NewTab => self.new_tab(),
            _ => {
                self.editor().act(ctx, action);
                self.grant_wish();
            }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let mut chosen = None;
            ui.menu_button("File", |ui| {
                for (label, action, hint) in [
                    ("New tab", Action::NewTab, "Open something else as well"),
                    ("Open...", Action::Open, "Open a project, in a tab of its own"),
                    ("Save", Action::Save, "Save the project"),
                    ("Save as...", Action::SaveAs, "Save it as another file"),
                    ("Close tab", Action::CloseTab, "It asks first if something is not saved"),
                ] {
                    let key = self.shortcuts.of(action).map_or(String::new(), |key| key.to_string());
                    if ui.add(egui::Button::new(label).shortcut_text(key)).on_hover_text(hint).clicked() {
                        chosen = Some(action);
                    }
                }
                ui.separator();
                let hint = "Write a mod with the painted vehicle, for Arma Reforger Tools";
                if ui.button("Export...").on_hover_text(hint).clicked() {
                    self.offer_export();
                }
                let hint = "Put the painted vehicle on the Workshop, or a new version of it";
                if ui.button("Publish...").on_hover_text(hint).clicked() {
                    self.offer_to_publish();
                }
            });
            ui.separator();
            let document = self.open.as_ref().map(|open| &open.canvas.document);
            for (can, picture, hint, action) in [
                (document.is_some_and(Document::can_undo), icon::ARROW_U_UP_LEFT, "Undo the last change", Action::Undo),
                (document.is_some_and(Document::can_redo), icon::ARROW_U_UP_RIGHT, "Redo: do it again", Action::Redo),
            ] {
                let button = ui.add_enabled(can, egui::Button::new(picture));
                if button.on_hover_text(self.shortcuts.hint(hint, action)).clicked() {
                    chosen = Some(action);
                }
            }
            ui.separator();
            let name = self.open.as_ref().map_or("Choose a vehicle", |open| &open.vehicle.name);
            let button = list_button(ui, &shortened(name, LONGEST_NAME), LIST.x, |ui| {
                ui.set_height(LIST.y.min(ui.ctx().content_rect().height() - 100.0));
                self.vehicle_list(ui);
            });
            button.on_hover_text("Paint another vehicle, in a tab of its own");
            ui.separator();
            let hint = "Start Arma Reforger with the painted vehicle as it is now. Needs Arma Reforger Tools";
            if ui.button("Try in game").on_hover_text(hint).clicked() {
                self.try_in_game(ui.ctx());
            }
            if let Some(action) = chosen {
                self.act(ui.ctx(), action);
            }
        });
    }

    /// Says what is open and whether it has unsaved changes.
    fn update_title(&mut self, ctx: &egui::Context) {
        let title = match &self.open {
            Some(open) => {
                let mark = if is_unsaved(open, &self.exported_as) { "*" } else { "" };
                let file = open.project.as_ref().and_then(|path| path.file_name());
                let file = file.map(|name| format!("{} - ", name.to_string_lossy())).unwrap_or_default();
                format!("{mark}{file}{} ({}) - {}", open.vehicle.name, open.vehicle.short(), PROJECT.program)
            }
            None => PROJECT.program.into(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// The bottom line: an error, or what the pointer is on.
    fn readout(&self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if let Some(problem) = self.tabs().find_map(|(_, open, _)| open.autosave.problem.as_ref()) {
                ui.colored_label(ui.visuals().error_fg_color, format!("Autosave does not work: {problem}"));
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return;
            }
            let Some(open) = &self.open else { return };
            if let Some(note) = open.canvas.placing_note(&self.tool) {
                ui.colored_label(ui.visuals().warn_fg_color, note);
            } else if open.canvas.is_object_shared(&self.tool) {
                let text = "Several parts use the same place on the texture here, so it is on all of them, in the game as \
                            well. Shared, over the 3D view, shows where that is.";
                ui.colored_label(ui.visuals().warn_fg_color, text);
            } else if let Some(text) = describe_hover(open) {
                ui.add(egui::Label::new(text).truncate());
            } else {
                let hint = format!(
                    "Left: paint. Alt+left: take the colour. Alt+right drag: brush size. {}. Wheel: zoom to the pointer. \
                     Right click: show the texture.",
                    self.mouse.buttons.describe()
                );
                ui.add(egui::Label::new(egui::RichText::new(hint).weak()).truncate());
            }
        });
    }

    fn vehicle_list(&mut self, ui: &mut egui::Ui) {
        enum Row<'a> {
            Title(&'static str),
            Vehicle(&'a Entry),
        }
        search_field(ui, &mut self.search, "Search the vehicles");
        let catalogue = self.catalogue.clone();
        let search = self.search.trim().to_lowercase();
        let is_wanted = |entry: &&Entry| {
            let text = format!("{} {}", entry.name, entry.short()).to_lowercase();
            search.split_whitespace().all(|word| text.contains(word))
        };
        let found: Vec<_> = catalogue.vehicles.iter().filter(is_wanted).collect();
        ui.weak(format!("{} found", found.len()));
        let mut rows = Vec::new();
        // a search is for one of all
        if search.is_empty() {
            let Remembered { favourites, painted, .. } = &self.remembered.now;
            for (title, paths) in [("Favourites", favourites), ("Painted last", painted)] {
                let entries: Vec<_> = paths.iter().filter_map(|path| catalogue.find(path)).collect();
                if !entries.is_empty() {
                    rows.push(Row::Title(title));
                    rows.extend(entries.into_iter().map(Row::Vehicle));
                }
            }
            if !rows.is_empty() {
                rows.push(Row::Title("All"));
            }
        }
        rows.extend(found.into_iter().map(Row::Vehicle));

        let current = self.open.as_ref().map(|open| open.vehicle.path.clone());
        let height = row_height(ui);
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, height, rows.len(), |ui, shown| {
            for row in &rows[shown] {
                let entry = match row {
                    Row::Vehicle(entry) => entry,
                    Row::Title(title) => {
                        let size = egui::vec2(ui.available_width(), height);
                        ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Max), |ui| {
                            ui.set_min_height(height);
                            ui.strong(*title);
                        });
                        continue;
                    }
                };
                let is_current = current.as_ref() == Some(&entry.path);
                let is_favourite = Some(self.remembered.now.is_favourite(&entry.path));
                match list_row(ui, &entry.name, entry.short(), &entry.path, is_current, is_favourite, height) {
                    Some(Clicked::Row) => {
                        self.request(ui.ctx(), Next::OpenVehicle(entry.path.clone()));
                        ui.close();
                    }
                    Some(Clicked::Star) => {
                        self.remembered.now.toggle_favourite(&entry.path);
                        self.error = self.remembered.save().err().map(|error| format!("{error:#}"));
                    }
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
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| self.vehicle_list(ui));
                return;
            }
            ui.add_space(ui.available_height() / 8.0);
            ui.heading(PROJECT.program);
            ui.weak("Paint the vehicles of Arma Reforger");
            ui.small(concat!("Version ", env!("CARGO_PKG_VERSION")));
            ui.add_space(20.0);
            let button = |ui: &mut egui::Ui, label| ui.add(egui::Button::new(label).min_size([220.0, 36.0].into()));
            if button(ui, "New").on_hover_text("Choose what to paint").clicked() {
                self.choosing = true;
            }
            let hint = self.shortcuts.hint("Go on with a saved one", Action::Open);
            if button(ui, "Open project...").on_hover_text(hint).clicked() {
                self.choose_project(ui.ctx());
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
        ui.horizontal_wrapped(|ui| {
            self.editor().view_buttons(ui);
            self.editor().show_button(ui, None);
            let Some(open) = &self.open else { return };
            let states = &mut self.display.parts;
            let (button, _) = staying_open("Parts").ui(ui, |ui| parts_menu(ui, &open.vehicle, states));
            button.on_hover_text("Hide doors, wheels and the like, to reach what they cover");
            ui.separator();
            let shown = [OUTSIDE, INSIDE].map(|part| states[part] != PartState::Hidden);
            for (label, wanted, hint) in [
                ("All", [true, true], "The whole vehicle"),
                ("Outside", [true, false], "Only what is seen from outside. The rest is not painted either"),
                ("Inside", [false, true], "Only the interior. The rest is neither in the way nor painted"),
            ] {
                if ui.selectable_label(shown == wanted, label).on_hover_text(hint).clicked() {
                    for (part, is_shown) in [OUTSIDE, INSIDE].into_iter().zip(wanted) {
                        states[part] = if is_shown { PartState::Closed } else { PartState::Hidden };
                    }
                }
            }
            ui.separator();
            self.editor().shared_button(ui, "all wheels");
        });
    }

    fn slots(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &mut self.open else { return };
        let vehicle = open.vehicle.clone();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0; // many slots and their sizes
            ui.strong(&vehicle.name);
            ui.weak(&vehicle.path);
            for (title, inside) in [("Outside", false), ("Inside", true)] {
                ui.separator();
                ui.strong(title);
                let slots = vehicle.mesh.slots.iter().enumerate();
                for (index, slot) in slots.filter(|(_, slot)| is_inside(&slot.texture) == inside) {
                    ui.horizontal(|ui| {
                        let off = &mut self.display.switched_off_slots;
                        let mut shown = !off.contains(&index);
                        if ui.checkbox(&mut shown, "").on_hover_text("Show this texture on the model").changed() {
                            if shown {
                                off.remove(&index)
                            } else {
                                off.insert(index)
                            };
                        }
                        if ui.selectable_label(open.slot == index, &slot.selection).clicked() {
                            open.select_slot(index);
                        }
                    });
                    let layout = &vehicle.slots[index];
                    let painted = if open.canvas.document.is_painted(index) { "painted, " } else { "" };
                    let plain = if layout.has_image { "" } else { ", one colour" };
                    let [width, height] = layout.size;
                    let density = layout.density.map(|density| format!(", {density:.0} pixels per metre"));
                    let density = density.unwrap_or_default();
                    ui.small(format!("{painted}{width} x {height}{plain}{density}")).on_hover_text(&slot.texture);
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
    }

    /// Keeps what goes into the lists by itself. That a damaged file is not written was said at the start.
    fn keep_remembered(&mut self) {
        if self.remembered.problem.is_none()
            && let Err(error) = self.remembered.save()
        {
            self.error = Some(format!("{error:#}"));
        }
    }

    pub fn remember_project(&mut self, path: &std::path::Path) {
        self.recent_projects.retain(|other| other != path);
        self.recent_projects.insert(0, path.to_owned());
        if self.remembered.now.note_project(path) {
            self.keep_remembered();
        }
    }

    /// Notes the colours that were used and what is being painted.
    fn remember_painting(&mut self) {
        let path = |vehicle: &Vehicle| vehicle.path.clone();
        if self.remembered.now.note_painting(&mut self.palettes, self.open.as_mut(), path) {
            self.keep_remembered();
        }
    }
}

fn slot_title(vehicle: &Vehicle, slot: usize) -> String {
    let slot = &vehicle.mesh.slots[slot];
    format!("{}   {}", slot.selection, if is_inside(&slot.texture) { "inside" } else { "outside" })
}

fn describe_hover(open: &Open<Vehicle>) -> Option<String> {
    let group = open.vehicle.mesh.group_of(*open.hover.as_ref()?.triangles.first()?);
    let part = group.parts.iter().map(|used| used.part).find(|&part| part > INSIDE);
    let part = part.map(|part| format!("   {}", open.vehicle.parts[part])).unwrap_or_default();
    Some(match group.slot {
        Some(slot) => {
            let [x, y] = open.hovered_pixel(slot)?;
            format!("{}{part}   pixel {x}, {y}", slot_title(&open.vehicle, slot))
        }
        None => format!("Cannot be painted: {}{part}", crate::catalogue::short(&group.material)),
    })
}

/// A row for each part that hangs on the vehicle. What is painted stays the same however they are shown.
fn parts_menu(ui: &mut egui::Ui, vehicle: &Vehicle, states: &mut [PartState]) {
    egui::ScrollArea::vertical().max_height(500.0).show(ui, |ui| {
        for (name, state) in vehicle.parts.iter().zip(&mut *states).skip(INSIDE + 1) {
            let mut is_shown = *state != PartState::Hidden;
            if ui.checkbox(&mut is_shown, name).changed() {
                *state = if is_shown { PartState::Closed } else { PartState::Hidden };
            }
        }
    });
    ui.separator();
    ui.horizontal(|ui| {
        for (label, state) in [("Show all", PartState::Closed), ("Hide all", PartState::Hidden)] {
            if ui.button(label).clicked() {
                states[INSIDE + 1..].fill(state);
            }
        }
    });
}

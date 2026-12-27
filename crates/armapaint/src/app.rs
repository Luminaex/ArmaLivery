//! The window: starting up, the toolbar and the panels.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use eframe::egui::{self, Event, Key, Modifiers};
use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use paint_core::{Combine, Document};

use crate::autosave::{About, Autosave};
use crate::brushes::Brushes;
use crate::camera::View;
use crate::canvas::{Canvas, Kind, Tool};
use crate::catalogue::{Catalogue, Category, Object, Subject};
use crate::game_files::GameFiles;
use crate::gpu::Gpu;
use crate::local_data::Settings;
use crate::moving::PartState;
use crate::selecting::{SelectionMarks, Shape};
use crate::steam;
use crate::tasks::{Busy, Dialog, Job, Next};
use crate::transforming::{Placement, SCALES};
use crate::vehicle::{Display, Glass, SharedTexels, Vehicle, Worn};
use crate::views::{Hover, ModelView, UvView, Work};

pub struct App {
    gpu: Arc<Gpu>,
    stage: Stage,
    /// Class to open once the game is read.
    open_first: Option<String>,
    /// The folder for autosaves.
    autosaves: PathBuf,
    /// The folder for tips and presets.
    brushes: PathBuf,
}

enum Stage {
    Reading(Job<Catalogue>),
    Failed(String),
    Ready(Box<Workspace>),
}

struct Workspace {
    dock: DockState<Tab>,
    panels: Panels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    Objects,
    Model,
    Uv,
    Layers,
    Slots,
}

pub struct Panels {
    pub gpu: Arc<Gpu>,
    pub catalogue: Arc<Catalogue>,
    search: String,
    /// What the list offers.
    pub subject: Subject,
    category: Option<Category>,
    pub open: Option<OpenVehicle>,
    pub display: Display,
    pub backpack: Backpack,
    pub tool: Tool,
    pub brushes: Brushes,
    /// A menu was open as this frame began.
    menu_open: bool,
    pub error: Option<String>,
    /// The folder for autosaves.
    pub autosaves: PathBuf,
    pub busy: Option<Busy>,
    pub dialog: Option<Dialog>,
    /// The user wants to choose another Arma 3 folder, and nothing stands in the way.
    pub pick_arma_folder: bool,
    /// The window may close without another question.
    pub may_close: bool,
    title: String,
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
    /// The layer that is being given another name, and that name.
    pub renaming: Option<(usize, String)>,
    pub slot: usize,
    pub model_view: ModelView,
    uv_view: UvView,
    /// Highlighted in the view the pointer is not in.
    pub hover: Option<Hover>,
}

impl App {
    /// `autosaves` and `brushes`: the folders for them.
    pub fn new(
        ctx: &egui::Context,
        gpu: Gpu,
        open_first: Option<String>,
        autosaves: PathBuf,
        brushes: PathBuf,
    ) -> Self {
        ctx.set_theme(egui::Theme::Dark);
        Self { gpu: Arc::new(gpu), stage: Stage::Reading(read_game(ctx)), open_first, autosaves, brushes }
    }

    /// What goes on whether the window is seen or not.
    pub fn work_in_background(&mut self, ctx: &egui::Context) {
        if let Stage::Ready(workspace) = &mut self.stage
            && let Some(open) = &mut workspace.panels.open
        {
            let (vehicle, project) = (&open.vehicle, open.project.as_ref().or(open.recovered_from.as_ref()));
            open.autosave.keep(ctx, &open.canvas.document, || About {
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
                Ok(catalogue) => {
                    let (brushes, problems) = Brushes::load(ui.ctx(), self.brushes.clone());
                    let mut panels = Panels::new(self.gpu.clone(), catalogue, self.autosaves.clone(), brushes);
                    if let Some(class) = self.open_first.take() {
                        panels.request(ui.ctx(), Next::OpenClass(class));
                    }
                    panels.offer_recovery();
                    if panels.error.is_none() {
                        panels.error = problems.first().map(|problem| format!("{problem:#}"));
                    }
                    Stage::Ready(Box::new(Workspace { dock: default_layout(), panels }))
                }
                Err(error) => Stage::Failed(format!("{error:#}")),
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
                });
            }
            Stage::Ready(workspace) => pick_folder = workspace.show(ui),
        }
        if pick_folder && let Some(folder) = rfd::FileDialog::new().set_title("Choose the Arma 3 folder").pick_folder()
        {
            match (use_folder(folder), &mut self.stage) {
                (Ok(()), stage) => {
                    if let Stage::Ready(workspace) = stage {
                        workspace.panels.give_up_document(); // the question about its changes came first
                    }
                    *stage = Stage::Reading(read_game(ui.ctx()));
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
        }
    }
}

fn read_game(ctx: &egui::Context) -> Job<Catalogue> {
    Job::start(ctx, || {
        let folder = match Settings::load()?.arma_folder {
            Some(folder) => folder,
            None => steam::find_arma()?,
        };
        steam::check_arma_folder(&folder)?;
        Catalogue::load(GameFiles::index(&folder)?)
    })
}

fn use_folder(folder: PathBuf) -> Result<()> {
    steam::check_arma_folder(&folder)?;
    Settings { arma_folder: Some(folder) }.save().context("the folder could not be remembered")
}

fn default_layout() -> DockState<Tab> {
    let mut dock = DockState::new(vec![Tab::Model]);
    let tree = dock.main_surface_mut();
    let [middle, left] = tree.split_left(NodeIndex::root(), 0.2, vec![Tab::Objects]);
    let [_, right] = tree.split_right(middle, 0.6, vec![Tab::Uv]);
    tree.split_below(right, 0.65, vec![Tab::Layers]);
    tree.split_below(left, 0.65, vec![Tab::Slots]);
    dock
}

impl Workspace {
    /// Returns whether the user wants to pick another Arma 3 folder.
    fn show(&mut self, ui: &mut egui::Ui) -> bool {
        let panels = &mut self.panels;
        panels.menu_open = egui::Popup::is_any_open(ui.ctx());
        panels.finish_work(ui.ctx());
        panels.load_extras(ui.ctx());
        if !panels.is_blocked() {
            panels.shortcuts(ui);
        }
        egui::Panel::top("toolbar").show(ui, |ui| panels.toolbar(ui));
        egui::Panel::top("tools").show(ui, |ui| panels.tool_options(ui));
        if panels.tool.kind != Kind::Transform {
            panels.end_transform(Canvas::apply_transform); // another tool was chosen
        }
        egui::Panel::bottom("readout").show(ui, |ui| panels.readout(ui));
        egui::CentralPanel::no_frame().show(ui, |ui| {
            DockArea::new(&mut self.dock)
                .style(Style::from_egui(ui.style()))
                .show_leaf_close_all_buttons(false)
                .show_inside(ui, panels);
        });
        panels.show_dialogs(ui.ctx());
        if let Some(open) = &mut panels.open {
            if open.is_selection_outdated() {
                ui.ctx().request_repaint(); // it changed in this frame, and is marked in the next one
            }
            // before egui draws this frame, so that paint is seen at once
            open.canvas.upload(&panels.gpu, &open.vehicle);
        }
        panels.update_title(ui.ctx());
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
            Tab::Objects => "Objects",
            Tab::Model => "3D",
            Tab::Uv => "UV",
            Tab::Layers => "Layers",
            Tab::Slots => "Slots",
        }
        .into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::Objects => self.object_list(ui),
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
    fn new(gpu: Arc<Gpu>, catalogue: Catalogue, autosaves: PathBuf, brushes: Brushes) -> Self {
        Self {
            gpu,
            catalogue: Arc::new(catalogue),
            search: String::new(),
            subject: Subject::Vehicle,
            category: None,
            open: None,
            display: Display::default(),
            backpack: Backpack::default(),
            tool: Tool::default(),
            brushes,
            menu_open: false,
            error: None,
            autosaves,
            busy: None,
            dialog: None,
            pick_arma_folder: false,
            may_close: false,
            title: String::new(),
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

    fn shortcuts(&mut self, ui: &mut egui::Ui) {
        if ui.egui_wants_keyboard_input() {
            return;
        }
        let ctx = ui.ctx().clone();
        let pressed = |modifiers, key| ctx.input_mut(|input| input.consume_key(modifiers, key));
        // these two do not arrive as keys
        let events = ctx.input(|input| input.events.clone());
        for event in events {
            match event {
                Event::Copy => self.copy(&ctx),
                Event::Paste(_) | Event::PasteImage(_) => self.paste(),
                _ => {}
            }
        }
        // longer combinations first: the shorter ones match them too
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::S) {
            self.save(&ctx, true, None);
        } else if pressed(Modifiers::COMMAND, Key::S) {
            self.save(&ctx, false, None);
        } else if pressed(Modifiers::COMMAND, Key::O) {
            self.choose_project(&ctx);
        } else if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || pressed(Modifiers::COMMAND, Key::Y) {
            self.step(Document::redo);
        } else if pressed(Modifiers::COMMAND, Key::Z) {
            self.step(Document::undo);
        } else if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::N) {
            self.step(Document::add_layer);
        } else if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::I) {
            self.invert_selection();
        } else if pressed(Modifiers::COMMAND, Key::D) {
            self.step(|document| document.select(None));
        } else if pressed(Modifiers::COMMAND, Key::J) {
            self.step(Document::duplicate_layer);
        } else if pressed(Modifiers::COMMAND, Key::E) {
            if self.open.as_ref().is_some_and(|open| open.canvas.document.can_merge_down()) {
                self.step(Document::merge_down);
            }
        } else if pressed(Modifiers::NONE, Key::B) {
            self.tool.kind = Kind::Brush;
        } else if pressed(Modifiers::NONE, Key::E) {
            self.tool.kind = Kind::Eraser;
        } else if pressed(Modifiers::NONE, Key::S) {
            self.tool.kind = Kind::Clone;
        } else if pressed(Modifiers::NONE, Key::G) {
            self.tool.kind = Kind::Fill;
        } else if pressed(Modifiers::NONE, Key::I) {
            self.tool.kind = Kind::Eyedropper;
        } else if pressed(Modifiers::NONE, Key::M) {
            self.tool.kind = Kind::Select;
        } else if pressed(Modifiers::NONE, Key::T) {
            self.tool.kind = Kind::Transform;
        } else if pressed(Modifiers::NONE, Key::Enter) {
            self.end_transform(Canvas::apply_transform);
        } else if pressed(Modifiers::NONE, Key::Escape) {
            self.end_transform(Canvas::cancel_transform);
        } else if pressed(Modifiers::NONE, Key::OpenBracket) {
            self.tool.brush.size = (self.tool.brush.size / 1.15).max(*Tool::SIZES.start());
        } else if pressed(Modifiers::NONE, Key::CloseBracket) {
            self.tool.brush.size = (self.tool.brush.size * 1.15).min(*Tool::SIZES.end());
        } else if pressed(Modifiers::NONE, Key::F)
            && let Some(open) = &mut self.open
        {
            open.frame();
        }
    }

    /// Undo, redo or a change to the layers or the selection, but not in the middle of a stroke. Paint that is being
    /// transformed is put down first.
    pub fn step(&mut self, step: impl FnOnce(&mut Document)) {
        if let Some(open) = self.open.as_mut().filter(|open| !open.canvas.is_painting()) {
            open.canvas.apply_transform();
            step(&mut open.canvas.document);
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
            ctx.copy_text("Paint copied in ArmaPaint".into());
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
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            if ui.button("Open...").on_hover_text("Open a project (Ctrl+O)").clicked() {
                self.choose_project(&ctx);
            }
            ui.add_enabled_ui(self.open.is_some(), |ui| {
                if ui.button("Save").on_hover_text("Save the project (Ctrl+S)").clicked() {
                    self.save(&ctx, false, None);
                }
                if ui.button("Save as...").on_hover_text("Save it as another file (Ctrl+Shift+S)").clicked() {
                    self.save(&ctx, true, None);
                }
                let export = ui.button("Export...").on_hover_text("Write the painted textures as .paa and .png");
                if export.clicked() {
                    self.choose_export(&ctx);
                }
                let gif = ui.button("Export GIF...").on_hover_text("Save a looping picture of it turning round once");
                if gif.clicked() {
                    self.choose_gif(&ctx);
                }
            });
            ui.separator();
            let document = self.open.as_ref().map(|open| &open.canvas.document);
            let (can_undo, can_redo) = document.map_or((false, false), |d| (d.can_undo(), d.can_redo()));
            if ui.add_enabled(can_undo, egui::Button::new("Undo")).on_hover_text("Ctrl+Z").clicked() {
                self.step(Document::undo);
            }
            if ui.add_enabled(can_redo, egui::Button::new("Redo")).on_hover_text("Ctrl+Y").clicked() {
                self.step(Document::redo);
            }
            ui.separator();
            ui.add_enabled_ui(self.open.is_some(), |ui| {
                let frame = ui.button("Frame").on_hover_text("Show the whole model (F)").clicked();
                let mut look = None;
                ui.menu_button("View", |ui| {
                    look = View::ALL.into_iter().find(|(_, label)| ui.button(*label).clicked());
                });
                if let Some(open) = &mut self.open {
                    if let Some((view, _)) = look {
                        open.model_view.camera.look_from(view);
                    }
                    if frame || look.is_some() {
                        open.frame();
                    }
                }
            });
            ui.separator();
            let display = &mut self.display;
            ui.toggle_value(&mut display.lit, "Lit")
                .on_hover_text("Simple shading; off shows the plain texture colours");
            ui.toggle_value(&mut display.wireframe, "Wireframe");
            ui.toggle_value(&mut display.grid, "Grid").on_hover_text("One-metre squares");
            if let Some(open) = self.open.as_ref().filter(|open| !open.vehicle.mesh.rig.parts.is_empty()) {
                let menu = egui::containers::menu::MenuConfig::new()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                let button = egui::containers::menu::MenuButton::new("Parts").config(menu);
                let (button, _) = button.ui(ui, |ui| parts_menu(ui, &open.vehicle, &mut display.parts));
                button.on_hover_text("Open or hide doors, hatches and the like, to reach what they cover");
            }
            ui.toggle_value(&mut display.hidden_parts, "Hidden parts").on_hover_text(
                "Parts the game hides on a freshly spawned vehicle, such as weapons and optional equipment",
            );
            ui.toggle_value(&mut display.helpers, "Helpers")
                .on_hover_text("Rotor blur discs, muzzle flashes, the squad logo plate and faces without a texture");
            ui.toggle_value(&mut display.shared, "Shared").on_hover_text(
                "Marks where several parts, such as both sleeves, use the same place on the texture: paint on one of \
                 them is on all",
            );
            if self.open.as_ref().is_some_and(|open| open.vehicle.category.subject() == Subject::Uniform) {
                ui.toggle_value(&mut self.backpack.shown, "Backpack").on_hover_text(format!(
                    "Wear {} in grey, to see what it covers. Open another backpack to wear that one.",
                    self.backpack.class
                ));
            }
            ui.label("Glass");
            for (glass, label) in [(Glass::Tinted, "Tinted"), (Glass::Dark, "Dark"), (Glass::Hidden, "Hidden")] {
                ui.selectable_value(&mut display.glass, glass, label);
            }
            ui.separator();
            if ui.button("Arma 3 folder...").clicked() {
                self.request(&ctx, Next::PickArmaFolder);
            }
        });
    }

    fn tool_options(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let tool = &mut self.tool;
            for (kind, label, hint) in [
                (Kind::Brush, "Brush", "Paint on the chosen layer (B)"),
                (Kind::Eraser, "Eraser", "Take the chosen layer's paint away (E)"),
                (Kind::Clone, "Clone", "Copy from one place of the model to another; Alt+click chooses the first (S)"),
                (Kind::Fill, "Fill", "Fill a part of the texture with a click (G)"),
                (Kind::Eyedropper, "Eyedropper", "Take a colour from the model (I, or Alt+click with another tool)"),
                (
                    Kind::Select,
                    "Select",
                    "Choose where the other tools may paint, and what is transformed or copied (M)",
                ),
                (Kind::Transform, "Transform", "Move, turn, scale or flip the selected paint of the chosen layer (T)"),
            ] {
                ui.selectable_value(&mut tool.kind, kind, label).on_hover_text(hint);
            }
            ui.separator();
            if !matches!(tool.kind, Kind::Eraser | Kind::Clone | Kind::Select | Kind::Transform) {
                ui.label("Colour");
                ui.color_edit_button_srgb(&mut tool.colour);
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
                    if ui.add(slider).on_hover_text("Diameter on the model; [ and ] change it").changed() {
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
                    ui.toggle_value(&mut tool.mirror, "Mirror")
                        .on_hover_text("Paint the same on the other side of the model, left and right");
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
                Kind::Transform => self.transform_options(ui),
            }
            let has_selection = self.open.as_ref().is_some_and(|open| open.canvas.document.selection().is_some());
            if has_selection && !matches!(self.tool.kind, Kind::Select | Kind::Transform | Kind::Eyedropper) {
                ui.separator();
                ui.weak("Only within the selection");
                self.clear_selection_button(ui);
            }
        });
    }

    fn clear_selection_button(&mut self, ui: &mut egui::Ui) {
        if ui
            .button("Clear selection")
            .on_hover_text("Select nothing, so that everything can be painted (Ctrl+D)")
            .clicked()
        {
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
            if ui.button("Invert").on_hover_text("Select everything else (Ctrl+Shift+I)").clicked() {
                self.invert_selection();
            }
            self.clear_selection_button(ui);
            if ui.button("Copy").on_hover_text("The selected paint of the chosen layer (Ctrl+C)").clicked() {
                self.copy(ui.ctx());
            }
        });
        let paste = ui.add_enabled(has_copy, egui::Button::new("Paste"));
        if paste.on_hover_text("On a new layer, where it was, ready to be moved (Ctrl+V)").clicked() {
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
        ui.label("Turn");
        let mut degrees = turn.to_degrees();
        let field = egui::DragValue::new(&mut degrees).range(-180.0..=180.0).max_decimals(1).suffix("°");
        if ui.add(field).on_hover_text("Clockwise. The round handle turns it too, with Shift in steps of 15°").changed()
        {
            (turn, is_changed) = (degrees.to_radians(), true);
        }
        ui.label("Scale");
        let mut percent = scale * 100.0;
        let range = SCALES.start() * 100.0..=SCALES.end() * 100.0;
        let field = egui::DragValue::new(&mut percent).range(range).max_decimals(1).suffix("%");
        if ui.add(field).on_hover_text("The corners of the box scale it too").changed() {
            (scale, is_changed) = (percent / 100.0, true);
        }
        for (side, label, hint) in [(0, "Flip across", "Left and right"), (1, "Flip down", "Top and bottom")] {
            if ui.button(label).on_hover_text(hint).clicked() {
                flips[side] = !flips[side];
                is_changed = true;
            }
        }
        ui.separator();
        ui.add_enabled_ui(now.is_some(), |ui| {
            if ui.button("Apply").on_hover_text("Leave it there (Enter, or choose another tool)").clicked() {
                self.end_transform(Canvas::apply_transform);
            }
            if ui.button("Cancel").on_hover_text("Put it back where it was (Esc)").clicked() {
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

    /// Says what is open and whether it has unsaved changes.
    fn update_title(&mut self, ctx: &egui::Context) {
        let title = match &self.open {
            Some(open) => {
                let mark = if open.canvas.document.has_unsaved_changes() { "*" } else { "" };
                let file = open.project.as_ref().and_then(|path| path.file_name());
                let file = file.map(|name| format!("{} - ", name.to_string_lossy())).unwrap_or_default();
                format!("{mark}{file}{} ({}) - ArmaPaint", open.vehicle.name, open.vehicle.class)
            }
            None => "ArmaPaint".into(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// The bottom line: an error, or what the pointer is on.
    fn readout(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(problem) = self.open.as_ref().and_then(|open| open.autosave.problem.as_ref()) {
                ui.colored_label(ui.visuals().error_fg_color, format!("Autosave does not work: {problem}"));
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            } else if let Some(text) = self.open.as_ref().and_then(|open| open.describe_hover(&self.display)) {
                ui.add(egui::Label::new(text).truncate());
            } else {
                ui.weak("Left: paint. Alt+left: take the colour. Right drag: orbit. Middle drag: pan. Wheel: zoom to the pointer. Right click: show the slot.");
            }
        });
    }

    fn object_list(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (subject, label) in Subject::ALL {
                if ui.selectable_value(&mut self.subject, subject, label).changed() {
                    self.category = None;
                }
            }
        });
        ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search name, class or faction")
                .desired_width(f32::INFINITY),
        );
        egui::ComboBox::from_id_salt("category")
            .width(ui.available_width())
            .selected_text(self.category.map_or("All categories", Category::label))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.category, None, "All categories");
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
        let found: Vec<&Object> = offered.filter(|object| is_wanted(object, &search)).collect();
        ui.weak(format!("{} found", found.len()));

        let current = self.open.as_ref().map(|open| open.vehicle.class.clone());
        let row_height =
            ui.text_style_height(&egui::TextStyle::Body) + ui.text_style_height(&egui::TextStyle::Small) + 6.0;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, row_height, found.len(), |ui, rows| {
            for object in &found[rows] {
                let is_current = current.as_deref() == Some(&object.class);
                if object_row(ui, object, is_current, row_height).clicked() {
                    self.request(ui.ctx(), Next::OpenClass(object.class.clone()));
                }
            }
        });
    }

    fn model(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &mut self.open else {
            ui.centered_and_justified(|ui| ui.weak("Pick something to paint in the list"));
            return;
        };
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
            if ui.button("Fit").clicked() {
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
        };
        let hover = open.uv_view.show(ui, work, open.slot);
        if ui.ui_contains_pointer() {
            open.set_hover(ui.ctx(), hover);
        }
    }

    fn slots(&mut self, ui: &mut egui::Ui) {
        let Some(open) = &mut self.open else { return };
        let vehicle = open.vehicle.clone();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.strong(&vehicle.name);
            ui.weak(&vehicle.class);
            ui.weak(format!("{} ({} triangles)", vehicle.model, vehicle.mesh.triangles.len()));
            ui.separator();
            for (index, slot) in vehicle.mesh.slots.iter().enumerate() {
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
                });
                if let Some(reason) = slot.unpaintable {
                    ui.small(format!("Cannot be painted: {reason}")).on_hover_text(&slot.texture);
                    continue;
                }
                let [width, height] = vehicle.slots[index].size;
                let plain = if vehicle.slots[index].has_image { "" } else { ", no image" };
                let painted = if open.canvas.document.is_painted(index) { "painted, " } else { "" };
                let note = if slot.empty_in_game { ", hidden in game (empty texture)" } else { "" };
                ui.small(format!("{painted}{width} x {height}{plain}, {} triangles{note}", slot.triangles))
                    .on_hover_text(&slot.texture);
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
}

impl OpenVehicle {
    pub fn new(gpu: &Arc<Gpu>, vehicle: Vehicle, document: Document, autosave: Autosave) -> Self {
        let mut canvas = Canvas::new(&vehicle, document);
        canvas.upload(gpu, &vehicle);
        gpu.flush();
        let first_used = vehicle.mesh.slots.iter().position(|slot| slot.triangles > 0 && !slot.empty_in_game);
        Self {
            slot: first_used.unwrap_or(0),
            model_view: ModelView::new(gpu, &vehicle),
            uv_view: UvView::new(gpu),
            hover: None,
            canvas,
            shared: None,
            selected: None,
            project: None,
            recovered_from: None,
            autosave,
            renaming: None,
            vehicle: Arc::new(vehicle),
        }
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

    fn select_slot(&mut self, slot: usize) {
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

fn slot_title(vehicle: &Vehicle, slot: usize) -> String {
    let Some(info) = vehicle.mesh.slots.get(slot) else { return String::new() };
    let file = info.texture.rsplit('\\').next().unwrap_or_default();
    format!("{slot}: {}   {}", info.selection, if file.is_empty() { "no texture" } else { file })
}

/// Name on the first line, class and faction on the second.
fn object_row(ui: &mut egui::Ui, object: &Object, is_current: bool, height: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::click());
    let style = ui.style().interact_selectable(&response, is_current);
    if is_current || response.hovered() {
        ui.painter().rect_filled(rect, style.corner_radius, style.weak_bg_fill);
    }
    let painter = ui.painter_at(rect);
    let name = if object.name.is_empty() { &object.class } else { &object.name };
    let corner = rect.min + egui::vec2(6.0, 2.0);
    let line = |at, text: &str, font: egui::TextStyle, colour| {
        painter.text(at, egui::Align2::LEFT_TOP, text, font.resolve(ui.style()), colour).left_bottom()
    };
    let below = line(corner, name, egui::TextStyle::Body, style.text_color());
    let details = format!("{}   {}", object.class, object.faction);
    let details_colour = if is_current { style.text_color() } else { ui.visuals().weak_text_color() };
    line(below, &details, egui::TextStyle::Small, details_colour);
    response.on_hover_text(object.category.label())
}

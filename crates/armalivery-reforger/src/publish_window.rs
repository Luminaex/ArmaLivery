//! The windows for trying a mod in the game and for bringing it to the Workshop.

use eframe::egui::{self, Id, Modal};

use crate::export_window::{Target, WIDTH};
use crate::identity::Version;

/// The licence of Arma Reforger Tools, which everything goes through.
const LICENCE: &str = "The licence of Arma Reforger Tools allows non-commercial use only: the mod has to be free.";

/// How a mod gets onto the Workshop: the first time by the user in Workbench, then from here.
pub struct PublishWindow {
    pub target: Target,
    /// What changed in the new version.
    pub notes: String,
    version: String,
    /// The mod's version on the Workshop for which `version` was filled in.
    suggested: Option<Option<Version>>,
}

pub enum PublishAnswer {
    OpenInWorkbench,
    /// This version of the mod is on the Workshop already, or none of it is.
    Note(Option<Version>),
    /// Publish this version, with the notes.
    Update(Version),
}

impl PublishWindow {
    pub fn new(target: Target, notes: String) -> Self {
        Self { target, notes, version: String::new(), suggested: None }
    }

    /// `None`: there is no answer yet. `Some(None)`: the window was closed.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<Option<PublishAnswer>> {
        let (mut answer, mut is_open) = (None, true);
        let shown = Modal::new(Id::unique("publish")).show(ctx, |ui| {
            ui.set_width(WIDTH.min(ctx.content_rect().width() - 80.0));
            ui.heading("Publish on the Workshop");
            ui.colored_label(ui.visuals().warn_fg_color, LICENCE);
            ui.add_space(8.0);
            let can_write = self.target.show(ui);
            ui.separator();
            let published = self.target.identity.published();
            if self.suggested != Some(published) {
                self.suggested = Some(published);
                self.version = published.map_or(Version::FIRST, Version::next).to_string();
            }
            answer = match published {
                None => self.first(ui, can_write),
                Some(last) => self.update(ui, can_write, last),
            };
            ui.add_space(8.0);
            is_open = !ui.button("Close").clicked();
        });
        match answer {
            Some(answer) => Some(Some(answer)),
            None if !is_open || shown.should_close() => Some(None),
            None => None,
        }
    }

    fn first(&mut self, ui: &mut egui::Ui, can_write: bool) -> Option<PublishAnswer> {
        let mut answer = None;
        ui.strong("The first time, you publish it yourself in Workbench");
        for step in [
            "1. Open the mod in Workbench with the button below. The project is saved first.",
            "2. In Workbench's Resource Manager, choose Publish to Workshop in the first menu. It asks for a Bohemia \
             account the first time.",
            "3. Fill in the name, a summary, a description and at least one category, and choose a preview image.",
            "4. Leave the version at 1.0.0, choose who can see the mod, and press Publish.",
            "5. Once Workbench says that it is published, close it, come back here and say so.",
        ] {
            ui.label(step);
        }
        ui.add_space(8.0);
        if ui.add_enabled(can_write, egui::Button::new("Open in Workbench")).clicked() {
            answer = Some(PublishAnswer::OpenInWorkbench);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let version = self.version_field(ui, "Published as version");
            let button = ui.add_enabled(can_write && version.is_ok(), egui::Button::new("It is published"));
            if button.on_hover_text("From then on, new versions are published from here").clicked() {
                answer = version.ok().map(|version| PublishAnswer::Note(Some(version)));
            }
        });
        answer
    }

    fn update(&mut self, ui: &mut egui::Ui, can_write: bool, last: Version) -> Option<PublishAnswer> {
        let mut answer = None;
        ui.horizontal(|ui| {
            ui.strong(format!("Version {last} is on the Workshop"));
            if ui.small_button("It is not").on_hover_text("Show the steps for the first time again").clicked() {
                answer = Some(PublishAnswer::Note(None));
            }
        });
        ui.label("What changed:");
        let notes = egui::TextEdit::multiline(&mut self.notes).desired_rows(4).desired_width(f32::INFINITY);
        ui.add(notes.hint_text("Players see this on the mod's page"));
        ui.horizontal(|ui| {
            let version = self.version_field(ui, "New version").ok();
            let is_newer = version.is_some_and(|version| version > last);
            let can_publish = can_write && is_newer && !self.notes.trim().is_empty();
            let button = ui.add_enabled(can_publish, egui::Button::new("Publish update"));
            let hint = format!("Needs a version above {last}, and what changed");
            if button.on_disabled_hover_text(hint).clicked() {
                answer = version.map(PublishAnswer::Update);
            }
        });
        ui.label("The project is saved, and the mod goes to everybody who has it. Workbench does it without a window.");
        answer
    }

    fn version_field(&mut self, ui: &mut egui::Ui, label: &str) -> anyhow::Result<Version> {
        ui.label(label);
        ui.add(egui::TextEdit::singleline(&mut self.version).desired_width(80.0));
        self.version.parse()
    }
}

/// Says what to do in the game that is starting. Returns whether the window stays open.
pub fn show_how_to_try(ctx: &egui::Context, name: &str) -> bool {
    let mut is_open = true;
    let shown = Modal::new(Id::unique("tried")).show(ctx, |ui| {
        ui.set_width(WIDTH.min(ctx.content_rect().width() - 80.0));
        ui.heading("Arma Reforger is starting");
        ui.label("1. Choose Scenarios in the main menu, and play Game Master - Everon or Arland.");
        ui.label(format!("2. Open the Entity Browser and search for \"{}\".", name.trim()));
        ui.label("3. Place the vehicle.");
        ui.add_space(8.0);
        ui.label(
            "The game has settings of its own here, and none of your mods. To try the next change, close the game first.",
        );
        ui.add_space(8.0);
        is_open = !ui.button("Close").clicked();
    });
    is_open && !shown.should_close()
}

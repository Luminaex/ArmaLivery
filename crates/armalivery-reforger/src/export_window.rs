//! The windows before and after an export, and what they have in common with the one for publishing.

use std::path::PathBuf;

use eframe::egui::{self, Id, Modal};
use paint_ui::local_files::show_folder;

use crate::export::{Exported, Place, place};
use crate::identity::Identity;

pub const WIDTH: f32 = 640.0;

/// Which mod to write, and where to.
pub struct Target {
    pub identity: Identity,
    /// The folder in which the mod gets one of its own.
    pub addons: PathBuf,
    /// What is at the place, looked up again when one of the two changes.
    looked_up: Option<Result<(PathBuf, Place), String>>,
}

impl Target {
    pub fn new(identity: Identity, addons: PathBuf) -> Self {
        Self { identity, addons, looked_up: None }
    }

    fn look_up(&self) -> Result<(PathBuf, Place), String> {
        let look_up = || {
            let folder = self.addons.join(self.identity.id()?);
            let place = place(&folder, &self.identity)?;
            anyhow::Ok((folder, place))
        };
        look_up().map_err(|error| format!("{error:#}"))
    }

    /// Asks for both. Returns whether the mod can be written there.
    pub fn show(&mut self, ui: &mut egui::Ui) -> bool {
        egui::Grid::new("target").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Name");
            let name = egui::TextEdit::singleline(&mut self.identity.name).desired_width(f32::INFINITY);
            let hint = "The mod's name, and the vehicle's in the Game Master. Another name makes another mod";
            if ui.add(name).on_hover_text(hint).changed() {
                self.looked_up = None;
            }
            ui.end_row();
            ui.label("Folder");
            ui.horizontal(|ui| {
                if ui.button("Choose...").on_hover_text("The mod gets a folder of its own in it").clicked()
                    && let Some(folder) = rfd::FileDialog::new().set_directory(&self.addons).pick_folder()
                {
                    self.addons = folder;
                    self.looked_up = None;
                }
                ui.add(egui::Label::new(self.addons.display().to_string()).truncate());
            });
            ui.end_row();
        });
        ui.add_space(8.0);
        if self.looked_up.is_none() {
            self.looked_up = Some(self.look_up());
        }
        let (warning, problem) = (ui.visuals().warn_fg_color, ui.visuals().error_fg_color);
        match self.looked_up.as_ref().expect("just looked up") {
            Ok((folder, place)) => {
                ui.label(format!("It goes to {}", folder.display()));
                match place {
                    Place::Free => {}
                    Place::Ours => drop(ui.colored_label(warning, "The last export there is written over.")),
                    Place::Taken => {
                        let text = "There is something else in that folder. Choose another name or folder.";
                        ui.colored_label(problem, text);
                    }
                }
                *place != Place::Taken
            }
            Err(error) => {
                ui.colored_label(problem, error);
                false
            }
        }
    }
}

pub struct ExportWindow {
    pub target: Target,
    /// What the project's file has of the mod.
    saved: Option<Identity>,
}

pub enum ExportAnswer {
    Export,
    Cancel,
}

impl ExportWindow {
    pub fn new(target: Target, saved: Option<Identity>) -> Self {
        Self { target, saved }
    }

    /// `None`: there is no answer yet.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<ExportAnswer> {
        let mut answer = None;
        let shown = Modal::new(Id::unique("export")).show(ctx, |ui| {
            ui.set_width(WIDTH.min(ctx.content_rect().width() - 80.0));
            ui.heading("Export as a mod");
            ui.label("Arma Reforger Tools (free on Steam) opens it.");
            ui.add_space(8.0);
            let can_export = self.target.show(ui);
            if self.saved.as_ref() != Some(&self.target.identity) {
                ui.label("The project is saved first: it keeps by which name and numbers the game knows the mod.");
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(can_export, egui::Button::new("Export")).clicked() {
                    answer = Some(ExportAnswer::Export);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(ExportAnswer::Cancel);
                }
            });
        });
        answer.or_else(|| shown.should_close().then_some(ExportAnswer::Cancel))
    }
}

/// Says where the mod is and how to go on. Returns whether the window stays open.
pub fn show_result(ctx: &egui::Context, exported: &Exported, error: &mut Option<String>) -> bool {
    let mut is_open = true;
    let shown = Modal::new(Id::unique("exported")).show(ctx, |ui| {
        ui.set_width(WIDTH.min(ctx.content_rect().width() - 80.0));
        ui.heading("Exported");
        ui.label(format!("{} files in {}", exported.files.len(), exported.folder.display()));
        ui.add_space(8.0);
        ui.label("To look at it, start Arma Reforger Tools, choose Add Existing Project and open addon.gproj there.");
        ui.label(format!("The world Worlds/{0}/{0}.ent has the vehicle beside the game's own.", exported.id));
        ui.label("In the game, with the mod on, it is among the vehicles of the Game Master.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Show folder").clicked() {
                *error = show_folder(&exported.folder).err().map(|error| format!("{error:#}"));
            }
            if ui.button("Close").clicked() {
                is_open = false;
            }
        });
    });
    is_open && !shown.should_close()
}

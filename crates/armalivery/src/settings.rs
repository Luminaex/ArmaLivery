//! What the user can set up, the file it is kept in, and the window for it.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use eframe::egui::{self, Button, PointerButton, Slider};
use serde::{Deserialize, Serialize};

use crate::app::{Panels, search_field};
use crate::kept::Keep;
use crate::live::Profile;
use crate::shortcuts::{Action, GROUPS, Shortcut, Shortcuts};
use crate::tasks::Next;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The Arma 3 folder the user picked. `None`: ask Steam.
    pub arma_folder: Option<PathBuf>,
    /// The folder of the Arma 3 profile that the live test goes to, once the user picked one.
    pub profile: Option<PathBuf>,
    pub shortcuts: Shortcuts,
    pub mouse: Mouse,
    pub look: Look,
    pub updates: Updates,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Updates {
    /// Ask GitHub at every start.
    pub check: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mouse {
    pub buttons: Buttons,
    /// Shares of the usual speed.
    pub orbit: f32,
    pub pan: f32,
    pub zoom: f32,
}

/// What moves the 3D view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Buttons {
    RightOrbits,
    MiddleOrbits,
    Blender,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drag {
    Orbit,
    Pan,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// Size of everything in the window, as a share of what Windows suggests.
    pub scale: f32,
    /// Behind the model, also in a GIF.
    pub background: [u8; 3],
    /// Seconds between two autosaves, at least.
    pub autosave: u64,
}

/// The same whatever moves the view.
pub const BRUSH_DRAG: &str = "Alt and a drag with the right button to the side change the brush's size, in both views";

const SPEEDS: std::ops::RangeInclusive<f32> = 0.25..=4.0;
const SCALES: [f32; 8] = [0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
const AUTOSAVES: std::ops::RangeInclusive<u64> = 5..=600;

impl Default for Mouse {
    fn default() -> Self {
        Self { buttons: Buttons::RightOrbits, orbit: 1.0, pan: 1.0, zoom: 1.0 }
    }
}

impl Default for Updates {
    fn default() -> Self {
        Self { check: true }
    }
}

impl Default for Look {
    fn default() -> Self {
        Self { scale: 1.0, background: [27, 30, 34], autosave: 20 }
    }
}

impl Look {
    pub fn autosave(&self) -> Duration {
        Duration::from_secs(self.autosave)
    }
}

impl Buttons {
    const ALL: [Self; 3] = [Self::RightOrbits, Self::MiddleOrbits, Self::Blender];

    /// What a drag does to the 3D view.
    pub fn drag(self, button: PointerButton, shift: bool) -> Option<Drag> {
        match (self, button) {
            (Self::RightOrbits, PointerButton::Secondary) => Some(Drag::Orbit),
            (Self::RightOrbits, PointerButton::Middle) => Some(Drag::Pan),
            (Self::MiddleOrbits, PointerButton::Middle) => Some(Drag::Orbit),
            (Self::MiddleOrbits, PointerButton::Secondary) => Some(Drag::Pan),
            (Self::Blender, PointerButton::Middle) => Some(if shift { Drag::Pan } else { Drag::Orbit }),
            _ => None,
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::RightOrbits => "Right drag: orbit. Middle drag: pan",
            Self::MiddleOrbits => "Middle drag: orbit. Right drag: pan",
            Self::Blender => "Middle drag: orbit. Shift+middle drag: pan",
        }
    }
}

impl Keep for Settings {
    const WHAT: &str = "the settings";

    fn is_usable(&self) -> bool {
        let Self { mouse, look, .. } = self;
        [mouse.orbit, mouse.pan, mouse.zoom].iter().all(|speed| SPEEDS.contains(speed))
            && SCALES.contains(&look.scale)
            && AUTOSAVES.contains(&look.autosave)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Shortcuts,
    Game,
    Mouse,
    Look,
    Updates,
}

/// The pages, their names and the words that their settings are found by. The keys are found by their own names.
const PAGES: [(Page, &str, &str); 5] = [
    (Page::Shortcuts, "Shortcuts", "keys keyboard"),
    (Page::Game, "Folders and game", "arma 3 folder steam send to game profile test mission"),
    (Page::Mouse, "Mouse and camera", "buttons orbit pan zoom speed blender drag view"),
    (Page::Look, "Look and saving", "interface size scale background colour autosave seconds gif"),
    (Page::Updates, "Updates", "new version check github start"),
];

fn has_words(texts: &[&str], search: &str) -> bool {
    let text = texts.join(" ").to_lowercase();
    search.split_whitespace().all(|word| text.contains(word))
}

fn is_found(page: Page, label: &str, words: &str, search: &str) -> bool {
    let is_key = |group: &str, name: &str| has_words(&[group, name], search);
    let has_key = page == Page::Shortcuts
        && GROUPS.iter().any(|(group, actions)| actions.iter().any(|(_, name, ..)| is_key(group, name)));
    has_key || has_words(&[label, words], search)
}

/// The window with the settings.
#[derive(Default)]
pub struct SettingsWindow {
    pub is_open: bool,
    page: Page,
    /// What is searched for; while there is something, all pages are looked through.
    search: String,
    /// The next key that is pressed is for this.
    waiting: Option<Action>,
    /// Why a key was refused.
    refused: Option<String>,
    /// There are changes that are not in the file yet.
    is_changed: bool,
    /// The Arma 3 profiles there are, or why there are none; looked for when the page is opened.
    profiles: Option<Result<Vec<Profile>, String>>,
}

impl SettingsWindow {
    /// The next key is not for the rest of the program.
    pub fn takes_keys(&self) -> bool {
        self.is_open && self.waiting.is_some()
    }

    fn leave_page(&mut self) {
        (self.waiting, self.refused, self.profiles) = (None, None, None);
    }
}

impl Panels {
    pub fn show_settings(&mut self, ctx: &egui::Context) {
        if self.settings_window.is_open {
            let before = self.settings.now.clone();
            let mut is_open = true;
            let window = egui::Window::new("Settings").id(egui::Id::unique("settings")).open(&mut is_open);
            window.resizable(false).collapsible(false).default_pos([420.0, 110.0]).show(ctx, |ui| {
                ui.set_width(540.0);
                if search_field(ui, &mut self.settings_window.search, "Search the settings").changed() {
                    self.settings_window.leave_page();
                }
                ui.horizontal(|ui| {
                    for (page, label, _) in PAGES {
                        let is_shown = self.settings_window.search.is_empty() && self.settings_window.page == page;
                        if ui.selectable_label(is_shown, label).clicked() {
                            self.settings_window.page = page;
                            self.settings_window.search.clear();
                            self.settings_window.leave_page();
                        }
                    }
                });
                ui.separator();
                let search = self.settings_window.search.trim().to_lowercase();
                if search.is_empty() {
                    self.settings_page(ui, self.settings_window.page, "");
                } else {
                    self.found_settings(ui, &search);
                }
            });
            self.settings_window.is_changed |= self.settings.now != before;
            if !is_open {
                self.settings_window.is_open = false;
                self.settings_window.search.clear();
                self.settings_window.leave_page();
            }
        }
        // a slider changes them many times
        if self.settings_window.is_changed && !ctx.input(|input| input.pointer.any_down()) {
            self.settings_window.is_changed = false;
            self.error = self.settings.save().err().map(|error| format!("{error:#}"));
        }
        ctx.set_zoom_factor(self.settings.now.look.scale);
    }

    fn settings_page(&mut self, ui: &mut egui::Ui, page: Page, search: &str) {
        match page {
            Page::Shortcuts => {
                let is_key = GROUPS
                    .iter()
                    .any(|(group, actions)| actions.iter().any(|(_, name, ..)| has_words(&[group, name], search)));
                self.shortcut_settings(ui, if is_key { search } else { "" });
            }
            Page::Game => self.game_settings(ui),
            Page::Mouse => mouse_settings(ui, &mut self.settings.now.mouse),
            Page::Look => self.look_settings(ui),
            Page::Updates => self.update_settings(ui),
        }
    }

    /// Every page that has something with all the words of `search`, which is in lower case.
    fn found_settings(&mut self, ui: &mut egui::Ui, search: &str) {
        let pages: Vec<_> =
            PAGES.into_iter().filter(|&(page, label, words)| is_found(page, label, words, search)).collect();
        if pages.is_empty() {
            ui.weak("No setting has that.");
            return;
        }
        egui::ScrollArea::vertical().max_height(440.0).auto_shrink([false, true]).show(ui, |ui| {
            for (page, label, _) in pages {
                ui.add_space(6.0);
                ui.heading(label);
                ui.push_id(label, |ui| self.settings_page(ui, page, search));
            }
        });
    }

    fn shortcut_settings(&mut self, ui: &mut egui::Ui, search: &str) {
        let (window, shortcuts) = (&mut self.settings_window, &mut self.settings.now.shortcuts);
        if let Some(action) = window.waiting
            && let Some(pressed) = ui.input(|input| input.events.iter().find_map(Shortcut::of))
        {
            window.waiting = None;
            window.refused = shortcuts.set(action, pressed).err().map(|error| error.to_string());
        }
        ui.weak("Click a key, then press the one you want instead.");
        egui::ScrollArea::vertical().max_height(400.0).auto_shrink([false, true]).show(ui, |ui| {
            egui::Grid::new("shortcuts").num_columns(2).striped(true).min_col_width(210.0).show(ui, |ui| {
                for (group, actions) in GROUPS {
                    let mut found = actions.iter().filter(|(_, name, ..)| has_words(&[group, name], search)).peekable();
                    if found.peek().is_none() {
                        continue;
                    }
                    ui.strong(group);
                    ui.end_row();
                    for &(action, name, ..) in found {
                        ui.label(name);
                        let is_waiting = window.waiting == Some(action);
                        let key = shortcuts.of(action).map_or("none".to_owned(), |shortcut| shortcut.to_string());
                        let label = if is_waiting { "Press a key...".to_owned() } else { key };
                        let button = Button::new(label).selected(is_waiting).min_size([120.0, 0.0].into());
                        if ui.add(button).clicked() {
                            window.waiting = (!is_waiting).then_some(action);
                            window.refused = None;
                        }
                        ui.end_row();
                    }
                }
            });
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Reset all").on_hover_text("The keys that ArmaLivery came with").clicked() {
                *shortcuts = Shortcuts::default();
                (window.waiting, window.refused) = (None, None);
            }
            if let Some(refused) = &window.refused {
                ui.add(egui::Label::new(egui::RichText::new(refused).color(ui.visuals().error_fg_color)).wrap());
            }
        });
    }

    fn game_settings(&mut self, ui: &mut egui::Ui) {
        ui.strong("Arma 3");
        match &self.settings.now.arma_folder {
            Some(folder) => ui.label(folder.display().to_string()),
            None => ui.label("Found through Steam"),
        };
        if ui.button("Choose another folder...").on_hover_text("Read the game from another copy of it").clicked() {
            self.request(ui.ctx(), Next::PickArmaFolder);
        }
        ui.add_space(10.0);
        ui.strong("Send to game");
        ui.label("The Arma 3 profile that you play with. The test mission goes into its missions.");
        let find = || self.places.profiles().map_err(|error| format!("{error:#}"));
        match self.settings_window.profiles.get_or_insert_with(find) {
            Ok(profiles) => {
                let chosen = &mut self.settings.now.profile;
                // the only one there is needs no choice
                let is_only = profiles.len() == 1;
                for Profile { name, folder } in profiles {
                    let is_chosen = is_only || chosen.as_ref() == Some(folder);
                    if ui.radio(is_chosen, name.as_str()).on_hover_text(folder.display().to_string()).clicked() {
                        *chosen = Some(folder.clone());
                    }
                }
            }
            Err(error) => {
                ui.colored_label(ui.visuals().warn_fg_color, error.as_str());
            }
        }
    }

    fn look_settings(&mut self, ui: &mut egui::Ui) {
        let look = &mut self.settings.now.look;
        egui::Grid::new("look").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label("Interface size");
            // not a slider: it would move away under the pointer
            ui.horizontal(|ui| {
                for scale in SCALES {
                    ui.selectable_value(&mut look.scale, scale, format!("{:.0}%", scale * 100.0));
                }
            });
            ui.end_row();
            ui.label("Background");
            ui.horizontal(|ui| {
                // it can be as dark as the window
                let edge = egui::Frame::new().stroke(ui.visuals().widgets.noninteractive.fg_stroke).corner_radius(4);
                edge.show(ui, |ui| self.palettes.button(ui, &self.remembered.now.colours, &mut look.background));
                ui.weak("Behind the model, also in a GIF");
            });
            ui.end_row();
            ui.label("Autosave");
            ui.horizontal(|ui| {
                let field = egui::DragValue::new(&mut look.autosave).range(AUTOSAVES).prefix("every ").suffix(" s");
                ui.add(field).on_hover_text("Very large projects are copied less often than this");
                ui.weak("Your own file only changes when you save");
            });
            ui.end_row();
        });
        ui.separator();
        if ui.button("Reset").clicked() {
            *look = Look::default();
        }
    }
}

fn mouse_settings(ui: &mut egui::Ui, mouse: &mut Mouse) {
    ui.strong("In the 3D view");
    for buttons in Buttons::ALL {
        let name = if buttons == Buttons::Blender { "As in Blender. " } else { "" };
        ui.radio_value(&mut mouse.buttons, buttons, format!("{name}{}", buttons.describe()));
    }
    ui.weak("The left button paints. In the UV view the right and the middle button both pan.");
    ui.weak(BRUSH_DRAG);
    ui.add_space(10.0);
    egui::Grid::new("speeds").num_columns(2).show(ui, |ui| {
        for (label, speed) in
            [("Orbit speed", &mut mouse.orbit), ("Pan speed", &mut mouse.pan), ("Zoom speed", &mut mouse.zoom)]
        {
            ui.label(label);
            let mut percent = *speed * 100.0;
            let range = SPEEDS.start() * 100.0..=SPEEDS.end() * 100.0;
            if ui.add(Slider::new(&mut percent, range).logarithmic(true).fixed_decimals(0).suffix("%")).changed() {
                *speed = percent / 100.0;
            }
            ui.end_row();
        }
    });
    ui.separator();
    if ui.button("Reset").clicked() {
        *mouse = Mouse::default();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::kept::Kept;

    #[test]
    fn settings_are_kept_and_a_damaged_file_is_left_alone() {
        let folder = std::env::temp_dir().join(format!("armalivery_settings_{}", std::process::id()));
        let path = folder.join("settings.json");
        let mut kept = Kept::<Settings>::load(path.clone());
        assert!(kept.problem.is_none() && kept.now == Settings::default() && !folder.exists());
        (kept.now.mouse.buttons, kept.now.look.autosave) = (Buttons::Blender, 60);
        kept.save().unwrap();
        assert_eq!(Kept::<Settings>::load(path.clone()).now, kept.now);

        // as versions before there was a window for them wrote it
        fs::write(&path, r#"{"arma_folder":"C:/Games/Arma 3","profile":null}"#).unwrap();
        let old = Kept::<Settings>::load(path.clone());
        assert_eq!((old.now.arma_folder, old.now.mouse), (Some("C:/Games/Arma 3".into()), Mouse::default()));

        for damaged in ["{", r#"{"look":{"scale":0.0}}"#, r#"{"shortcuts":{"undo":"Nonsense"}}"#] {
            fs::write(&path, damaged).unwrap();
            let kept = Kept::<Settings>::load(path.clone());
            assert!(kept.problem.as_ref().unwrap().contains("settings.json"), "{damaged}");
            assert_eq!(kept.now, Settings::default());
            assert!(kept.save().is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn settings_are_found_by_their_words() {
        let found =
            |search| PAGES.iter().filter(|(p, l, w)| is_found(*p, l, w, search)).map(|p| p.1).collect::<Vec<_>>();
        assert_eq!(found("autosave"), ["Look and saving"]);
        assert_eq!(found("undo"), ["Shortcuts"]);
        assert_eq!(found("zoom speed"), ["Mouse and camera"]);
        assert!(found("nonsense").is_empty());
    }

    #[test]
    fn buttons_move_the_view_as_described() {
        use PointerButton::{Middle, Primary, Secondary};
        for buttons in Buttons::ALL {
            assert_eq!(buttons.drag(Primary, false), None, "the left button paints");
            let all = [(Secondary, false), (Middle, false), (Middle, true)].map(|(b, shift)| buttons.drag(b, shift));
            assert!(all.contains(&Some(Drag::Orbit)) && all.contains(&Some(Drag::Pan)), "{buttons:?}");
        }
        assert_eq!(Buttons::Blender.drag(Middle, true), Some(Drag::Pan));
        assert_eq!(Buttons::Blender.drag(Secondary, false), None);
    }
}

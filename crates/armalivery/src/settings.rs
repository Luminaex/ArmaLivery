//! What the user can set up, the file it is kept in, and the window for it.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use eframe::egui::{self, Button};
use serde::{Deserialize, Deserializer, Serialize};

use crate::app::Panels;
use crate::appearance::{self, Setup};
use crate::controls::Mouse;
use crate::export::SkinFolder;
use crate::kept::Keep;
use crate::live::{Profile, World};
use crate::shortcuts::{Action, GROUPS, Shortcut, Shortcuts};
use crate::tasks::Next;
use crate::theme::Style;
use crate::turntable::Shot;
use crate::widgets::{choice, search_field};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The Arma 3 folder the user picked. `None`: ask Steam.
    pub arma_folder: Option<PathBuf>,
    /// The folder of the Arma 3 profile that the live test goes to, once the user picked one.
    pub profile: Option<PathBuf>,
    pub send_to: SendTo,
    pub shortcuts: Shortcuts,
    pub mouse: Mouse,
    pub look: Look,
    pub updates: Updates,
    pub gif: Gif,
    /// Where the last export that was made outside a mission is to be in one.
    pub skin_folder: SkinFolder,
    /// The window that asks for a style and a setup was answered.
    pub welcomed: bool,
}

/// How the last GIF was made.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gif {
    pub background: GifBackground,
    /// For [`GifBackground::Own`].
    pub colour: [u8; 3],
    /// `None`: from where the 3D view looks.
    pub shot: Option<Shot>,
    /// Whether it turns the other way round.
    pub is_reversed: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GifBackground {
    /// That of the 3D view.
    #[default]
    View,
    Dark,
    Light,
    Own,
    None,
}

/// Which map the live test is on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SendTo {
    /// Whether the next start begins with the one that was used last.
    pub remember: bool,
    /// What the next start begins with.
    pub world: World,
}

impl Default for SendTo {
    fn default() -> Self {
        Self { remember: true, world: World::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Updates {
    /// Ask GitHub at every start.
    pub check: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// Size of everything in the window, as a share of what Windows suggests.
    pub scale: f32,
    pub style: Style,
    pub setup: Setup,
    /// Behind the model and the texture. `None`: as the style has it.
    #[serde(deserialize_with = "own_background", skip_serializing_if = "Option::is_none")]
    pub background: Option<[u8; 3]>,
    /// Seconds between two autosaves, at least.
    pub autosave: u64,
}

/// Before there were styles, every file had this one, whether somebody wanted it or not.
const FORMER_BACKGROUND: [u8; 3] = [27, 30, 34];

fn own_background<'de, D: Deserializer<'de>>(from: D) -> Result<Option<[u8; 3]>, D::Error> {
    Ok(Option::deserialize(from)?.filter(|background| *background != FORMER_BACKGROUND))
}

const SCALES: [f32; 8] = [0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
const AUTOSAVES: std::ops::RangeInclusive<u64> = 5..=600;

impl Default for Updates {
    fn default() -> Self {
        Self { check: true }
    }
}

impl Default for Look {
    fn default() -> Self {
        Self { style: Style::default(), setup: Setup::default(), scale: 1.0, background: None, autosave: 20 }
    }
}

impl Look {
    pub fn autosave(&self) -> Duration {
        Duration::from_secs(self.autosave)
    }

    pub fn background(&self) -> [u8; 3] {
        self.background.unwrap_or(self.style.palette().view)
    }
}

impl Keep for Settings {
    const WHAT: &str = "the settings";

    fn is_usable(&self) -> bool {
        let Self { mouse, look, gif, .. } = self;
        gif.shot.is_none_or(|shot| shot.is_usable())
            && mouse.is_usable()
            && SCALES.contains(&look.scale)
            && AUTOSAVES.contains(&look.autosave)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Appearance,
    Shortcuts,
    Game,
    Mouse,
    Saving,
    Updates,
}

/// The pages, their names and the words that their settings are found by. The keys are found by their own names.
const PAGES: [(Page, &str, &str); 6] = [
    (
        Page::Appearance,
        "Appearance",
        "look style classic booth neutral cockpit dark light theme setup standard painter guided panels layout interface size scale \
         background colour gif",
    ),
    (Page::Shortcuts, "Shortcuts", "keys keyboard"),
    (Page::Game, "Folders and game", "arma 3 folder steam send to game profile test mission"),
    (Page::Mouse, "Mouse and camera", "buttons orbit pan zoom speed blender drag view"),
    (Page::Saving, "Saving", "autosave seconds"),
    (Page::Updates, "Updates", "new version check github start"),
];

/// Of the window.
const WIDTH: f32 = 664.0;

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
            window.resizable(false).collapsible(false).default_pos([300.0, 60.0]).show(ctx, |ui| {
                ui.set_width(WIDTH);
                if search_field(ui, &mut self.settings_window.search, "Search the settings").changed() {
                    self.settings_window.leave_page();
                }
                ui.horizontal(|ui| {
                    for (page, label, _) in PAGES {
                        let is_shown = self.settings_window.search.is_empty() && self.settings_window.page == page;
                        if choice(ui, is_shown, label).clicked() {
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
        crate::theme::use_style(ctx, self.settings.now.look.style);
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
            Page::Mouse => self.settings.now.mouse.settings(ui),
            Page::Appearance => self.appearance_settings(ui),
            Page::Saving => self.saving_settings(ui),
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

    fn appearance_settings(&mut self, ui: &mut egui::Ui) {
        let is_tutorial = self.guide.is_tutorial;
        let look = &mut self.settings.now.look;
        appearance::styles(ui, &mut look.style);
        ui.add_space(6.0);
        appearance::setups(ui, &mut look.setup);
        if is_tutorial {
            ui.weak("The tutorial is open; the setup is used once you leave it.");
        }
        ui.add_space(6.0);
        egui::Grid::new("look").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label("Interface size");
            // not a slider: it would move away under the pointer
            ui.horizontal(|ui| {
                for scale in SCALES {
                    if choice(ui, look.scale == scale, format!("{:.0}%", scale * 100.0)).clicked() {
                        look.scale = scale;
                    }
                }
            });
            ui.end_row();
            ui.label("3D background");
            ui.horizontal(|ui| {
                let of_style = look.background();
                if choice(ui, look.background.is_none(), "From the style").clicked() {
                    look.background = None;
                }
                if choice(ui, look.background.is_some(), "My own colour").clicked() {
                    look.background.get_or_insert(of_style);
                }
                if let Some(background) = &mut look.background {
                    // it can be as dark as the window
                    let edge =
                        egui::Frame::new().stroke(ui.visuals().widgets.noninteractive.fg_stroke).corner_radius(4);
                    edge.show(ui, |ui| self.palettes.button(ui, &self.remembered.now.colours, background));
                }
                ui.weak("Also behind the texture");
            });
            ui.end_row();
            ui.label("Panels");
            let button = ui.add_enabled(look.setup != Setup::Guided, Button::new("Put the panels of this setup back"));
            let button = button.on_disabled_hover_text("The panels of Guided stay where they are");
            self.reset_panels |= button.on_hover_text("Where they were at first, in their first sizes").clicked();
            ui.end_row();
        });
    }

    fn saving_settings(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Autosave");
            let autosave = &mut self.settings.now.look.autosave;
            let field = egui::DragValue::new(autosave).range(AUTOSAVES).prefix("every ").suffix(" s");
            ui.add(field).on_hover_text("Very large projects are copied less often than this");
            ui.weak("Your own file only changes when you save");
        });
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
        (kept.now.mouse.buttons, kept.now.look.autosave) = (crate::controls::Buttons::Blender, 60);
        kept.save().unwrap();
        assert_eq!(Kept::<Settings>::load(path.clone()).now, kept.now);

        // as versions before there was a window for them wrote it
        fs::write(&path, r#"{"arma_folder":"C:/Games/Arma 3","profile":null}"#).unwrap();
        let old = Kept::<Settings>::load(path.clone());
        assert_eq!((old.now.arma_folder, old.now.mouse), (Some("C:/Games/Arma 3".into()), Mouse::default()));

        // with the background that nobody chose, and with one that somebody did
        fs::write(&path, r#"{"look":{"scale":1.25,"background":[27,30,34],"autosave":20}}"#).unwrap();
        let old = Kept::<Settings>::load(path.clone()).now;
        assert_eq!(old.look, Look { scale: 1.25, ..Look::default() });
        assert_eq!((old.look.background(), old.welcomed), (Style::Classic.palette().view, false));
        fs::write(&path, r#"{"look":{"style":"booth","setup":"painter","background":[90,90,90]}}"#).unwrap();
        let own = Kept::<Settings>::load(path.clone());
        assert_eq!((own.now.look.style, own.now.look.setup), (Style::Booth, Setup::Painter));
        assert_eq!(own.now.look.background(), [90; 3]);
        own.save().unwrap();
        assert_eq!(Kept::<Settings>::load(path.clone()).now, own.now);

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
        assert_eq!(found("autosave"), ["Saving"]);
        assert_eq!(found("interface size"), ["Appearance"]);
        assert_eq!(found("undo"), ["Shortcuts"]);
        assert_eq!(found("zoom speed"), ["Mouse and camera"]);
        assert!(found("nonsense").is_empty());
    }
}

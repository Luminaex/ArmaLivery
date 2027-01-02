//! Colour palettes, and the button with which every colour is chosen.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use eframe::egui::color_picker::{Alpha, color_picker_color32};
use eframe::egui::ecolor::Hsva;
use eframe::egui::{self, Button, Color32, Id, Popup, PopupCloseBehavior, Pos2, Rect, Sense, StrokeKind, pos2, vec2};
use serde::{Deserialize, Serialize};

use crate::community::{self, Share, free_slug, is_in};
use crate::local_files;
use crate::widgets::delete_button;

const MOST_COLOURS: usize = 64;
/// Letters of a name.
const LONGEST_NAME: usize = 60;
/// Side of a colour in the menu, in points.
const SWATCH: f32 = 18.0;
/// How many of the colours used last stand beside the button.
const AT_HAND: usize = 6;

type Rgb = [u8; 3];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Palette {
    pub name: String,
    colours: Vec<Colour>,
}

/// In files as `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Colour(pub Rgb);

impl TryFrom<String> for Colour {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        let digits = text.strip_prefix('#').filter(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()));
        let number = digits.and_then(|digits| u32::from_str_radix(digits, 16).ok());
        let [_, r, g, b] = number.with_context(|| format!("\"{text}\" is not a colour such as #4a5a32"))?.to_be_bytes();
        Ok(Self([r, g, b]))
    }
}

impl From<Colour> for String {
    fn from(Colour([r, g, b]): Colour) -> Self {
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

impl Palette {
    pub fn read(text: &[u8]) -> Result<Self> {
        let palette: Self = serde_json::from_slice(text).context("this is not a palette")?;
        palette.check()?;
        Ok(palette)
    }

    fn check(&self) -> Result<()> {
        let letters = self.name.chars().count();
        ensure!(!self.name.trim().is_empty() && letters <= LONGEST_NAME, "a name has 1 to {LONGEST_NAME} letters");
        let count = self.colours.len();
        ensure!((1..=MOST_COLOURS).contains(&count), "a palette has 1 to {MOST_COLOURS} colours, not {count}");
        Ok(())
    }

    fn text(&self) -> Result<Vec<u8>> {
        self.check()?;
        Ok(serde_json::to_vec_pretty(self)?)
    }
}

pub struct Palettes {
    folder: PathBuf,
    community: Vec<Palette>,
    /// With the files that they are in.
    own: Vec<(PathBuf, Palette)>,
    /// Typed for the next one.
    new_name: String,
    /// What went wrong in the menu, for the window to show.
    pub problem: Option<anyhow::Error>,
    /// What the user wants to share.
    pub share: Option<Share>,
    /// The button whose menu is open, and its colour before that.
    choosing: Option<(Id, Rgb)>,
    /// A colour was chosen in a menu that is closed now.
    pub chosen: Option<Rgb>,
}

impl Palettes {
    /// Also returns what could not be read.
    pub fn load(folder: PathBuf) -> (Self, Vec<anyhow::Error>) {
        let mut problems = Vec::new();
        let mut keep = |read: Result<Palette>| read.map_err(|error| problems.push(error)).ok();
        let built_in = |(stem, text): &community::File| Palette::read(text).with_context(|| format!("palette {stem}"));
        let community = community::PALETTES.iter().filter_map(|file| keep(built_in(file))).collect();
        let mut own = Vec::new();
        match local_files::files(&folder, "json") {
            Ok(files) => own.extend(files.into_iter().filter_map(|file| Some((file.clone(), keep(read(&file))?)))),
            Err(error) => problems.push(error),
        }
        let new_name = String::new();
        let palettes =
            Self { folder, community, own, new_name, problem: None, share: None, choosing: None, chosen: None };
        (palettes, problems)
    }

    /// Shows a colour; a click offers others. Returns whether another was chosen. `recent`: what was used last.
    pub fn button(&mut self, ui: &mut egui::Ui, recent: &[Colour], colour: &mut Rgb) -> bool {
        let before = *colour;
        // it can have the colour of what is around it
        let edge = (1.0, Color32::from_black_alpha(80));
        let shown = Button::new("").fill(colour32(before)).stroke(edge).min_size(ui.spacing().interact_size);
        let button = ui.add(shown).on_hover_text("Choose a colour, or one of a palette");
        let menu = Popup::menu(&button).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        let shown = menu.show(|ui| {
            ui.spacing_mut().slider_width = 275.0;
            let mut picked = colour32(*colour);
            if color_picker_color32(ui, &mut picked, Alpha::Opaque) {
                *colour = [picked.r(), picked.g(), picked.b()];
            }
            if !recent.is_empty() {
                ui.label("Used last");
                if let Some((index, false)) = swatches(ui, recent, *colour, "") {
                    *colour = recent[index].0;
                }
            }
            ui.separator();
            if let Err(error) = self.choice(ui, colour) {
                self.problem = Some(error);
            }
        });
        let is_ours = self.choosing.is_some_and(|(id, _)| id == button.id);
        if shown.is_some() && !is_ours {
            self.choosing = Some((button.id, before));
        } else if shown.is_none() && is_ours {
            let first = self.choosing.take().map(|(_, first)| first);
            self.chosen = first.filter(|first| *first != *colour).map(|_| *colour).or(self.chosen);
        }
        *colour != before
    }

    /// The button, and beside it what was used last, one click away.
    pub fn button_with_recent(&mut self, ui: &mut egui::Ui, recent: &[Colour], colour: &mut Rgb) -> bool {
        let is_changed = self.button(ui, recent, colour);
        let at_hand = &recent[..recent.len().min(AT_HAND)];
        if at_hand.is_empty() {
            return is_changed; // nothing would still take a row
        }
        // as one piece, which is not broken between two rows
        let clicked = ui.horizontal(|ui| swatches(ui, at_hand, *colour, "\nUsed last")).inner;
        if let Some((index, false)) = clicked {
            *colour = at_hand[index].0;
            return true;
        }
        is_changed
    }

    /// The same, always open, for a panel: the shades of a colour, the rainbow, and a menu with the palettes.
    pub fn panel(&mut self, ui: &mut egui::Ui, recent: &[Colour], colour: &mut Rgb) {
        shades(ui, colour);
        ui.horizontal(|ui| {
            self.button_with_recent(ui, recent, colour);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let menu = Popup::menu(&ui.button("Palettes").on_hover_text("Ready-made colours, and your own"));
                let menu = menu.close_behavior(PopupCloseBehavior::CloseOnClickOutside).width(320.0);
                if let Some(Err(error)) = menu.show(|ui| self.choice(ui, colour)).map(|shown| shown.inner) {
                    self.problem = Some(error);
                }
            });
        });
    }

    fn choice(&mut self, ui: &mut egui::Ui, colour: &mut Rgb) -> Result<()> {
        let mut result = Ok(());
        egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
            let (mut add, mut remove, mut delete, mut share) = (None, None, None, None);
            for (number, (_, palette)) in self.own.iter().enumerate() {
                ui.horizontal(|ui| {
                    if delete_button(ui, "Delete this palette") {
                        delete = Some(number);
                    }
                    ui.label(&palette.name);
                    if ui.small_button("Add colour").on_hover_text("Put the colour above into this palette").clicked() {
                        add = Some(number);
                    }
                    if ui.small_button("Share").on_hover_text(SHARE_HINT).clicked() {
                        share = Some(number);
                    }
                });
                let hint = "\nRight click: take it out of the palette";
                if let Some((index, other_button)) = swatches(ui, &palette.colours, *colour, hint) {
                    if other_button {
                        remove = Some((number, index));
                    } else {
                        *colour = palette.colours[index].0;
                    }
                }
            }
            for palette in &self.community {
                ui.label(&palette.name);
                if let Some((index, false)) = swatches(ui, &palette.colours, *colour, "") {
                    *colour = palette.colours[index].0;
                }
            }
            if let Some(number) = add {
                result = self.change(number, |palette| palette.colours.push(Colour(*colour)));
            } else if let Some((number, index)) = remove {
                result = self.change(number, |palette| _ = palette.colours.remove(index));
            } else if let Some(number) = share {
                result = to_share(&self.own[number].1).map(|share| self.share = Some(share));
            } else if let Some(number) = delete {
                result = self.delete(number);
            }
        });
        ui.horizontal(|ui| {
            let name = egui::TextEdit::singleline(&mut self.new_name).hint_text("Name of a new palette");
            ui.add(name.desired_width(170.0));
            let button = ui.add_enabled(!self.new_name.trim().is_empty(), Button::new("New palette"));
            if button.on_hover_text("Starts with the colour above").clicked() {
                let name = std::mem::take(&mut self.new_name);
                result = self.add(name.trim(), *colour);
            }
        });
        result
    }

    fn add(&mut self, name: &str, colour: Rgb) -> Result<()> {
        let palette = Palette { name: name.into(), colours: vec![Colour(colour)] };
        let stem = free_slug(name, |stem| self.folder.join(format!("{stem}.json")).exists());
        let file = self.folder.join(format!("{stem}.json"));
        local_files::write(&file, &palette.text()?)?;
        self.own.push((file, palette));
        self.own.sort_by(|(a, _), (b, _)| a.cmp(b)); // as they are read the next time
        Ok(())
    }

    /// It stays as it was when that fails.
    fn change(&mut self, number: usize, change: impl FnOnce(&mut Palette)) -> Result<()> {
        let (file, palette) = &mut self.own[number];
        let mut changed = palette.clone();
        change(&mut changed);
        local_files::write(file, &changed.text()?)?;
        *palette = changed;
        Ok(())
    }

    fn delete(&mut self, number: usize) -> Result<()> {
        let (file, _) = &self.own[number];
        fs::remove_file(file).with_context(|| format!("could not delete {}", file.display()))?;
        self.own.remove(number);
        Ok(())
    }
}

pub const SHARE_HINT: &str = "Offer it to everybody: it becomes a part of ArmaLivery once it is accepted on GitHub";

fn to_share(palette: &Palette) -> Result<Share> {
    let stem = free_slug(&palette.name, |stem| is_in(community::PALETTES, stem));
    let file = Path::new("palettes").join(format!("{stem}.json"));
    Ok(Share { what: palette.name.clone(), files: vec![(file, palette.text()?)] })
}

fn read(file: &Path) -> Result<Palette> {
    let text = fs::read(file).with_context(|| format!("could not read {}", file.display()))?;
    Palette::read(&text).with_context(|| format!("could not use {}", file.display()))
}

fn colour32([r, g, b]: Rgb) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// All shades of one hue, and a bar with all hues. As wide as there is room, and not high.
fn shades(ui: &mut egui::Ui, colour: &mut Rgb) {
    const HEIGHT: f32 = 96.0;
    const BAR: f32 = 12.0;
    const STEPS: usize = 32;
    let id = ui.scope_id().with("shades");
    // grey has no hue, and black no saturation either, so what was chosen is kept as long as it is this colour
    let kept: Option<(Rgb, [f32; 3])> = ui.data(|data| data.get_temp(id));
    let of_colour = || {
        let Hsva { h, s, v, .. } = Hsva::from_srgb(*colour);
        [h, s, v]
    };
    let [mut hue, mut saturation, mut value] =
        kept.filter(|(known, _)| known == colour).map_or_else(of_colour, |(_, kept)| kept);
    let of = |h: f32, s: f32, v: f32| colour32(Hsva::new(h, s, v, 1.0).to_srgb());
    let mut is_changed = false;

    let (field, response) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::click_and_drag());
    if let Some(at) = response.interact_pointer_pos() {
        let at = (at - field.min) / field.size();
        (saturation, value) = (at.x.clamp(0.0, 1.0), 1.0 - at.y.clamp(0.0, 1.0));
        is_changed = true;
    }
    response.on_hover_text("Lighter and darker, greyer and stronger");
    let (bar, response) = ui.allocate_exact_size(vec2(ui.available_width(), BAR), Sense::click_and_drag());
    if let Some(at) = response.interact_pointer_pos() {
        hue = ((at.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
        is_changed = true;
    }
    response.on_hover_text("The hue");

    let painter = ui.painter();
    painter.add(mesh(field, [STEPS, STEPS], |x, y| of(hue, x, 1.0 - y)));
    painter.add(mesh(bar, [STEPS * 2, 1], |x, _| of(x, 1.0, 1.0)));
    let at = field.min + vec2(saturation, 1.0 - value) * field.size();
    painter.circle_stroke(at, 6.0, (3.0, Color32::BLACK));
    painter.circle_stroke(at, 6.0, (1.5, Color32::WHITE));
    let at = Rect::from_center_size(pos2(bar.left() + hue * bar.width(), bar.center().y), vec2(5.0, BAR + 4.0));
    painter.rect(at, 1.0, Color32::WHITE, (1.0, Color32::BLACK), StrokeKind::Outside);

    if is_changed {
        *colour = Hsva::new(hue, saturation, value, 1.0).to_srgb();
        ui.data_mut(|data| data.insert_temp(id, (*colour, [hue, saturation, value])));
    }
}

/// A rectangle whose colours are given for places from 0 to 1 across and down.
fn mesh(rect: Rect, [columns, rows]: [usize; 2], colour: impl Fn(f32, f32) -> Color32) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    for y in 0..=rows {
        for x in 0..=columns {
            let (x, y) = (x as f32 / columns as f32, y as f32 / rows as f32);
            let at: Pos2 = rect.min + vec2(x, y) * rect.size();
            mesh.colored_vertex(at, colour(x, y));
        }
    }
    let row = columns as u32 + 1;
    for corner in (0..rows as u32).flat_map(|y| (0..columns as u32).map(move |x| y * row + x)) {
        mesh.add_triangle(corner, corner + 1, corner + row);
        mesh.add_triangle(corner + 1, corner + row, corner + row + 1);
    }
    mesh
}

/// Colours to choose from. Returns the one that was clicked, and whether with the right button.
fn swatches(ui: &mut egui::Ui, colours: &[Colour], current: Rgb, hint: &str) -> Option<(usize, bool)> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
        for (index, colour) in colours.iter().enumerate() {
            let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(SWATCH), Sense::click());
            ui.painter().rect_filled(rect, 2.0, colour32(colour.0));
            // it can be as dark or as light as the window
            ui.painter().rect_stroke(rect, 2.0, (1.0, Color32::from_black_alpha(80)), StrokeKind::Inside);
            if colour.0 == current || response.hovered() {
                ui.painter().rect_stroke(rect, 2.0, (2.0, ui.visuals().strong_text_color()), StrokeKind::Inside);
            }
            if response.clicked() || response.secondary_clicked() {
                clicked = Some((index, response.secondary_clicked()));
            }
            response.on_hover_text(format!("{}{hint}", String::from(*colour)));
        }
    });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_are_kept_changed_and_shared() {
        let folder = std::env::temp_dir().join(format!("armalivery_palettes_{}", std::process::id()));
        let (mut palettes, problems) = Palettes::load(folder.clone());
        assert!(problems.is_empty() && !folder.exists(), "nothing is written before there is something to keep");
        palettes.add("Night Sky", [1, 2, 3]).unwrap();
        palettes.add("Night sky", [4, 5, 6]).unwrap();
        palettes.change(0, |palette| palette.colours.push(Colour([255, 0, 16]))).unwrap();
        assert!(palettes.change(1, |palette| palette.colours.clear()).is_err(), "it would be empty");

        let (mut again, problems) = Palettes::load(folder.clone());
        assert!(problems.is_empty());
        assert_eq!(again.own, palettes.own);
        assert_eq!(again.own[0].0.file_name().unwrap(), "night-sky-2.json");
        let (_, sky) = again.own.iter().find(|(_, palette)| palette.colours.len() == 2).unwrap();
        let share = to_share(sky).unwrap();
        assert_eq!(
            (share.what.as_str(), share.files[0].0.as_path()),
            ("Night sky", Path::new("palettes/night-sky.json"))
        );
        assert_eq!(Palette::read(&share.files[0].1).unwrap(), *sky);
        // not over one that somebody else shared
        let taken = Palette { name: community::PALETTES[0].0.into(), ..sky.clone() };
        let file = to_share(&taken).unwrap().files[0].0.clone();
        assert_eq!(file.file_stem().unwrap().to_str().unwrap(), format!("{}-2", community::PALETTES[0].0));

        again.delete(0).unwrap();
        fs::write(folder.join("broken.json"), r##"{"name":"Broken","colours":["#12"]}"##).unwrap();
        let (last, problems) = Palettes::load(folder.clone());
        assert_eq!((last.own.len(), problems.len()), (1, 1));
        let problem = format!("{:#}", problems[0]);
        assert!(problem.contains("broken.json") && problem.contains("#12"), "{problem}");
        fs::remove_dir_all(&folder).unwrap();
    }
}

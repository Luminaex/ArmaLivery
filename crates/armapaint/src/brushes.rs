//! The brush's settings, its tips and the presets: what there is to choose from, and the menu for it.
//!
//! Tips from pictures and the presets are kept in a folder of ArmaPaint's own: `tips\*.png` and `presets.json`.

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use eframe::egui::{self, Button, Color32, ColorImage, PopupCloseBehavior, TextureHandle, TextureOptions};
use paint_core::{BuiltIn, Dynamics, Tip, TipImage};
use serde::{Deserialize, Serialize};

use crate::app::percent_slider;
use crate::canvas::Tool;
use crate::whole_file;

const PRESETS: &str = "presets.json";
const TIPS: &str = "tips";
/// Side of the pictures in the menu, in points and pixels.
const PICTURE: usize = 32;

/// Everything about the brush that a preset keeps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrushSettings {
    pub tip: TipName,
    /// Diameter on the model in metres.
    pub size: f32,
    /// Of the round tip only.
    pub hardness: f32,
    /// Of a stroke, 0 to 1.
    pub opacity: f32,
    /// Distance between dabs as a share of the diameter.
    pub spacing: f32,
    pub dynamics: Dynamics,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TipName {
    Round,
    BuiltIn(BuiltIn),
    /// A file in the folder for tips.
    File(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Preset {
    name: String,
    brush: BrushSettings,
}

pub struct Brushes {
    folder: PathBuf,
    tips: Vec<LoadedTip>,
    /// `None` when they could not be read: they are not written either then, which would lose them.
    presets: Option<Vec<Preset>>,
    /// Typed for the preset that is to be saved.
    new_name: String,
}

struct LoadedTip {
    name: TipName,
    /// `None` for the round one.
    image: Option<Arc<TipImage>>,
    picture: TextureHandle,
}

impl Default for BrushSettings {
    fn default() -> Self {
        Self {
            tip: TipName::Round,
            size: 0.15,
            hardness: 0.8,
            opacity: 1.0,
            spacing: 0.1,
            dynamics: Dynamics { pressure_sizes: true, ..Dynamics::default() },
        }
    }
}

impl TipName {
    fn label(&self) -> &str {
        match self {
            Self::Round => "Round",
            Self::BuiltIn(which) => which.label(),
            Self::File(file) => file.strip_suffix(".png").unwrap_or(file),
        }
    }
}

/// What is offered until the user saves or deletes one.
fn first_presets() -> Vec<Preset> {
    let plain = BrushSettings::default();
    let dynamics = plain.dynamics;
    let textured = |which, size, spacing, dynamics| BrushSettings {
        tip: TipName::BuiltIn(which),
        size,
        spacing,
        dynamics: Dynamics { angle_jitter: 1.0, ..dynamics },
        ..plain.clone()
    };
    let presets = [
        ("Hard round", BrushSettings { hardness: 1.0, ..plain.clone() }),
        ("Soft round", BrushSettings { hardness: 0.0, ..plain.clone() }),
        ("Chalk", textured(BuiltIn::Chalk, 0.15, 0.25, dynamics)),
        ("Worn paint", textured(BuiltIn::Sponge, 0.25, 0.5, Dynamics { scatter: 0.3, size_jitter: 0.4, ..dynamics })),
        (
            "Dust",
            BrushSettings {
                opacity: 0.4,
                ..textured(BuiltIn::Grain, 0.5, 0.3, Dynamics { opacity_jitter: 0.5, ..dynamics })
            },
        ),
        ("Mud splashes", textured(BuiltIn::Spatter, 0.3, 0.6, Dynamics { scatter: 0.8, size_jitter: 0.7, ..dynamics })),
    ];
    presets.map(|(name, brush)| Preset { name: name.into(), brush }).into()
}

impl Brushes {
    /// Also returns what could not be read.
    pub fn load(ctx: &egui::Context, folder: PathBuf) -> (Self, Vec<anyhow::Error>) {
        let mut problems = Vec::new();
        let presets = read_presets(&folder.join(PRESETS)).map_err(|error| problems.push(error)).ok();
        let mut out = Self { tips: Vec::new(), presets, new_name: String::new(), folder };
        out.add_tip(ctx, TipName::Round, None);
        for which in BuiltIn::ALL {
            out.add_tip(ctx, TipName::BuiltIn(which), Some(TipImage::built_in(which)));
        }
        let files = png_files(&out.folder.join(TIPS)).unwrap_or_else(|error| {
            problems.push(error);
            Vec::new()
        });
        for path in files {
            match read_tip(&path) {
                Ok(image) => {
                    let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    out.add_tip(ctx, TipName::File(file), Some(image));
                }
                Err(error) => problems.push(error),
            }
        }
        (out, problems)
    }

    fn add_tip(&mut self, ctx: &egui::Context, name: TipName, image: Option<TipImage>) {
        let (side, amounts) = image.as_ref().map_or_else(|| (PICTURE, disc()), |image| image.small(PICTURE));
        let pixels = amounts.into_iter().map(Color32::from_white_alpha).collect();
        let picture = ColorImage::new([side, side], pixels);
        let picture = ctx.load_texture(name.label(), picture, TextureOptions::LINEAR);
        self.tips.push(LoadedTip { name, image: image.map(Arc::new), picture });
    }

    /// Copies a picture into ArmaPaint's folder and makes it a tip, so that presets with it go on working.
    fn import_tip(&mut self, ctx: &egui::Context, path: &Path) -> Result<TipName> {
        let image = read_tip(path)?;
        let stem = path.file_stem().context("the file has no name")?.to_string_lossy();
        let is_free = |file: &String| {
            let taken = |tip: &LoadedTip| matches!(&tip.name, TipName::File(name) if name.eq_ignore_ascii_case(file));
            !self.tips.iter().any(taken) && !self.folder.join(TIPS).join(file).exists()
        };
        let mut files = [format!("{stem}.png")].into_iter().chain((2..).map(|number| format!("{stem} {number}.png")));
        let file = files.find(is_free).context("there is no free name for it")?;
        let bytes = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
        self.write(&Path::new(TIPS).join(&file), &bytes)?;
        let name = TipName::File(file);
        self.add_tip(ctx, name.clone(), Some(image));
        Ok(name)
    }

    fn write(&self, file: &Path, bytes: &[u8]) -> Result<()> {
        let path = self.folder.join(file);
        let folder = path.parent().context("the file is in no folder")?;
        fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
        whole_file::write(&path, |file| Ok(file.write_all(bytes)?))
    }

    /// Changes the presets and writes them. They stay as they were when that fails.
    fn change_presets(&mut self, change: impl FnOnce(&mut Vec<Preset>)) -> Result<()> {
        let mut presets = self.presets.clone().context("the presets could not be read, so they cannot be changed")?;
        change(&mut presets);
        self.write(Path::new(PRESETS), &serde_json::to_vec_pretty(&presets)?)?;
        self.presets = Some(presets);
        Ok(())
    }

    /// Under a name that exists already it takes that one's place.
    pub fn save_preset(&mut self, name: &str, brush: &BrushSettings) -> Result<()> {
        let preset = Preset { name: name.to_owned(), brush: brush.clone() };
        self.change_presets(|presets| match presets.iter_mut().find(|preset| preset.name == name) {
            Some(old) => *old = preset,
            None => presets.push(preset),
        })
    }

    fn delete_preset(&mut self, number: usize) -> Result<()> {
        self.change_presets(|presets| drop(presets.remove(number)))
    }

    /// Makes `brush` the tool's brush.
    pub fn take(&self, tool: &mut Tool, brush: BrushSettings) -> Result<()> {
        let tip = self.tips.iter().find(|tip| tip.name == brush.tip);
        let tip = tip.with_context(|| format!("the tip \"{}\" is not there any more", brush.tip.label()))?;
        tool.tip_image = tip.image.clone();
        tool.brush = brush;
        Ok(())
    }

    /// The button that shows the tip, and the menu behind it.
    pub fn menu(&mut self, ui: &mut egui::Ui, tool: &mut Tool) -> Result<()> {
        let current = self.tips.iter().find(|tip| tip.name == tool.brush.tip).unwrap_or(&self.tips[0]);
        let picture = egui::Image::new(&current.picture).fit_to_exact_size(egui::Vec2::splat(16.0));
        let button = ui.add(Button::image_and_text(picture, current.name.label()));
        let button = button.on_hover_text("The brush's tip, how it varies, and presets");
        let menu = egui::Popup::menu(&button).close_behavior(PopupCloseBehavior::CloseOnClickOutside).width(300.0);
        menu.show(|ui| self.menu_content(ui, tool)).map_or(Ok(()), |shown| shown.inner)
    }

    fn menu_content(&mut self, ui: &mut egui::Ui, tool: &mut Tool) -> Result<()> {
        let mut result = self.tip_choice(ui, tool);
        ui.separator();
        egui::Grid::new("variation").num_columns(2).show(ui, |ui| {
            let BrushSettings { spacing, dynamics, .. } = &mut tool.brush;
            let mut row = |label, value: &mut f32, lowest, hint| {
                percent_slider(ui, label, value, lowest, hint);
                ui.end_row();
            };
            row("Spacing", spacing, 2.0, "Distance between the brush's prints, as a share of its size");
            row("Size jitter", &mut dynamics.size_jitter, 0.0, "How much smaller a print may be");
            row("Opacity jitter", &mut dynamics.opacity_jitter, 0.0, "How much weaker a print may be");
            row(
                "Angle jitter",
                &mut dynamics.angle_jitter,
                0.0,
                "How far a print may be turned; 100% is any way round",
            );
            row(
                "Scatter",
                &mut dynamics.scatter,
                0.0,
                "How far a print may be beside the stroke, as a share of its size",
            );
            ui.label("Pen pressure");
            ui.horizontal(|ui| {
                ui.toggle_value(&mut dynamics.pressure_sizes, "Size").on_hover_text("A light touch paints thinner");
                ui.toggle_value(&mut dynamics.pressure_fades, "Opacity").on_hover_text("A light touch paints weaker");
            });
        });
        ui.separator();
        result = result.and(self.preset_choice(ui, tool));
        result
    }

    fn tip_choice(&mut self, ui: &mut egui::Ui, tool: &mut Tool) -> Result<()> {
        let (mut chosen, mut load) = (None, false);
        ui.horizontal_wrapped(|ui| {
            for tip in &self.tips {
                let picture = egui::Image::new(&tip.picture).fit_to_exact_size(egui::Vec2::splat(PICTURE as f32));
                let button = Button::image(picture).selected(tip.name == tool.brush.tip);
                if ui.add(button).on_hover_text(tip.name.label()).clicked() {
                    chosen = Some(tip.name.clone());
                }
            }
            let hint = "Use a PNG as a tip: black paints, white does not. Of a picture with transparency, what is \
                        opaque paints.";
            load = ui.button("Load PNG...").on_hover_text(hint).clicked();
        });
        if load && let Some(path) = rfd::FileDialog::new().add_filter("PNG picture", &["png"]).pick_file() {
            let name = self.import_tip(ui.ctx(), &path);
            chosen = Some(name.with_context(|| format!("{} cannot be a tip", path.display()))?);
        }
        chosen.map_or(Ok(()), |tip| self.take(tool, BrushSettings { tip, ..tool.brush.clone() }))
    }

    fn preset_choice(&mut self, ui: &mut egui::Ui, tool: &mut Tool) -> Result<()> {
        ui.weak("Presets");
        let (mut chosen, mut deleted) = (None, None);
        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
            for (number, preset) in self.presets.iter().flatten().enumerate() {
                ui.horizontal(|ui| {
                    if ui.small_button("x").on_hover_text("Delete this preset").clicked() {
                        deleted = Some(number);
                    }
                    if ui.selectable_label(preset.brush == tool.brush, &preset.name).clicked() {
                        chosen = Some(preset.brush.clone());
                    }
                });
            }
        });
        let mut save = false;
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_name).hint_text("Name of a new preset").desired_width(180.0),
            );
            let button = ui.add_enabled(!self.new_name.trim().is_empty(), Button::new("Save"));
            save = button.on_hover_text("Keep the brush as it is now: all but its colour").clicked();
        });
        if save {
            let name = std::mem::take(&mut self.new_name);
            self.save_preset(name.trim(), &tool.brush)?;
        }
        if let Some(number) = deleted {
            self.delete_preset(number)?;
        }
        chosen.map_or(Ok(()), |brush| self.take(tool, brush))
    }
}

impl Tool {
    /// The tip that the settings name.
    pub fn tip(&self) -> Tip {
        match &self.tip_image {
            None => Tip::Round { hardness: self.brush.hardness },
            Some(image) => Tip::Image(image.clone()),
        }
    }
}

fn read_presets(path: &Path) -> Result<Vec<Preset>> {
    if !path.exists() {
        return Ok(first_presets());
    }
    let text = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    serde_json::from_slice(&text)
        .with_context(|| format!("the brush presets in {} are damaged; delete it to start afresh", path.display()))
}

fn png_files(folder: &Path) -> Result<Vec<PathBuf>> {
    if !folder.exists() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).with_context(|| format!("could not read {}", folder.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|ending| ending.eq_ignore_ascii_case("png")) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn read_tip(path: &Path) -> Result<TipImage> {
    let bytes = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    tip_from_png(&bytes).with_context(|| format!("could not use {}", path.display()))
}

/// Black paints and white does not; if anything is see-through, the opacity counts instead.
fn tip_from_png(bytes: &[u8]) -> Result<TipImage> {
    const MOST_BYTES: usize = 256 << 20;
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: MOST_BYTES });
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info()?;
    let size = reader.output_buffer_size().filter(|&size| size <= MOST_BYTES).context("the picture is too large")?;
    let mut pixels = vec![0; size];
    let picture = reader.next_frame(&mut pixels)?;
    ensure!(picture.bit_depth == png::BitDepth::Eight, "its pixels have an unexpected format");
    // brightness and opacity of each pixel
    let grey: Vec<[u8; 2]> = match picture.color_type {
        png::ColorType::GrayscaleAlpha => pixels.as_chunks::<2>().0.to_vec(),
        png::ColorType::Rgba => {
            let brightness = |[r, g, b]: [u8; 3]| (u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29) >> 8;
            pixels.as_chunks::<4>().0.iter().map(|&[r, g, b, alpha]| [brightness([r, g, b]) as u8, alpha]).collect()
        }
        other => anyhow::bail!("its pixels have an unexpected format ({other:?})"),
    };
    let is_see_through = grey.iter().any(|[_, alpha]| *alpha < 255);
    let amounts: Vec<u8> = grey.iter().map(|&[grey, alpha]| if is_see_through { alpha } else { 255 - grey }).collect();
    TipImage::new(&amounts, [picture.width as usize, picture.height as usize])
}

/// The round tip's picture.
fn disc() -> Vec<u8> {
    let middle = PICTURE as f32 / 2.0;
    let amount = |i: usize| {
        let (x, y) = ((i % PICTURE) as f32 + 0.5 - middle, (i / PICTURE) as f32 + 0.5 - middle);
        ((middle - 1.0 - x.hypot(y)).clamp(0.0, 1.0) * 255.0) as u8
    };
    (0..PICTURE * PICTURE).map(amount).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(colour: png::ColorType, pixels: &[u8], [width, height]: [u32; 2]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(colour);
        encoder.write_header().unwrap().write_image_data(pixels).unwrap();
        out
    }

    #[test]
    fn black_or_opaque_parts_of_a_png_paint() {
        let first_row = |bytes: &[u8]| tip_from_png(bytes).unwrap().small(2).1[..2].to_vec();
        assert_eq!(first_row(&png(png::ColorType::Grayscale, &[0, 255, 0, 255], [2, 2])), [255, 0]);
        assert_eq!(first_row(&png(png::ColorType::Rgb, &[[255; 3], [0; 3]].concat().repeat(2), [2, 2])), [0, 255]);
        // a white shape on nothing
        let shape = [[255, 255, 255, 255], [0, 0, 0, 0]].concat().repeat(2);
        assert_eq!(first_row(&png(png::ColorType::Rgba, &shape, [2, 2])), [255, 0]);
        let blank = png(png::ColorType::Grayscale, &[255; 4], [2, 2]);
        assert!(format!("{:#}", tip_from_png(&blank).err().unwrap()).contains("empty"));
        assert!(tip_from_png(b"not a picture").is_err());
    }

    #[test]
    fn tips_and_presets_are_there_again_the_next_time() {
        let root = std::env::temp_dir().join(format!("armapaint_brushes_{}", std::process::id()));
        let folder = root.join("brushes");
        fs::create_dir_all(&root).unwrap();
        let source = root.join("star.png");
        fs::write(&source, png(png::ColorType::Grayscale, &[0, 255, 255, 0], [2, 2])).unwrap();

        let ctx = egui::Context::default();
        let (mut brushes, problems) = Brushes::load(&ctx, folder.clone());
        assert!(problems.is_empty() && !folder.exists(), "nothing is written before there is something to keep");
        let mut tool = Tool::default();
        let names = |brushes: &Brushes| -> Vec<String> {
            brushes.presets.iter().flatten().map(|preset| preset.name.clone()).collect()
        };
        let first = names(&brushes);
        for preset in brushes.presets.clone().unwrap() {
            brushes.take(&mut tool, preset.brush).unwrap();
        }
        let tip = brushes.import_tip(&ctx, &source).unwrap();
        assert_eq!(tip, TipName::File("star.png".into()));
        assert_eq!(brushes.import_tip(&ctx, &source).unwrap(), TipName::File("star 2.png".into()));
        let starry = BrushSettings { tip, size: 0.3, ..BrushSettings::default() };
        brushes.save_preset("Stars", &starry).unwrap();
        brushes.save_preset("Stars", &BrushSettings { size: 0.4, ..starry.clone() }).unwrap();
        brushes.delete_preset(0).unwrap();

        let (again, problems) = Brushes::load(&ctx, folder.clone());
        assert!(problems.is_empty());
        assert_eq!(names(&again)[..], [&first[1..], &["Stars".to_owned()]].concat());
        let stars = again.presets.as_ref().unwrap().last().unwrap().brush.clone();
        again.take(&mut tool, stars).unwrap();
        assert!(tool.brush.size == 0.4 && tool.tip_image.is_some());
        again.take(&mut tool, BrushSettings::default()).unwrap();
        assert!(tool.tip_image.is_none());

        // a tip that is gone is named, and the brush stays what it was
        fs::remove_file(folder.join(TIPS).join("star.png")).unwrap();
        let (without, _) = Brushes::load(&ctx, folder.clone());
        assert!(without.take(&mut tool, starry).unwrap_err().to_string().contains("star"));
        assert_eq!(tool.brush, BrushSettings::default());

        // damaged presets are reported and not written over
        fs::write(folder.join(PRESETS), "[{").unwrap();
        let (mut damaged, problems) = Brushes::load(&ctx, folder.clone());
        assert!(format!("{:#}", problems[0]).contains(PRESETS));
        assert!(damaged.save_preset("New", &BrushSettings::default()).is_err());
        assert_eq!(fs::read(folder.join(PRESETS)).unwrap(), b"[{");
        fs::remove_dir_all(&root).unwrap();
    }
}

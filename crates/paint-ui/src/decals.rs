//! Pictures to choose from for the picture tool: those that people shared, and those that the user keeps.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use eframe::egui::{self, Button, ColorImage, Popup, PopupCloseBehavior, TextureHandle, TextureOptions, Vec2};
use paint_core::Picture;

use crate::community::{self, Share, free_slug, is_in, label, picture_to_share};
use crate::lettering::read_png;
use crate::local_files;
use crate::palettes::SHARE_HINT;
use crate::widgets::delete_button;

/// Longer side of the pictures in the menu, in points and pixels.
const SIDE: u32 = 64;

pub struct Decals {
    folder: PathBuf,
    /// They are read when the menu is first opened.
    loaded: Option<Loaded>,
    /// What went wrong in the menu, for the window to show.
    pub problem: Option<anyhow::Error>,
    /// What the user wants to share.
    pub share: Option<Share>,
}

struct Loaded {
    community: Vec<Decal>,
    own: Vec<Decal>,
}

struct Decal {
    /// Its name is that of the file.
    picture: Picture,
    small: TextureHandle,
}

impl Decal {
    fn new(ctx: &egui::Context, name: String, file: Vec<u8>) -> Result<Self> {
        let (pixels, size) = read_png(&file).with_context(|| format!("could not use {name}"))?;
        let small = ctx.load_texture(&name, reduced(&pixels, size), TextureOptions::LINEAR);
        Ok(Self { picture: Picture { name, file: Arc::new(file) }, small })
    }

    fn label(&self) -> String {
        label(stem(&self.picture.name))
    }

    fn button(&self) -> Button<'_> {
        Button::image(egui::Image::new(&self.small).fit_to_exact_size(Vec2::splat(SIDE as f32)))
    }

    fn share(&self) -> Result<Share> {
        let stem = free_slug(stem(&self.picture.name), |stem| is_in(community::DECALS, stem));
        let file =
            picture_to_share(&self.picture.file).with_context(|| format!("{} cannot be shared", self.picture.name))?;
        Ok(Share { what: self.label(), files: vec![(Path::new("decals").join(format!("{stem}.png")), file)] })
    }
}

impl Decals {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder, loaded: None, problem: None, share: None }
    }

    /// The button and the menu behind it. `current`: the picture in use. Returns the one that was chosen.
    pub fn menu(&mut self, ui: &mut egui::Ui, current: Option<&Picture>) -> Option<Picture> {
        let button = ui.button("Decals").on_hover_text("Ready-made pictures, and those that you keep");
        let menu = Popup::menu(&button).close_behavior(PopupCloseBehavior::CloseOnClickOutside).width(320.0);
        let chosen = menu.show(|ui| self.content(ui, current))?.inner;
        if chosen.is_some() {
            Popup::close_all(ui.ctx());
        }
        chosen
    }

    fn content(&mut self, ui: &mut egui::Ui, current: Option<&Picture>) -> Option<Picture> {
        let mut chosen = None;
        let Loaded { community, own } = match &mut self.loaded {
            Some(loaded) => loaded,
            none => {
                let (loaded, problems) = Loaded::read(ui.ctx(), &self.folder);
                self.problem = problems.into_iter().next();
                none.insert(loaded)
            }
        };
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for decal in community.iter() {
                    if ui.add(decal.button()).on_hover_text(decal.label()).clicked() {
                        chosen = Some(decal.picture.clone());
                    }
                }
            });
            ui.separator();
            ui.weak("Your own");
            let mut delete = None;
            for (number, decal) in own.iter().enumerate() {
                ui.horizontal(|ui| {
                    if delete_button(ui, "Delete this decal. Where it was placed it stays") {
                        delete = Some(number);
                    }
                    if ui.add(decal.button()).clicked() {
                        chosen = Some(decal.picture.clone());
                    }
                    if ui.small_button("Share").on_hover_text(SHARE_HINT).clicked() {
                        match decal.share() {
                            Ok(share) => self.share = Some(share),
                            Err(error) => self.problem = Some(error),
                        }
                    }
                    ui.label(decal.label());
                });
            }
            if let Some(number) = delete {
                let file = self.folder.join(&own[number].picture.name);
                match fs::remove_file(&file).with_context(|| format!("could not delete {}", file.display())) {
                    Ok(()) => drop(own.remove(number)),
                    Err(error) => self.problem = Some(error),
                }
            }
        });
        let is_new =
            |picture: &&Picture| community.iter().chain(own.iter()).all(|decal| decal.picture.file != picture.file);
        let current = current.filter(is_new);
        let keep = ui.add_enabled(current.is_some(), Button::new("Keep the picture in use"));
        let keep = keep.on_hover_text("Puts the picture you chose here, for the next time");
        if keep.clicked()
            && let Some(picture) = current
        {
            match keep_picture(ui.ctx(), &self.folder, picture) {
                Ok(decal) => own.push(decal),
                Err(error) => self.problem = Some(error),
            }
        }
        chosen
    }
}

impl Loaded {
    /// Also returns what could not be read.
    fn read(ctx: &egui::Context, folder: &Path) -> (Self, Vec<anyhow::Error>) {
        let mut problems = Vec::new();
        let community =
            community::DECALS.iter().map(|(stem, file)| Decal::new(ctx, format!("{stem}.png"), file.to_vec()));
        let community = community.filter_map(|decal| decal.map_err(|error| problems.push(error)).ok()).collect();
        let files = local_files::files(folder, "png").unwrap_or_else(|error| {
            problems.push(error);
            Vec::new()
        });
        let own = files.iter().map(|path| {
            let file = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
            Decal::new(ctx, path.file_name().unwrap_or_default().to_string_lossy().into_owned(), file)
        });
        let own = own.filter_map(|decal| decal.map_err(|error| problems.push(error)).ok()).collect();
        (Self { community, own }, problems)
    }
}

fn keep_picture(ctx: &egui::Context, folder: &Path, picture: &Picture) -> Result<Decal> {
    let name = |stem: &str| format!("{stem}.png");
    let stem = free_slug(stem(&picture.name), |stem| folder.join(name(stem)).exists());
    let decal = Decal::new(ctx, name(&stem), picture.file.to_vec())?;
    local_files::write(&folder.join(name(&stem)), &picture.file)?;
    Ok(decal)
}

fn stem(file: &str) -> &str {
    file.rsplit_once('.').map_or(file, |(stem, _)| stem)
}

/// The picture with at most [`SIDE`] pixels along its longer side, in the middle of a square.
fn reduced(pixels: &[[u8; 4]], [width, height]: [u32; 2]) -> ColorImage {
    let longest = width.max(height);
    let side = longest.min(SIDE);
    let [left, top] = [width, height].map(|length| (longest - length) / 2);
    let mut small = Vec::new();
    for y in 0..side {
        for x in 0..side {
            // the mean of all pixels that lie in this one, each as strong as it is opaque
            let [across, down] = [x, y].map(|at| at * longest / side..(at + 1) * longest / side);
            let (mut sum, mut count) = ([0u64; 4], 0);
            for row in down {
                for column in across.clone() {
                    count += 1;
                    let (Some(column), Some(row)) = (column.checked_sub(left), row.checked_sub(top)) else { continue };
                    if column < width && row < height {
                        let [r, g, b, a] = pixels[(row * width + column) as usize].map(u64::from);
                        sum = [sum[0] + r * a, sum[1] + g * a, sum[2] + b * a, sum[3] + a];
                    }
                }
            }
            let [r, g, b] = [0, 1, 2].map(|channel| (sum[channel] / sum[3].max(1)) as u8);
            small.push(egui::Color32::from_rgba_unmultiplied(r, g, b, (sum[3] / count) as u8));
        }
    }
    ColorImage::new([side as usize; 2], small)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_picture_is_there_the_next_time_and_can_be_shared() {
        let folder = std::env::temp_dir().join(format!("armalivery_decals_{}", std::process::id()));
        let ctx = egui::Context::default();
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, 2, 4);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&[200, 100, 50, 255].repeat(8)).unwrap();
        let picture = Picture { name: "My Mark.PNG".into(), file: Arc::new(file) };
        for expected in ["my-mark.png", "my-mark-2.png"] {
            assert_eq!(keep_picture(&ctx, &folder, &picture).unwrap().picture.name, expected);
        }
        fs::write(folder.join("broken.png"), "no picture").unwrap();
        let (loaded, problems) = Loaded::read(&ctx, &folder);
        assert_eq!((loaded.own.len(), loaded.community.len()), (2, community::DECALS.len()));
        assert!(problems.len() == 1 && format!("{:#}", problems[0]).contains("broken.png"));
        assert_eq!(loaded.own[1].picture.file, picture.file);
        let share = loaded.own[1].share().unwrap();
        assert_eq!((share.what.as_str(), share.files[0].0.as_path()), ("My mark", Path::new("decals/my-mark.png")));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn small_pictures_keep_colours_and_proportions() {
        let small = reduced(&vec![[200, 100, 50, 255]; 256 * 128], [256, 128]);
        assert_eq!(small.resolution(), [64, 64]);
        let at = |x: usize, y: usize| small.pixels()[y * 64 + x].to_array();
        assert_eq!((at(0, 0), at(5, 32), at(63, 63)), ([0; 4], [200, 100, 50, 255], [0; 4]));
    }
}

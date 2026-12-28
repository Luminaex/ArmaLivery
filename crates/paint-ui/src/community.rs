//! What people shared in the repository's `community` folder, which is built into the program, and the way into that folder:
//! names, limits and the files that a share consists of.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use eframe::egui::{self, Id, Modal};

use crate::lettering::read_png;
use crate::local_files;

/// Name without its ending, and content.
pub type File = (&'static str, &'static [u8]);

include!(concat!(env!("OUT_DIR"), "/community.rs"));

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
/// Pixels along the longer side.
const LARGEST_PICTURE: u32 = 2048;
const LARGEST_FILE: usize = 1 << 20;

/// Something of the user's own, as it goes into the `community` folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Share {
    /// Names it for the user.
    pub what: String,
    /// Paths in the `community` folder, and content.
    pub files: Vec<(PathBuf, Vec<u8>)>,
}

impl Share {
    /// The page on which GitHub makes the user's own copy of the repository, which is where files can be sent to.
    pub fn page() -> String {
        format!("{REPOSITORY}/fork")
    }

    /// Writes the files as a folder `community` within a folder of its own in `to`. Returns the latter.
    pub fn write(&self, to: &Path) -> Result<PathBuf> {
        let folder = to.join(slug(&self.what));
        let community = folder.join("community");
        if community.exists() {
            // from the last time that this was shared
            fs::remove_dir_all(&community).with_context(|| format!("could not empty {}", community.display()))?;
        }
        for (path, bytes) in &self.files {
            local_files::write(&community.join(path), bytes)?;
        }
        Ok(folder)
    }
}

/// The window that says how a share gets to GitHub.
pub struct Sharing {
    what: String,
    /// It holds the folder `community`.
    folder: PathBuf,
    /// The user has said that it is their own work.
    is_own: bool,
}

impl Sharing {
    /// Writes the share's files, in `folder`.
    pub fn begin(share: &Share, folder: &Path) -> Result<Self> {
        let folder = share.write(folder).with_context(|| format!("{} could not be shared", share.what))?;
        Ok(Self { what: share.what.clone(), folder, is_own: false })
    }

    /// Whether it stays open.
    pub fn show(&mut self, ctx: &egui::Context, error: &mut Option<String>) -> bool {
        let mut close = false;
        let shown = Modal::new(Id::unique("sharing")).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.heading(format!("Share \"{}\"", self.what));
            ui.label(
                "Anybody can offer brushes, palettes and decals for the next version of ArmaLivery. Nothing from Arma or \
                 another game, no real logos, crests or insignia, and no fonts, please.",
            );
            ui.add_space(6.0);
            ui.checkbox(
                &mut self.is_own,
                "I made it myself, and anybody may use it for anything without naming me (CC0 1.0)",
            );
            ui.add_space(6.0);
            ui.add_enabled_ui(self.is_own, |ui| {
                ui.horizontal(|ui| {
                    ui.label("1.");
                    if ui.button("Open GitHub").on_hover_text(Share::page()).clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(Share::page()));
                    }
                    ui.label("and choose Create fork, or your own copy if you have one. You need an account there.");
                });
                ui.label("2. In your copy choose Add file, then Upload files.");
                ui.horizontal(|ui| {
                    ui.label("3.");
                    if ui.button("Open folder").on_hover_text(self.folder.display().to_string()).clicked() {
                        *error = local_files::show_folder(&self.folder).err().map(|error| format!("{error:#}"));
                    }
                    ui.label("and drag \"community\" from it onto that page. Then choose Commit changes.");
                });
                ui.label("4. Choose Contribute, then Open pull request.");
            });
            ui.add_space(8.0);
            close = ui.button("Close").clicked();
        });
        !(close || shown.should_close())
    }
}

/// A name for a file from what people call it: small letters, digits and hyphens.
pub fn slug(name: &str) -> String {
    let plain = name.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), " ");
    let slug = plain.split_whitespace().collect::<Vec<_>>().join("-");
    if slug.is_empty() { "unnamed".into() } else { slug }
}

/// As [`slug`], with a number if there is one of that name already.
pub fn free_slug(name: &str, is_taken: impl Fn(&str) -> bool) -> String {
    let slug = slug(name);
    if !is_taken(&slug) {
        return slug;
    }
    (2..).map(|number| format!("{slug}-{number}")).find(|name| !is_taken(name)).unwrap_or(slug)
}

/// What a file is called in the menus.
pub fn label(stem: &str) -> String {
    let words = stem.replace('-', " ");
    let mut letters = words.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

pub fn is_in(files: &[File], stem: &str) -> bool {
    files.iter().any(|(name, _)| *name == stem)
}

/// The picture written anew: a PNG can say who made it with what and where, which nobody means to publish.
pub fn picture_to_share(png: &[u8]) -> Result<Vec<u8>> {
    let (pixels, size) = read_png(png)?;
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, size[0], size[1]);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::High);
    encoder.write_header()?.write_image_data(pixels.as_flattened())?;
    check_picture(&out, size)?;
    Ok(out)
}

fn check_picture(png: &[u8], [width, height]: [u32; 2]) -> Result<()> {
    ensure!(
        width.max(height) <= LARGEST_PICTURE,
        "it is {width} x {height} pixels; {LARGEST_PICTURE} is the most for the community folder"
    );
    ensure!(png.len() <= LARGEST_FILE, "it has {} KB; 1024 KB is the most for the community folder", png.len() >> 10);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::brushes::community_presets;
    use crate::palettes::Palette;

    /// Every file that people sent, and nothing else, is where it belongs and can be used.
    #[test]
    fn every_community_file_loads() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../community");
        let folders = [("brushes", "json", BRUSHES), ("brushes/tips", "png", TIPS), ("palettes", "json", PALETTES)];
        for (folder, ending, built_in) in folders.into_iter().chain([("decals", "png", DECALS)]) {
            for entry in fs::read_dir(root.join(folder)).unwrap() {
                let entry = entry.unwrap();
                let file = entry.file_name().into_string().unwrap();
                if file == "README.md" || entry.path().is_dir() && file == "tips" {
                    continue;
                }
                let place = format!("community/{folder}/{file}");
                let stem = file.strip_suffix(&format!(".{ending}"));
                let stem = stem.unwrap_or_else(|| panic!("{place}: only .{ending} files belong here"));
                assert_eq!(stem, slug(stem), "{place}: names have small letters, digits and hyphens only");
                assert!(is_in(built_in, stem), "{place} is not built in");
            }
            assert!(!built_in.is_empty(), "there is nothing in {folder}");
        }

        for (stem, png) in TIPS.iter().chain(DECALS) {
            let checked = read_png(png).and_then(|(_, size)| check_picture(png, size));
            checked.unwrap_or_else(|error| panic!("{stem}.png: {error:#}"));
        }
        let mut names = BTreeSet::new();
        for (stem, text) in PALETTES {
            let palette = Palette::read(text).unwrap_or_else(|error| panic!("{stem}.json: {error:#}"));
            assert!(names.insert(palette.name.to_lowercase()), "two palettes are called {}", palette.name);
        }
        let (mut names, mut tips) = (BTreeSet::new(), BTreeSet::new());
        for (stem, text) in BRUSHES {
            for preset in community_presets(text).unwrap_or_else(|error| panic!("{stem}.json: {error:#}")) {
                assert!(names.insert(preset.name.to_lowercase()), "two brushes are called {}", preset.name);
                tips.extend(preset.community_tip().map(str::to_owned));
            }
        }
        for (stem, _) in TIPS {
            assert!(tips.contains(&format!("{stem}.png")), "no brush uses the tip {stem}.png");
        }
    }

    #[test]
    fn names_become_file_names() {
        assert_eq!(slug("  Worn Paint, №2! "), "worn-paint-2");
        assert_eq!(slug("???"), "unnamed");
        assert_eq!(slug("../../evil"), "evil");
        assert_eq!(free_slug("Star", |name| ["star", "star-2"].contains(&name)), "star-3");
        assert_eq!(label("hazard-stripes"), "Hazard stripes");
    }

    #[test]
    fn a_share_is_laid_out_as_the_community_folder() {
        let to = std::env::temp_dir().join(format!("armalivery_share_{}", std::process::id()));
        let file = |path: &str| (PathBuf::from(path), vec![1]);
        let mut share =
            Share { what: "My brush".into(), files: vec![file("brushes/a.json"), file("brushes/tips/a.png")] };
        let folder = share.write(&to).unwrap();
        assert_eq!(folder, to.join("my-brush"));
        share.files.pop();
        share.write(&to).unwrap();
        assert!(folder.join("community/brushes/a.json").exists());
        assert!(!folder.join("community/brushes/tips").exists(), "what was shared before is gone");
        fs::remove_dir_all(&to).unwrap();
    }

    #[test]
    fn a_shared_picture_says_nothing_about_its_maker() {
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, 2, 1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.add_text_chunk("Author".into(), "Somebody".into()).unwrap();
        encoder.write_header().unwrap().write_image_data(&[9, 8, 7, 6, 5, 4]).unwrap();
        let shared = picture_to_share(&file).unwrap();
        assert_eq!(read_png(&shared).unwrap(), (vec![[9, 8, 7, 255], [6, 5, 4, 255]], [2, 1]));
        assert!(!shared.windows(8).any(|bytes| bytes == b"Somebody"));
    }
}

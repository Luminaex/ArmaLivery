//! Writes the painted textures for use in the game: a `.paa` and a `.png` per slot, and the SQF that applies them.

use std::io::Write;
use std::path::PathBuf;

use a3_formats::paa::{self, Image};
use anyhow::{Context, Result};
use paint_core::{Document, Pixel, mips};

use crate::catalogue::{Category, Subject};
use crate::whole_file;

/// Where the snippet expects the files, seen from the mission's folder.
const MISSION_FOLDER: &str = "textures";

pub struct Export {
    pub folder: PathBuf,
    class: String,
    category: Category,
    /// Slot and file name without its ending.
    slots: Vec<(usize, String)>,
}

impl Export {
    /// Every painted slot.
    pub fn plan(folder: PathBuf, class: &str, category: Category, document: &Document) -> Self {
        let file_class = class.to_lowercase();
        let painted = document.slots().iter().enumerate().filter(|&(slot, _)| document.is_painted(slot));
        let slots = painted.map(|(index, slot)| {
            let selection: String = slot
                .name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
                .collect();
            // the ending tells tools (and people) whether the alpha channel means anything
            let ending = if slot.is_transparent() { "ca" } else { "co" };
            (index, format!("{file_class}_{index}_{selection}_{ending}"))
        });
        let slots = slots.collect();
        Self { folder, class: class.to_owned(), category, slots }
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// What [`Export::run`] writes, by name.
    pub fn files(&self) -> Vec<String> {
        let textures = self.slots.iter().flat_map(|(_, name)| [format!("{name}.paa"), format!("{name}.png")]);
        textures.chain([self.snippet_file()]).collect()
    }

    /// Those of its files that are in the folder already.
    pub fn existing(&self) -> Vec<String> {
        self.files().into_iter().filter(|file| self.folder.join(file).exists()).collect()
    }

    fn snippet_file(&self) -> String {
        let goes_in = if self.category.subject() == Subject::Vehicle { "init" } else { "initServer" };
        format!("{}_{goes_in}.txt", self.class.to_lowercase())
    }

    /// Where the files and the snippet go.
    pub fn instructions(&self) -> &'static str {
        match self.category.subject() {
            Subject::Vehicle => {
                "Put the .paa files in a folder named \"textures\" in your mission's folder, and this in the vehicle's \
                 init field:"
            }
            Subject::Uniform | Subject::Backpack => {
                "Put the .paa files in a folder named \"textures\" in your mission's folder, give the unit the variable \
                 name \"wearer\" in the editor, and put this in initServer.sqf in the mission's folder:"
            }
        }
    }

    /// For a vehicle's init field in the editor, or the mission's `initServer.sqf`.
    pub fn snippet(&self) -> String {
        let class = &self.class;
        let (start, call) = match self.category.subject() {
            // without this the game may give the vehicle random textures afterwards
            Subject::Vehicle => {
                ("this setVariable [\"BIS_enableRandomization\", false];".to_owned(), "this setObjectTexture")
            }
            // a command with a global effect in an init field can run too early to reach the other players
            Subject::Uniform => {
                let needs = if self.category == Category::Person { "be" } else { "wear" };
                let start = format!(
                    "// \"wearer\" is the unit's variable name. The unit must {needs} {class}.\n\
                     // A mission can only do this by script. The texture is on the unit, not on the uniform item: it is\n\
                     // lost when the uniform changes, so run the last lines again then, and after a respawn.\n\
                     waitUntil {{ time > 0 }};"
                );
                (start, "wearer setObjectTextureGlobal")
            }
            Subject::Backpack => {
                let start = format!(
                    "// \"wearer\" is the unit's variable name. The unit must wear {class}.\n\
                     // A mission can only do this by script. The texture is on this one backpack: another one that the\n\
                     // unit gets does not have it, so run the last lines again then, and after a respawn.\n\
                     waitUntil {{ time > 0 }};"
                );
                (start, "(backpackContainer wearer) setObjectTextureGlobal")
            }
        };
        let line = |(slot, name): &(usize, String)| format!("{call} [{slot}, \"{MISSION_FOLDER}\\{name}.paa\"];");
        [start].into_iter().chain(self.slots.iter().map(line)).collect::<Vec<_>>().join("\n")
    }

    pub fn run(&self, document: &Document) -> Result<()> {
        for (slot, name) in &self.slots {
            let size = document.slots()[*slot].size();
            let chain = mips::chain(document.flatten(*slot), size);
            let path = self.folder.join(format!("{name}.png"));
            whole_file::write(&path, |file| write_png(file, &chain[0].0, size))?;
            let image = |(pixels, [width, height]): (Vec<Pixel>, [u32; 2])| Image {
                width,
                height,
                rgba: pixels.into_flattened(),
            };
            let images: Vec<_> = chain.into_iter().map(image).collect();
            let texture = paa::write(&images).with_context(|| format!("could not make {name}.paa"))?;
            whole_file::write(&self.folder.join(format!("{name}.paa")), |file| Ok(file.write_all(&texture)?))?;
        }
        whole_file::write(&self.folder.join(self.snippet_file()), |file| Ok(file.write_all(self.snippet().as_bytes())?))
    }
}

fn write_png(to: impl Write, pixels: &[Pixel], [width, height]: [u32; 2]) -> Result<()> {
    let mut png = png::Encoder::new(to, width, height);
    png.set_color(png::ColorType::Rgba);
    png.set_compression(png::Compression::Fast);
    let mut writer = png.write_header()?;
    writer.write_image_data(pixels.as_flattened())?;
    writer.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use a3_formats::paa::Paa;
    use glam::Vec3;
    use paint_core::{Brush, Dab, Ink, Slot, Stroke, Surface, Tip};

    use super::*;

    #[test]
    fn exports_the_painted_slots_only() {
        let sizes = [[512, 256], [64, 64], [256, 256]];
        let slot = |name: &str, [width, height]: [u32; 2], alpha| {
            Slot::new(name.into(), [width, height], vec![[90, 90, 90, alpha]; (width * height) as usize]).unwrap()
        };
        let slots = vec![slot("Camo1", sizes[0], 255), slot("camo2", sizes[1], 255), slot("clan sign", sizes[2], 60)];
        let mut document = Document::new(slots);
        let surface = Surface::flat(&sizes);
        for slot in [0, 2] {
            let mut stroke = Stroke::new(0, Brush { tip: Tip::Round { hardness: 1.0 }, opacity: 1.0 });
            let triangles = vec![2 * slot, 2 * slot + 1];
            let centre = Vec3::new(100.0, 100.0, 0.0);
            let axes = [Vec3::X, Vec3::Y];
            let dab = Dab { centre, normal: Vec3::Z, axes, radius: 30.0, opacity: 1.0, triangles };
            stroke.add(&mut document, &surface, &[dab], Ink::Colour([255, 0, 0]));
            stroke.finish(&mut document);
        }

        let folder = std::env::temp_dir().join(format!("armapaint_export_{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let export = Export::plan(folder.clone(), "B_Heli_F", Category::Helicopter, &document);
        assert!(export.existing().is_empty());
        export.run(&document).unwrap();
        let mut written: Vec<_> =
            fs::read_dir(&folder).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap()).collect();
        written.sort();
        assert_eq!(
            written,
            [
                "b_heli_f_0_camo1_co.paa",
                "b_heli_f_0_camo1_co.png",
                "b_heli_f_2_clan_sign_ca.paa",
                "b_heli_f_2_clan_sign_ca.png",
                "b_heli_f_init.txt"
            ]
        );
        assert_eq!(export.existing().len(), 5);
        assert_eq!(
            export.snippet(),
            "this setVariable [\"BIS_enableRandomization\", false];\n\
             this setObjectTexture [0, \"textures\\b_heli_f_0_camo1_co.paa\"];\n\
             this setObjectTexture [2, \"textures\\b_heli_f_2_clan_sign_ca.paa\"];"
        );
        let snippet = |category| Export::plan(folder.clone(), "Class_F", category, &document).snippet();
        let (uniform, backpack) = (snippet(Category::Military), snippet(Category::Bag));
        assert!(uniform.contains("must wear Class_F"));
        assert!(uniform.contains("\nwearer setObjectTextureGlobal [0, \"textures\\class_f_0_camo1_co.paa\"];\n"));
        assert!(backpack.contains("\n(backpackContainer wearer) setObjectTextureGlobal [2, "));
        for (name, slot) in [("b_heli_f_0_camo1_co", 0), ("b_heli_f_2_clan_sign_ca", 2)] {
            let data = fs::read(folder.join(format!("{name}.paa"))).unwrap();
            let texture = Paa::parse(&data).unwrap().decode(0).unwrap();
            let flat = document.flatten(slot);
            let squares = texture.rgba.iter().zip(flat.as_flattened()).map(|(a, b)| f64::from(a.abs_diff(*b)).powi(2));
            let error = (squares.sum::<f64>() / texture.rgba.len() as f64).sqrt();
            assert!(error < 2.0, "off by {error} on average");
            let png =
                png::Decoder::new(std::io::BufReader::new(fs::File::open(folder.join(format!("{name}.png"))).unwrap()));
            let mut reader = png.read_info().unwrap();
            let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
            reader.next_frame(&mut pixels).unwrap();
            assert!(pixels == flat.as_flattened());
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}

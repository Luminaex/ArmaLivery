//! Writes the painted textures for use in the game: a `.paa` and a `.png` per slot, and the SQF that applies them.

use std::io::Write;
use std::path::PathBuf;

use a3_formats::paa::{self, Image};
use anyhow::{Context, Result};
use paint_core::{Document, Origin, Pixel, Slot, mips};

use crate::catalogue::{Category, Subject};
use crate::mesh::SQUAD_LOGO;
use crate::textures::has_transparency;
use crate::whole_file;

/// Where the snippet expects the files, seen from the mission's folder.
const MISSION_FOLDER: &str = "textures";

/// Under the paint there is always the very texture that a class has in the game. So it is about one colour, the open one,
/// and a slot is written twice when two variants in that colour have different textures there.
pub struct Export {
    pub folder: PathBuf,
    category: Category,
    textures: Vec<Exported>,
    /// The code for each variant that has any of the slots, that of the open one first.
    pub codes: Vec<Code>,
    /// Whose code is shown.
    pub chosen: usize,
    /// The one it is about, if there are others.
    colour: Option<String>,
    /// How many painted slots are not in it, because only other colours have them.
    left_out: usize,
    /// Whether any layer that is shown has a finish, which is not in it.
    pub has_finishes: bool,
    /// Starts the name of the file with the code.
    name: String,
}

struct Exported {
    slot: usize,
    /// As in [`Variant::bases`].
    base: String,
    /// A class with that texture and its number there, if the document has another one under the paint.
    from: Option<(String, usize)>,
    /// The file's name without its ending.
    name: String,
}

/// A class that can have the textures.
pub struct Variant {
    pub class: String,
    pub name: String,
    /// For each of its slots the one of the document that has its paint.
    pub places: Vec<Option<usize>>,
    /// As [`crate::catalogue::Catalogue::slot_bases`].
    pub bases: Vec<String>,
}

pub struct Code {
    pub class: String,
    pub name: String,
    /// What the game knows a slot by, and the name of its file.
    lines: Vec<(String, String)>,
}

impl Export {
    /// Every painted slot that the open colour has. `variants`: all classes in that colour, in an order that does not depend
    /// on which is open. `open`: the number of the one that the document's slots have their numbers from.
    pub fn plan(
        folder: PathBuf,
        category: Category,
        document: &Document,
        variants: &[Variant],
        open: usize,
        colour: Option<String>,
    ) -> Self {
        let slots = document.slots();
        let find = |class: &str| variants.iter().find(|variant| variant.class == class);
        // what the document has under each slot, if that is a texture of this colour
        let bases: Vec<_> = slots
            .iter()
            .map(|slot| match slot.number {
                Some(number) => variants[open].bases.get(number),
                None => find(&slot.origin.class)?.bases.get(slot.origin.number),
            })
            .collect();
        let mut textures: Vec<Exported> = Vec::new();
        let mut codes = Vec::new();
        let others = (0..variants.len()).filter(|&number| number != open);
        for number in [open].into_iter().chain(others) {
            let Variant { class, name, places, bases: own } = &variants[number];
            let mut lines = Vec::new();
            for (slot, info) in slots.iter().enumerate().filter(|&(slot, _)| document.is_painted(slot)) {
                let number = if number == open { info.number } else { places.iter().position(|&at| at == Some(slot)) };
                let Some(number) = number else { continue };
                // the squad logo is none of the class's own slots, and nothing is under it
                let base = own.get(number).cloned().unwrap_or_default();
                let known = textures.iter().find(|texture| texture.slot == slot && texture.base == base);
                let file = known.map(|texture| texture.name.clone()).unwrap_or_else(|| {
                    let is_there = info.name == SQUAD_LOGO || bases[slot] == Some(&base);
                    let is_transparent = if is_there { info.is_transparent() } else { has_transparency(&base) };
                    let (class, number) = named_after(slot, info, &base, variants);
                    let name = format!("{}_{}", class.to_lowercase(), slot_name(number, info, is_transparent));
                    let from = (!is_there).then(|| (class.to_owned(), number));
                    textures.push(Exported { slot, base, from, name: name.clone() });
                    name
                });
                lines.push((selector(number, info), file));
            }
            if !lines.is_empty() {
                codes.push(Code { class: class.clone(), name: name.clone(), lines });
            }
        }
        textures.sort_by_key(|texture| texture.slot);
        let is_left_out = |slot: &usize| document.is_painted(*slot) && textures.iter().all(|other| other.slot != *slot);
        let left_out = (0..slots.len()).filter(is_left_out).count();
        let first = slots.first().and_then(|slot| find(&slot.origin.class)).unwrap_or(&variants[0]);
        let (name, has_finishes) = (first.class.to_lowercase(), has_finishes(document));
        Self { folder, category, textures, codes, chosen: 0, colour, left_out, has_finishes, name }
    }

    /// The painted slots of a model of the user's own, without code: how the game gets to them is up to the user's addon.
    /// `names`: that of the file of each slot, unless the model does not have it any more.
    pub fn of_own(folder: PathBuf, document: &Document, names: Vec<Option<String>>) -> Self {
        let (mut textures, mut left_out) = (Vec::new(), 0);
        for (slot, name) in names.into_iter().enumerate().filter(|&(slot, _)| document.is_painted(slot)) {
            match name {
                Some(name) => textures.push(Exported { slot, base: String::new(), from: None, name }),
                None => left_out += 1,
            }
        }
        let (codes, name) = Default::default();
        let (category, has_finishes) = (Category::Own, has_finishes(document));
        Self { folder, category, textures, codes, chosen: 0, colour: None, left_out, has_finishes, name }
    }

    pub fn is_empty(&self) -> bool {
        self.textures.is_empty()
    }

    /// Whether there is paint, but none of it is on this colour.
    pub fn is_elsewhere(&self) -> bool {
        self.is_empty() && self.left_out > 0
    }

    /// What [`Export::run`] writes, by name.
    pub fn files(&self) -> Vec<String> {
        let textures =
            self.textures.iter().flat_map(|Exported { name, .. }| [format!("{name}.paa"), format!("{name}.png")]);
        textures.chain(self.has_code().then(|| self.snippet_file())).collect()
    }

    /// Those of its files that are in the folder already.
    pub fn existing(&self) -> Vec<String> {
        self.files().into_iter().filter(|file| self.folder.join(file).exists()).collect()
    }

    fn has_code(&self) -> bool {
        !self.codes.is_empty()
    }

    fn snippet_file(&self) -> String {
        let goes_in = if self.category.subject() == Subject::Vehicle { "init" } else { "initServer" };
        format!("{}_{goes_in}.txt", self.name)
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

    /// What else there is to know about it.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if let Some(colour) = &self.colour {
            notes.push(format!(
                "Under your paint are the game's textures in the colour that is open, {colour}. For another colour, choose \
                 it next to the model's name and export again."
            ));
        }
        if self.left_out > 0 {
            let are = if self.left_out == 1 { "1 painted texture is" } else { "Some painted textures are" };
            let why = if self.category == Category::Own {
                "the model does not have them any more"
            } else {
                "only other colours have them"
            };
            notes.push(format!("{are} not in this export, because {why}."));
        }
        if self.codes.iter().flat_map(|code| &code.lines).any(|(selector, _)| *selector == logo_selector()) {
            notes.push(
                "The squad logo is set by its name, \"clan\". When a player whose own squad has a logo gets in, the game may \
                 put that one in its place. This has not been tried yet."
                    .into(),
            );
        }
        if self.has_finishes {
            notes.push(
                "The finishes of your layers are not in this export: in the game, only Send to game shows them.".into(),
            );
        }
        notes
    }

    /// What the file with the code says: that of every variant.
    fn all_code(&self) -> String {
        match self.codes.as_slice() {
            [only] => self.code_of(only),
            codes => {
                let part = |code: &Code| format!("{} ({}):\n\n{}\n", code.name, code.class, self.code_of(code));
                codes.iter().map(part).collect::<Vec<_>>().join("\n\n")
            }
        }
    }

    /// The code for the chosen variant.
    pub fn snippet(&self) -> String {
        self.codes.get(self.chosen).map(|code| self.code_of(code)).unwrap_or_default()
    }

    /// For a vehicle's init field in the editor, or the mission's `initServer.sqf`.
    fn code_of(&self, code: &Code) -> String {
        let class = &code.class;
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
        let line =
            |(selector, name): &(String, String)| format!("{call} [{selector}, \"{MISSION_FOLDER}\\{name}.paa\"];");
        [start].into_iter().chain(code.lines.iter().map(line)).collect::<Vec<_>>().join("\n")
    }

    /// `base`: reads the texture that a class has in one of its slots, as an image of this size.
    pub fn run(&self, document: &Document, base: impl Fn(&str, usize, [u32; 2]) -> Result<Vec<Pixel>>) -> Result<()> {
        for Exported { slot, name, from, .. } in &self.textures {
            let size = document.slots()[*slot].size();
            let pixels = match from {
                Some((class, number)) => document.flatten_over(*slot, base(class, *number, size)?),
                None => document.flatten(*slot),
            };
            let chain = mips::chain(pixels, size);
            let path = self.folder.join(format!("{name}.png"));
            whole_file::write(&path, |file| write_png(file, &chain[0].0, size))?;
            let texture = paa(chain).with_context(|| format!("could not make {name}.paa"))?;
            whole_file::write(&self.folder.join(format!("{name}.paa")), |file| Ok(file.write_all(&texture)?))?;
        }
        if !self.has_code() {
            return Ok(());
        }
        whole_file::write(
            &self.folder.join(self.snippet_file()),
            |file| Ok(file.write_all(self.all_code().as_bytes())?),
        )
    }
}

fn has_finishes(document: &Document) -> bool {
    (0..document.slots().len()).any(|slot| !document.finishes(slot).is_empty())
}

/// The class and the number there that the file for a texture gets its name from: those that had it first, or else the first
/// that have it, so that the name stays the same whichever variant is open.
fn named_after<'a>(slot: usize, info: &'a Slot, base: &str, variants: &'a [Variant]) -> (&'a str, usize) {
    let Origin { class, number, .. } = &info.origin;
    let has_it = |variant: &Variant, number: usize| {
        variant.places.get(number) == Some(&Some(slot)) && variant.bases.get(number).is_some_and(|own| own == base)
    };
    if info.name == SQUAD_LOGO || variants.iter().any(|variant| variant.class == *class && has_it(variant, *number)) {
        return (class, *number);
    }
    let mut all = variants.iter().flat_map(|variant| (0..variant.places.len()).map(move |number| (variant, number)));
    let found = all.find(|&(variant, number)| has_it(variant, number));
    found.map_or((class, *number), |(variant, number)| (&variant.class, number))
}

/// Names a slot in the name of its texture.
pub fn slot_name(index: usize, slot: &Slot, is_transparent: bool) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' };
    let selection: String = slot.name.chars().map(plain).collect();
    // the ending tells tools (and people) whether the alpha channel means anything
    let ending = if is_transparent { "ca" } else { "co" };
    if slot.name == SQUAD_LOGO { format!("{selection}_{ending}") } else { format!("{index}_{selection}_{ending}") }
}

/// How `setObjectTexture` is told which slot is meant: by its number, or the squad logo, which has none, by its name.
pub fn selector(index: usize, slot: &Slot) -> String {
    if slot.name == SQUAD_LOGO { logo_selector() } else { index.to_string() }
}

pub fn logo_selector() -> String {
    format!("\"{SQUAD_LOGO}\"")
}

/// The `.paa` file with these mips, the largest first.
pub fn paa(chain: Vec<(Vec<Pixel>, [u32; 2])>) -> Result<Vec<u8>> {
    Ok(paa::write(&images(chain))?)
}

/// The mips for one of the other kinds of `.paa` file.
pub fn images(chain: Vec<(Vec<Pixel>, [u32; 2])>) -> Vec<Image> {
    let image =
        |(pixels, [width, height]): (Vec<Pixel>, [u32; 2])| Image { width, height, rgba: pixels.into_flattened() };
    chain.into_iter().map(image).collect()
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
    use std::path::Path;

    use a3_formats::paa::Paa;
    use glam::Vec3;
    use paint_core::{Brush, Dab, Ink, Slot, Stroke, Surface, Tip};

    use super::*;

    /// With the numbers that a class gives them.
    fn numbered(slots: Vec<Slot>) -> Document {
        let slot = |(number, slot): (usize, Slot)| {
            let origin = Origin { key: slot.name.clone(), class: "B_Heli_F".into(), number };
            slot.of(origin, Some(number))
        };
        Document::new(slots.into_iter().enumerate().map(slot).collect())
    }

    /// `slots`: the slot of the document that each of its own is, and its texture.
    fn variant(class: &str, slots: &[(usize, &str)]) -> Variant {
        Variant {
            class: class.into(),
            name: "Truck".into(),
            places: slots.iter().map(|&(place, _)| Some(place)).collect(),
            bases: slots.iter().map(|&(_, base)| base.into()).collect(),
        }
    }

    /// For a single class.
    fn plan(folder: &Path, category: Category, document: &Document, class: &str) -> Export {
        let slots: Vec<_> = document.slots().iter().map(|slot| slot.name.as_str()).enumerate().collect();
        Export::plan(folder.to_owned(), category, document, &[variant(class, &slots)], 0, None)
    }

    fn no_other(class: &str, number: usize, _: [u32; 2]) -> Result<Vec<Pixel>> {
        panic!("{class} {number} is there already")
    }

    fn paint(document: &mut Document, slot: usize) {
        let sizes: Vec<_> = document.slots().iter().map(Slot::size).collect();
        let mut stroke = Stroke::new(0, Brush { tip: Tip::Round { hardness: 1.0 }, opacity: 1.0 });
        let (centre, axes) = (Vec3::new(30.0, 30.0, 0.0), [Vec3::X, Vec3::Y]);
        let triangles = vec![2 * slot, 2 * slot + 1];
        let dab = Dab { centre, normal: Vec3::Z, axes, radius: 20.0, opacity: 1.0, triangles };
        stroke.add(document, &Surface::flat(&sizes), &[dab], Ink::Colour([255, 0, 0]));
        stroke.finish(document);
    }

    #[test]
    fn every_texture_is_written_once_and_each_variant_has_its_code() {
        let slot = |key: &str, class: &str, number, now| {
            let origin = Origin { key: key.into(), class: class.into(), number };
            Slot::new("camo".into(), [64; 2], vec![[9, 9, 9, 255]; 64 * 64]).unwrap().of(origin, now)
        };
        // painted on the box truck first, then on the one with a tank, which is open
        let slots = vec![
            slot("cab", "Box_F", 0, Some(0)),
            slot("box", "Box_F", 1, None),
            slot("net", "Box_F", 2, Some(1)),
            slot("tank", "Tank_F", 2, Some(2)),
        ];
        let mut document = Document::new(slots);
        [0, 1, 3].into_iter().for_each(|slot| paint(&mut document, slot));
        let folder = std::env::temp_dir().join(format!("armalivery_variants_{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let variants = [
            variant("Box_F", &[(0, "cab"), (1, "box"), (2, "net")]),
            variant("Tank_F", &[(0, "cab"), (2, "net"), (3, "tank")]),
            variant("Net_F", &[(2, "net")]),
            variant("Bare_F", &[(0, "cab")]),
        ];
        let mut export = Export::plan(folder.clone(), Category::Truck, &document, &variants, 1, None);
        export.run(&document, no_other).unwrap();
        assert!(export.notes().is_empty());
        let names = ["box_f_0_camo_co", "box_f_1_camo_co", "tank_f_2_camo_co"];
        let expected: Vec<_> = names.iter().flat_map(|name| [format!("{name}.paa"), format!("{name}.png")]).collect();
        assert_eq!(export.files(), [expected, vec!["box_f_init.txt".into()]].concat());
        assert_eq!(export.existing().len(), 7);
        let classes: Vec<_> = export.codes.iter().map(|code| code.class.as_str()).collect();
        assert_eq!(classes, ["Tank_F", "Box_F", "Bare_F"], "nothing of the net is painted");
        assert!(export.snippet().ends_with(
            "this setObjectTexture [0, \"textures\\box_f_0_camo_co.paa\"];\n\
             this setObjectTexture [2, \"textures\\tank_f_2_camo_co.paa\"];"
        ));
        let text = fs::read_to_string(folder.join("box_f_init.txt")).unwrap();
        export.chosen = 1;
        assert!(
            export.snippet().ends_with("[1, \"textures\\box_f_1_camo_co.paa\"];") && text.contains(&export.snippet())
        );
        assert!(text.contains("Truck (Bare_F):"));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn under_the_paint_is_what_each_class_has_in_the_game() {
        let [green, sand, dark]: [Pixel; 3] = [[0, 90, 0, 255], [200, 180, 120, 255], [40, 40, 40, 255]];
        let slot = |key: &str, class: &str, number, now, colour| {
            let origin = Origin { key: key.into(), class: class.into(), number };
            Slot::new("camo".into(), [64; 2], vec![colour; 64 * 64]).unwrap().of(origin, now)
        };
        // begun on a green truck, and now a sand one is open, which has no tank
        let slots = vec![
            slot("green cab", "Green_F", 0, Some(0), sand),
            slot("green box", "Green_F", 1, Some(1), sand),
            slot("green tank", "Green_Tank_F", 1, None, green),
            slot("green net", "Green_Net_F", 1, None, green),
        ];
        let mut document = Document::new(slots);
        (0..4).for_each(|slot| paint(&mut document, slot));
        let folder = std::env::temp_dir().join(format!("armalivery_colours_{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let variants = [
            variant("Dark_Box_F", &[(0, "sand cab"), (1, "dark box")]),
            variant("Sand_F", &[(0, "sand cab"), (1, "sand box")]),
            variant("Sand_Tank_F", &[(0, "sand cab"), (2, "sand tank")]),
        ];
        let colour = Some("Sand".into());
        let export = Export::plan(folder.clone(), Category::Truck, &document, &variants, 1, colour);
        let base = |class: &str, number: usize, size: [u32; 2]| -> Result<Vec<Pixel>> {
            assert_eq!((number, size), (1, [64; 2]));
            let colour = if class == "Dark_Box_F" { dark } else { sand };
            assert!(["Dark_Box_F", "Sand_Tank_F"].contains(&class), "{class}");
            Ok(vec![colour; 64 * 64])
        };
        export.run(&document, base).unwrap();
        for (name, under) in [
            ("dark_box_f_0_camo_co", sand),
            ("sand_f_1_camo_co", sand),
            ("dark_box_f_1_camo_co", dark),
            ("sand_tank_f_1_camo_co", sand),
        ] {
            let file = std::io::BufReader::new(fs::File::open(folder.join(format!("{name}.png"))).unwrap());
            let mut reader = png::Decoder::new(file).read_info().unwrap();
            let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
            reader.next_frame(&mut pixels).unwrap();
            let at = |x: usize, y: usize| &pixels[(y * 64 + x) * 4..][..4];
            assert_eq!((at(30, 30), at(63, 63)), ([255, 0, 0, 255].as_slice(), under.as_slice()), "{name}");
        }
        assert_eq!(export.files().len(), 9, "nothing green");
        let code = |number: usize| export.code_of(&export.codes[number]);
        assert!(
            code(0).contains("[0, \"textures\\dark_box_f_0_camo_co.paa\"]")
                && code(0).contains("[1, \"textures\\sand_f_1")
        );
        assert!(code(1).contains("[1, \"textures\\dark_box_f_1_camo_co.paa\"]"));
        assert!(code(2).contains("[1, \"textures\\sand_tank_f_1_camo_co.paa\"]"));
        let notes = export.notes();
        assert!(notes[0].contains("Sand") && notes[1].starts_with("1 painted texture is"), "{notes:?}");
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn exports_the_painted_slots_only() {
        let sizes = [[512, 256], [64, 64], [256, 256]];
        let slot = |name: &str, [width, height]: [u32; 2], alpha| {
            Slot::new(name.into(), [width, height], vec![[90, 90, 90, alpha]; (width * height) as usize]).unwrap()
        };
        let slots = vec![slot("Camo1", sizes[0], 255), slot("camo2", sizes[1], 255), slot("clan sign", sizes[2], 60)];
        let mut document = numbered(slots);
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

        let folder = std::env::temp_dir().join(format!("armalivery_export_{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let export = plan(&folder, Category::Helicopter, &document, "B_Heli_F");
        assert!(export.existing().is_empty());
        export.run(&document, no_other).unwrap();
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
        let snippet = |category| plan(&folder, category, &document, "Class_F").snippet();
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

    #[test]
    fn the_squad_logo_goes_by_its_name() {
        let slot = |name: &str, alpha| Slot::new(name.into(), [256; 2], vec![[0, 0, 0, alpha]; 256 * 256]).unwrap();
        let mut document = numbered(vec![slot("camo1", 255), slot(SQUAD_LOGO, 0)]);
        let mut stroke = Stroke::new(0, Brush { tip: Tip::Round { hardness: 1.0 }, opacity: 1.0 });
        let (centre, axes) = (Vec3::new(100.0, 100.0, 0.0), [Vec3::X, Vec3::Y]);
        let dab = Dab { centre, normal: Vec3::Z, axes, radius: 30.0, opacity: 1.0, triangles: vec![2, 3] };
        stroke.add(&mut document, &Surface::flat(&[[256; 2]; 2]), &[dab], Ink::Colour([255, 0, 0]));
        stroke.finish(&mut document);

        let folder = std::env::temp_dir().join(format!("armalivery_logo_{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let export = plan(&folder, Category::Helicopter, &document, "B_Heli_F");
        export.run(&document, no_other).unwrap();
        assert!(export.snippet().ends_with("\nthis setObjectTexture [\"clan\", \"textures\\b_heli_f_clan_ca.paa\"];"));
        assert_eq!(export.notes().len(), 1);
        let texture = fs::read(folder.join("b_heli_f_clan_ca.paa")).unwrap();
        let texture = Paa::parse(&texture).unwrap().decode(0).unwrap();
        let alpha = |x: usize, y: usize| texture.rgba[(y * 256 + x) * 4 + 3];
        assert_eq!((alpha(100, 100), alpha(200, 200)), (255, 0));
        fs::remove_dir_all(&folder).unwrap();
    }
}

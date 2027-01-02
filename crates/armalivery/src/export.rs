//! Writes the painted textures for use in the game: a `.paa` and a `.png` per slot, the materials with their maps, and the SQF that
//! applies them.
//!
//! The game finds a texture that an `.rvmat` names only by its whole path, and that is another one in multiplayer, where the mission is
//! unpacked into a folder that is called after its map. So a material with maps of its own has a file for each map, and the code takes
//! the right one.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use a3_formats::paa::{self, Image};
use anyhow::{Context, Result, bail, ensure};
use paint_core::{Document, Origin, Pixel, Slot, mips};
use serde::{Deserialize, Serialize};

use crate::catalogue::{Category, Subject};
use crate::materials::{self, Material, Materials, whole_path};
use crate::mesh::SQUAD_LOGO;
use crate::textures::has_transparency;
use crate::whole_file;

/// Where an export that is made outside a mission is to be in one, seen from the mission's folder. The code and the materials have
/// this path in them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SkinFolder(String);

impl Default for SkinFolder {
    fn default() -> Self {
        Self("textures".into())
    }
}

impl SkinFolder {
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim().replace('/', "\\");
        ensure!(!text.is_empty(), "Write a folder, such as textures");
        ensure!(
            !text.contains(':') && !text.starts_with('\\'),
            "Write it as seen from mission.sqm, without a drive or a \\ at the start"
        );
        let text = text.strip_suffix('\\').unwrap_or(&text);
        let is_allowed = |letter: &char| letter.is_ascii_alphanumeric() || "\\_-. ".contains(*letter);
        if let Some(letter) = text.chars().find(|letter| !is_allowed(letter)) {
            bail!(
                "It cannot have \u{201c}{letter}\u{201d} in it. Letters from A to Z, digits, spaces and _ - . are safe in the game"
            );
        }
        for part in text.split('\\') {
            ensure!(!part.is_empty(), "There are two \\ after each other");
            ensure!(part != "." && part != "..", "It has to be inside the mission, so without \u{201c}{part}\u{201d}");
            ensure!(
                part.trim() == part && !part.ends_with('.'),
                "\u{201c}{part}\u{201d} begins or ends with a space or a dot, which Windows does not keep"
            );
        }
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for SkinFolder {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        Self::parse(&text)
    }
}

impl From<SkinFolder> for String {
    fn from(folder: SkinFolder) -> Self {
        folder.0
    }
}

/// Whether the folder is in a mission, so that it is clear where its files will be.
pub fn is_in_mission(folder: &Path) -> bool {
    mission_of(folder).is_some()
}

fn mission_of(folder: &Path) -> Option<&Path> {
    folder.ancestors().find(|folder| folder.join("mission.sqm").is_file())
}

/// In the folder of an export: all that its materials need.
const MATERIALS_FOLDER: &str = "materials";
/// The maps that the game has, Enoch being Livonia (read from the `CfgWorlds` of the installed game). A material with maps needs a
/// file for each, as the mission's folder is called after it in multiplayer.
const WORLDS: [&str; 6] = ["VR", "Altis", "Stratis", "Tanoa", "Malden", "Enoch"];

/// How to use materials in a mission, in the wiki: `docs/wiki/Materials-in-a-mission.md`.
pub const GUIDE: &str = "https://github.com/Luminaex/ArmaLivery/wiki/Materials-in-a-mission";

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
    /// Whether any layer that is shown has a finish.
    pub has_finishes: bool,
    /// Whether [`Self::with_materials`] has to be called before the rest.
    pub needs_materials: bool,
    materials: Vec<MaterialFiles>,
    place: Place,
    /// Which slots cannot have all that they are to be made of, and why.
    pub problems: Vec<String>,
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

/// A material, which several variants can have.
struct MaterialFiles {
    slot: usize,
    material: Material,
    /// What the names of its files begin with.
    name: String,
}

/// Where the files are once they are in use.
struct Place {
    /// The folder, seen from the mission's; empty if it is that one.
    within: PathBuf,
    /// Whether it is in a mission already, and not to be copied into one.
    is_mission: bool,
    /// The game's names for the maps that it can be used on.
    worlds: Vec<String>,
}

impl Place {
    fn of(folder: &Path) -> Self {
        let mut worlds: Vec<_> = WORLDS.map(str::to_owned).into();
        let Some(mission) = mission_of(folder) else {
            return Self { within: SkinFolder::default().0.into(), is_mission: false, worlds };
        };
        let name = mission.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        // it can be on a map of a mod
        if let Some((_, world)) = name.rsplit_once('.')
            && !world.is_empty()
            && !worlds.iter().any(|known| known.eq_ignore_ascii_case(world))
        {
            worlds.push(world.to_owned());
        }
        let within = folder.strip_prefix(mission).expect("it is one of those above it").to_owned();
        Self { within, is_mission: true, worlds }
    }

    /// The path of a file in the folder, seen from the mission's.
    fn path(&self, file: &str) -> String {
        self.within.join(file).display().to_string()
    }

    /// The path that an `.rvmat` has to have for it in multiplayer.
    fn in_multiplayer(&self, world: &str, file: &str) -> String {
        format!("mpmissions\\__cur_mp.{world}\\{}", self.path(file))
    }

    fn named(&self) -> String {
        if self.within.as_os_str().is_empty() {
            "the folder of the mission".into()
        } else {
            format!("the folder {} next to mission.sqm", self.within.display())
        }
    }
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
    /// The number of a slot, and which of [`Export::materials`] it has.
    materials: Vec<(usize, usize)>,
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
        let needs_materials = has_materials(category, document);
        let others = (0..variants.len()).filter(|&number| number != open);
        for number in [open].into_iter().chain(others) {
            let Variant { class, name, places, bases: own } = &variants[number];
            let mut lines = Vec::new();
            for (slot, info) in slots.iter().enumerate().filter(|&(slot, _)| document.is_painted(slot)) {
                let Some(number) = number_of(slot, info, places, number == open) else { continue };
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
            if !lines.is_empty() || needs_materials {
                codes.push(Code { class: class.clone(), name: name.clone(), lines, materials: Vec::new() });
            }
        }
        textures.sort_by_key(|texture| texture.slot);
        let is_left_out = |slot: &usize| document.is_painted(*slot) && textures.iter().all(|other| other.slot != *slot);
        let left_out = (0..slots.len()).filter(is_left_out).count();
        let first = slots.first().and_then(|slot| find(&slot.origin.class)).unwrap_or(&variants[0]);
        let (name, has_finishes) = (first.class.to_lowercase(), has_finishes(document));
        Self {
            place: Place::of(&folder),
            folder,
            category,
            textures,
            codes,
            chosen: 0,
            colour,
            left_out,
            has_finishes,
            needs_materials,
            materials: Vec::new(),
            problems: Vec::new(),
            name,
        }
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
        Self {
            place: Place::of(&folder),
            folder,
            category,
            textures,
            codes,
            chosen: 0,
            colour: None,
            left_out,
            has_finishes,
            needs_materials: false,
            materials: Vec::new(),
            problems: Vec::new(),
            name,
        }
    }

    /// Says where it is to be in a mission, unless it is in one already.
    pub fn meant_for(mut self, folder: &SkinFolder) -> Self {
        if !self.place.is_mission {
            self.place.within = folder.as_str().into();
        }
        self
    }

    /// Adds what the slots are made of. `variants` and `open`: as for [`Self::plan`]. `own`: what the game has on a class.
    pub fn with_materials(
        mut self,
        document: &Document,
        variants: &[Variant],
        open: usize,
        own: impl Fn(&str) -> Result<Materials>,
    ) -> Result<Self> {
        let slots = document.slots();
        let changed: Vec<_> = (0..slots.len()).filter(|&slot| materials::is_changed(document, slot)).collect();
        // what each variant calls the slots that have a material
        let mut users: Vec<Vec<(&str, usize)>> = Vec::new();
        let mut problems: Vec<String> = Vec::new();
        for (number, variant) in variants.iter().enumerate() {
            let number_of =
                |&slot: &usize| Some((slot, number_of(slot, &slots[slot], &variant.places, number == open)?));
            let numbers: Vec<_> = changed.iter().filter_map(number_of).collect();
            if numbers.is_empty() {
                continue;
            }
            let own = own(&variant.class)?;
            let code = self.codes.iter_mut().find(|code| code.class == variant.class).expect("each variant has one");
            for (slot, number) in numbers {
                let (material, wrong) = match own.material(number, document, slot) {
                    Ok(found) => found,
                    Err(error) => (None, vec![format!("{error:#}")]),
                };
                problems.extend(wrong.iter().map(|problem| format!("{}: {problem}", slots[slot].name)));
                let Some(material) = material else { continue };
                let known = self.materials.iter().position(|other| other.slot == slot && other.material == material);
                let place = known.unwrap_or_else(|| {
                    self.materials.push(MaterialFiles { slot, material, name: String::new() });
                    users.push(Vec::new());
                    users.len() - 1
                });
                users[place].push((&variant.class, number));
                code.materials.push((number, place));
            }
        }
        for (files, users) in self.materials.iter_mut().zip(&users) {
            // as for the textures, so that the name does not depend on which variant is open
            let info = &slots[files.slot];
            let origin = (info.origin.class.as_str(), info.origin.number);
            let (class, number) = if users.contains(&origin) { origin } else { users[0] };
            files.name = format!("{}_{}", class.to_lowercase(), slot_start(number, info));
        }
        for &slot in &changed {
            if !variants
                .iter()
                .enumerate()
                .any(|(number, variant)| number_of(slot, &slots[slot], &variant.places, number == open).is_some())
            {
                problems.push(format!("{}: only other colours have it", slots[slot].name));
            }
        }
        for problem in problems {
            if !self.problems.contains(&problem) {
                self.problems.push(problem);
            }
        }
        self.codes.retain(|code| !code.lines.is_empty() || !code.materials.is_empty());
        self.needs_materials = false;
        Ok(self)
    }

    pub fn is_empty(&self) -> bool {
        self.textures.is_empty() && self.materials.is_empty()
    }

    /// Whether there is paint, but none of it is on this colour.
    pub fn is_elsewhere(&self) -> bool {
        self.is_empty() && self.left_out > 0
    }

    /// What [`Export::run`] writes, by name.
    pub fn files(&self) -> Vec<String> {
        let textures =
            self.textures.iter().flat_map(|Exported { name, .. }| [format!("{name}.paa"), format!("{name}.png")]);
        let materials = self.materials.iter().flat_map(|files| files.files(&self.place));
        let texts = [self.has_code().then(|| self.snippet_file()), self.has_materials().then(|| self.readme_file())];
        textures.chain(materials).chain(texts.into_iter().flatten()).collect()
    }

    /// Those of its files that are in the folder already.
    pub fn existing(&self) -> Vec<String> {
        self.files().into_iter().filter(|file| self.folder.join(file).exists()).collect()
    }

    fn has_code(&self) -> bool {
        !self.codes.is_empty()
    }

    pub fn has_materials(&self) -> bool {
        !self.materials.is_empty()
    }

    fn has_maps(&self) -> bool {
        self.materials.iter().any(MaterialFiles::has_maps)
    }

    fn readme_file(&self) -> String {
        format!("{}_readme.txt", self.name)
    }

    fn snippet_file(&self) -> String {
        let goes_in = if self.category.subject() == Subject::Vehicle { "init" } else { "initServer" };
        format!("{}_{goes_in}.txt", self.name)
    }

    /// Where the files and the snippet go.
    pub fn instructions(&self) -> String {
        let files = if self.has_materials() { "everything in this folder" } else { "the .paa files" };
        let first = if self.place.is_mission {
            "1. Leave the files where they are, in your mission.".to_owned()
        } else {
            format!("1. Copy {files} to {}.", self.place.named())
        };
        let rest = match self.category.subject() {
            Subject::Vehicle => "2. Paste this into the vehicle's init field:",
            Subject::Uniform | Subject::Backpack => {
                "2. Give the unit the variable name \"wearer\" in the editor.\n\
                 3. Put this in initServer.sqf, next to mission.sqm:"
            }
        };
        format!("{first}\n{rest}")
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
        if self.has_finishes && self.category.subject() != Subject::Vehicle {
            notes.push(
                "The finishes of your layers are not in this export: in the game only vehicles can have them.".into(),
            );
        }
        if self.has_code() && self.category.subject() == Subject::Vehicle {
            notes.push(format!(
                "If a server script makes the vehicle, use the second code in {} instead.",
                self.snippet_file()
            ));
        }
        notes.extend(self.material_notes());
        if !self.problems.is_empty() {
            notes.push(format!("Not everything is possible in the game: {}.", self.problems.join("; ")));
        }
        notes
    }

    /// The part of them that goes into the readme file too.
    fn material_notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.has_maps() {
            let worlds = self.place.worlds.iter().map(|world| match world.as_str() {
                "VR" => "Virtual Reality",
                "Enoch" => "Livonia",
                other => other,
            });
            let worlds = worlds.collect::<Vec<_>>().join(", ");
            if self.place.is_mission {
                notes.push(format!(
                    "The materials show in multiplayer on {worlds}, and in the editor's preview on this PC."
                ));
                notes.push(
                    "Before you share the mission, delete the files ending in _editor.rvmat. They hold the path of this folder, \
                     which can have your name in it."
                        .into(),
                );
            } else {
                notes.push(format!(
                    "The materials only show in multiplayer, on {worlds}. To test them from the editor, use Play in Multiplayer."
                ));
            }
        }
        if self.has_materials() {
            notes.push("Exported materials have not been tried in the game yet.".into());
        }
        notes
    }

    /// For whoever gets the files.
    fn readme(&self) -> String {
        let start = if self.place.is_mission {
            format!("1. Leave these files in {}.", self.place.named())
        } else {
            format!("1. Copy everything here, with the folder {MATERIALS_FOLDER}, to {}.", self.place.named())
        };
        let steps = format!(
            "{start}\n2. Open {}. Use the first code for a vehicle placed in the editor, or the second for one that a server \
             script makes.\n3. Pack the mission as a .pbo for the server. Players need nothing else.\n",
            self.snippet_file()
        );
        let guide = format!("\nFull guide: {GUIDE}\n");
        let lines = [steps].into_iter().chain(self.material_notes()).chain([guide]);
        lines.collect::<Vec<_>>().join("\n").replace('\n', "\r\n")
    }

    /// What the file with the code says: that of every variant.
    fn all_code(&self) -> String {
        let guide = if self.has_materials() { format!("Full guide: {GUIDE}\n\n") } else { String::new() };
        let code = match self.codes.as_slice() {
            [only] => self.both_codes(only),
            codes => {
                let part = |code: &Code| format!("{} ({}):\n\n{}\n", code.name, code.class, self.both_codes(code));
                codes.iter().map(part).collect::<Vec<_>>().join("\n\n")
            }
        };
        guide + &code
    }

    fn both_codes(&self, code: &Code) -> String {
        if self.category.subject() != Subject::Vehicle {
            return self.code_of(code);
        }
        let (init, server) = (self.code_of(code), self.server_code_of(code));
        format!(
            "===== For a vehicle placed in the editor: paste into its init field =====\n\n{init}\n\n\
             ===== For a vehicle made by a script on the server: put after the line that makes it =====\n\n{server}"
        )
    }

    /// The code for the chosen variant.
    pub fn snippet(&self) -> String {
        self.codes.get(self.chosen).map(|code| self.code_of(code)).unwrap_or_default()
    }

    /// Reaches every player from the server alone.
    fn server_code_of(&self, code: &Code) -> String {
        let mut lines = vec![format!(
            "// _vehicle is the {} that was just made. Run this once, on the server only, and again after a respawn.",
            code.class
        )];
        // the wiki says it of textures only
        if !code.materials.is_empty() {
            lines.push("// Not tried yet: whether players who join later see the materials.".into());
        }
        lines.push("_vehicle setVariable [\"BIS_enableRandomization\", false];".into());
        lines.extend(self.texture_lines(code, "_vehicle setObjectTextureGlobal"));
        lines.extend(self.material_lines(code, "_vehicle setObjectMaterialGlobal", SERVER_PICKS, SERVER_MISSES));
        lines.join("\n")
    }

    fn texture_lines(&self, code: &Code, call: &str) -> Vec<String> {
        let line = |(selector, name): &(String, String)| {
            format!("{call} [{selector}, \"{}\"];", self.place.path(&format!("{name}.paa")))
        };
        code.lines.iter().map(line).collect()
    }

    /// `picks`: the ending of the file for a material with maps. `misses`: what to do without that file.
    fn material_lines(&self, code: &Code, call: &str, picks: &str, misses: &str) -> Vec<String> {
        let (mut lines, mut with_maps) = (Vec::new(), Vec::new());
        for &(number, at) in &code.materials {
            let files = &self.materials[at];
            let path = self.place.path(&files.file(""));
            if files.has_maps() {
                with_maps.push(format!("    [{number}, \"{path}\"]"));
            } else {
                lines.push(format!("{call} [{number}, \"{path}.rvmat\"];"));
            }
        }
        if !with_maps.is_empty() {
            lines.push(format!(
                "{{\n    _x params [\"_slot\", \"_file\"];\n    private _path = format [\"%1_%2.rvmat\", _file, {picks}];\n    \
                 if (fileExists _path) then {{\n        {call} [_slot, _path];\n    }} else {{\n{misses}\n    }};\n}} forEach [\n{}\n];",
                with_maps.join(",\n")
            ));
        }
        lines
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
        // no line begins with a variable and none is a comment: an init field takes neither
        let needs = (!code.materials.is_empty()).then(|| {
            format!(
                "comment \"The .paa files and the folder {MATERIALS_FOLDER} have to be in {}\";",
                self.place.named()
            )
        });
        let mut lines: Vec<_> = needs.into_iter().chain([start]).collect();
        lines.extend(self.texture_lines(code, call));
        lines.extend(self.material_lines(code, "this setObjectMaterial", INIT_PICKS, INIT_MISSES));
        lines.join("\n")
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
        if self.has_materials() {
            let folder = self.folder.join(MATERIALS_FOLDER);
            fs::create_dir_all(&folder).with_context(|| format!("could not make {}", folder.display()))?;
            self.materials.iter().try_for_each(|files| files.write(&self.folder, &self.place, document))?;
            let readme = self.readme();
            whole_file::write(&self.folder.join(self.readme_file()), |file| Ok(file.write_all(readme.as_bytes())?))?;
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

/// An init field also runs in the editor's preview, where the mission is in another folder. Each player's game does it for itself.
const INIT_PICKS: &str = r#"["editor", toLower worldName] select ("__cur_mp" in toLower getMissionPath "")"#;
const INIT_MISSES: &str = r#"        _path spawn {
            waitUntil {time > 0};
            systemChat format ["ArmaLivery: a material is not shown here, as there is no %1", _this];
        };"#;
const SERVER_PICKS: &str = "toLower worldName";
const SERVER_MISSES: &str =
    r#"        diag_log format ["ArmaLivery: a material is not shown on this map, as there is no %1", _path];"#;

impl MaterialFiles {
    fn has_maps(&self) -> bool {
        !self.material.maps().is_empty()
    }

    /// Seen from the folder of the export.
    fn file(&self, ending: &str) -> String {
        format!("{MATERIALS_FOLDER}\\{}{ending}", self.name)
    }

    fn map(&self, ending: &str) -> String {
        self.file(&format!("_{ending}.paa"))
    }

    /// The `.rvmat` for a map of the game.
    fn on(&self, world: &str) -> String {
        self.file(&format!("_{}.rvmat", world.to_lowercase()))
    }

    fn files(&self, place: &Place) -> Vec<String> {
        let texts = if self.has_maps() {
            let editor = place.is_mission.then(|| self.file(EDITOR));
            editor.into_iter().chain(place.worlds.iter().map(|world| self.on(world))).collect()
        } else {
            vec![self.file(".rvmat")]
        };
        self.material.maps().into_iter().map(|ending| self.map(ending)).chain(texts).collect()
    }

    fn write(&self, folder: &Path, place: &Place, document: &Document) -> Result<()> {
        let write = |file: &str, content: &[u8]| whole_file::write(&folder.join(file), |to| Ok(to.write_all(content)?));
        let files =
            self.material.files(document, self.slot).with_context(|| format!("could not make {}", self.name))?;
        for map in &files.textures {
            write(&self.map(map.ending), &map.content)?;
        }
        if !self.has_maps() {
            return write(&self.file(".rvmat"), files.text(|_| unreachable!("it has no maps")).as_bytes());
        }
        if place.is_mission {
            whole_path(folder)?;
            let here = files.text(|ending| folder.join(self.map(ending)).display().to_string());
            write(&self.file(EDITOR), here.as_bytes())?;
        }
        for world in &place.worlds {
            let there = files.text(|ending| place.in_multiplayer(world, &self.map(ending)));
            write(&self.on(world), there.as_bytes())?;
        }
        Ok(())
    }
}

/// Ends the name of the `.rvmat` for the editor, which has whole paths of this PC.
const EDITOR: &str = "_editor.rvmat";

/// Whether anything of what is open needs a material in the game.
pub fn has_materials(category: Category, document: &Document) -> bool {
    category.subject() == Subject::Vehicle
        && (0..document.slots().len()).any(|slot| materials::is_changed(document, slot))
}

/// The number that a slot of the document has in a variant. The open one is what the document's own numbers are from.
fn number_of(slot: usize, info: &Slot, places: &[Option<usize>], is_open: bool) -> Option<usize> {
    if is_open { info.number } else { places.iter().position(|&at| at == Some(slot)) }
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
    // the ending tells tools (and people) whether the alpha channel means anything
    format!("{}_{}", slot_start(index, slot), if is_transparent { "ca" } else { "co" })
}

fn slot_start(index: usize, slot: &Slot) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' };
    let selection: String = slot.name.chars().map(plain).collect();
    if slot.name == SQUAD_LOGO { selection } else { format!("{index}_{selection}") }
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
    use std::path::Path;

    use a3_formats::paa::Paa;
    use glam::Vec3;
    use paint_core::{Brush, Dab, Finish, Ink, Slot, Stroke, Surface, Tip};

    use super::*;
    use crate::materials::Preset;
    use crate::materials::tests::{dull, made_of, with_a_spot};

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
        assert_eq!(export.notes().len(), 1, "where the code for the server is");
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

    /// For a class with two slots, of which the first has a spot of this finish, and another class that only has the first.
    fn with_materials(folder: &Path, document: &Document) -> Result<Export> {
        let variants = [variant("A_F", &[(0, "camo0"), (1, "camo1")]), variant("B_F", &[(0, "camo0")])];
        let plan = Export::plan(folder.to_owned(), Category::Helicopter, document, &variants, 0, None);
        assert!(plan.needs_materials);
        plan.with_materials(document, &variants, 0, |_| Ok(dull()))
    }

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("armalivery_{name}_{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    const START: &str = r"materials\a_f_0_camo0";

    fn files_of(endings: &[&str]) -> Vec<String> {
        let textures = ["a_f_0_camo0_co.paa", "a_f_0_camo0_co.png"].map(str::to_owned);
        let materials = endings.iter().map(|ending| format!("{START}_{ending}"));
        let texts = ["a_f_init.txt", "a_f_readme.txt"].map(str::to_owned);
        textures.into_iter().chain(materials).chain(texts).collect()
    }

    #[test]
    fn an_export_outside_a_mission_can_be_sent_as_it_is() {
        let folder = scratch("to_send");
        let (_, document) = with_a_spot(Some(Finish { relief: 1.0, ..Finish::CUSTOM }));
        let export = with_materials(&folder, &document).unwrap();
        let worlds = ["vr", "altis", "stratis", "tanoa", "malden", "enoch"].map(|world| format!("{world}.rvmat"));
        let endings: Vec<_> = ["smdi.paa", "nohq.paa"].into_iter().chain(worlds.iter().map(String::as_str)).collect();
        assert_eq!(export.files(), files_of(&endings), "both variants share them");
        export.run(&document, no_other).unwrap();
        assert_eq!(export.existing().len(), export.files().len());

        let read = |file: &str| fs::read_to_string(folder.join(file)).unwrap();
        for world in WORLDS {
            let text = read(&format!("{START}_{}.rvmat", world.to_lowercase()));
            for map in ["smdi", "nohq"] {
                let there = format!(r"mpmissions\__cur_mp.{world}\textures\{START}_{map}.paa");
                assert!(text.contains(&format!("texture = \"{there}\";")), "{text}");
            }
        }
        let here = folder.file_name().unwrap().to_str().unwrap();
        for file in export.files().iter().filter(|file| !file.ends_with(".paa") && !file.ends_with(".png")) {
            assert!(!read(file).contains(here), "{file} has the path of this PC");
        }

        let code = export.code_of(&export.codes[1]);
        assert!(
            code.starts_with("comment \"The .paa files and the folder materials have to be in the folder textures")
        );
        assert!(code.contains(r#"this setObjectTexture [0, "textures\a_f_0_camo0_co.paa"];"#), "{code}");
        assert!(code.ends_with(&format!("}} forEach [\n    [0, \"textures\\{START}\"]\n];")), "{code}");
        assert!(!code.contains("//"), "an init field takes no comments");
        let server = export.server_code_of(&export.codes[1]);
        assert!(server.contains(r#"_vehicle setObjectTextureGlobal [0, "textures\a_f_0_camo0_co.paa"];"#), "{server}");
        assert!(server.contains("_vehicle setObjectMaterialGlobal [_slot, _path];"), "{server}");
        assert!(!server.lines().any(|line| line.trim_start().starts_with("this ")), "{server}");
        let text = read("a_f_init.txt");
        assert!(text.contains(&code) && text.contains(&server));
        assert!(text.starts_with(&format!("Full guide: {GUIDE}")));
        let readme = read("a_f_readme.txt");
        assert!(readme.contains("1. Copy everything here") && readme.contains(GUIDE), "{readme}");
        assert!(readme.contains("Altis") && !readme.contains("_editor"), "{readme}");
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn skins_of_a_class_can_each_have_a_folder_in_the_mission() {
        let base = scratch("skins");
        let (_, document) = with_a_spot(Some(Finish { relief: 1.0, ..Finish::CUSTOM }));
        let [first, second] = ["van_skin1", "van_skin2"].map(|skin| {
            let folder = base.join(skin);
            fs::create_dir_all(&folder).unwrap();
            let within = SkinFolder::parse(&format!("Data/Textures/Vehicles/Police/{skin}/")).unwrap();
            let export = with_materials(&folder, &document).unwrap().meant_for(&within);
            export.run(&document, no_other).unwrap();
            let there = format!(r"Data\Textures\Vehicles\Police\{skin}");
            let read = |file: &str| fs::read_to_string(folder.join(file)).unwrap();
            for world in WORLDS {
                let text = read(&format!("{START}_{}.rvmat", world.to_lowercase()));
                let paths: Vec<_> = text.lines().filter(|line| line.contains("mpmissions")).collect();
                let start = format!(r#"texture = "mpmissions\__cur_mp.{world}\{there}\{START}_"#);
                assert!(paths.len() == 2 && paths.iter().all(|line| line.contains(&start)), "{text}");
            }
            let code = read("a_f_init.txt");
            assert!(code.contains(&format!(r#"this setObjectTexture [0, "{there}\a_f_0_camo0_co.paa"];"#)), "{code}");
            assert!(code.contains(&format!(r#"_vehicle setObjectTextureGlobal [0, "{there}\a_f_0_camo0_co.paa"];"#)));
            assert_eq!(code.matches(&format!(r#"[0, "{there}\{START}"]"#)).count(), 4, "both codes of both classes");
            for text in [&code, &read("a_f_readme.txt"), &export.instructions()] {
                assert!(text.contains(&format!("the folder {there} next to mission.sqm")), "{text}");
                assert!(!text.contains("\"textures"), "{text}");
            }
            code
        });
        assert_ne!(first, second);

        // in a mission it is where it is
        fs::write(base.join("mission.sqm"), "").unwrap();
        let export = with_materials(&base.join("van_skin1"), &document).unwrap().meant_for(&SkinFolder::default());
        assert!(export.snippet().contains(r#"[0, "van_skin1\a_f_0_camo0_co.paa"]"#));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_folder_in_the_mission_is_one_that_the_game_can_use() {
        for (text, folder) in [
            ("textures", "textures"),
            (r" Data\Textures\van_skin1\ ", r"Data\Textures\van_skin1"),
            ("My skins/v1.2-b", r"My skins\v1.2-b"),
        ] {
            assert_eq!(SkinFolder::parse(text).unwrap().as_str(), folder);
        }
        for text in [
            "",
            " ",
            "\\",
            r"C:\skins",
            "C:skins",
            r"\skins",
            "/skins",
            r"\\server\skins",
            "..",
            r"a\..\b",
            r"a\.\b",
            r"a\\b",
            r"a\\",
            r"a \b",
            r"a\ b",
            "a.",
            "caf\u{e9}",
            "a\"b",
            "a%1",
            "a*",
            "a'b",
            "a\nb",
        ] {
            assert!(SkinFolder::parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn an_export_into_a_mission_has_files_for_the_editor_too() {
        let base = scratch("maps");
        let mission = base.join("My.Mission.Takistan");
        let folder = mission.join("data").join("liveries");
        fs::create_dir_all(&folder).unwrap();
        fs::write(mission.join("mission.sqm"), "").unwrap();
        let (_, document) = with_a_spot(Some(Finish { relief: 1.0, ..Finish::CUSTOM }));
        let export = with_materials(&folder, &document).unwrap();
        export.run(&document, no_other).unwrap();
        assert_eq!(export.existing().len(), export.files().len());
        let read = |ending: &str| fs::read_to_string(folder.join(format!("{START}_{ending}.rvmat"))).unwrap();
        let here = folder.join(format!("{START}_smdi.paa"));
        assert!(read("editor").contains(&format!("texture = \"{}\";", here.display())));
        for (ending, world) in [("altis", "Altis"), ("takistan", "Takistan")] {
            let there = format!(r"mpmissions\__cur_mp.{world}\data\liveries\{START}_smdi.paa");
            assert!(read(ending).contains(&format!("texture = \"{there}\";")));
            assert!(!read(ending).contains(base.to_str().unwrap()), "nothing of this PC");
        }
        assert!(export.snippet().contains(&format!("[0, \"data\\liveries\\{START}\"]")));
        assert!(export.notes().iter().any(|note| note.contains("_editor.rvmat")));

        // the mission's own folder will do, and so will one that is not called after a map
        let plain = base.join("template");
        fs::create_dir_all(&plain).unwrap();
        fs::write(plain.join("mission.sqm"), "").unwrap();
        let export = with_materials(&plain, &document).unwrap();
        assert!(export.snippet().contains(r#"[0, "a_f_0_camo0_co.paa"]"#));
        assert_eq!(export.place.worlds, WORLDS);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_material_without_maps_is_one_file_and_needs_no_paint() {
        let folder = scratch("preset");
        let (_, mut document) = with_a_spot(None);
        document.set_visible(&[0], false);
        materials::choose(&mut document, "0", made_of(Preset::Chrome));
        let export = with_materials(&folder, &document).unwrap();
        assert!(!export.is_empty());
        assert_eq!(export.files(), [r"materials\a_f_0_camo0.rvmat", "a_f_init.txt", "a_f_readme.txt"]);
        export.run(&document, no_other).unwrap();
        assert!(fs::read_to_string(folder.join(format!("{START}.rvmat"))).unwrap().contains("fresnel(4.6,6.5)"));
        let line = format!("[0, \"textures\\{START}.rvmat\"];");
        assert!(export.snippet().ends_with(&format!("\nthis setObjectMaterial {line}")));
        assert!(
            export.server_code_of(&export.codes[0]).ends_with(&format!("\n_vehicle setObjectMaterialGlobal {line}"))
        );
        assert_eq!(export.codes.len(), 2);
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
        assert_eq!(export.notes().len(), 2);
        let texture = fs::read(folder.join("b_heli_f_clan_ca.paa")).unwrap();
        let texture = Paa::parse(&texture).unwrap().decode(0).unwrap();
        let alpha = |x: usize, y: usize| texture.rgba[(y * 256 + x) * 4 + 3];
        assert_eq!((alpha(100, 100), alpha(200, 200)), (255, 0));
        fs::remove_dir_all(&folder).unwrap();
    }
}

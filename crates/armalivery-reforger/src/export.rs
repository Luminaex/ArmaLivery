//! Writes a mod for the painted vehicle: a folder that Arma Reforger Tools opens as a project.
//!
//! Nothing of the game is copied. The mod's materials and prefabs continue the game's and change a few lines, and the
//! textures are what was painted over what the program made of the game's materials.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use enfusion_formats::edds;
use enfusion_formats::pak::GameFiles;
use enfusion_formats::text::{self, Block, material, parse, with_parents};
use enfusion_formats::xob::Model;
use paint_core::{Document, Pixel, mips};
use paint_ui::local_files;

use crate::catalogue::{self, EDITABLE, short};
use crate::identity::Identity;
use crate::material::{self, Kind, Look};
use crate::object::{self, MAX_DEPTH, components};

pub const PROJECT_FILE: &str = "addon.gproj";
/// For which the settings of a file are written, the first one as what the others continue.
const PLATFORMS: [&str; 6] = ["PC", "XBOX_ONE", "XBOX_SERIES", "PS4", "PS5", "HEADLESS"];
/// The Game Master's mode in which things are placed.
const EDITOR_MODE: &str = "Prefabs/Editor/Modes/EditorModeEdit.et";
/// The part of a project's settings that lists its texts. Every addon has it under the number that the game's has.
const TEXT_SETTINGS: &str = "WidgetManagerSettings WidgetManagerSettings \"{AC4BE58770485E02}\"";
/// A small flat world with light, which the test world continues.
const EMPTY_WORLD: &str = "worlds/MP/MpTest/MpTest_Basic.ent";
/// A free place in it.
const PLACE: [f32; 3] = [120.0, 1.0, 165.0];
/// Metres between the painted vehicle and the game's own.
const GAP: f32 = 2.0;

/// What is exported, apart from the paint.
pub struct Subject {
    /// The vehicle's prefab.
    pub prefab: String,
    /// In metres.
    pub width: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Exported {
    pub folder: PathBuf,
    /// The mod's short name, which starts the game with it.
    pub id: String,
    /// Within the folder.
    pub files: Vec<String>,
}

/// What is in the folder that a mod would go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Free,
    /// An earlier export of the same mod, which is written over.
    Ours,
    Taken,
}

pub fn place(folder: &Path, identity: &Identity) -> Result<Place> {
    let is_free = match fs::read_dir(folder) {
        Ok(mut files) => files.next().is_none(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => return Err(error).with_context(|| format!("could not read {}", folder.display())),
    };
    if is_free {
        return Ok(Place::Free);
    }
    // whatever cannot be read there is not ours
    let project = fs::read_to_string(folder.join(PROJECT_FILE)).ok().and_then(|text| parse(&text).ok());
    let guid = identity.guid(PROJECT_FILE)?;
    let is_ours = project.is_some_and(|project| project.value("GUID") == Some(&guid));
    Ok(if is_ours { Place::Ours } else { Place::Taken })
}

/// `addons`: the folder in which the mod gets one of its own.
pub fn run(
    files: &GameFiles,
    subject: &Subject,
    document: &Document,
    identity: &Identity,
    addons: &Path,
) -> Result<Exported> {
    let id = identity.id()?;
    let folder = addons.join(&id);
    ensure!(place(&folder, identity)? != Place::Taken, "{} is something else already", folder.display());
    let written = Mod::new(files, identity, id.clone())?.make(subject, document)?;
    for (path, content) in &written {
        local_files::write(&folder.join(path), content)?;
    }
    Ok(Exported { folder, id, files: written.into_iter().map(|(path, _)| path).collect() })
}

struct Mod<'a> {
    files: &'a GameFiles,
    identity: &'a Identity,
    id: String,
    /// In the order in which they are written: Workbench makes a texture again that is older than its picture.
    written: Vec<(String, Vec<u8>)>,
    /// In lower case, as Windows does not tell them apart.
    names: HashSet<String>,
    /// Of the game, that something in the mod refers to.
    addons: BTreeSet<usize>,
    /// The game's materials by path in lower case, with what takes their place.
    painted: HashMap<String, String>,
    /// Those of them that were found on the vehicle.
    used: HashSet<String>,
    /// The game's prefabs that were looked at, with what takes their place if something on them was painted.
    prefabs: HashMap<String, Option<String>>,
    /// The mod's texts by language.
    texts: Vec<(String, String)>,
}

impl<'a> Mod<'a> {
    fn new(files: &'a GameFiles, identity: &'a Identity, id: String) -> Result<Self> {
        Ok(Self {
            files,
            identity,
            id,
            written: Vec::new(),
            names: HashSet::new(),
            addons: BTreeSet::from([1]), // the game itself
            painted: HashMap::new(),
            used: HashSet::new(),
            prefabs: HashMap::new(),
            texts: Vec::new(),
        })
    }

    fn make(mut self, subject: &Subject, document: &Document) -> Result<Vec<(String, Vec<u8>)>> {
        for (number, slot) in document.slots().iter().enumerate() {
            let material = &slot.origin.key;
            // also for what is not painted yet, so that no file gets another name once it is
            let paths = ["_BCR.edds", ".emat"].map(|ending| self.path("Assets", material, ending));
            if document.is_painted(number) {
                let look =
                    material::look(self.files, material)?.with_context(|| format!("{material} has no colour"))?;
                let texture = self.texture(&paths[0], material, document.flatten(number), slot.size(), &look)?;
                let own = self.material(&paths[1], material, &look, &texture)?;
                self.painted.insert(material.to_lowercase(), own);
            }
        }
        ensure!(!self.painted.is_empty(), "nothing is painted yet");
        let vehicle = self.prefab(&subject.prefab, 0)?.context("nothing of the paint is on the vehicle")?;
        let unused = self.painted.keys().find(|material| !self.used.contains(*material));
        ensure!(unused.is_none(), "{} was not found on the vehicle", unused.map_or("", String::as_str));
        self.offer_in_game_master(&vehicle)?;
        self.world(subject, &vehicle)?;
        self.project()?;
        Ok(self.written)
    }

    /// A file of the game as others name it.
    fn game(&mut self, path: &str) -> Result<String> {
        let found = self.files.database().find(path)?;
        self.addons.insert(found.addon);
        Ok(found.name)
    }

    fn guid(&self, what: &str) -> Result<String> {
        self.identity.guid(what)
    }

    /// A path in the mod's own folder in one of the usual ones, which no other file has. `of`: the game's file that it is for.
    fn path(&mut self, folder: &str, of: &str, ending: &str) -> String {
        let id = &self.id;
        let numbers = (1..).map(|number| if number == 1 { String::new() } else { format!("_{number}") });
        let mut paths = numbers.map(|number| format!("{folder}/{id}/{id}_{}{number}{ending}", short(of)));
        paths.find(|path| self.names.insert(path.to_lowercase())).expect("numbers do not end")
    }

    /// Adds a file and what makes it known to the game. Returns how others name it.
    fn add(&mut self, path: &str, kind: &str, text: String) -> Result<String> {
        let resource = format!("{{{}}}{path}", self.guid(path)?);
        self.add_known(path, kind, &resource, text);
        Ok(resource)
    }

    fn add_known(&mut self, path: &str, kind: &str, resource: &str, text: String) {
        self.written.push((path.to_owned(), text.into_bytes()));
        let parents = PLATFORMS.map(|platform| if platform == "PC" { "" } else { " : PC" }.to_owned());
        self.written.push((format!("{path}.meta"), settings(resource, kind, &parents).into_bytes()));
    }

    /// The picture, and what the game makes of it. Returns how materials name it.
    fn texture(&mut self, path: &str, of: &str, mut pixels: Vec<Pixel>, size: [u32; 2], look: &Look) -> Result<String> {
        let image = &look.image;
        let roughness = if image.size == [1, 1] { &vec![image.roughness[0]; pixels.len()] } else { &image.roughness };
        ensure!(roughness.len() == pixels.len(), "{of} is {:?} pixels large, its paint {size:?}", image.size);
        pixels.iter_mut().for_each(|pixel| pixel[3] = 255);
        let levels = levels(pixels, roughness.clone(), size);

        let resource = format!("{{{}}}{path}", self.guid(path)?);
        let mut parents = PLATFORMS.map(str::to_owned);
        for platform in &mut parents {
            let settings = self.game(&format!("Configs/System/ResourceTypes/{platform}/TextureColorMap.conf"))?;
            *platform = format!(" : \"{settings}\"");
        }
        self.written.push((path.replace(".edds", ".png"), png(&levels[0])?));
        self.written.push((format!("{path}.meta"), settings(&resource, "PNGResourceClass", &parents).into_bytes()));
        self.written.push((path.to_owned(), edds::write(&levels)?));
        Ok(resource)
    }

    /// Continues the game's material with the paint for a colour, on the UV set that was painted on. Normal map, dirt and
    /// mud stay.
    fn material(&mut self, path: &str, of: &str, look: &Look, texture: &str) -> Result<String> {
        let block = material(self.files, of)?;
        let head = format!("{} : \"{}\"", block.kind, self.game(of)?);
        let mut lines = Vec::new();
        // the paint has it already
        if block.kind != "MatPBRMulti" || block.values_of("Color").is_some() {
            lines.push("Color 1 1 1 1".to_owned());
        }
        match (block.kind.as_str(), look.kind) {
            ("MatPBRBasic", Kind::Plain) => lines.push(format!("BCRMap \"{texture}\"")),
            ("MatPBRMulti", Kind::Plain) => {
                lines.extend(["Color_1 1 1 1 1".to_owned(), format!("BCR_1 \"{texture}\"")]);
            }
            // the first layer carries the paint, and the others with what lies over them are off
            ("MatPBRMulti", Kind::Layered) => {
                lines.extend([
                    "GlobalMCRMap ".to_owned(),
                    format!("UVSrcDetail \"UV set {}\"", look.uv_set + 1),
                    "Enabled_4 0".to_owned(),
                    "Enabled_3 0".to_owned(),
                    "Enabled_2 0".to_owned(),
                    "Color_1 1 1 1 1".to_owned(),
                    format!("BCR_1 \"{texture}\""),
                    "NMO_1 ".to_owned(),
                ]);
                let before = block.block("UVTransform_1");
                let guid = match before.map(|place| place.guid.as_str()).filter(|guid| !guid.is_empty()) {
                    Some(guid) => guid.to_owned(),
                    None => format!("{{{}}}", self.guid(&format!("{path} UVTransform_1"))?),
                };
                let values = [
                    ("TilingU", look.scale.x, 1.0),
                    ("TilingV", look.scale.y, 1.0),
                    ("OffsetU", look.offset.x, 0.0),
                    ("OffsetV", look.offset.y, 0.0),
                    ("Rotation", 0.0, 0.0),
                ];
                let is_needed = |(key, value, usual): &(&str, f32, f32)| {
                    value != usual || before.is_some_and(|place| place.values_of(key).is_some())
                };
                let values = values.iter().filter(|value| is_needed(value));
                let values: Vec<_> = values.map(|(key, value, _)| format!("{key} {value}")).collect();
                lines.push(nested(&format!("UVTransform_1 MatUVTransform \"{guid}\""), &values));
                lines.extend(["DetNormal_1 0", "Roughness_1 1", "Metalness_1 0"].map(str::to_owned));
            }
            (kind, _) => bail!("paint on {of} cannot be exported: it is a {kind}"),
        }
        self.add(path, "EMATResourceClass", nested(&head, &lines))
    }

    /// Continues a prefab with the painted materials on its model and on what hangs in its slots. `None`: nothing of it is
    /// painted.
    fn prefab(&mut self, path: &str, depth: usize) -> Result<Option<String>> {
        ensure!(depth < MAX_DEPTH, "{path} is in itself");
        if let Some(known) = self.prefabs.get(&path.to_lowercase()) {
            return Ok(known.clone());
        }
        let chain = with_parents(self.files, path)?;
        let own = self.path("Prefabs", path, ".et");
        let mut parts = Vec::new();

        let meshes: Vec<_> = components(&chain, "MeshObject").collect();
        if let Some((mesh, model)) = meshes.iter().find_map(|mesh| Some((mesh, mesh.resource("Object")?))) {
            let model = Model::read(&self.files.read(model)?).with_context(|| format!("could not read {model}"))?;
            let materials = self.assignments(&own, &model, &meshes)?;
            if !materials.is_empty() {
                parts.push(nested(&head(mesh)?, &[nested("Materials", &materials)]));
            }
        }

        let mut slots = Vec::new();
        for slot in object::slots(&chain)?.iter().filter(|slot| slot.is_filled()) {
            if let Some(part) = self.prefab(&slot.prefab, depth + 1)? {
                slots.push(nested(&format!("{} {}", slot.kind, word(&slot.name)), &[format!("Prefab \"{part}\"")]));
            }
        }
        if !slots.is_empty() {
            let manager = components(&chain, "SlotManagerComponent").next().context("slots without a manager")?;
            parts.push(nested(&head(manager)?, &[nested("Slots", &slots)]));
        }

        let resource = if parts.is_empty() {
            None
        } else {
            if depth == 0 {
                parts.push(self.name_for_menus(&chain, path)?);
            }
            let kind = &chain[0].kind;
            let number = chain.iter().find_map(|prefab| prefab.value("ID"));
            let number = number.with_context(|| format!("{path} has no ID"))?;
            let head = format!("{kind} : \"{}\"", self.game(path)?);
            let text = nested(&head, &[format!("ID \"{number}\""), nested("components", &parts)]);
            Some(self.add(&own, "EntityTemplateResourceClass", text)?)
        };
        self.prefabs.insert(path.to_lowercase(), resource.clone());
        Ok(resource)
    }

    /// The lines that put painted materials in the place of a model's. `meshes`: the prefab's component and those it
    /// continues, itself first.
    fn assignments(&mut self, prefab: &str, model: &Model, meshes: &[&Block]) -> Result<Vec<String>> {
        let assigned = object::assigned_materials(meshes);
        let before = meshes.iter().filter_map(|mesh| mesh.block("Materials")).flat_map(|materials| &materials.blocks);
        let before: Vec<_> = before.collect();
        let mut lines = Vec::new();
        for source in &model.materials {
            let is_this = |name: &str| name.eq_ignore_ascii_case(&source.name);
            let shown = assigned.iter().find(|(name, _)| is_this(name));
            let shown = shown.map_or(self.files.database().path_of(&source.resource), |(_, path)| path);
            let Some(painted) = self.painted.get(&shown.to_lowercase()).cloned() else { continue };
            self.used.insert(shown.to_lowercase());
            // Lines for the same material that are there already are changed. Beside a new one they would still count.
            let mut guids: Vec<_> = before
                .iter()
                .filter(|block| block.value("SourceMaterial").is_some_and(is_this))
                .map(|block| block.guid.clone())
                .collect();
            guids.sort();
            guids.dedup();
            if guids.is_empty() {
                guids.push(format!("{{{}}}", self.guid(&format!("{prefab} {}", source.name))?));
            }
            let values = [format!("SourceMaterial \"{}\"", source.name), format!("AssignedMaterial \"{painted}\"")];
            lines.extend(guids.iter().map(|guid| nested(&format!("MaterialAssignClass \"{guid}\""), &values)));
        }
        Ok(lines)
    }

    /// Calls the vehicle by the game's name for it and the mod's, so that it is found beside the original.
    ///
    /// The name has to be one of the mod's texts: the Game Master's search only looks through those, and never finds a
    /// name that stands in the prefab itself.
    fn name_for_menus(&mut self, chain: &[Block], path: &str) -> Result<String> {
        let component = components(chain, EDITABLE).next().context("the Game Master cannot place it")?;
        let mut infos = components(chain, EDITABLE).filter_map(|block| block.block("m_UIInfo"));
        let info = infos.next().context("the vehicle has no name for menus")?;
        let key = format!("{}-Vehicle_Name", self.id);
        for language in catalogue::languages(self.files) {
            let original = catalogue::name(chain, &catalogue::texts(self.files, &language)?, path);
            let text = texts(&key, &format!("{original} {}", self.identity.name.trim()));
            let table = self.add(&format!("Language/{}.{language}.conf", self.id), "CONFResourceClass", text)?;
            self.texts.push((language, table));
        }
        let name = format!("Name \"#{key}\"");
        let info = nested(&format!("m_UIInfo {} \"{}\"", info.name, info.guid), &[name]);
        Ok(nested(&head(component)?, &[info]))
    }

    /// Lists the vehicle, and adds the list to the Game Master's.
    fn offer_in_game_master(&mut self, vehicle: &str) -> Result<()> {
        let list = format!("Configs/{0}/{0}_PlaceableEntities.conf", self.id);
        let lines = [format!("m_sAddon \"{}\"", self.id), nested("m_Prefabs", &[format!("\"{vehicle}\"")])];
        let list = self.add(&list, "CONFResourceClass", nested("SCR_PlaceableEntitiesRegistry", &lines))?;

        // A file with the path and number of the game's changes only what it names, and other mods can do the same.
        let mode = text::read(self.files, EDITOR_MODE)?;
        let read = || Some((mode.value("ID")?, mode.block("components")?.block("SCR_PlacingEditorComponent")?));
        let (number, placing) = read().with_context(|| format!("{EDITOR_MODE} is not as expected"))?;
        let entry = self.guid(&format!("{EDITOR_MODE} m_Registries"))?;
        let entry = nested(&format!("SCR_PlaceableEntitiesRegistry \"{{{entry}}}\" : \"{list}\""), &[]);
        let placing = nested(&head(placing)?, &[nested("m_Registries", &[entry])]);
        let start = format!("{} : \"{}\"", mode.kind, self.game(&mode.parent)?);
        let text = nested(&start, &[format!("ID \"{number}\""), nested("components", &[placing])]);
        let resource = self.game(EDITOR_MODE)?;
        self.add_known(EDITOR_MODE, "EntityTemplateResourceClass", &resource, text);
        Ok(())
    }

    /// The vehicle beside the game's, to be compared in Workbench.
    fn world(&mut self, subject: &Subject, vehicle: &str) -> Result<()> {
        let world = format!("Worlds/{0}/{0}", self.id);
        let parent = format!("Parent \"{}\"", self.game(EMPTY_WORLD)?);
        self.add(&format!("{world}.ent"), "ENTResourceClass", nested("SubScene", &[parent]))?;
        let kind = text::read(self.files, &subject.prefab)?.kind;
        let original = self.game(&subject.prefab)?;
        let [x, y, z] = PLACE;
        let vehicles = [("Painted", vehicle, x), ("Original", &original, x + (subject.width + GAP).ceil())];
        let vehicles = vehicles.map(|(name, prefab, x)| {
            nested(&format!("{kind} {name} : \"{prefab}\""), &[format!("coords {x} {y} {z}")])
        });
        self.written.push((format!("{world}_Layers/default.layer"), vehicles.join("\n").into_bytes()));
        Ok(())
    }

    fn project(&mut self) -> Result<()> {
        // `core` is what the game needs itself
        let needed = self.addons.iter().filter(|&&addon| addon > 0).map(|&addon| self.files.addon_guid(addon));
        let needed = needed.map(|guid| Ok(format!("\"{}\"", guid?))).collect::<Result<Vec<_>>>()?;
        let mut lines = vec![
            format!("ID \"{}\"", self.id),
            format!("GUID \"{}\"", self.guid(PROJECT_FILE)?),
            format!("TITLE \"{}\"", self.identity.name.trim()),
            nested("Dependencies", &needed),
        ];
        if !self.texts.is_empty() {
            let mut languages = Vec::new();
            for (language, table) in &self.texts {
                let guid = self.guid(&format!("{PROJECT_FILE} {language}"))?;
                let values = [format!("Code \"{language}\""), format!("StringTableRuntime \"{table}\"")];
                languages.push(nested(&format!("LanguageDefinition \"{{{guid}}}\""), &values));
            }
            let guid = self.guid(&format!("{PROJECT_FILE} StringTables"))?;
            let table = nested(&format!("StringTableDefinition \"{{{guid}}}\""), &[nested("Languages", &languages)]);
            let settings = nested(TEXT_SETTINGS, &[nested("StringTables", &[table])]);
            let platforms = PLATFORMS.map(|platform| match platform {
                "PC" => nested("GameProjectConfig PC", std::slice::from_ref(&settings)),
                other => nested(&format!("GameProjectConfig {other} : PC"), &[]),
            });
            lines.push(nested("Configurations", &platforms));
        }
        self.written.push((PROJECT_FILE.to_owned(), nested("GameProject", &lines).into_bytes()));
        Ok(())
    }
}

/// `head { ... }`, with each line and block in it further in, as the game's files have it.
fn nested(head: &str, inner: &[String]) -> String {
    let lines: String = inner.iter().flat_map(|inner| inner.split('\n')).map(|line| format!(" {line}\n")).collect();
    format!("{head} {{\n{lines}}}")
}

/// The start of a component's block, by which it is known in prefabs that continue it.
fn head(component: &Block) -> Result<String> {
    ensure!(!component.guid.is_empty(), "a {} has no number", component.kind);
    Ok(format!("{} \"{}\"", component.kind, component.guid))
}

/// A file with one text of a language.
fn texts(key: &str, text: &str) -> String {
    let list = |name, value| nested(name, &[format!("\"{value}\"")]);
    nested("StringTableRuntime", &[list("Ids", key), list("Texts", text)])
}

/// A name in quotes where it needs them.
fn word(name: &str) -> String {
    let is_plain = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if is_plain { name.to_owned() } else { format!("\"{name}\"") }
}

/// The file beside each file, which has its number.
fn settings(resource: &str, kind: &str, parents: &[String; 6]) -> String {
    let platforms = PLATFORMS.iter().zip(parents);
    let platforms: Vec<_> = platforms.map(|(name, parent)| nested(&format!("{kind} {name}{parent}"), &[])).collect();
    nested("MetaFileClass", &[format!("Name \"{resource}\""), nested("Configurations", &platforms)])
}

/// The image and all its smaller versions, with the roughness as alpha.
fn levels(pixels: Vec<Pixel>, mut roughness: Vec<u8>, size: [u32; 2]) -> Vec<edds::Image> {
    let mut out = Vec::new();
    for (mut rgba, [width, height]) in mips::chain(pixels, size) {
        if let Some(edds::Image { width: before, height: rows, .. }) = out.last() {
            roughness = halved(&roughness, [*before, *rows]);
        }
        rgba.iter_mut().zip(&roughness).for_each(|(pixel, &roughness)| pixel[3] = roughness);
        out.push(edds::Image { width, height, rgba });
    }
    out
}

/// Numbers on half as wide and high an image, but at least 1.
fn halved(values: &[u8], size: [u32; 2]) -> Vec<u8> {
    let [width, height] = size.map(|side| side as usize);
    let (across, down) = (2.min(width), 2.min(height));
    let mut sums = vec![0u16; values.len() / (across * down)];
    for (y, row) in values.chunks_exact(width).enumerate() {
        let sums = &mut sums[y / down * (width / across)..];
        row.iter().enumerate().for_each(|(x, &value)| sums[x / across] += u16::from(value));
    }
    let count = (across * down) as u16;
    sums.into_iter().map(|sum| ((sum + count / 2) / count) as u8).collect()
}

fn png(image: &edds::Image) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header()?.write_image_data(image.rgba.as_flattened())?;
    Ok(out)
}

#[cfg(test)]
pub mod tests {
    use enfusion_formats::text::string_table;

    use super::*;

    /// Exports a vehicle as if all of it was painted, but without the textures, and reads it back: no part may still have
    /// a material of the game that can be painted. Returns the number of prefabs.
    pub fn check_prefabs(files: &GameFiles, prefab: &str, folder: &Path) -> Result<usize> {
        let identity = Identity::new("Check".into());
        let mut made = Mod::new(files, &identity, identity.id()?)?;
        let parts = object::load(files, prefab)?;
        let mut wanted: Vec<_> = parts.iter().map(|part| part.material.clone()).collect();
        wanted.sort();
        wanted.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        for material in &wanted {
            let path = made.path("Assets", material, ".emat");
            let look = material::look(files, material);
            if let Some(look) = look?
                && look.is_paintable()
            {
                let own = made.material(&path, material, &look, "{1}Assets/Check.edds")?;
                made.painted.insert(material.to_lowercase(), own);
            }
        }
        let vehicle = made.prefab(prefab, 0)?.context("nothing of it was painted")?;
        ensure!(made.used.len() == made.painted.len(), "a material was not found again");
        made.offer_in_game_master(&vehicle)?;
        made.world(&Subject { prefab: prefab.into(), width: 2.0 }, &vehicle)?;
        made.project()?;
        let count = made.written.iter().filter(|(path, _)| path.starts_with("Prefabs/Check/") && path.ends_with(".et"));
        let count = count.count();
        let mut guids: Vec<_> = made.written.iter().filter(|(path, _)| path.ends_with(".meta")).collect();
        for (path, content) in &made.written {
            local_files::write(&folder.join(path), content)?;
            if !path.ends_with(".layer") {
                parse(std::str::from_utf8(content)?).with_context(|| format!("{path} cannot be read"))?;
            }
        }
        guids.sort_by_key(|(_, content)| content.clone());
        ensure!(guids.windows(2).all(|pair| pair[0].1 != pair[1].1), "two files have the same number");

        check_name(files, prefab, &made)?;

        let mut together = GameFiles::open(&crate::steam::find_game()?)?;
        together.add_folder(folder)?;
        let after = object::load(&together, enfusion_formats::text::without_guid(&vehicle))?;
        ensure!(after.len() == parts.len(), "it has {} parts instead of {}", after.len(), parts.len());
        for (part, before) in after.iter().zip(&parts) {
            let expected = made.painted.get(&before.material.to_lowercase());
            let expected = expected.map_or(before.material.as_str(), |own| enfusion_formats::text::without_guid(own));
            ensure!(part.material == expected, "{} is {} instead of {expected}", part.slot, part.material);
        }
        Ok(count)
    }

    /// Looks the vehicle's name up as the Game Master's search does: only in the texts that the project lists.
    fn check_name(files: &GameFiles, prefab: &str, made: &Mod) -> Result<()> {
        let read = |path: &str| {
            let file = made.written.iter().find(|(name, _)| name == path).with_context(|| format!("no {path}"))?;
            Ok::<_, anyhow::Error>(std::str::from_utf8(&file.1)?)
        };
        let chain = with_parents(files, prefab)?;
        let vehicle = parse(read(&format!("Prefabs/Check/Check_{}.et", short(prefab)))?)?;
        let info = vehicle.block("components").and_then(|all| all.block(EDITABLE));
        let info = info.and_then(|editable| editable.block("m_UIInfo"));
        let name = info.and_then(|info| info.value("Name")).context("it has no name")?;
        let key = name.strip_prefix('#').with_context(|| format!("{name} is not one of the texts"))?;
        let project = parse(read(PROJECT_FILE)?)?;
        let kinds = ["Configurations", "GameProjectConfig", "WidgetManagerSettings", "StringTables"];
        let kinds = kinds.into_iter().chain(["StringTableDefinition", "Languages"]);
        let languages = kinds.into_iter().try_fold(&project, |block, kind| block.block(kind));
        let tables = &languages.context("the project lists no texts")?.blocks;
        ensure!(tables.len() == catalogue::languages(files).len() && tables.len() > 10, "{} languages", tables.len());
        for table in tables {
            let language = table.value("Code").context("a language without a code")?;
            let texts = string_table(read(table.resource("StringTableRuntime").context("no texts")?)?)?;
            let expected = catalogue::name(&chain, &catalogue::texts(files, language)?, prefab) + " Check";
            ensure!(texts.get(key) == Some(&expected), "it is called {:?}, not {expected}", texts.get(key));
        }
        Ok(())
    }

    #[test]
    fn a_text_is_read_back_by_its_key() {
        let table = string_table(&texts("Mod-Vehicle_Name", "УАЗ-469 Mod")).unwrap();
        assert_eq!(table["Mod-Vehicle_Name"], "УАЗ-469 Mod");
    }

    #[test]
    fn blocks_are_written_as_they_are_read() {
        let inner = [nested("components", &[nested("MeshObject \"{AB}\"", &["Mass 2".into()])])];
        let text = nested("Vehicle : \"{1}a.et\"", &inner);
        assert_eq!(text, "Vehicle : \"{1}a.et\" {\n components {\n  MeshObject \"{AB}\" {\n   Mass 2\n  }\n }\n}");
        let block = parse(&text).unwrap();
        let mesh = &block.block("components").unwrap().blocks[0];
        assert_eq!((head(mesh).unwrap().as_str(), mesh.value("Mass")), ("MeshObject \"{AB}\"", Some("2")));
        assert_eq!((word("Door_L01"), word("Door 1")), ("Door_L01".into(), "\"Door 1\"".into()));
    }

    #[test]
    fn roughness_does_not_change_the_colours_of_smaller_versions() {
        let (white, black) = ([255; 4], [0, 0, 0, 255]);
        let levels = levels(vec![white, black, white, black], vec![0, 255, 0, 255], [2, 2]);
        assert_eq!((levels.len(), levels[0].rgba[0]), (2, [255, 255, 255, 0]));
        assert_eq!(levels[1].rgba, [[188, 188, 188, 128]], "half the light, half the roughness");
        assert_eq!(halved(&[10, 20, 30, 40], [4, 1]), [15, 35]);
        assert_eq!(halved(&[10, 20], [1, 2]), [15]);
    }

    #[test]
    fn a_folder_with_something_else_in_it_is_left_alone() {
        let folder = std::env::temp_dir().join(format!("armalivery-reforger-place-{}", std::process::id()));
        let identity = Identity::new("Test".into());
        assert_eq!(place(&folder, &identity).unwrap(), Place::Free);
        fs::create_dir_all(&folder).unwrap();
        assert_eq!(place(&folder, &identity).unwrap(), Place::Free);
        let project = |guid: &str| nested("GameProject", &[format!("GUID \"{guid}\"")]);
        fs::write(folder.join(PROJECT_FILE), project(&identity.guid(PROJECT_FILE).unwrap())).unwrap();
        assert_eq!(place(&folder, &identity).unwrap(), Place::Ours);
        fs::write(folder.join(PROJECT_FILE), project("0123456789ABCDEF")).unwrap();
        assert_eq!(place(&folder, &identity).unwrap(), Place::Taken);
        fs::remove_file(folder.join(PROJECT_FILE)).unwrap();
        fs::write(folder.join("notes.txt"), "mine").unwrap();
        assert_eq!(place(&folder, &identity).unwrap(), Place::Taken);
        fs::remove_dir_all(folder).unwrap();
    }
}

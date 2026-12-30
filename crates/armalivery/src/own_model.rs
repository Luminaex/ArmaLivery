//! A model of the user's own: a `.p3d` from anywhere on the disk, with textures of the user's own or empty ones. Nothing is
//! known about it but what is in the file: no config says how the game shows it.
//!
//! In a document and its project, the class is the model's path, and [`Origin::class`] says what lies under the paint of
//! a slot: the path of a file, the name of one of the game's textures, or nothing for a blank canvas.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::{fmt, fs};

use a3_formats::paa::Image;
use a3_formats::{mlod, odol};
use anyhow::{Context, Result, bail, ensure};
use eframe::egui::{self, Id, Modal};
use glam::{Vec2, Vec3};
use paint_core::{Document, Origin, Slot, mips};
use paint_ui::mesh::Mesh as Shape;
use rayon::prelude::*;

use crate::catalogue::is_image;
use crate::family::Known;
use crate::game_files::{GameFiles, normalise};
use crate::gpu::Gpu;
use crate::mesh::{self, Group, Hidden, Kind, is_proxy};
use crate::model::{Look, Model, SlotLayout};
use crate::tasks::Next;
use crate::textures::{self, Texture, Use};
use crate::vehicle::{ALPHA_CUTOFF, NO_TEXTURE, PLAIN_SLOT_SIZE, Vehicle, plain_image};
use crate::widgets::shortened;

pub const ENDING: &str = "p3d";
/// Starts the names of the selections that a config can give another texture, by a custom that everybody keeps to.
const CAMO: &str = "camo";
/// LODs from this one on are for other purposes than to be seen from outside.
const FIRST_SPECIAL_LOD: f32 = 1000.0;
/// Sides of a blank canvas.
const BLANK_SIDES: [u32; 6] = [256, 512, 1024, 2048, 4096, 8192];
/// What a pixel of a slot takes, here and on the graphics card with its smaller versions.
const BYTES_PER_PIXEL: f64 = 4.0 + 4.0 * 4.0 / 3.0;

/// Whether what a project says is open is a model of the user's own, and not one of the game's classes.
pub fn is_path(class: &str) -> bool {
    Path::new(class).is_absolute()
}

/// Lets the user choose a model.
pub fn pick() -> Option<PathBuf> {
    rfd::FileDialog::new().set_title("Open your own model").add_filter("Arma 3 model", &[ENDING]).pick_file()
}

/// What is seen of a model.
struct Seen {
    /// With the axes of the views.
    positions: Vec<Vec3>,
    uvs: Vec<Vec2>,
    faces: Vec<Face>,
}

struct Face {
    /// Clockwise as seen from outside, where x is on the left.
    corners: Vec<u32>,
    /// Normalised.
    texture: String,
    material: String,
    /// The selection that can be given another texture, in small letters.
    camo: Option<String>,
}

/// What of a model has a texture of its own.
struct Part {
    /// The same whenever the model is opened.
    key: String,
    camo: Option<String>,
    /// What the model says: a file, a colour or nothing.
    texture: String,
    material: String,
    /// How many images its faces have in the model.
    images: usize,
    triangles: usize,
    /// It becomes a slot.
    is_chosen: bool,
    under: Under,
    /// Why that cannot be used, if so.
    problem: Option<String>,
    /// The model names a file that was not found.
    is_missing: bool,
    /// The size of what is painted on it already.
    painted: Option<[u32; 2]>,
}

/// What lies under the paint.
#[derive(Debug, Clone, PartialEq)]
enum Under {
    /// With the size it has.
    File(PathBuf, [u32; 2]),
    /// One of the game's, by its name there.
    Game(String),
    Blank([u32; 2]),
}

/// A model that was read and what is to be painted on it, which the user can change.
pub struct Setup {
    path: PathBuf,
    seen: Seen,
    /// Those that a document has already come first, in its order.
    parts: Vec<Part>,
    pub purpose: Purpose,
}

/// What follows once the textures are chosen.
#[derive(Debug, Clone, PartialEq)]
pub enum Purpose {
    New,
    /// Something that was saved, but files are missing.
    Open(Next),
    /// What is open goes on.
    Change,
}

pub enum Answer {
    Open,
    Cancel,
}

impl fmt::Display for Under {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path, [width, height]) => {
                write!(f, "{}, {width} x {height}", shortened(&file_name(&path.to_string_lossy()), 32))
            }
            Self::Game(_) => f.write_str("The game's own texture"),
            Self::Blank(_) => f.write_str("Blank canvas"),
        }
    }
}

impl Under {
    /// For [`Origin::class`].
    fn to_text(&self) -> Result<String> {
        Ok(match self {
            Self::File(path, _) => text_of(path)?,
            Self::Game(name) => name.clone(),
            Self::Blank(_) => String::new(),
        })
    }

    /// `size`: that of the painting. Also returns why it cannot be used, if so.
    fn from_text(text: &str, size: [u32; 2]) -> (Self, Option<String>) {
        match text {
            "" => (Self::Blank(size), None),
            path if is_path(path) => {
                let found = size_of(Path::new(path));
                (Self::File(path.into(), *found.as_ref().unwrap_or(&size)), found.err().map(|e| format!("{e:#}")))
            }
            name => (Self::Game(name.into()), None),
        }
    }
}

fn text_of(path: &Path) -> Result<String> {
    let text = path.to_str().with_context(|| format!("{} has letters that cannot be saved", path.display()))?;
    Ok(text.to_owned())
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or_default().to_owned()
}

/// Without its ending.
fn stem(path: &str) -> String {
    let name = file_name(path);
    name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem).to_owned()
}

/// The size of a texture of the user's, if it can be painted on.
fn size_of(path: &Path) -> Result<[u32; 2]> {
    let image = textures::load_file(path, Use::Slot)?;
    Ok([image[0].width, image[0].height])
}

impl Seen {
    fn read(data: &[u8]) -> Result<Self> {
        let camo_of = |names: &mut dyn Iterator<Item = &str>| {
            names.map(str::to_lowercase).filter(|name| name.starts_with(CAMO)).max_by_key(|name| camo_order(name))
        };
        let (positions, centre, uvs, faces) = if mlod::is_mlod(data) {
            let mut lods = mlod::parse(data)?;
            let resolutions: Vec<_> = lods.iter().map(|lod| lod.resolution).collect();
            let lod = lods.swap_remove(most_detailed(&resolutions)?);
            let mut names: Vec<Vec<&str>> = vec![Vec::new(); lod.faces.len()];
            for selection in &lod.selections {
                selection.faces.iter().for_each(|&face| names[face].push(&selection.name));
            }
            let camos: Vec<_> = names.into_iter().map(|names| camo_of(&mut names.into_iter())).collect();
            let faces = lod.faces.into_iter().zip(camos).map(|(face, camo)| Face {
                corners: face.corners,
                texture: texture_name(&face.texture),
                material: face.material.to_lowercase(),
                camo,
            });
            (lod.positions, Vec3::ZERO, lod.uvs, faces.collect::<Vec<_>>())
        } else if data.starts_with(b"ODOL") {
            let model = odol::Model::parse(data)?;
            let lod = model.read_lod(most_detailed(&model.resolutions)?)?;
            let mut faces = Vec::new();
            for (number, section) in lod.sections.iter().enumerate() {
                let of_section = lod.selections.iter().filter(|selection| selection.sections.contains(&number));
                let camo = camo_of(&mut of_section.map(|selection| selection.name.as_str()));
                let texture = section.texture.map(|texture| texture_name(&lod.textures[texture])).unwrap_or_default();
                let material = section.material.to_lowercase();
                faces.extend(lod.faces[section.faces.clone()].iter().map(|corners| Face {
                    corners: corners.clone(),
                    texture: texture.clone(),
                    material: material.clone(),
                    camo: camo.clone(),
                }));
            }
            if !lod.proxies.is_empty() {
                let corner = |v: &u32| Vec3::from(lod.positions[*v as usize]);
                faces.retain(|face| !matches!(&face.corners[..], [a, b, c] if is_proxy([a, b, c].map(corner))));
            }
            (lod.positions, model.centre.into(), lod.uvs, faces)
        } else {
            bail!("it is not an Arma 3 model: it is neither unbinarised (MLOD) nor binarised (ODOL)");
        };
        ensure!(!faces.is_empty(), "its most detailed LOD has no faces");
        let positions: Vec<_> = positions.into_iter().map(|place| Vec3::from(place) + centre).collect();
        let uvs: Vec<_> = uvs.into_iter().map(Vec2::from).collect();
        let is_usable = positions.iter().all(|place| place.is_finite()) && uvs.iter().all(|uv| uv.is_finite());
        ensure!(is_usable, "some of its points or UVs are not numbers");
        // x changes sides, as in `mesh`
        Ok(Self { positions: positions.into_iter().map(|p| Vec3::new(-p.x, p.y, p.z)).collect(), uvs, faces })
    }

    /// In the order in which they are offered. Nothing is chosen for them yet.
    fn parts(&self) -> Vec<Part> {
        let mut parts: Vec<Part> = Vec::new();
        let mut known: HashMap<String, usize> = HashMap::new();
        // how many triangles have each image
        let mut images: Vec<HashMap<&str, usize>> = Vec::new();
        for face in &self.faces {
            let number = *known.entry(face.key()).or_insert_with_key(|key| {
                parts.push(Part {
                    key: key.clone(),
                    camo: face.camo.clone(),
                    texture: face.texture.clone(),
                    material: face.material.clone(),
                    images: 0,
                    triangles: 0,
                    is_chosen: false,
                    under: Under::Blank([PLAIN_SLOT_SIZE; 2]),
                    problem: None,
                    is_missing: false,
                    painted: None,
                });
                images.push(HashMap::new());
                parts.len() - 1
            });
            let triangles = face.corners.len() - 2;
            parts[number].triangles += triangles;
            if is_image(&face.texture) {
                *images[number].entry(&face.texture).or_default() += triangles;
            }
        }
        for (part, images) in parts.iter_mut().zip(images) {
            part.images = images.len();
            // most of it; by name when two have as much
            if let Some((image, _)) = images.into_iter().max_by_key(|&(image, count)| (count, image)) {
                part.texture = image.to_owned();
            }
        }
        // those that a config can change come first, the others as in the model
        parts.sort_by_key(|part| (part.camo.is_none(), part.camo.as_deref().map(camo_order)));
        parts
    }
}

impl Face {
    /// Says which part it belongs to.
    fn key(&self) -> String {
        match &self.camo {
            Some(camo) => camo.clone(),
            // binarising a model turns the names of .tga and .png files into .paa
            None if is_image(&self.texture) => {
                self.texture.rsplit_once('.').map_or(self.texture.as_str(), |(path, _)| path).to_owned() + ".paa"
            }
            None => format!("{}@{}", self.texture, self.material),
        }
    }
}

/// As the model has it, but with one kind of slashes and none before it: it must not name another computer.
fn texture_name(name: &str) -> String {
    normalise(&name.replace('/', "\\"))
}

/// Puts camo2 before camo10.
fn camo_order(name: &str) -> (usize, String) {
    (name.len(), name.to_owned())
}

/// The LOD that is seen from close by.
fn most_detailed(resolutions: &[f32]) -> Result<usize> {
    let seen = resolutions.iter().enumerate().filter(|(_, resolution)| (0.0..FIRST_SPECIAL_LOD).contains(*resolution));
    let first = seen.min_by(|a, b| a.1.total_cmp(b.1)).map(|(number, _)| number);
    first.context("it has no LOD to look at, only ones for other purposes, such as geometry or shadows")
}

/// The file that a model means: models name their textures from the root of the drive or folder the addon is made in, which
/// is somewhere above the model.
fn find_file(model: &Path, texture: &str) -> Option<PathBuf> {
    model.ancestors().skip(1).find_map(|folder| either_ending(&folder.join(texture)))
}

/// The same texture as a `.paa` or else a `.png`.
fn either_ending(path: &Path) -> Option<PathBuf> {
    ["paa", "png"].map(|ending| path.with_extension(ending)).into_iter().find(|path| path.is_file())
}

impl Part {
    /// Takes what the model names, if that is found.
    fn find_texture(&mut self, files: &GameFiles, model: &Path) {
        if !is_image(&self.texture) {
            self.is_chosen = true;
        } else if let Some(name) = files.find(&self.texture, ".paa") {
            // many models use some of the game's, which are not theirs to paint
            self.is_chosen = self.camo.is_some();
            self.under = Under::Game(name);
        } else {
            self.is_chosen = true;
            match find_file(model, &self.texture) {
                Some(path) => self.take_file(path),
                None => self.is_missing = true,
            }
        }
    }

    fn take_file(&mut self, path: PathBuf) {
        let (size, problem) = match size_of(&path) {
            Ok(size) => (size, None),
            Err(error) => ([PLAIN_SLOT_SIZE; 2], Some(format!("{error:#}"))),
        };
        (self.under, self.problem, self.is_missing) = (Under::File(path, size), problem, false);
    }

    /// The name of the file it wants, without its ending.
    fn wanted_file(&self) -> Option<String> {
        match &self.under {
            Under::File(path, _) if self.problem.is_some() => Some(stem(&path.to_string_lossy())),
            _ if self.is_missing => Some(stem(&self.texture)),
            _ => None,
        }
    }

    fn size(&self) -> Option<[u32; 2]> {
        self.painted.or(match self.under {
            Under::File(_, size) | Under::Blank(size) => Some(size),
            Under::Game(_) => None, // nobody has looked yet
        })
    }

    fn label(&self) -> String {
        let texture = if is_image(&self.texture) { file_name(&self.texture) } else { file_name(&self.material) };
        match (&self.camo, texture.as_str()) {
            (Some(camo), "") => camo.clone(),
            (Some(camo), texture) => format!("{camo}, {texture}"),
            (None, "") => "Without a texture".into(),
            (None, texture) if is_image(&self.texture) => texture.into(),
            (None, material) => format!("Without a texture, {material}"),
        }
    }

    fn is_on_model(&self) -> bool {
        self.triangles > 0
    }

    /// What lies under the paint, in the size of the painting. Also whether it is an image.
    fn base(&self, files: &GameFiles) -> Result<(Image, bool)> {
        let (image, is_image) = match self.load(files, Use::Slot)? {
            Loaded::Images(mut images) => (images.swap_remove(0), true),
            Loaded::Colour(colour) => {
                let Under::Blank(size) = self.under else { bail!("{} is not an image", self.texture) };
                (plain_image(colour, size), false)
            }
        };
        let (own, size) = ([image.width, image.height], self.painted.unwrap_or([image.width, image.height]));
        let pixels = mips::resized(image.rgba.as_chunks::<4>().0.to_vec(), own, size);
        Ok((Image { width: size[0], height: size[1], rgba: pixels.into_flattened() }, is_image))
    }

    fn load(&self, files: &GameFiles, wanted: Use) -> Result<Loaded> {
        match &self.under {
            Under::File(path, _) => textures::load_file(path, wanted).map(Loaded::Images),
            Under::Game(name) => match textures::load(files, name, wanted)? {
                Texture::Image(images) => Ok(Loaded::Images(images)),
                Texture::Colour(colour) => Ok(Loaded::Colour(colour)),
                Texture::Missing(problem) => bail!(problem),
            },
            Under::Blank(_) if self.texture.starts_with('#') => match textures::load(files, &self.texture, wanted)? {
                Texture::Colour(colour) => Ok(Loaded::Colour(colour)),
                // a picture that only the game can make
                Texture::Image(_) | Texture::Missing(_) => Ok(Loaded::Colour(NO_TEXTURE)),
            },
            Under::Blank(_) => Ok(Loaded::Colour(NO_TEXTURE)),
        }
    }
}

enum Loaded {
    Images(Vec<Image>),
    Colour([f32; 4]),
}

impl Setup {
    /// Reads the model and looks for its textures. `known`: the slots of a document that lies on it, and whether each
    /// has paint, which must stay then.
    pub fn look(files: &GameFiles, path: &Path, known: &[(Known, bool)], purpose: Purpose) -> Result<Self> {
        let read = || Seen::read(&fs::read(path)?);
        let seen = read().with_context(|| format!("could not open the model {}", path.display()))?;
        let mut parts: Vec<_> = seen.parts().into_iter().map(Some).collect();
        let mut sorted = Vec::new();
        for ((origin, size), has_paint) in known {
            let own = parts.iter_mut().find(|part| part.as_ref().is_some_and(|part| part.key == origin.key));
            let mut part = match own.and_then(Option::take) {
                Some(part) => part,
                None if *has_paint => Part::gone(&origin.key),
                None => continue,
            };
            (part.under, part.problem) = Under::from_text(&origin.class, *size);
            part.is_chosen = true;
            part.painted = has_paint.then_some(*size);
            sorted.push(part);
        }
        for mut part in parts.into_iter().flatten() {
            part.find_texture(files, path);
            part.is_chosen &= known.is_empty();
            sorted.push(part);
        }
        Ok(Self { path: path.to_owned(), seen, parts: sorted, purpose })
    }

    /// For what is open, to change its textures or to read the model anew.
    pub fn of_document(files: &GameFiles, path: &Path, document: &Document) -> Result<Self> {
        let known = document.slots().iter().enumerate();
        let known = known.map(|(number, slot)| ((slot.origin.clone(), slot.size()), document.has_paint(number)));
        Self::look(files, path, &known.collect::<Vec<_>>(), Purpose::Change)
    }

    /// For a project. Everything it was painted on stays.
    pub fn of_project(files: &GameFiles, path: &Path, known: Vec<Known>, next: &Next) -> Result<Self> {
        let known: Vec<_> = known.into_iter().map(|known| (known, true)).collect();
        Self::look(files, path, &known, Purpose::Open(next.clone()))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_ready(&self) -> bool {
        let mut chosen = self.parts.iter().filter(|part| part.is_chosen).peekable();
        chosen.peek().is_some() && chosen.all(|part| part.problem.is_none())
    }

    /// The model with its textures. The slots on the graphics card are still empty.
    pub fn open(&self, files: &GameFiles, gpu: &Gpu) -> Result<(Vehicle, Vec<Slot>)> {
        let chosen: Vec<_> = self.parts.iter().filter(|part| part.is_chosen).collect();
        ensure!(!chosen.is_empty(), "no texture is chosen to be painted");
        let slot = |(number, part): (usize, &&Part)| -> Result<_> {
            Ok(mesh::Slot {
                origin: Origin { key: part.key.clone(), class: part.under.to_text()?, number },
                number: part.is_on_model().then_some(number),
                selection: part.camo.clone().unwrap_or_else(|| "texture".into()),
                texture: part.texture.clone(),
                empty_in_game: false,
                triangles: part.triangles,
                unpaintable: None,
            })
        };
        let slots = chosen.iter().enumerate().map(slot).collect::<Result<Vec<_>>>()?;
        let (shape, parts_of_groups) = self.shape(slots)?;

        let bases: Vec<_> = chosen.par_iter().map(|part| part.base(files)).collect::<Result<_>>()?;
        let (mut slots, mut layouts) = (Vec::new(), Vec::new());
        for (number, (image, is_image)) in bases.into_iter().enumerate() {
            let (info, size) = (&shape.slots[number], [image.width, image.height]);
            let mut slot = Slot::new(chosen[number].label(), size, image.rgba.as_chunks::<4>().0.to_vec())?;
            slot.layout = format!("{} of {}", info.origin.key, self.path.display()); // others may have a camo1 too
            slots.push(slot.of(info.origin.clone(), info.number));
            layouts.push(SlotLayout::new(gpu, &shape, number, size, is_image));
        }

        // what is not painted is there to be looked at
        let mut problems = Vec::new();
        let mut others = HashMap::new();
        for (number, part) in self.parts.iter().enumerate().filter(|(_, part)| !part.is_chosen) {
            let loaded = part.load(files, Use::Context).unwrap_or_else(|error| {
                problems.push(format!("{error:#}"));
                Loaded::Colour(NO_TEXTURE)
            });
            if part.is_missing {
                problems.push(format!("{} was not found", part.texture));
            }
            others.insert(number, loaded);
        }
        let look = |(group, part): (&Group, &usize)| {
            let is_glass = group.material.contains("glass");
            let textured = |texture, is_transparent: bool| {
                let cutoff = if is_transparent && !is_glass { ALPHA_CUTOFF } else { 0.0 };
                Look {
                    material: gpu.material(Some(texture), [1.0; 4], cutoff),
                    see_through: is_transparent && is_glass,
                }
            };
            match (group.slot, others.get(part)) {
                (Some(slot), _) if layouts[slot].has_image => {
                    textured(&layouts[slot].texture, slots[slot].is_transparent())
                }
                (Some(slot), _) => Look {
                    material: gpu.material(Some(&layouts[slot].texture), [1.0; 4], 0.0),
                    see_through: slots[slot].is_transparent(),
                },
                (None, Some(Loaded::Images(images))) => {
                    let levels: Vec<_> =
                        images.iter().map(|image| (&*image.rgba, [image.width, image.height])).collect();
                    let is_transparent = images[0].rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] < 255);
                    textured(&gpu.texture(&levels), is_transparent)
                }
                (None, Some(Loaded::Colour(colour))) => {
                    Look { material: gpu.material(None, *colour, 0.0), see_through: colour[3] < 1.0 }
                }
                (None, None) => unreachable!("a part is painted or not"),
            }
        };
        let looks = shape.groups.iter().zip(&parts_of_groups).map(look).collect();
        let mut vehicle = Vehicle::own(text_of(&self.path)?, Model::new(gpu, shape, layouts, looks, Vec::new()));
        vehicle.problems = problems;
        Ok((vehicle, slots))
    }

    /// Its triangles in groups, and for each group the part it belongs to.
    fn shape(&self, slots: Vec<mesh::Slot>) -> Result<(Shape, Vec<usize>)> {
        let numbers: HashMap<_, _> = self.parts.iter().enumerate().map(|(number, part)| (&*part.key, number)).collect();
        let slot_of = |part: &Part| slots.iter().position(|slot| slot.origin.key == part.key);
        let slots_of_parts: Vec<_> = self.parts.iter().map(slot_of).collect();
        let mut faces: Vec<_> = self.seen.faces.iter().map(|face| (numbers[&*face.key()], face)).collect();
        // stable, so that they stay in the order of the model otherwise
        faces.sort_by(|(a, one), (b, other)| (a, &one.material).cmp(&(b, &other.material)));
        let mut shape = Shape {
            positions: self.seen.positions.clone(),
            normals: Vec::new(),
            uvs: self.seen.uvs.clone(),
            triangles: Vec::new(),
            groups: Vec::new(),
            slots,
            min: Vec3::ZERO,
            max: Vec3::ZERO,
        };
        let mut parts = Vec::new();
        for of_group in faces.chunk_by(|(a, one), (b, other)| a == b && one.material == other.material) {
            let (part, first) = &of_group[0];
            let start = shape.triangles.len();
            for (_, Face { corners, .. }) in of_group {
                // x changed sides, which turned the faces inside out
                let fan = (2..corners.len()).map(|i| [corners[0], corners[i], corners[i - 1]]);
                let has_area = |triangle: &[u32; 3]| shape.doubled_area(*triangle).length_squared() > 1e-24;
                let fan: Vec<_> = fan.filter(has_area).collect();
                shape.triangles.extend(fan);
            }
            if shape.triangles.len() == start {
                continue;
            }
            shape.groups.push(Group {
                triangles: start..shape.triangles.len(),
                slot: slots_of_parts[*part],
                kind: Kind::Textured,
                texture: self.parts[*part].texture.clone(),
                material: first.material.clone(),
                hidden: Hidden::No,
                parts: Vec::new(),
            });
            parts.push(*part);
        }
        ensure!(!shape.triangles.is_empty(), "the model's most detailed LOD has no faces with an area");
        shape.normals = shape.smooth_normals();
        (shape.min, shape.max) = shape.bounds();
        Ok((shape, parts))
    }

    /// For each part its key and the corners of its triangles with their UVs, in thousandths, in an order that does not
    /// depend on the file.
    #[cfg(test)]
    pub fn triangles_by_part(&self) -> std::collections::BTreeMap<String, Vec<[[i32; 5]; 4]>> {
        let mut out = std::collections::BTreeMap::<_, Vec<_>>::new();
        for face in &self.seen.faces {
            let corner = |&v: &u32| {
                let (place, uv) = (self.seen.positions[v as usize], self.seen.uvs[v as usize]);
                [place.x, place.y, place.z, uv.x, uv.y].map(|value| (value * 1000.0).round() as i32)
            };
            let mut corners: Vec<_> = face.corners.iter().map(corner).collect();
            // which corner comes first says nothing, but which way they go round does
            let first = (0..corners.len()).min_by_key(|&i| corners[i]).unwrap();
            corners.rotate_left(first);
            out.entry(face.key()).or_default().push(corners.try_into().expect("a face with four corners"));
        }
        out.values_mut().for_each(|faces| faces.sort());
        out
    }

    /// The window in which the textures are chosen. `None`: it stays open.
    pub fn show(&mut self, ctx: &egui::Context, files: &GameFiles) -> Option<Answer> {
        let mut answer = None;
        let shown = Modal::new(Id::unique("own model")).show(ctx, |ui| {
            ui.set_width(720.0);
            ui.heading(format!("Textures of {}", file_name(&self.path.to_string_lossy())));
            ui.label("Tick what you want to paint, and choose what lies under the paint. The files stay as they are.");
            ui.weak("Only open models that you made or have permission to use.");
            ui.add_space(6.0);
            let mut picked = None;
            let height = (ctx.content_rect().height() - 280.0).max(120.0);
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                egui::Grid::new("textures").num_columns(2).striped(true).spacing([16.0, 6.0]).show(ui, |ui| {
                    for (number, part) in self.parts.iter_mut().enumerate() {
                        picked = part.show(ui, files).map(|path| (number, path)).or(picked.take());
                        ui.end_row();
                    }
                });
            });
            if let Some((number, path)) = picked {
                self.take_file(number, path);
            }
            ui.add_space(6.0);
            let sizes = self.parts.iter().filter(|part| part.is_chosen).filter_map(Part::size);
            let pixels: f64 = sizes.map(|[width, height]| f64::from(width) * f64::from(height)).sum();
            let gigabytes = pixels * BYTES_PER_PIXEL / f64::from(1 << 30);
            if gigabytes > 1.0 {
                ui.weak(format!("This takes about {gigabytes:.1} GB of memory. Untick what you do not need."));
            }
            ui.horizontal(|ui| {
                let label = if self.purpose == Purpose::Change { "Apply" } else { "Open" };
                let button = ui.add_enabled(self.is_ready(), egui::Button::new(label));
                let why =
                    "Tick at least one texture, and choose another file or a blank canvas where one cannot be used";
                if button.on_disabled_hover_text(why).clicked() {
                    answer = Some(Answer::Open);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(Answer::Cancel);
                }
            });
        });
        answer.or(shown.should_close().then_some(Answer::Cancel))
    }

    /// The user's file for a part. Others that miss theirs take it from the same folder, if it is there.
    fn take_file(&mut self, number: usize, path: PathBuf) {
        let folder = path.parent().map(Path::to_owned).unwrap_or_default();
        self.parts[number].take_file(path);
        self.parts[number].is_chosen = true;
        for part in &mut self.parts {
            if let Some(found) = part.wanted_file().and_then(|name| either_ending(&folder.join(name + ".paa"))) {
                part.take_file(found);
            }
        }
    }
}

impl Part {
    /// One that was painted, but that the model does not have any more.
    fn gone(key: &str) -> Self {
        let (camo, texture) = if key.starts_with(CAMO) && !key.contains(['\\', '.', '@']) {
            (Some(key.to_owned()), String::new())
        } else {
            (None, key.split('@').next().unwrap_or_default().to_owned())
        };
        Self {
            key: key.to_owned(),
            camo,
            texture,
            material: String::new(),
            images: 0,
            triangles: 0,
            is_chosen: true,
            under: Under::Blank([PLAIN_SLOT_SIZE; 2]),
            problem: None,
            is_missing: false,
            painted: None,
        }
    }

    /// Its line in the window. Returns a file that was picked for it.
    fn show(&mut self, ui: &mut egui::Ui, files: &GameFiles) -> Option<PathBuf> {
        let mut picked = None;
        let label = shortened(&self.label(), 44);
        let tick = ui.add_enabled(self.painted.is_none(), egui::Checkbox::new(&mut self.is_chosen, label));
        let model_says = if self.texture.is_empty() { "The model names no texture" } else { &self.texture };
        tick.on_hover_text(format!("{model_says}\n{} triangles", self.triangles))
            .on_disabled_hover_text(format!("{model_says}\nIt is painted, so it stays"));
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.menu_button(format!("{} {}", self.under, egui_phosphor::regular::CARET_DOWN), |ui| {
                    if ui.button("Choose a file...").clicked() {
                        let dialog = rfd::FileDialog::new().add_filter("Texture (.paa, .png)", &["paa", "png"]);
                        picked = dialog.set_title(format!("Texture for {}", self.label())).pick_file();
                    }
                    if ui.button("Blank canvas").clicked() {
                        let size = self.size().unwrap_or([PLAIN_SLOT_SIZE; 2]);
                        (self.under, self.problem, self.is_missing) = (Under::Blank(size), None, false);
                    }
                    if let Some(name) = files.find(&self.texture, ".paa").filter(|_| is_image(&self.texture))
                        && ui.button("The game's own texture").clicked()
                    {
                        (self.under, self.problem) = (Under::Game(name), None);
                    }
                });
                if let Some([width, height]) = self.painted {
                    ui.weak(format!("painted at {width} x {height}"));
                } else if let Under::Blank(size) = &mut self.under {
                    for (side, what) in size.iter_mut().zip(["width", "height"]) {
                        egui::ComboBox::from_id_salt((&self.key, what))
                            .width(64.0)
                            .selected_text(side.to_string())
                            .show_ui(ui, |ui| {
                                for wanted in BLANK_SIDES {
                                    ui.selectable_value(side, wanted, wanted.to_string());
                                }
                            });
                    }
                }
            });
            if let Some(problem) = self.problem.as_ref().filter(|_| self.is_chosen) {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            }
            if self.is_missing {
                ui.colored_label(ui.visuals().warn_fg_color, format!("{} was not found", self.texture));
            }
            if self.images > 1 {
                ui.weak(format!("Has {} textures in the model; one from a config covers all of it", self.images));
            }
            if !self.is_on_model() {
                ui.colored_label(ui.visuals().warn_fg_color, "The model does not have it any more; its paint is kept");
            }
        });
        picked
    }
}

/// What the exported texture of each slot is called, without its ending, and `None` for those that the model does not have
/// any more. A texture goes by the name that the model has for it, so that it can take its place there.
pub fn export_names(vehicle: &Vehicle, document: &Document) -> Vec<Option<String>> {
    let mut names: Vec<Option<String>> = Vec::new();
    for (number, (info, slot)) in vehicle.mesh.slots.iter().zip(document.slots()).enumerate() {
        let name = if is_image(&info.texture) {
            stem(&info.texture)
        } else {
            let ending = if slot.is_transparent() { "ca" } else { "co" };
            let part = if info.selection.starts_with(CAMO) { &info.selection } else { "texture" };
            let plain = |c: char| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' };
            format!("{}_{part}_{ending}", vehicle.name.chars().map(plain).collect::<String>())
        };
        let is_taken = names.iter().flatten().any(|other| other.eq_ignore_ascii_case(&name));
        let name = if is_taken { format!("{number}_{name}") } else { name };
        names.push(info.number.map(|_| name));
    }
    names
}

/// The slot whose own texture one of these files would write over: the next export would have the paint twice.
pub fn painted_on(document: &Document, folder: &Path, files: &[String]) -> Option<PathBuf> {
    let same = |path: &Path| fs::canonicalize(path).ok();
    let sources: Vec<_> = document.slots().iter().filter_map(|slot| same(Path::new(&slot.origin.class))).collect();
    files.iter().map(|file| folder.join(file)).find(|file| same(file).is_some_and(|file| sources.contains(&file)))
}

#[cfg(test)]
pub mod tests {
    use a3_formats::mlod::testing::{sides_of_box, write};
    use paint_ui::whole_file;

    use super::*;

    /// A van without wheels, 2 m wide, 2 m high and 4 m long. Both sides are camo1, the front camo10 and the rear camo2.
    pub fn van() -> Vec<u8> {
        let textures = [
            "\\\\My\\van\\data\\body_co.paa",
            "my/van/data/body_co.paa",
            "",
            "#(argb,8,8,3)color(1,0,0,1)",
            "my\\van\\roof.tga",
        ];
        let mut sides = sides_of_box([2.0, 2.0, 4.0], textures);
        for (side, camo) in [(0, "Camo1"), (1, "Camo1"), (2, "camo10"), (3, "camo2")] {
            sides[side].selections = vec![camo.into(), "body".into()];
        }
        let far = sides_of_box([1.0; 3], [""; 5]);
        write(&[(5.0, far), (1e13, sides_of_box([9.0; 3], [""; 5])), (0.0, sides), (1100.0, Vec::new())])
    }

    pub fn write_png(path: &Path, size: [u32; 2], pixel: [u8; 4]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        whole_file::write(path, |file| {
            let mut png = png::Encoder::new(file, size[0], size[1]);
            png.set_color(png::ColorType::Rgba);
            png.write_header()?.write_image_data(&pixel.repeat((size[0] * size[1]) as usize))?;
            Ok(())
        })
        .unwrap();
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("armalivery_own_{name}_{}", std::process::id()));
        fs::create_dir_all(folder.join("my").join("van").join("models")).unwrap();
        folder
    }

    #[test]
    fn parts_come_from_camo_selections_and_textures() {
        let seen = Seen::read(&van()).unwrap();
        let parts = seen.parts();
        let found: Vec<_> = parts.iter().map(|part| (&*part.key, &*part.texture, part.triangles)).collect();
        let red = "#(argb,8,8,3)color(1,0,0,1)";
        let body = "my\\van\\data\\body_co.paa";
        let roof = "my\\van\\roof.tga";
        assert_eq!(found, [("camo1", body, 4), ("camo2", red, 2), ("camo10", "", 2), (r"my\van\roof.paa", roof, 2)]);
        let labels: Vec<_> = parts.iter().map(Part::label).collect();
        assert_eq!(labels, ["camo1, body_co.paa", "camo2", "camo10", "roof.tga"]);
    }

    #[test]
    fn left_is_left_and_faces_point_outwards() {
        let mut setup = Setup {
            path: "van.p3d".into(),
            seen: Seen::read(&van()).unwrap(),
            parts: Vec::new(),
            purpose: Purpose::New,
        };
        setup.parts = setup.seen.parts();
        let (shape, parts) = setup.shape(Vec::new()).unwrap();
        assert_eq!((shape.min, shape.max), (Vec3::new(-1.0, 0.0, -2.0), Vec3::new(1.0, 2.0, 2.0)));
        assert_eq!(parts, [0, 1, 2, 3]);
        for triangle in 0..shape.triangles.len() {
            let [a, b, c] = shape.corners(triangle);
            assert!(shape.normal(triangle).dot((a + b + c) / 3.0 - Vec3::Y) > 0.5, "triangle {triangle}");
        }
        // the first side of the file is the left one, and its texture starts at the front
        let first = shape.triangles[0][0] as usize;
        assert_eq!((shape.positions[first], shape.uvs[first]), (Vec3::new(-1.0, 2.0, -2.0), Vec2::ZERO));
    }

    #[test]
    fn what_is_no_model_says_why() {
        let error = |data: &[u8]| format!("{:#}", Seen::read(data).err().unwrap());
        assert!(error(b"hello").contains("not an Arma 3 model"));
        assert!(error(b"ODOL\x08\0\0\0").contains("version 8"));
        let encrypted = [&b"ODOL"[..], &75_u32.to_le_bytes(), &[1; 8], &[0; 64]].concat();
        assert!(error(&encrypted).contains("encrypted"));
        assert!(error(&write(&[(1e13, sides_of_box([1.0; 3], [""; 5]))])).contains("no LOD to look at"));
        assert!(error(&write(&[(1.0, Vec::new())])).contains("no faces"));
        let mut sides = sides_of_box([1.0; 3], [""; 5]);
        sides[0].corners[0].1[0] = f32::NAN;
        assert!(error(&write(&[(1.0, sides)])).contains("not numbers"));
    }

    #[test]
    fn textures_are_found_above_the_model_or_can_be_chosen() {
        let root = folder("textures");
        let model = root.join("my").join("van").join("models").join("van.p3d");
        fs::write(&model, van()).unwrap();
        let body = root.join("my").join("van").join("data").join("body_co.png");
        write_png(&body, [64, 32], [9, 9, 9, 255]);
        let files = GameFiles::none();
        let mut setup = Setup::look(&files, &model, &[], Purpose::New).unwrap();
        assert_eq!(setup.parts[0].under, Under::File(body.clone(), [64, 32]));
        let missing: Vec<_> = setup.parts.iter().map(|part| part.is_missing).collect();
        assert_eq!(
            (missing, setup.is_ready()),
            (vec![false, false, false, true], true),
            "the roof gets a blank canvas"
        );

        // colours of the model go under the paint of a blank canvas
        let (image, is_image) = setup.parts[1].base(&files).unwrap();
        assert_eq!((image.width, &image.rgba[..4], is_image), (2048, &[255, 0, 0, 255][..], false));

        // both are missing: one choice finds the other in the same folder
        fs::remove_file(&body).unwrap();
        let known = |key: &str, path: &str| (Origin { key: key.into(), class: path.into(), number: 0 }, [64, 32]);
        let slots = vec![known("camo1", body.to_str().unwrap()), known("gone.paa", ""), known("camo10", "")];
        let mut setup2 = Setup::of_project(&files, &model, slots, &Next::Quit).unwrap();
        let state: Vec<_> = setup2.parts.iter().map(|part| (&*part.key, part.is_chosen, part.is_on_model())).collect();
        let red_and_roof = [("camo2", false, true), ("my\\van\\roof.paa", false, true)];
        assert_eq!(state[..3], [("camo1", true, true), ("gone.paa", true, false), ("camo10", true, true)]);
        assert_eq!(state[3..], red_and_roof);
        assert!(!setup2.is_ready() && setup2.parts[0].problem.as_ref().unwrap().contains("body_co.png"));
        let elsewhere = root.join("elsewhere");
        write_png(&elsewhere.join("body_co.png"), [128, 64], [7, 7, 7, 255]);
        write_png(&elsewhere.join("roof.png"), [64, 64], [8, 8, 8, 255]);
        setup2.take_file(0, elsewhere.join("body_co.png"));
        assert!(setup2.is_ready());
        let (image, _) = setup2.parts[0].base(&files).unwrap();
        assert_eq!(([image.width, image.height], image.rgba[0]), ([64, 32], 7), "in the size of the painting");
        setup.take_file(0, elsewhere.join("body_co.png"));
        assert_eq!(setup.parts[3].under, Under::File(elsewhere.join("roof.png"), [64, 64]));

        // one that cannot be a texture
        write_png(&elsewhere.join("odd.png"), [60, 64], [8, 8, 8, 255]);
        setup.take_file(3, elsewhere.join("odd.png"));
        assert!(!setup.is_ready() && setup.parts[3].problem.as_ref().unwrap().contains("60 x 64"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_export_never_writes_over_what_is_painted_on() {
        let root = folder("export");
        let source = root.join("body_co.png");
        write_png(&source, [64; 2], [9; 4]);
        let slot = Slot::new("camo1".into(), [64; 2], vec![[9; 4]; 64 * 64]).unwrap();
        let origin = Origin { key: "camo1".into(), class: source.to_str().unwrap().into(), number: 0 };
        let document = Document::new(vec![slot.of(origin, Some(0))]);
        let files = ["body_co.paa".to_owned(), "BODY_co.png".to_owned()];
        assert_eq!(painted_on(&document, &root, &files), Some(root.join("BODY_co.png")));
        assert_eq!(painted_on(&document, &root.join("my"), &files), None);
        fs::remove_dir_all(&root).unwrap();
    }
}

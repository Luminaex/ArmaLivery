//! What a vehicle's slots are made of in the game: a material for the whole slot, and over it the finishes of the layers. Both
//! are changes to the `.rvmat` that the game has there, written as text.
//!
//! One file covers the whole slot, whatever materials the model has there. What differs within it is a map, the `_smdi`
//! texture: its green scales the file's `specular` (how strong the shine is) and its blue the `specularPower` (how sharp). So the
//! file has the strongest of everything in the slot, and the map brings the rest down to what it was. What else a finish does is in maps
//! of its own: relief in `_nohq` and heat in `_ti_ca`. Glow is not one of them: in the game it is always that of the whole slot.
//!
//! What a slot is made of is a note of the document, by [`paint_core::Origin::key`], as the slots of another variant can have other
//! numbers.
//!
//! The 3D view shows the same numbers, [`Materials::surface`], with the game's own maps.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;

use a3_formats::config::{self, Class, Entry, Value};
use a3_formats::paa::{self, Image, Paa};
use anyhow::{Context, Result, anyhow, bail, ensure};
use paint_core::{Document, Finish, LEVEL, Pixel, mips};
use paint_ui::gpu::{Gpu, Maps};
use paint_ui::mesh::{Hidden, Mesh, Slot};
use paint_ui::shine::{DEPTH, Surface};
use serde::{Deserialize, Serialize};

use crate::export;
use crate::game_files::GameFiles;
use crate::mesh::SQUAD_LOGO;
use crate::patterns::Pattern;
use crate::textures::{self, Texture, Use, procedural_colour};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Preset {
    Matte,
    Glossy,
    /// With the colour of its lights.
    Metallic([u8; 3]),
    Carbon,
    Metal,
    Chrome,
}

/// What a slot is made of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Saved")]
pub struct SlotMaterial {
    /// `None` for what the game has there.
    pub preset: Option<Preset>,
    /// The whole slot shines by itself.
    pub glow: bool,
}

/// A [`SlotMaterial`] in a project. There was only a preset at first, and glow was one of them.
#[derive(Deserialize)]
#[serde(untagged)]
enum Saved {
    Now { preset: Option<Preset>, glow: bool },
    Preset(Preset),
    Glow(OnlyGlow),
}

#[derive(Deserialize)]
enum OnlyGlow {
    Glow,
}

impl From<Saved> for SlotMaterial {
    fn from(saved: Saved) -> Self {
        match saved {
            Saved::Now { preset, glow } => Self { preset, glow },
            Saved::Preset(preset) => Self { preset: Some(preset), glow: false },
            Saved::Glow(OnlyGlow::Glow) => Self { preset: None, glow: true },
        }
    }
}

impl SlotMaterial {
    pub fn label(self) -> &'static str {
        self.preset.map_or(AS_THE_GAME, Preset::label)
    }

    /// To be put after other words about the slot; empty for what the game has there.
    pub fn words(self) -> String {
        let preset = self.preset.map(|preset| format!(", {}", preset.label()));
        preset.unwrap_or_default() + if self.glow { ", glows" } else { "" }
    }

    /// The material of a slot that has `own` in the game, without its pattern.
    fn over(self, own: &Class) -> Class {
        let mut class = self.preset.map_or_else(|| own.clone(), |preset| preset.over(own));
        if self.glow {
            class.entries.insert("emmisive".into(), Entry::Value(grey(GLOW)));
        }
        class
    }
}

/// What a slot has without a preset.
pub const AS_THE_GAME: &str = "As the game";

/// Reflects the surroundings: what the game's own mirrors and chrome have.
const SURROUNDINGS: &str = r"a3\data_f\env_land_ca.paa";
/// Reflects nothing, as on the game's reflective tape.
const DARKNESS: &str = "#(argb,8,8,3)color(0,0,0,1,CO)";
/// The shine is the same all over the slot, as on the game's mirrors, instead of what the game's map says for each place.
const EVEN_SHINE: &str = "#(argb,8,8,3)color(1,1,1,1,SMDI)";

/// How a surface shines. The numbers are near those of the game's own paint, metal, chrome and mirrors.
struct Shine {
    specular: [f64; 3],
    power: f64,
    /// For the formula that says how much it reflects from each angle.
    fresnel: [f64; 2],
    environment: &'static str,
    /// How much light the paint itself gives back; `None` for as much as in the game.
    paint: Option<f64>,
}

/// How much a glowing slot shines by itself. The 200 of the suits in the game's virtual reality were far too bright.
const GLOW: f64 = 50.0;

impl Preset {
    pub const ALL: [Self; 6] =
        [Self::Matte, Self::Glossy, Self::Metallic([255, 205, 110]), Self::Carbon, Self::Metal, Self::Chrome];

    pub fn label(self) -> &'static str {
        match self {
            Self::Matte => "Matte",
            Self::Glossy => "Glossy paint",
            Self::Metallic(_) => "Metallic paint",
            Self::Carbon => "Carbon fibre",
            Self::Metal => "Metal",
            Self::Chrome => "Chrome",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Matte => "No reflections and almost no shine",
            Self::Glossy => "Like a polished car",
            Self::Metallic(_) => "Fine flakes whose light has a colour of its own, as on gold or bronze paint",
            Self::Carbon => {
                "A weave under clear varnish. It is on all that you paint there; it looks best on dark grey"
            }
            Self::Metal => "Bare metal in the colour of your paint",
            Self::Chrome => "Nearly a mirror; your paint is dark under it",
        }
    }

    fn shine(self) -> Shine {
        let shine = |specular: f64, power, fresnel, environment, paint| Shine {
            specular: [specular; 3],
            power,
            fresnel,
            environment,
            paint,
        };
        match self {
            Self::Matte => shine(0.02, 10.0, [1.1, 0.3], DARKNESS, None),
            Self::Glossy | Self::Carbon => shine(1.0, 250.0, [1.1, 0.5], SURROUNDINGS, None),
            Self::Metallic(colour) => {
                let light = colour.map(mips::light).map(f64::from);
                let most = light.into_iter().fold(0.01, f64::max);
                let rounded = |value: f64| (value * 1e3).round() / 1e3;
                let specular = light.map(|channel| rounded(channel / most));
                Shine { specular, power: 100.0, fresnel: [3.12, 3.87], environment: SURROUNDINGS, paint: Some(0.6) }
            }
            Self::Metal => shine(0.6, 90.0, [3.12, 3.87], SURROUNDINGS, Some(0.4)),
            Self::Chrome => shine(1.9, 280.0, [4.6, 6.5], SURROUNDINGS, Some(0.2)),
        }
    }

    fn pattern(self) -> Option<Pattern> {
        match self {
            Self::Metallic(_) => Some(Pattern::Flakes),
            Self::Carbon => Some(Pattern::Weave),
            _ => None,
        }
    }

    /// The material of a slot that has `own` in the game, without its pattern.
    fn over(self, own: &Class) -> Class {
        let mut class = own.clone();
        let mut set = |name: &str, value| class.entries.insert(name.into(), Entry::Value(value));
        let Shine { specular, power, fresnel: [n, k], environment, paint } = self.shine();
        let [red, green, blue] = specular;
        set("specular", Value::Array([red, green, blue, 1.0].map(Value::Number).into()));
        set("specularpower", Value::Number(power));
        if let Some(paint) = paint {
            set("ambient", grey(paint));
            set("diffuse", grey(paint));
        }
        set_stage(&mut class, 5, "texture", EVEN_SHINE);
        set_stage(&mut class, 6, "texture", &format!("#(ai,64,64,1)fresnel({n},{k})"));
        set_stage(&mut class, 7, "texture", environment);
        set_stage(&mut class, 7, "useworldenvmap", if environment == SURROUNDINGS { "true" } else { "false" });
        class
    }
}

fn grey(value: f64) -> Value {
    Value::Array([value, value, value, 1.0].map(Value::Number).into())
}

fn set_stage(class: &mut Class, number: u32, name: &str, value: &str) {
    set_text(class, &format!("stage{number}"), name, value);
}

/// `stage`: in lower case.
fn set_text(class: &mut Class, stage: &str, name: &str, value: &str) {
    let Some(Entry::Class(stage)) = class.entries.get_mut(stage) else {
        unreachable!("`read` has checked the stages, and others were put there")
    };
    stage.entries.insert(name.into(), Entry::Value(Value::Text(value.into())));
}

/// Replaces a stage by one that has nothing but this, and adds it if there is none.
fn put_stage(class: &mut Class, name: &str, entries: impl IntoIterator<Item = (&'static str, Entry)>) {
    let entries = entries.into_iter().map(|(name, entry)| (name.to_owned(), entry)).collect();
    let stage = Class { name: name.into(), base: None, entries };
    class.entries.insert(name.to_lowercase(), Entry::Class(stage));
}

fn words(text: &str) -> Entry {
    Entry::Value(Value::Text(text.into()))
}

/// The stage with the map of the way the surface faces.
const BUMPS: u32 = 1;
/// The stage with a pattern that is repeated.
const DETAIL: u32 = 2;
/// The stage with the map of the shine.
const SHINE_MAP: u32 = 5;
/// The stage for thermal cameras, and what the game takes where a material has none.
const HEAT: &str = "StageTI";
const PLAIN_HEAT: &str = r"a3\data_f\default_vehicle_ti_ca.paa";

/// What of the surroundings a mirror reflects from each angle, as in the game's own chrome.
const MIRROR: &str = "#(ai,64,64,1)fresnel(4.6,6.5)";
/// The longest side of the maps that need not be as fine as the paint.
const MAP_SIDE: u32 = 2048;

/// The game's `specular` for a finish with full shine: that of its own mirrors.
const MOST_SPECULAR: f64 = 2.0;
/// The `specularPower` of a finish without sharpness, and with all of it.
const POWERS: [f64; 2] = [10.0, 300.0];

/// What the game's `specular` is for a finish, and its `specularPower`. From the dullest paint to the game's own mirrors; the
/// eye tells dull ones apart better, so the scale is finer there.
///
/// `dimmed`: how much is left of the light of everything but mirrors.
fn in_game(finish: Finish, dimmed: f64) -> (f64, f64) {
    let (shine, sharpness) = (f64::from(finish.shine), f64::from(finish.sharpness));
    // without the noise of the sliders' 32 bits
    let rounded = |value: f64| (value * 1e4).round() / 1e4;
    let dimmed = if finish.mirror { 1.0 } else { dimmed };
    (rounded(MOST_SPECULAR * shine * shine * dimmed), rounded(POWERS[0] + (POWERS[1] - POWERS[0]) * sharpness))
}

/// How the slot shines under the finishes.
#[derive(Clone, PartialEq)]
struct Under {
    /// As in the file: red, green, blue and a last number.
    specular: [f64; 4],
    power: f64,
    map: Map,
}

#[derive(Clone, PartialEq)]
enum Map {
    Even(Pixel),
    /// The name and the content of the game's file.
    File(String, Arc<Vec<u8>>),
}

impl Map {
    /// What `texture` says, a file of the game or a plain colour. `content`: that of the file.
    fn of(texture: &str, content: Option<&Read>) -> Result<Self> {
        if texture.starts_with('#') {
            return Ok(Self::Even(procedural_colour(texture)?.map(|channel| (channel * 255.0).round() as u8)));
        }
        let content = content.with_context(|| format!("{texture} was not read"))?;
        Ok(Self::File(texture.into(), content.clone().map_err(|error| anyhow!(error))?))
    }

    /// As an image of this size. `seen`: what is wanted of a pixel, which has to be opaque.
    fn pixels(&self, size: [u32; 2], seen: impl Fn(Pixel) -> Pixel) -> Result<Vec<Pixel>> {
        match self {
            Self::Even(pixel) => Ok(vec![seen(*pixel); size[0] as usize * size[1] as usize]),
            Self::File(name, content) => {
                let read = || Paa::parse(content)?.decode(0);
                let image = read().with_context(|| format!("could not read {name}"))?;
                let pixels = image.rgba.as_chunks::<4>().0.iter().map(|&pixel| seen(pixel)).collect();
                Ok(mips::resized_numbers(pixels, [image.width, image.height], size))
            }
        }
    }

    /// The longer side of its file, or 0.
    fn side(&self) -> Result<u32> {
        let Self::File(name, content) = self else { return Ok(0) };
        let paa = Paa::parse(content).with_context(|| format!("could not read {name}"))?;
        Ok(paa.mips[0].width.max(paa.mips[0].height))
    }
}

/// What is in a file of the game, or why that is not known.
type Read = Result<Arc<Vec<u8>>, String>;

impl Under {
    /// `map`: the content of the class's own map, if that is a file.
    fn of(class: &Class, map: Option<&Read>) -> Result<Self> {
        let number = |value: &Value| value.as_number().with_context(|| format!("{} is no number", value_text(value)));
        let power = class.value("specularpower").context("it has no specularPower")?;
        let power = number(power)
            .context("its specularPower cannot be used; choose a material for the slot, which replaces it")?;
        let specular = class.value("specular").and_then(Value::as_array).context("it has no specular")?;
        let specular: Vec<_> = specular
            .iter()
            .map(number)
            .collect::<Result<_>>()
            .context("its specular cannot be used; choose a material for the slot, which replaces it")?;
        let Ok(specular) = specular.try_into() else { bail!("its specular does not have four numbers") };

        let stage = class.class(&format!("stage{SHINE_MAP}")).expect("`check` has seen it");
        laid_out_like_the_paint(stage).context("its map of the shine cannot be changed")?;
        Ok(Self { specular, power, map: Map::of(stage_texture(class, SHINE_MAP), map)? })
    }

    fn strongest(&self) -> f64 {
        let [red, green, blue, _] = self.specular;
        red.max(green).max(blue)
    }
}

/// An error if the texture of a stage is not.
fn laid_out_like_the_paint(stage: &Class) -> Result<()> {
    let source = stage.value("uvsource").and_then(Value::as_text).unwrap_or_default();
    ensure!(source == "tex", "it is not laid out like the paint (uvSource \"{source}\")");
    let Some(transform) = stage.class("uvtransform") else { return Ok(()) };
    for (name, plain) in [("aside", [1.0, 0.0]), ("up", [0.0, 1.0]), ("pos", [0.0, 0.0])] {
        let row = transform.value(name).and_then(Value::as_array).unwrap_or_default();
        let is_plain = row.len() >= 2 && row.iter().zip(plain).all(|(value, plain)| value.as_number() == Some(plain));
        ensure!(is_plain, "it is not laid out like the paint (uvTransform)");
    }
    Ok(())
}

/// What a slot is to have in the game in place of its own. Each part is `None` where no finish on the slot has it.
#[derive(PartialEq)]
pub struct Material {
    class: Class,
    shine: Option<Shining>,
    /// The game's maps that it changes.
    relief: Option<Map>,
    heat: Option<Map>,
    /// The pattern, and how often it is repeated along the texture and down.
    pattern: Option<(Pattern, [f64; 2])>,
}

/// The files of a [`Material`]: textures of its own, and the `.rvmat` that names them.
pub struct Files {
    class: Class,
    pub textures: Vec<MapFile>,
}

pub struct MapFile {
    /// What its name ends with, without `.paa`.
    pub ending: &'static str,
    /// Which part of the `.rvmat` names it, in lower case.
    stage: String,
    pub content: Vec<u8>,
}

impl Files {
    /// The `.rvmat`. `path`: that of the texture with this ending, as the game is to look for it. In a file of a mission it finds no
    /// texture by a path that starts at the mission's folder, so it must be a whole one.
    pub fn text(&self, path: impl Fn(&str) -> String) -> String {
        let mut class = self.class.clone();
        for MapFile { ending, stage, .. } in &self.textures {
            set_text(&mut class, stage, "texture", &path(ending));
        }
        text(&class)
    }
}

/// A file's path in the words of an `.rvmat`.
pub fn whole_path(path: &Path) -> Result<String> {
    ensure!(path.is_absolute(), "{} is not a whole path", path.display());
    Ok(path.to_str().with_context(|| format!("the game cannot read the path {}", path.display()))?.to_owned())
}

/// The `specular`, as the strongest of its three channels, and the `specularPower` that the file must have for all that is in it.
struct Highest {
    specular: f64,
    power: f64,
}

/// What shines on a slot.
#[derive(PartialEq)]
struct Shining {
    under: Under,
    finishes: Vec<Finish>,
    has_mirror: bool,
    /// How much is left of the light of everything but mirrors. With a mirror the whole slot reflects as well as one, so the rest has to be
    /// given less light to look as it did.
    dimmed: f64,
}

impl Shining {
    /// On a slot with this material.
    fn of(class: &Class, map: Option<&Read>, finishes: Vec<Finish>) -> Result<Self> {
        let has_mirror = finishes.iter().any(|finish| finish.mirror);
        let dimmed = if has_mirror {
            let ([own, _], [mirror, _]) = (reflects(stage_texture(class, 6))?, reflects(MIRROR)?);
            f64::from(own / mirror).min(1.0)
        } else {
            1.0
        };
        Ok(Self { under: Under::of(class, map)?, finishes, has_mirror, dimmed })
    }

    fn highest(&self) -> Highest {
        let own = Highest { specular: self.under.strongest() * self.dimmed, power: self.under.power };
        self.finishes.iter().fold(own, |highest, &finish| {
            let (specular, power) = in_game(finish, self.dimmed);
            Highest { specular: highest.specular.max(specular), power: highest.power.max(power) }
        })
    }
}

impl Material {
    /// What the names of its own textures end with, as in [`Files::textures`].
    pub fn maps(&self) -> Vec<&'static str> {
        let all = [
            ("smdi", self.shine.is_some()),
            ("nohq", self.relief.is_some()),
            ("ti_ca", self.heat.is_some()),
            ("dt", self.pattern.is_some()),
        ];
        all.into_iter().filter(|(_, is_there)| *is_there).map(|(ending, _)| ending).collect()
    }

    pub fn files(&self, document: &Document, slot: usize) -> Result<Files> {
        let mut class = self.class.clone();
        let mut textures = Vec::new();
        let mut add = |ending: &'static str, stage: &str, file: Result<Vec<u8>>| {
            let content = file.with_context(|| format!("could not make the map {ending}"))?;
            textures.push(MapFile { ending, stage: stage.to_lowercase(), content });
            anyhow::Ok(())
        };
        if let Some(shine) = &self.shine {
            let highest = shine.highest();
            let ([red, green, blue, last], own) = (shine.under.specular, shine.under.strongest());
            // a tint stays what it is
            let tint = if own > 0.0 { [red, green, blue].map(|channel| channel / own) } else { [1.0; 3] };
            let [red, green, blue] = tint.map(|channel| channel * highest.specular);
            let specular = Value::Array([red, green, blue, last].map(Value::Number).into());
            class.entries.insert("specular".into(), Entry::Value(specular));
            class.entries.insert("specularpower".into(), Entry::Value(Value::Number(highest.power)));
            if shine.has_mirror {
                set_stage(&mut class, 6, "texture", MIRROR);
                set_stage(&mut class, 7, "texture", SURROUNDINGS);
                set_stage(&mut class, 7, "useworldenvmap", "true");
            }
            add("smdi", &format!("stage{SHINE_MAP}"), shine_map(document, slot, shine, &highest))?;
        }
        if let Some(own) = &self.relief {
            let stage = format!("Stage{BUMPS}");
            put_stage(&mut class, &stage, [("uvsource", words("tex"))]);
            add("nohq", &stage, relief_map(document, slot, own))?;
        }
        if let Some(own) = &self.heat {
            put_stage(&mut class, HEAT, []);
            add("ti_ca", HEAT, heat_map(document, slot, own))?;
        }
        if let Some((pattern, [across, down])) = self.pattern {
            let row = |values: [f64; 3]| Entry::Value(Value::Array(values.map(Value::Number).into()));
            let transform = [
                ("aside", row([across, 0.0, 0.0])),
                ("up", row([0.0, down, 0.0])),
                ("dir", row([0.0, 0.0, 1.0])),
                ("pos", row([0.0; 3])),
            ];
            let entries = transform.map(|(name, entry)| (name.to_owned(), entry)).into();
            let transform = Entry::Class(Class { name: "uvTransform".into(), base: None, entries });
            let stage = format!("Stage{DETAIL}");
            put_stage(&mut class, &stage, [("uvsource", words("tex")), ("uvtransform", transform)]);
            add("dt", &stage, pattern.file())?;
        }
        debug_assert!(textures.iter().map(|map| map.ending).eq(self.maps()));
        Ok(Files { class, textures })
    }
}

/// The `_smdi` texture with the finishes of the layers.
fn shine_map(document: &Document, slot: usize, shine: &Shining, highest: &Highest) -> Result<Vec<u8>> {
    let share = |value: f64| (value * 255.0).round() as u8;
    let size = document.slots()[slot].size();
    let Shining { under, dimmed, .. } = shine;
    let (strength, sharpness) = (under.strongest() * dimmed / highest.specular, under.power / highest.power);
    let mut pixels = under.map.pixels(size, |[_, strength, sharpness, _]| [255, strength, sharpness, 255])?;
    for pixel in &mut pixels {
        let part = |channel: usize| f64::from(pixel[channel]) / 255.0;
        *pixel = [255, share(part(1) * strength), share(part(2) * sharpness), 255];
    }
    let written = |finish: Finish| {
        let (specular, power) = in_game(finish, *dimmed);
        (!finish.keeps_shine).then(|| [255, share(specular / highest.specular), share(power / highest.power), 255])
    };
    let pixels = document.flatten_finishes(slot, &pixels, written);
    Ok(paa::write_smdi(&export::images(mips::chain_of_numbers(pixels, size)))?)
}

/// The `_nohq` texture with the heights of the finishes over what the game has there.
fn relief_map(document: &Document, slot: usize, own: &Map) -> Result<Vec<u8>> {
    let size @ [width, height] = document.slots()[slot].size();
    let heights = document.flatten_details(slot);
    let at = |x: u32, y: u32| f32::from(heights[(y % height * width + x % width) as usize][0]) - f32::from(LEVEL);
    // the game keeps the first number in the alpha channel, the other way round
    let mut pixels = own.pixels(size, |[_, y, z, x]| [255 - x, y, z, 255])?;
    for (number, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = (number as u32 % width, number as u32 / width);
        let across = at(x + 1, y) - at(x + width - 1, y);
        let down = at(x, y + 1) - at(x, y + height - 1);
        if across != 0.0 || down != 0.0 {
            let [nx, ny, nz] = facing(*pixel);
            let slope = |difference: f32| difference / 127.0 / 2.0 * DEPTH * nz;
            *pixel = faces([nx - slope(across), ny - slope(down), nz]);
        }
    }
    let mut chain = mips::chain_of_numbers(pixels, size);
    chain.iter_mut().skip(1).flat_map(|(pixels, _)| pixels).for_each(|pixel| *pixel = faces(facing(*pixel)));
    // paint that is finer than the game's map would make a far larger file of it
    let most = own.side()?.max(MAP_SIDE);
    Ok(paa::write_nohq(&export::images(no_larger(chain, most)))?)
}

/// Which way the surface faces at a pixel of a map of that, along the texture to the right, down and out of it.
fn facing([x, y, _, _]: Pixel) -> [f32; 3] {
    let [x, y] = [x, y].map(|value| f32::from(value) / 127.5 - 1.0);
    [x, y, (1.0 - x * x - y * y).max(0.01).sqrt()]
}

fn faces(way: [f32; 3]) -> Pixel {
    let long = way.iter().map(|part| part * part).sum::<f32>().sqrt();
    let [x, y, z] = way.map(|part| ((part / long + 1.0) * 127.5).round() as u8);
    [x, y, z, 255]
}

/// The `_ti_ca` texture. Its channels are four things: how much the sun warms the place, how much the running engine does, how much moving
/// does, and how much living things and barrels do.
fn heat_map(document: &Document, slot: usize, own: &Map) -> Result<Vec<u8>> {
    let size = document.slots()[slot].size();
    // the last one takes the place of the first, as what is laid over it needs it to be opaque
    let others = own.pixels(size, |[_, engine, moving, living]| [living, engine, moving, 255])?;
    let sun = own.pixels(size, |[sun, _, _, _]| [sun, sun, sun, 255])?;
    let written = |finish: Finish| finish.heat.map(|heat| [0, (heat * 255.0).round() as u8, 0, 255]);
    let others = document.flatten_finishes(slot, &others, written);
    let mut chain = mips::chain_of_numbers(others, size);
    for ((pixels, _), (sun, _)) in chain.iter_mut().zip(mips::chain_of_numbers(sun, size)) {
        for (pixel, sun) in pixels.iter_mut().zip(sun) {
            let [living, engine, moving, _] = *pixel;
            *pixel = [sun[0], engine, moving, living];
        }
    }
    Ok(paa::write_heat(&export::images(no_larger(chain, MAP_SIDE)))?)
}

/// Without the versions whose longer side is above this.
fn no_larger(chain: Vec<(Vec<Pixel>, [u32; 2])>, side: u32) -> Vec<(Vec<Pixel>, [u32; 2])> {
    chain.into_iter().skip_while(|(_, size)| size[0].max(size[1]) > side).collect()
}

/// What the document says that a slot is made of.
pub fn chosen(document: &Document, key: &str) -> SlotMaterial {
    let note = document.note(key).map(|note| SlotMaterial::deserialize(note).expect("`check_notes` has seen it"));
    note.unwrap_or_default()
}

/// Whether the slot is to have anything that only a material can give it.
pub fn is_changed(document: &Document, slot: usize) -> bool {
    let does = |finish: &Finish| !finish.keeps_shine || finish.relief != 0.0 || finish.heat.is_some();
    let is_other = chosen(document, &document.slots()[slot].origin.key) != SlotMaterial::default();
    is_other || document.finishes(slot).iter().any(does)
}

pub fn choose(document: &mut Document, key: &str, material: SlotMaterial) {
    let is_other = material != SlotMaterial::default();
    document.set_note(key, is_other.then(|| serde_json::to_value(material).expect("it is plain data")));
}

/// An error if what a project says of its slots is not known here.
pub fn check_notes(document: &Document) -> Result<()> {
    for (key, note) in document.notes().iter() {
        SlotMaterial::deserialize(note).with_context(|| {
            format!("the project has the material {note} for {key}, which this version of ArmaLivery does not know")
        })?;
    }
    Ok(())
}

/// What the slots of a vehicle get in the game.
#[derive(Default)]
pub struct ToSend {
    /// For each of the class's slots that can have another material: its number, its place in the document, and what it gets; `None`
    /// for the game's own.
    pub materials: Vec<(usize, usize, Option<Material>)>,
    /// Which slots cannot have all that the finishes on them do, and why.
    pub problems: Vec<String>,
}

/// The slots of a vehicle with what the game has there. Empty for everything else.
#[derive(Default)]
pub struct Materials {
    /// `None` for a slot without a part of the model and for the squad logo.
    slots: Vec<Option<Result<Own>>>,
}

struct Own {
    /// The material of the largest part that a preset can be made from.
    class: Class,
    /// The other materials in the slot, which a preset or a finish replaces as well.
    others: Vec<String>,
    /// What is in the maps of its shine and of the way it faces, if those are files.
    shine: Option<Read>,
    bumps: Option<Read>,
    /// Its map for thermal cameras, or the one that the game takes instead, and what is in that if it is a file.
    heat: (String, Option<Read>),
    /// How many square metres of the model a whole texture would cover.
    area: f32,
}

impl Materials {
    pub fn read(files: &GameFiles, mesh: &Mesh) -> Self {
        let own = |(index, slot): (usize, &Slot)| {
            let is_there = slot.number.is_some() && slot.triangles > 0 && slot.selection != SQUAD_LOGO;
            let read = |path: &str| files.read(files.find(path, ".paa").as_deref().unwrap_or(path));
            is_there.then(|| Ok(Own { area: area_of(mesh, index), ..Own::read(read, &by_area(mesh, index))? }))
        };
        Self { slots: mesh.slots.iter().enumerate().map(own).collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// The other materials that a preset replaces in this slot, or why it can have none. `None` if there is nothing to choose.
    pub fn others(&self, slot: usize) -> Option<Result<&[String], String>> {
        let own = self.slots.get(slot)?.as_ref()?;
        Some(own.as_ref().map(|own| own.others.as_slice()).map_err(|error| format!("{error:#}")))
    }

    fn own(&self, slot: usize) -> Result<&Own> {
        let own = self.slots.get(slot).and_then(Option::as_ref).context("it has no material that could be changed")?;
        own.as_ref().map_err(|error| anyhow!("{error:#}"))
    }

    /// Why this finish does not do everything in this slot.
    pub fn problem(&self, slot: usize, chosen: SlotMaterial, finish: Finish) -> Option<String> {
        let material = self.own(slot).map(|own| own.material(chosen, &[finish], [1, 1]).1);
        material.map_or_else(|error| Some(format!("{error:#}")), |problems| problems.into_iter().next())
    }

    /// What the 3D view shows of a slot, apart from its finishes and maps.
    /// `size`: of the slot's texture.
    pub fn surface(&self, slot: usize, size: [u32; 2], chosen: SlotMaterial) -> Result<Surface> {
        let own = self.own(slot)?;
        let class = chosen.over(&own.class);
        let strength = Under::of(&class, own.shine.as_ref())?;
        let pattern = own.pattern(chosen.preset, size);
        let own = &own.class;
        let [red, green, blue, _] = strength.specular;
        let most = strength.strongest();
        let tint = if most > 0.0 { [red, green, blue].map(|channel| (channel / most) as f32) } else { [1.0; 3] };
        let even = match strength.map {
            Map::Even([_, strength, sharpness, _]) => Some([strength, sharpness].map(|value| f32::from(value) / 255.0)),
            Map::File(..) => None,
        };
        let (paint, own_paint) = (brightness(&class, "diffuse"), brightness(own, "diffuse"));
        Ok(Surface {
            tint,
            alpha_cutoff: 0.0,
            strength: most as f32,
            power: strength.power as f32,
            even: even.unwrap_or([1.0; 2]),
            has_map: if even.is_none() { 1.0 } else { 0.0 },
            finish_strength: MOST_SPECULAR as f32,
            finish_power: POWERS.map(|power| power as f32),
            reflects: reflects(stage_texture(&class, 6))?,
            surroundings: match stage_texture(&class, 7) {
                colour if colour.starts_with('#') => procedural_colour(colour)?[..3].iter().sum::<f32>() / 3.0,
                _ => 1.0,
            },
            // the colours stay those that were painted, unless a preset makes them darker
            paint: if own_paint > 0.0 { (paint / own_paint) as f32 } else { 1.0 },
            glow: (brightness(&class, "emmisive") / GLOW).min(1.0) as f32,
            pattern: match pattern {
                None => 0.0,
                Some((Pattern::Weave, _)) => 1.0,
                Some((Pattern::Flakes, _)) => 2.0,
            },
            repeats: pattern.map_or([1.0; 2], |(_, repeats)| repeats.map(|number| number as f32)),
        })
    }

    /// The game's maps of a slot for the 3D view; `None` if that has to show it plain. What is wrong with them goes to `problems`, in
    /// words.
    pub fn maps(&self, files: &GameFiles, gpu: &Gpu, slot: usize, problems: &mut Vec<String>) -> Option<Maps> {
        let own = self.slots.get(slot)?.as_ref()?.as_ref().ok()?;
        let class = &own.class;
        // the numbers of the texture that are wanted, and what comes of them
        let mut read = |number: u32, pick: fn(&Pixel) -> Vec<u8>| {
            let (stage, path) = (class.class(&format!("stage{number}"))?, stage_texture(class, number));
            let numbers = |image: Image| {
                let numbers: Vec<u8> = image.rgba.as_chunks::<4>().0.iter().flat_map(pick).collect();
                (numbers, [image.width, image.height])
            };
            // what is the same everywhere is level, or part of `surface`
            if path.starts_with('#') || laid_out_like_the_paint(stage).is_err() {
                return None;
            }
            let problem = match textures::load(files, path, Use::Map) {
                Ok(Texture::Image(images)) => return Some(images.into_iter().map(numbers).collect::<Vec<_>>()),
                Ok(Texture::Missing(problem)) => problem,
                Ok(Texture::Colour(_)) => unreachable!("that was a file"),
                Err(error) => format!("{error:#}"),
            };
            problems.push(format!("The 3D view goes without it: {problem}"));
            None
        };
        let strength = read(SHINE_MAP, |pixel| vec![pixel[1], pixel[2]]);
        // the game keeps the first number in the alpha channel, the other way round
        let bumps = read(BUMPS, |pixel| vec![255 - pixel[3], pixel[1]]);
        let shadow = read(4, |pixel| vec![pixel[1]]);
        if own.shine.is_some() && strength.is_none() {
            return None;
        }
        Some(Maps {
            strength: strength.map(|levels| gpu.pairs(&levels)),
            bumps: bumps.map(|levels| gpu.pairs(&levels)),
            shadow: shadow.map(|levels| gpu.mask(&levels)),
        })
    }

    /// The game's map of the way a slot's surface faces, in this size.
    pub fn bumps(&self, slot: usize, size: [u32; 2]) -> Result<Vec<Pixel>> {
        let own = self.own(slot)?;
        let stage = own.class.class(&format!("stage{BUMPS}")).expect("`check` has seen it");
        laid_out_like_the_paint(stage).context("its map of the relief cannot be used")?;
        let texture = stage_texture(&own.class, BUMPS);
        ensure!(own.bumps.is_some(), "its material has no map of the relief (_nohq), only {texture}");
        Map::of(texture, own.bumps.as_ref())?.pixels(size, |pixel| pixel)
    }

    /// `slots`: those of the model. The document has the same ones in the same order.
    pub fn to_send(&self, slots: &[Slot], document: &Document) -> ToSend {
        let mut out = ToSend::default();
        for (index, slot) in slots.iter().enumerate() {
            let Some(number) = slot.number else { continue };
            let (material, problems) = match self.material(index, document, index) {
                Ok(found) => found,
                Err(error) => {
                    if !document.finishes(index).is_empty() {
                        out.problems.push(format!("{}: {error:#}", slot.selection));
                    }
                    continue;
                }
            };
            out.problems.extend(problems.iter().map(|problem| format!("{}: {problem}", slot.selection)));
            out.materials.push((number, index, material));
        }
        out
    }

    /// What a slot gets for what the document has at `place`, or `None` if nothing changes, and why anything of it is not possible.
    pub fn material(&self, slot: usize, document: &Document, place: usize) -> Result<(Option<Material>, Vec<String>)> {
        let info = &document.slots()[place];
        let (chosen, finishes) = (chosen(document, &info.origin.key), document.finishes(place));
        Ok(self.own(slot)?.material(chosen, &finishes, info.size()))
    }
}

/// See [`Own::area`].
fn area_of(mesh: &Mesh, slot: usize) -> f32 {
    let (mut on_model, mut on_texture) = (0.0, 0.0);
    for group in mesh.groups.iter().filter(|group| group.slot == Some(slot) && group.hidden != Hidden::Helper) {
        for &triangle in &mesh.triangles[group.triangles.clone()] {
            on_model += mesh.doubled_area(triangle).length();
            let [a, b, c] = triangle.map(|corner| mesh.uvs[corner as usize]);
            on_texture += (b - a).perp_dot(c - a).abs();
        }
    }
    if on_texture > 0.0 { on_model / on_texture } else { 1.0 }
}

/// The materials of a slot, that of the largest part first.
fn by_area(mesh: &Mesh, slot: usize) -> Vec<String> {
    let mut areas: BTreeMap<&str, f32> = BTreeMap::new();
    for group in mesh.groups.iter().filter(|group| group.slot == Some(slot) && group.hidden != Hidden::Helper) {
        let triangles = &mesh.triangles[group.triangles.clone()];
        let area: f32 = triangles.iter().map(|&triangle| mesh.doubled_area(triangle).length()).sum();
        *areas.entry(&group.material).or_default() += area;
    }
    let mut materials: Vec<_> = areas.into_iter().collect();
    materials.sort_by(|(_, a), (_, b)| b.total_cmp(a));
    materials.into_iter().map(|(material, _)| material.to_owned()).collect()
}

impl Own {
    /// As [`Material::pattern`].
    fn pattern(&self, preset: Option<Preset>, [width, height]: [u32; 2]) -> Option<(Pattern, [f64; 2])> {
        let pattern = preset?.pattern()?;
        // a texel is as large along the texture as down
        let shape = width as f32 / height as f32;
        let metres = [(self.area * shape).sqrt(), (self.area / shape).sqrt()];
        Some((pattern, metres.map(|metres| f64::from((metres / pattern.metres()).round().max(1.0)))))
    }

    /// What the slot gets for what was chosen and the finishes on it, or `None` if nothing changes, and why anything of it is not possible. Each
    /// part is there without those that are not.
    fn material(&self, chosen: SlotMaterial, finishes: &[Finish], size: [u32; 2]) -> (Option<Material>, Vec<String>) {
        let mut problems = Vec::new();
        let (class, pattern) = (chosen.over(&self.class), self.pattern(chosen.preset, size));
        let mut material = Material { class, shine: None, relief: None, heat: None, pattern };
        let has = |does: fn(&Finish) -> bool| finishes.iter().any(does);
        let mut note = |what: &str, error: anyhow::Error| problems.push(format!("no {what}: {error:#}"));
        let shining: Vec<_> = finishes.iter().copied().filter(|finish| !finish.keeps_shine).collect();
        if !shining.is_empty() {
            match Shining::of(&material.class, self.shine.as_ref(), shining) {
                Ok(shining) => material.shine = Some(shining),
                Err(error) => note("shine", error),
            }
        }
        if has(|finish| finish.relief != 0.0) {
            let stage = self.class.class(&format!("stage{BUMPS}")).expect("`check` has seen it");
            let own = laid_out_like_the_paint(stage)
                .and_then(|()| Map::of(stage_texture(&self.class, BUMPS), self.bumps.as_ref()));
            match own {
                Ok(own) => material.relief = Some(own),
                Err(error) => note("relief", error),
            }
        }
        if has(|finish| finish.heat.is_some()) {
            match Map::of(&self.heat.0, self.heat.1.as_ref()) {
                Ok(own) => material.heat = Some(own),
                Err(error) => note("thermal marking", error),
            }
        }
        let Material { shine, relief, heat, .. } = &material;
        let is_other = chosen != SlotMaterial::default() || shine.is_some() || relief.is_some() || heat.is_some();
        (is_other.then_some(material), problems)
    }

    /// `materials`: those of the slot, the one to begin with first.
    fn read(file: impl Fn(&str) -> Result<Vec<u8>>, materials: &[String]) -> Result<Self> {
        let mut own = None;
        let mut others = Vec::new();
        let mut problem = None;
        for path in materials {
            // such as lettering, which the game draws without one
            if path.is_empty() {
                others.push("parts without a material".into());
                continue;
            }
            let class = config::parse(&file(path)?).with_context(|| format!("could not read {path}"))?;
            match check(&class) {
                Ok(()) if own.is_none() => own = Some(class),
                result => {
                    others.push(describe(path, &class));
                    problem = problem.or(result.err().map(|error| error.context(path.clone())));
                }
            }
        }
        match own {
            Some(class) => {
                let read = |path: &str| file(path).map(Arc::new).map_err(|error| format!("{error:#}"));
                let map = |texture: &str| (!texture.starts_with('#')).then(|| read(texture));
                let (shine, bumps) = (map(stage_texture(&class, SHINE_MAP)), map(stage_texture(&class, BUMPS)));
                let heat = class.class(&HEAT.to_lowercase()).and_then(|stage| stage.value("texture"));
                let heat = heat.and_then(Value::as_text).unwrap_or(PLAIN_HEAT).to_owned();
                let heat = (heat.clone(), map(&heat));
                Ok(Self { class, others, shine, bumps, heat, area: 1.0 })
            }
            None => Err(problem.unwrap_or_else(|| anyhow!("the model has no material there"))),
        }
    }
}

fn stage_texture(class: &Class, number: u32) -> &str {
    let stage = class.class(&format!("stage{number}"));
    stage.and_then(|stage| stage.value("texture")).and_then(Value::as_text).unwrap_or_default()
}

/// The mean of a colour's red, green and blue; 0 if it has none.
fn brightness(class: &Class, name: &str) -> f64 {
    let colour = class.value(name).and_then(Value::as_array).unwrap_or_default();
    colour.iter().take(3).filter_map(Value::as_number).sum::<f64>() / 3.0
}

/// How much is reflected straight on, and how much more at the very edge, as Stage6 says: `fresnel(N,K)`, or a plain colour.
fn reflects(texture: &str) -> Result<[f32; 2]> {
    let Some((_, numbers)) = texture.split_once("fresnel(") else {
        return Ok([procedural_colour(texture)?[0], 0.0]);
    };
    let numbers: Option<Vec<f32>> =
        numbers.split(')').next().map(|numbers| numbers.split(',').map_while(|n| n.trim().parse().ok()).collect());
    let Some(&[n, k]) = numbers.as_deref() else { bail!("its {texture} cannot be read") };
    let whole = (n + 1.0).powi(2) + k * k;
    Ok([((n - 1.0).powi(2) + k * k) / whole, 4.0 * n / whole])
}

/// Whether a preset can be made from it.
fn check(class: &Class) -> Result<()> {
    for name in ["pixelshaderid", "vertexshaderid"] {
        let shader = class.value(name).and_then(Value::as_text).unwrap_or_default();
        ensure!(shader.eq_ignore_ascii_case("super"), "its {name} is \"{shader}\"; only \"Super\" can be changed");
    }
    for number in 1..=7 {
        if class.class(&format!("stage{number}")).is_none() {
            bail!("it has no Stage{number}");
        }
    }
    Ok(())
}

/// What the part is, as far as its material tells, and the file's name.
fn describe(path: &str, class: &Class) -> String {
    let file = path.rsplit('\\').next().unwrap_or(path);
    // the helicopters called "Heli_Light" are no lamps
    let name = file.trim_start_matches("heli_light");
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    let emmisive = class.value("emmisive").and_then(Value::as_array).unwrap_or_default();
    let glows = emmisive.iter().take(3).filter_map(Value::as_number).any(|value| value > 0.0);
    let what = if has(&["mirror"]) {
        "mirrors"
    } else if glows || has(&["headlight", "_light", "lights", "lamp", "emit", "beacon"]) {
        "lamps"
    } else if has(&["glass", "window"]) {
        "glass"
    } else {
        "another surface"
    };
    format!("{what} ({file})")
}

/// As the game's own files write them: the reader only keeps lower case.
const NAMES: [&str; 6] =
    ["forcedDiffuse", "specularPower", "PixelShaderID", "VertexShaderID", "uvSource", "useWorldEnvMap"];

fn text(class: &Class) -> String {
    let mut out = String::new();
    write_entries(&mut out, class, 0);
    out
}

fn write_entries(out: &mut String, class: &Class, depth: usize) {
    let indent = "\t".repeat(depth);
    let mut line = |text: String| writeln!(out, "{indent}{text}").expect("a string takes everything");
    for (name, entry) in &class.entries {
        let Entry::Value(value) = entry else { continue };
        let name = NAMES.iter().find(|known| known.eq_ignore_ascii_case(name)).copied().unwrap_or(name);
        let brackets = if matches!(value, Value::Array(_)) { "[]" } else { "" };
        line(format!("{name}{brackets} = {};", value_text(value)));
    }
    for (_, class) in class.classes() {
        writeln!(out, "{indent}class {}\n{indent}{{", class.name).expect("a string takes everything");
        write_entries(out, class, depth + 1);
        writeln!(out, "{indent}}};").expect("a string takes everything");
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::Text(text) => format!("\"{}\"", text.replace('"', "\"\"")),
        // the game has them as 32 bits: more digits would say nothing
        Value::Number(number) => (*number as f32).to_string(),
        Value::Array(values) => format!("{{{}}}", values.iter().map(value_text).collect::<Vec<_>>().join(", ")),
    }
}

#[cfg(test)]
pub mod tests {
    use paint_core::{Brush, Dab, Ink, Stroke, Surface, Tip};

    use super::*;

    fn stage(number: u32, texture: &str) -> (String, Entry) {
        let entries = [("texture", texture), ("uvsource", "tex")];
        let entries = entries.map(|(name, value)| (name.to_owned(), Entry::Value(Value::Text(value.into()))));
        (
            format!("stage{number}"),
            Entry::Class(Class { name: format!("Stage{number}"), base: None, entries: entries.into() }),
        )
    }

    fn material(shader: &str) -> Class {
        let text = |text: &str| Entry::Value(Value::Text(text.into()));
        let mut entries: BTreeMap<_, _> = (1..=7).map(|number| stage(number, &format!("a3\\{number}.paa"))).collect();
        entries.insert("pixelshaderid".into(), text(shader));
        entries.insert("vertexshaderid".into(), text(shader));
        entries.insert("ambient".into(), Entry::Value(grey(f64::from(0.51_f32))));
        entries.insert("emmisive".into(), Entry::Value(grey(0.0)));
        entries.insert("specularpower".into(), text("0.7.0"));
        Class { entries, ..Class::default() }
    }

    /// A dull material whose map is half as strong and a fifth as sharp as it could be, in a slot of 64 x 64.
    pub fn dull() -> Materials {
        let mut class = material("Super");
        let specular = [0.05, 0.1, 0.1, 1.0].map(Value::Number);
        class.entries.insert("specular".into(), Entry::Value(Value::Array(specular.into())));
        class.entries.insert("specularpower".into(), Entry::Value(Value::Number(100.0)));
        let chain = |pixel: Pixel| {
            let image = |side: u32| (vec![pixel; (side * side) as usize], [side; 2]);
            export::images([32, 16, 8, 4, 2, 1].map(image).into())
        };
        let shine = Some(Ok(Arc::new(paa::write_smdi(&chain([255, 128, 51, 255])).unwrap())));
        let bumps = Some(Ok(Arc::new(paa::write_nohq(&chain([128, 128, 255, 255])).unwrap())));
        let heat = ("ti.paa".into(), Some(Ok(Arc::new(paa::write_heat(&chain([250, 50, 90, 100])).unwrap()))));
        let own = Own { class, others: Vec::new(), shine, bumps, heat, area: 9.0 };
        Materials { slots: vec![Some(Ok(own)), None] }
    }

    /// A document with such slots of 64 x 64, and a round spot of this finish in the middle of some of them.
    pub fn with_spots(slots: &[Slot], painted: &[usize], finish: Option<Finish>) -> Document {
        let slot = |slot: &Slot| {
            let grey = vec![[90, 90, 90, 255]; 64 * 64];
            paint_core::Slot::new(slot.selection.clone(), [64; 2], grey).unwrap().of(slot.origin.clone(), slot.number)
        };
        let mut document = Document::new(slots.iter().map(slot).collect());
        let surface = Surface::flat(&vec![[64; 2]; slots.len()]);
        for &slot in painted {
            let (centre, axes) = (glam::Vec3::new(32.0, 32.0, 0.0), [glam::Vec3::X, glam::Vec3::Y]);
            let triangles = vec![2 * slot, 2 * slot + 1];
            let dab = Dab { centre, normal: glam::Vec3::Z, axes, radius: 12.0, opacity: 1.0, triangles };
            let mut stroke = Stroke::new(0, Brush { tip: Tip::Round { hardness: 1.0 }, opacity: 1.0 });
            stroke.add(&mut document, &surface, &[dab], Ink::Colour([255, 0, 0]));
            stroke.finish(&mut document);
        }
        document.change_layer(0, |layer| layer.finish = finish);
        document.commit();
        document
    }

    /// The two slots of a class, and a document with a spot on the first.
    pub fn with_a_spot(finish: Option<Finish>) -> (Vec<Slot>, Document) {
        let slot = |number: usize| Slot {
            origin: paint_core::Origin { key: number.to_string(), class: "A_F".into(), number },
            number: Some(number),
            selection: format!("camo{number}"),
            texture: String::new(),
            empty_in_game: false,
            triangles: 2,
            unpaintable: None,
        };
        let slots: Vec<_> = (0..2).map(slot).collect();
        let document = with_spots(&slots, &[0], finish);
        (slots, document)
    }

    /// What is to be sent of them for a slot with the dull material.
    pub fn of_a_spot(slots: &[Slot], document: &Document) -> ToSend {
        dull().to_send(slots, document)
    }

    pub fn made_of(preset: Preset) -> SlotMaterial {
        SlotMaterial { preset: Some(preset), glow: false }
    }

    fn at_me(ending: &str) -> String {
        format!(r"C:\me\{ending}.paa")
    }

    fn endings(files: &Files) -> Vec<&str> {
        files.textures.iter().map(|map| map.ending).collect()
    }

    fn image(file: &[u8]) -> Image {
        Paa::parse(file).unwrap().decode(0).unwrap()
    }

    /// What the first slot gets.
    fn files(slots: &[Slot], document: &Document) -> Files {
        let sent = of_a_spot(slots, document);
        assert!(sent.problems.is_empty());
        sent.materials[0].2.as_ref().unwrap().files(document, 0).unwrap()
    }

    #[test]
    fn relief_and_heat_have_maps_of_their_own() {
        let finish = Finish { relief: 1.0, heat: Some(0.8), ..Finish::NONE };
        let (slots, document) = with_a_spot(Some(finish));
        let files = files(&slots, &document);
        let text = files.text(at_me);
        let [MapFile { content: bumps, .. }, MapFile { content: heat, .. }] = files.textures.as_slice() else {
            panic!("two maps in\n{text}")
        };
        for line in [
            "class Stage1\n{\n\ttexture = \"C:\\me\\nohq.paa\";\n\tuvSource = \"tex\";\n};",
            "class StageTI\n{\n\ttexture = \"C:\\me\\ti_ca.paa\";\n};",
            "texture = \"a3\\5.paa\";",
        ] {
            assert!(text.contains(line), "no {line} in\n{text}");
        }
        let at = |file: &[u8], x: usize, y: usize| -> Pixel {
            image(file).rgba[(y * 64 + x) * 4..][..4].try_into().unwrap()
        };
        // the spot is round, 12 texels to each side of the middle, and stands out: its left edge faces left and its upper one up
        let level = at(bumps, 32, 32);
        assert!(level[3].abs_diff(127) < 3 && level[1].abs_diff(128) < 3, "{level:?}");
        let (left, right) = ((19..22).map(|x| at(bumps, x, 32)[3]), (42..46).map(|x| at(bumps, x, 32)[3]));
        assert!(left.max().unwrap() > 180 && right.min().unwrap() < 75, "stored the other way round");
        assert!((19..22).map(|y| at(bumps, 32, y)[1]).min().unwrap() < 75);

        let near = |a: Pixel, b: Pixel| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 9);
        assert!(near(at(heat, 32, 32), [250, 204, 0, 0]), "{:?}", at(heat, 32, 32));
        assert!(near(at(heat, 2, 2), [250, 50, 90, 100]), "{:?}", at(heat, 2, 2));
    }

    #[test]
    fn what_is_impossible_leaves_the_rest() {
        let finish = Finish { relief: 1.0, heat: Some(0.8), ..Finish::ALL[2].1 };
        let (slots, document) = with_a_spot(Some(finish));
        let mut materials = dull();
        materials.slots[0].as_mut().unwrap().as_mut().unwrap().bumps = Some(Err("1.paa is not there".into()));
        let sent = materials.to_send(&slots, &document);
        assert_eq!(sent.problems, ["camo0: no relief: 1.paa is not there"]);
        let files = sent.materials[0].2.as_ref().unwrap().files(&document, 0).unwrap();
        assert_eq!(endings(&files), ["smdi", "ti_ca"]);
    }

    #[test]
    fn a_mirror_leaves_the_rest_as_dull_as_it_was() {
        let (slots, mut document) = with_a_spot(Some(Finish::ALL[4].1));
        choose(&mut document, "0", made_of(Preset::Glossy));
        let files = files(&slots, &document);
        let (text, textures) = (files.text(at_me), &files.textures);
        assert!(text.contains("specular[] = {2, 2, 2, 1};") && text.contains(MIRROR) && text.contains(SURROUNDINGS));
        let image = image(&textures[0].content);
        let strength = |x: usize, y: usize| f64::from(image.rgba[(y * 64 + x) * 4 + 1]) / 255.0 * 2.0;
        assert_eq!(strength(32, 32), 2.0);
        let of = |texture| f64::from(reflects(texture).unwrap()[0]);
        let (now, before) = (strength(2, 2) * of(MIRROR), of("#(ai,64,64,1)fresnel(1.1,0.5)"));
        assert!((now - before).abs() < 0.03, "{now} {before}");
    }

    #[test]
    fn a_pattern_has_its_size_on_the_model() {
        let (slots, mut document) = with_a_spot(None);
        choose(&mut document, "0", made_of(Preset::Metallic([255, 128, 0])));
        let files = files(&slots, &document);
        let text = files.text(at_me);
        // 3 m to each side
        for line in
            ["aside[] = {10, 0, 0};", "up[] = {0, 10, 0};", "specular[] = {1, 0.216, 0, 1};", "class uvTransform"]
        {
            assert!(text.contains(line), "no {line} in\n{text}");
        }
        assert_eq!(endings(&files), ["dt"]);
    }

    #[test]
    fn a_finish_raises_the_ceiling_and_the_rest_stays_as_it_was() {
        let gloss = Finish { alone: true, ..Finish::ALL[2].1 };
        let (slots, document) = with_a_spot(Some(gloss));
        let sent = of_a_spot(&slots, &document);
        let [(0, 0, Some(material))] = sent.materials.as_slice() else { panic!("the slot has one") };
        let files = material.files(&document, 0).unwrap();
        let (text, textures) = (files.text(at_me), &files.textures);
        assert_eq!(textures.len(), 1);
        let image = image(&textures[0].content);
        // 2 x 0.7 x 0.7, and the tint is kept
        for line in [
            "specular[] = {0.49, 0.98, 0.98, 1};",
            "specularPower = 242;",
            "texture = \"C:\\me\\smdi.paa\";",
            "texture = \"a3\\6.paa\";",
        ] {
            assert!(text.contains(line), "no {line} in\n{text}");
        }
        assert!(!text.contains("a3\\5.paa"));
        let in_game = |x: usize, y: usize| {
            let pixel = &image.rgba[(y * 64 + x) * 4..][..4];
            (f64::from(pixel[1]) / 255.0 * 0.98, f64::from(pixel[2]) / 255.0 * 242.0)
        };
        assert_eq!(in_game(32, 32), (0.98, 242.0));
        // DXT1 has 64 steps of green and 32 of blue
        let (strength, sharpness) = in_game(2, 2);
        assert!((strength - 0.1 * 128.0 / 255.0).abs() < 0.98 / 63.0, "{strength}");
        assert!((sharpness - 100.0 * 0.2).abs() < 242.0 / 31.0, "{sharpness}");
        assert!(whole_path(Path::new("live\\1.paa")).is_err(), "the game would not find it");
    }

    #[test]
    fn a_finish_lies_over_the_material_of_the_slot() {
        let (slots, mut document) = with_a_spot(Some(Finish::ALL[0].1));
        choose(&mut document, "0", made_of(Preset::Chrome));
        let files = files(&slots, &document);
        let (text, textures) = (files.text(at_me), &files.textures);
        let image = image(&textures[0].content);
        let at = |x: usize, y: usize| &image.rgba[(y * 64 + x) * 4 + 1..][..2];
        assert_eq!(at(2, 2), [255, 255], "chrome around it");
        assert!(at(32, 32)[0] <= 4 && at(32, 32)[1] <= 12, "{:?}", at(32, 32));
        assert!(text.contains("specular[] = {1.9, 1.9, 1.9, 1};") && text.contains("fresnel(4.6,6.5)"));
    }

    #[test]
    fn no_finish_is_no_material_and_an_impossible_one_says_why() {
        let (slots, document) = with_a_spot(None);
        let sent = of_a_spot(&slots, &document);
        assert!(matches!(sent.materials.as_slice(), [(0, 0, None)]) && sent.problems.is_empty());

        let (slots, document) = with_a_spot(Some(Finish::CUSTOM));
        let sent = |change: fn(&mut Own)| {
            let mut materials = dull();
            change(materials.slots[0].as_mut().unwrap().as_mut().unwrap());
            let sent = materials.to_send(&slots, &document);
            assert!(matches!(sent.materials.as_slice(), [(0, 0, None)]), "the slot keeps the game's own");
            sent.problems.join("")
        };
        let no_number = |own: &mut Own| own.class = material("Super");
        assert!(sent(no_number).starts_with("camo0: "));
        let text = |own: &mut Own| {
            let text = Entry::Value(Value::Text("0.7.0".into()));
            own.class.entries.insert("specularpower".into(), text);
        };
        assert!(sent(text).contains("\"0.7.0\" is no number"));
        let elsewhere = |own: &mut Own| set_stage(&mut own.class, SHINE_MAP, "uvsource", "tex1");
        assert!(sent(elsewhere).contains("tex1"));
        assert!(sent(|own| own.shine = Some(Err("5.paa is not there".into()))).contains("5.paa is not there"));
        let none = Materials { slots: vec![Some(Err(anyhow!("no Super")))] };
        let sent = none.to_send(&slots, &document);
        assert!(sent.materials.is_empty() && sent.problems == ["camo0: no Super"]);
    }

    #[test]
    fn a_preset_changes_the_shine_and_keeps_the_rest() {
        let own = material("Super");
        check(&own).unwrap();
        let chrome = text(&Preset::Chrome.over(&own));
        for line in [
            "specular[] = {1.9, 1.9, 1.9, 1};",
            "specularPower = 280;",
            "diffuse[] = {0.2, 0.2, 0.2, 1};",
            "PixelShaderID = \"Super\";",
            "class Stage1\n{\n\ttexture = \"a3\\1.paa\";\n\tuvSource = \"tex\";\n};",
            "\ttexture = \"#(argb,8,8,3)color(1,1,1,1,SMDI)\";",
            "\ttexture = \"#(ai,64,64,1)fresnel(4.6,6.5)\";",
            "\ttexture = \"a3\\data_f\\env_land_ca.paa\";",
            "\tuseWorldEnvMap = \"true\";",
        ] {
            assert!(chrome.contains(line), "no {line} in\n{chrome}");
        }
        assert!(!chrome.contains("a3\\5.paa") && !chrome.contains("0.7.0"));
        let matte = text(&Preset::Matte.over(&own));
        assert!(matte.contains("ambient[] = {0.51, 0.51, 0.51, 1};") && matte.contains("color(0,0,0,1,CO)"));
    }

    #[test]
    fn a_slot_glows_whatever_it_is_made_of() {
        let (slots, mut document) = with_a_spot(None);
        for (preset, other) in [(None, "a3\\5.paa"), (Some(Preset::Chrome), "fresnel(4.6,6.5)")] {
            choose(&mut document, "0", SlotMaterial { preset, glow: true });
            let files = files(&slots, &document);
            let (text, textures) = (files.text(at_me), &files.textures);
            assert!(text.contains("emmisive[] = {50, 50, 50, 1};") && text.contains(other), "{text}");
            assert!(text.contains("PixelShaderID = \"Super\";") && textures.is_empty());
        }
        let shown =
            |glow| dull().surface(0, [64; 2], SlotMaterial { preset: Some(Preset::Chrome), glow }).unwrap().glow;
        assert_eq!((shown(true), shown(false)), (1.0, 0.0));
    }

    #[test]
    fn what_was_saved_of_a_slot_is_read_again() {
        let (_, mut document) = with_a_spot(None);
        let metallic = Preset::Metallic([1, 2, 3]);
        for chosen_now in [SlotMaterial { preset: Some(metallic), glow: true }, made_of(Preset::Chrome)] {
            choose(&mut document, "0", chosen_now);
            check_notes(&document).unwrap();
            assert_eq!(chosen(&document, "0"), chosen_now);
        }
        choose(&mut document, "0", SlotMaterial::default());
        assert!(document.note("0").is_none());
        // as it was before glow was apart from the presets
        for (note, then) in [
            (serde_json::json!("Glow"), SlotMaterial { preset: None, glow: true }),
            (serde_json::json!("Chrome"), made_of(Preset::Chrome)),
            (serde_json::json!({ "Metallic": [1, 2, 3] }), made_of(metallic)),
        ] {
            document.set_note("0", Some(note));
            check_notes(&document).unwrap();
            assert_eq!(chosen(&document, "0"), then);
        }
        document.set_note("0", Some("Velvet".into()));
        assert!(check_notes(&document).unwrap_err().to_string().contains("Velvet"));
    }

    #[test]
    fn what_cannot_have_a_preset_says_why() {
        let error = |class| check(&class).unwrap_err().to_string();
        assert!(error(material("Multi")).contains("\"Multi\""));
        let mut cut = material("Super");
        cut.entries.remove("stage7");
        assert!(error(cut).contains("Stage7"));
        let problem = |materials: &[&str]| {
            let materials: Vec<_> = materials.iter().map(|&path| path.to_owned()).collect();
            Own::read(|path| bail!("{path} is not there"), &materials).err().unwrap().to_string()
        };
        assert!(problem(&[]).contains("no material"));
        assert!(problem(&[""]).contains("no material"));
        assert!(problem(&["a.rvmat"]).contains("a.rvmat is not there"));
    }

    #[test]
    fn says_what_else_is_in_a_slot() {
        let mut lamp = material("Normal");
        assert_eq!(describe(r"a3\suv\suv_mirror.rvmat", &lamp), "mirrors (suv_mirror.rvmat)");
        assert_eq!(describe(r"a3\heli\heli_light_02_ext.rvmat", &lamp), "another surface (heli_light_02_ext.rvmat)");
        lamp.entries.insert("emmisive".into(), Entry::Value(grey(60_000.0)));
        assert_eq!(describe(r"a3\suv\suv_front.rvmat", &lamp), "lamps (suv_front.rvmat)");
    }
}

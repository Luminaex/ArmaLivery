//! Project files: a zip with `project.json` and one file of raw RGBA pixels per painted tile. The textures under the
//! layers are not in it; they come from the game each time.

use std::collections::BTreeMap;
use std::io::{Read, Seek, Write};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::blend::Blend;
use crate::document::{Document, Layer, Origin, Slot};
use crate::effects::Effects;
use crate::finish::Finish;
use crate::placed::{Content, Placed};
use crate::tiles::{Pixel, TILE_PIXELS, tile_count};

/// Whose projects they are. Each program has its own, as they say nothing to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    /// The program's name, which is in the file.
    pub program: &'static str,
    /// What the program was called before, if projects from then can still be read.
    pub former: Option<&'static str>,
    /// Of the files' names, without the dot.
    pub ending: &'static str,
}

impl Format {
    fn mark(self) -> String {
        format!("{} project", self.program)
    }

    fn is_mark(self, text: &str) -> bool {
        text == self.mark() || self.former.is_some_and(|former| text == format!("{former} project"))
    }
}

const VERSION: u32 = 7;
/// The oldest version that can still be read. It had one layer, without a blend mode, that could not be hidden. Version 2
/// had no effects, texts and pictures, before version 4 all slots were those of one class, and
/// before version 5 each had the very texture that its origin names, where it is now that of the class's colour. Before version 6 all pictures had their own proportions,
/// and before version 7 no layer had a finish, no slot a note, and all texts were set in the usual way.
const OLDEST_VERSION: u32 = 1;
const DESCRIPTION: &str = "project.json";
const TILE_BYTES: usize = TILE_PIXELS * size_of::<Pixel>();

#[derive(Serialize, Deserialize)]
struct Description {
    format: String,
    version: u32,
    class: String,
    slots: Vec<SlotDescription>,
    /// Bottom first.
    layers: Vec<LayerDescription>,
    /// The number of the layer that was worked on. Not in version 1.
    #[serde(default)]
    active: usize,
    /// What the program says of slots, by the keys of their origins. Since version 7.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    notes: BTreeMap<String, Value>,
}

#[derive(Serialize, Deserialize)]
struct SlotDescription {
    name: String,
    width: u32,
    height: u32,
    /// Since version 4.
    #[serde(default)]
    origin: Option<Origin>,
}

#[derive(Serialize, Deserialize)]
struct LayerDescription {
    name: String,
    opacity: f32,
    /// Not in version 1.
    #[serde(default = "yes")]
    visible: bool,
    /// Not in version 1.
    #[serde(default)]
    blend: Blend,
    /// Since version 3.
    #[serde(default)]
    effects: Effects,
    /// Since version 3.
    #[serde(default)]
    object: Option<Placed>,
    /// Since version 7.
    #[serde(default)]
    finish: Option<Finish>,
    /// Only for layers that the program made itself. Programs that do not know it show them all the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mark: Option<String>,
    /// Slot and tile of every painted tile.
    tiles: Vec<(usize, usize)>,
}

/// The largest PNG file that a project may hold. More would only fill the memory.
pub const PICTURE_BYTES: u64 = 256 << 20;
/// Enough for hundreds of layers that are painted all over.
const DESCRIPTION_BYTES: u64 = 512 << 20;

fn yes() -> bool {
    true
}

fn tile_name(layer: usize, slot: usize, tile: usize) -> String {
    format!("layers/{layer}/slot{slot}/tile{tile}.rgba")
}

fn picture_name(layer: usize) -> String {
    format!("layers/{layer}/picture.png")
}

/// `class`: what is open with the document.
pub fn save(format: Format, document: &Document, class: &str, to: impl Write + Seek) -> Result<()> {
    let slot = |slot: &Slot| {
        let ([width, height], origin) = (slot.size(), Some(slot.origin.clone()));
        SlotDescription { name: slot.name.clone(), width, height, origin }
    };
    let layer = |layer: &Arc<Layer>| LayerDescription {
        name: layer.name.clone(),
        opacity: layer.opacity,
        visible: layer.visible,
        blend: layer.blend,
        effects: layer.effects,
        object: layer.object().map(|object| Placed::clone(object)),
        finish: layer.finish,
        mark: layer.mark.clone(),
        tiles: layer.tiles().map(|(slot, tile, _)| (slot, tile)).collect(),
    };
    let description = Description {
        format: format.mark(),
        version: VERSION,
        class: class.into(),
        slots: document.slots().iter().map(slot).collect(),
        layers: document.layers().iter().map(layer).collect(),
        active: document.active(),
        notes: BTreeMap::clone(document.notes()),
    };
    let mut zip = ZipWriter::new(to);
    let options =
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).compression_level(Some(1));
    zip.start_file(DESCRIPTION, options)?;
    zip.write_all(&serde_json::to_vec_pretty(&description)?)?;
    for (index, layer) in document.layers().iter().enumerate() {
        if let Some(Content::Picture(picture)) = layer.object().map(|object| &object.content) {
            zip.start_file(picture_name(index), options)?;
            zip.write_all(&picture.file)?;
        }
        for (slot, tile, pixels) in layer.tiles() {
            zip.start_file(tile_name(index, slot, tile), options)?;
            zip.write_all(pixels.as_flattened())?;
        }
    }
    zip.finish()?;
    Ok(())
}

fn read_description(from: impl Read) -> Result<Description> {
    let mut text = Vec::new();
    from.take(DESCRIPTION_BYTES + 1).read_to_end(&mut text)?;
    ensure!(text.len() as u64 <= DESCRIPTION_BYTES, "it is too large");
    Ok(serde_json::from_slice(&text)?)
}

/// A project file whose description has been read.
pub struct Project<R> {
    zip: ZipArchive<R>,
    description: Description,
}

impl<R: Read + Seek> Project<R> {
    pub fn open(format: Format, from: R) -> Result<Self> {
        let is_none = format!("this is not an {}", format.mark());
        let mut zip = ZipArchive::new(from).with_context(|| format!("{is_none}, or it is damaged"))?;
        let description: Description = read_description(zip.by_name(DESCRIPTION).with_context(|| is_none.clone())?)
            .context("the project's description is damaged")?;
        ensure!(format.is_mark(&description.format), "{is_none}");
        let version = description.version;
        ensure!(
            (OLDEST_VERSION..=VERSION).contains(&version),
            "the project was made by another version of {} (its format is {version}; this one reads {OLDEST_VERSION} to \
             {VERSION})",
            format.program
        );
        Ok(Self { zip, description })
    }

    /// What was open when it was saved.
    pub fn class(&self) -> &str {
        &self.description.class
    }

    /// The slots it was painted on and their sizes; none if they are just those of its class, as they are in older projects.
    pub fn known_slots(&self) -> Vec<(Origin, [u32; 2])> {
        let slots = self.description.slots.iter();
        slots.filter_map(|slot| Some((slot.origin.clone()?, [slot.width, slot.height]))).collect()
    }

    /// The size of a slot it was painted on, if it had one of that name.
    pub fn slot_size(&self, name: &str) -> Option<[u32; 2]> {
        let slot = self.description.slots.iter().find(|slot| slot.name == name)?;
        Some([slot.width, slot.height])
    }

    /// The document, over the textures as they are now: first those of [`Self::known_slots`]. It needs [`Document::set_surface`] before it is looked at.
    pub fn into_document(mut self, slots: Vec<Slot>) -> Result<Document> {
        // an older project knows its slots by name only
        let is_older = self.description.slots.iter().any(|slot| slot.origin.is_none());
        let name_of = |slot: &Slot| if is_older { slot.name.clone() } else { slot.origin.key.clone() };
        let saved = self.description.slots.iter().map(|slot| {
            let origin = slot.origin.as_ref().filter(|_| !is_older);
            (origin.map_or(&slot.name, |origin| &origin.key).clone(), [slot.width, slot.height])
        });
        let saved: Vec<_> = saved.collect();
        let current: Vec<_> = slots.iter().map(|slot| (name_of(slot), slot.size())).collect();
        ensure!(
            saved == current,
            "the class's textures are not those the project was painted on: it has {saved:?}, the game {current:?}"
        );
        let (count, active) = (self.description.layers.len(), self.description.active);
        ensure!(active < count, "the project works on layer {active}, but has {count}");
        let mut layers = Vec::new();
        for (index, saved) in self.description.layers.into_iter().enumerate() {
            let opacity = saved.opacity;
            ensure!((0.0..=1.0).contains(&opacity), "the opacity of {} is {opacity}", saved.name);
            let settings = Layer::empty(saved.name, &slots);
            let mut object = saved.object;
            if let Some(object) = &mut object {
                object.lie.check(slots.len()).with_context(|| format!("\"{}\" cannot be used", settings.name))?;
                if let Some(view) = object.view.as_object_mut() {
                    view.remove("helpers"); // a switch that there was before the first release
                }
                if let Content::Text(text) = &object.content {
                    text.typesetting.check().with_context(|| format!("\"{}\" cannot be used", settings.name))?;
                }
                if let Content::Picture(picture) = &mut object.content {
                    let name = picture_name(index);
                    let file = self.zip.by_name(&name).with_context(|| format!("{name} is missing"))?;
                    let bytes = Arc::make_mut(&mut picture.file);
                    file.take(PICTURE_BYTES + 1)
                        .read_to_end(bytes)
                        .with_context(|| format!("{name} in the project is damaged"))?;
                    ensure!(bytes.len() as u64 <= PICTURE_BYTES, "{name} in the project is too large");
                }
            }
            let (visible, blend, effects, finish) = (saved.visible, saved.blend, saved.effects, saved.finish);
            if let Some(finish) = finish {
                finish.check().with_context(|| format!("\"{}\" cannot be used", settings.name))?;
            }
            // what is left of one that did nothing but glow, which layers no longer do
            let finish = finish.filter(|&finish| finish != Finish::NONE);
            let object = object.map(Arc::new);
            let mark = saved.mark;
            let mut layer = Layer { opacity, visible, blend, effects, finish, mark, object, ..settings };
            for (slot, tile) in saved.tiles {
                let name = tile_name(index, slot, tile);
                let exists = slots.get(slot).is_some_and(|slot| tile < tile_count(slot.size()));
                ensure!(exists, "{name} is not a part of any slot");
                let mut bytes = Vec::with_capacity(TILE_BYTES + 1);
                let file = self.zip.by_name(&name).with_context(|| format!("{name} is missing from the project"))?;
                file.take(TILE_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
                    .with_context(|| format!("{name} in the project is damaged"))?;
                ensure!(bytes.len() == TILE_BYTES, "{name} in the project has the wrong size");
                layer.slots[slot].replace(tile, Some(Arc::new(bytes.as_chunks::<4>().0.to_vec())));
            }
            layers.push(layer);
        }
        Ok(Document::with_layers(slots, layers, active).with_notes(self.description.notes))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use glam::Vec3;

    use super::*;
    use crate::{Brush, Dab, Ink, Stroke, Surface, Tip};

    const FORMAT: Format = Format { program: "ArmaLivery", former: Some("ArmaPaint"), ending: "armalivery" };
    const SIZES: [[u32; 2]; 2] = [[1024, 512], [128, 128]];

    fn slots(base: Pixel) -> Vec<Slot> {
        let slot = |(index, size): (usize, [u32; 2])| {
            Slot::new(format!("camo{index}"), size, vec![base; (size[0] * size[1]) as usize]).unwrap()
        };
        SIZES.into_iter().enumerate().map(slot).collect()
    }

    fn painted() -> Document {
        let mut document = Document::new(slots([50, 60, 70, 255]));
        let surface = Surface::flat(&SIZES);
        for (slot, x) in [(0, 500.0), (1, 60.0)] {
            let mut stroke = Stroke::new(0, Brush { tip: Tip::Round { hardness: 0.2 }, opacity: 0.7 });
            let centre = Vec3::new(x, 70.0, 0.0);
            let triangles = vec![2 * slot, 2 * slot + 1];
            let axes = [Vec3::X, Vec3::Y];
            let dab = Dab { centre, normal: Vec3::Z, axes, radius: 50.0, opacity: 1.0, triangles };
            stroke.add(&mut document, &surface, &[dab], Ink::Colour([250, 128, 3]));
            stroke.finish(&mut document);
        }
        document
    }

    fn saved(document: &Document) -> Vec<u8> {
        let mut file = Cursor::new(Vec::new());
        save(FORMAT, document, "C_Test_F", &mut file).unwrap();
        file.into_inner()
    }

    #[test]
    fn a_project_comes_back_as_it_was_saved() {
        let document = painted();
        let project = Project::open(FORMAT, Cursor::new(saved(&document))).unwrap();
        assert_eq!(project.class(), "C_Test_F");
        assert_eq!((project.slot_size("camo1"), project.slot_size("clan")), (Some(SIZES[1]), None));
        let opened = project.into_document(slots([50, 60, 70, 255])).unwrap();
        assert!((0..2).all(|slot| opened.flatten(slot) == document.flatten(slot)));
        assert!(!opened.has_unsaved_changes() && !opened.can_undo());
        assert_eq!((opened.layers().len(), opened.layers()[0].name.as_str()), (1, "Layer 1"));
    }

    #[test]
    fn layers_come_back_with_their_settings() {
        let mut document = painted();
        document.add_layer();
        document.replace_tile(1, 0, 0, Some(Arc::new(vec![[9, 200, 77, 200]; TILE_PIXELS])));
        document.change_layer(1, |layer| (layer.opacity, layer.blend) = (0.35, Blend::SoftLight));
        let finish = Finish { shine: 0.7, sharpness: 0.123, alone: true, relief: -0.25, ..Finish::CUSTOM };
        document.set_note("camo1", Some(serde_json::json!({ "Metallic": [1, 2, 3] })));
        document.change_layer(1, |layer| layer.finish = Some(finish));
        document.duplicate_layer();
        document.change_layer(2, |layer| (layer.visible, layer.name) = (false, "Stripes, \"côté\"".into()));
        document.add_layer();
        document.select_layer(1);
        document.commit();
        let opened = Project::open(FORMAT, Cursor::new(saved(&document))).unwrap();
        let mut opened = opened.into_document(slots([50, 60, 70, 255])).unwrap();
        let settings = |document: &Document| {
            let layers = document.layers().iter();
            layers
                .map(|l| (l.name.clone(), l.visible, l.opacity, l.blend, l.finish, l.tiles().count()))
                .collect::<Vec<_>>()
        };
        assert_eq!(settings(&opened), settings(&document));
        assert!(opened.notes() == document.notes() && opened.note("camo1").is_some());
        assert_eq!((opened.active(), opened.layers().len()), (1, 4));
        assert!((0..2).all(|slot| opened.flatten(slot) == document.flatten(slot)));
        // what is hidden is in the file as well
        for document in [&mut document, &mut opened] {
            document.change_layer(2, |layer| layer.visible = true);
        }
        assert!(opened.flatten(0) == document.flatten(0));
    }

    #[test]
    fn layers_that_the_program_made_have_their_place_and_are_known_again() {
        let mut document = crate::placed::tests::with_an_object(crate::placed::tests::on_the_right());
        let sizes = crate::placed::tests::SIZES;
        document.select_layer(1);
        let order = ["lines", "rivets"].map(String::from);
        let made = |mark: &str, colour: Pixel| {
            let mut images = vec![Vec::new(); sizes.len()];
            images[0] = vec![colour; (sizes[0][0] * sizes[0][1]) as usize];
            let (mark, name) = (mark.to_owned(), mark.to_uppercase());
            crate::Made { mark, name, opacity: 0.5, blend: Blend::Normal, finish: None, images }
        };
        let names = |document: &Document| document.layers().iter().map(|l| l.name.clone()).collect::<Vec<_>>();
        let before = (names(&document), document.flatten(0));
        document.put_made(vec![made("rivets", [255; 4])], &order);
        document.put_made(vec![made("lines", [0, 0, 0, 255])], &order);
        document.commit();
        assert_eq!(names(&document), [&before.0[0], "LINES", "RIVETS", &before.0[1]]);
        assert_eq!(document.active(), 3, "the same layer is the active one");
        assert!(document.flatten(0) != before.1 && document.flatten_own(0) == before.1);

        // again, on a layer that was given other settings and another name, and hidden
        document.change_layer(1, |layer| (layer.name, layer.opacity, layer.visible) = ("Mine".into(), 0.25, false));
        document.put_made(vec![made("lines", [9, 9, 9, 255])], &order);
        document.commit();
        let layer = &document.layers()[1];
        assert!(layer.name == "Mine" && layer.opacity == 0.25 && layer.visible && document.layers().len() == 4);

        let slots = || {
            sizes.map(|size| {
                Slot::new("camo".into(), size, vec![[100, 100, 100, 255]; (size[0] * size[1]) as usize]).unwrap()
            })
        };
        let keyed = || {
            let of =
                |(n, slot): (usize, Slot)| slot.of(Origin { key: format!("camo{n}"), ..Origin::default() }, Some(n));
            slots().into_iter().enumerate().map(of).collect::<Vec<_>>()
        };
        document.set_slots(keyed());
        let opened = Project::open(FORMAT, Cursor::new(saved(&document))).unwrap();
        let mut opened = opened.into_document(keyed()).unwrap();
        assert_eq!((opened.marked("lines"), opened.marked("rivets"), opened.marked("seams")), (Some(1), Some(2), None));
        opened.select_layer(1);
        opened.duplicate_layer();
        assert_eq!(opened.layers().iter().filter(|layer| layer.mark.is_some()).count(), 2, "a copy is the user's");
        opened.undo();
        opened.delete_made(&order);
        opened.commit();
        assert_eq!((names(&opened), opened.active()), (before.0.clone(), 0));
        opened.undo();
        assert_eq!(opened.layers().len(), 4);
    }

    #[test]
    fn a_finish_that_cannot_be_is_an_error() {
        let mut document = painted();
        document.change_layer(0, |layer| layer.finish = Some(Finish { shine: 7.0, ..Finish::CUSTOM }));
        document.commit();
        let project = Project::open(FORMAT, Cursor::new(saved(&document))).unwrap();
        let error = format!("{:#}", project.into_document(slots([0; 4])).err().unwrap());
        assert!(error.contains("Layer 1") && error.contains("shine of 7"), "{error}");
    }

    #[test]
    fn slots_of_other_variants_come_back() {
        let of = |mut slots: Vec<Slot>, keys: [&str; 2]| -> Vec<Slot> {
            slots.truncate(keys.len());
            let origin = |key: &str, number| Origin { key: key.into(), class: "Truck_F".into(), number };
            let named = |(number, (slot, key)): (usize, (Slot, &str))| slot.of(origin(key, number), None);
            slots.into_iter().zip(keys).enumerate().map(named).collect()
        };
        let mut document = painted();
        document.set_slots(of(slots([50, 60, 70, 255]), ["camo0", "camo1"]));
        let file = saved(&document);
        let open = || Project::open(FORMAT, Cursor::new(file.clone())).unwrap();
        let known = open().known_slots();
        assert_eq!(
            known.iter().map(|(origin, size)| (origin.key.as_str(), origin.number, *size)).collect::<Vec<_>>(),
            [("camo0", 0, SIZES[0]), ("camo1", 1, SIZES[1])]
        );
        let opened = open().into_document(of(slots([50, 60, 70, 255]), ["camo0", "camo1"])).unwrap();
        assert!((0..2).all(|slot| opened.is_painted(slot) && opened.flatten(slot) == document.flatten(slot)));
        // it goes by the texture, not by what the slot is called
        let error = open().into_document(of(slots([50, 60, 70, 255]), ["camo0", "other"])).err().unwrap();
        assert!(error.to_string().contains("other"), "{error:#}");
    }

    #[test]
    fn texts_pictures_and_effects_come_back_and_can_still_be_changed() {
        use crate::placed::tests::{SIZES, a_box, on_the_right, with_an_object};
        use crate::{OutlineEffect, ShadowEffect, Text, TextAlign, Typesetting};
        let mut document = with_an_object(crate::Lie { stretch: 1.7, ..on_the_right() });
        document.change_layer(1, |layer| {
            layer.effects = Effects {
                outline: Some(OutlineEffect { colour: [1, 2, 3], width: 0.0123 }),
                shadow: Some(ShadowEffect { opacity: 0.77, ..Default::default() }),
                hue: -33.3,
                ..Default::default()
            }
        });
        document.commit();
        let (mut text, rendered) = crate::placed::tests::object(crate::Lie { turn: 0.1, ..on_the_right() });
        let (font, words) = ("Arial".into(), "G-ÄBC\nzwei".into());
        let typesetting =
            Typesetting { letter_spacing: 0.25, line_spacing: 0.7, slant: -12.5, align: TextAlign::Right };
        let words = Text { text: words, font, bold: true, italic: false, colour: [9, 8, 7], typesetting };
        text.content = Content::Text(words.clone());
        document.add_object("G-ÄBC".into(), text, rendered);
        document.commit();

        let slots = || {
            SIZES
                .map(|size| {
                    Slot::new("camo".into(), size, vec![[100, 100, 100, 255]; (size[0] * size[1]) as usize]).unwrap()
                })
                .to_vec()
        };
        let file = saved(&document);
        let mut opened = Project::open(FORMAT, Cursor::new(file.clone())).unwrap().into_document(slots()).unwrap();
        opened.set_surface(Arc::new(a_box()));
        assert!((0..3).all(|slot| opened.flatten(slot) == document.flatten(slot)));
        for (a, b) in opened.layers().iter().zip(document.layers()) {
            assert_eq!((&a.name, a.object(), a.effects), (&b.name, b.object(), b.effects));
        }
        assert!(!opened.has_unsaved_changes() && !opened.can_undo());

        // before version 6 nothing said how it is stretched
        let mut lie = serde_json::to_value(on_the_right()).unwrap();
        lie.as_object_mut().unwrap().remove("stretch").unwrap();
        assert_eq!(serde_json::from_value::<crate::Lie>(lie).unwrap(), on_the_right());

        // and before version 7 nothing how a text is set
        let mut older = serde_json::to_value(&words).unwrap();
        older.as_object_mut().unwrap().remove("typesetting").unwrap();
        let usual = Typesetting::default();
        assert_eq!(serde_json::from_value::<Text>(older).unwrap(), Text { typesetting: usual, ..words.clone() });

        // what an older program kept about its view
        let mut older = crate::Placed::clone(document.layers()[1].object().unwrap());
        older.view = serde_json::json!({ "helpers": false, "glass": true });
        document.change_object(1, older, crate::Rendered { tiles: Vec::new(), is_shared: false });
        let opened = Project::open(FORMAT, Cursor::new(saved(&document))).unwrap().into_document(slots()).unwrap();
        assert_eq!(opened.layers()[1].object().unwrap().view, serde_json::json!({ "glass": true }));

        // letters further apart than they can be
        let mut apart = crate::Placed::clone(document.layers()[2].object().unwrap());
        apart.content = Content::Text(Text { typesetting: Typesetting { letter_spacing: 99.0, ..usual }, ..words });
        document.change_object(2, apart, crate::Rendered { tiles: Vec::new(), is_shared: false });
        let error = Project::open(FORMAT, Cursor::new(saved(&document))).unwrap().into_document(slots()).err().unwrap();
        assert!(format!("{error:#}").contains("letter spacing of 99"), "{error:#}");

        // one that lies on a slot the class does not have
        let Content::Picture(_) = &document.layers()[1].object().unwrap().content else { panic!() };
        let mut nowhere = crate::Placed::clone(document.layers()[1].object().unwrap());
        nowhere.lie.slot = Some(7);
        let nothing = crate::Rendered { tiles: Vec::new(), is_shared: false };
        document.change_object(1, nowhere, nothing);
        let error = Project::open(FORMAT, Cursor::new(saved(&document))).unwrap().into_document(slots()).err().unwrap();
        assert!(format!("{error:#}").contains("Crest"), "{error:#}");
    }

    /// The file was written by the program as it was in phase 2, with the same strokes as in `painted`.
    #[test]
    fn a_project_from_phase_2_still_opens() {
        let file = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/phase2.armapaint"));
        let project = Project::open(FORMAT, Cursor::new(file.as_slice())).unwrap();
        let description = &project.description;
        assert_eq!(
            (description.version, description.format.as_str(), project.class()),
            (1, "ArmaPaint project", "C_Test_F")
        );
        let opened = project.into_document(slots([50, 60, 70, 255])).unwrap();
        let expected = painted();
        assert!((0..2).all(|slot| opened.is_painted(slot) && opened.flatten(slot) == expected.flatten(slot)));
        let [layer] = opened.layers() else { panic!("not one layer") };
        assert_eq!((layer.name.as_str(), layer.visible, layer.opacity), ("Layer 1", true, 1.0));
        assert_eq!((layer.blend, opened.active()), (Blend::Normal, 0));
    }

    #[test]
    fn the_game_texture_is_not_in_the_file() {
        // over another texture the unpainted part shows that one
        let file = saved(&painted());
        let opened = Project::open(FORMAT, Cursor::new(file)).unwrap().into_document(slots([1, 2, 3, 255])).unwrap();
        assert_eq!(opened.flatten(0)[0], [1, 2, 3, 255]);
        let tiles = opened.layers()[0].slots.iter().map(|tiles| tiles.existing().count()).collect::<Vec<_>>();
        assert_eq!(tiles, [2, 1]);
    }

    #[test]
    fn a_program_only_opens_its_own() {
        let other = Format { program: "Other", former: None, ending: "other" };
        let error = Project::open(other, Cursor::new(saved(&painted()))).err().unwrap();
        assert_eq!(error.to_string(), "this is not an Other project");
    }

    #[test]
    fn a_description_that_would_fill_the_memory_is_refused() {
        let error = read_description(std::io::repeat(b' ')).err().unwrap();
        assert!(error.to_string().contains("too large"));
    }

    #[test]
    fn other_textures_and_damaged_files_are_errors() {
        let file = saved(&painted());
        let open = |file: &[u8]| Project::open(FORMAT, Cursor::new(file.to_vec()));
        let mut fewer = slots([0; 4]);
        fewer.pop();
        assert!(open(&file).unwrap().into_document(fewer).err().unwrap().to_string().contains("textures"));
        assert!(open(&file[..file.len() / 2]).is_err());
        assert!(open(b"hello").is_err());
        let mut damaged = file.clone();
        let middle = file.len() / 2;
        damaged[middle..middle + 40].fill(0x55);
        assert!(open(&damaged).unwrap().into_document(slots([0; 4])).is_err());
    }
}

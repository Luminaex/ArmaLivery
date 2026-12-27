//! Project files: a zip with `project.json` and one file of raw RGBA pixels per painted tile. The textures under the
//! layers are not in it; they come from the game each time.

use std::io::{Read, Seek, Write};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::blend::Blend;
use crate::document::{Document, Layer, Slot};
use crate::tiles::{Pixel, TILE_PIXELS, tile_count};

const FORMAT: &str = "ArmaPaint project";
const VERSION: u32 = 2;
/// The oldest version that can still be read. It had one layer, without a blend mode, that could not be hidden.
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
}

#[derive(Serialize, Deserialize)]
struct SlotDescription {
    name: String,
    width: u32,
    height: u32,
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
    /// Slot and tile of every painted tile.
    tiles: Vec<(usize, usize)>,
}

fn yes() -> bool {
    true
}

fn tile_name(layer: usize, slot: usize, tile: usize) -> String {
    format!("layers/{layer}/slot{slot}/tile{tile}.rgba")
}

/// `class`: what the document was painted on.
pub fn save(document: &Document, class: &str, to: impl Write + Seek) -> Result<()> {
    let slot = |slot: &Slot| SlotDescription { name: slot.name.clone(), width: slot.size()[0], height: slot.size()[1] };
    let layer = |layer: &Arc<Layer>| LayerDescription {
        name: layer.name.clone(),
        opacity: layer.opacity,
        visible: layer.visible,
        blend: layer.blend,
        tiles: layer.tiles().map(|(slot, tile, _)| (slot, tile)).collect(),
    };
    let description = Description {
        format: FORMAT.into(),
        version: VERSION,
        class: class.into(),
        slots: document.slots().iter().map(slot).collect(),
        layers: document.layers().iter().map(layer).collect(),
        active: document.active(),
    };
    let mut zip = ZipWriter::new(to);
    let options =
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).compression_level(Some(1));
    zip.start_file(DESCRIPTION, options)?;
    zip.write_all(&serde_json::to_vec_pretty(&description)?)?;
    for (index, layer) in document.layers().iter().enumerate() {
        for (slot, tile, pixels) in layer.tiles() {
            zip.start_file(tile_name(index, slot, tile), options)?;
            zip.write_all(pixels.as_flattened())?;
        }
    }
    zip.finish()?;
    Ok(())
}

/// A project file whose description has been read.
pub struct Project<R> {
    zip: ZipArchive<R>,
    description: Description,
}

impl<R: Read + Seek> Project<R> {
    pub fn open(from: R) -> Result<Self> {
        let mut zip = ZipArchive::new(from).context("this is not an ArmaPaint project, or it is damaged")?;
        let description: Description =
            serde_json::from_reader(zip.by_name(DESCRIPTION).context("this is not an ArmaPaint project")?)
                .context("the project's description is damaged")?;
        ensure!(description.format == FORMAT, "this is not an ArmaPaint project");
        let version = description.version;
        ensure!(
            (OLDEST_VERSION..=VERSION).contains(&version),
            "the project was made by another version of ArmaPaint (its format is {version}; this one reads \
             {OLDEST_VERSION} to {VERSION})"
        );
        Ok(Self { zip, description })
    }

    /// What it was painted on.
    pub fn class(&self) -> &str {
        &self.description.class
    }

    /// The document, over the class's textures as they are now.
    pub fn into_document(mut self, slots: Vec<Slot>) -> Result<Document> {
        let saved: Vec<_> = self.description.slots.iter().map(|slot| (&slot.name, [slot.width, slot.height])).collect();
        let current: Vec<_> = slots.iter().map(|slot| (&slot.name, slot.size())).collect();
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
            let mut layer = Layer { opacity, visible: saved.visible, blend: saved.blend, ..settings };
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
        Ok(Document::with_layers(slots, layers, active))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use glam::Vec3;

    use super::*;
    use crate::{Brush, Dab, Ink, Stroke, Surface, Tip};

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
        save(document, "C_Test_F", &mut file).unwrap();
        file.into_inner()
    }

    #[test]
    fn a_project_comes_back_as_it_was_saved() {
        let document = painted();
        let project = Project::open(Cursor::new(saved(&document))).unwrap();
        assert_eq!(project.class(), "C_Test_F");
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
        document.duplicate_layer();
        document.change_layer(2, |layer| (layer.visible, layer.name) = (false, "Stripes, \"côté\"".into()));
        document.add_layer();
        document.select_layer(1);
        document.commit();
        let opened = Project::open(Cursor::new(saved(&document))).unwrap();
        let mut opened = opened.into_document(slots([50, 60, 70, 255])).unwrap();
        let settings = |document: &Document| {
            let layers = document.layers().iter();
            layers.map(|l| (l.name.clone(), l.visible, l.opacity, l.blend, l.tiles().count())).collect::<Vec<_>>()
        };
        assert_eq!(settings(&opened), settings(&document));
        assert_eq!((opened.active(), opened.layers().len()), (1, 4));
        assert!((0..2).all(|slot| opened.flatten(slot) == document.flatten(slot)));
        // what is hidden is in the file as well
        for document in [&mut document, &mut opened] {
            document.change_layer(2, |layer| layer.visible = true);
        }
        assert!(opened.flatten(0) == document.flatten(0));
    }

    /// The file was written by the program as it was in phase 2, with the same strokes as in `painted`.
    #[test]
    fn a_project_from_phase_2_still_opens() {
        let file = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/phase2.armapaint"));
        let project = Project::open(Cursor::new(file.as_slice())).unwrap();
        assert_eq!((project.description.version, project.class()), (1, "C_Test_F"));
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
        let opened = Project::open(Cursor::new(file)).unwrap().into_document(slots([1, 2, 3, 255])).unwrap();
        assert_eq!(opened.flatten(0)[0], [1, 2, 3, 255]);
        let tiles = opened.layers()[0].slots.iter().map(|tiles| tiles.existing().count()).collect::<Vec<_>>();
        assert_eq!(tiles, [2, 1]);
    }

    #[test]
    fn other_textures_and_damaged_files_are_errors() {
        let file = saved(&painted());
        let open = |file: &[u8]| Project::open(Cursor::new(file.to_vec()));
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

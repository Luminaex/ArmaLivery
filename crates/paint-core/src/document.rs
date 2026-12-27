//! What is being painted: the game's textures at the bottom, layers above them, and the steps to undo.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use anyhow::{Result, ensure};
use rayon::prelude::*;

use crate::blend::{Blend, composite};
use crate::cutout::Cutout;
use crate::selection::Selection;
use crate::tiles::{Area, Pixel, TILE, TILE_PIXELS, Tile, Tiles, area_of, tile_count, tiles_across};

/// Undo keeps at most this much, but always the last step.
const UNDO_BYTES: usize = 1 << 30;
const MAX_SIDE: u32 = 8192;

/// A copy is cheap: pixels are shared until one of the two changes them.
///
/// Every change goes into the document at once. [`Document::commit`] makes all changes since the last one a single step to
/// undo.
#[derive(Clone)]
pub struct Document {
    slots: Vec<Slot>,
    stack: Stack,
    /// The layers before the changes that are not a step yet.
    pending: Option<Stack>,
    /// Slot and tile of what may look different since [`Document::take_changed`].
    changed: BTreeSet<(usize, usize)>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    undo_limit: usize,
    /// Which version of the document this is, and which one is saved, if any.
    version: u64,
    saved_version: Option<u64>,
    newest_version: u64,
}

/// One texture that the layers lie on.
#[derive(Clone)]
pub struct Slot {
    pub name: String,
    size: [u32; 2],
    base: Arc<Vec<Pixel>>,
}

/// A copy shares the layers, and changed layers still share their unchanged tiles.
#[derive(Clone)]
struct Stack {
    /// Bottom first, never empty.
    layers: Vec<Arc<Layer>>,
    /// The layer that tools work on.
    active: usize,
    /// What tools may change; `None` when that is everything.
    selection: Option<Arc<Selection>>,
}

#[derive(Clone)]
pub struct Layer {
    pub name: String,
    pub visible: bool,
    /// 0 to 1.
    pub opacity: f32,
    pub blend: Blend,
    /// One per slot.
    pub(crate) slots: Vec<Tiles>,
}

/// The layers as they were before an action (or after it, once undone).
#[derive(Clone)]
struct Step {
    stack: Stack,
    version: u64,
    /// Pixels that only this step keeps.
    bytes: usize,
}
impl Slot {
    /// `base`: the texture under the layers, rows from the top. It is never saved.
    pub fn new(name: String, size: [u32; 2], base: Vec<Pixel>) -> Result<Self> {
        let [width, height] = size;
        ensure!(
            size.iter().all(|side| side.is_power_of_two() && *side <= MAX_SIDE),
            "the texture of {name} is {width} x {height}; sides must be powers of two up to {MAX_SIDE}"
        );
        ensure!(base.len() == width as usize * height as usize, "the texture of {name} has the wrong number of pixels");
        Ok(Self { name, size, base: Arc::new(base) })
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Whether the texture under the layers has pixels that are not opaque.
    pub fn is_transparent(&self) -> bool {
        self.base.iter().any(|pixel| pixel[3] < 255)
    }
}

impl Layer {
    pub(crate) fn empty(name: String, slots: &[Slot]) -> Self {
        let slots = slots.iter().map(|slot| Tiles::new(slot.size)).collect();
        Self { name, visible: true, opacity: 1.0, blend: Blend::Normal, slots }
    }

    /// Whether what is painted on it can be seen at all.
    pub fn is_shown(&self) -> bool {
        self.visible && self.opacity > 0.0
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    fn is_like(&self, other: &Self) -> bool {
        (self.visible, self.opacity, self.blend) == (other.visible, other.opacity, other.blend)
    }

    /// Slot, number and content of every tile.
    pub(crate) fn tiles(&self) -> impl Iterator<Item = (usize, usize, &Tile)> {
        self.slots
            .iter()
            .enumerate()
            .flat_map(|(slot, tiles)| tiles.existing().map(move |(number, tile)| (slot, number, tile)))
    }

    /// Slot and number of the tiles that are not one and the same in both layers.
    fn different_tiles(&self, other: &Self) -> Vec<(usize, usize)> {
        let tiles = self.slots.iter().zip(&other.slots).enumerate();
        tiles.flat_map(|(slot, (a, b))| a.different(b).map(move |tile| (slot, tile))).collect()
    }
}

impl Stack {
    fn has_same_selection(&self, other: &Self) -> bool {
        match (&self.selection, &other.selection) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.is_same(b),
            (None, None) => true,
            _ => false,
        }
    }

    fn has_same_layers(&self, other: &Self) -> bool {
        let same = |(a, b): (&Arc<Layer>, &Arc<Layer>)| {
            Arc::ptr_eq(a, b) || a.name == b.name && a.is_like(b) && a.different_tiles(b).is_empty()
        };
        self.layers.len() == other.layers.len() && self.layers.iter().zip(&other.layers).all(same)
    }

    /// The tiles that may look different; some may turn out not to.
    fn visible_differences(&self, other: &Self) -> Vec<(usize, usize)> {
        let (mut a, mut b) = (self.layers.as_slice(), other.layers.as_slice());
        while let ([first_a, rest_a @ ..], [first_b, rest_b @ ..]) = (a, b)
            && Arc::ptr_eq(first_a, first_b)
        {
            (a, b) = (rest_a, rest_b);
        }
        while let ([rest_a @ .., last_a], [rest_b @ .., last_b]) = (a, b)
            && Arc::ptr_eq(last_a, last_b)
        {
            (a, b) = (rest_a, rest_b);
        }
        if let ([a], [b]) = (a, b)
            && a.is_like(b)
        {
            return if a.is_shown() { a.different_tiles(b) } else { Vec::new() };
        }
        let shown = a.iter().chain(b).filter(|layer| layer.is_shown());
        shown.flat_map(|layer| layer.tiles().map(|(slot, tile, _)| (slot, tile))).collect()
    }

    /// The size of the pixels that `other` does not have.
    fn bytes_beside(&self, other: &Self) -> usize {
        let changed = |layer: &&Arc<Layer>| !other.layers.iter().any(|o| Arc::ptr_eq(o, layer));
        let mut own: HashSet<_> = self
            .layers
            .iter()
            .filter(changed)
            .flat_map(|layer| layer.tiles())
            .map(|(.., tile)| Arc::as_ptr(tile))
            .collect();
        if !own.is_empty() {
            for (.., tile) in other.layers.iter().flat_map(|layer| layer.tiles()) {
                own.remove(&Arc::as_ptr(tile));
            }
        }
        let selected = self.selection.as_ref().map_or(0, |own| own.bytes_beside(other.selection.as_deref()));
        own.len() * TILE_PIXELS * size_of::<Pixel>() + selected
    }
}

impl Document {
    /// One empty layer over the slots' textures.
    pub fn new(slots: Vec<Slot>) -> Self {
        let layer = Layer::empty("Layer 1".into(), &slots);
        Self::with_layers(slots, vec![layer], 0)
    }

    pub(crate) fn with_layers(slots: Vec<Slot>, layers: Vec<Layer>, active: usize) -> Self {
        assert!(active < layers.len());
        let all = slots.iter().enumerate().flat_map(|(s, slot)| (0..tile_count(slot.size)).map(move |t| (s, t)));
        Self {
            changed: all.collect(),
            slots,
            stack: Stack { layers: layers.into_iter().map(Arc::new).collect(), active, selection: None },
            pending: None,
            undo: Vec::new(),
            redo: Vec::new(),
            undo_limit: UNDO_BYTES,
            version: 0,
            saved_version: Some(0),
            newest_version: 0,
        }
    }

    pub fn slots(&self) -> &[Slot] {
        &self.slots
    }

    /// Bottom first; there is always at least one.
    pub fn layers(&self) -> &[Arc<Layer>] {
        &self.stack.layers
    }

    /// The number of the layer that tools work on.
    pub fn active(&self) -> usize {
        self.stack.active
    }

    /// Choosing a layer is not a change to undo or save.
    pub fn select_layer(&mut self, layer: usize) {
        assert!(layer < self.stack.layers.len());
        self.stack.active = layer;
    }

    /// Whether there is something on the slot that can be seen.
    pub fn is_painted(&self, slot: usize) -> bool {
        self.stack.layers.iter().any(|layer| layer.is_shown() && layer.slots[slot].existing().next().is_some())
    }

    pub fn has_unsaved_changes(&self) -> bool {
        self.pending.is_some() || self.saved_version != Some(self.version)
    }

    /// Whether every change is part of a step, so that nothing is being painted or dragged.
    pub fn is_settled(&self) -> bool {
        self.pending.is_none()
    }

    /// Which state of the document this is; undo returns to earlier ones.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Tells the document that `version` of it is safely on disk.
    pub fn mark_saved(&mut self, version: u64) {
        self.saved_version = Some(version);
    }

    /// Tells the document that no version of it is in a file of the user's.
    pub fn mark_unsaved(&mut self) {
        self.saved_version = None;
    }

    pub(crate) fn take_changed(&mut self) -> Vec<(usize, usize)> {
        std::mem::take(&mut self.changed).into_iter().collect()
    }

    /// Puts content into one tile.
    pub(crate) fn replace_tile(&mut self, layer: usize, slot: usize, tile: usize, content: Option<Tile>) {
        self.pending.get_or_insert_with(|| self.stack.clone());
        let layer = Arc::make_mut(&mut self.stack.layers[layer]);
        layer.slots[slot].replace(tile, content);
        if layer.is_shown() {
            self.changed.insert((slot, tile));
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut Stack)) {
        let before = self.stack.clone();
        change(&mut self.stack);
        self.changed.extend(before.visible_differences(&self.stack));
        self.pending.get_or_insert(before);
    }

    /// What tools may change; `None` when that is everything.
    pub fn selection(&self) -> Option<&Arc<Selection>> {
        self.stack.selection.as_ref()
    }

    /// Selects something else, as a step to undo. A selection is not saved, so it leaves nothing to save either.
    pub fn select(&mut self, selection: Option<Selection>) {
        self.commit();
        self.change(|stack| stack.selection = selection.map(Arc::new));
        self.commit();
    }

    /// Together with other changes, in one step.
    pub(crate) fn change_selection(&mut self, selection: Option<Selection>) {
        self.change(|stack| stack.selection = selection.map(Arc::new));
    }

    /// Makes the changes since the last commit one step to undo, unless they came to nothing.
    pub fn commit(&mut self) {
        let Some(before) = self.pending.take() else { return };
        let is_only_selection = before.has_same_layers(&self.stack);
        if is_only_selection && before.has_same_selection(&self.stack) {
            return;
        }
        self.redo.clear();
        self.undo.push(Step { bytes: before.bytes_beside(&self.stack), stack: before, version: self.version });
        if !is_only_selection {
            self.newest_version += 1;
            self.version = self.newest_version;
        }
        let mut bytes: usize = self.undo.iter().map(|step| step.bytes).sum();
        while bytes > self.undo_limit && self.undo.len() > 1 {
            bytes -= self.undo.remove(0).bytes;
        }
    }

    /// A new, empty layer above the active one.
    pub fn add_layer(&mut self) {
        let layer = Layer::empty(self.free_name(), &self.slots);
        self.insert_layer(layer);
    }

    fn free_name(&self) -> String {
        let is_free = |name: &String| self.stack.layers.iter().all(|layer| layer.name != *name);
        let mut names = (self.stack.layers.len() + 1..).map(|number| format!("Layer {number}"));
        names.find(is_free).unwrap_or_default() // the numbers do not run out
    }

    /// Puts a cut-out of this document on a new layer above the active one, where it was, and selects nothing.
    pub fn paste(&mut self, cutout: &Cutout) {
        self.commit();
        let layer = cutout.layer(self.free_name());
        self.change(|stack| {
            stack.active += 1;
            stack.layers.insert(stack.active, Arc::new(layer));
            stack.selection = None;
        });
        self.commit();
    }

    pub fn duplicate_layer(&mut self) {
        let layer = &self.stack.layers[self.stack.active];
        self.insert_layer(Layer { name: format!("{} copy", layer.name), ..Layer::clone(layer) });
    }

    /// Above the active one, whose place it takes.
    fn insert_layer(&mut self, layer: Layer) {
        self.commit();
        self.change(|stack| {
            stack.active += 1;
            stack.layers.insert(stack.active, Arc::new(layer));
        });
        self.commit();
    }

    pub fn can_delete_layer(&self) -> bool {
        self.stack.layers.len() > 1
    }

    /// Deletes the active layer; the one below it becomes active.
    pub fn delete_layer(&mut self) {
        assert!(self.can_delete_layer(), "the last layer stays");
        self.commit();
        self.change(|stack| {
            stack.layers.remove(stack.active);
            stack.active = stack.active.saturating_sub(1);
        });
        self.commit();
    }

    /// Moves a layer to where another one is now, and makes it the active one.
    pub fn move_layer(&mut self, from: usize, to: usize) {
        self.commit();
        self.change(|stack| {
            let layer = stack.layers.remove(from);
            stack.layers.insert(to, layer);
            stack.active = to;
        });
        self.commit();
    }

    /// Changes a layer's name or how it is shown. A step only after [`Document::commit`], so that dragging a slider is one.
    pub fn change_layer(&mut self, layer: usize, change: impl FnOnce(&mut Layer)) {
        self.change(|stack| change(Arc::make_mut(&mut stack.layers[layer])));
    }

    /// The active layer can be merged into a normal one below it, when both can be seen. With another blend mode below
    /// there is no single layer that looks like the two.
    pub fn can_merge_down(&self) -> bool {
        let Stack { layers, active, .. } = &self.stack;
        *active > 0 && {
            let (above, below) = (&layers[*active], &layers[*active - 1]);
            above.is_shown() && below.is_shown() && below.blend == Blend::Normal
        }
    }

    /// Makes the active layer and the one below it a single one, which keeps the lower one's name.
    ///
    /// The picture stays the same, with one exception: a blend mode of the active layer only has an effect on what the
    /// lower layer has painted, no longer on what is under both.
    pub fn merge_down(&mut self) {
        assert!(self.can_merge_down());
        self.commit();
        let active = self.stack.active;
        let (above, below) = (&self.stack.layers[active], &self.stack.layers[active - 1]);
        let mut merged = Layer { opacity: 1.0, ..Layer::clone(below) };
        let numbers: BTreeSet<_> = above.tiles().chain(below.tiles()).map(|(slot, tile, _)| (slot, tile)).collect();
        let tiles = numbers.into_par_iter().map(|(slot, tile)| {
            let (above_tile, below_tile) = (above.slots[slot].get(tile), below.slots[slot].get(tile));
            let content = match (above_tile, below_tile) {
                (None, Some(tile)) if below.opacity == 1.0 => tile.clone(),
                _ => {
                    let mut pixels = below_tile.map_or_else(|| vec![[0; 4]; TILE_PIXELS], |tile| tile.to_vec());
                    let weaken = |pixel: &mut Pixel| pixel[3] = (f32::from(pixel[3]) * below.opacity + 0.5) as u8;
                    pixels.iter_mut().for_each(weaken);
                    if let Some(tile) = above_tile {
                        composite(above.blend, &mut pixels, tile, above.opacity);
                    }
                    Arc::new(pixels)
                }
            };
            (slot, tile, content)
        });
        for (slot, tile, content) in tiles.collect::<Vec<_>>() {
            // a tile without paint is no tile
            merged.slots[slot].replace(tile, Some(content).filter(|pixels| pixels.iter().any(|pixel| pixel[3] > 0)));
        }
        self.change(|stack| {
            stack.layers[active - 1] = Arc::new(merged);
            stack.layers.remove(active);
            stack.active = active - 1;
        });
        self.commit();
    }

    pub fn can_undo(&self) -> bool {
        self.pending.is_some() || !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        self.pending.is_none() && !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        self.commit();
        if let Some(step) = self.undo.pop() {
            let step = self.swap(step);
            self.redo.push(step);
        }
    }

    pub fn redo(&mut self) {
        self.commit();
        if let Some(step) = self.redo.pop() {
            let step = self.swap(step);
            self.undo.push(step);
        }
    }

    /// Exchanges the step's layers with the document's, which makes it the step back.
    fn swap(&mut self, mut step: Step) -> Step {
        self.changed.extend(step.stack.visible_differences(&self.stack));
        std::mem::swap(&mut step.stack, &mut self.stack);
        std::mem::swap(&mut step.version, &mut self.version);
        step.bytes = step.stack.bytes_beside(&self.stack);
        step
    }

    /// What one tile looks like with every layer on it: the pixels of its area.
    pub(crate) fn flatten_tile(&self, slot: usize, tile: usize) -> (Area, Vec<Pixel>) {
        let Slot { size, base, .. } = &self.slots[slot];
        let area = area_of(*size, tile);
        let mut out = Vec::with_capacity((area.width * area.height) as usize);
        for y in area.y..area.y + area.height {
            let start = (y * size[0] + area.x) as usize;
            out.extend_from_slice(&base[start..start + area.width as usize]);
        }
        for layer in self.stack.layers.iter().filter(|layer| layer.is_shown()) {
            let Some(above) = layer.slots[slot].get(tile) else { continue };
            for (out, above) in out.chunks_mut(area.width as usize).zip(above.chunks(TILE as usize)) {
                composite(layer.blend, out, &above[..out.len()], layer.opacity);
            }
        }
        (area, out)
    }

    /// The colour that a slot shows at a texel.
    pub fn colour_at(&self, slot: usize, [x, y]: [u32; 2]) -> Pixel {
        let across = tiles_across(self.slots[slot].size[0]);
        let (area, pixels) = self.flatten_tile(slot, (y / TILE * across + x / TILE) as usize);
        pixels[((y - area.y) * area.width + x - area.x) as usize]
    }
    /// The slot's finished texture, rows from the top.
    pub fn flatten(&self, slot: usize) -> Vec<Pixel> {
        let size = self.slots[slot].size;
        let width = size[0] as usize;
        let across = width.div_ceil(TILE as usize);
        let mut out = vec![[0; 4]; width * size[1] as usize];
        out.par_chunks_mut(width * TILE as usize).enumerate().for_each(|(row, out)| {
            for column in 0..across {
                let (area, pixels) = self.flatten_tile(slot, row * across + column);
                for (y, line) in pixels.chunks(area.width as usize).enumerate() {
                    out[y * width + area.x as usize..][..line.len()].copy_from_slice(line);
                }
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GREY: Pixel = [100, 100, 100, 255];

    fn document(size: [u32; 2]) -> Document {
        Document::new(vec![Slot::new("camo1".into(), size, vec![GREY; (size[0] * size[1]) as usize]).unwrap()])
    }

    fn plain(colour: Pixel) -> Tile {
        Arc::new(vec![colour; TILE_PIXELS])
    }

    fn names(document: &Document) -> Vec<&str> {
        document.layers().iter().map(|layer| layer.name.as_str()).collect()
    }

    /// Fills a tile of the active layer as an action of its own.
    fn fill(document: &mut Document, tile: usize, colour: Pixel) {
        document.replace_tile(document.active(), 0, tile, Some(plain(colour)));
        document.commit();
    }

    #[test]
    fn layers_lie_over_the_texture_with_their_opacity() {
        let mut document = document([512, 256]);
        fill(&mut document, 1, [200, 0, 0, 255]);
        document.add_layer();
        fill(&mut document, 1, [0, 200, 0, 255]);
        document.change_layer(1, |layer| layer.opacity = 0.5);
        let flat = document.flatten(0);
        assert_eq!(
            (flat[0], flat[255], flat[256], flat[512 * 256 - 1]),
            (GREY, GREY, [100, 100, 0, 255], [100, 100, 0, 255])
        );
        assert_eq!((document.colour_at(0, [255, 9]), document.colour_at(0, [256, 9])), (flat[255], flat[256]));
        document.change_layer(1, |layer| layer.visible = false);
        assert_eq!(document.flatten(0)[256], [200, 0, 0, 255]);
        document.change_layer(1, |layer| (layer.visible, layer.opacity, layer.blend) = (true, 1.0, Blend::Add));
        assert_eq!(document.flatten(0)[256], [200, 200, 0, 255]);
    }

    #[test]
    fn every_layer_action_can_be_undone_and_redone() {
        let mut document = document([256, 256]);
        fill(&mut document, 0, [200, 0, 0, 255]);
        type Action = fn(&mut Document);
        let actions: [Action; 11] = [
            Document::add_layer,
            |document| fill(document, 0, [0, 0, 200, 128]),
            |document| document.change_layer(1, |layer| layer.name = "Stripes".into()),
            |document| document.change_layer(1, |layer| layer.opacity = 0.5),
            |document| document.change_layer(1, |layer| layer.blend = Blend::Screen),
            Document::duplicate_layer,
            |document| document.move_layer(2, 0),
            |document| document.change_layer(1, |layer| layer.visible = false),
            |document| {
                document.select_layer(1);
                document.delete_layer();
            },
            |document| document.change_layer(0, |layer| layer.blend = Blend::Normal),
            |document| {
                document.select_layer(1);
                document.merge_down();
            },
        ];
        let look = |document: &Document| {
            let settings = |layer: &Arc<Layer>| (layer.name.clone(), layer.visible, layer.opacity, layer.blend);
            (document.layers().iter().map(settings).collect::<Vec<_>>(), document.flatten(0))
        };
        let mut looks = vec![look(&document)];
        for action in actions {
            action(&mut document);
            document.commit();
            looks.push(look(&document));
        }
        assert_eq!(names(&document), ["Stripes copy"]);
        for expected in looks.iter().rev().skip(1) {
            document.undo();
            assert!(look(&document) == *expected);
        }
        for expected in &looks[1..] {
            document.redo();
            assert!(look(&document) == *expected);
        }
        assert!(!document.can_redo());
    }

    #[test]
    fn new_layers_go_above_the_active_one_and_get_free_names() {
        let mut document = document([256, 256]);
        document.add_layer();
        document.select_layer(0);
        document.add_layer();
        assert_eq!((names(&document), document.active()), (vec!["Layer 1", "Layer 3", "Layer 2"], 1));
        document.delete_layer();
        assert_eq!((names(&document), document.active()), (vec!["Layer 1", "Layer 2"], 0));
        document.delete_layer();
        assert_eq!((names(&document), document.can_delete_layer()), (vec!["Layer 2"], false));
        document.add_layer();
        assert_eq!(names(&document), ["Layer 2", "Layer 3"]);
        document.duplicate_layer();
        assert_eq!((names(&document), document.active()), (vec!["Layer 2", "Layer 3", "Layer 3 copy"], 2));
        document.move_layer(2, 0);
        assert_eq!((names(&document), document.active()), (vec!["Layer 3 copy", "Layer 2", "Layer 3"], 0));
    }

    #[test]
    fn dragging_a_slider_is_one_step_and_dragging_it_back_is_none() {
        let mut document = document([256, 256]);
        fill(&mut document, 0, [0, 0, 0, 255]);
        document.mark_saved(document.version());
        for opacity in [0.9, 0.5, 0.2] {
            document.change_layer(0, |layer| layer.opacity = opacity);
        }
        assert!(document.has_unsaved_changes(), "also before it is a step");
        document.commit();
        document.undo();
        assert_eq!((document.layers()[0].opacity, document.has_unsaved_changes()), (1.0, false));
        for opacity in [0.5, 1.0] {
            document.change_layer(0, |layer| layer.opacity = opacity);
        }
        document.commit();
        assert!(!document.has_unsaved_changes() && document.can_redo());
        // an undo while it is still being dragged takes the drag back
        document.change_layer(0, |layer| layer.opacity = 0.5);
        document.undo();
        assert_eq!(document.layers()[0].opacity, 1.0);
    }

    #[test]
    fn merging_down_keeps_the_picture() {
        let noise = |seed: u32| {
            let pixel = |i: u32| (i.wrapping_add(seed).wrapping_mul(2_654_435_761) >> 7).to_le_bytes();
            Arc::new((0..TILE_PIXELS as u32).map(pixel).collect::<Vec<_>>())
        };
        // every mode over opaque paint, and a normal layer over a see-through one
        for (blend, opaque) in Blend::ALL.map(|blend| (blend, true)).into_iter().chain([(Blend::Normal, false)]) {
            let mut document = document([1024, 256]);
            let mut below = noise(1);
            if opaque {
                Arc::make_mut(&mut below).iter_mut().for_each(|pixel| pixel[3] = 255);
            }
            document.replace_tile(0, 0, 0, Some(below.clone()));
            document.replace_tile(0, 0, 1, Some(below));
            document.add_layer();
            document.replace_tile(1, 0, 0, Some(noise(99)));
            if !opaque {
                document.replace_tile(1, 0, 2, Some(noise(98)));
                document.change_layer(0, |layer| layer.opacity = 0.6);
            }
            document.change_layer(1, |layer| (layer.blend, layer.opacity) = (blend, 0.7));
            document.commit();
            let before = document.flatten(0);
            document.merge_down();
            assert_eq!((names(&document), document.active()), (vec!["Layer 1"], 0));
            let after = document.flatten(0);
            let off = before.as_flattened().iter().zip(after.as_flattened()).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(off <= Some(2), "{blend:?}: off by {off:?}");
        }
    }

    #[test]
    fn only_layers_that_can_be_one_are_merged() {
        let mut document = document([256, 256]);
        assert!(!document.can_merge_down(), "nothing below but the texture");
        document.add_layer();
        assert!(document.can_merge_down());
        type Change = fn(&mut Layer);
        let changes: [(usize, Change); 4] = [
            (0, |layer| layer.visible = false),
            (1, |layer| layer.visible = false),
            (0, |layer| layer.blend = Blend::Multiply),
            (1, |layer| layer.opacity = 0.0),
        ];
        for (layer, change) in changes {
            document.change_layer(layer, change);
            assert!(!document.can_merge_down());
            document.undo();
        }
    }

    #[test]
    fn hidden_paint_does_not_count_as_painted() {
        let mut document = document([256, 256]);
        fill(&mut document, 0, [0, 0, 0, 255]);
        document.change_layer(0, |layer| layer.visible = false);
        assert!(!document.is_painted(0));
        document.undo();
        assert!(document.is_painted(0));
    }

    #[test]
    fn undo_counts_the_pixels_that_only_it_keeps() {
        let mut document = document([256, 256]);
        fill(&mut document, 0, [1, 0, 0, 255]);
        document.duplicate_layer();
        document.delete_layer(); // shared its pixels with the original
        fill(&mut document, 0, [2, 0, 0, 255]);
        document.add_layer();
        fill(&mut document, 0, [3, 0, 0, 255]);
        document.delete_layer();
        let tiles: Vec<_> = document.undo.iter().map(|step| step.bytes / (TILE_PIXELS * 4)).collect();
        assert_eq!(tiles, [0, 0, 0, 1, 0, 0, 1]);
    }

    /// `cargo test --release -p paint-core -- --ignored --nocapture`
    #[test]
    #[ignore = "measures speed"]
    fn speed_of_many_layers() {
        use std::time::{Duration, Instant};
        let summary = |mut times: Vec<Duration>| {
            times.sort();
            format!("{:.1?} (worst {:.1?})", times[times.len() / 2], times[times.len() - 1])
        };
        for (count, blend) in [1, 5, 10, 20, 40]
            .into_iter()
            .flat_map(|count| [Blend::Normal, Blend::Multiply, Blend::SoftLight, Blend::Colour].map(|b| (count, b)))
        {
            let mut document = document([4096, 4096]);
            for layer in 0..count {
                if layer > 0 {
                    document.add_layer();
                }
                for number in 0..256 {
                    let pixel = |i: usize| [(i % 251) as u8, (i % 241) as u8, layer as u8, 100 + (i % 99) as u8];
                    document.replace_tile(layer, 0, number, Some(Arc::new((0..TILE_PIXELS).map(pixel).collect())));
                }
                document.change_layer(layer, |layer| (layer.opacity, layer.blend) = (0.8, blend));
            }
            document.commit();
            let mut preview = crate::Preview::new(&document);
            preview.update(&mut document, drop);
            let (mut whole, mut few, mut export) = (Vec::new(), Vec::new(), Vec::new());
            for round in 0..7 {
                document.change_layer(0, |layer| layer.opacity = 0.5 + round as f32 / 100.0);
                let start = Instant::now();
                preview.update(&mut document, drop);
                whole.push(start.elapsed());
                for tile in 0..16 {
                    let content = document.layers()[0].slots[0].get(tile).cloned();
                    document.replace_tile(0, 0, tile, content);
                }
                let start = Instant::now();
                preview.update(&mut document, drop);
                few.push(start.elapsed());
                let start = Instant::now();
                std::hint::black_box(document.flatten(0));
                export.push(start.elapsed());
            }
            println!(
                "{count:2} full {} layers at 4096: preview of all {}, of 16 tiles {}, flatten {}",
                blend.label(),
                summary(whole),
                summary(few),
                summary(export)
            );
        }
    }

    #[test]
    fn undo_and_redo_move_between_versions() {
        let mut document = document([256, 256]);
        let look = |document: &Document| document.flatten(0)[0];
        fill(&mut document, 0, [1, 1, 1, 255]);
        document.mark_saved(document.version());
        fill(&mut document, 0, [2, 2, 2, 255]);
        assert!(document.has_unsaved_changes());
        document.undo();
        assert_eq!(look(&document), [1, 1, 1, 255]);
        assert!(!document.has_unsaved_changes(), "back at what was saved");
        document.undo();
        assert_eq!((look(&document), document.is_painted(0), document.can_undo()), (GREY, false, false));
        assert!(document.has_unsaved_changes());
        document.redo();
        document.redo();
        assert_eq!((look(&document), document.can_redo()), ([2, 2, 2, 255], false));

        // a new action after an undo is a new version, even at the same depth as the saved one
        document.undo();
        document.undo();
        fill(&mut document, 0, [3, 3, 3, 255]);
        assert!(document.has_unsaved_changes() && !document.can_redo());
    }

    #[test]
    fn undo_forgets_the_oldest_steps_when_it_gets_too_big() {
        let mut document = document([256, 256]);
        document.undo_limit = 2 * TILE_PIXELS * 4;
        for value in 1..=5 {
            fill(&mut document, 0, [value, 0, 0, 255]);
        }
        let mut steps = 0;
        while document.can_undo() {
            document.undo();
            steps += 1;
        }
        assert_eq!((steps, document.flatten(0)[0]), (2, [3, 0, 0, 255]));
    }

    #[test]
    fn odd_texture_sizes_are_refused() {
        let slot = |size: [u32; 2], pixels| Slot::new("camo1".into(), size, vec![GREY; pixels]);
        assert!(slot([300, 256], 300 * 256).is_err());
        assert!(slot([256, 256], 5).is_err());
        assert!(slot([1024, 1], 1024).is_ok());
    }
}

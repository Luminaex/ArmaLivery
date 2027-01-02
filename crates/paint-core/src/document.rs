//! What is being painted: the game's textures at the bottom, layers above them, and the steps to undo.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::RangeInclusive;
use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::blend::{Blend, composite, over};
use crate::cutout::{Cutout, faded, has_paint};
use crate::effects::{Effects, Under};
use crate::finish::Finish;
use crate::grain::Grained;
use crate::pattern::Patterned;
use crate::placed::{Content, Picture, Placed, Rendered};
use crate::selection::Selection;
use crate::surface::Surface;
use crate::tiles::{self, Area, Pixel, TILE, TILE_PIXELS, Tile, Tiles, area_of, tile_count, tiles_across};

/// The tiles of a whole image, without those that have nothing on them. `image`: may be empty.
fn tiles_of(size: [u32; 2], image: &[Pixel]) -> Tiles {
    let mut tiles = Tiles::new(size);
    if image.is_empty() {
        return tiles;
    }
    assert_eq!(image.len(), size[0] as usize * size[1] as usize);
    for number in 0..tile_count(size) {
        let Area { x, y, width, height } = area_of(size, number);
        let mut tile = vec![[0; 4]; TILE_PIXELS];
        for row in 0..height {
            let (from, to) = (((y + row) * size[0] + x) as usize, (row * TILE) as usize);
            tile[to..to + width as usize].copy_from_slice(&image[from..from + width as usize]);
        }
        let tile = Arc::new(tile);
        tiles.replace(number, has_paint(&tile).then_some(tile));
    }
    tiles
}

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
    /// The model with everything that moves as it was when it was opened: what outlines and shadows are measured on.
    surface: Option<Arc<Surface>>,
}

/// One texture that the layers lie on.
#[derive(Clone)]
pub struct Slot {
    pub name: String,
    pub origin: Origin,
    /// What the open model knows it by; `None` when only other variants of the model have it.
    pub number: Option<usize>,
    /// Paint fits on every slot that says the same here, in other documents too. The program that opens the model sets it.
    pub layout: String,
    size: [u32; 2],
    base: Arc<Vec<Pixel>>,
}

/// Which of the game's textures a slot was made for. What is open now can have another one there that is laid out alike.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// The same for all classes that have the texture, and different for all slots of a document.
    pub key: String,
    /// The first class that was open with it, and its number there. For a model of the user's own, what lies under the paint.
    pub class: String,
    pub number: usize,
}

/// A copy shares the layers, and changed layers still share their unchanged tiles.
#[derive(Clone)]
struct Stack {
    /// Bottom first, never empty.
    layers: Vec<Arc<Layer>>,
    /// The layer that tools work on.
    active: usize,
    /// Others that were chosen together with it.
    also: BTreeSet<usize>,
    /// What the program says of slots, by [`Origin::key`], such as what they are made of.
    notes: Arc<BTreeMap<String, Value>>,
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
    pub effects: Effects,
    /// `None` leaves the shine as it is under the layer.
    pub finish: Option<Finish>,
    /// What the program knows a layer by that it made itself, as [`Made::mark`]; `None` for those of the user.
    pub(crate) mark: Option<String>,
    /// The paint, without the effects. One per slot.
    pub(crate) slots: Vec<Tiles>,
    /// What the paint was made from, if it is a text or a picture that can be changed.
    pub(crate) object: Option<Arc<Placed>>,
    /// Outline and shadow. During a stroke they are those from before it.
    pub(crate) under: Option<Arc<Under>>,
    /// Where the finish lets the paint be seen, if it has a pattern.
    pub(crate) patterned: Option<Arc<Patterned>>,
    /// The grain of the finish on the slots, if it has one.
    pub(crate) grained: Option<Arc<Grained>>,
    /// While a single layer is shown alone: whether this one was visible before. Not saved.
    pub(crate) visible_before: Option<bool>,
}

/// A layer that the program makes, and can make again.
pub struct Made {
    /// A document has one layer with it.
    pub mark: String,
    pub name: String,
    /// 0 to 1.
    pub opacity: f32,
    pub blend: Blend,
    pub finish: Option<Finish>,
    /// For each slot all of its pixels, or none at all.
    pub images: Vec<Vec<Pixel>>,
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
        let origin = Origin { key: name.clone(), ..Origin::default() };
        Ok(Self { layout: name.clone(), name, origin, number: Some(0), size, base: Arc::new(base) })
    }

    /// Says which one of the game's it is.
    pub fn of(self, origin: Origin, number: Option<usize>) -> Self {
        Self { origin, number, ..self }
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// The texture under the layers.
    pub fn base(&self) -> &[Pixel] {
        &self.base
    }

    /// Whether the texture under the layers has pixels that are not opaque.
    pub fn is_transparent(&self) -> bool {
        self.base.iter().any(|pixel| pixel[3] < 255)
    }
}

impl Layer {
    pub(crate) fn empty(name: String, slots: &[Slot]) -> Self {
        let slots = slots.iter().map(|slot| Tiles::new(slot.size)).collect();
        Self {
            name,
            visible: true,
            opacity: 1.0,
            blend: Blend::Normal,
            effects: Effects::default(),
            finish: None,
            mark: None,
            slots,
            object: None,
            under: None,
            patterned: None,
            grained: None,
            visible_before: None,
        }
    }

    /// The text or the picture that the layer shows. Such a layer cannot be painted on.
    pub fn object(&self) -> Option<&Arc<Placed>> {
        self.object.as_ref()
    }

    /// Whether what is painted on it can be seen at all.
    pub fn is_shown(&self) -> bool {
        self.visible && self.opacity > 0.0
    }

    /// Whether its colours are seen, and not only its finish.
    pub fn is_coloured(&self) -> bool {
        self.finish.is_none_or(|finish| !finish.alone)
    }

    /// Whether anything of it is on the slot, effects included.
    pub fn is_on(&self, slot: usize) -> bool {
        self.seen_tiles().any(|(on, _)| on == slot)
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Whether it has paint on a texel.
    pub fn is_painted_at(&self, slot: usize, [x, y]: [u32; 2]) -> bool {
        let tiles = &self.slots[slot];
        let tile = tiles.get((y / TILE * tiles_across(tiles.width()) + x / TILE) as usize);
        tile.is_some_and(|tile| tile[(y % TILE * TILE + x % TILE) as usize][3] > 0)
    }

    /// Whether anything of it is on a texture. A text or picture beside the model has nothing there.
    pub fn has_pixels(&self) -> bool {
        self.tiles().next().is_some()
    }

    /// The colour that most of its paint has, more or less; `None` when there is none.
    pub fn main_colour(&self) -> Option<[u8; 3]> {
        /// About how many pixels are looked at: this is asked for every layer in a list, again and again.
        const MOST: usize = 4096;
        let count = self.tiles().count();
        let step = (count * TILE_PIXELS / MOST).max(1) | 1; // an odd one does not stay in the same column
        let pixels = self.tiles().flat_map(|(.., tile)| tile.iter()).step_by(step).filter(|pixel| pixel[3] > 127);
        let mut alike: HashMap<[u8; 3], ([u32; 3], u32)> = HashMap::new();
        for &[r, g, b, _] in pixels {
            let (sum, count) = alike.entry([r, g, b].map(|channel| channel >> 4)).or_default();
            sum.iter_mut().zip([r, g, b]).for_each(|(sum, channel)| *sum += u32::from(channel));
            *count += 1;
        }
        let (_, (sum, count)) = alike.into_iter().max_by_key(|&(key, (_, count))| (count, key))?;
        Some(sum.map(|sum| (sum / count) as u8))
    }

    /// Whether there is nothing on it, neither paint nor a text or picture.
    pub fn is_empty(&self) -> bool {
        self.object.is_none() && self.tiles().next().is_none()
    }

    /// The layer over other slots, as [`tiles::on_slots`].
    fn on_slots(&self, new: &[([u32; 2], Option<usize>)]) -> Self {
        let object = self.object.clone().and_then(|mut object| {
            if let Some(slot) = object.lie.slot {
                let now = new.iter().position(|&(_, old)| old == Some(slot))?;
                if now != slot {
                    Arc::make_mut(&mut object).lie.slot = Some(now);
                }
            }
            Some(object)
        });
        let under = self.under.as_ref().map(|under| Arc::new(under.on_slots(new)));
        Self { slots: tiles::on_slots(&self.slots, new), object, under, ..self.clone() }
    }

    /// Whether the same paint looks the same on both, its shine included.
    fn is_like(&self, other: &Self) -> bool {
        (self.visible, self.opacity, self.blend, self.effects, self.finish)
            == (other.visible, other.opacity, other.blend, other.effects, other.finish)
    }

    /// A tile of the paint with its effects, before opacity and blend mode; `None` when there is nothing on it.
    fn look(&self, slot: usize, tile: usize) -> Option<Cow<'_, [Pixel]>> {
        let mut look = self.whole_look(slot, tile)?;
        if let Some(patterned) = &self.patterned {
            for (pixel, &share) in look.to_mut().iter_mut().zip(patterned.tile(slot, tile)) {
                pixel[3] = ((u32::from(pixel[3]) * u32::from(share) + 127) / 255) as u8;
            }
        }
        Some(look)
    }

    /// As [`Self::look`], as if it had no pattern.
    fn whole_look(&self, slot: usize, tile: usize) -> Option<Cow<'_, [Pixel]>> {
        let paint = self.slots[slot].get(tile);
        let under = self.under.as_ref().and_then(|under| under.tiles[slot].get(tile));
        let recoloured = |pixel: Pixel| if self.effects.has_colours() { self.effects.recoloured(pixel) } else { pixel };
        Some(match (paint, under) {
            (None, None) => return None,
            (None, Some(under)) => Cow::Borrowed(under.as_slice()),
            (Some(paint), None) if !self.effects.has_colours() => Cow::Borrowed(paint.as_slice()),
            (Some(paint), None) => paint.iter().map(|&pixel| recoloured(pixel)).collect(),
            (Some(paint), Some(under)) => {
                let lay =
                    |(&under, &pixel): (&Pixel, &Pixel)| over(under, recoloured(pixel), f32::from(pixel[3]) / 255.0);
                under.iter().zip(paint.iter()).map(lay).collect()
            }
        })
    }

    /// Slot and number of the tiles that [`Self::look`] has something for.
    fn seen_tiles(&self) -> impl Iterator<Item = (usize, usize)> {
        self.stored_tiles().map(|(slot, tile, _)| (slot, tile))
    }

    /// As [`Self::tiles`], those of outline and shadow too.
    fn stored_tiles(&self) -> impl Iterator<Item = (usize, usize, &Tile)> {
        let under = self.under.iter().flat_map(|under| under.tiles.iter().enumerate());
        let under = under.flat_map(|(slot, tiles)| tiles.existing().map(move |(number, tile)| (slot, number, tile)));
        self.tiles().chain(under)
    }

    /// Works out outline and shadow again if the paint or the settings have changed.
    fn refresh(&mut self, surface: Option<&Arc<Surface>>) {
        let is_fresh = self.is_under_fresh(surface);
        let old = self.under.take().filter(|_| is_fresh);
        self.under = self.effects.has_under().then(|| {
            if let Some(old) = old {
                return old;
            }
            let surface = surface.expect("a document whose layers have effects needs the model's surface");
            Arc::new(Under::new(surface, &self.slots, &self.effects))
        });
        self.patterned = self.finish.and_then(|finish| finish.pattern).map(|pattern| {
            let surface = surface.expect("a document whose layers have patterns needs the model's surface");
            let old = self.patterned.take().filter(|old| old.is_for(surface, pattern));
            let wanted: HashSet<_> = self.seen_tiles().collect();
            old.unwrap_or_else(|| Arc::new(Patterned::new(surface, pattern, |at| wanted.contains(&at))))
        });
        self.grained = self.finish.and_then(|finish| finish.grain).map(|grain| {
            let surface = surface.expect("a document whose layers have a grain needs the model's surface");
            let old = self.grained.take().filter(|old| old.is_for(surface, grain));
            old.unwrap_or_else(|| Arc::new(Grained::new(surface, grain)))
        });
    }

    fn is_fresh(&self, surface: Option<&Arc<Surface>>) -> bool {
        let is_pattern_fresh = match (&self.patterned, self.finish.and_then(|finish| finish.pattern), surface) {
            (Some(patterned), Some(pattern), Some(surface)) => patterned.is_for(surface, pattern),
            (None, None, _) => true,
            _ => false,
        };
        let is_grain_fresh = match (&self.grained, self.finish.and_then(|finish| finish.grain), surface) {
            (Some(grained), Some(grain), Some(surface)) => grained.is_for(surface, grain),
            (None, None, _) => true,
            _ => false,
        };
        is_pattern_fresh && is_grain_fresh && self.is_under_fresh(surface)
    }

    fn is_under_fresh(&self, surface: Option<&Arc<Surface>>) -> bool {
        match (&self.under, surface) {
            (Some(under), Some(surface)) => {
                self.effects.has_under() && under.is_for(surface, &self.slots, &self.effects)
            }
            (Some(_), None) => false,
            (None, _) => !self.effects.has_under(),
        }
    }

    /// Slot, number and content of every tile of the paint.
    pub(crate) fn tiles(&self) -> impl Iterator<Item = (usize, usize, &Tile)> {
        self.slots
            .iter()
            .enumerate()
            .flat_map(|(slot, tiles)| tiles.existing().map(move |(number, tile)| (slot, number, tile)))
    }

    /// Slot and number of the tiles that are not one and the same in both layers.
    fn different_tiles(&self, other: &Self) -> Vec<(usize, usize)> {
        let tiles = self.slots.iter().zip(&other.slots).enumerate();
        let paint = tiles.flat_map(|(slot, (a, b))| a.different(b).map(move |tile| (slot, tile)));
        let under = match (&self.under, &other.under) {
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => Vec::new(),
            (Some(a), Some(b)) => {
                let tiles = a.tiles.iter().zip(&b.tiles).enumerate();
                tiles.flat_map(|(slot, (a, b))| a.different(b).map(move |tile| (slot, tile))).collect()
            }
            (a, b) => {
                let tiles = a.iter().chain(b).flat_map(|under| under.tiles.iter().enumerate());
                tiles.flat_map(|(slot, tiles)| tiles.existing().map(move |(tile, _)| (slot, tile))).collect()
            }
        };
        paint.chain(under).collect()
    }
}

impl Stack {
    /// Makes it the active layer, with no other one chosen.
    fn choose(&mut self, layer: usize) {
        self.active = layer;
        self.also.clear();
    }

    fn has_same_selection(&self, other: &Self) -> bool {
        match (&self.selection, &other.selection) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.is_same(b),
            (None, None) => true,
            _ => false,
        }
    }

    fn has_same_layers(&self, other: &Self) -> bool {
        let same = |(a, b): (&Arc<Layer>, &Arc<Layer>)| {
            Arc::ptr_eq(a, b)
                || a.name == b.name && a.object == b.object && a.is_like(b) && a.different_tiles(b).is_empty()
        };
        self.notes == other.notes
            && self.layers.len() == other.layers.len()
            && self.layers.iter().zip(&other.layers).all(same)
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
        shown.flat_map(|layer| layer.seen_tiles()).collect()
    }

    /// The size of the pixels that `other` does not have.
    fn bytes_beside(&self, other: &Self) -> usize {
        let changed = |layer: &&Arc<Layer>| !other.layers.iter().any(|o| Arc::ptr_eq(o, layer));
        let mut own: HashSet<_> = self
            .layers
            .iter()
            .filter(changed)
            .flat_map(|layer| layer.stored_tiles())
            .map(|(.., tile)| Arc::as_ptr(tile))
            .collect();
        if !own.is_empty() {
            for (.., tile) in other.layers.iter().flat_map(|layer| layer.stored_tiles()) {
                own.remove(&Arc::as_ptr(tile));
            }
        }
        // a picture that was painted on is another file
        let files = |stack: &Self| {
            let contents = stack.layers.iter().filter_map(|layer| Some(&layer.object()?.content));
            let file = |content: &Content| if let Content::Picture(p) = content { Some(p.file.clone()) } else { None };
            contents.filter_map(file).collect::<Vec<_>>()
        };
        let others = files(other);
        let mut files = files(self);
        files.retain(|file| !others.iter().any(|other| Arc::ptr_eq(file, other)));
        let pictures: usize = files.iter().map(|file| file.len()).sum();
        let selected = self.selection.as_ref().map_or(0, |own| own.bytes_beside(other.selection.as_deref()));
        own.len() * TILE_PIXELS * size_of::<Pixel>() + pictures + selected
    }
}

impl Document {
    /// One empty layer over the slots' textures.
    pub fn new(slots: Vec<Slot>) -> Self {
        let layer = Self::first_layer(&slots);
        Self::with_layers(slots, vec![layer], 0)
    }

    fn first_layer(slots: &[Slot]) -> Layer {
        Layer::empty("Layer 1".into(), slots)
    }

    pub(crate) fn with_layers(slots: Vec<Slot>, layers: Vec<Layer>, active: usize) -> Self {
        assert!(active < layers.len());
        let all = slots.iter().enumerate().flat_map(|(s, slot)| (0..tile_count(slot.size)).map(move |t| (s, t)));
        Self {
            changed: all.collect(),
            slots,
            stack: Stack {
                layers: layers.into_iter().map(Arc::new).collect(),
                active,
                also: BTreeSet::new(),
                notes: Arc::default(),
                selection: None,
            },
            pending: None,
            undo: Vec::new(),
            redo: Vec::new(),
            undo_limit: UNDO_BYTES,
            version: 0,
            saved_version: Some(0),
            newest_version: 0,
            surface: None,
        }
    }

    /// Gives it the model that outlines and shadows are measured on, and works out those of its layers. Necessary before a
    /// layer can have any.
    pub fn set_surface(&mut self, surface: Arc<Surface>) {
        self.surface = Some(surface);
        self.refresh();
        self.changed.extend(self.stack.layers.iter().flat_map(|layer| layer.seen_tiles()));
    }

    /// Puts the layers over other textures, in every step to undo as well. Those that it had already keep their paint; the
    /// rest start empty, and what was on the ones that are missing is gone for good. It needs [`Document::set_surface`]
    /// afterwards.
    pub fn set_slots(&mut self, slots: Vec<Slot>) {
        self.lay_over(slots);
        // no file has any of these
        let steps = self.undo.iter_mut().chain(&mut self.redo).map(|step| &mut step.version);
        for version in steps.chain([&mut self.version]) {
            self.newest_version += 1;
            *version = self.newest_version;
        }
        self.saved_version = None;
    }

    /// What the slot looks like over another texture of the same size.
    pub fn flatten_over(&self, slot: usize, base: Vec<Pixel>) -> Vec<Pixel> {
        assert_eq!(base.len(), self.slots[slot].base.len());
        let mut other = self.clone();
        other.slots[slot].base = Arc::new(base);
        other.flatten(slot)
    }

    /// Puts the layers over the textures of another variant or colour of the model. `slots`: those it has now, in the same order, and
    /// any that are new. No paint is lost or changed, so that there is nothing to save. As [`Self::set_slots`] otherwise.
    pub fn switch_slots(&mut self, slots: Vec<Slot>) {
        let is_kept = |(old, new): (&Slot, &Slot)| old.origin == new.origin && old.size == new.size;
        assert!(slots.len() >= self.slots.len() && self.slots.iter().zip(&slots).all(is_kept), "a slot is missing");
        self.lay_over(slots);
    }

    fn lay_over(&mut self, slots: Vec<Slot>) {
        self.commit();
        let place =
            |new: &Slot| self.slots.iter().position(|old| old.origin.key == new.origin.key && old.size == new.size);
        let new: Vec<_> = slots.iter().map(|slot| (slot.size, place(slot))).collect();
        // steps share their layers, and still do afterwards; the old ones are kept so that no address is used twice
        let mut moved: HashMap<*const Layer, (Arc<Layer>, Arc<Layer>)> = HashMap::new();
        let steps = self.undo.iter_mut().chain(&mut self.redo).map(|step| &mut step.stack);
        for stack in steps.chain([&mut self.stack]) {
            for layer in &mut stack.layers {
                let old = layer.clone();
                let (_, moved) =
                    moved.entry(Arc::as_ptr(layer)).or_insert_with(|| (old.clone(), Arc::new(old.on_slots(&new))));
                *layer = moved.clone();
            }
            stack.selection = stack.selection.take().and_then(|own| own.on_slots(&new)).map(Arc::new);
        }
        let all = new.iter().enumerate().flat_map(|(slot, &(size, _))| (0..tile_count(size)).map(move |t| (slot, t)));
        self.changed = all.collect();
        self.slots = slots;
    }

    /// Brings outlines and shadows up to date.
    fn refresh(&mut self) {
        let surface = self.surface.as_ref();
        for layer in self.stack.layers.iter_mut().filter(|layer| !layer.is_fresh(surface)) {
            let before = layer.clone();
            Arc::make_mut(layer).refresh(surface);
            if layer.is_shown() {
                self.changed.extend(before.different_tiles(layer));
            }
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
        self.stack.choose(layer);
    }

    /// The active layer and those that were chosen with it, bottom first.
    pub fn chosen(&self) -> Vec<usize> {
        let also = self.stack.also.iter().copied();
        also.chain([self.stack.active]).collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// Chooses a layer together with those that are chosen already, and makes it the active one; or lets go of it again.
    pub fn choose_too(&mut self, layer: usize) {
        assert!(layer < self.stack.layers.len());
        let mut chosen = self.chosen();
        let is_new = !chosen.contains(&layer);
        chosen.retain(|other| *other != layer);
        let active = if is_new { Some(layer) } else { chosen.pop() };
        if let Some(active) = active {
            self.stack.active = active;
            self.stack.also = chosen.into_iter().collect();
        }
    }

    /// Makes one of the chosen layers the active one. The others stay chosen.
    pub fn lead(&mut self, layer: usize) {
        if self.stack.also.remove(&layer) {
            self.stack.also.insert(self.stack.active);
            self.stack.active = layer;
        }
    }

    /// Whether there is something on the slot that can be seen. A finish alone is not.
    pub fn is_painted(&self, slot: usize) -> bool {
        self.stack.layers.iter().any(|layer| layer.is_shown() && layer.is_coloured() && layer.is_on(slot))
    }

    /// Those of the layers that are shown and have something on the slot, bottom first.
    pub fn finishes(&self, slot: usize) -> Vec<Finish> {
        let layers = self.stack.layers.iter().filter(|layer| layer.is_shown() && layer.is_on(slot));
        layers.filter_map(|layer| layer.finish).collect()
    }

    /// What the program has said of a slot, by its [`Origin::key`].
    pub fn note(&self, key: &str) -> Option<&Value> {
        self.stack.notes.get(key)
    }

    /// All that the program has said of slots.
    pub fn notes(&self) -> &Arc<BTreeMap<String, Value>> {
        &self.stack.notes
    }

    /// Says something else of a slot, or nothing. It is saved with the document, and a step to undo after [`Self::commit`].
    pub fn set_note(&mut self, key: &str, note: Option<Value>) {
        self.change(|stack| {
            let notes = Arc::make_mut(&mut stack.notes);
            match note {
                Some(note) => notes.insert(key.into(), note),
                None => notes.remove(key),
            };
        });
    }

    /// As [`Self::with_layers`]: with what was said of the slots when it was saved.
    pub(crate) fn with_notes(mut self, notes: BTreeMap<String, Value>) -> Self {
        self.stack.notes = Arc::new(notes);
        self
    }

    /// Whether any layer has paint on the slot, seen or not.
    pub fn has_paint(&self, slot: usize) -> bool {
        self.stack.layers.iter().any(|layer| layer.tiles().any(|(on, ..)| on == slot))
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

    /// The slot of what was changed since the textures were last brought up to date, if none of it is on the open model.
    pub fn changed_elsewhere(&self) -> Option<usize> {
        let is_elsewhere = self.changed.iter().all(|&(slot, _)| self.slots[slot].number.is_none());
        self.changed.first().map(|&(slot, _)| slot).filter(|_| is_elsewhere)
    }

    /// Notes the model that texts and pictures lie on, for those of older projects, which did not say so. It must have no
    /// steps to undo yet.
    pub fn note_model(&mut self, model: &str) {
        for layer in &mut self.stack.layers {
            let Some(object) = &layer.object else { continue };
            if object.view.as_object().is_some_and(|view| !view.contains_key("model")) {
                let mut object = object.clone();
                Arc::make_mut(&mut object).view["model"] = model.into();
                Arc::make_mut(layer).object = Some(object);
            }
        }
    }

    pub(crate) fn take_changed(&mut self) -> Vec<(usize, usize)> {
        std::mem::take(&mut self.changed).into_iter().collect()
    }

    /// Puts content into one tile.
    pub(crate) fn replace_tile(&mut self, layer: usize, slot: usize, tile: usize, content: Option<Tile>) {
        self.pending.get_or_insert_with(|| self.stack.clone());
        let layer = Arc::make_mut(&mut self.stack.layers[layer]);
        assert!(layer.object.is_none(), "a text or a picture is not painted on");
        layer.slots[slot].replace(tile, content);
        if layer.is_shown() {
            self.changed.insert((slot, tile));
        }
    }

    /// Shows other outlines and shadows on a layer, or none, until the next commit.
    pub(crate) fn show_under(&mut self, layer: usize, under: Option<Arc<Under>>) {
        let layer = &mut self.stack.layers[layer];
        if layer.under.is_some() || under.is_some() {
            let before = layer.clone();
            Arc::make_mut(layer).under = under;
            if layer.is_shown() {
                self.changed.extend(before.different_tiles(layer));
            }
        }
    }

    /// Puts a layer back as it was. A step only after [`Document::commit`].
    pub(crate) fn put_back(&mut self, layer: usize, original: Arc<Layer>) {
        self.change(|stack| stack.layers[layer] = original);
    }

    fn change(&mut self, change: impl FnOnce(&mut Stack)) {
        let before = self.stack.clone();
        change(&mut self.stack);
        self.refresh();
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

    /// As [`Self::select`], but no step yet.
    pub fn change_selection(&mut self, selection: Option<Selection>) {
        self.change(|stack| stack.selection = selection.map(Arc::new));
    }

    /// Takes back the changes since the last commit.
    pub fn revert(&mut self) {
        if let Some(before) = self.pending.take() {
            self.changed.extend(before.visible_differences(&self.stack));
            self.stack = before;
        }
    }

    /// Makes the changes since the last commit one step to undo, unless they came to nothing.
    pub fn commit(&mut self) {
        let Some(before) = self.pending.take() else { return };
        self.refresh();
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

    /// Makes the lowest layer the active one: that with this name, or an empty one that gets it, or else a new one. A step only
    /// after [`Document::commit`].
    pub fn choose_base_layer(&mut self, name: &str) {
        let lowest = &self.stack.layers[0];
        let (is_it, is_empty) = (lowest.name == name && lowest.object.is_none(), lowest.is_empty());
        let fresh = Layer::empty(name.into(), &self.slots);
        self.change(|stack| {
            if is_empty {
                Arc::make_mut(&mut stack.layers[0]).name = name.into();
            } else if !is_it {
                stack.layers.insert(0, Arc::new(fresh));
            }
            stack.choose(0);
        });
    }

    fn free_name(&self) -> String {
        let is_free = |name: &String| self.stack.layers.iter().all(|layer| layer.name != *name);
        let mut names = (self.stack.layers.len() + 1..).map(|number| format!("Layer {number}"));
        names.find(is_free).unwrap_or_default() // the numbers do not run out
    }

    /// Puts cut-outs, of this document or another one, where they were on new layers above the active one, which are chosen
    /// then, and selects nothing. The first one lies lowest. What was on textures that this document does not have is left
    /// out; [`Cutout::fit`] tells.
    pub fn paste<'a>(&mut self, cutouts: impl IntoIterator<Item = &'a Cutout>) {
        self.commit();
        let first = self.active() + 1;
        for cutout in cutouts {
            let layer = cutout.layer(self.free_name(), &self.slots);
            self.change(|stack| {
                stack.choose(stack.active + 1);
                stack.layers.insert(stack.active, Arc::new(layer));
                stack.selection = None;
            });
        }
        self.stack.also = (first..self.active()).collect();
        self.commit();
    }

    /// A new layer above the active one with a text or a picture. A step only after [`Document::commit`].
    pub fn add_object(&mut self, name: String, object: Placed, rendered: Rendered) {
        let layer = Layer::empty(name, &self.slots);
        self.change(|stack| {
            stack.choose(stack.active + 1);
            stack.layers.insert(stack.active, Arc::new(layer));
        });
        self.change_object(self.active(), object, rendered);
    }

    /// Puts another text or picture, or the same one lying elsewhere, on a layer that has one. `rendered`: what it comes
    /// to. A step only after [`Document::commit`].
    pub fn change_object(&mut self, layer: usize, object: Placed, rendered: Rendered) {
        let mut slots: Vec<_> = self.slots.iter().map(|slot| Tiles::new(slot.size)).collect();
        for ((slot, tile), pixels) in rendered.tiles {
            slots[slot].replace(tile, Some(pixels));
        }
        self.change_layer(layer, |layer| (layer.slots, layer.object) = (slots, Some(Arc::new(object))));
    }

    /// The number of the layer that was made with this mark.
    pub fn marked(&self, mark: &str) -> Option<usize> {
        self.stack.layers.iter().position(|layer| layer.mark.as_deref() == Some(mark))
    }

    /// Puts layers that the program made where the others with these marks are: new pixels on a layer that is there
    /// already, whose settings stay, and new layers in the order of `order`, under the texts and pictures that lie on top of everything. All
    /// of them are visible then. The layers that are chosen stay so. A step only after [`Document::commit`].
    pub fn put_made(&mut self, made: Vec<Made>, order: &[String]) {
        for made in made {
            let tiles = |(slot, image): (&Slot, &Vec<Pixel>)| tiles_of(slot.size, image);
            let slots: Vec<_> = self.slots.par_iter().zip(&made.images).map(tiles).collect();
            assert_eq!(slots.len(), self.slots.len(), "an image, or an empty one, for every slot");
            if let Some(number) = self.marked(&made.mark) {
                self.change_layer(number, |layer| (layer.slots, layer.object, layer.visible) = (slots, None, true));
                continue;
            }
            let Made { mark, name, opacity, blend, finish, .. } = made;
            let rank = |mark: &String| order.iter().position(|other| other == mark);
            let own = rank(&mark);
            let rank_of = |layer: &Arc<Layer>| layer.mark.as_ref().and_then(rank);
            let layers = &self.stack.layers;
            let below = layers.iter().rposition(|layer| rank_of(layer).is_some_and(|other| Some(other) < own));
            let above = layers.iter().position(|layer| rank_of(layer).is_some_and(|other| Some(other) > own));
            let under_objects = layers.iter().rposition(|layer| layer.object.is_none()).map_or(0, |top| top + 1);
            let at = below.map(|below| below + 1).or(above).unwrap_or(under_objects);
            let empty = Layer::empty(name, &self.slots);
            let layer = Layer { opacity, blend, finish, mark: Some(mark), slots, ..empty };
            self.change(|stack| {
                let moved = |number: usize| number + usize::from(number >= at);
                stack.layers.insert(at, Arc::new(layer));
                stack.active = moved(stack.active);
                stack.also = stack.also.iter().map(|&number| moved(number)).collect();
            });
        }
    }

    /// Deletes the layers with these marks, whatever is chosen. A step only after [`Document::commit`].
    pub fn delete_made(&mut self, marks: &[String]) {
        let is_it = |layer: &Arc<Layer>| layer.mark.as_ref().is_some_and(|mark| marks.contains(mark));
        let fresh = Arc::new(Self::first_layer(&self.slots));
        self.change(|stack| {
            let gone: Vec<usize> = (0..stack.layers.len()).filter(|&number| is_it(&stack.layers[number])).collect();
            let left = |number: usize| number - gone.partition_point(|&other| other < number);
            stack.also =
                stack.also.iter().filter(|number| !gone.contains(number)).map(|&number| left(number)).collect();
            let was_deleted = gone.contains(&stack.active);
            stack.active = left(stack.active).saturating_sub(usize::from(was_deleted));
            stack.also.remove(&stack.active);
            stack.layers.retain(|layer| !is_it(layer));
            if stack.layers.is_empty() {
                stack.layers.push(fresh);
            }
        });
    }

    /// What a slot looks like without the layers that the program made.
    pub fn flatten_own(&self, slot: usize) -> Vec<Pixel> {
        let mut own = self.clone();
        let made = own.stack.layers.iter_mut().filter(|layer| layer.mark.is_some());
        made.for_each(|layer| Arc::make_mut(layer).visible = false);
        own.flatten(slot)
    }

    /// Says what the picture on a layer is now, after [`Self::change_object`] has shown it.
    pub fn change_picture(&mut self, layer: usize, picture: Picture) {
        self.change_layer(layer, |layer| {
            let object = layer.object.as_mut().expect("a layer with a picture");
            Arc::make_mut(object).content = Content::Picture(picture);
        });
    }

    /// Makes the texts and pictures of the chosen layers ordinary paint, which can be painted on but not changed as such.
    pub fn turn_into_paint(&mut self) {
        self.commit();
        for layer in self.chosen() {
            if self.stack.layers[layer].object.is_some() {
                self.change_layer(layer, |layer| layer.object = None);
            }
        }
        self.commit();
    }

    /// Copies the chosen layers. The copies lie above them in the same order, and are chosen then.
    pub fn duplicate_layer(&mut self) {
        self.commit();
        let chosen = self.chosen();
        let copy = |&layer: &usize| {
            let layer = &self.stack.layers[layer];
            Arc::new(Layer { name: format!("{} copy", layer.name), mark: None, ..Layer::clone(layer) })
        };
        let copies: Vec<_> = chosen.iter().map(copy).collect();
        let above = chosen[chosen.len() - 1] + 1;
        self.change(|stack| {
            stack.layers.splice(above..above, copies);
            let copy_of = |layer: usize| above + chosen.partition_point(|&other| other < layer);
            stack.also = stack.also.iter().map(|&layer| copy_of(layer)).collect();
            stack.active = copy_of(stack.active);
        });
        self.commit();
    }

    /// Above the active one, whose place it takes.
    fn insert_layer(&mut self, layer: Layer) {
        self.commit();
        self.change(|stack| {
            stack.choose(stack.active + 1);
            stack.layers.insert(stack.active, Arc::new(layer));
        });
        self.commit();
    }

    /// Deletes the chosen layers; the one below them becomes active. A fresh one takes the place of the last one.
    pub fn delete_layer(&mut self) {
        self.commit();
        let fresh = Arc::new(Self::first_layer(&self.slots));
        let chosen = self.chosen();
        self.change(|stack| {
            for &layer in chosen.iter().rev() {
                stack.layers.remove(layer);
            }
            stack.choose(chosen[0].saturating_sub(1));
            if stack.layers.is_empty() {
                stack.layers.push(fresh);
            }
        });
        self.commit();
    }

    /// Takes everything off the chosen layers, whatever is selected. Their names and settings stay.
    pub fn clear_layer(&mut self) {
        self.commit();
        let Layer { slots, .. } = Layer::empty(String::new(), &self.slots);
        for layer in self.chosen() {
            self.change_layer(layer, |layer| (layer.slots, layer.object) = (slots.clone(), None));
        }
        self.commit();
    }

    /// Takes the selected paint off the chosen layers, on all slots; half of it where half is selected. Returns whether
    /// there was any: without a selection there is none. Texts and pictures stay. It is one step with changes that are none
    /// yet.
    pub fn delete_selected(&mut self) -> bool {
        let Some(selection) = self.selection().cloned() else { return false };
        let mut is_any = false;
        for layer in self.chosen() {
            if self.stack.layers[layer].object.is_none() {
                is_any |= self.delete_within(layer, &selection);
            }
        }
        self.commit();
        is_any
    }

    fn delete_within(&mut self, number: usize, selection: &Selection) -> bool {
        let layer = self.stack.layers[number].clone();
        let painted: Vec<_> = layer.tiles().collect();
        let left = painted.into_par_iter().filter_map(|(slot, number, tile)| {
            let mask = selection.tile((slot, number))?;
            let rest = |(pixel, &amount): (&Pixel, &u8)| faded(*pixel, 1.0 - f32::from(amount) / 255.0);
            let rest: Tile = Arc::new(tile.iter().zip(mask).map(rest).collect());
            (rest != *tile).then_some((slot, number, rest))
        });
        let left: Vec<_> = left.collect();
        let is_any = !left.is_empty();
        self.change_layer(number, |layer| {
            for (slot, number, rest) in left {
                // a tile without paint is no tile, so that the slot can count as unpainted
                layer.slots[slot].replace(number, has_paint(&rest).then_some(rest));
            }
        });
        is_any
    }

    /// Shows or hides layers. What was visible before some were shown alone does not come back then.
    pub fn set_visible(&mut self, layers: &[usize], visible: bool) {
        self.commit();
        self.change(|stack| {
            for other in stack.layers.iter_mut().filter(|other| other.visible_before.is_some()) {
                Arc::make_mut(other).visible_before = None;
            }
            layers.iter().for_each(|&layer| Arc::make_mut(&mut stack.layers[layer]).visible = visible);
        });
        self.commit();
    }

    /// Shows these layers and no other ones; if that is so already, those that were visible before.
    pub fn show_alone(&mut self, alone: &[usize]) {
        self.commit();
        let is_alone = self.stack.layers.iter().enumerate().all(|(number, layer)| {
            let is_one = alone.contains(&number);
            layer.visible == is_one && (!is_one || layer.visible_before.is_some())
        });
        self.change(|stack| {
            for (number, layer) in stack.layers.iter_mut().enumerate() {
                let layer = Arc::make_mut(layer);
                if is_alone {
                    layer.visible = layer.visible_before.take().unwrap_or(layer.visible);
                } else {
                    layer.visible_before.get_or_insert(layer.visible);
                    layer.visible = alone.contains(&number);
                }
            }
        });
        self.commit();
    }

    /// Moves a layer to where another one is now, and makes it the active one. If it is chosen together with others they go
    /// with it, and lie on each other then; `to` is none of them.
    pub fn move_layer(&mut self, from: usize, to: usize) {
        self.commit();
        let chosen = self.chosen();
        let is_group = chosen.contains(&from);
        let moved = if is_group { chosen } else { vec![from] };
        assert!(!moved.contains(&to) || from == to);
        let mut order: Vec<_> = (0..self.stack.layers.len()).filter(|layer| !moved.contains(layer)).collect();
        let below = order.iter().filter(|&&layer| if from < to { layer <= to } else { layer < to }).count();
        order.splice(below..below, moved.iter().copied());
        self.change(|stack| {
            stack.layers = order.iter().map(|&layer| stack.layers[layer].clone()).collect();
            let active = if is_group { stack.active } else { from };
            stack.choose(below + moved.partition_point(|&layer| layer < active));
            stack.also = (below..below + moved.len()).filter(|&layer| layer != stack.active).collect();
        });
        self.commit();
    }

    /// Changes a layer's name or how it is shown. A step only after [`Document::commit`], so that dragging a slider is one.
    pub fn change_layer(&mut self, layer: usize, change: impl FnOnce(&mut Layer)) {
        self.change(|stack| change(Arc::make_mut(&mut stack.layers[layer])));
    }

    /// The layers that [`Document::merge_down`] makes a single one: those that are chosen, or a single one and that below it.
    /// Otherwise why they cannot be. With another blend mode at the bottom there is no single layer that looks like them.
    pub fn merging(&self) -> Result<RangeInclusive<usize>> {
        let chosen = self.chosen();
        let (mut first, last) = (chosen[0], chosen[chosen.len() - 1]);
        if first == last {
            ensure!(first > 0, "There is no layer below this one to merge it with");
            first -= 1;
        } else {
            let is_block = last - first + 1 == chosen.len();
            ensure!(is_block, "Other layers lie between the chosen ones: drag them together first, then merge them");
        }
        let layers = &self.stack.layers[first..=last];
        if let Some(hidden) = layers.iter().find(|layer| !layer.is_shown()) {
            bail!("\"{}\" cannot be seen, so it cannot be merged: show it first", hidden.name);
        }
        let lowest = &layers[0];
        ensure!(
            lowest.blend == Blend::Normal,
            "\"{}\", the lowest of them, must have the blend mode Normal for that",
            lowest.name
        );
        if let Some(other) = layers.iter().find(|layer| layer.finish != lowest.finish) {
            bail!("\"{}\" and \"{}\" have different finishes, and one layer has only one", other.name, lowest.name);
        }
        Ok(first..=last)
    }

    /// Makes the chosen layers, or a single one and that below it, one layer, which keeps the lowest one's name.
    ///
    /// The picture stays the same, with one exception: a blend mode of an upper layer only has an effect on what the lower
    /// ones have painted, no longer on what is under all of them. Effects, texts and pictures become paint.
    pub fn merge_down(&mut self) -> Result<()> {
        let merging = self.merging()?;
        self.commit();
        let first = *merging.start();
        let mut merged = self.stack.layers[first].clone();
        for above in &self.stack.layers[first + 1..=*merging.end()] {
            merged = Arc::new(self.merged(above, &merged));
        }
        self.change(|stack| {
            stack.layers.splice(merging, [merged]);
            stack.choose(first);
        });
        self.commit();
        Ok(())
    }

    fn merged(&self, above: &Layer, below: &Layer) -> Layer {
        // a pattern is in the paint from now on
        let finish = below.finish.and_then(|finish| Finish { pattern: None, ..finish }.if_any());
        let mut merged = Layer { finish, ..Layer::empty(below.name.clone(), &self.slots) };
        let numbers: BTreeSet<_> = above.seen_tiles().chain(below.seen_tiles()).collect();
        let tiles = numbers.into_par_iter().map(|(slot, tile)| {
            let (above_tile, below_tile) = (above.look(slot, tile), below.look(slot, tile));
            let content = match (above_tile, below.slots[slot].get(tile)) {
                (None, Some(tile)) if below.opacity == 1.0 && below.effects.is_none() && below.patterned.is_none() => {
                    tile.clone()
                }
                (above_tile, _) => {
                    let mut pixels = below_tile.map_or_else(|| vec![[0; 4]; TILE_PIXELS], |tile| tile.to_vec());
                    let weaken = |pixel: &mut Pixel| pixel[3] = (f32::from(pixel[3]) * below.opacity + 0.5) as u8;
                    pixels.iter_mut().for_each(weaken);
                    if let Some(tile) = above_tile {
                        composite(above.blend, &mut pixels, &tile, above.opacity);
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
        merged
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
        let (area, mut out) = cut(base, *size, tile);
        for layer in self.stack.layers.iter().filter(|layer| layer.is_shown() && layer.is_coloured()) {
            let Some(mut above) = layer.look(slot, tile) else { continue };
            if let Some(finish) = layer.finish.filter(|finish| finish.mirror && !finish.keeps_shine) {
                above.to_mut().iter_mut().flat_map(|pixel| &mut pixel[..3]).for_each(|c| *c = finish.darkened(*c));
            }
            if let Some(grained) = &layer.grained {
                grained.lay(slot, &area, above.to_mut());
            }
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
        self.assembled(slot, |tile| self.flatten_tile(slot, tile))
    }

    /// The slot's finishes laid over each other as the program writes them: `written` says how, `None` for one that leaves it as it
    /// is, and `under` is what there is below all layers. A layer counts as much as it covers, outline and shadow included, whatever its blend mode.
    pub fn flatten_finishes(
        &self,
        slot: usize,
        under: &[Pixel],
        written: impl Fn(Finish) -> Option<Pixel> + Sync,
    ) -> Vec<Pixel> {
        let size = self.slots[slot].size;
        assert_eq!(under.len(), size[0] as usize * size[1] as usize);
        self.assembled(slot, |tile| {
            let (area, mut out) = cut(under, size, tile);
            for layer in self.stack.layers.iter().filter(|layer| layer.is_shown()) {
                let Some(finish) = layer.finish.and_then(&written) else { continue };
                let Some(above) = layer.look(slot, tile) else { continue };
                for (out, above) in out.chunks_mut(area.width as usize).zip(above.chunks(TILE as usize)) {
                    for (out, above) in out.iter_mut().zip(above) {
                        *out = over(*out, finish, f32::from(above[3]) / 255.0 * layer.opacity);
                    }
                }
            }
            (area, out)
        })
    }

    /// The finishes on one tile's area, to be laid over whatever shines under them: of each pixel the shine (the root of its
    /// light, which is what is mixed), the sharpness, both as much as they count, and how much of what is under them they cover.
    pub(crate) fn finish_tile(&self, slot: usize, tile: usize) -> (Area, Vec<Pixel>) {
        let area = area_of(self.slots[slot].size, tile);
        let mut mixed = vec![[0.0f32; 3]; (area.width * area.height) as usize];
        for layer in self.stack.layers.iter().filter(|layer| layer.is_shown()) {
            let Some(Finish { shine, sharpness, .. }) = layer.finish.filter(|finish| !finish.keeps_shine) else {
                continue;
            };
            let Some(above) = layer.look(slot, tile) else { continue };
            for (out, above) in mixed.chunks_mut(area.width as usize).zip(above.chunks(TILE as usize)) {
                for (out, above) in out.iter_mut().zip(above).filter(|(_, above)| above[3] > 0) {
                    let alpha = f32::from(above[3]) / 255.0 * layer.opacity;
                    for (out, own) in out.iter_mut().zip([shine * shine, sharpness, 1.0]) {
                        *out += (own - *out) * alpha;
                    }
                }
            }
        }
        let written = |[light, sharpness, covered]: [f32; 3]| {
            let [r, g, b] = [light.sqrt(), sharpness, covered].map(|share| (share * 255.0).round() as u8);
            [r, g, b, 255]
        };
        (area, mixed.into_iter().map(written).collect())
    }

    /// What else the finishes make of one tile's area, of each pixel: how high it is (from 1, cut in as far as possible, over
    /// [`LEVEL`] to 255), and how much of it is a mirror.
    pub(crate) fn detail_tile(&self, slot: usize, tile: usize) -> (Area, Vec<Pixel>) {
        let area = area_of(self.slots[slot].size, tile);
        let mut mixed = vec![[0.0f32; 2]; (area.width * area.height) as usize];
        for layer in self.stack.layers.iter().filter(|layer| layer.is_shown()) {
            let finish = layer.finish.unwrap_or(Finish::NONE);
            // what is no mirror covers one
            let mirror = (!finish.keeps_shine).then_some(f32::from(u8::from(finish.mirror)));
            let Some(above) = layer.look(slot, tile) else { continue };
            for (out, above) in mixed.chunks_mut(area.width as usize).zip(above.chunks(TILE as usize)) {
                for ([height, mirrors], above) in out.iter_mut().zip(above).filter(|(_, above)| above[3] > 0) {
                    let alpha = f32::from(above[3]) / 255.0 * layer.opacity;
                    *height += finish.relief * alpha;
                    *mirrors += mirror.map_or(0.0, |mirror| (mirror - *mirrors) * alpha);
                }
            }
        }
        let written = |[height, mirror]: [f32; 2]| {
            let height = f32::from(LEVEL) + 127.0 * height.clamp(-1.0, 1.0);
            [height.round() as u8, (mirror * 255.0).round() as u8, 0, 255]
        };
        (area, mixed.into_iter().map(written).collect())
    }

    /// The slot's [`Layered::Details`](crate::Layered::Details).
    pub fn flatten_details(&self, slot: usize) -> Vec<Pixel> {
        self.assembled(slot, |tile| self.detail_tile(slot, tile))
    }

    fn assembled(&self, slot: usize, content: impl Fn(usize) -> (Area, Vec<Pixel>) + Sync) -> Vec<Pixel> {
        let size = self.slots[slot].size;
        let width = size[0] as usize;
        let across = width.div_ceil(TILE as usize);
        let mut out = vec![[0; 4]; width * size[1] as usize];
        out.par_chunks_mut(width * TILE as usize).enumerate().for_each(|(row, out)| {
            for column in 0..across {
                let (area, pixels) = content(row * across + column);
                for (y, line) in pixels.chunks(area.width as usize).enumerate() {
                    out[y * width + area.x as usize..][..line.len()].copy_from_slice(line);
                }
            }
        });
        out
    }
}

/// The height of a surface that no finish has changed.
pub const LEVEL: u8 = 128;

/// The pixels of a tile's area out of those of a whole texture.
fn cut(pixels: &[Pixel], size: [u32; 2], tile: usize) -> (Area, Vec<Pixel>) {
    let area = area_of(size, tile);
    let mut out = Vec::with_capacity((area.width * area.height) as usize);
    for y in area.y..area.y + area.height {
        let start = (y * size[0] + area.x) as usize;
        out.extend_from_slice(&pixels[start..start + area.width as usize]);
    }
    (area, out)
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
    fn a_slot_comes_and_goes_and_the_steps_stay() {
        let slot =
            |name: &str, side: u32| Slot::new(name.into(), [side; 2], vec![[0; 4]; (side * side) as usize]).unwrap();
        let mut document = document([512, 256]);
        let first = document.slots()[0].clone();
        fill(&mut document, 0, [200, 0, 0, 255]);
        document.add_layer();
        fill(&mut document, 1, [0, 200, 0, 255]);
        document.mark_saved(document.version());
        let (flat, before) = (document.flatten(0), document.version());

        document.set_slots(vec![first.clone(), slot("logo", 512)]);
        assert!(document.flatten(0) == flat && !document.is_painted(1));
        assert!(document.has_unsaved_changes() && document.version() > before);
        document.replace_tile(1, 1, 3, Some(plain([9; 4])));
        document.commit();
        assert!(document.is_painted(1));
        (0..2).for_each(|_| document.undo());
        assert_eq!((document.flatten(0)[256], document.has_unsaved_changes()), (GREY, true));
        assert!(Arc::ptr_eq(&document.layers()[0], &document.undo[1].stack.layers[0]), "steps still share layers");
        (0..2).for_each(|_| document.redo());
        assert!(document.is_painted(1) && document.flatten(0) == flat);

        document.set_slots(vec![first.clone()]);
        assert!(document.flatten(0) == flat);
        // what comes back is another one, and empty
        document.set_slots(vec![first, slot("logo", 256)]);
        assert!(!document.is_painted(1) && document.can_undo());
        while document.can_undo() {
            document.undo();
        }
        assert_eq!((document.flatten(0)[0], document.layers().len()), (GREY, 1));
    }

    #[test]
    fn finishes_are_laid_over_what_is_under_them() {
        let written = |finish: Finish| Some([255, (finish.shine * 200.0) as u8, (finish.sharpness * 100.0) as u8, 255]);
        let under = vec![[255, 40, 20, 255]; 512 * 256];
        let mut document = document([512, 256]);
        fill(&mut document, 0, [200, 0, 0, 255]);
        let red = document.flatten(0);
        assert!(document.finishes(0).is_empty() && document.flatten_finishes(0, &under, written) == under);

        let gloss = Finish { shine: 1.0, sharpness: 0.5, ..Finish::CUSTOM };
        document.change_layer(0, |layer| layer.finish = Some(gloss));
        document.commit();
        assert!(document.has_unsaved_changes() && document.flatten(0) == red, "the colours stay");
        let flat = document.flatten_finishes(0, &under, written);
        assert_eq!((document.finishes(0), flat[0], flat[256]), (vec![gloss], [255, 200, 50, 255], under[0]));

        // half a layer over it, whose colours are not seen; one without a finish changes nothing
        document.add_layer();
        fill(&mut document, 0, [0, 0, 200, 255]);
        let alone = Finish { shine: 0.0, sharpness: 0.5, alone: true, ..Finish::CUSTOM };
        document.change_layer(1, |layer| (layer.opacity, layer.finish) = (0.5, Some(alone)));
        document.commit();
        assert!(document.flatten(0) == red);
        assert_eq!(document.flatten_finishes(0, &under, written)[0], [255, 100, 50, 255]);
        assert!(document.merging().unwrap_err().to_string().contains("different finishes"));
        document.undo();
        assert_eq!(document.flatten(0)[0], [0, 0, 200, 255]);
        assert_eq!(document.flatten_finishes(0, &under, written)[0], [255, 200, 50, 255]);
        document.redo();

        // a finish alone is no paint to write a texture for
        document.change_layer(0, |layer| layer.finish = Some(alone));
        document.change_layer(1, |layer| layer.opacity = 1.0);
        document.commit();
        assert!(!document.is_painted(0) && document.has_paint(0) && document.flatten(0)[0] == GREY);
        document.merge_down().unwrap();
        assert_eq!(document.finishes(0), [alone]);
        document.set_visible(&[0], false);
        assert!(document.finishes(0).is_empty());
    }

    #[test]
    fn a_finish_makes_more_than_shine() {
        let mut document = document([512, 256]);
        document.set_surface(Arc::new(Surface::flat(&[[512, 256]])));
        fill(&mut document, 0, [100, 200, 50, 255]);
        let set = |document: &mut Document, layer, finish| {
            document.change_layer(layer, |layer| layer.finish = Some(finish));
            document.commit();
        };
        let cut = Finish { relief: -0.5, ..Finish::NONE };
        set(&mut document, 0, cut);
        let details = document.flatten_details(0);
        assert_eq!((details[0], details[256]), ([65, 0, 0, 255], [LEVEL, 0, 0, 255]));
        assert_eq!(document.finish_tile(0, 0).1[0], [0, 0, 0, 255], "its shine is that under it");

        // paint over it follows the height
        document.add_layer();
        fill(&mut document, 0, [100, 200, 50, 255]);
        assert_eq!(document.flatten_details(0)[0], [65, 0, 0, 255]);
        set(&mut document, 1, Finish::ALL[4].1);
        assert_eq!((document.flatten_details(0)[0], document.flatten(0)[0]), ([65, 255, 0, 255], [48, 96, 24, 255]));

        // a pattern lets a part of the paint be seen, and is paint after merging
        let pattern = crate::Pattern { size: 2.0, ..crate::Pattern::new(crate::PatternKind::Grime) };
        for layer in 0..2 {
            set(&mut document, layer, Finish { pattern: Some(pattern), ..Finish::NONE });
        }
        let pixels = document.flatten(0);
        let greens = || pixels[..256].iter().map(|pixel| pixel[1]);
        assert!(greens().max().unwrap() > greens().min().unwrap() + 40);
        document.merge_down().unwrap();
        assert!(document.layers()[0].finish.is_none());
        let off = document.flatten(0).iter().zip(&pixels).map(|(a, b)| a[0].abs_diff(b[0])).max().unwrap();
        assert!(off <= 1, "{off}");
        document.undo();
        assert!(document.flatten(0) == pixels);
    }

    #[test]
    fn a_grain_is_in_the_colours_of_its_layer_only() {
        let mut document = document([512, 256]);
        document.set_surface(Arc::new(Surface::flat(&[[512, 256]])));
        let paint = [90, 90, 90, 255];
        fill(&mut document, 0, paint);
        let before = document.flatten(0);
        for finish in [Finish::ALL[5].1, Finish::ALL[6].1] {
            document.change_layer(0, |layer| layer.finish = Some(finish));
            document.commit();
            let pixels = document.flatten(0);
            let reds: Vec<_> = (0..256).map(|number| pixels[number * 512 + number][0]).collect();
            let spread = reds.iter().max().unwrap() - reds.iter().min().unwrap();
            assert!(spread > 8 && (0..256).all(|y| pixels[y * 512 + 256..][..256] == before[y * 512 + 256..][..256]));
            // paint without it covers it
            document.add_layer();
            fill(&mut document, 0, paint);
            assert!(document.flatten(0) == before);
            (0..3).for_each(|_| document.undo());
            assert!(document.flatten(0) == before);
        }
    }

    #[test]
    fn what_is_said_of_a_slot_can_be_undone() {
        let mut document = document([256, 256]);
        document.set_note("slot", Some("chrome".into()));
        document.commit();
        assert!(document.has_unsaved_changes() && document.note("slot").is_some());
        document.undo();
        assert!(document.note("slot").is_none());
        document.redo();
        document.set_note("slot", Some("chrome".into()));
        document.commit();
        assert!(!document.can_redo() && document.note("slot") == Some(&"chrome".into()));
        document.undo();
        assert!(!document.can_undo(), "saying it again was no step");
    }

    #[test]
    fn another_variant_keeps_the_paint_and_the_steps() {
        let slot = |key: &str, number| {
            let origin = Origin { key: key.into(), class: "Truck_F".into(), number: 0 };
            Slot::new("camo".into(), [256; 2], vec![GREY; TILE_PIXELS]).unwrap().of(origin, number)
        };
        let paint = |document: &mut Document, slot: usize, colour: Pixel| {
            document.replace_tile(0, slot, 0, Some(plain(colour)));
            document.commit();
        };
        let mut document = Document::new(vec![slot("cab", Some(0)), slot("tank", Some(1))]);
        paint(&mut document, 0, [1; 4]);
        paint(&mut document, 1, [2; 4]);
        document.mark_saved(document.version());
        let version = document.version();

        document.switch_slots(vec![slot("cab", Some(0)), slot("tank", None), slot("cover", Some(1))]);
        assert!(!document.has_unsaved_changes() && document.version() == version, "there is nothing to save");
        assert_eq!([0, 1, 2].map(|slot| document.is_painted(slot)), [true, true, false]);
        document.take_changed();
        paint(&mut document, 2, [3; 4]);
        assert_eq!(document.changed_elsewhere(), None);
        // what is copied or moved is only what can be seen
        let cutout = Cutout::take(&document, document.active()).unwrap();
        assert_eq!([0, 1, 2].map(|slot| cutout.is_on(slot)), [true, false, true]);

        document.undo();
        document.take_changed();
        document.undo();
        assert_eq!((document.is_painted(1), document.changed_elsewhere()), (false, Some(1)));
        document.redo();
        document.redo();
        document.switch_slots(vec![slot("cab", Some(0)), slot("tank", Some(1)), slot("cover", None)]);
        assert_eq!([0, 1, 2].map(|slot| document.is_painted(slot)), [true; 3]);
        assert_eq!(document.flatten(1)[0], document.flatten(1)[TILE_PIXELS - 1]);
        (0..3).for_each(|_| document.undo());
        assert!(!document.can_undo() && (0..3).all(|slot| !document.is_painted(slot)));
    }

    #[test]
    fn outlines_are_measured_again_on_another_model() {
        use crate::effects::OutlineEffect;
        let mut document = document([256, 256]);
        let surface = |_| Arc::new(Surface::flat(&[[256, 256]]));
        let mut half = vec![[0; 4]; TILE_PIXELS];
        half[..TILE_PIXELS / 2].fill([9, 9, 9, 255]);
        document.set_surface(surface(0));
        document.replace_tile(0, 0, 0, Some(Arc::new(half)));
        document
            .change_layer(0, |layer| layer.effects.outline = Some(OutlineEffect { width: 5.0, ..Default::default() }));
        document.commit();
        let (first, flat) = (document.layers()[0].under.clone().unwrap(), document.flatten(0));
        document.set_surface(surface(1));
        assert!(!Arc::ptr_eq(&first, document.layers()[0].under.as_ref().unwrap()));
        assert!(document.flatten(0) == flat && document.is_settled());
    }

    #[test]
    fn texts_of_older_projects_get_their_model() {
        let mut document = crate::placed::tests::with_an_object(crate::placed::tests::on_the_right());
        let mut object = Placed::clone(document.layers()[1].object().unwrap());
        object.view = serde_json::json!({ "glass": true });
        document.change_object(1, object, Rendered { tiles: Vec::new(), is_shared: false });
        document.commit();
        document.note_model("truck.p3d");
        document.note_model("other.p3d");
        let view = &document.layers()[1].object().unwrap().view;
        assert_eq!(*view, serde_json::json!({ "glass": true, "model": "truck.p3d" }));
    }

    #[test]
    fn texts_and_pictures_are_chosen_together() {
        let mut document = crate::placed::tests::with_an_object(crate::placed::tests::on_the_right());
        let object = document.layers()[1].object().unwrap().clone();
        for name in ["second", "third"] {
            let rendered = Rendered { tiles: Vec::new(), is_shared: false };
            document.add_object(name.into(), Placed::clone(&object), rendered);
            document.commit();
        }
        let state = |document: &Document| (document.chosen(), document.active());
        assert_eq!(state(&document), (vec![3], 3), "a new one is chosen alone");
        document.choose_too(1);
        document.choose_too(2);
        assert_eq!(state(&document), (vec![1, 2, 3], 2));
        document.lead(3);
        assert_eq!(state(&document), (vec![1, 2, 3], 3));
        document.lead(0);
        document.choose_too(3);
        assert_eq!(state(&document), (vec![1, 2], 2), "chosen again, it is let go");
        document.choose_too(1);
        document.choose_too(2);
        assert_eq!(state(&document), (vec![2], 2), "the last one stays");

        // paint too
        document.choose_too(0);
        assert_eq!(state(&document), (vec![0, 2], 0));
        document.select_layer(1);
        document.choose_too(3);
        let version = document.version();
        assert!(document.is_settled(), "choosing is no change");
        document.delete_layer();
        assert_eq!((names(&document), state(&document)), (vec!["Layer 1", "second"], (vec![0], 0)));
        document.undo();
        assert_eq!((document.version(), state(&document)), (version, (vec![1, 3], 3)));
        document.turn_into_paint();
        assert!([1, 3].iter().all(|&layer| document.layers()[layer].object().is_none()));
        assert_eq!(state(&document), (vec![1, 3], 3));
        document.undo();
        document.add_layer();
        assert_eq!(state(&document), (vec![4], 4));
        document.undo();
        document.move_layer(3, 0);
        assert_eq!(
            (names(&document), state(&document)),
            (vec!["Crest", "third", "Layer 1", "second"], (vec![0, 1], 1))
        );
    }

    /// Four layers with a tile of their own colour each: "Layer 1" at the bottom, to "Layer 4".
    fn four() -> Document {
        let mut document = document([1024, 256]);
        for number in 0..4 {
            if number > 0 {
                document.add_layer();
            }
            fill(&mut document, number, [number as u8 + 1, 0, 0, 255]);
        }
        document
    }

    #[test]
    fn what_is_done_with_chosen_layers_is_done_with_all_and_one_step() {
        let start = {
            let mut document = four();
            document.select_layer(3);
            document.choose_too(1);
            document
        };
        type Act = fn(&mut Document);
        let acts: [(Act, &[&str], &[usize], usize); 6] = [
            (
                Document::duplicate_layer,
                &["Layer 1", "Layer 2", "Layer 3", "Layer 4", "Layer 2 copy", "Layer 4 copy"],
                &[4, 5],
                4,
            ),
            (Document::delete_layer, &["Layer 1", "Layer 3"], &[0], 0),
            (Document::clear_layer, &["Layer 1", "Layer 2", "Layer 3", "Layer 4"], &[1, 3], 1),
            (|document| document.move_layer(1, 2), &["Layer 1", "Layer 3", "Layer 2", "Layer 4"], &[2, 3], 2),
            (|document| document.move_layer(3, 0), &["Layer 2", "Layer 4", "Layer 1", "Layer 3"], &[0, 1], 0),
            // one that is not chosen goes alone
            (|document| document.move_layer(0, 3), &["Layer 2", "Layer 3", "Layer 4", "Layer 1"], &[3], 3),
        ];
        for (act, layers, chosen, active) in acts {
            let mut document = start.clone();
            act(&mut document);
            assert_eq!(
                (names(&document), document.chosen(), document.active()),
                (layers.to_vec(), chosen.to_vec(), active)
            );
            document.undo();
            assert_eq!((names(&document), document.chosen()), (names(&start), vec![1, 3]));
            assert!(document.version() == start.version() && document.flatten(0) == start.flatten(0));
        }
        let mut document = start.clone();
        document.clear_layer();
        assert_eq!([0, 1, 2, 3].map(|layer| document.layers()[layer].is_empty()), [false, true, false, true]);
        document.undo();
        document.set_visible(&document.chosen(), false);
        assert_eq!([0, 1, 2, 3].map(|layer| document.layers()[layer].visible), [true, false, true, false]);
        document.undo();
        document.show_alone(&document.chosen());
        assert_eq!([0, 1, 2, 3].map(|layer| document.layers()[layer].visible), [false, true, false, true]);
        document.show_alone(&document.chosen());
        assert!(document.layers().iter().all(|layer| layer.visible));
    }

    #[test]
    fn several_layers_become_one() {
        let mut document = four();
        document.select_layer(1);
        document.choose_too(3);
        let problem = document.merge_down().unwrap_err().to_string();
        assert!(problem.contains("between"), "{problem}");
        document.choose_too(2);
        document.change_layer(3, |layer| layer.opacity = 0.5);
        document.commit();
        let before = document.flatten(0);
        document.merge_down().unwrap();
        assert_eq!((names(&document), document.chosen()), (vec!["Layer 1", "Layer 2"], vec![1]));
        assert!(document.flatten(0) == before);
        document.undo();
        assert_eq!((names(&document).len(), document.chosen()), (4, vec![1, 2, 3]));
        document.set_visible(&[2], false);
        let problem = document.merging().unwrap_err().to_string();
        assert!(problem.contains("\"Layer 3\""), "{problem}");
    }

    #[test]
    fn a_layer_knows_where_it_has_paint() {
        let mut document = document([512, 256]);
        let mut tile = vec![[0; 4]; TILE_PIXELS];
        tile[(3 * TILE + 5) as usize] = [9, 9, 9, 1];
        document.replace_tile(0, 0, 1, Some(Arc::new(tile)));
        let at = |x, y| document.layers()[0].is_painted_at(0, [x, y]);
        assert_eq!([at(261, 3), at(260, 3), at(5, 3)], [true, false, false]);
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
                document.merge_down().unwrap();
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
        assert_eq!(names(&document), ["Layer 2"]);
        document.add_layer();
        assert_eq!(names(&document), ["Layer 2", "Layer 3"]);
        document.duplicate_layer();
        assert_eq!((names(&document), document.active()), (vec!["Layer 2", "Layer 3", "Layer 3 copy"], 2));
        document.move_layer(2, 0);
        assert_eq!((names(&document), document.active()), (vec!["Layer 3 copy", "Layer 2", "Layer 3"], 0));
    }

    #[test]
    fn a_layer_is_shown_alone_and_the_others_come_back() {
        let mut document = document([256, 256]);
        (0..3).for_each(|_| document.add_layer());
        document.set_visible(&[1], false);
        let shown = |document: &Document| document.layers().iter().map(|layer| layer.visible).collect::<Vec<_>>();
        let before = [true, false, true, true];
        document.show_alone(&[2]);
        assert_eq!(shown(&document), [false, false, true, false]);
        document.show_alone(&[1]); // a hidden one, while another is alone
        assert_eq!(shown(&document), [false, true, false, false]);
        document.show_alone(&[1]);
        assert_eq!(shown(&document), before);

        // each is one step
        document.undo();
        assert_eq!(shown(&document), [false, true, false, false]);
        document.undo();
        assert_eq!(shown(&document), [false, false, true, false]);
        document.show_alone(&[2]);
        assert_eq!(shown(&document), before);

        // layers may come and move meanwhile
        document.show_alone(&[0]);
        document.move_layer(1, 3);
        document.add_layer();
        document.show_alone(&[0]);
        document.show_alone(&[0]);
        assert_eq!(shown(&document), [true, true, true, false, true]);

        // what is ticked by hand counts from then on
        document.show_alone(&[0]);
        document.set_visible(&[1], true);
        document.show_alone(&[0]);
        document.show_alone(&[0]);
        assert_eq!(shown(&document), [true, true, false, false, false]);

        let mut one = self::document([256, 256]);
        one.show_alone(&[0]);
        one.show_alone(&[0]);
        assert!(shown(&one) == [true] && !one.can_undo() && !one.has_unsaved_changes());
    }

    #[test]
    fn a_cleared_layer_keeps_its_settings() {
        let mut document = document([256, 256]);
        fill(&mut document, 0, [9, 0, 0, 255]);
        document.change_layer(0, |layer| (layer.name, layer.opacity) = ("Stripes".into(), 0.5));
        document.commit();
        let painted = document.flatten(0);
        document.clear_layer();
        assert!(document.layers()[0].is_empty() && !document.is_painted(0));
        assert_eq!((names(&document), document.layers()[0].opacity), (vec!["Stripes"], 0.5));
        document.undo();
        assert!(document.flatten(0) == painted);
    }

    #[test]
    fn an_empty_layer_takes_the_place_of_the_last_one() {
        let mut document = document([256, 256]);
        document.change_layer(0, |layer| layer.name = "Stripes".into());
        fill(&mut document, 0, [9, 0, 0, 255]);
        let painted = document.flatten(0);
        document.delete_layer();
        assert_eq!((names(&document), document.active(), document.is_painted(0)), (vec!["Layer 1"], 0, false));
        document.undo();
        assert!(names(&document) == ["Stripes"] && document.flatten(0) == painted);
        document.redo();
        assert!(names(&document) == ["Layer 1"] && !document.is_painted(0));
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
            document.merge_down().unwrap();
            assert_eq!((names(&document), document.active()), (vec!["Layer 1"], 0));
            let after = document.flatten(0);
            let off = before.as_flattened().iter().zip(after.as_flattened()).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(off <= Some(2), "{blend:?}: off by {off:?}");
        }
    }

    #[test]
    fn only_layers_that_can_be_one_are_merged() {
        let mut document = document([256, 256]);
        assert!(document.merging().is_err(), "nothing below but the texture");
        document.add_layer();
        assert_eq!(document.merging().unwrap(), 0..=1);
        type Change = fn(&mut Layer);
        let changes: [(usize, Change); 4] = [
            (0, |layer| layer.visible = false),
            (1, |layer| layer.visible = false),
            (0, |layer| layer.blend = Blend::Multiply),
            (1, |layer| layer.opacity = 0.0),
        ];
        for (layer, change) in changes {
            document.change_layer(layer, change);
            assert!(document.merging().is_err());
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

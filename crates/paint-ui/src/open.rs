//! What is open to be painted: the model, its document and the views of it.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use paint_core::Document;

use crate::autosave::Autosave;
use crate::canvas::Canvas;
use crate::gpu::Gpu;
use crate::model::{Opened, SharedTexels};
use crate::selecting::SelectionMarks;
use crate::views::{Hover, ModelView, UvView};

pub struct Open<V> {
    pub vehicle: Arc<V>,
    pub canvas: Canvas,
    /// Found when they are first wanted.
    pub shared: Option<Arc<SharedTexels>>,
    /// Shows the document's selection.
    pub selected: Option<Arc<SelectionMarks>>,
    /// The file it was opened from or saved to.
    pub project: Option<PathBuf>,
    /// The project that it is a recovered copy of, until it is saved.
    pub recovered_from: Option<PathBuf>,
    pub autosave: Autosave,
    /// It is in the list of what was painted.
    pub is_remembered: bool,
    /// The layer that is being given another name, and that name.
    pub renaming: Option<(usize, String)>,
    pub slot: usize,
    pub model_view: ModelView,
    pub uv_view: UvView,
    /// Highlighted in the view the pointer is not in.
    pub hover: Option<Hover>,
}

impl<V: Opened> Open<V> {
    /// `slot`: the one to begin with.
    pub fn new(gpu: &Arc<Gpu>, vehicle: V, document: Document, slot: usize, autosave: Autosave) -> Self {
        let mut canvas = Canvas::new(&vehicle, document);
        canvas.upload(gpu, &vehicle);
        gpu.flush();
        Self {
            slot,
            model_view: ModelView::new(gpu, &vehicle),
            uv_view: UvView::new(gpu),
            hover: None,
            canvas,
            shared: None,
            selected: None,
            project: None,
            recovered_from: None,
            autosave,
            is_remembered: false,
            renaming: None,
            vehicle: Arc::new(vehicle),
        }
    }

    /// Goes on with another model that has the same slots, and maybe more.
    pub fn replace(&mut self, gpu: &Arc<Gpu>, vehicle: V, document: Document) {
        self.canvas = Canvas::new(&vehicle, document);
        self.canvas.upload(gpu, &vehicle);
        gpu.flush();
        (self.shared, self.selected, self.hover) = (None, None, None);
        self.vehicle = Arc::new(vehicle);
    }

    pub fn is_selection_outdated(&self) -> bool {
        match (self.canvas.document.selection(), &self.selected) {
            (Some(selection), Some(marks)) => !Arc::ptr_eq(selection, &marks.selection),
            (None, None) => false,
            _ => true,
        }
    }

    /// Keeps the marks in the views up to date.
    pub fn show_selection(&mut self, gpu: &Gpu) {
        if self.is_selection_outdated() {
            let selection = self.canvas.document.selection();
            self.selected = selection.map(|selection| Arc::new(SelectionMarks::new(gpu, &self.vehicle, selection)));
        }
    }

    pub fn frame(&mut self) {
        self.model_view.camera.frame(self.vehicle.mesh.min, self.vehicle.mesh.max);
    }

    pub fn select_slot(&mut self, slot: usize) {
        if self.slot != slot {
            self.slot = slot;
            self.uv_view.fit();
        }
    }

    pub fn set_hover(&mut self, ctx: &egui::Context, hover: Option<Hover>) {
        if self.hover != hover {
            self.hover = hover;
            ctx.request_repaint(); // the other view may have been drawn already
        }
    }

    /// Finds the texels that several parts share, unless they are known.
    pub fn find_shared(&mut self, gpu: &Gpu) {
        if self.shared.is_none() {
            self.shared = Some(Arc::new(SharedTexels::find(gpu, &self.vehicle, &self.canvas)));
        }
    }

    /// The pixel of the slot's texture that the pointer is on.
    pub fn hovered_pixel(&self, slot: usize) -> Option<[u32; 2]> {
        let [width, height] = self.vehicle.slots[slot].size;
        let at = self.hover.as_ref()?.uv.fract_gl() * glam::Vec2::new(width as f32, height as f32);
        Some([at.x as u32, at.y as u32])
    }
}
